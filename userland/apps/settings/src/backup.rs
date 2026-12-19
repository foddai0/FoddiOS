//! The Backup page (sidebar > Backup, S7 step 2b, ADR-0058). Without a
//! plan it offers to set one up: where the backups go (a folder on any
//! volume, such as the USB disk), an optional second destination that
//! holds a copy, and the passphrase. Then it shows the recovery code once,
//! the last run, each destination's state and the latest snapshots, with
//! "Back up now" and a restore of a snapshot into
//! `/disk/Restored backups/`. The work is done by `backupd`
//! (`libfoddi::backup`).

use crate::{CONTENT_W, CONTENT_X, Settings, Target};
use core::fmt::Write;
use foddi_gfx::ui::{self, ButtonKind, State, color};
use foddi_gfx::{Canvas, Rect, icon, icons};
use foddi_locale::{Text, time, tr, tr_fmt};
use libfoddi::backup::{self as bk, TextBuf};
use libfoddi::ipc::Handle;
use libfoddi::{println, syscall};

/// backupd's endpoint.
pub const BACKUP: Handle = 10;
/// Where the text object shared with backupd is mapped.
const TEXT_BUF: u64 = 0x1200_0000;

pub const FIELD_MAX: usize = 60;
pub const PASS_MIN: usize = 8;
const DEFAULT_DEST: &str = "/usb/FoddiOS-Backup";
/// Restores go here; never backed up.
const RESTORE_DIR: &str = "/disk/Restored backups";
const MAX_DESTS: usize = 4;
const SNAPS_SHOWN: usize = 4;

// Set-up form.
const SETUP_CARD: Rect = Rect::new(CONTENT_X, 80, CONTENT_W, 300);
pub const FIELDS: [Rect; 3] = [
    Rect::new(CONTENT_X + 20, 80 + 92, CONTENT_W - 40, 34),
    Rect::new(CONTENT_X + 20, 80 + 162, CONTENT_W - 40, 34),
    Rect::new(CONTENT_X + 20, 80 + 232, CONTENT_W - 40 - 140, 34),
];
const SETUP_BUTTON: Rect = Rect::new(CONTENT_X + CONTENT_W - 20 - 120, 80 + 232, 120, 34);
// With a plan.
const STATUS_CARD: Rect = Rect::new(CONTENT_X, 80, CONTENT_W, 92);
const RUN_BUTTON: Rect = Rect::new(CONTENT_X + CONTENT_W - 20 - 140, 80 + 29, 140, 34);
const CODE_CARD: Rect = Rect::new(CONTENT_X, 184, CONTENT_W, 96);
const CODE_DONE: Rect = Rect::new(CONTENT_X + CONTENT_W - 20 - 100, 184 + 50, 100, 34);
const ROW_H: i32 = 30;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    Field(usize),
    SetUp,
    RunNow,
    CodeDone,
    Restore(usize),
}

pub struct Page {
    /// backupd's status words; `None` when it does not answer.
    pub status: Option<[u64; 6]>,
    pub dests: [Text<FIELD_MAX>; MAX_DESTS],
    pub dest_count: usize,
    /// The newest snapshots, newest first: (position, time ms, files).
    pub snaps: [(usize, u64, u64); SNAPS_SHOWN],
    pub snap_count: usize,
    /// The form: destination, copy, passphrase; and the focused field.
    pub fields: [Text<FIELD_MAX>; 3],
    pub focus: usize,
    /// The recovery code, shown once after the setup.
    pub code: Option<Text<32>>,
    /// The last thing that happened (catalog key, is an error).
    pub note: Option<(&'static str, bool)>,
    /// "Back up now" was pressed: the run starts after the next redraw.
    pub running: bool,
    /// Set up pressed: runs after the next redraw, which says so.
    pub setting_up: bool,
}

impl Page {
    pub fn new() -> Page {
        let mut fields = [Text::new(), Text::new(), Text::new()];
        let _ = fields[0].write_str(DEFAULT_DEST);
        Page {
            status: None,
            dests: [Text::new(), Text::new(), Text::new(), Text::new()],
            dest_count: 0,
            snaps: [(0, 0, 0); SNAPS_SHOWN],
            snap_count: 0,
            fields,
            focus: 2,
            code: None,
            note: None,
            running: false,
            setting_up: false,
        }
    }

    fn has_plan(&self) -> bool {
        self.status.is_some_and(|s| s[0] == bk::STATE_READY)
    }

    pub fn reload(&mut self) {
        self.status = bk::call(BACKUP, bk::BK_STATUS).ok().map(|m| m.data);
        self.dest_count = 0;
        self.snap_count = 0;
        if !self.has_plan() {
            return;
        }
        let Ok(mut buf) = TextBuf::new(TEXT_BUF) else { return };
        if let Ok(r) = buf.call(BACKUP, bk::BK_PLAN, "") {
            for line in buf.text(&r).lines() {
                if let Some(rest) = line.strip_prefix("destination ")
                    && self.dest_count < MAX_DESTS
                {
                    let addr = rest.split_once(' ').map_or(rest, |(_, a)| a);
                    let mut t = Text::new();
                    let _ = t.write_str(addr);
                    self.dests[self.dest_count] = t;
                    self.dest_count += 1;
                }
            }
        }
        if let Ok(r) = buf.call(BACKUP, bk::BK_SNAPSHOTS, "") {
            let text = buf.text(&r);
            let total = text.lines().count();
            for (i, line) in text.lines().enumerate().skip(total.saturating_sub(SNAPS_SHOWN)) {
                let mut w = line.split(' ').map(|x| x.parse::<u64>().unwrap_or(0));
                let (t, files) = (w.next().unwrap_or(0), w.next().unwrap_or(0));
                self.snaps[self.snap_count] = (i, t, files);
                self.snap_count += 1;
            }
            // Newest first.
            self.snaps[..self.snap_count].reverse();
            println!("settings: backup: {} destination(s), {} snapshot(s)", self.dest_count, total);
        }
    }
}

fn snap_row(i: usize, top: i32) -> Rect {
    Rect::new(CONTENT_X + 8, top + 44 + i as i32 * ROW_H, CONTENT_W - 16, ROW_H)
}

fn restore_button(i: usize, top: i32) -> Rect {
    let r = snap_row(i, top);
    Rect::new(r.right() - 12 - 96, r.y + 2, 96, r.h - 4)
}

fn date_text(ms: u64, out: &mut Text<24>) {
    let d = time::local(syscall::time_zone(), ms);
    let _ = write!(out, "{:02}/{:02}/{} {:02}:{:02}", d.day, d.month, d.year, d.hour, d.minute);
}

impl Settings<'_> {
    fn backup_lists_top(&self) -> (i32, i32) {
        let top = if self.backup.code.is_some() {
            CODE_CARD.bottom() + 12
        } else {
            STATUS_CARD.bottom() + 12
        };
        let dests_h = 44 + self.backup.dest_count.max(1) as i32 * ROW_H + 8;
        (top, top + dests_h + 12)
    }

    pub fn backup_target(&self, x: i32, y: i32) -> Option<Target> {
        let b = &self.backup;
        b.status?;
        if !b.has_plan() {
            if let Some(i) = (0..3).find(|&i| FIELDS[i].contains(x, y)) {
                return Some(Target::Backup(Action::Field(i)));
            }
            return SETUP_BUTTON.contains(x, y).then_some(Target::Backup(Action::SetUp));
        }
        if RUN_BUTTON.contains(x, y) && !b.running {
            return Some(Target::Backup(Action::RunNow));
        }
        if b.code.is_some() && CODE_DONE.contains(x, y) {
            return Some(Target::Backup(Action::CodeDone));
        }
        let (_, snaps_top) = self.backup_lists_top();
        (0..b.snap_count)
            .find(|&i| restore_button(i, snaps_top).contains(x, y))
            .map(|i| Target::Backup(Action::Restore(i)))
    }

    pub fn draw_backup(&self, c: &mut Canvas) {
        let f = self.f;
        let l = self.lang;
        let b = &self.backup;
        self.title(c, tr(l, "settings.nav.backup"));
        let Some(st) = b.status else {
            let r = Rect::new(CONTENT_X, 80, CONTENT_W, 76);
            self.head(
                c,
                r,
                icons::FILE_ARCHIVE,
                tr(l, "backup.title"),
                tr(l, "backup.unavailable"),
            );
            return;
        };
        if !b.has_plan() {
            let r = SETUP_CARD;
            Self::card(c, r, State::Normal);
            f.medium14.draw(c, r.x + 20, r.y + 28, tr(l, "backup.setup"), color::foreground());
            f.regular14.draw(c, r.x + 20, r.y + 48, tr(l, "backup.setup.desc"), color::muted());
            let labels = ["backup.dest", "backup.copy", "backup.passphrase"];
            let placeholders = ["backup.dest.hint", "backup.copy.hint", "backup.passphrase.hint"];
            for i in 0..3 {
                let fr = FIELDS[i];
                f.regular14.draw(c, fr.x, fr.y - 10, tr(l, labels[i]), color::foreground());
                let mut masked = Text::<FIELD_MAX>::new();
                let shown = if i == 2 {
                    for _ in 0..b.fields[2].as_str().chars().count() {
                        let _ = masked.write_char('*');
                    }
                    masked.as_str()
                } else {
                    b.fields[i].as_str()
                };
                let focused = b.focus == i;
                ui::text_field(
                    c,
                    &f.regular14,
                    fr,
                    shown,
                    tr(l, placeholders[i]),
                    focused,
                    focused,
                );
            }
            ui::button(
                c,
                &f.medium14,
                SETUP_BUTTON,
                tr(l, if b.setting_up { "backup.setting_up" } else { "backup.setup.button" }),
                ButtonKind::Primary,
                self.state(Target::Backup(Action::SetUp)),
            );
            let mut y = r.bottom() + 24;
            if let Some((key, error)) = b.note {
                let tint = if error { color::danger() } else { color::muted() };
                f.regular14.draw(c, r.x + 4, y, tr(l, key), tint);
                y += 24;
            }
            // What the user must know before choosing a passphrase.
            let notice = tr(l, "backup.notice");
            f.regular14.draw_wrapped(c, r.x + 4, y, r.w - 8, 18, notice, color::muted());
            return;
        }

        // The last run.
        let r = STATUS_CARD;
        Self::card(c, r, State::Normal);
        let (glyph, tint, key) = match (st[2], st[3] as i64) {
            (0, _) => (icons::INFO, color::muted(), "backup.never"),
            (_, 0) => (icons::CIRCLE_CHECK, color::success(), "backup.last"),
            _ => (icons::CIRCLE_ALERT, color::warning(), "backup.failed"),
        };
        icon::draw(c, glyph, r.x + 20, r.y + 18, 20, tint);
        let mut when = Text::<24>::new();
        if st[2] != 0 {
            date_text(st[2], &mut when);
        }
        let mut line = [0u8; 96];
        f.medium14.draw(
            c,
            r.x + 52,
            r.y + 32,
            tr_fmt(l, key, when.as_str(), &mut line),
            color::foreground(),
        );
        let mut n = Text::<8>::new();
        let _ = write!(n, "{}", st[1]);
        let mut line2 = [0u8; 96];
        let count = tr_fmt(l, "backup.snapshots", n.as_str(), &mut line2);
        f.regular14.draw(c, r.x + 52, r.y + 54, count, color::muted());
        f.regular14.draw(c, r.x + 52, r.y + 74, tr(l, "backup.experimental"), color::muted());
        let label = if b.running { "backup.running" } else { "backup.run" };
        ui::button(
            c,
            &f.medium14,
            RUN_BUTTON,
            tr(l, label),
            ButtonKind::Secondary,
            self.state(Target::Backup(Action::RunNow)),
        );

        // The recovery code, once.
        if let Some(code) = &b.code {
            let r = CODE_CARD;
            Self::card(c, r, State::Normal);
            f.medium14.draw(c, r.x + 20, r.y + 28, tr(l, "backup.code"), color::foreground());
            f.medium20.draw(c, r.x + 20, r.y + 74, code.as_str(), color::nav_active_text());
            f.regular14.draw(c, r.x + 20, r.y + 48, tr(l, "backup.code.desc"), color::muted());
            ui::button(
                c,
                &f.medium14,
                CODE_DONE,
                tr(l, "backup.code.done"),
                ButtonKind::Primary,
                self.state(Target::Backup(Action::CodeDone)),
            );
        }

        // Destinations: the first holds the backups, the others copies.
        let (top, snaps_top) = self.backup_lists_top();
        let r = Rect::new(CONTENT_X, top, CONTENT_W, snaps_top - 12 - top);
        Self::card(c, r, State::Normal);
        f.medium14.draw(c, r.x + 20, r.y + 28, tr(l, "backup.dests"), color::foreground());
        for i in 0..b.dest_count {
            let y = r.y + 44 + i as i32 * ROW_H;
            let role = if i == 0 { "backup.role.main" } else { "backup.role.copy" };
            let state = match (st[2], bk::outcome(st[5], i)) {
                (0, _) => "backup.out.none",
                (_, bk::OUT_WRITTEN) => "backup.out.written",
                (_, bk::OUT_MIRRORED) => "backup.out.mirrored",
                (_, bk::OUT_FAILED) => "backup.out.failed",
                _ => "backup.out.unreachable",
            };
            f.regular14.draw_centered_v(c, r.x + 20, y, ROW_H, tr(l, role), color::muted());
            f.regular14.draw_centered_v(
                c,
                r.x + 120,
                y,
                ROW_H,
                b.dests[i].as_str(),
                color::foreground(),
            );
            let s = tr(l, state);
            let w = f.regular14.width(s);
            f.regular14.draw_centered_v(c, r.right() - 20 - w, y, ROW_H, s, color::muted());
        }

        // The newest snapshots, each with a restore button.
        let h = 44 + b.snap_count.max(1) as i32 * ROW_H + 8;
        let r = Rect::new(CONTENT_X, snaps_top, CONTENT_W, h);
        Self::card(c, r, State::Normal);
        f.medium14.draw(c, r.x + 20, r.y + 28, tr(l, "backup.history"), color::foreground());
        for i in 0..b.snap_count {
            let (_, t, files) = b.snaps[i];
            let row = snap_row(i, snaps_top);
            let mut d = Text::<24>::new();
            date_text(t, &mut d);
            let mut text = Text::<64>::new();
            let mut nb = [0u8; 48];
            let mut n = Text::<12>::new();
            let _ = write!(n, "{files}");
            let _ =
                write!(text, "{}  {}", d.as_str(), tr_fmt(l, "backup.files", n.as_str(), &mut nb));
            f.regular14.draw_centered_v(
                c,
                row.x + 12,
                row.y,
                row.h,
                text.as_str(),
                color::foreground(),
            );
            ui::button(
                c,
                &f.regular14,
                restore_button(i, snaps_top),
                tr(l, "backup.restore"),
                ButtonKind::Secondary,
                self.state(Target::Backup(Action::Restore(i))),
            );
        }
        if let Some((key, error)) = b.note {
            let tint = if error { color::danger() } else { color::muted() };
            f.regular14.draw(c, r.x + 4, r.bottom() + 24, tr(l, key), tint);
        }
    }

    /// A key typed on the Backup page's form.
    pub fn backup_key(&mut self, k: u32) -> bool {
        use libfoddi::display::key;
        if self.page != crate::Page::Section(crate::NAV_BACKUP)
            || self.backup.status.is_none()
            || self.backup.setting_up
        {
            return false;
        }
        // With a plan, Enter closes the recovery code, then backs up now.
        if self.backup.has_plan() {
            if k != key::ENTER || self.backup.running {
                return false;
            }
            let a = if self.backup.code.is_some() { Action::CodeDone } else { Action::RunNow };
            self.backup_activate(a);
            return true;
        }
        let b = &mut self.backup;
        if k == key::ENTER {
            b.setting_up = true;
            return true;
        }
        if k == key::TAB {
            b.focus = (b.focus + 1) % 3;
            return true;
        }
        let field = &mut b.fields[b.focus];
        if k == key::BACKSPACE {
            let s = field.as_str();
            let Some((i, _)) = s.char_indices().last() else { return false };
            let mut shorter = Text::<FIELD_MAX>::new();
            let _ = shorter.write_str(&s[..i]);
            *field = shorter;
        } else if let Some(ch) = char::from_u32(k).filter(|c| (' '..='~').contains(c)) {
            if field.write_char(ch).is_err() {
                return false;
            }
        } else {
            return false;
        }
        b.note = None;
        true
    }

    /// Sets the plan up (after the page said so).
    pub fn backup_setup(&mut self) {
        let b = &mut self.backup;
        b.setting_up = false;
        let mut dest = Text::<FIELD_MAX>::new();
        let _ = dest.write_str(b.fields[0].as_str().trim());
        let mut copy = Text::<FIELD_MAX>::new();
        let _ = copy.write_str(b.fields[1].as_str().trim());
        let (dest, copy) = (dest.as_str(), copy.as_str());
        let pass = b.fields[2].as_str();
        if !dest.starts_with('/')
            || dest.matches('/').count() < 2
            || (!copy.is_empty() && !copy.starts_with('/'))
        {
            b.note = Some(("backup.err.folder", true));
            return;
        }
        if pass.chars().count() < PASS_MIN {
            b.note = Some(("backup.err.short", true));
            return;
        }
        // The whole data disk, but not the backups and restores kept on it.
        let mut req = Text::<640>::new();
        let _ = write!(req, "{pass}\nname System\nsource /disk\nexclude {RESTORE_DIR}\n");
        for d in [dest, copy] {
            if d.starts_with("/disk/") {
                let _ = writeln!(req, "exclude {d}");
            }
        }
        let _ = write!(req, "schedule daily 02:30\ndestination folder {dest}\n");
        if !copy.is_empty() {
            let _ = writeln!(req, "destination folder {copy}");
        }
        let result = TextBuf::new(TEXT_BUF).and_then(|mut buf| {
            let r = buf.call(BACKUP, bk::BK_SETUP, req.as_str());
            let code = r.map(|r| {
                let mut t = Text::<32>::new();
                let _ = t.write_str(buf.text(&r));
                t
            });
            buf.clear();
            code
        });
        // Settings does not keep the passphrase in memory.
        req.wipe();
        b.fields[2].wipe();
        match result {
            Ok(code) => {
                println!("settings: backup: set up to {dest}");
                b.code = (!code.as_str().is_empty()).then_some(code);
                b.note = None;
            }
            Err(e) => {
                println!("settings: backup: setup refused: error {e}");
                b.note = Some(if e == syscall::EACCES {
                    ("backup.err.passphrase", true)
                } else {
                    ("backup.err.setup", true)
                });
            }
        }
        self.backup.reload();
    }

    /// Runs the plan (after the page said so).
    pub fn backup_run(&mut self) {
        self.backup.running = false;
        println!("settings: backup: run now");
        let result = TextBuf::new(TEXT_BUF).and_then(|mut buf| buf.call(BACKUP, bk::BK_RUN, ""));
        self.backup.note = match result {
            Ok(r) => {
                println!("settings: backup: done, {} files", r.data[1]);
                None
            }
            Err(e) => {
                println!("settings: backup: run failed: error {e}");
                Some(("backup.err.run", true))
            }
        };
        self.backup.reload();
    }

    pub fn backup_activate(&mut self, a: Action) {
        match a {
            Action::Field(i) => self.backup.focus = i,
            Action::SetUp => self.backup.setting_up = true,
            Action::RunNow => self.backup.running = true,
            Action::CodeDone => self.backup.code = None,
            Action::Restore(i) => {
                let (pos, t, _) = self.backup.snaps[i];
                let mut d = Text::<24>::new();
                let dt = time::local(syscall::time_zone(), t);
                let _ = write!(
                    d,
                    "{}-{:02}-{:02} {:02}.{:02}",
                    dt.year, dt.month, dt.day, dt.hour, dt.minute
                );
                let mut req = Text::<128>::new();
                let _ = write!(req, "{pos}\n\n{RESTORE_DIR}/{}\n", d.as_str());
                let result = TextBuf::new(TEXT_BUF)
                    .and_then(|mut buf| buf.call(BACKUP, bk::BK_RESTORE, req.as_str()));
                self.backup.note = Some(match result {
                    Ok(r) => {
                        println!("settings: backup: restored {} files", r.data[1]);
                        ("backup.restored", false)
                    }
                    Err(e) => {
                        println!("settings: backup: restore failed: error {e}");
                        ("backup.err.restore", true)
                    }
                });
            }
        }
    }
}
