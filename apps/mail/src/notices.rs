//! Notifications of new mail (ADR-0093). The open app looks every five
//! minutes, and while it is closed the shell starts it for one look without
//! a window ([`look`]). Only when the user said yes to the question.
//!
//! The shell gets who wrote and the subject to show them, over IPC: neither
//! is written to the disk or to the log.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use foddi_mail::{Page, Role, notices};
use foddi_online::secrets::Secrets;
use libfoddi::fs::Mount;
use libfoddi::ipc;
use libfoddi::{println, shell, syscall};

use crate::store::{Account, Kind, Store};
use crate::work::{self, Done, Job, Task};
use crate::{AUTH_BUF, AUTHD, App, Dialog, FS_BUF, SHELL, VFS, exists, login};

const TEXT_BUF: u64 = 0x1c00_0000;
/// The longest a look without a window may last.
const LONGEST_MS: u64 = 120_000;
const TIME_UP: u64 = 1;
/// The number of the lists that are only asked for the notifications.
pub const SERIAL: u32 = 0;

/// The inbox, by the name every server knows.
fn inbox(a: &Account) -> String {
    String::from(if a.kind == Kind::Microsoft { "inbox" } else { "INBOX" })
}

/// Tells the desktop which messages of the inbox `page` are new, unless the
/// user is `looking` at them, and remembers them as told.
pub fn tell(store: &mut Store, account: u32, page: &Page, looking: bool) {
    if store.notices.on != Some(true) {
        return;
    }
    let new = store.notices.unseen(account, &page.messages);
    if let Some(m) = new.first().filter(|_| !looking) {
        let from: String = m.from.show().chars().filter(|c| !c.is_control()).take(80).collect();
        let subject: String = m.subject.chars().filter(|c| !c.is_control()).take(160).collect();
        // At most 961 bytes: less than the shell takes (`MAX_NOTICE`).
        let text = alloc::format!("{from}\n{subject}");
        println!("mail: account {account}: {} new", new.len());
        let mark = notices::mark(account, &m.id);
        if let Err(e) = shell::new_mail(SHELL, &text, new.len() as u64, mark, TEXT_BUF) {
            // The screen is locked, for example: next time.
            println!("mail: not told: error {e}");
            return;
        }
    }
    if store.notices.saw(account, &page.messages) {
        store.save_notices();
    }
}

/// Looks once for new messages of every account and ends.
pub fn look() -> i32 {
    let Ok(n) = ipc::notify_create() else { return 1 };
    let mut disk = Mount::connect(VFS, "disk", FS_BUF).ok();
    let test = exists(&mut disk, "mail-test-server");
    let mut store = Store::load(disk);
    if store.notices.on != Some(true) || !work::start(n, test) {
        return 1;
    }
    let mut secrets = Secrets::open(AUTHD, AUTH_BUF);
    let mut waiting = Vec::new();
    for a in &store.accounts {
        // Without its password: the app says so when it is opened.
        if !secrets.load(a.id, &a.target()) {
            continue;
        }
        let Some(secret) = secrets.get(a.id) else { continue };
        let task = Task::List { folder: inbox(a), skip: 0, search: None, serial: SERIAL };
        work::ask(Job::Mail(Box::new(login(a, secret)), task));
        waiting.push(a.id);
    }
    let _ = ipc::notify_after(n, TIME_UP, LONGEST_MS);
    let mut pages = Vec::new();
    while !waiting.is_empty() {
        let Ok(bits) = ipc::notify_wait(n) else { return 1 };
        while let Some(r) = work::result() {
            match r {
                Done::Listed { account, result, .. } => {
                    waiting.retain(|w| *w != account);
                    match result {
                        Ok(p) => pages.push((account, p)),
                        Err(e) => println!("mail: account {account}: no list: {e:?}"),
                    }
                }
                Done::Token { account, token } => {
                    // The user may have opened the app and removed the
                    // account.
                    store = Store::load(store.disk.take());
                    if let Some(target) = store.account(account).map(Account::target) {
                        secrets.put(account, &target, token);
                    }
                }
                _ => {}
            }
        }
        if bits & TIME_UP != 0 {
            break;
        }
    }
    println!("mail: looked for new messages in {} accounts", pages.len());
    // At the end: a click on the first notification opens the app, which
    // needs the tokens renewed here.
    for (account, page) in &pages {
        // The user may have opened the app meanwhile and turned this off, or
        // removed the account.
        store = Store::load(store.disk.take());
        if store.account(*account).is_some() {
            tell(&mut store, *account, page, false);
        }
    }
    0
}

impl App {
    /// Asks, once, whether to tell about new mail.
    pub fn offer_notices(&mut self) {
        if self.store.notices.on.is_none()
            && self.store.disk.is_some()
            && !self.store.accounts.is_empty()
            && self.dialog.is_none()
            && self.writing.is_none()
        {
            self.dialog(Dialog::Notices);
            println!("mail: asking about notifications");
        }
    }

    /// The user's answer.
    pub fn set_notices(&mut self, on: bool) {
        self.store.notices.choose(on);
        let saved = self.store.save_notices();
        println!("mail: notifications {}", if on { "on" } else { "off" });
        self.say(match (saved, on) {
            (false, _) => "mail.not_saved",
            (_, true) => "mail.notices.now_on",
            (_, false) => "mail.notices.now_off",
        });
        if on {
            self.look_everywhere(true);
        }
    }

    /// Asks for the inboxes that are not on the screen; with `all` also for
    /// the others.
    pub fn look_everywhere(&mut self, all: bool) {
        if self.store.notices.on != Some(true) {
            return;
        }
        let shown = if self.searched.is_none() { self.sources() } else { Vec::new() };
        let ids: Vec<u32> = self.store.accounts.iter().map(|a| a.id).collect();
        for id in ids {
            // Without folders it is not signed in: that shows already.
            let Some(folder) = self.folder(id, Role::Inbox) else { continue };
            if all || !shown.contains(&(id, folder.clone())) {
                let task = Task::List { folder, skip: 0, search: None, serial: SERIAL };
                self.ask(id, task);
            }
        }
    }

    /// The user came to the app, perhaps with a click on a notification.
    pub fn looked_at(&mut self) {
        let Some(mark) = shell::mail_wanted(SHELL) else { return };
        // What is being written or asked is not covered.
        if self.writing.is_some() || self.dialog.is_some() {
            return;
        }
        self.wanted = mark;
        if !self.show_wanted() && !self.folders.is_empty() {
            self.go(crate::Place::AllInboxes);
        }
    }

    /// Opens the message of the notification if it is in the list.
    pub fn show_wanted(&mut self) -> bool {
        let wanted = |i: &crate::Item| notices::mark(i.account, &i.m.id) == self.wanted;
        let Some(n) = self.list.iter().position(wanted).filter(|_| self.wanted != 0) else {
            return false;
        };
        self.wanted = 0;
        println!("mail: opening the message of the notification");
        self.show(n);
        true
    }
}

/// Reads the file of the notifications.
pub fn read(m: &mut Mount, path: &str) -> notices::Notices {
    match crate::store::read(m, path, 1 << 20) {
        Ok(b) => notices::Notices::parse(&String::from_utf8_lossy(&b)),
        Err(syscall::ENOENT) => notices::Notices::default(),
        Err(e) => {
            println!("mail: cannot read the notifications: error {e}");
            // Not asked again, and nothing is contacted.
            let mut n = notices::Notices::default();
            n.choose(false);
            n
        }
    }
}
