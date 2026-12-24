//! The Accounts page (sidebar > Accounts, M28 and SEC5, ADR-0096): the
//! user, their password (set, change, remove) with the recovery code shown
//! once, after how long without input the screen locks, and whether the
//! files in the user's folder are encrypted (ADR-0112). The password
//! goes to `authd` (`libfoddi::auth`) and is kept nowhere here; the lock
//! time is `FoddiOS/lock`, which the shell reads.

use crate::{CONTENT_W, CONTENT_X, Page as SettingsPage, Settings, Target};
use core::fmt::Write;
use foddi_gfx::ui::{self, ButtonKind, State, color};
use foddi_gfx::{Canvas, Rect, icons};
use foddi_locale::{Text, tr, tr_fmt};
use libfoddi::auth;
use libfoddi::fs;
use libfoddi::ipc::Handle;
use libfoddi::println;
use libfoddi::syscall::{EACCES, EBUSY, EINVAL};

/// `authd`'s endpoint, with the Settings badge.
const AUTHD: Handle = 13;
/// Where the object shared with `authd` is mapped during a call.
const AUTH_BUF: u64 = 0x2500_0000;
/// The longest password, in bytes, and the shortest, in characters
/// (`foddi_vault`).
const FIELD_MAX: usize = 128;
const PASSWORD_MIN: usize = 8;

/// The lock time: its file, the choices in minutes (0 never) and the one
/// the shell uses without a file.
const LOCK: &str = "FoddiOS/lock";
const LOCK_MINUTES: [u32; 5] = [1, 5, 10, 30, 0];
const LOCK_DEFAULT: u32 = 10;

const USER_CARD: Rect = Rect::new(CONTENT_X, 80, CONTENT_W, 76);
const PASS_CARD: Rect = Rect::new(CONTENT_X, 168, CONTENT_W, 176);
const FIELD_GAP: i32 = 12;
const FIELD_W: i32 = (CONTENT_W - 40 - 2 * FIELD_GAP) / 3;
const BUTTON_Y: i32 = PASS_CARD.y + 126;
const LOCK_CARD: Rect = Rect::new(CONTENT_X, 356, CONTENT_W, 104);
const FILES_CARD: Rect = Rect::new(CONTENT_X, 472, CONTENT_W, 100);
const NOTE_Y: i32 = 576;
/// The page looks again while files are being changed.
pub const FILES_TICK: u64 = 1 << 21;
const FILES_TICK_MS: u64 = 1000;
const CODE_BOX: Rect = Rect::new(CONTENT_X + 20, PASS_CARD.y + 76, CONTENT_W - 40, 40);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    Field(usize),
    /// Set or change the password.
    Save,
    Remove,
    CodeDone,
    /// One of `LOCK_MINUTES`.
    LockAfter(usize),
    /// Encrypt the files, or change them back.
    Files,
}

pub struct Page {
    status: auth::Status,
    /// The current password, the new one, the new one again.
    fields: [Text<FIELD_MAX>; 3],
    focus: usize,
    /// The recovery code, shown once.
    code: Option<Text<32>>,
    /// Why it did not work or what happened (catalog key, is an error).
    note: Option<(&'static str, bool)>,
    minutes: u32,
    /// How far the encryption of the files is.
    files: fs::Encryption,
    /// Save or Remove, done after the next redraw, which says so.
    pub working: Option<Action>,
}

impl Page {
    pub fn new() -> Page {
        Page {
            status: auth::Status::default(),
            fields: [const { Text::new() }; 3],
            focus: 0,
            code: None,
            note: None,
            minutes: LOCK_DEFAULT,
            files: fs::Encryption::default(),
            working: None,
        }
    }

    /// Leaves nothing typed behind.
    pub fn clear(&mut self) {
        self.fields.iter_mut().for_each(Text::wipe);
        if let Some(code) = &mut self.code {
            code.wipe();
        }
        self.code = None;
        self.note = None;
        self.focus = self.first();
    }

    pub fn reload(&mut self) {
        self.clear();
        self.read_status();
        let mut buf = [0u8; 32];
        let n = crate::disk().and_then(|mut m| m.read_file(LOCK, &mut buf)).unwrap_or(0);
        self.minutes = core::str::from_utf8(&buf[..n])
            .ok()
            .and_then(|t| t.trim().strip_prefix("after=")?.parse().ok())
            .unwrap_or(LOCK_DEFAULT);
    }

    fn read_status(&mut self) {
        self.status = auth::status(AUTHD).unwrap_or_else(|e| {
            println!("settings: accounts: no answer about the password: error {e}");
            auth::Status::default()
        });
        if self.status.files_damaged {
            println!("settings: accounts: the key of the encrypted files is damaged or missing");
        }
        self.focus = self.first();
        self.read_files();
    }

    fn read_files(&mut self) {
        self.files = crate::disk().and_then(|mut m| m.encryption()).unwrap_or_default();
    }

    /// The switch for the files can be used: with a password, or to turn
    /// it off when the password is gone.
    fn files_switch(&self) -> bool {
        self.status.open
            && !self.status.files_damaged
            && (self.status.has_password || self.status.files)
    }

    /// The first field shown: the current password only when there is one.
    fn first(&self) -> usize {
        if self.status.has_password { 0 } else { 1 }
    }

    fn save_lock(&mut self, minutes: u32) {
        let mut text = Text::<16>::new();
        let _ = writeln!(text, "after={minutes}");
        match crate::disk().and_then(|mut m| m.save(LOCK, text.as_str().as_bytes())) {
            Ok(()) => {
                self.minutes = minutes;
                println!("settings: accounts: lock after {minutes} minute(s)");
            }
            Err(e) => {
                println!("settings: accounts: lock time not saved: error {e}");
                self.note = Some(("accounts.lock.failed", true));
            }
        }
    }
}

/// Field `i`, when `first` is the first one shown.
fn field_rect(i: usize, first: usize) -> Rect {
    let x = CONTENT_X + 20 + (i - first) as i32 * (FIELD_W + FIELD_GAP);
    Rect::new(x, PASS_CARD.y + 76, FIELD_W, 34)
}

fn lock_button(i: usize) -> Rect {
    let w = (CONTENT_W - 40 - 4 * 8) / 5;
    Rect::new(CONTENT_X + 20 + i as i32 * (w + 8), LOCK_CARD.y + 58, w, 32)
}

impl Settings<'_> {
    /// Save, then Remove at its left.
    fn accounts_buttons(&self) -> [Rect; 2] {
        let f = &self.f.medium14;
        let p = &self.accounts;
        let save = if p.code.is_some() {
            "auth.code.done"
        } else if p.status.has_password {
            "accounts.change"
        } else {
            "auth.recover.go"
        };
        let w = ui::button_width(f, tr(self.lang, save));
        let save = Rect::new(PASS_CARD.right() - 20 - w, BUTTON_Y, w, 34);
        let w = ui::button_width(f, tr(self.lang, "accounts.remove"));
        [save, Rect::new(save.x - 12 - w, BUTTON_Y, w, 34)]
    }

    pub fn accounts_target(&self, x: i32, y: i32) -> Option<Target> {
        let p = &self.accounts;
        if !p.status.can_set {
            return None;
        }
        let [save, remove] = self.accounts_buttons();
        let action = if p.code.is_some() {
            save.contains(x, y).then_some(Action::CodeDone)
        } else if let Some(i) = (p.first()..3).find(|&i| field_rect(i, p.first()).contains(x, y)) {
            Some(Action::Field(i))
        } else if save.contains(x, y) {
            Some(Action::Save)
        } else if p.status.has_password && remove.contains(x, y) {
            Some(Action::Remove)
        } else {
            None
        };
        action
            .or_else(|| {
                let i = (0..LOCK_MINUTES.len()).find(|&i| lock_button(i).contains(x, y))?;
                p.status.has_password.then_some(Action::LockAfter(i))
            })
            .or_else(|| (p.files_switch() && FILES_CARD.contains(x, y)).then_some(Action::Files))
            .map(Target::Accounts)
    }

    pub fn draw_accounts(&self, c: &mut Canvas) {
        let f = self.f;
        let l = self.lang;
        let p = &self.accounts;
        self.title(c, tr(l, "settings.nav.accounts"));
        self.head(c, USER_CARD, icons::USER, self.name.as_str(), tr(l, "accounts.local"));

        let r = PASS_CARD;
        Self::card(c, r, State::Normal);
        let (title, text) = match (&p.code, p.status) {
            (Some(_), _) => ("auth.code.title", "accounts.code.text"),
            (_, s) if !s.can_set => ("accounts.none", "accounts.nodisk"),
            (_, s) if s.has_password => ("accounts.set", "accounts.set.text"),
            _ => ("accounts.none", "accounts.none.text"),
        };
        f.medium14.draw(c, r.x + 20, r.y + 28, tr(l, title), color::foreground());
        f.regular14.draw_wrapped(c, r.x + 20, r.y + 48, r.w - 40, 18, tr(l, text), color::muted());
        if !p.status.can_set {
            return;
        }
        let [save, remove] = self.accounts_buttons();
        let button = |c: &mut Canvas, r, key, kind, action| {
            let state = self.state(Target::Accounts(action));
            ui::button(c, &f.medium14, r, tr(l, key), kind, state);
        };
        if let Some(code) = &p.code {
            c.fill_round_rect(CODE_BOX, 10, color::canvas());
            let w = f.medium16.width(code.as_str());
            let x = CODE_BOX.x + (CODE_BOX.w - w) / 2;
            let ink = color::foreground();
            f.medium16.draw_centered_v(c, x, CODE_BOX.y, CODE_BOX.h, code.as_str(), ink);
            button(c, save, "auth.code.done", ButtonKind::Primary, Action::CodeDone);
        } else {
            let hints = [
                "auth.current",
                if p.status.has_password { "auth.new" } else { "auth.password" },
                if p.status.has_password { "accounts.again" } else { "setup.password.again" },
            ];
            for (i, hint) in hints.into_iter().enumerate().skip(p.first()) {
                let mut dots = Text::<{ 3 * FIELD_MAX }>::new();
                // What does not fit is not drawn: the field is a fixed size.
                for _ in 0..p.fields[i].as_str().chars().count().min(22) {
                    let _ = dots.write_char('\u{2022}');
                }
                let (hint, focused) = (tr(l, hint), i == p.focus);
                let (r, text) = (field_rect(i, p.first()), dots.as_str());
                ui::text_field(c, &f.regular14, r, text, hint, focused, focused);
            }
            let has = p.status.has_password;
            let key = if has { "accounts.change" } else { "auth.recover.go" };
            button(c, save, key, ButtonKind::Primary, Action::Save);
            if has {
                button(c, remove, "accounts.remove", ButtonKind::Secondary, Action::Remove);
            }
        }

        let r = LOCK_CARD;
        Self::card(c, r, State::Normal);
        f.medium14.draw(c, r.x + 20, r.y + 28, tr(l, "accounts.lock"), color::foreground());
        let text = if p.status.has_password { "accounts.lock.text" } else { "accounts.lock.none" };
        f.regular14.draw(c, r.x + 20, r.y + 46, tr(l, text), color::muted());
        for (i, minutes) in LOCK_MINUTES.into_iter().enumerate() {
            let chosen = p.status.has_password && minutes == p.minutes;
            let kind = if chosen { ButtonKind::Primary } else { ButtonKind::Secondary };
            let state = if p.status.has_password {
                self.state(Target::Accounts(Action::LockAfter(i)))
            } else {
                State::Disabled
            };
            let mut n = Text::<8>::new();
            let _ = write!(n, "{minutes}");
            let mut buf = [0u8; 32];
            let label = match minutes {
                0 => tr(l, "accounts.lock.never"),
                _ => tr_fmt(l, "accounts.lock.minutes", n.as_str(), &mut buf),
            };
            ui::button(c, &f.regular14, lock_button(i), label, kind, state);
        }

        self.draw_files(c);

        let note = if p.working.is_some() {
            Some(("auth.checking", false))
        } else {
            p.note.or(Some(("accounts.unaudited", false)))
        };
        if let Some((key, error)) = note {
            let ink = if error { color::danger() } else { color::muted() };
            let (x, w) = (CONTENT_X + 4, CONTENT_W - 8);
            f.regular14.draw_wrapped(c, x, NOTE_Y + 14, w, 18, tr(l, key), ink);
        }
    }

    /// The card with the switch for the files.
    fn draw_files(&self, c: &mut Canvas) {
        let (f, l, p, r) = (self.f, self.lang, &self.accounts, FILES_CARD);
        let state = if p.files_switch() {
            self.state(Target::Accounts(Action::Files))
        } else {
            State::Normal
        };
        Self::card(c, r, state);
        f.medium14.draw(c, r.x + 20, r.y + 28, tr(l, "accounts.files"), color::foreground());
        let (tx, ty) = Self::toggle_at(r);
        ui::toggle(c, tx, ty, p.status.files, state);
        let mut n = Text::<24>::new();
        let _ = write!(n, "{}", if p.files.working { p.files.done } else { p.files.left_out });
        let mut buf = [0u8; 200];
        let damaged = p.status.files_damaged;
        let text = match (p.status.files, p.files) {
            _ if damaged => tr(l, "accounts.files.damaged"),
            (false, s) if !s.working && s.left_out > 0 => {
                tr_fmt(l, "accounts.files.back.left", n.as_str(), &mut buf)
            }
            (false, s) if s.working && s.done > 0 => {
                tr_fmt(l, "accounts.files.back", n.as_str(), &mut buf)
            }
            (false, _) if !p.status.has_password => tr(l, "accounts.files.none"),
            (false, _) => tr(l, "accounts.files.text"),
            (true, _) if !p.status.has_password => tr(l, "accounts.files.open"),
            (true, s) if s.working => tr_fmt(l, "accounts.files.working", n.as_str(), &mut buf),
            (true, s) if s.left_out > 0 => tr_fmt(l, "accounts.files.left", n.as_str(), &mut buf),
            (true, _) => tr(l, "accounts.files.on"),
        };
        let w = tx - r.x - 40;
        let ink = if damaged { color::danger() } else { color::muted() };
        f.regular14.draw_wrapped(c, r.x + 20, r.y + 48, w, 18, text, ink);
    }

    /// Looks again how far the files are; true when the page changed.
    pub fn accounts_files_tick(&mut self) -> bool {
        let before = self.accounts.files;
        self.accounts.read_files();
        self.accounts.files != before
    }

    /// Asks for the next look while files are being changed.
    pub fn accounts_follow(&self, n: Handle) -> bool {
        self.page == SettingsPage::Section(crate::NAV_ACCOUNTS)
            && self.accounts.files.working
            && libfoddi::ipc::notify_after(n, FILES_TICK, FILES_TICK_MS).is_ok()
    }

    /// A key typed on the page.
    pub fn accounts_key(&mut self, k: u32) -> bool {
        use libfoddi::display::key;
        let p = &mut self.accounts;
        if self.page != SettingsPage::Section(crate::NAV_ACCOUNTS)
            || !p.status.can_set
            || p.working.is_some()
        {
            return false;
        }
        if p.code.is_some() {
            if k == key::ENTER {
                self.accounts_activate(Action::CodeDone);
            }
            return k == key::ENTER;
        }
        match k {
            key::ENTER if p.focus < 2 => p.focus += 1,
            key::ENTER => self.accounts_activate(Action::Save),
            key::TAB => p.focus = if p.focus == 2 { p.first() } else { p.focus + 1 },
            key::BACKSPACE => p.fields[p.focus].pop(),
            _ => {
                let typed = char::from_u32(k).filter(|ch| !ch.is_control() && k < 0xe000);
                let Some(ch) = typed else { return false };
                let field = &mut p.fields[p.focus];
                if field.as_str().len() + ch.len_utf8() > FIELD_MAX {
                    return false;
                }
                let _ = field.write_char(ch);
                p.note = None;
            }
        }
        true
    }

    pub fn accounts_activate(&mut self, a: Action) {
        let p = &mut self.accounts;
        if p.working.is_some() {
            return;
        }
        match a {
            Action::Field(i) => p.focus = i,
            Action::CodeDone => p.clear(),
            Action::LockAfter(i) => {
                p.note = None;
                p.save_lock(LOCK_MINUTES[i]);
            }
            Action::Files => {
                let on = !p.status.files;
                p.note = None;
                match auth::encrypt_files(AUTHD, on) {
                    Ok(()) => println!("settings: accounts: files encrypted: {on}"),
                    Err(e) => {
                        println!("settings: accounts: encryption of files not changed: error {e}");
                        p.note = Some(("accounts.files.failed", true));
                    }
                }
                let typed = p.focus;
                p.read_status();
                p.focus = typed;
                if p.status.files_damaged {
                    // The card says what is wrong.
                    p.note = None;
                }
            }
            Action::Save => {
                let [_, new, again] = &p.fields;
                if new.as_str().chars().count() < PASSWORD_MIN {
                    p.note = Some(("auth.short", true));
                } else if new.as_str() != again.as_str() {
                    p.note = Some(("auth.differ", true));
                } else {
                    p.working = Some(a);
                }
            }
            Action::Remove if p.fields[0].as_str().is_empty() => {
                p.focus = 0;
                p.note = Some(("accounts.remove.how", true));
            }
            Action::Remove => p.working = Some(a),
        }
    }

    /// Talks to `authd` (after the page said so: it takes a moment).
    pub fn accounts_work(&mut self) {
        let p = &mut self.accounts;
        let Some(action) = p.working.take() else { return };
        let result = auth::Buf::new(AUTH_BUF).and_then(|mut buf| {
            let [old, new, _] = &p.fields;
            if action == Action::Remove {
                return buf.remove(AUTHD, old.as_str()).map(|()| None);
            }
            buf.set(AUTHD, old.as_str(), new.as_str()).map(|code| {
                let mut t = Text::<32>::new();
                let _ = t.write_str(code);
                Some(t)
            })
        });
        match result {
            Ok(code) => {
                println!(
                    "settings: accounts: password {}",
                    if code.is_some() { "set, recovery code shown" } else { "removed" }
                );
                p.clear();
                p.note = code.is_none().then_some(("accounts.removed", false));
                p.code = code;
                p.read_status();
            }
            Err(e) => {
                println!("settings: accounts: password not changed: error {e}");
                p.fields[0].wipe();
                p.focus = p.first();
                p.note = Some((
                    match e {
                        EACCES => "auth.wrong",
                        EBUSY => "accounts.wait",
                        EINVAL => "auth.invalid",
                        _ => "auth.failed",
                    },
                    true,
                ));
            }
        }
    }
}
