//! The network thread: signs in, brings online calendars up to date and
//! saves changes on their servers, one job after the other, while the
//! window keeps answering.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use foddi_calendar::caldav::{self, Remote};
use foddi_calendar::{Calendar, DAY, Error, Event, graph, ics};
use foddi_online::net::Online;
use foddi_online::oauth::{self, Access, Poll, Provider, SignIn};
use foddi_online::wipe;
use foddi_online::worker::{self, Queue};
use libfoddi::ipc::{self, Handle};
use libfoddi::println;
use libfoddi::syscall;

use crate::store::Kind;

const NETD: Handle = 1;
const NET_BUF: u64 = 0x1000_0000;
/// The stand-ins of `tools/nethelper.py`.
const TEST_GRAPH: &str = "https://foddios.test:8457/graph";

/// How far back and ahead online calendars are fetched.
const BACK: i64 = 366 * DAY;
const AHEAD: i64 = 550 * DAY;

/// Where an account is, and the password or token for it.
pub struct Login {
    pub account: u32,
    pub kind: Kind,
    pub address: String,
    pub user: String,
    pub secret: String,
}

impl Drop for Login {
    fn drop(&mut self) {
        wipe(&mut self.secret);
    }
}

pub enum Change {
    /// The new state of an event with all its parts; the old one for
    /// services that take only what differs.
    Put {
        events: Vec<Event>,
        old: Option<Box<Event>>,
    },
    Delete(Box<Event>),
}

pub enum Job {
    /// Starts a Microsoft sign-in and waits for the user to finish it.
    SignIn,
    /// The calendars of an account.
    Discover(Login),
    /// Brings a calendar up to date.
    Sync {
        login: Login,
        calendar: u32,
        remote: String,
        etag: String,
        have: Vec<Event>,
    },
    Save {
        login: Login,
        calendar: u32,
        remote: String,
        change: Change,
    },
}

pub enum Done {
    /// The page to open and the code to type.
    Code {
        url: String,
        code: String,
    },
    SignedIn(Result<String, Error>),
    Found {
        account: u32,
        result: Result<Vec<Remote>, Error>,
    },
    /// `None` when nothing changed.
    Synced {
        calendar: u32,
        result: Result<Option<(Vec<Event>, String)>, Error>,
    },
    Saved {
        calendar: u32,
        result: Result<(), Error>,
    },
    /// The account's token was replaced.
    Token {
        account: u32,
        token: String,
    },
}

static JOBS: Queue<Job> = Queue::new();
static DONE: Queue<Done> = Queue::new();
static NOTIFY: AtomicU32 = AtomicU32::new(0);
static TEST: AtomicBool = AtomicBool::new(false);
/// Set to stop the sign-in under way.
static CANCEL: AtomicBool = AtomicBool::new(false);

/// The bit of the display's notification that says results are waiting.
pub const RESULT: u64 = 1 << 5;

pub fn now() -> i64 {
    (syscall::time_now_ms() / 1000) as i64
}

/// Whether this build can sign in to Microsoft accounts: it needs the
/// app's registration (docs/CLOUD-REGISTRATION.md, which comes with the cloud
/// backup, ADR-0058).
pub fn microsoft(test: bool) -> Option<Provider> {
    if test {
        return Some(Provider {
            device: alloc::format!("{TEST_GRAPH}/devicecode"),
            token: alloc::format!("{TEST_GRAPH}/token"),
            client: String::from("stand-in"),
            scope: String::from(graph::SCOPE),
        });
    }
    let client = option_env!("BACKUP_OAUTH_MICROSOFT_ID")?.trim();
    (!client.is_empty()).then(|| Provider {
        device: String::from(graph::DEVICE),
        token: String::from(graph::TOKEN),
        client: String::from(client),
        scope: String::from(graph::SCOPE),
    })
}

pub fn start(notification: Handle, test: bool) -> bool {
    NOTIFY.store(notification, Ordering::Relaxed);
    TEST.store(test, Ordering::Relaxed);
    worker::start(run).inspect_err(|e| println!("calendar: no network thread: error {e}")).is_ok()
}

pub fn ask(job: Job) {
    if matches!(job, Job::SignIn) {
        CANCEL.store(false, Ordering::Relaxed);
    }
    JOBS.push(job);
}

pub fn cancel_sign_in() {
    CANCEL.store(true, Ordering::Relaxed);
}

pub fn result() -> Option<Done> {
    DONE.pop()
}

fn tell(d: Done) {
    DONE.push(d);
    let _ = ipc::notify_signal(NOTIFY.load(Ordering::Relaxed), RESULT);
}

struct Worker {
    web: Online,
    test: bool,
    /// Access tokens, by account.
    tokens: Vec<(u32, Access)>,
}

extern "C" fn run(_: u64) -> ! {
    let test = TEST.load(Ordering::Relaxed);
    let mut w = Worker { web: Online::new(NETD, NET_BUF, test), test, tokens: Vec::new() };
    loop {
        match JOBS.wait() {
            Job::SignIn => {
                let r = w.sign_in();
                if let Some(r) = r {
                    tell(Done::SignedIn(r));
                }
            }
            Job::Discover(l) => {
                let result = w.discover(&l);
                tell(Done::Found { account: l.account, result });
            }
            Job::Sync { login, calendar, remote, etag, have } => {
                let result = w.sync(&login, &remote, &etag, have);
                tell(Done::Synced { calendar, result });
            }
            Job::Save { login, calendar, remote, change } => {
                let result = w.save(&login, &remote, change);
                tell(Done::Saved { calendar, result });
            }
        }
    }
}

impl Worker {
    /// `None` when the user cancelled.
    fn sign_in(&mut self) -> Option<Result<String, Error>> {
        let Some(p) = microsoft(self.test) else { return Some(Err(Error::Denied)) };
        let mut s = match SignIn::start(p, &mut self.web, now()) {
            Ok(s) => s,
            Err(e) => return Some(Err(e)),
        };
        tell(Done::Code { url: s.url.clone(), code: s.code.clone() });
        loop {
            // In short naps, to notice a cancel.
            for _ in 0..s.interval * 4 {
                if CANCEL.load(Ordering::Relaxed) {
                    return None;
                }
                syscall::futex_wait(CANCEL_WORD.as_ptr(), 0, 250);
            }
            match s.poll(&mut self.web, now()) {
                Ok(Poll::Pending) => {}
                // A lost connection may come back before the code is old.
                Err(Error::Offline | Error::Connect | Error::NoServer | Error::Busy) => {}
                Ok(Poll::Done(t)) => return Some(Ok(t)),
                Ok(Poll::Denied) => return Some(Err(Error::Denied)),
                Ok(Poll::Expired) => return Some(Err(Error::SignIn)),
                Err(e) => return Some(Err(e)),
            }
        }
    }

    /// An access token for a Microsoft account.
    fn token(&mut self, l: &Login) -> Result<String, Error> {
        if let Some((_, a)) = self.tokens.iter().find(|t| t.0 == l.account && t.1.until > now()) {
            return Ok(a.token.clone());
        }
        self.tokens.retain(|t| t.0 != l.account);
        let p = microsoft(self.test).ok_or(Error::Denied)?;
        let mut a = oauth::refresh(&p, &mut self.web, &l.secret, now())?;
        if let Some(token) = a.renewed.take() {
            tell(Done::Token { account: l.account, token });
        }
        let token = a.token.clone();
        self.tokens.push((l.account, a));
        Ok(token)
    }

    /// Runs `f` with a Graph client; a token refused is asked anew once.
    fn graph<R>(
        &mut self,
        l: &Login,
        mut f: impl FnMut(&mut graph::Client) -> Result<R, Error>,
    ) -> Result<R, Error> {
        let api = if self.test { TEST_GRAPH } else { graph::API };
        for last in [false, true] {
            let mut token = self.token(l)?;
            let r = f(&mut graph::Client { web: &mut self.web, api, token: &token });
            wipe(&mut token);
            match r {
                Err(Error::SignIn) if !last => self.tokens.retain(|t| t.0 != l.account),
                r => return r,
            }
        }
        Err(Error::SignIn)
    }

    fn dav<'a>(&'a mut self, l: &'a Login) -> caldav::Client<'a> {
        caldav::Client { web: &mut self.web, home: &l.address, user: &l.user, password: &l.secret }
    }

    fn discover(&mut self, l: &Login) -> Result<Vec<Remote>, Error> {
        match l.kind {
            Kind::Microsoft => {
                // A new sign-in: what we had belongs to the old one.
                self.tokens.retain(|t| t.0 != l.account);
                self.graph(l, |g| g.calendars())
            }
            Kind::CalDav => self.dav(l).discover(&l.address),
            Kind::Link => {
                let (file, _) =
                    caldav::subscribe(&mut self.web, &l.secret, "")?.ok_or(Error::Protocol)?;
                Ok(alloc::vec![Remote {
                    id: String::new(),
                    name: file.name.unwrap_or_default(),
                    color: None,
                    read_only: true,
                }])
            }
        }
    }

    #[allow(clippy::type_complexity)]
    fn sync(
        &mut self,
        l: &Login,
        remote: &str,
        etag: &str,
        have: Vec<Event>,
    ) -> Result<Option<(Vec<Event>, String)>, Error> {
        let t = now();
        match l.kind {
            Kind::Microsoft => {
                let new = self.graph(l, |g| g.events(remote, t - BACK, t + AHEAD))?;
                Ok((new != have).then_some((new, String::new())))
            }
            Kind::CalDav => {
                let mut c = Calendar { events: have };
                let n = self.dav(l).sync(remote, &mut c, t - BACK)?;
                Ok((n > 0).then_some((c.events, String::new())))
            }
            Kind::Link => {
                let r = caldav::subscribe(&mut self.web, &l.secret, etag)?;
                Ok(r.map(|(f, etag)| (f.events, etag)))
            }
        }
    }

    fn save(&mut self, l: &Login, remote: &str, change: Change) -> Result<(), Error> {
        match (l.kind, change) {
            (Kind::Microsoft, Change::Put { events, old }) => {
                let e = events.first().ok_or(Error::Protocol)?;
                self.graph(l, |g| match &old {
                    Some(o) => g.update(o, e),
                    None => g.create(remote, e),
                })
            }
            (Kind::Microsoft, Change::Delete(e)) => self.graph(l, |g| g.delete(&e)),
            (Kind::CalDav, Change::Put { events, .. }) => self.dav(l).put(remote, &events, now()),
            (Kind::CalDav, Change::Delete(e)) => self.dav(l).delete(remote, &e),
            (Kind::Link, _) => Err(Error::Denied),
        }
    }
}

/// Never changes: naps wait on it.
static CANCEL_WORD: AtomicU32 = AtomicU32::new(0);

/// Reads a calendar file from the disk.
pub fn parse_file(bytes: &[u8]) -> Result<ics::File, Error> {
    ics::parse(&String::from_utf8_lossy(bytes), false)
}
