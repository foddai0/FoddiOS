//! Mail: reading and writing the mail of several accounts at once:
//! Microsoft (personal and work, through Microsoft Graph) and any mailbox
//! with IMAP and SMTP (Gmail, iCloud, Fastmail and others with an app
//! password). See ADR-0093.
//!
//! `store.rs` keeps the accounts, `work.rs` talks to the servers in a
//! second thread, `view.rs` and `dialogs.rs` draw. Messages stay in memory:
//! nothing of them is written to the disk. The log has numbers only, never
//! names, addresses or subjects: they are private.
//!
//! Messages are text from strangers. They are shown as plain text, nothing
//! in them is fetched or run, and Claude sees one only when the user asks,
//! without any tool.
//!
//! Capabilities: 0 = display server endpoint (SEND, client badge),
//! 1 = netd (SEND, a badge of its own), 2 = vfs (SEND), 3 = claude-d (SEND,
//! Mail's badge: questions without tools), 4 = the shell (SEND, Mail's
//! badge: opens Calendar, tells that mail came), 5 = `authd`.
//! Start arguments: as for the welcome app (language in argument 0); with
//! `START_CHECK` it looks once for new messages, without a window
//! (`notices.rs`).

#![no_std]
#![no_main]

extern crate alloc;

mod dialogs;
mod notices;
mod store;
mod view;
mod work;

use alloc::boxed::Box;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cmp::Reverse;
use core::ops::Range;

use foddi_calendar::{ics, zone_from_utc};
use foddi_gfx::fonts::Fonts;
use foddi_gfx::{Canvas, Font, Rect};
use foddi_locale::time::Zone;
use foddi_locale::{Lang, tr, tr_fmt};
use foddi_mail::compose::{self, Draft};
use foddi_mail::editor::{self, Editor};
use foddi_mail::mime::{self, Attachment};
use foddi_mail::setup::{self, Service};
use foddi_mail::{Address, Error, Folder, Mark, Page, Role, Summary, event, graph};
use foddi_online::secrets::Secrets;
use foddi_online::wipe;
use foddi_qr::QrCode;
use libfoddi::display::{
    self, Display, EventKind, FLAG_DECORATED, FLAG_RESIZABLE, LAYER_NORMAL, PLACE_AUTO, key,
};
use libfoddi::fs::Mount;
use libfoddi::ipc::{self, Handle};
use libfoddi::{println, shell, syscall};

use store::{Account, Kind, Store};
use work::{Done, Job, Letter, Login, NoEvent, Task};

libfoddi::entry!(main);
libfoddi::heap!();

const VFS: Handle = 2;
const SHELL: Handle = 4;
const FS_BUF: u64 = 0x1800_0000;
/// `authd` keeps the passwords (ADR-0096); the last grant.
const AUTHD: Handle = 5;
const AUTH_BUF: u64 = 0x1b00_0000;

pub const W: i32 = 1120;
pub const H: i32 = 640;
const MIN_W: i32 = 920;
const MIN_H: i32 = 560;

/// Notification bits (bit 0 is the display's): the caret and the clock.
const CARET: u64 = 2;
const CLOCK: u64 = 4;
const CARET_MS: u64 = 530;
const CLOCK_MS: u64 = 30_000;
/// How often new mail is looked for.
const CHECK_EVERY: i64 = 5 * 60;
/// The most that is sent along with a message.
const MAX_ATTACHED: usize = 18 << 20;
const MAX_BODY: usize = 200_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Field {
    Search,
    // Of a message being written.
    To,
    Cc,
    Bcc,
    Subject,
    Body,
    // Of an account.
    Name,
    Email,
    User,
    Password,
    Imap,
    Smtp,
}

/// Everything that can be clicked.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Target {
    Write,
    AllInboxes,
    /// A folder of an account, by its place in the list.
    Folder(u32, usize),
    AccountMenu(u32),
    /// Turns the notifications of new mail on or off.
    Notices,
    Again(u32),
    AddAccount,
    Refresh,
    Field(Field),
    ClearSearch,
    Row(usize),
    More,
    // The message shown.
    Reply,
    ReplyAll,
    Forward,
    Archive,
    Delete,
    Flag,
    Unread,
    EditDraft,
    CopyText,
    Attachment(usize),
    /// Asks Claude for the event in the message.
    ToEvent,
    /// The event of an invitation.
    Invitation,
    Body,
    // The message being written.
    From,
    Attach,
    Detach(usize),
    Send,
    CloseWriting,
    // Dialogs.
    /// The dialog itself: a click there does nothing.
    Panel,
    Outside,
    Close,
    Confirm,
    Discard,
    /// A folder or file to attach.
    Entry(usize),
    Up,
    Remove,
    /// The address is of a Microsoft account, as a company's can be.
    Microsoft,
}

/// Which messages are listed: a folder, or the inboxes of all accounts.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Place {
    AllInboxes,
    Folder(u32, String),
}

/// A message in the list.
#[derive(Clone)]
pub struct Item {
    pub account: u32,
    pub folder: String,
    pub m: Summary,
}

/// The message shown.
pub struct Open {
    pub item: Item,
    /// `None` until it arrives.
    pub message: Option<Box<mime::Message>>,
    /// Where the lines of its text break, for this width.
    pub lines: Vec<Range<usize>>,
    width: i32,
}

pub struct Writing {
    pub account: u32,
    pub to: String,
    pub cc: String,
    pub bcc: String,
    pub subject: String,
    pub body: Editor,
    pub lines: Vec<Range<usize>>,
    pub scroll: i32,
    pub attachments: Vec<Attachment>,
    in_reply_to: String,
    references: Vec<String>,
    /// The draft it was opened from.
    draft: Option<(u32, String, String)>,
    /// Being sent or kept.
    pub busy: bool,
    changed: bool,
}

pub struct Connecting {
    /// The address was given: now how to sign in.
    pub second: bool,
    pub service: Service,
    pub name: String,
    pub email: String,
    pub user: String,
    pub password: String,
    pub imap: String,
    pub smtp: String,
    /// The account that signs in again.
    pub again: Option<u32>,
    pub busy: bool,
}

pub enum Dialog {
    Connect(Box<Connecting>),
    /// Waiting for the user to type the code on Microsoft's page.
    Code {
        account: Box<Account>,
        url: String,
        code: String,
        qr: Option<Box<QrCode>>,
    },
    Account {
        id: u32,
        sure: bool,
    },
    /// Keep the message being written as a draft?
    Keep,
    /// Delete for good?
    DeleteForever,
    /// Tell about new mail?
    Notices,
    /// May the message go to Claude? Then waiting for the answer.
    AskClaude {
        busy: bool,
    },
    /// Picking a file to attach.
    Files {
        dir: String,
        entries: Vec<(String, bool)>,
        scroll: i32,
    },
}

pub struct App {
    pub lang: Lang,
    pub zone: Zone,
    pub w: i32,
    pub h: i32,
    pub store: Store,
    pub secrets: Secrets,
    test: bool,
    pub now: i64,
    /// The folders of the accounts signed in.
    pub folders: Vec<(u32, Vec<Folder>)>,
    /// What went wrong last with an account.
    pub errors: Vec<(u32, Error)>,
    /// Messages not read, among the newest of an inbox.
    pub unread: Vec<(u32, usize)>,
    pub place: Place,
    pub list: Vec<Item>,
    /// How many messages the folders listed have: account, total.
    totals: Vec<(u32, usize)>,
    /// Lists asked for before this one no longer count.
    serial: u32,
    pub loading: usize,
    pub search: String,
    /// What the list was searched for.
    pub searched: Option<String>,
    pub open: Option<Open>,
    pub writing: Option<Box<Writing>>,
    pub dialog: Option<Dialog>,
    pub problem: Option<String>,
    pub focus: Option<Field>,
    pub caret: bool,
    /// The one-line field whose whole text is selected: typing replaces it.
    pub selected: Option<Field>,
    /// The line at the bottom of the side panel.
    pub note: String,
    pub side_scroll: i32,
    pub list_scroll: i32,
    pub body_scroll: i32,
    connecting: Option<(Account, String)>,
    last_check: i64,
    /// The window has the keyboard.
    focused: bool,
    /// The message of the notification that was clicked, until it is found
    /// (see `foddi_mail::notices::mark`).
    wanted: u64,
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
    /// The fields that Tab goes through.
    pub fields: Vec<Field>,
    pub side: Rect,
    pub list: Rect,
    pub body: Rect,
    /// The text being written.
    pub editor: Rect,
    pub max_side: i32,
    pub max_list: i32,
    pub max_body: i32,
    pub max_editor: i32,
    pub max_files: i32,
}

pub const LINE: i32 = 20;

pub fn error_text(lang: Lang, e: Error) -> &'static str {
    tr(
        lang,
        match e {
            Error::Offline => "mail.error.offline",
            Error::NoServer => "mail.error.no_server",
            Error::Connect | Error::Busy => "mail.error.connect",
            Error::Tls => "mail.error.tls",
            Error::SignIn => "mail.error.sign_in",
            Error::Denied => "mail.error.denied",
            Error::NotFound => "mail.error.not_found",
            Error::Changed => "mail.error.changed",
            Error::TooBig => "mail.error.too_big",
            Error::Http(_) | Error::Protocol | Error::NotCalendar => "mail.error.server",
        },
    )
}

/// Widths in 1/64 pixel, for the lines of a text.
fn advance(f: &Font) -> impl Fn(char) -> i32 + '_ {
    |c| f.glyph(c).map_or(0, |g| g.advance)
}

impl App {
    pub fn tr(&self, key: &'static str) -> &'static str {
        tr(self.lang, key)
    }

    fn fmt(&self, key: &'static str, v: &str) -> String {
        let mut buf = [0u8; 512];
        String::from(tr_fmt(self.lang, key, v, &mut buf))
    }

    fn say(&mut self, key: &'static str) {
        self.note = String::from(self.tr(key));
    }

    /// A time on the clock of this computer, in seconds.
    pub fn wall(&self, t: i64) -> i64 {
        zone_from_utc(&self.zone, t)
    }

    pub fn microsoft(&self) -> bool {
        work::microsoft(self.test).is_some()
    }

    pub fn folders_of(&self, account: u32) -> &[Folder] {
        self.folders.iter().find(|f| f.0 == account).map_or(&[], |f| &f.1)
    }

    fn folder(&self, account: u32, role: Role) -> Option<String> {
        work::role_of(self.folders_of(account), role).map(|f| f.id.clone())
    }

    /// The role of the folder a message is in.
    pub fn role(&self, i: &Item) -> Role {
        let f = self.folders_of(i.account).iter().find(|f| f.id == i.folder);
        f.map_or(Role::Other, |f| f.role)
    }

    // ---- the list -------------------------------------------------------

    fn login(&self, account: u32) -> Option<Login> {
        let a = self.store.account(account)?;
        Some(login(a, self.secrets.get(account)?))
    }

    fn ask(&mut self, account: u32, task: Task) -> bool {
        match self.login(account) {
            Some(l) => {
                work::ask(Job::Mail(Box::new(l), task));
                true
            }
            None => {
                self.fail(account, Error::SignIn);
                false
            }
        }
    }

    fn fail(&mut self, account: u32, e: Error) {
        self.errors.retain(|x| x.0 != account);
        self.errors.push((account, e));
    }

    /// The accounts and folders of the place shown.
    fn sources(&self) -> Vec<(u32, String)> {
        match &self.place {
            Place::Folder(a, f) => alloc::vec![(*a, f.clone())],
            Place::AllInboxes => {
                let all = self.store.accounts.iter();
                all.filter_map(|a| Some((a.id, self.folder(a.id, Role::Inbox)?))).collect()
            }
        }
    }

    /// Asks for the newest messages of what is shown.
    fn check(&mut self) {
        self.last_check = self.now;
        for (account, folder) in self.sources() {
            self.want(account, folder, 0);
        }
    }

    fn want(&mut self, account: u32, folder: String, skip: usize) {
        let task = Task::List { folder, skip, search: self.searched.clone(), serial: self.serial };
        self.loading += self.ask(account, task) as usize;
    }

    fn go(&mut self, place: Place) {
        self.place = place;
        self.focus = None;
        self.note.clear();
        self.search.clear();
        self.searched = None;
        self.reload();
    }

    /// Starts the list again from nothing.
    fn reload(&mut self) {
        self.list.clear();
        self.totals.clear();
        self.open = None;
        self.list_scroll = 0;
        self.serial += 1;
        self.loading = 0;
        self.check();
    }

    /// Whether a folder has messages not listed yet.
    pub fn more(&self) -> bool {
        self.searched.is_none()
            && self.loading == 0
            && self.totals.iter().any(|(a, total)| self.listed(*a) < *total)
    }

    fn listed(&self, account: u32) -> usize {
        self.list.iter().filter(|i| i.account == account).count()
    }

    fn load_more(&mut self) {
        for (account, folder) in self.sources() {
            let have = self.listed(account);
            if self.totals.iter().any(|(a, total)| *a == account && have < *total) {
                self.want(account, folder, have);
            }
        }
    }

    /// Takes a page of messages into the list.
    fn listed_page(&mut self, account: u32, folder: String, skip: usize, page: Page) {
        println!(
            "mail: account {account}: {} messages of {} listed",
            page.messages.len(),
            page.total
        );
        self.totals.retain(|t| t.0 != account);
        self.totals.push((account, page.total));
        let oldest = page.messages.iter().map(|m| m.date).min();
        let whole = page.messages.len() >= page.total;
        self.list.retain(|i| {
            let mine = i.account == account;
            let again = page.messages.iter().any(|m| m.id == i.m.id);
            // Not among the newest any more: deleted or moved elsewhere.
            let gone = skip == 0 && (whole || oldest.is_some_and(|o| i.m.date > o));
            !mine || !(again || gone)
        });
        if skip == 0
            && self.searched.is_none()
            && self.folder(account, Role::Inbox) == Some(folder.clone())
        {
            self.newest(account, &page);
        }
        let new = page.messages.into_iter();
        self.list.extend(new.map(|m| Item { account, folder: folder.clone(), m }));
        self.list.sort_by_key(|i| Reverse(i.m.date));
        (self.hover, self.pressed) = (None, None);
        if self.wanted != 0 {
            self.show_wanted();
        }
    }

    /// Takes the newest messages of an inbox: how many are not read, and
    /// which the user is told about.
    fn newest(&mut self, account: u32, page: &Page) {
        let n = page.messages.iter().filter(|m| !m.seen).count();
        self.unread.retain(|u| u.0 != account);
        self.unread.push((account, n));
        notices::tell(&mut self.store, account, page, self.focused);
    }

    fn count_unread(&mut self, i: &Item, by: i32) {
        if self.role(i) == Role::Inbox
            && let Some(u) = self.unread.iter_mut().find(|u| u.0 == i.account)
        {
            u.1 = u.1.saturating_add_signed(by as isize);
        }
    }

    /// The place in the list of the message shown.
    pub fn shown(&self) -> Option<usize> {
        let o = &self.open.as_ref()?.item;
        self.list.iter().position(|i| i.account == o.account && i.m.id == o.m.id)
    }

    fn show(&mut self, n: usize) {
        let Some(item) = self.list.get(n).cloned() else { return };
        let unread = !item.m.seen;
        let task = Task::Read { folder: item.folder.clone(), id: item.m.id.clone(), unread };
        if !self.ask(item.account, task) {
            return;
        }
        self.body_scroll = 0;
        self.open = Some(Open { item, message: None, lines: Vec::new(), width: 0 });
    }

    /// The server has a message as read. Not sooner: one that could not be
    /// opened is still unread, and opening it again has to mark it.
    fn now_read(&mut self, account: u32, id: &str) {
        let mut found = self.list.iter_mut().filter(|i| i.account == account && i.m.id == id);
        if let Some(i) = found.next().filter(|i| !i.m.seen) {
            i.m.seen = true;
            let i = i.clone();
            self.count_unread(&i, -1);
        }
        if let Some(o) = &mut self.open
            && o.item.account == account
            && o.item.m.id == id
        {
            o.item.m.seen = true;
        }
    }

    /// Takes the message shown out of the list and shows the next one.
    fn take_away(&mut self) {
        let Some(n) = self.shown() else {
            self.open = None;
            return;
        };
        let i = self.list.remove(n);
        if let Some(t) = self.totals.iter_mut().find(|t| t.0 == i.account) {
            t.1 = t.1.saturating_sub(1);
        }
        self.open = None;
        if n < self.list.len() {
            self.show(n);
        }
    }

    fn move_shown(&mut self, role: Role) {
        let Some(o) = &self.open else { return };
        let i = o.item.clone();
        match self.folder(i.account, role) {
            Some(to) if to != i.folder => {
                self.ask(i.account, Task::Move { folder: i.folder, id: i.m.id, to });
                self.take_away();
                self.say(if role == Role::Trash { "mail.trashed" } else { "mail.archived" });
            }
            _ => self.say("mail.no_folder"),
        }
    }

    fn delete(&mut self) {
        let Some(o) = &self.open else { return };
        let bin = self.folder(o.item.account, Role::Trash);
        // From the bin, or without one, it cannot come back: ask.
        if bin.is_none_or(|b| b == o.item.folder) {
            self.dialog(Dialog::DeleteForever);
        } else {
            self.move_shown(Role::Trash);
        }
    }

    fn mark(&mut self, m: Mark) {
        let Some(o) = &mut self.open else { return };
        match m {
            Mark::Seen(on) => o.item.m.seen = on,
            Mark::Flagged(on) => o.item.m.flagged = on,
        }
        let i = o.item.clone();
        if let Some(n) = self.shown() {
            self.list[n].m = i.m.clone();
        }
        if m == Mark::Seen(false) {
            self.count_unread(&i, 1);
            self.open = None;
        }
        self.ask(i.account, Task::Mark { folder: i.folder, id: i.m.id, mark: m });
    }

    fn save_attachment(&mut self, n: usize) {
        let Some(m) = self.open.as_ref().and_then(|o| o.message.as_ref()) else { return };
        let Some(a) = m.attachments.get(n) else { return };
        let name = if a.name.is_empty() { "attachment.bin" } else { &a.name };
        match self.store.save_attachment(name, &a.data) {
            Some(path) => {
                println!("mail: attachment saved, {} bytes", a.data.len());
                self.note = self.fmt("mail.saved", &path);
            }
            None => self.say("mail.not_saved"),
        }
    }

    // ---- events ---------------------------------------------------------

    /// Hands an event to Calendar, which shows it in its form.
    fn hand_over(&mut self, e: &foddi_calendar::Event) {
        let text = ics::write(None, core::iter::once(e), self.now, false);
        let ok = self.store.hand_over(&text) && shell::open_app(SHELL, "calendar").is_ok();
        println!("mail: event {}", if ok { "handed to Calendar" } else { "not handed over" });
        self.dialog = None;
        self.say(if ok { "mail.event.done" } else { "mail.not_saved" });
    }

    fn invitation(&mut self) {
        let m = self.open.as_ref().and_then(|o| o.message.as_ref());
        let e = m.and_then(|m| {
            let mut all = m.calendars.iter().filter_map(|c| ics::parse(c, false).ok());
            all.find_map(|f| f.events.into_iter().next())
        });
        match e {
            Some(e) => self.hand_over(&e),
            None => self.say("mail.event.none"),
        }
    }

    /// Whether the message shown may go to Claude. Not one that came through
    /// Microsoft Graph, until it is clear that Microsoft's terms allow
    /// passing it on (docs/BACKLOG.md, A10).
    pub fn may_ask_claude(&self) -> bool {
        let account = self.open.as_ref().and_then(|o| self.store.account(o.item.account));
        account.is_some_and(|a| a.kind != Kind::Microsoft)
    }

    fn ask_claude(&mut self) {
        let Some(o) = &self.open else { return };
        let Some(m) = &o.message else { return };
        let (sent, now) = (self.wall(o.item.m.date), self.wall(self.now));
        work::ask(Job::Event(event::question(&m.subject, sent, &m.text, now)));
        println!("mail: asking Claude for an event");
        self.dialog = Some(Dialog::AskClaude { busy: true });
    }

    // ---- writing --------------------------------------------------------

    /// The account new messages are sent from.
    fn sender(&self) -> Option<u32> {
        match &self.place {
            Place::Folder(a, _) => Some(*a),
            Place::AllInboxes => self.store.accounts.first().map(|a| a.id),
        }
    }

    fn me(&self, account: u32) -> Address {
        let a = self.store.account(account);
        a.map_or(Address::default(), |a| Address { name: a.name.clone(), email: a.email.clone() })
    }

    fn write(&mut self, account: u32, d: Draft, draft: Option<(u32, String, String)>) {
        self.problem = None;
        self.focus = Some(if d.to.is_empty() { Field::To } else { Field::Body });
        self.writing = Some(Box::new(Writing {
            account,
            to: compose::show(&d.to),
            cc: compose::show(&d.cc),
            bcc: compose::show(&d.bcc),
            subject: d.subject,
            body: Editor::new(d.text),
            lines: Vec::new(),
            scroll: 0,
            attachments: d.attachments,
            in_reply_to: d.in_reply_to,
            references: d.references,
            draft,
            busy: false,
            changed: false,
        }));
    }

    fn write_new(&mut self) {
        match self.sender() {
            Some(a) => self.write(a, Draft::default(), None),
            None => self.act(Target::AddAccount),
        }
    }

    fn answer(&mut self, t: Target) {
        let Some(o) = &self.open else { return };
        let Some(m) = &o.message else { return };
        let account = o.item.account;
        let me = self.me(account);
        let when = view::when(self, self.wall(o.item.m.date));
        let d = match t {
            Target::Forward => {
                let head = alloc::format!(
                    "---\n{} {}\n{} {when}\n{} {}\n{} {}",
                    self.tr("mail.from"),
                    compose::show(core::slice::from_ref(&m.from)),
                    self.tr("mail.date"),
                    self.tr("mail.subject"),
                    m.subject,
                    self.tr("mail.to"),
                    compose::show(&m.to),
                );
                compose::forward(m, &me, &head)
            }
            Target::EditDraft => {
                let i = &o.item;
                let draft = Some((account, i.folder.clone(), i.m.id.clone()));
                let d = Draft {
                    from: me,
                    to: m.to.clone(),
                    cc: m.cc.clone(),
                    subject: m.subject.clone(),
                    text: m.text.clone(),
                    attachments: m.attachments.clone(),
                    references: m.references.clone(),
                    ..Draft::default()
                };
                return self.write(account, d, draft);
            }
            t => {
                let said = self.fmt("mail.wrote", &alloc::format!("{when}, {}", m.from.show()));
                compose::answer(m, &me, t == Target::ReplyAll, &said)
            }
        };
        self.write(account, d, None);
    }

    /// The message being written as it would be sent, and its receivers.
    fn finished(&mut self, sending: bool) -> Option<(Vec<u8>, Vec<String>)> {
        let w = self.writing.as_ref()?;
        let mut lists = Vec::new();
        for typed in [&w.to, &w.cc, &w.bcc] {
            match compose::receivers(typed) {
                Ok(l) => lists.push(l),
                // A draft may have an address half written.
                Err(_) if !sending => lists.push(mime::addresses(typed.as_bytes())),
                Err(bad) => {
                    self.problem = Some(self.fmt("mail.bad_address", &bad));
                    return None;
                }
            }
        }
        let mut to: Vec<String> = lists.iter().flatten().map(|a| a.email.clone()).collect();
        to.sort();
        to.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
        if sending && to.is_empty() {
            self.problem = Some(String::from(self.tr("mail.no_receiver")));
            return None;
        }
        let microsoft = self.store.account(w.account).is_some_and(|a| a.kind == Kind::Microsoft);
        let mut lists = lists.into_iter();
        let mut next = || lists.next().unwrap_or_default();
        let d = Draft {
            from: self.me(w.account),
            to: next(),
            cc: next(),
            bcc: next(),
            subject: w.subject.clone(),
            text: w.body.text.clone(),
            attachments: w.attachments.clone(),
            in_reply_to: w.in_reply_to.clone(),
            references: w.references.clone(),
        };
        let raw = compose::write(&d, self.now, &work::random_id(), microsoft || !sending);
        if microsoft && raw.len() > graph::MAX_SEND {
            self.problem = Some(String::from(self.tr("mail.too_big_microsoft")));
            return None;
        }
        Some((raw, to))
    }

    fn send(&mut self) {
        if self.writing.as_ref().is_none_or(|w| w.busy) {
            return;
        }
        self.problem = None;
        let Some((raw, to)) = self.finished(true) else { return };
        let Some(w) = &self.writing else { return };
        let account = w.account;
        let a = self.store.account(account);
        // Gmail and Microsoft keep the copy themselves.
        let own = a.is_some_and(|a| a.kind == Kind::Microsoft || a.smtp.contains("smtp.gmail.com"));
        let sent = if own { None } else { self.folder(account, Role::Sent) };
        let draft = w.draft.clone().filter(|d| d.0 == account).map(|d| (d.1, d.2));
        if self.ask(account, Task::Send(Letter { raw, to, sent, draft })) {
            if let Some(w) = &mut self.writing {
                w.busy = true;
            }
        } else {
            self.problem = Some(String::from(self.tr("mail.error.sign_in")));
        }
    }

    fn keep_draft(&mut self) {
        self.dialog = None;
        self.problem = None;
        let Some((raw, _)) = self.finished(false) else { return };
        let Some(w) = &self.writing else { return };
        let account = w.account;
        let old = w.draft.clone().filter(|d| d.0 == account).map(|d| d.2);
        let asked = match self.folder(account, Role::Drafts) {
            Some(folder) => self.ask(account, Task::Draft { folder, raw, old }),
            None => false,
        };
        match &mut self.writing {
            Some(w) if asked => w.busy = true,
            _ => self.problem = Some(String::from(self.tr("mail.draft_not_kept"))),
        }
    }

    fn attach(&mut self, path: &str) {
        let have: usize =
            self.writing.iter().flat_map(|w| &w.attachments).map(|a| a.data.len()).sum();
        let room = (MAX_ATTACHED - have.min(MAX_ATTACHED)) as u64;
        let data = self.store.disk.as_mut().ok_or(0).and_then(|m| store::read(m, path, room));
        match (data, &mut self.writing) {
            (Ok(data), Some(w)) => {
                let name = mime::file_name(path);
                w.attachments.push(Attachment { kind: String::from(kind_of(&name)), name, data });
                w.changed = true;
                self.dialog = None;
                println!("mail: a file is attached");
            }
            (Err(syscall::ENOMEM), _) => {
                self.problem = Some(String::from(self.tr("mail.attach.too_big")));
            }
            _ => self.problem = Some(String::from(self.tr("mail.attach.unreadable"))),
        }
    }

    fn files(&mut self, dir: String) {
        let entries = self.store.list(&dir);
        self.dialog(Dialog::Files { dir, entries, scroll: 0 });
    }

    // ---- accounts -------------------------------------------------------

    fn dialog(&mut self, d: Dialog) {
        self.problem = None;
        self.dialog = Some(d);
    }

    fn close_dialog(&mut self) {
        match &mut self.dialog {
            Some(Dialog::Code { .. }) => work::cancel_sign_in(),
            Some(Dialog::Connect(c)) => wipe(&mut c.password),
            // Closing the question is a no.
            Some(Dialog::Notices) if self.store.notices.on.is_none() => {
                self.store.notices.choose(false);
                self.store.save_notices();
            }
            _ => {}
        }
        self.dialog = None;
        self.connecting = None;
        self.problem = None;
        self.focus = self.writing.as_ref().map(|_| Field::Body);
    }

    fn add_account(&mut self) {
        self.dialog(Dialog::Connect(Box::new(Connecting {
            second: false,
            service: Service::Password,
            name: self.store.accounts.first().map_or(String::new(), |a| a.name.clone()),
            email: String::new(),
            user: String::new(),
            password: String::new(),
            imap: String::new(),
            smtp: String::new(),
            again: None,
            busy: false,
        })));
        let known = self.store.accounts.first().is_some_and(|a| !a.name.is_empty());
        self.focus = Some(if known { Field::Email } else { Field::Name });
    }

    fn again(&mut self, id: u32) {
        let Some(a) = self.store.account(id).cloned() else { return };
        if a.kind == Kind::Microsoft {
            return self.sign_in(a);
        }
        self.dialog(Dialog::Connect(Box::new(Connecting {
            second: true,
            service: setup::of(&a.email).service,
            name: a.name,
            email: a.email,
            user: a.user,
            password: String::new(),
            imap: a.imap,
            smtp: a.smtp,
            again: Some(id),
            busy: false,
        })));
        self.focus = Some(Field::Password);
    }

    fn sign_in(&mut self, account: Account) {
        self.dialog(Dialog::Code {
            account: Box::new(account),
            url: String::new(),
            code: String::new(),
            qr: None,
        });
        self.focus = None;
        work::ask(Job::SignIn);
    }

    /// The button of the account dialog: on to the second step, or connect.
    fn connect(&mut self) {
        let next = self.store.next_id();
        let microsoft = self.microsoft();
        let Some(Dialog::Connect(c)) = &mut self.dialog else { return };
        if c.busy {
            return;
        }
        let email = String::from(c.email.trim());
        let taken = c.again.is_none()
            && self.store.accounts.iter().any(|a| a.email.eq_ignore_ascii_case(&email));
        let incomplete = |lang, key| Some(String::from(tr(lang, key)));
        if !mime::good_address(&email) || taken {
            let key = if taken { "mail.connect.taken" } else { "mail.connect.address_wrong" };
            self.problem = incomplete(self.lang, key);
            return;
        }
        let mut account = Account {
            id: c.again.unwrap_or(next),
            kind: Kind::Imap,
            name: String::from(c.name.trim()),
            email: email.clone(),
            user: String::from(c.user.trim()),
            imap: String::from(c.imap.trim()),
            smtp: String::from(c.smtp.trim()),
        };
        self.problem = None;
        if !c.second {
            let s = setup::of(&email);
            if s.service == Service::Microsoft && microsoft {
                account.kind = Kind::Microsoft;
                return self.sign_in(account);
            }
            c.second = true;
            (c.service, c.imap, c.smtp, c.user) = (s.service, s.imap, s.smtp, email);
            self.focus = Some(Field::Password);
            return;
        }
        if c.service == Service::Microsoft {
            return;
        }
        let good = setup::server(&account.imap, 993).is_some()
            && setup::server(&account.smtp, 465).is_some()
            && !account.user.is_empty()
            && !c.password.is_empty();
        if !good {
            self.problem = incomplete(self.lang, "mail.connect.incomplete");
            return;
        }
        c.busy = true;
        let secret = c.password.clone();
        self.try_account(account, secret);
    }

    /// Company addresses can be Microsoft's too: the user says so.
    fn connect_microsoft(&mut self) {
        let next = self.store.next_id();
        let Some(Dialog::Connect(c)) = &self.dialog else { return };
        let account = Account {
            id: c.again.unwrap_or(next),
            kind: Kind::Microsoft,
            name: String::from(c.name.trim()),
            email: String::from(c.email.trim()),
            user: String::new(),
            imap: String::new(),
            smtp: String::new(),
        };
        self.sign_in(account);
    }

    fn try_account(&mut self, a: Account, secret: String) {
        let l = login(&a, &secret);
        self.connecting = Some((a, secret));
        work::ask(Job::Mail(Box::new(l), Task::Folders { new: true }));
    }

    fn connected(&mut self, account: u32, folders: Vec<Folder>) {
        println!("mail: account {account} connected, {} folders", folders.len());
        self.errors.retain(|e| e.0 != account);
        self.folders.retain(|f| f.0 != account);
        self.folders.push((account, folders));
        // Shown at the end: `go` clears the note.
        let mut notice = None;
        let added = self.connecting.as_ref().is_some_and(|c| c.0.id == account);
        if let Some((a, secret)) = self.connecting.take_if(|c| c.0.id == account) {
            let target = a.target();
            match self.store.accounts.iter_mut().find(|x| x.id == account) {
                Some(old) => *old = a,
                None => self.store.accounts.push(a),
            }
            if !self.store.save() {
                // Nothing would find the password again.
                self.secrets.remove(account);
                self.secrets.remember(account, secret);
                notice = Some("mail.not_saved");
            } else if self.secrets.put(account, &target, secret) {
                println!("mail: account {account} stays signed in");
            } else if self.secrets.lasting() {
                notice = Some("mail.not_kept");
            }
            self.close_dialog();
        }
        let place = match self.folder(account, Role::Inbox) {
            Some(f) if self.store.accounts.len() == 1 => Place::Folder(account, f),
            _ => Place::AllInboxes,
        };
        let busy = self.open.is_some() || self.writing.is_some();
        match self.folder(account, Role::Inbox) {
            // Signed in after the user went on: only its messages come too.
            Some(f) if busy && !added && self.searched.is_none() => {
                if self.place == Place::AllInboxes {
                    self.want(account, f, 0);
                }
            }
            _ => self.go(place),
        }
        if let Some(key) = notice {
            self.say(key);
        }
        self.offer_notices();
    }

    fn remove(&mut self, id: u32) {
        self.store.accounts.retain(|a| a.id != id);
        let forgotten = self.secrets.remove(id);
        self.folders.retain(|f| f.0 != id);
        self.errors.retain(|e| e.0 != id);
        self.unread.retain(|u| u.0 != id);
        self.store.save();
        self.store.notices.forget(id);
        if self.store.notices.on.is_some() {
            self.store.save_notices();
        }
        println!("mail: account {id} removed");
        self.close_dialog();
        self.go(Place::AllInboxes);
        if !forgotten {
            self.say("mail.not_forgotten");
        }
    }

    // ---- answers of the network thread ----------------------------------

    fn done(&mut self, d: Done) {
        match d {
            Done::Code { url, code } => {
                if let Some(Dialog::Code { url: u, code: c, qr, .. }) = &mut self.dialog {
                    *qr = QrCode::encode(url.as_bytes()).map(Box::new);
                    (*u, *c) = (url, code);
                    println!("mail: a sign-in code is shown");
                }
            }
            Done::SignedIn(Ok(token)) => {
                let Some(Dialog::Code { account, .. }) = &self.dialog else { return };
                let account = (**account).clone();
                self.try_account(account, token);
            }
            Done::SignedIn(Err(e)) => {
                println!("mail: sign-in failed: {e:?}");
                if matches!(self.dialog, Some(Dialog::Code { .. })) {
                    self.problem = Some(String::from(match e {
                        Error::Denied => self.tr("mail.code.denied"),
                        Error::SignIn => self.tr("mail.code.expired"),
                        e => error_text(self.lang, e),
                    }));
                }
            }
            Done::Folders { account, result: Ok(f) } => {
                if self.store.account(account).is_some() || self.connecting.is_some() {
                    self.connected(account, f);
                }
            }
            Done::Folders { account, result: Err(e) } => {
                println!("mail: account {account} not connected: {e:?}");
                if self.connecting.take_if(|c| c.0.id == account).is_some() {
                    self.problem = Some(String::from(error_text(self.lang, e)));
                    if let Some(Dialog::Connect(c)) = &mut self.dialog {
                        c.busy = false;
                    }
                }
            }
            Done::Listed { account, folder, skip, serial, result } => {
                if serial == notices::SERIAL {
                    match result {
                        Ok(p) => self.newest(account, &p),
                        Err(e) => println!("mail: account {account}: no list: {e:?}"),
                    }
                    return;
                }
                if serial != self.serial {
                    return;
                }
                self.loading = self.loading.saturating_sub(1);
                match result {
                    Ok(p) => {
                        self.errors.retain(|e| e.0 != account);
                        self.listed_page(account, folder, skip, p);
                    }
                    Err(e) => {
                        println!("mail: account {account}: no list: {e:?}");
                        self.fail(account, e);
                    }
                }
            }
            Done::Read { account, id, result } => {
                if let Ok((_, true)) = &result {
                    self.now_read(account, &id);
                }
                let Some(o) = &mut self.open else { return };
                if o.item.account != account || o.item.m.id != id {
                    return;
                }
                match result {
                    Ok((m, _)) => {
                        println!("mail: message shown, {} attachments", m.attachments.len());
                        o.message = Some(m);
                        o.width = 0;
                    }
                    Err(e) => {
                        println!("mail: message not read: {e:?}");
                        self.open = None;
                        self.note = String::from(error_text(self.lang, e));
                    }
                }
            }
            Done::NotChanged { account, error } => {
                println!("mail: account {account}: not changed: {error:?}");
                self.note = String::from(error_text(self.lang, error));
                self.check();
            }
            Done::Sent(Ok(copy)) => {
                println!("mail: message sent");
                self.writing = None;
                self.focus = None;
                self.say(if copy.is_none() { "mail.sent" } else { "mail.sent_no_copy" });
                self.check();
            }
            Done::Sent(Err(e)) => {
                println!("mail: message not sent: {e:?}");
                self.unbusy(match e {
                    Error::NotFound => "mail.send.no_such",
                    Error::Denied => "mail.send.refused",
                    _ => "",
                });
                if let Some(p) = &mut self.problem
                    && p.is_empty()
                {
                    *p = String::from(error_text(self.lang, e));
                }
            }
            Done::Drafted(Ok(())) => {
                println!("mail: draft kept");
                self.writing = None;
                self.focus = None;
                self.say("mail.draft_kept");
                self.check();
            }
            Done::Drafted(Err(e)) => {
                println!("mail: draft not kept: {e:?}");
                self.unbusy("mail.draft_not_kept");
            }
            Done::Event(r) => {
                if !matches!(self.dialog, Some(Dialog::AskClaude { busy: true })) {
                    return;
                }
                match r {
                    Ok(e) => self.hand_over(&e),
                    Err(e) => {
                        println!("mail: no event found");
                        self.dialog = Some(Dialog::AskClaude { busy: false });
                        self.problem = Some(String::from(self.tr(match e {
                            NoEvent::NoKey => "mail.event.no_key",
                            NoEvent::Failed => "mail.event.failed",
                            NoEvent::None => "mail.event.none",
                        })));
                    }
                }
            }
            Done::Token { account, token } => match &mut self.connecting {
                Some((a, secret)) if a.id == account => {
                    wipe(secret);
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

    fn unbusy(&mut self, key: &'static str) {
        if let Some(w) = &mut self.writing {
            w.busy = false;
        }
        self.problem =
            Some(if key.is_empty() { String::new() } else { String::from(self.tr(key)) });
    }

    // ---- input ----------------------------------------------------------

    pub fn text(&self, f: Field) -> &str {
        if f == Field::Search {
            return &self.search;
        }
        if let Some(Dialog::Connect(c)) = &self.dialog {
            return match f {
                Field::Name => &c.name,
                Field::Email => &c.email,
                Field::User => &c.user,
                Field::Password => &c.password,
                Field::Imap => &c.imap,
                Field::Smtp => &c.smtp,
                _ => "",
            };
        }
        let Some(w) = &self.writing else { return "" };
        match f {
            Field::To => &w.to,
            Field::Cc => &w.cc,
            Field::Bcc => &w.bcc,
            Field::Subject => &w.subject,
            _ => "",
        }
    }

    fn text_mut(&mut self, f: Field) -> Option<&mut String> {
        if f == Field::Search {
            return Some(&mut self.search);
        }
        if let Some(Dialog::Connect(c)) = &mut self.dialog {
            if c.busy {
                return None;
            }
            return Some(match f {
                Field::Name => &mut c.name,
                Field::Email => &mut c.email,
                Field::User => &mut c.user,
                Field::Password => &mut c.password,
                Field::Imap => &mut c.imap,
                Field::Smtp => &mut c.smtp,
                _ => return None,
            });
        }
        let w = self.writing.as_mut().filter(|w| !w.busy)?;
        w.changed = true;
        Some(match f {
            Field::To => &mut w.to,
            Field::Cc => &mut w.cc,
            Field::Bcc => &mut w.bcc,
            Field::Subject => &mut w.subject,
            _ => return None,
        })
    }

    fn type_text(&mut self, s: &str) {
        self.caret = true;
        self.problem = None;
        match self.focus {
            Some(Field::Body) => {
                if let Some(w) = self.writing.as_mut().filter(|w| !w.busy) {
                    w.body.insert(s, MAX_BODY);
                    w.changed = true;
                }
            }
            Some(f) => {
                let max = if matches!(f, Field::To | Field::Cc | Field::Bcc) { 8000 } else { 300 };
                let all = self.selected.take() == Some(f);
                let Some(t) = self.text_mut(f) else { return };
                if all {
                    t.clear();
                }
                for c in s.chars().filter(|c| !c.is_control()) {
                    if t.len() + c.len_utf8() <= max {
                        t.push(c);
                    }
                }
            }
            None => {}
        }
    }

    /// Works out again where the lines of the long texts break.
    fn wrap(&mut self, f: &Fonts) {
        let width = view::body_width(self);
        if let Some(o) = &mut self.open
            && let Some(m) = &o.message
            && o.width != width
        {
            o.width = width;
            o.lines = editor::lines(&m.text, width * 64, advance(&f.regular14));
        }
        let width = dialogs::editor_width(self);
        if let Some(w) = &mut self.writing {
            w.lines = editor::lines(&w.body.text, width * 64, advance(&f.regular14));
        }
    }

    /// Scrolls the text being written so that the caret is seen.
    fn follow(&mut self) {
        let h = self.layout.editor.h - 16;
        if let Some(w) = &mut self.writing {
            let y = w.body.line(&w.lines) as i32 * LINE;
            w.scroll = w.scroll.clamp((y + LINE - h).max(0), y);
        }
    }

    fn body_key(&mut self, f: &Fonts, k: u32) -> bool {
        self.wrap(f);
        let page = (self.layout.editor.h / LINE - 1).max(1);
        let Some(w) = self.writing.as_mut().filter(|w| !w.busy) else { return false };
        let width = advance(&f.regular14);
        let (e, lines) = (&mut w.body, &w.lines);
        match key::plain(k) {
            key::LEFT => e.left(),
            key::RIGHT => e.right(),
            key::UP => e.go(lines, -1, width),
            key::DOWN => e.go(lines, 1, width),
            key::PAGE_UP => e.go(lines, -page, width),
            key::PAGE_DOWN => e.go(lines, page, width),
            key::HOME => e.home(lines),
            key::END => e.end(lines, width),
            key::BACKSPACE => {
                e.backspace();
                w.changed = true;
            }
            key::DELETE => {
                e.delete();
                w.changed = true;
            }
            key::ENTER => {
                e.insert("\n", MAX_BODY);
                w.changed = true;
            }
            _ => return false,
        }
        self.caret = true;
        self.wrap(f);
        self.follow();
        true
    }

    fn key(&mut self, d: &Display, f: &Fonts, k: u32) {
        let plain = key::plain(k);
        if k == key::CTRL | 'v' as u32 && self.focus.is_some() {
            let mut buf = core::mem::take(&mut self.clip);
            buf.resize(64 * 1024, 0);
            let n = d.clipboard(&mut buf).map_or(0, |r| r.0.min(buf.len()));
            self.type_text(String::from_utf8_lossy(&buf[..n]).trim_end_matches('\u{fffd}'));
            // It may have been a password.
            buf.fill(0);
            self.clip = buf;
            self.wrap(f);
            return self.follow();
        }
        if self.focus == Some(Field::Body) && self.dialog.is_none() && self.body_key(f, k) {
            return;
        }
        if k == key::CTRL | 'a' as u32 {
            return self.select_all();
        }
        match plain {
            key::ESCAPE => {
                if self.dialog.is_some() {
                    self.close_dialog();
                } else if self.writing.is_some() {
                    self.act(Target::CloseWriting);
                } else if self.focus == Some(Field::Search) {
                    self.act(Target::ClearSearch);
                } else {
                    self.open = None;
                }
            }
            key::TAB => {
                let all = &self.layout.fields;
                if !all.is_empty() {
                    let at = all.iter().position(|f| Some(*f) == self.focus);
                    self.focus = Some(all[at.map_or(0, |i| (i + 1) % all.len())]);
                    self.caret = true;
                    self.select_all();
                }
            }
            key::ENTER if self.dialog.is_some() => self.act(Target::Confirm),
            key::ENTER if self.focus == Some(Field::Search) => self.start_search(),
            key::BACKSPACE if self.focus.is_some() => {
                let all = self.selected.take() == self.focus;
                if let Some(t) = self.focus.and_then(|f| self.text_mut(f)) {
                    if all { t.clear() } else { _ = t.pop() }
                }
                self.caret = true;
            }
            _ if self.focus.is_none() && self.dialog.is_none() => self.shortcut(k),
            _ => {
                if let Some(c) = char::from_u32(k).filter(|c| !c.is_control() && k < 0xe000) {
                    self.type_text(c.encode_utf8(&mut [0; 4]));
                    if self.focus == Some(Field::Body) {
                        self.wrap(f);
                        self.follow();
                    }
                }
            }
        }
    }

    /// Selects the text of the one-line field in use.
    fn select_all(&mut self) {
        self.selected = self.focus.filter(|f| *f != Field::Body && !self.text(*f).is_empty());
    }

    fn shortcut(&mut self, k: u32) {
        let step = |app: &mut App, by: i32| {
            let n = app.shown().map_or(0, |n| n as i32 + by);
            if n >= 0 && (n as usize) < app.list.len() {
                app.show(n as usize);
                let y = n * view::ROW_H;
                let h = app.layout.list.h;
                app.list_scroll = app.list_scroll.clamp((y + view::ROW_H - h).max(0), y);
            }
        };
        match key::plain(k) {
            key::DOWN => return step(self, 1),
            key::UP => return step(self, -1),
            key::PAGE_DOWN => self.body_scroll += self.layout.body.h - LINE,
            key::PAGE_UP => self.body_scroll -= self.layout.body.h - LINE,
            key::DELETE => return self.act(Target::Delete),
            _ => {}
        }
        match char::from_u32(k).map(|c| c.to_ascii_lowercase()) {
            Some('n') => self.act(Target::Write),
            Some('r') => self.act(Target::Reply),
            Some('a') => self.act(Target::ReplyAll),
            Some('f') => self.act(Target::Forward),
            Some('u') => self.act(Target::Unread),
            Some('/') => self.focus = Some(Field::Search),
            _ => {}
        }
    }

    fn start_search(&mut self) {
        let s = String::from(self.search.trim());
        self.searched = (!s.is_empty()).then_some(s);
        self.reload();
    }

    pub fn target_at(&self, x: i32, y: i32) -> Option<Target> {
        self.layout.hits.iter().rev().find(|(r, _)| r.contains(x, y)).map(|h| h.1)
    }

    fn act(&mut self, t: Target) {
        let ready = self.open.as_ref().is_some_and(|o| o.message.is_some());
        match t {
            Target::Write => self.write_new(),
            Target::AllInboxes => self.go(Place::AllInboxes),
            Target::Folder(a, n) => {
                if let Some(f) = self.folders_of(a).get(n) {
                    self.go(Place::Folder(a, f.id.clone()));
                }
            }
            Target::AccountMenu(id) => self.dialog(Dialog::Account { id, sure: false }),
            Target::Again(id) => self.again(id),
            Target::AddAccount => self.add_account(),
            Target::Refresh => {
                self.note.clear();
                if self.loading == 0 {
                    self.check();
                }
            }
            Target::Field(f) => {
                self.focus = Some(f);
                self.selected = None;
                self.caret = true;
            }
            Target::ClearSearch => {
                self.focus = None;
                self.search.clear();
                if self.searched.take().is_some() {
                    self.reload();
                }
            }
            Target::Row(n) => {
                self.focus = None;
                self.show(n);
            }
            Target::More => self.load_more(),
            Target::Reply | Target::ReplyAll | Target::Forward | Target::EditDraft if ready => {
                self.answer(t)
            }
            Target::Archive if ready => self.move_shown(Role::Archive),
            Target::Delete if ready => self.delete(),
            Target::Flag if ready => {
                let on = self.open.as_ref().is_some_and(|o| o.item.m.flagged);
                self.mark(Mark::Flagged(!on));
            }
            Target::Unread if ready => self.mark(Mark::Seen(false)),
            Target::Attachment(n) => self.save_attachment(n),
            Target::ToEvent if ready && self.may_ask_claude() => {
                self.dialog(Dialog::AskClaude { busy: false })
            }
            Target::Invitation if ready => self.invitation(),
            Target::From => {
                // The next account.
                if let Some(w) = self.writing.as_mut().filter(|w| !w.busy) {
                    let all = &self.store.accounts;
                    let at = all.iter().position(|a| a.id == w.account).unwrap_or(0);
                    w.account = all[(at + 1) % all.len()].id;
                }
            }
            Target::Attach => {
                let home = self.store.home();
                self.files(home);
            }
            Target::Detach(n) => {
                if let Some(w) = self.writing.as_mut().filter(|w| !w.busy)
                    && n < w.attachments.len()
                {
                    w.attachments.remove(n);
                    w.changed = true;
                }
            }
            Target::Send => self.send(),
            Target::CloseWriting => match &self.writing {
                Some(w) if w.busy => {}
                Some(w) if w.changed => self.dialog(Dialog::Keep),
                _ => {
                    self.writing = None;
                    self.focus = None;
                    self.problem = None;
                }
            },
            Target::Outside => {
                if !matches!(self.dialog, Some(Dialog::Connect(_) | Dialog::Code { .. })) {
                    self.close_dialog();
                }
            }
            Target::Close => self.close_dialog(),
            Target::Discard => {
                self.close_dialog();
                self.writing = None;
                self.focus = None;
            }
            Target::Entry(n) => {
                let Some(Dialog::Files { dir, entries, .. }) = &self.dialog else { return };
                let Some((name, is_dir)) = entries.get(n) else { return };
                let path =
                    if dir.is_empty() { name.clone() } else { alloc::format!("{dir}/{name}") };
                if *is_dir { self.files(path) } else { self.attach(&path) }
            }
            Target::Up => {
                if let Some(Dialog::Files { dir, .. }) = &self.dialog {
                    let up = dir.rsplit_once('/').map_or("", |d| d.0).to_string();
                    self.files(up);
                }
            }
            Target::Remove => {
                if let Some(Dialog::Account { sure, .. }) = &mut self.dialog {
                    *sure = true;
                }
            }
            Target::Confirm => self.confirm(),
            Target::Microsoft => self.connect_microsoft(),
            Target::Notices if self.store.notices.on == Some(true) => self.set_notices(false),
            Target::Notices => self.dialog(Dialog::Notices),
            _ => {}
        }
    }

    /// The main button of the dialog.
    fn confirm(&mut self) {
        match &self.dialog {
            Some(Dialog::Connect(c)) if c.second && c.service == Service::Microsoft => {
                self.close_dialog()
            }
            Some(Dialog::Connect(_)) => self.connect(),
            Some(Dialog::Account { id, sure: true }) => self.remove(*id),
            Some(Dialog::Account { .. } | Dialog::Code { .. }) => self.close_dialog(),
            Some(Dialog::Keep) => self.keep_draft(),
            Some(Dialog::Notices) => {
                self.dialog = None;
                self.set_notices(true);
            }
            Some(Dialog::DeleteForever) => {
                self.dialog = None;
                if let Some(o) = &self.open {
                    let i = o.item.clone();
                    self.ask(i.account, Task::Delete { folder: i.folder, id: i.m.id });
                    self.take_away();
                }
            }
            Some(Dialog::AskClaude { busy: false }) => self.ask_claude(),
            _ => {}
        }
    }

    /// Handles an input event; returns whether to draw again.
    fn input(&mut self, d: &Display, f: &Fonts, e: &display::Event) -> bool {
        if e.is(EventKind::Focus) {
            self.focused = e.code == 1;
            if self.focused {
                self.looked_at();
            }
            return self.focused;
        }
        if e.is(EventKind::Key) || e.is(EventKind::ButtonDown) {
            // The user went on.
            self.wanted = 0;
        }
        if e.is(EventKind::Key) {
            self.key(d, f, e.code);
            return true;
        }
        if e.is(EventKind::Scroll) {
            let by = e.code as i32 * 3 * LINE;
            let l = &self.layout;
            if let Some(Dialog::Files { scroll, .. }) = &mut self.dialog {
                *scroll = (*scroll + by).clamp(0, l.max_files);
            } else if self.dialog.is_some() {
                return false;
            } else if let Some(w) = &mut self.writing {
                w.scroll = (w.scroll + by).clamp(0, l.max_editor);
            } else if l.side.contains(e.x, e.y) {
                self.side_scroll += by;
            } else if l.list.contains(e.x, e.y) {
                self.list_scroll += by;
            } else {
                self.body_scroll += by;
            }
            return true;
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
            if target == Some(Target::Field(Field::Body)) {
                let r = self.layout.editor;
                self.focus = Some(Field::Body);
                self.caret = true;
                if let Some(w) = &mut self.writing {
                    let line = ((e.y - r.y - 8 + w.scroll) / LINE).max(0) as usize;
                    let line = line.min(w.lines.len().saturating_sub(1));
                    let x = (e.x - r.x - 12) * 64;
                    w.body.place(&w.lines, line, x, advance(&f.regular14));
                }
            }
            return true;
        }
        if e.is(EventKind::ButtonUp) && e.code == 0 {
            if let Some(t) = self.pressed.take().filter(|t| Some(*t) == target) {
                match t {
                    Target::CopyText => {
                        if let Some(m) = self.open.as_ref().and_then(|o| o.message.as_ref()) {
                            let ok = d.set_clipboard(m.text.as_bytes()).is_ok();
                            self.say(if ok { "mail.copied" } else { "mail.error.too_big" });
                        }
                    }
                    t => self.act(t),
                }
            }
            return true;
        }
        false
    }

    fn tick(&mut self) {
        self.now = work::now();
        self.zone = Zone::from_id(syscall::time_zone());
        if self.now - self.last_check >= CHECK_EVERY && self.loading == 0 {
            self.check();
            self.look_everywhere(false);
        }
    }
}

fn login(a: &Account, secret: &str) -> Login {
    Login {
        account: a.id,
        kind: a.kind,
        email: a.email.clone(),
        user: a.user.clone(),
        imap: a.imap.clone(),
        smtp: a.smtp.clone(),
        secret: String::from(secret),
    }
}

/// The type of a file from its name, for the receiver's program.
fn kind_of(name: &str) -> &'static str {
    let end = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match end.as_str() {
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "txt" | "md" => "text/plain",
        "csv" => "text/csv",
        "ics" => "text/calendar",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}

fn exists(m: &mut Option<Mount>, path: &str) -> bool {
    let Some(m) = m.as_mut() else { return false };
    m.open(path).map(|f| m.close(f)).is_ok()
}

fn main() -> i32 {
    let start = libfoddi::start_args()[0];
    if start & shell::START_CHECK != 0 {
        return notices::look();
    }
    let lang = Lang::from_index(start & 0xff);
    let Ok(mut d) = Display::connect(0) else { return 1 };
    foddi_gfx::theme::apply(d.appearance);
    let f = Fonts::load();
    let flags = LAYER_NORMAL | FLAG_DECORATED | FLAG_RESIZABLE;
    let title = tr(lang, "app.mail");
    let Ok(mut win) = d.create(W, H, PLACE_AUTO, PLACE_AUTO, flags, title) else { return 1 };
    let mut disk = Mount::connect(VFS, "disk", FS_BUF).ok();
    let test = exists(&mut disk, "mail-test-server");
    let now = work::now();
    let mut app = App {
        lang,
        zone: Zone::from_id(syscall::time_zone()),
        w: W,
        h: H,
        store: Store::load(disk),
        secrets: Secrets::open(AUTHD, AUTH_BUF),
        test,
        now,
        folders: Vec::new(),
        errors: Vec::new(),
        unread: Vec::new(),
        place: Place::AllInboxes,
        list: Vec::new(),
        totals: Vec::new(),
        serial: 0,
        loading: 0,
        search: String::new(),
        searched: None,
        open: None,
        writing: None,
        dialog: None,
        problem: None,
        focus: None,
        caret: true,
        selected: None,
        note: String::new(),
        side_scroll: 0,
        list_scroll: 0,
        body_scroll: 0,
        connecting: None,
        last_check: now,
        focused: false,
        wanted: 0,
        hover: None,
        pressed: None,
        pointer: (0, 0),
        layout: Layout::default(),
        clip: Vec::new(),
    };
    // Who was signed in still is, if `authd` kept the password.
    let (mut back, mut out) = (Vec::new(), Vec::new());
    for a in &app.store.accounts {
        if app.secrets.load(a.id, &a.target()) { back.push(a.id) } else { out.push(a.id) }
    }
    out.into_iter().for_each(|id| app.fail(id, Error::SignIn));
    let draw = |app: &mut App, win: &mut display::Surface| {
        app.wrap(&f);
        let (w, h) = (app.w, app.h);
        let mut c = Canvas::new(win.pixels(), w, h, w as usize);
        app.layout = view::draw(&mut c, &f, app);
        // What was drawn may have been scrolled too far.
        let before = (app.side_scroll, app.list_scroll, app.body_scroll);
        app.side_scroll = app.side_scroll.clamp(0, app.layout.max_side);
        app.list_scroll = app.list_scroll.clamp(0, app.layout.max_list);
        app.body_scroll = app.body_scroll.clamp(0, app.layout.max_body);
        if before != (app.side_scroll, app.list_scroll, app.body_scroll) {
            app.layout = view::draw(&mut c, &f, app);
        }
    };
    draw(&mut app, &mut win);
    let _ = d.present_all(&win);
    let _ = d.show(&win, true);
    println!(
        "mail: ready ({} accounts, {} signed in{})",
        app.store.accounts.len(),
        back.len(),
        if test { ", test servers" } else { "" }
    );
    if work::start(d.notification, test) {
        for id in back {
            app.ask(id, Task::Folders { new: false });
        }
    }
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
            dirty = true;
        }
        while let Some(r) = work::result() {
            app.done(r);
            dirty = true;
        }
        while let Some(e) = d.next_event() {
            if e.is(EventKind::Close) {
                // A message half written is not lost with the window.
                if app.writing.as_ref().is_some_and(|w| w.changed || w.busy) {
                    app.act(Target::CloseWriting);
                    dirty = true;
                    continue;
                }
                println!("mail: closed");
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
            if e.is(EventKind::AppearanceChanged) {
                foddi_gfx::theme::apply(e.code);
                dirty = true;
                continue;
            }
            // Letters typed quickly are drawn together; other events may
            // need the places of what changed.
            let letter = e.is(EventKind::Key) && (e.code == key::BACKSPACE || e.code >= ' ' as u32);
            if dirty && !letter {
                draw(&mut app, &mut win);
                let _ = d.present_all(&win);
                dirty = false;
            }
            dirty |= app.input(&d, &f, &e);
        }
        if dirty {
            draw(&mut app, &mut win);
            let _ = d.present_all(&win);
        }
    }
}
