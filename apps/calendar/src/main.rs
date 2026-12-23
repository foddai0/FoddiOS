//! Calendar: the calendars of this computer and of online accounts.
//!
//! Day, week and month views; events with reminders and repeats; calendar
//! files (`.ics`) in and out; and any number of accounts at once:
//! Microsoft (personal and work, through Microsoft Graph), CalDAV servers
//! (iCloud, Fastmail, Nextcloud and others) and published calendars, such
//! as the private address of a Google calendar, which can only be read
//! (docs/decisions, "Calendar accounts").
//!
//! `store.rs` keeps everything on the disk, `work.rs` talks to the servers
//! in a second thread, `form.rs` turns what was typed into events,
//! `view.rs` and `dialogs.rs` draw. The log has numbers only, never titles
//! or names: they are private.
//!
//! Capabilities: 0 = display server endpoint (SEND, client badge),
//! 1 = netd (SEND, a badge of its own), 2 = vfs (SEND).
//! Start arguments: as for the welcome app (language in argument 0).

#![no_std]
#![no_main]

extern crate alloc;

mod dialogs;
mod store;
mod view;
mod work;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use foddi_calendar::{Calendar, DAY, Error, Event, caldav, ics, zone_from_utc};
use foddi_gfx::fonts::Fonts;
use foddi_gfx::{Canvas, Rect};
use foddi_locale::time::{Zone, civil_from_days, days_from_civil, month_days, weekday};
use foddi_locale::{Lang, tr};
use foddi_online::secrets::Secrets;
use foddi_qr::QrCode;
use libfoddi::display::{
    self, Display, EventKind, FLAG_DECORATED, FLAG_RESIZABLE, LAYER_NORMAL, PLACE_AUTO, key,
};
use libfoddi::fs::Mount;
use libfoddi::home::{CALENDARS, Home};
use libfoddi::ipc::{self, Handle};
use libfoddi::{println, syscall};

use foddi_calendar::form::{self, Drop as List, Form};
use store::{Account, Cal, Kind, Store};
use work::{Change, Done, Job, Login};

libfoddi::entry!(main);
libfoddi::heap!();

const VFS: Handle = 2;
const FS_BUF: u64 = 0x1800_0000;
const USB_BUF: u64 = 0x1900_0000;
/// `authd` keeps the passwords (ADR-0096); the last grant.
const AUTHD: Handle = 3;
const AUTH_BUF: u64 = 0x1b00_0000;

pub const W: i32 = 1040;
pub const H: i32 = 650;
const MIN_W: i32 = 860;
const MIN_H: i32 = 560;

/// Notification bits (bit 0 is the display's): the caret and the clock.
const CARET: u64 = 2;
const CLOCK: u64 = 4;
const CARET_MS: u64 = 530;
const CLOCK_MS: u64 = 30_000;
/// How often online calendars are looked at.
const SYNC_EVERY: i64 = 15 * 60;

/// The colours of calendars.
pub const COLORS: [u32; 10] = [
    0x4f6bdc, 0x0ea5e9, 0x0d9488, 0x16a34a, 0xca8a04, 0xea580c, 0xdc2626, 0xdb2777, 0x9333ea,
    0x64748b,
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Day,
    Week,
    Month,
}

/// Text fields, of all the dialogs.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Field {
    Title,
    StartTime,
    EndTime,
    Location,
    Notes,
    /// Of an account.
    Address,
    User,
    Password,
    /// Of a calendar.
    Name,
}

/// The ways to add an online calendar.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Service {
    Google,
    Microsoft,
    ICloud,
    CalDav,
    Link,
}

pub const SERVICES: [Service; 5] =
    [Service::Microsoft, Service::Google, Service::ICloud, Service::CalDav, Service::Link];

/// Everything that can be clicked.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Target {
    Today,
    Prev,
    Next,
    Mode(Mode),
    New,
    MiniPrev,
    MiniNext,
    MiniDay(i64),
    Toggle(u32),
    CalendarMenu(u32),
    /// Sign in again to an account.
    Again(u32),
    AddCalendar,
    Import,
    Refresh,
    /// An event shown (index into `App::shown`).
    Shown(usize),
    /// The number of a day: opens the day.
    DayNumber(i64),
    /// An empty place in a day of the month, or in the all-day strip.
    DayCell(i64),
    /// The grid of hours.
    Grid,
    // Dialogs.
    /// The dialog itself: a click there does nothing.
    Panel,
    /// Outside the dialog.
    Outside,
    Close,
    Edit,
    Delete,
    OnlyThis,
    Series,
    Field(Field),
    AllDay,
    Open(List),
    Pick(usize),
    PickDay(i64),
    PickPrev,
    PickNext,
    Save,
    Service(Service),
    /// Sign in to Microsoft with a code.
    SignIn,
    Connect,
    File(usize),
    Color(usize),
    Export,
    Remove,
    ConfirmRemove,
}

/// An occurrence on the screen.
#[derive(Clone, Debug)]
pub struct Shown {
    pub calendar: u32,
    pub color: u32,
    pub all_day: bool,
    pub title: String,
    pub place: String,
    pub start: i64,
    pub end: i64,
    event: usize,
    own: i64,
}

/// The occurrence a dialog is about. The event is a copy: the calendar may
/// be brought up to date in the meantime.
#[derive(Clone)]
pub struct Picked {
    pub calendar: u32,
    pub event: Box<Event>,
    pub start: i64,
    pub end: i64,
    pub own: i64,
}

impl Picked {
    /// Whether it is one of a series.
    pub fn series(&self) -> bool {
        self.event.rule.is_some()
    }
}

pub struct Connecting {
    pub service: Service,
    pub address: String,
    pub user: String,
    pub password: String,
    /// The account that signs in again.
    pub again: Option<u32>,
    pub busy: bool,
}

pub enum Dialog {
    Card(Picked),
    /// Only this one, or the whole series?
    Which {
        of: Picked,
        delete: bool,
    },
    Form(Box<Form>),
    /// The services to choose from.
    Add,
    Connect(Connecting),
    /// Waiting for the user to type the code on Microsoft's page.
    Code {
        again: Option<u32>,
        url: String,
        code: String,
        qr: Option<Box<QrCode>>,
    },
    Import(Vec<Found>),
    Calendar {
        id: u32,
        name: String,
        sure: bool,
    },
}

/// A calendar file on a disk.
pub struct Found {
    pub usb: bool,
    pub path: String,
}

pub struct App {
    pub lang: Lang,
    pub zone: Zone,
    pub w: i32,
    pub h: i32,
    pub store: Store,
    usb: Option<Mount>,
    pub secrets: Secrets,
    test: bool,
    pub now: i64,
    pub mode: Mode,
    /// The day the view is about (days since 1970).
    pub day: i64,
    /// The month of the little calendar.
    pub mini: (i64, u32),
    /// Which days of the little calendar have events.
    pub mini_busy: [bool; 42],
    pub shown: Vec<Shown>,
    /// How far the hours are scrolled down, in pixels.
    pub scroll: i32,
    pub side_scroll: i32,
    pub dialog: Option<Dialog>,
    /// What is wrong in the dialog, or what the server is being asked.
    pub problem: Option<&'static str>,
    pub saving: bool,
    pub focus: Option<Field>,
    pub caret: bool,
    /// The line at the bottom of the side panel.
    pub note: String,
    pub syncing: usize,
    last_sync: i64,
    /// The account being connected and its secret.
    connecting: Option<(Account, String)>,
    /// What to change here once the server has it.
    after: Option<After>,
    reminders_for: i64,
    pub hover: Option<Target>,
    pub pressed: Option<Target>,
    pointer: (i32, i32),
    pub layout: Layout,
    clip: Vec<u8>,
}

/// What a drawing put where.
#[derive(Default)]
pub struct Layout {
    pub hits: Vec<(Rect, Target)>,
    /// The fields of the dialog, for the Tab key.
    pub fields: Vec<Field>,
    /// The hours: the rectangle seen, and the first day.
    pub grid: Rect,
    pub max_scroll: i32,
    pub max_side: i32,
}

enum After {
    Put { calendar: u32, events: Vec<Event> },
    Delete { calendar: u32, uid: String },
}

/// The six weeks around a month, from a Monday.
pub fn month_start(month: (i64, u32)) -> i64 {
    let first = days_from_civil(month.0, month.1, 1);
    first - (weekday(first) as i64 + 6) % 7
}

pub fn add_months(month: (i64, u32), n: i64) -> (i64, u32) {
    let m = month.0 * 12 + month.1 as i64 - 1 + n;
    (m.div_euclid(12), m.rem_euclid(12) as u32 + 1)
}

pub fn month_of(day: i64) -> (i64, u32) {
    let (y, m, _) = civil_from_days(day);
    (y, m)
}

fn random_uid() -> String {
    let mut b = [0u8; 16];
    syscall::random(&mut b);
    let mut s = String::new();
    for x in b {
        let _ = core::fmt::Write::write_fmt(&mut s, format_args!("{x:02x}"));
    }
    s + "@foddios"
}

/// A name that can be a file's on every disk.
fn file_name(s: &str) -> String {
    let bad = |c: char| c.is_control() || "\\/:*?\"<>|".contains(c);
    let s: String = s.chars().map(|c| if bad(c) { ' ' } else { c }).take(60).collect();
    let s = s.trim().trim_end_matches('.');
    String::from(if s.is_empty() { "calendar" } else { s })
}

pub fn error_text(lang: Lang, e: Error) -> &'static str {
    tr(
        lang,
        match e {
            Error::Offline => "calendar.error.offline",
            Error::NoServer => "calendar.error.no_server",
            Error::Connect | Error::Busy => "calendar.error.connect",
            Error::Tls => "calendar.error.tls",
            Error::SignIn => "calendar.error.sign_in",
            Error::Denied => "calendar.error.denied",
            Error::NotFound => "calendar.error.not_found",
            Error::Changed => "calendar.error.changed",
            Error::TooBig => "calendar.error.too_big",
            Error::NotCalendar => "calendar.error.not_calendar",
            Error::Http(_) | Error::Protocol => "calendar.error.server",
        },
    )
}

impl App {
    pub fn tr(&self, key: &'static str) -> &'static str {
        tr(self.lang, key)
    }

    /// Now on the clock of this computer, in seconds.
    pub fn wall(&self) -> i64 {
        zone_from_utc(&self.zone, self.now)
    }

    pub fn today(&self) -> i64 {
        self.wall().div_euclid(DAY)
    }

    pub fn microsoft(&self) -> bool {
        work::microsoft(self.test).is_some()
    }

    /// The days on the screen: the first and how many.
    pub fn span(&self) -> (i64, i64) {
        match self.mode {
            Mode::Day => (self.day, 1),
            Mode::Week => (self.day - (weekday(self.day) as i64 + 6) % 7, 7),
            Mode::Month => (month_start(month_of(self.day)), 42),
        }
    }

    /// Works out again what is on the screen.
    fn recompute(&mut self) {
        let (first, days) = self.span();
        self.shown.clear();
        self.mini_busy = [false; 42];
        let mini = month_start(self.mini);
        for c in self.store.calendars.iter().filter(|c| c.visible) {
            for o in c.data.occurrences(first * DAY, (first + days) * DAY, &self.zone) {
                let e = &c.data.events[o.event];
                self.shown.push(Shown {
                    calendar: c.id,
                    color: c.color,
                    all_day: e.all_day,
                    title: if e.title.is_empty() {
                        String::from(tr(self.lang, "calendar.untitled"))
                    } else {
                        e.title.clone()
                    },
                    place: e.location.clone(),
                    start: o.start,
                    end: o.end,
                    event: o.event,
                    own: o.own,
                });
            }
            for o in c.data.occurrences(mini * DAY, (mini + 42) * DAY, &self.zone) {
                let last = (o.end - 1).max(o.start).div_euclid(DAY);
                for d in o.start.div_euclid(DAY)..=last {
                    if let Some(b) = self.mini_busy.get_mut((d - mini).max(0) as usize) {
                        *b |= d >= mini;
                    }
                }
            }
        }
        // Longest first, so events over several days line up.
        self.shown.sort_by_key(|s| {
            let long = s.all_day || s.end - s.start >= DAY;
            (!long, if long { s.start.div_euclid(DAY) } else { s.start }, s.start - s.end)
        });
        (self.hover, self.pressed) = (None, None);
    }

    fn save_reminders(&mut self) {
        self.reminders_for = self.today();
        let (now, zone) = (self.now, self.zone);
        self.store.save_reminders(now, &zone);
    }

    /// After the events of a calendar changed.
    fn changed(&mut self, calendar: u32) {
        if !self.store.save_events(calendar, self.now) {
            self.note = String::from(self.tr("calendar.not_saved"));
        }
        self.save_reminders();
        self.recompute();
    }

    pub fn go(&mut self, day: i64) {
        self.day = day;
        self.mini = month_of(day);
        self.recompute();
    }

    fn step(&mut self, n: i64) {
        let day = match self.mode {
            Mode::Day => self.day + n,
            Mode::Week => self.day + 7 * n,
            Mode::Month => {
                let (y, m) = add_months(month_of(self.day), n);
                let d = civil_from_days(self.day).2.min(month_days(y, m));
                days_from_civil(y, m, d)
            }
        };
        self.go(day);
    }

    fn set_mode(&mut self, m: Mode) {
        self.mode = m;
        println!("calendar: view {m:?}");
        self.recompute();
    }

    /// The calendar new events go to: a visible one that can be written.
    fn default_calendar(&self) -> Option<u32> {
        let good = |c: &&Cal| c.writable();
        let mut all = self.store.calendars.iter();
        all.clone().filter(good).find(|c| c.visible).or_else(|| all.find(good)).map(|c| c.id)
    }

    fn open(&mut self, d: Dialog) {
        self.problem = None;
        self.saving = false;
        self.focus = None;
        self.dialog = Some(d);
    }

    fn open_form(&mut self, f: Form) {
        self.open(Dialog::Form(Box::new(f)));
        self.focus = Some(Field::Title);
    }

    fn close_dialog(&mut self) {
        // A change already on its way to the server still counts.
        if let Some(Dialog::Code { .. }) = &self.dialog {
            work::cancel_sign_in();
        }
        if let Some(Dialog::Connect(c)) = &mut self.dialog {
            foddi_online::wipe(&mut c.password);
            foddi_online::wipe(&mut c.address);
        }
        self.dialog = None;
        self.connecting = None;
        self.problem = None;
        self.saving = false;
        self.focus = None;
    }

    fn new_event(&mut self, start: i64, all_day: bool) {
        match self.default_calendar() {
            Some(c) => self.open_form(Form::new(start, all_day, c)),
            None => self.note = String::from(self.tr("calendar.none_writable")),
        }
    }

    // ---- accounts -------------------------------------------------------

    fn login(&self, account: u32) -> Option<Login> {
        let a = self.store.account(account)?;
        Some(Login {
            account,
            kind: a.kind,
            address: a.address.clone(),
            user: a.user.clone(),
            secret: String::from(self.secrets.get(account)?),
        })
    }

    fn sync_one(&mut self, calendar: u32) {
        let Some(c) = self.store.calendar(calendar) else { return };
        let account = c.account;
        let Some(login) = self.login(account) else {
            if let Some(a) = self.store.account_mut(account) {
                a.error = Some(Error::SignIn);
            }
            return;
        };
        let (remote, etag, have) = (c.remote.clone(), c.etag.clone(), c.data.events.clone());
        self.syncing += 1;
        work::ask(Job::Sync { login, calendar, remote, etag, have });
    }

    fn sync_all(&mut self) {
        self.last_sync = self.now;
        let ids: Vec<u32> =
            self.store.calendars.iter().filter(|c| c.account != 0).map(|c| c.id).collect();
        ids.into_iter().for_each(|id| self.sync_one(id));
    }

    /// Asks for the calendars of the account in `connecting`.
    fn discover(&mut self, a: Account, secret: String) {
        let login = Login {
            account: a.id,
            kind: a.kind,
            address: a.address.clone(),
            user: a.user.clone(),
            secret: secret.clone(),
        };
        self.connecting = Some((a, secret));
        work::ask(Job::Discover(login));
    }

    fn connect(&mut self) {
        let lang = self.lang;
        let next = self.store.next_id();
        let Some(Dialog::Connect(c)) = &mut self.dialog else { return };
        if c.busy {
            return;
        }
        let link = matches!(c.service, Service::Google | Service::Link | Service::Microsoft);
        let address = match c.service {
            Service::ICloud => Some(String::from("https://caldav.icloud.com/")),
            _ if link => caldav::feed_address(&c.address),
            _ => caldav::start_address(&c.address),
        };
        let Some(address) = address.filter(|_| {
            (link || !(c.user.trim().is_empty() || c.password.is_empty()))
                && (c.service == Service::ICloud || !c.address.trim().is_empty())
        }) else {
            self.problem = Some(tr(lang, "calendar.connect.incomplete"));
            return;
        };
        let host = foddi_online::split(&address).map_or("", |s| s.0);
        let name = String::from(match c.service {
            Service::Google => "Google",
            Service::Microsoft => "Microsoft",
            Service::ICloud => "iCloud",
            _ => host,
        });
        let account = Account {
            id: c.again.unwrap_or(next),
            kind: if link { Kind::Link } else { Kind::CalDav },
            name,
            address: if link { String::from(host) } else { address.clone() },
            user: String::from(c.user.trim()),
            error: None,
        };
        let secret = if link { address } else { c.password.clone() };
        c.busy = true;
        self.problem = None;
        self.discover(account, secret);
    }

    fn sign_in(&mut self, again: Option<u32>) {
        self.open(Dialog::Code { again, url: String::new(), code: String::new(), qr: None });
        work::ask(Job::SignIn);
    }

    /// The account `id` asks for its password again.
    fn again(&mut self, id: u32) {
        let Some(a) = self.store.account(id).cloned() else { return };
        if a.kind == Kind::Microsoft {
            return self.sign_in(Some(id));
        }
        let service = match a.kind {
            Kind::Link => Service::Link,
            _ if a.address.contains(".icloud.com") => Service::ICloud,
            _ => Service::CalDav,
        };
        self.open(Dialog::Connect(Connecting {
            service,
            address: if a.kind == Kind::Link { String::new() } else { a.address },
            user: a.user,
            password: String::new(),
            again: Some(id),
            busy: false,
        }));
        self.focus = Some(if a.kind == Kind::Link { Field::Address } else { Field::Password });
    }

    /// The calendars of the account being connected arrived.
    fn connected(&mut self, account: u32, found: Vec<caldav::Remote>) {
        if self.connecting.as_ref().is_none_or(|(a, _)| a.id != account) {
            return;
        }
        let Some((a, secret)) = self.connecting.take() else { return };
        let target = a.target();
        let single = a.kind == Kind::Link;
        let service = a.name.clone();
        match self.store.account_mut(a.id) {
            Some(old) => *old = a,
            None => self.store.accounts.push(a),
        }
        let count = found.len();
        for r in found {
            let old = |c: &&mut Cal| c.account == account && (single || c.remote == r.id);
            if let Some(c) = self.store.calendars.iter_mut().find(old) {
                c.read_only = r.read_only;
                c.etag.clear();
                continue;
            }
            let id = self.store.next_id();
            let color = r.color.unwrap_or(COLORS[self.store.calendars.len() % COLORS.len()]);
            self.store.calendars.push(Cal {
                id,
                account,
                color,
                visible: true,
                read_only: r.read_only,
                name: if r.name.trim().is_empty() { service.clone() } else { r.name },
                remote: r.id,
                etag: String::new(),
                data: Calendar::default(),
                damaged: false,
            });
        }
        println!("calendar: account connected, {count} calendars");
        if !self.store.save() {
            // Nothing would find the password again.
            self.secrets.remove(account);
            self.secrets.remember(account, secret);
            self.note = String::from(self.tr("calendar.not_saved"));
        } else if self.secrets.put(account, &target, secret) {
            println!("calendar: account {account} stays signed in");
        } else if self.secrets.lasting() {
            self.note = String::from(self.tr("calendar.not_kept"));
        }
        self.close_dialog();
        let ids: Vec<u32> =
            self.store.calendars.iter().filter(|c| c.account == account).map(|c| c.id).collect();
        ids.into_iter().for_each(|id| self.sync_one(id));
        self.recompute();
    }

    /// An answer from the network thread.
    fn done(&mut self, d: Done) {
        match d {
            Done::Code { url, code } => {
                if let Some(Dialog::Code { url: u, code: c, qr, .. }) = &mut self.dialog {
                    *qr = QrCode::encode(url.as_bytes()).map(Box::new);
                    (*u, *c) = (url, code);
                    println!("calendar: a sign-in code is shown");
                }
            }
            Done::SignedIn(Ok(token)) => {
                let Some(Dialog::Code { again, .. }) = &self.dialog else { return };
                let id = again.unwrap_or(self.store.next_id());
                self.discover(
                    Account {
                        id,
                        kind: Kind::Microsoft,
                        name: String::from("Microsoft"),
                        address: String::new(),
                        user: String::new(),
                        error: None,
                    },
                    token,
                );
            }
            Done::SignedIn(Err(e)) => {
                println!("calendar: sign-in failed: {e:?}");
                if matches!(self.dialog, Some(Dialog::Code { .. })) {
                    self.problem = Some(match e {
                        Error::Denied => self.tr("calendar.code.denied"),
                        Error::SignIn => self.tr("calendar.code.expired"),
                        e => error_text(self.lang, e),
                    });
                }
            }
            Done::Found { account, result } => match result {
                Ok(found) => self.connected(account, found),
                Err(e) => {
                    println!("calendar: account not connected: {e:?}");
                    if self.connecting.take().is_some() {
                        self.problem = Some(error_text(self.lang, e));
                        if let Some(Dialog::Connect(c)) = &mut self.dialog {
                            c.busy = false;
                        }
                    }
                }
            },
            Done::Synced { calendar, result } => {
                self.syncing = self.syncing.saturating_sub(1);
                self.synced(calendar, result);
            }
            Done::Saved { calendar, result } => self.saved(calendar, result),
            Done::Token { account, token } => match &mut self.connecting {
                // Services take back the first token when they give a new one.
                Some((a, secret)) if a.id == account => {
                    foddi_online::wipe(secret);
                    *secret = token;
                }
                _ => {
                    if let Some(target) = self.store.account(account).map(Account::target) {
                        self.secrets.put(account, &target, token);
                    }
                }
            },
        }
    }

    fn synced(&mut self, calendar: u32, result: Result<Option<(Vec<Event>, String)>, Error>) {
        // It may have been removed in the meantime.
        let Some(c) = self.store.calendar_mut(calendar) else { return };
        let account = c.account;
        let mut error = None;
        match result {
            Ok(None) => println!("calendar: calendar {calendar} is up to date"),
            Ok(Some((events, etag))) => {
                println!("calendar: calendar {calendar} synced, {} events", events.len());
                c.data.events = events;
                let tag = c.etag != etag;
                c.etag = etag;
                self.changed(calendar);
                if tag {
                    self.store.save();
                }
            }
            Err(e) => {
                println!("calendar: calendar {calendar} not synced: {e:?}");
                error = Some(e);
            }
        }
        if let Some(a) = self.store.account_mut(account) {
            a.error = error;
        }
    }

    fn saved(&mut self, calendar: u32, result: Result<(), Error>) {
        let after = self.after.take();
        match result {
            Ok(()) => {
                println!("calendar: change saved online in calendar {calendar}");
                match after {
                    Some(After::Put { calendar, events }) => self.put_here(calendar, events),
                    Some(After::Delete { calendar, uid }) => {
                        if let Some(c) = self.store.calendar_mut(calendar) {
                            c.data.remove(&uid);
                            self.changed(calendar);
                        }
                    }
                    None => {}
                }
                if self.saving {
                    self.close_dialog();
                }
                // The server's own copy, with its new version tag.
                self.sync_one(calendar);
            }
            Err(e) => {
                println!("calendar: change not saved online: {e:?}");
                let text = error_text(self.lang, e);
                if self.saving {
                    self.saving = false;
                    self.problem = Some(text);
                } else {
                    self.note = String::from(text);
                }
                if e == Error::Changed {
                    self.sync_one(calendar);
                }
            }
        }
    }

    // ---- changes --------------------------------------------------------

    fn put_here(&mut self, calendar: u32, events: Vec<Event>) {
        if let Some(c) = self.store.calendar_mut(calendar)
            && let Some(uid) = events.first().map(|e| e.uid.clone())
        {
            c.data.remove(&uid);
            c.data.events.extend(events);
            self.changed(calendar);
        }
    }

    /// Whether the calendar is online, and how to sign in to it.
    fn online(&mut self, calendar: u32) -> Result<Option<(Login, String)>, ()> {
        let Some(c) = self.store.calendar(calendar).filter(|c| c.writable()) else {
            self.problem = Some(self.tr("calendar.error.denied"));
            return Err(());
        };
        if c.account == 0 {
            return Ok(None);
        }
        let remote = c.remote.clone();
        match self.login(c.account) {
            Some(l) => Ok(Some((l, remote))),
            None => {
                self.problem = Some(self.tr("calendar.error.sign_in"));
                Err(())
            }
        }
    }

    /// Saves the parts of an event, online first when its calendar is.
    fn put(&mut self, calendar: u32, events: Vec<Event>, old: Option<Box<Event>>) {
        // One change at a time.
        if self.saving || self.after.is_some() {
            return;
        }
        match self.online(calendar) {
            Err(()) => {}
            Ok(None) => {
                self.put_here(calendar, events);
                println!("calendar: event saved");
                self.close_dialog();
            }
            Ok(Some((login, remote))) => {
                self.saving = true;
                self.problem = None;
                self.after = Some(After::Put { calendar, events: events.clone() });
                work::ask(Job::Save {
                    login,
                    calendar,
                    remote,
                    change: Change::Put { events, old },
                });
            }
        }
    }

    fn save_form(&mut self) {
        let Some(Dialog::Form(f)) = &self.dialog else { return };
        let new = match f.event(random_uid, &self.zone) {
            Ok(e) => e,
            Err(p) => {
                self.problem = Some(match p {
                    form::Problem::Time => self.tr("calendar.form.bad_time"),
                    form::Problem::Order => self.tr("calendar.form.bad_order"),
                });
                return;
            }
        };
        let (calendar, old) = (f.calendar, f.editing.as_ref().map(|e| Box::new(e.old.clone())));
        let Some(c) = self.store.calendar(calendar) else { return };
        let events = form::resource(&c.data, &new, &self.zone);
        self.put(calendar, events, old);
    }

    fn delete(&mut self, p: Picked, only: bool) {
        if self.saving || self.after.is_some() {
            return;
        }
        let Some(c) = self.store.calendar(p.calendar) else { return };
        if only && p.series() {
            let mut data = Calendar { events: c.data.resource(&p.event.uid).cloned().collect() };
            let series = data.events.iter().position(|e| e.rule.is_some());
            if let Some(i) = series {
                data.remove_occurrence(i, p.own, &self.zone);
                data.events.sort_by_key(|e| e.instead_of.is_some());
                self.put(p.calendar, data.events, Some(p.event));
            }
            return;
        }
        // One changed occurrence of a series: the series loses that day.
        if let Some((own, _)) = &p.event.instead_of {
            let own = *own;
            let mut data = Calendar { events: c.data.resource(&p.event.uid).cloned().collect() };
            if let Some(i) = data.events.iter().position(|e| e.rule.is_some()) {
                data.remove_occurrence(i, own, &self.zone);
                data.events.sort_by_key(|e| e.instead_of.is_some());
                self.put(p.calendar, data.events, Some(p.event));
                return;
            }
        }
        match self.online(p.calendar) {
            Err(()) => {}
            Ok(None) => {
                if let Some(c) = self.store.calendar_mut(p.calendar) {
                    c.data.remove(&p.event.uid);
                }
                self.changed(p.calendar);
                println!("calendar: event deleted");
                self.close_dialog();
            }
            Ok(Some((login, remote))) => {
                self.saving = true;
                self.after = Some(After::Delete { calendar: p.calendar, uid: p.event.uid.clone() });
                let change = Change::Delete(p.event);
                work::ask(Job::Save { login, calendar: p.calendar, remote, change });
            }
        }
    }

    fn edit(&mut self, p: &Picked, only: bool) {
        // A changed occurrence keeps standing in for its day.
        let own = (only && p.series()).then_some(p.own);
        let f = Form::edit(&p.event, own, p.calendar, &self.zone);
        self.open_form(f);
    }

    /// Shows an event that Mail handed over in the form, as a new one. What
    /// the user is writing here is not thrown away for it.
    fn take_incoming(&mut self) -> bool {
        if self.dialog.is_some() {
            return false;
        }
        let Some(e) = self.store.incoming() else { return false };
        let Some(calendar) = self.default_calendar() else {
            self.note = String::from(self.tr("calendar.none_writable"));
            return true;
        };
        println!("calendar: an event from Mail");
        let mut f = Form::edit(&e, None, calendar, &self.zone);
        f.editing = None;
        // How it repeats is kept only as far as the form can say it.
        if f.repeat == form::Repeat::Other {
            f.repeat = form::Repeat::Never;
        }
        self.go(f.start_day);
        self.open_form(f);
        true
    }

    // ---- files ----------------------------------------------------------

    fn find_files(&mut self) {
        if self.usb.is_none() {
            self.usb = Mount::connect(VFS, "usb", USB_BUF).ok();
        }
        let mut all = Vec::new();
        for (usb, m) in [(false, self.store.disk.as_mut()), (true, self.usb.as_mut())] {
            if let Some(m) = m {
                all.extend(store::find_files(m).into_iter().map(|path| Found { usb, path }));
            }
        }
        println!("calendar: {} calendar files found", all.len());
        self.open(Dialog::Import(all));
    }

    fn import(&mut self, i: usize) {
        let Some(Dialog::Import(files)) = &self.dialog else { return };
        let Some(Found { usb, path }) = files.get(i) else { return };
        let m = if *usb { self.usb.as_mut() } else { self.store.disk.as_mut() };
        let file = m
            .and_then(|m| store::read(m, path).ok().flatten())
            .ok_or(Error::NotFound)
            .and_then(|b| work::parse_file(&b));
        let file = match file {
            Ok(f) if f.events.is_empty() => {
                self.problem = Some(self.tr("calendar.import.empty"));
                return;
            }
            Ok(f) => f,
            Err(e) => {
                println!("calendar: file not imported: {e:?}");
                self.problem = Some(error_text(self.lang, e));
                return;
            }
        };
        let name = path.rsplit('/').next().unwrap_or("");
        let name = String::from(&name[..name.len() - 4]);
        // A whole calendar becomes one of its own; an invitation or a few
        // events go to the first calendar of this computer.
        let local = self.store.calendars.iter().find(|c| c.account == 0 && c.writable());
        let id = match local.filter(|_| file.events.len() <= 3 && file.name.is_none()) {
            Some(c) => c.id,
            None => {
                let name = file.name.clone().filter(|n| !n.trim().is_empty()).unwrap_or(name);
                // The same calendar exported again is brought up to date.
                let old = self
                    .store
                    .calendars
                    .iter()
                    .find(|c| c.account == 0 && c.writable() && c.name == store::clean(&name));
                match old {
                    Some(c) => c.id,
                    None => self.new_calendar(&name),
                }
            }
        };
        let first = file.events.iter().map(|e| e.start).max();
        let Some(c) = self.store.calendar_mut(id) else { return };
        let (added, replaced) = c.data.import(file.events);
        println!(
            "calendar: imported {added} events, replaced {replaced}, skipped {}",
            file.skipped
        );
        self.store.save();
        self.close_dialog();
        let mut buf = [0u8; 160];
        let n = alloc::format!("{}", added + replaced);
        self.note =
            String::from(foddi_locale::tr_fmt(self.lang, "calendar.imported", &n, &mut buf));
        // One event: show it.
        if let Some(t) = first.filter(|_| added + replaced == 1) {
            (self.day, self.mini) = (t.div_euclid(DAY), month_of(t.div_euclid(DAY)));
        }
        self.changed(id);
    }

    fn new_calendar(&mut self, name: &str) -> u32 {
        let id = self.store.next_id();
        self.store.calendars.push(Cal {
            id,
            account: 0,
            color: COLORS[self.store.calendars.len() % COLORS.len()],
            visible: true,
            read_only: false,
            name: store::clean(name),
            remote: String::new(),
            etag: String::new(),
            data: Calendar::default(),
            damaged: false,
        });
        id
    }

    fn export(&mut self, id: u32) {
        let Some(c) = self.store.calendar(id) else { return };
        let text = ics::write(Some(&c.name), c.data.events.iter(), self.now, false);
        let file = file_name(&c.name);
        let saved = self.store.disk.as_mut().and_then(|m| {
            let home = Home::load(m).ok()?;
            home.make(m, CALENDARS).ok()?;
            let path = alloc::format!("{}/{CALENDARS}/{file}.ics", home.as_str());
            m.save(&path, text.as_bytes()).ok().map(|()| path)
        });
        println!(
            "calendar: calendar {id} {}",
            if saved.is_some() { "exported" } else { "not exported" }
        );
        self.close_dialog();
        self.note = if let Some(path) = saved {
            let mut buf = [0u8; 256];
            String::from(foddi_locale::tr_fmt(self.lang, "calendar.exported", &path, &mut buf))
        } else {
            String::from(self.tr("calendar.not_saved"))
        };
    }

    /// Takes a calendar away; of an online one, the whole account leaves
    /// this computer (nothing changes on the server).
    fn remove(&mut self, id: u32) {
        let account = self.store.calendar(id).map_or(0, |c| c.account);
        let ids: Vec<u32> = if account == 0 {
            alloc::vec![id]
        } else {
            let mine = self.store.calendars.iter().filter(|c| c.account == account);
            mine.map(|c| c.id).collect()
        };
        ids.into_iter().for_each(|id| self.store.remove_calendar(id));
        self.store.accounts.retain(|a| a.id != account);
        let forgotten = self.secrets.remove(account);
        if !forgotten {
            self.note = String::from(self.tr("calendar.not_forgotten"));
        }
        println!("calendar: calendar removed");
        self.store.save();
        self.close_dialog();
        self.save_reminders();
        self.recompute();
    }

    // ---- input ----------------------------------------------------------

    pub fn text(&self, f: Field) -> &str {
        match (&self.dialog, f) {
            (Some(Dialog::Form(x)), Field::Title) => &x.title,
            (Some(Dialog::Form(x)), Field::StartTime) => &x.start_time,
            (Some(Dialog::Form(x)), Field::EndTime) => &x.end_time,
            (Some(Dialog::Form(x)), Field::Location) => &x.location,
            (Some(Dialog::Form(x)), Field::Notes) => &x.notes,
            (Some(Dialog::Connect(x)), Field::Address) => &x.address,
            (Some(Dialog::Connect(x)), Field::User) => &x.user,
            (Some(Dialog::Connect(x)), Field::Password) => &x.password,
            (Some(Dialog::Calendar { name, .. }), Field::Name) => name,
            _ => "",
        }
    }

    fn text_mut(&mut self, f: Field) -> Option<&mut String> {
        Some(match (self.dialog.as_mut()?, f) {
            (Dialog::Form(x), Field::Title) => &mut x.title,
            (Dialog::Form(x), Field::StartTime) => &mut x.start_time,
            (Dialog::Form(x), Field::EndTime) => &mut x.end_time,
            (Dialog::Form(x), Field::Location) => &mut x.location,
            (Dialog::Form(x), Field::Notes) => &mut x.notes,
            (Dialog::Connect(x), Field::Address) => &mut x.address,
            (Dialog::Connect(x), Field::User) => &mut x.user,
            (Dialog::Connect(x), Field::Password) => &mut x.password,
            (Dialog::Calendar { name, .. }, Field::Name) => name,
            _ => return None,
        })
    }

    fn type_text(&mut self, s: &str) {
        let Some(f) = self.focus.filter(|_| !self.saving) else { return };
        let max = match f {
            Field::Notes => 8000,
            Field::StartTime | Field::EndTime => 8,
            Field::Address => 2000,
            _ => 300,
        };
        let Some(t) = self.text_mut(f) else { return };
        for c in s.chars() {
            let ok = !c.is_control() || (f == Field::Notes && c == '\n');
            if ok && t.len() + c.len_utf8() <= max {
                t.push(c);
            }
        }
        self.caret = true;
        self.problem = None;
    }

    /// What Enter does in the dialog.
    fn confirm(&mut self) {
        match &self.dialog {
            Some(Dialog::Form(_)) => self.save_form(),
            Some(Dialog::Connect(_)) => self.connect(),
            Some(Dialog::Calendar { .. }) => self.rename(),
            Some(Dialog::Card(p)) => {
                let good = self.store.calendar(p.calendar).is_some_and(|c| c.writable());
                if good && !p.event.cancelled {
                    self.act(Target::Edit);
                }
            }
            Some(Dialog::Which { .. }) => self.act(Target::OnlyThis),
            _ => {}
        }
    }

    fn rename(&mut self) {
        let Some(Dialog::Calendar { id, name, .. }) = &self.dialog else { return };
        let (id, name) = (*id, store::clean(name.trim()));
        if let Some(c) = self.store.calendar_mut(id)
            && !name.is_empty()
            && c.name != name
        {
            c.name = name;
            self.store.save();
        }
        self.close_dialog();
    }

    fn key(&mut self, d: &Display, k: u32) {
        if self.dialog.is_none() {
            match key::plain(k) {
                key::LEFT | key::PAGE_UP => self.step(-1),
                key::RIGHT | key::PAGE_DOWN => self.step(1),
                key::HOME => self.go(self.today()),
                key::UP => self.scroll -= 48,
                key::DOWN => self.scroll += 48,
                _ => match char::from_u32(k).map(|c| c.to_ascii_lowercase()) {
                    Some('n') => self.act(Target::New),
                    Some('t') => self.act(Target::Today),
                    Some('d') | Some('1') => self.set_mode(Mode::Day),
                    Some('w') | Some('2') => self.set_mode(Mode::Week),
                    Some('m') | Some('3') => self.set_mode(Mode::Month),
                    _ => {}
                },
            }
            return;
        }
        match key::plain(k) {
            key::ESCAPE => match &mut self.dialog {
                Some(Dialog::Form(f)) if f.open.is_some() => f.open = None,
                _ => self.close_dialog(),
            },
            key::DELETE => {
                if let Some(Dialog::Card(p)) = &self.dialog
                    && self.store.calendar(p.calendar).is_some_and(|c| c.writable())
                {
                    self.act(Target::Delete);
                }
            }
            key::ENTER if self.focus == Some(Field::Notes) => self.type_text("\n"),
            key::ENTER => self.confirm(),
            key::BACKSPACE => {
                if let Some(t) = self.focus.filter(|_| !self.saving).and_then(|f| self.text_mut(f))
                {
                    t.pop();
                    self.caret = true;
                }
            }
            key::TAB => {
                let all = &self.layout.fields;
                if !all.is_empty() {
                    let at = all.iter().position(|f| Some(*f) == self.focus);
                    self.focus = Some(all[at.map_or(0, |i| (i + 1) % all.len())]);
                    self.caret = true;
                }
            }
            k if k == key::CTRL | 'v' as u32 => {
                let mut buf = core::mem::take(&mut self.clip);
                buf.resize(8192, 0);
                let n = d.clipboard(&mut buf).map_or(0, |r| r.0.min(buf.len()));
                self.type_text(String::from_utf8_lossy(&buf[..n]).trim_end_matches('\u{fffd}'));
                // It may have been a password.
                buf.fill(0);
                self.clip = buf;
            }
            k => {
                if let Some(c) = char::from_u32(k).filter(|c| !c.is_control() && k < 0xe000) {
                    self.type_text(c.encode_utf8(&mut [0; 4]));
                }
            }
        }
    }

    pub fn target_at(&self, x: i32, y: i32) -> Option<Target> {
        self.layout.hits.iter().rev().find(|(r, _)| r.contains(x, y)).map(|h| h.1)
    }

    /// The time under the pointer in the grid of hours.
    fn grid_time(&self) -> i64 {
        let g = self.layout.grid;
        let (first, days) = self.span();
        let col = ((self.pointer.0 - g.x) as i64 * days / g.w.max(1) as i64).clamp(0, days - 1);
        let half = (self.pointer.1 - g.y + self.scroll) / (view::HOUR_H / 2);
        (first + col) * DAY + half.clamp(0, 47) as i64 * 1800
    }

    fn act(&mut self, t: Target) {
        // While the server is asked, only closing works.
        if self.saving && !matches!(t, Target::Close) {
            return;
        }
        match t {
            Target::Today => self.go(self.today()),
            Target::Prev => self.step(-1),
            Target::Next => self.step(1),
            Target::Mode(m) => self.set_mode(m),
            Target::New => {
                let slot = form::next_slot(self.wall());
                let at = if self.day == self.today() { slot } else { self.day * DAY + 9 * 3600 };
                self.new_event(at, false);
            }
            Target::MiniPrev => {
                self.mini = add_months(self.mini, -1);
                self.recompute();
            }
            Target::MiniNext => {
                self.mini = add_months(self.mini, 1);
                self.recompute();
            }
            Target::MiniDay(d) => self.go(d),
            Target::Toggle(id) => {
                if let Some(c) = self.store.calendar_mut(id) {
                    c.visible = !c.visible;
                    self.store.save();
                    self.save_reminders();
                    self.recompute();
                }
            }
            Target::CalendarMenu(id) => {
                if let Some(c) = self.store.calendar(id) {
                    let name = c.name.clone();
                    self.open(Dialog::Calendar { id, name, sure: false });
                }
            }
            Target::Again(id) => self.again(id),
            Target::AddCalendar => self.open(Dialog::Add),
            Target::Import => self.find_files(),
            Target::Refresh => {
                if self.syncing == 0 {
                    self.note.clear();
                    self.sync_all();
                }
            }
            Target::Shown(i) => {
                let Some(s) = self.shown.get(i).cloned() else { return };
                let event =
                    self.store.calendar(s.calendar).and_then(|c| c.data.events.get(s.event));
                if let Some(event) = event.cloned().map(Box::new) {
                    self.open(Dialog::Card(Picked {
                        calendar: s.calendar,
                        event,
                        start: s.start,
                        end: s.end,
                        own: s.own,
                    }));
                }
            }
            Target::DayNumber(d) => {
                self.mode = Mode::Day;
                self.go(d);
            }
            Target::DayCell(d) => {
                if self.mode == Mode::Month {
                    let hour = if d == self.today() {
                        form::next_slot(self.wall()).rem_euclid(DAY)
                    } else {
                        9 * 3600
                    };
                    self.new_event(d * DAY + hour, false);
                } else {
                    self.new_event(d * DAY, true);
                }
            }
            Target::Grid => self.new_event(self.grid_time(), false),
            Target::Panel => {
                if let Some(Dialog::Form(f)) = &mut self.dialog {
                    f.open = None;
                }
            }
            Target::Outside => {
                // Something typed is not thrown away by a stray click.
                if !matches!(self.dialog, Some(Dialog::Form(_) | Dialog::Connect(_))) {
                    self.close_dialog();
                }
            }
            Target::Close => self.close_dialog(),
            Target::Edit | Target::Delete => {
                let Some(Dialog::Card(p)) = &self.dialog else { return };
                let (p, delete) = (p.clone(), t == Target::Delete);
                if p.series() {
                    self.open(Dialog::Which { of: p, delete });
                } else if delete {
                    self.delete(p, false);
                } else {
                    self.edit(&p, false);
                }
            }
            Target::OnlyThis | Target::Series => {
                let Some(Dialog::Which { of, delete }) = &self.dialog else { return };
                let (p, delete, only) = (of.clone(), *delete, t == Target::OnlyThis);
                if delete { self.delete(p, only) } else { self.edit(&p, only) }
            }
            Target::Field(f) => {
                self.focus = Some(f);
                self.caret = true;
            }
            Target::Service(s) => {
                self.open(Dialog::Connect(Connecting {
                    service: s,
                    address: String::new(),
                    user: String::new(),
                    password: String::new(),
                    again: None,
                    busy: false,
                }));
                self.focus = Some(if s == Service::ICloud { Field::User } else { Field::Address });
            }
            Target::SignIn => self.sign_in(None),
            Target::Connect => self.connect(),
            Target::Save => self.confirm(),
            Target::File(i) => self.import(i),
            Target::Color(i) => {
                let Some(Dialog::Calendar { id, .. }) = &self.dialog else { return };
                let id = *id;
                if let Some(c) = self.store.calendar_mut(id) {
                    c.color = COLORS[i];
                    self.store.save();
                    self.recompute();
                }
            }
            Target::Export => {
                let Some(Dialog::Calendar { id, .. }) = &self.dialog else { return };
                self.export(*id);
            }
            Target::Remove => {
                if let Some(Dialog::Calendar { sure, .. }) = &mut self.dialog {
                    *sure = true;
                }
            }
            Target::ConfirmRemove => {
                let Some(Dialog::Calendar { id, .. }) = &self.dialog else { return };
                self.remove(*id);
            }
            t => self.act_form(t),
        }
    }

    fn act_form(&mut self, t: Target) {
        let writable: Vec<u32> =
            self.store.calendars.iter().filter(|c| c.writable()).map(|c| c.id).collect();
        let Some(Dialog::Form(f)) = &mut self.dialog else { return };
        self.problem = None;
        match t {
            Target::AllDay => f.all_day = !f.all_day,
            Target::Open(l) => {
                f.month = month_of(if l == List::EndDay { f.end_day } else { f.start_day });
                f.open = if f.open == Some(l) { None } else { Some(l) };
            }
            Target::Pick(i) => {
                match f.open {
                    Some(List::Repeat) => f.repeat = form::REPEATS[i],
                    Some(List::Alarm) => f.alarm = form::ALARMS[i],
                    Some(List::Calendar) => f.calendar = writable[i],
                    _ => {}
                }
                f.open = None;
            }
            Target::PickDay(d) => {
                if f.open == Some(List::EndDay) {
                    f.end_day = d;
                } else {
                    f.set_start_day(d);
                }
                f.open = None;
            }
            Target::PickPrev => f.month = add_months(f.month, -1),
            Target::PickNext => f.month = add_months(f.month, 1),
            _ => {}
        }
    }

    /// Handles an input event; returns whether to draw again.
    fn input(&mut self, d: &Display, e: &display::Event) -> bool {
        if e.is(EventKind::Key) {
            self.key(d, e.code);
            return true;
        }
        if e.is(EventKind::Scroll) {
            let by = e.code as i32 * 48;
            if self.dialog.is_none() {
                if e.x < view::SIDE_W {
                    self.side_scroll += by;
                } else if self.mode == Mode::Month {
                    self.step((e.code as i32).signum() as i64);
                } else {
                    self.scroll += by;
                }
                return true;
            }
            return false;
        }
        let target = if e.is(EventKind::Leave) { None } else { self.target_at(e.x, e.y) };
        self.pointer = (e.x, e.y);
        if e.is(EventKind::MouseMove) || e.is(EventKind::Leave) {
            let new = target != self.hover;
            self.hover = target;
            return new;
        }
        if e.is(EventKind::ButtonDown) && e.code == 0 {
            (self.hover, self.pressed) = (target, target);
            return true;
        }
        if e.is(EventKind::ButtonUp) && e.code == 0 {
            if let Some(t) = self.pressed.take().filter(|t| Some(*t) == target) {
                self.act(t);
            }
            return true;
        }
        false
    }

    fn tick(&mut self) {
        self.now = work::now();
        self.zone = Zone::from_id(syscall::time_zone());
        if self.now - self.last_sync >= SYNC_EVERY && self.syncing == 0 {
            self.sync_all();
        }
        if self.reminders_for != self.today() {
            self.save_reminders();
        }
    }
}

fn exists(m: &mut Option<Mount>, path: &str) -> bool {
    let Some(m) = m.as_mut() else { return false };
    m.open(path).map(|f| m.close(f)).is_ok()
}

fn main() -> i32 {
    let lang = Lang::from_index(libfoddi::start_args()[0] & 0xff);
    let Ok(mut d) = Display::connect(0) else { return 1 };
    foddi_gfx::theme::apply(d.appearance);
    let f = Fonts::load();
    let flags = LAYER_NORMAL | FLAG_DECORATED | FLAG_RESIZABLE;
    let title = tr(lang, "app.calendar");
    let Ok(mut win) = d.create(W, H, PLACE_AUTO, PLACE_AUTO, flags, title) else { return 1 };
    let mut disk = Mount::connect(VFS, "disk", FS_BUF).ok();
    let test = exists(&mut disk, "calendar-test-server");
    let zone = Zone::from_id(syscall::time_zone());
    let now = work::now();
    let today = zone_from_utc(&zone, now).div_euclid(DAY);
    let mut app = App {
        lang,
        zone,
        w: W,
        h: H,
        store: Store::load(disk),
        usb: None,
        secrets: Secrets::open(AUTHD, AUTH_BUF),
        test,
        now,
        mode: Mode::Week,
        day: today,
        mini: month_of(today),
        mini_busy: [false; 42],
        shown: Vec::new(),
        scroll: 7 * view::HOUR_H + view::HOUR_H / 2,
        side_scroll: 0,
        dialog: None,
        problem: None,
        saving: false,
        focus: None,
        caret: true,
        note: String::new(),
        syncing: 0,
        last_sync: now,
        connecting: None,
        after: None,
        reminders_for: today,
        hover: None,
        pressed: None,
        pointer: (0, 0),
        layout: Layout::default(),
        clip: Vec::new(),
    };
    // Who was signed in still is, if `authd` kept the password.
    let mut signed_in = 0;
    for a in &app.store.accounts {
        signed_in += app.secrets.load(a.id, &a.target()) as usize;
    }
    if app.store.calendars.is_empty() {
        app.new_calendar(tr(lang, "calendar.personal"));
        app.store.save();
    }
    app.recompute();
    app.take_incoming();
    let draw = |app: &mut App, win: &mut display::Surface| {
        let (w, h) = (app.w, app.h);
        let mut c = Canvas::new(win.pixels(), w, h, w as usize);
        let layout = view::draw(&mut c, &f, app);
        // What was drawn may have been scrolled too far.
        let (scroll, side) = (app.scroll, app.side_scroll);
        if app.mode != Mode::Month {
            app.scroll = scroll.clamp(0, layout.max_scroll);
        }
        app.side_scroll = side.clamp(0, layout.max_side);
        app.layout = layout;
        if (scroll, side) != (app.scroll, app.side_scroll) {
            app.layout = view::draw(&mut c, &f, app);
        }
    };
    draw(&mut app, &mut win);
    let _ = d.present_all(&win);
    let _ = d.show(&win, true);
    println!(
        "calendar: ready ({} calendars, {} accounts, {signed_in} signed in{})",
        app.store.calendars.len(),
        app.store.accounts.len(),
        if test { ", test servers" } else { "" }
    );
    if work::start(d.notification, test) {
        app.sync_all();
    }
    app.save_reminders();
    let _ = ipc::notify_after(d.notification, CARET, CARET_MS);
    let _ = ipc::notify_after(d.notification, CLOCK, CLOCK_MS);

    loop {
        let Ok(bits) = d.wait() else { return 1 };
        let mut dirty = false;
        if bits & CARET != 0 {
            let _ = ipc::notify_after(d.notification, CARET, CARET_MS);
            app.caret = !app.caret;
            dirty |= app.focus.is_some();
        }
        if bits & CLOCK != 0 {
            let _ = ipc::notify_after(d.notification, CLOCK, CLOCK_MS);
            app.tick();
            app.take_incoming();
            dirty = true;
        }
        while let Some(r) = work::result() {
            app.done(r);
            dirty = true;
        }
        while let Some(e) = d.next_event() {
            if e.is(EventKind::Close) {
                println!("calendar: closed");
                return 0;
            }
            if e.is(EventKind::Resize) {
                let (w, h) = (e.x.max(MIN_W), e.y.max(MIN_H));
                if d.resize(&mut win, w, h).is_ok() {
                    (app.w, app.h) = (w, h);
                    (app.hover, app.pressed) = (None, None);
                    draw(&mut app, &mut win);
                    let _ = d.resized(&mut win);
                }
                continue;
            }
            if e.is(EventKind::Focus) {
                dirty |= e.code == 1 && app.take_incoming();
                continue;
            }
            if e.is(EventKind::AppearanceChanged) {
                foddi_gfx::theme::apply(e.code);
                dirty = true;
                continue;
            }
            if app.input(&d, &e) {
                // The next event may need the places of what changed.
                draw(&mut app, &mut win);
                let _ = d.present_all(&win);
                dirty = false;
            }
        }
        if dirty {
            draw(&mut app, &mut win);
            let _ = d.present_all(&win);
        }
    }
}
