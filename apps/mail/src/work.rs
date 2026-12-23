//! The network thread: signs in, reads folders and messages, changes and
//! sends them, and asks Claude, one job after the other, while the window
//! keeps answering. An IMAP connection stays open for a while after a job,
//! so the next message opens at once.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use foddi_calendar::Event;
use foddi_mail::imap::Imap;
use foddi_mail::smtp::{self, Smtp};
use foddi_mail::{Error, Folder, Mark, Page, Role, Stream, event, graph, mime, setup};
use foddi_online::net::{Online, Tcp};
use foddi_online::oauth::{self, Access, Poll, Provider, SignIn};
use foddi_online::wipe;
use foddi_online::worker::{self, Queue};
use foddi_tls::tls::{Client, Transport};
use libfoddi::claude::{Claude, Piece};
use libfoddi::ipc::{self, Handle};
use libfoddi::println;
use libfoddi::syscall;

use crate::store::Kind;

const NETD: Handle = 1;
const CLAUDE: Handle = 3;
const NET_BUF: u64 = 0x1000_0000;
const CLAUDE_BUF: u64 = 0x1a00_0000;
/// The stand-ins of `tools/nethelper.py`.
const TEST_GRAPH: &str = "https://foddios.test:8457/graph";
/// Ports where the encryption starts with STARTTLS: the usual one, and the
/// stand-in's.
const SUBMISSION: u16 = 587;
const TEST_SUBMISSION: u16 = 8587;
/// How long an IMAP connection is kept for the next job.
const KEEP_MS: u64 = 60_000;

/// Where an account is, and the password or token for it.
#[derive(Clone)]
pub struct Login {
    pub account: u32,
    pub kind: Kind,
    pub email: String,
    pub user: String,
    pub imap: String,
    pub smtp: String,
    pub secret: String,
}

impl Drop for Login {
    fn drop(&mut self) {
        wipe(&mut self.secret);
    }
}

/// A message that is ready to go.
pub struct Letter {
    pub raw: Vec<u8>,
    pub to: Vec<String>,
    /// The folder for the copy; `None` when the service keeps one itself.
    pub sent: Option<String>,
    /// The draft it was, to delete.
    pub draft: Option<(String, String)>,
}

pub enum Task {
    /// The folders; of a new account, also whether sending would work.
    Folders {
        new: bool,
    },
    List {
        folder: String,
        skip: usize,
        search: Option<String>,
        serial: u32,
    },
    Read {
        folder: String,
        id: String,
        unread: bool,
    },
    Mark {
        folder: String,
        id: String,
        mark: Mark,
    },
    Move {
        folder: String,
        id: String,
        to: String,
    },
    Delete {
        folder: String,
        id: String,
    },
    Send(Letter),
    /// Keeps a draft, in place of an older one.
    Draft {
        folder: String,
        raw: Vec<u8>,
        old: Option<String>,
    },
}

pub enum Job {
    /// Starts a Microsoft sign-in and waits for the user to finish it.
    SignIn,
    Mail(Box<Login>, Task),
    /// A question for Claude about a message; an event comes back.
    Event(String),
}

/// Why Claude found no event.
pub enum NoEvent {
    /// No key is saved in Settings.
    NoKey,
    Failed,
    /// There is none in the message.
    None,
}

pub enum Done {
    /// The page to open and the code to type.
    Code {
        url: String,
        code: String,
    },
    SignedIn(Result<String, Error>),
    Folders {
        account: u32,
        result: Result<Vec<Folder>, Error>,
    },
    Listed {
        account: u32,
        folder: String,
        skip: usize,
        serial: u32,
        result: Result<Page, Error>,
    },
    Read {
        account: u32,
        id: String,
        /// The message, and whether it counts as read: the server has it so,
        /// or is asked again over a new connection.
        result: Result<(Box<mime::Message>, bool), Error>,
    },
    /// A change was refused by the server.
    NotChanged {
        account: u32,
        error: Error,
    },
    /// Sent; with an error, sent but without a copy in Sent.
    Sent(Result<Option<Error>, Error>),
    Drafted(Result<(), Error>),
    Event(Result<Box<Event>, NoEvent>),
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
/// Never changes: naps wait on it.
static NAP: AtomicU32 = AtomicU32::new(0);

/// The bit of the display's notification that says results are waiting.
pub const RESULT: u64 = 1 << 5;
/// Messages asked for at a time.
pub const PAGE: usize = 50;

pub fn now() -> i64 {
    (syscall::time_now_ms() / 1000) as i64
}

/// Whether this build can sign in to Microsoft accounts: it needs Mail's
/// own registration (docs/MICROSOFT-REGISTRATION.md).
pub fn microsoft(test: bool) -> Option<Provider> {
    if test {
        return Some(Provider {
            device: alloc::format!("{TEST_GRAPH}/devicecode"),
            token: alloc::format!("{TEST_GRAPH}/token"),
            client: String::from("stand-in-mail"),
            scope: String::from(graph::SCOPE),
        });
    }
    let client = option_env!("MAIL_OAUTH_MICROSOFT_ID")?.trim();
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
    worker::start(run).inspect_err(|e| println!("mail: no network thread: error {e}")).is_ok()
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

/// A connection before its encryption (STARTTLS).
struct Plain<'a>(Tcp<'a>);

impl Stream for Plain<'_> {
    fn send(&mut self, data: &[u8]) -> Result<(), Error> {
        self.0.send(data).map_err(|_| Error::Connect)
    }

    fn recv(&mut self, out: &mut [u8]) -> Result<usize, Error> {
        self.0.recv(out).map_err(|_| Error::Connect)
    }
}

struct Secure<'a, 'b>(Client<'b, Tcp<'a>>);

impl Stream for Secure<'_, '_> {
    fn send(&mut self, data: &[u8]) -> Result<(), Error> {
        self.0.write(data).map_err(|_| Error::Connect)
    }

    fn recv(&mut self, out: &mut [u8]) -> Result<usize, Error> {
        self.0.read(out).map_err(|e| match e {
            foddi_tls::Error::Io(_) => Error::Connect,
            _ => Error::Tls,
        })
    }
}

/// An encrypted connection to a mail server.
fn secure<'a>(
    web: &'a mut Online,
    test: bool,
    host: &str,
    port: u16,
    start_tls: bool,
) -> Result<Secure<'a, 'a>, Error> {
    let (tcp, buffers) = web.connect(host, port)?;
    let tcp = if start_tls { smtp::start_tls(Plain(tcp))?.0 } else { tcp };
    let config = Online::config(host, test, None);
    Client::connect(tcp, buffers, &config).map(Secure).map_err(|_| Error::Tls)
}

struct Worker {
    web: Online,
    test: bool,
    /// Access tokens, by account.
    tokens: Vec<(u32, Access)>,
    claude: Option<Claude>,
}

extern "C" fn run(_: u64) -> ! {
    let test = TEST.load(Ordering::Relaxed);
    let web = Online::new(NETD, NET_BUF, test);
    let mut w = Worker { web, test, tokens: Vec::new(), claude: None };
    let mut next = None;
    loop {
        match next.take().unwrap_or_else(|| JOBS.wait()) {
            Job::SignIn => {
                if let Some(r) = w.sign_in() {
                    tell(Done::SignedIn(r));
                }
            }
            Job::Event(question) => tell(Done::Event(w.event(&question))),
            Job::Mail(l, task) => match (l.kind, task) {
                (Kind::Microsoft, t) => {
                    let d = w.microsoft(&l, &t);
                    d.into_iter().for_each(tell);
                }
                (Kind::Imap, Task::Send(letter)) => tell(Done::Sent(w.send(&l, &letter))),
                (Kind::Imap, t) => next = w.imap(l, t),
            },
        }
    }
}

/// What to tell when `t` failed.
fn failed(account: u32, t: &Task, e: Error) -> Done {
    match t {
        Task::Folders { .. } => Done::Folders { account, result: Err(e) },
        Task::List { folder, skip, serial, .. } => Done::Listed {
            account,
            folder: folder.clone(),
            skip: *skip,
            serial: *serial,
            result: Err(e),
        },
        Task::Read { id, .. } => Done::Read { account, id: id.clone(), result: Err(e) },
        Task::Mark { .. } | Task::Move { .. } | Task::Delete { .. } => {
            Done::NotChanged { account, error: e }
        }
        Task::Send(_) => Done::Sent(Err(e)),
        Task::Draft { .. } => Done::Drafted(Err(e)),
    }
}

/// Does `t` over an open IMAP connection. What is left to do over a new one
/// goes to `rest`.
fn over_imap<S: Stream>(
    c: &mut Imap<S>,
    account: u32,
    t: &Task,
    rest: &mut Option<Task>,
) -> Result<Option<Done>, Error> {
    Ok(Some(match t {
        Task::Folders { .. } => Done::Folders { account, result: Ok(c.folders()?) },
        Task::List { folder, skip, search, serial } => {
            let page = match search {
                Some(s) => c.search(folder, s, PAGE)?,
                None => c.list(folder, *skip, PAGE)?,
            };
            let folder = folder.clone();
            Done::Listed { account, folder, skip: *skip, serial: *serial, result: Ok(page) }
        }
        Task::Read { folder, id, unread } => {
            let m = mime::parse(&c.fetch(folder, id)?);
            let mut seen = true;
            if *unread {
                let mark = Mark::Seen(true);
                match c.mark(folder, id, mark) {
                    Ok(()) => {}
                    Err(Error::Connect) => {
                        println!("mail: connection lost, marking as read again");
                        *rest = Some(Task::Mark { folder: folder.clone(), id: id.clone(), mark });
                    }
                    // Shown all the same when the folder cannot be changed.
                    Err(e) => {
                        println!("mail: not marked as read: {e:?}");
                        seen = false;
                    }
                }
            }
            Done::Read { account, id: id.clone(), result: Ok((Box::new(m), seen)) }
        }
        Task::Mark { folder, id, mark } => {
            c.mark(folder, id, *mark)?;
            return Ok(None);
        }
        Task::Move { folder, id, to } => {
            c.move_to(folder, id, to)?;
            return Ok(None);
        }
        Task::Delete { folder, id } => {
            c.delete(folder, id)?;
            return Ok(None);
        }
        Task::Draft { folder, raw, old } => {
            c.append(folder, raw, true)?;
            if let Some(id) = old {
                let _ = c.delete(folder, id);
            }
            Done::Drafted(Ok(()))
        }
        Task::Send(_) => return Err(Error::Protocol),
    }))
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
                syscall::futex_wait(NAP.as_ptr(), 0, 250);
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

    // ---- IMAP and SMTP --------------------------------------------------

    /// Does `task`, and what else comes for the same account while the
    /// connection is open; returns the first job that is not.
    fn imap(&mut self, l: Box<Login>, task: Task) -> Option<Job> {
        let account = l.account;
        if let Task::Folders { new: true } = task
            && let Err(e) = self.try_smtp(&l)
        {
            tell(failed(account, &task, e));
            return None;
        }
        let test = self.test;
        let mut c = match setup::server(&l.imap, 993).ok_or(Error::NoServer).and_then(|(h, p)| {
            Imap::connect(secure(&mut self.web, test, &h, p, false)?, &l.user, &l.secret)
        }) {
            Ok(c) => c,
            Err(e) => {
                println!("mail: account {account}: no connection: {e:?}");
                tell(failed(account, &task, e));
                return None;
            }
        };
        let (mut l, mut task) = (l, task);
        let mut first = true;
        loop {
            let mut rest = None;
            match over_imap(&mut c, account, &task, &mut rest) {
                Ok(d) => {
                    d.into_iter().for_each(tell);
                    if let Some(t) = rest {
                        return Some(Job::Mail(l, t));
                    }
                }
                // The server closed a connection that was waiting: once
                // more over a new one.
                Err(Error::Connect) if !first => return Some(Job::Mail(l, task)),
                Err(e) => {
                    tell(failed(account, &task, e));
                    if matches!(e, Error::Connect | Error::Tls | Error::Protocol | Error::TooBig) {
                        // What comes next on it could be the rest of this.
                        return None;
                    }
                }
            }
            first = false;
            let mut job = JOBS.pop();
            if job.is_none() {
                JOBS.nap(KEEP_MS);
                job = JOBS.pop();
            }
            match job {
                Some(Job::Mail(l2, t))
                    if l2.account == account
                        && l2.secret == l.secret
                        && !matches!(t, Task::Send(_) | Task::Folders { new: true }) =>
                {
                    (l, task) = (l2, t);
                }
                other => {
                    c.close();
                    return other;
                }
            }
        }
    }

    fn smtp(&mut self, l: &Login) -> Result<Smtp<Secure<'_, '_>>, Error> {
        let (host, port) = setup::server(&l.smtp, 465).ok_or(Error::NoServer)?;
        let start = port == SUBMISSION || (self.test && port == TEST_SUBMISSION);
        let s = secure(&mut self.web, self.test, &host, port, start)?;
        Smtp::connect(s, start, &l.user, &l.secret)
    }

    fn try_smtp(&mut self, l: &Login) -> Result<(), Error> {
        self.smtp(l)
            .map(|c| c.close())
            .inspect_err(|e| println!("mail: account {}: sending would not work: {e:?}", l.account))
    }

    fn send(&mut self, l: &Login, letter: &Letter) -> Result<Option<Error>, Error> {
        let to: Vec<&str> = letter.to.iter().map(String::as_str).collect();
        let mut c = self.smtp(l)?;
        c.deliver(&l.email, &to, &letter.raw)?;
        c.close();
        if letter.sent.is_none() && letter.draft.is_none() {
            return Ok(None);
        }
        // It is gone: what fails from here on is only about the copy.
        let r = (|| {
            let (host, port) = setup::server(&l.imap, 993).ok_or(Error::NoServer)?;
            let s = secure(&mut self.web, self.test, &host, port, false)?;
            let mut c = Imap::connect(s, &l.user, &l.secret)?;
            if let Some(f) = &letter.sent {
                c.append(f, &letter.raw, false)?;
            }
            if let Some((f, id)) = &letter.draft {
                c.delete(f, id)?;
            }
            c.close();
            Ok(())
        })();
        Ok(r.err())
    }

    // ---- Microsoft ------------------------------------------------------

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

    fn microsoft(&mut self, l: &Login, t: &Task) -> Option<Done> {
        let account = l.account;
        if matches!(t, Task::Folders { new: true }) {
            // A new sign-in: what we had belongs to the old one.
            self.tokens.retain(|t| t.0 != account);
        }
        self.graph(l, |g| {
            Ok(Some(match t {
                Task::Folders { .. } => Done::Folders { account, result: Ok(g.folders()?) },
                Task::List { folder, skip, search, serial } => {
                    let page = match search {
                        Some(s) => g.search(folder, s, PAGE)?,
                        None => g.list(folder, *skip, PAGE)?,
                    };
                    let folder = folder.clone();
                    Done::Listed { account, folder, skip: *skip, serial: *serial, result: Ok(page) }
                }
                Task::Read { id, unread, .. } => {
                    let m = mime::parse(&g.fetch(id)?);
                    let marked = if *unread { g.mark(id, Mark::Seen(true)) } else { Ok(()) };
                    if let Err(e) = &marked {
                        println!("mail: not marked as read: {e:?}");
                    }
                    Done::Read {
                        account,
                        id: id.clone(),
                        result: Ok((Box::new(m), marked.is_ok())),
                    }
                }
                Task::Mark { id, mark, .. } => {
                    g.mark(id, *mark)?;
                    return Ok(None);
                }
                Task::Move { id, to, .. } => {
                    g.move_to(id, to)?;
                    return Ok(None);
                }
                Task::Delete { id, .. } => {
                    g.delete(id)?;
                    return Ok(None);
                }
                Task::Send(letter) => {
                    g.send(&letter.raw)?;
                    let old = letter.draft.as_ref();
                    Done::Sent(Ok(old.and_then(|(_, id)| g.delete(id).err())))
                }
                Task::Draft { raw, old, .. } => {
                    g.save_draft(raw)?;
                    if let Some(id) = old {
                        let _ = g.delete(id);
                    }
                    Done::Drafted(Ok(()))
                }
            }))
        })
        .unwrap_or_else(|e| Some(failed(account, t, e)))
    }

    // ---- Claude ---------------------------------------------------------

    fn event(&mut self, question: &str) -> Result<Box<Event>, NoEvent> {
        if self.claude.is_none() {
            self.claude = Claude::connect(CLAUDE, CLAUDE_BUF).ok();
        }
        let c = self.claude.as_mut().ok_or(NoEvent::Failed)?;
        if !c.connected().unwrap_or(false) {
            return Err(NoEvent::NoKey);
        }
        c.ask(&[(true, question)], false).map_err(|e| {
            println!("mail: Claude was not asked: error {e}");
            NoEvent::Failed
        })?;
        let mut answer = String::new();
        loop {
            match c.next() {
                Ok(Piece::Text(t)) if answer.len() < 16 * 1024 => answer.push_str(t),
                Ok(Piece::Done(_)) => break,
                Ok(Piece::Error(_)) | Err(_) => return Err(NoEvent::Failed),
                Ok(_) => {}
            }
        }
        event::answer(&answer, &random_id()).map(Box::new).ok_or(NoEvent::None)
    }
}

/// 32 random hexadecimal digits.
pub fn random_id() -> String {
    let mut b = [0u8; 16];
    syscall::random(&mut b);
    b.iter().map(|x| alloc::format!("{x:02x}")).collect()
}

/// The role a folder has for an account.
pub fn role_of(folders: &[Folder], role: Role) -> Option<&Folder> {
    folders.iter().find(|f| f.role == role)
}
