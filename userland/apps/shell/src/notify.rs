//! The notification centre (ADR-0065).
//!
//! System services tell the shell when something needs the user: `storaged`
//! when a disk starts failing or needs attention (ADR-0026), `updated` when
//! a check for updates fails or an update is ready (ADR-0018). Both signal a
//! bit on the shell's display notification; the shell then asks them for
//! their state and turns what changed into a notification. Once a minute
//! the shell also reads how the last backup went (the state file `backupd`
//! writes after each run, ADR-0058) and tells a failed run once, whether
//! the user's spending limit stopped the system's AI work (the file
//! `claude-d` writes then, ADR-0064), and shows the reminders of the
//! Calendar app, which keeps those of the next year in a file so that they
//! come while it is closed (`apps/calendar`). New mail is told by the Mail
//! app, which the shell starts for that every few minutes when the user
//! asked for it (`apps/mail`, ADR-0093).
//!
//! A new notification shows as a card (a toast) above the right end of the
//! taskbar. A click on the card opens Settings (Calendar for a reminder,
//! Mail for new mail); its × closes it. Every
//! notification also goes into a list, newest first, that the bell among
//! the system icons opens; the bell carries a dot while there are
//! notifications the user has not seen. The list keeps the last
//! [`KEEP`] notifications until "Clear all".

use foddi_gfx::fonts::Fonts;
use foddi_gfx::icon::{self, Icon};
use foddi_gfx::ui::{self, ButtonKind, State, color};
use foddi_gfx::{Canvas, Color, Rect, icons};
use foddi_locale::{Lang, time, tr, tr_fmt};
use libfoddi::display::{Display, FLAG_ALPHA, FLAG_NO_FOCUS, FLAG_POPUP, LAYER_TOP, Surface};
use libfoddi::fs::Mount;
use libfoddi::health::{self, FAMILY_MALICIOUS, FIX_CLOSE, FIX_END, FIX_QUARANTINE, Fix};
use libfoddi::ipc::{Handle, notify_after};
use libfoddi::println;
use libfoddi::storage::{Alerts, Storage, WATCH_DESKTOP};
use libfoddi::syscall;
use libfoddi::update::{self, Updates};

/// Shadow margin around the cards inside their surfaces.
const MARGIN: i32 = 16;
const CARD_W: i32 = 360;
const CARD_H: i32 = 96;
/// The close button, in card coordinates.
const CLOSE: Rect = Rect::new(CARD_W - 36, 8, 28, 28);
/// How many notifications the list keeps.
pub const KEEP: usize = 6;
/// The list: header, rows, bottom padding.
const HEADER_H: i32 = 52;
const ROW_H: i32 = 64;
const LIST_H: i32 = HEADER_H + KEEP as i32 * ROW_H + 8;
/// backupd's plan and the state of its last run (ADR-0058).
const BACKUP_PLAN: &str = "FoddiOS/backup/plan";
const BACKUP_STATE: &str = "FoddiOS/backup/state";
/// The Calendar app's reminders, by time: `<remind at>\t<start>\t<title>`,
/// times in UTC seconds.
const REMINDERS: &str = "FoddiOS/calendar/reminders";
/// Which spending limit stopped the system's AI work, and since which day.
const BUDGET_STOP: &str = "FoddiOS/ai-budget-stop";
/// Fixes of one family within this time share one notification.
const FIX_BATCH_MS: u64 = 10 * 60_000;
/// The card of a fix asks for nothing, so it goes away by itself after
/// this long; the list keeps it.
const FIX_SHOWN_MS: u64 = 12_000;

/// What a notification is about.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// Disk n (from 1) is failing.
    DiskFailing(u8),
    /// FoddiOS fixed something by itself under the repair rules (ADR-0061).
    Fixed(Fix),
    /// Disk n (from 1) needs attention.
    DiskAttention(u8),
    /// A check for updates failed.
    UpdateFailed,
    /// An update is installed and waits for a restart.
    UpdateReady(Short),
    /// The last backup run failed (or reached none of its destinations).
    BackupFailed,
    /// The limit the user set stopped the system's AI work: until tomorrow,
    /// or (true) until next month.
    BudgetStopped(bool),
    /// Something in the calendar is about to start.
    Reminder(Reminder),
    /// New mail came.
    Mail(NewMail),
}

/// The beginning of a text that came from outside.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Line {
    bytes: [u8; 96],
    len: u8,
}

impl Line {
    /// At most `max` characters of `text`, then "…".
    fn new(text: &str, max: usize) -> Line {
        let mut l = Line { bytes: [0; 96], len: 0 };
        for (i, c) in text.chars().filter(|c| !c.is_control()).enumerate() {
            let c = if i == max { '…' } else { c };
            let (from, n) = (l.len as usize, c.len_utf8());
            if i > max || from + n > l.bytes.len() {
                break;
            }
            c.encode_utf8(&mut l.bytes[from..]);
            l.len += n as u8;
        }
        l
    }

    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len as usize]).unwrap_or("")
    }
}

/// Messages that came for an account.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct NewMail {
    count: u32,
    /// Who sent the newest one, and its subject.
    from: Line,
    subject: Line,
    /// Mail's number for it.
    mark: u64,
}

impl NewMail {
    pub fn new(from: &str, subject: &str, count: u64, mark: u64) -> NewMail {
        let count = count.clamp(1, 999) as u32;
        // With several messages both go on one line.
        let rest =
            if count > 1 { 38usize.saturating_sub(from.chars().count().min(24) + 2) } else { 38 };
        NewMail { count, from: Line::new(from, 24), subject: Line::new(subject, rest), mark }
    }
}

/// An event of the calendar: when it starts and the beginning of its title.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Reminder {
    start: i64,
    title: Line,
}

impl Reminder {
    /// What fits on the card.
    const CHARS: usize = 30;

    /// A line of the reminders file, with the time to remind at.
    fn parse(line: &str) -> Option<(i64, Reminder)> {
        let mut f = line.splitn(3, '\t');
        let at = f.next()?.parse().ok()?;
        let start = f.next()?.parse().ok()?;
        Some((at, Reminder { start, title: Line::new(f.next()?, Self::CHARS) }))
    }

    /// "15:00 Title", with the day when it is not today, without the time
    /// at midnight (whole days).
    fn text<'a>(&self, buf: &'a mut [u8; 96]) -> &'a str {
        let zone = libfoddi::syscall::time_zone();
        let now = time::local(zone, syscall::time_now_ms());
        let t = time::local(zone, self.start.max(0) as u64 * 1000);
        let mut len = 0;
        let mut put = |b: &[u8]| {
            let n = b.len().min(buf.len() - len);
            buf[len..len + n].copy_from_slice(&b[..n]);
            len += n;
        };
        let two = |n: u32| [b'0' + (n / 10 % 10) as u8, b'0' + (n % 10) as u8];
        if (t.day, t.month) != (now.day, now.month) {
            put(&two(t.day));
            put(b"/");
            put(&two(t.month));
            put(b" ");
        }
        if (t.hour, t.minute) != (0, 0) {
            put(&two(t.hour));
            put(b":");
            put(&two(t.minute));
            put(b" ");
        }
        put(self.title.as_str().as_bytes());
        core::str::from_utf8(&buf[..len]).unwrap_or("")
    }
}

/// A short name (a version) that fits in a notification.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Short {
    bytes: [u8; 8],
    len: u8,
}

impl Short {
    fn new(s: &str) -> Short {
        let mut bytes = [0; 8];
        let mut len = 0;
        for c in s.chars() {
            let n = c.len_utf8();
            if len + n > bytes.len() {
                break;
            }
            c.encode_utf8(&mut bytes[len..]);
            len += n;
        }
        Short { bytes, len: len as u8 }
    }

    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len as usize]).unwrap_or("")
    }
}

/// What was fixed, for the log: Claude may read it, so a file is not named.
fn logged(f: &Fix) -> &str {
    if f.action == FIX_QUARANTINE { "a file" } else { f.name() }
}

impl Kind {
    fn is_alarm(self) -> bool {
        matches!(self, Kind::DiskFailing(_))
    }

    fn accent(self) -> Color {
        match self {
            Kind::DiskFailing(_) => color::danger(),
            Kind::DiskAttention(_)
            | Kind::UpdateFailed
            | Kind::BackupFailed
            | Kind::BudgetStopped(_) => color::warning(),
            Kind::UpdateReady(_) | Kind::Fixed(_) | Kind::Reminder(_) | Kind::Mail(_) => {
                color::primary()
            }
        }
    }

    fn glyph(self) -> Icon {
        match self {
            Kind::DiskFailing(_)
            | Kind::DiskAttention(_)
            | Kind::BackupFailed
            | Kind::BudgetStopped(_) => icons::CIRCLE_ALERT,
            Kind::UpdateFailed | Kind::UpdateReady(_) => icons::REFRESH_CW,
            Kind::Reminder(_) => icons::CALENDAR,
            Kind::Mail(_) => icons::MAIL,
            Kind::Fixed(f) if is_security(f) => icons::SHIELD_CHECK,
            Kind::Fixed(_) => icons::GAUGE,
        }
    }

    /// The muted last line of the card: where a click leads.
    fn hint(self, lang: Lang) -> &'static str {
        match self {
            Kind::Fixed(f) if f.family == FAMILY_MALICIOUS || f.action == FIX_END => {
                tr(lang, "notice.fix.see")
            }
            Kind::Fixed(_) => tr(lang, "notice.fix.undo"),
            Kind::Reminder(_) => tr(lang, "notice.open_calendar"),
            Kind::Mail(_) => tr(lang, "notice.open_mail"),
            _ => tr(lang, "notice.open_settings"),
        }
    }

    /// Title and explanation, in `lang`.
    fn text<'a>(
        self,
        lang: Lang,
        buf: &'a mut [u8; 96],
        buf2: &'a mut [u8; 96],
    ) -> (&'a str, &'a str) {
        let mut n = [0u8; 4];
        match self {
            Kind::Fixed(f) => {
                let title =
                    if is_security(f) { "notice.fix.security" } else { "notice.fix.performance" };
                // What was done, said for the incident that made FoddiOS do it.
                let what = match (f.action, f.family) {
                    (FIX_END, 0) => "notice.fix.memory",
                    (FIX_END, 1) => "notice.fix.cpu",
                    (FIX_END, 4) => "notice.fix.idle",
                    (FIX_END, _) => "notice.fix.end",
                    (FIX_QUARANTINE, FAMILY_MALICIOUS) => "notice.fix.malicious",
                    (FIX_QUARANTINE, _) => "notice.fix.quarantine",
                    (FIX_CLOSE, _) => "notice.fix.close",
                    _ => "notice.fix.other",
                };
                (tr_fmt(lang, title, "", buf), tr_fmt(lang, what, f.name(), buf2))
            }
            Kind::DiskFailing(d) => (
                tr_fmt(lang, "notice.disk.failing", number(d as usize, &mut n), buf),
                tr(lang, "notice.disk.failing.text"),
            ),
            Kind::DiskAttention(d) => (
                tr_fmt(lang, "notice.disk.attention", number(d as usize, &mut n), buf),
                tr(lang, "notice.disk.attention.text"),
            ),
            Kind::UpdateFailed => (
                tr_fmt(lang, "notice.update.failed", "", buf),
                tr(lang, "notice.update.failed.text"),
            ),
            Kind::UpdateReady(v) => (
                tr_fmt(lang, "notice.update.ready", v.as_str(), buf),
                tr(lang, "notice.update.ready.text"),
            ),
            Kind::BackupFailed => {
                (tr(lang, "notice.backup.failed"), tr(lang, "notice.backup.failed.text"))
            }
            Kind::Reminder(r) => (r.text(buf), tr(lang, "notice.reminder.text")),
            Kind::Mail(m) => {
                let (from, subject) = (m.from.as_str(), m.subject.as_str());
                if m.count == 1 {
                    (join(&[from], buf), join(&[subject], buf2))
                } else {
                    let title = number(m.count as usize, &mut n);
                    (tr_fmt(lang, "notice.mail", title, buf), join(&[from, ": ", subject], buf2))
                }
            }
            Kind::BudgetStopped(false) => {
                (tr(lang, "notice.budget"), tr(lang, "notice.budget.day.text"))
            }
            Kind::BudgetStopped(true) => {
                (tr(lang, "notice.budget"), tr(lang, "notice.budget.month.text"))
            }
        }
    }

    /// The words for the log.
    fn describe(self, out: &mut [u8; 48]) -> &str {
        let mut n = [0u8; 4];
        let fixed = match self {
            Kind::Fixed(f) => Some(f),
            _ => None,
        };
        let (head, arg, tail) = match self {
            Kind::DiskFailing(d) => ("disk ", number(d as usize, &mut n), " is failing"),
            Kind::DiskAttention(d) => ("disk ", number(d as usize, &mut n), " needs attention"),
            Kind::UpdateFailed => ("update check failed", "", ""),
            Kind::UpdateReady(_) => ("update ready", "", ""),
            Kind::Fixed(_) => ("fixed by FoddiOS: ", fixed.as_ref().map_or("", logged), ""),
            Kind::BackupFailed => ("the last backup failed", "", ""),
            Kind::Reminder(_) => ("a calendar reminder", "", ""),
            // Who wrote and what is private.
            Kind::Mail(_) => ("new mail", "", ""),
            Kind::BudgetStopped(_) => ("AI budget used up", "", ""),
        };
        let mut len = 0;
        for part in [head, arg, tail] {
            let b = part.as_bytes();
            let k = b.len().min(out.len() - len);
            out[len..len + k].copy_from_slice(&b[..k]);
            len += k;
        }
        core::str::from_utf8(&out[..len]).unwrap_or("?")
    }
}

#[derive(Clone, Copy)]
struct Entry {
    kind: Kind,
    /// When it came (ms since 1970).
    at_ms: u64,
}

/// What a click on a notification surface asks of the desktop.
pub enum Click {
    /// Nothing more (a card or the list closed, the list was cleared).
    Done,
    /// Open Settings.
    OpenSettings,
    /// Open the Calendar app.
    OpenCalendar,
    /// Open Mail at the message with this number.
    OpenMail(u64),
    /// Open Settings at the History of fixes (ADR-0061).
    OpenHistory,
}

/// Whether a fix is about security (the families of securityd).
fn is_security(f: Fix) -> bool {
    f.family >= 5
}

/// Where a click on a notification of `kind` leads.
fn opens(kind: Kind) -> Click {
    match kind {
        Kind::Fixed(_) => {
            println!("shell: notification opens the History");
            Click::OpenHistory
        }
        Kind::Reminder(_) => {
            println!("shell: notification opens Calendar");
            Click::OpenCalendar
        }
        Kind::Mail(m) => {
            println!("shell: notification opens Mail");
            Click::OpenMail(m.mark)
        }
        _ => {
            println!("shell: notification opens Settings");
            Click::OpenSettings
        }
    }
}

pub struct Center {
    toast: Surface,
    list: Surface,
    storage: Option<Storage>,
    updates: Option<Updates>,
    /// The notification on the card, while the card shows.
    showing: Option<Kind>,
    /// When the card was shown (uptime).
    shown_ms: u64,
    list_open: bool,
    /// Newest first.
    entries: [Option<Entry>; KEEP],
    /// Notifications not seen in the list yet.
    unread: usize,
    /// The disk alerts the user has already been told about (failing,
    /// attention), so an alert comes back only if it goes away and
    /// returns.
    told: (u64, u64),
    /// The update service's last state.
    update_state: Option<update::State>,
    /// The number of the last fix told (healthd counts them from 1).
    fix_seq: u64,
    /// The end time of the failed backup run already told.
    backup_told: u64,
    /// The reminders up to here were shown (UTC seconds; 0 at the start).
    reminded: i64,
    /// The AI spending stop already told: monthly or daily, and its day.
    budget_told: (bool, i64),
    hover_clear: bool,
    /// Do not disturb: only alarms show their card.
    quiet: bool,
    /// Uptime (ms) when a click outside closed the list: a click on the
    /// bell closes it this way, and must not open it again.
    dismissed_ms: u64,
}

impl Center {
    /// Creates the (hidden) card and list at the bottom right of the screen
    /// at `origin` sized `w` x `h`, leaving `space` (bottom, right) free for
    /// the taskbar, and
    /// asks `storaged` and `updated` to signal `disk_bit` and `update_bit`
    /// on the display notification.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        d: &mut Display,
        storage: Handle,
        updates: Handle,
        origin: (i32, i32),
        w: i32,
        h: i32,
        space: (i32, i32),
        bits: (u64, u64),
    ) -> Result<Center, i64> {
        let (sw, sh) = (CARD_W + 2 * MARGIN, CARD_H + 2 * MARGIN);
        let lh = LIST_H + 2 * MARGIN;
        let (x, bottom) = Self::corner(origin, w, h, space);
        let toast = d.create(sw, sh, x, bottom - sh, LAYER_TOP | FLAG_ALPHA | FLAG_NO_FOCUS, "")?;
        let list = d.create(sw, lh, x, bottom - lh, LAYER_TOP | FLAG_POPUP | FLAG_ALPHA, "")?;
        let storage = Storage(storage);
        let storage = match storage.watch(d.notification, bits.0, WATCH_DESKTOP) {
            Ok(()) => Some(storage),
            Err(e) => {
                println!("shell: no disk alerts: error {e}");
                None
            }
        };
        let updates = Updates::new(updates);
        let updates = match updates.watch(d.notification, bits.1) {
            Ok(()) => Some(updates),
            Err(e) => {
                println!("shell: no update notices: error {e}");
                None
            }
        };
        Ok(Center {
            toast,
            list,
            storage,
            updates,
            showing: None,
            shown_ms: 0,
            list_open: false,
            entries: [None; KEEP],
            unread: 0,
            told: (0, 0),
            fix_seq: 0,
            update_state: None,
            backup_told: 0,
            reminded: 0,
            budget_told: (false, 0),
            hover_clear: false,
            quiet: false,
            dismissed_ms: 0,
        })
    }

    pub fn owns(&self, surface: u32) -> bool {
        surface == self.toast.id || surface == self.list.id
    }

    /// True while there are notifications the user has not seen.
    pub fn unread(&self) -> bool {
        self.unread > 0
    }

    pub fn list_open(&self) -> bool {
        self.list_open
    }

    /// Asks storaged for the disk alerts and tells new ones; returns true
    /// when the list changed.
    pub fn check_disks(&mut self, d: &Display, f: &Fonts, lang: Lang) -> bool {
        let Some(Ok(a)) = self.storage.as_ref().map(|s| s.alerts()) else { return false };
        let Alerts { failing, attention, .. } = a;
        let attention = attention & !failing;
        let new_failing = failing & !self.told.0;
        let new_attention = attention & !self.told.1;
        // Forget alerts that went away, so they are told again if they
        // come back.
        self.told = (failing, attention);
        let mut changed = false;
        for (bits, failing) in [(new_attention, false), (new_failing, true)] {
            let mut b = bits;
            while b != 0 {
                let disk = (b.trailing_zeros() + 1) as u8;
                b &= b - 1;
                let kind =
                    if failing { Kind::DiskFailing(disk) } else { Kind::DiskAttention(disk) };
                self.push(d, f, lang, kind);
                changed = true;
            }
        }
        // A card about a disk that is fine again goes away.
        if let Some(Kind::DiskFailing(n) | Kind::DiskAttention(n)) = self.showing {
            let bit = 1u64 << (n - 1);
            if (failing | attention) & bit == 0 {
                self.hide_toast(d);
            }
        }
        changed
    }

    /// Asks updated for its state and tells a failed check or a ready
    /// update; returns true when the list changed.
    pub fn check_updates(&mut self, d: &Display, f: &Fonts, lang: Lang) -> bool {
        let Some(Ok(s)) = self.updates.as_ref().map(|u| u.status()) else { return false };
        let old = self.update_state.replace(s.state);
        if old == Some(s.state) {
            return false;
        }
        let kind = match s.state {
            update::State::Failed => Kind::UpdateFailed,
            update::State::Pending => Kind::UpdateReady(Short::new(s.pending_name())),
            _ => {
                if matches!(self.showing, Some(Kind::UpdateFailed)) {
                    self.hide_toast(d);
                }
                return false;
            }
        };
        self.push(d, f, lang, kind);
        true
    }

    /// Reads how the last backup went (backupd's state file, so the
    /// desktop never waits for a run in progress) and tells a new failure
    /// once; returns true when the list changed.
    pub fn check_backup(
        &mut self,
        disk: &mut Option<Mount>,
        d: &Display,
        f: &Fonts,
        lang: Lang,
    ) -> bool {
        let Some(m) = disk.as_mut() else { return false };
        let mut buf = [0u8; 128];
        let planned = m.open(BACKUP_PLAN).map(|h| m.close(h)).is_ok();
        let n = if planned { m.read_file(BACKUP_STATE, &mut buf).unwrap_or(0) } else { 0 };
        let text = core::str::from_utf8(&buf[..n]).unwrap_or("");
        let field = |name: &str| {
            text.split_whitespace()
                .find_map(|w| w.strip_prefix(name)?.strip_prefix('='))
                .and_then(|v| v.parse::<i64>().ok())
                .unwrap_or(0)
        };
        let (last, result) = (field("last") as u64, field("result"));
        if last == 0 || result == 0 {
            // A later good run hides the card.
            if self.showing == Some(Kind::BackupFailed) {
                self.hide_toast(d);
            }
            return false;
        }
        if last == self.backup_told {
            return false;
        }
        self.backup_told = last;
        self.push(d, f, lang, Kind::BackupFailed);
        true
    }

    /// Shows the calendar's reminders that are due since the last look;
    /// returns true when the list changed. The first look also shows those
    /// that came while the computer was off, of events still to start.
    pub fn check_reminders(
        &mut self,
        disk: &mut Option<Mount>,
        d: &Display,
        f: &Fonts,
        lang: Lang,
    ) -> bool {
        let Some(m) = disk.as_mut() else { return false };
        let now = (syscall::time_now_ms() / 1000) as i64;
        // After the clock was set back, only what comes from now on.
        let last = core::mem::replace(&mut self.reminded, now).min(now);
        let Ok(file) = m.open(REMINDERS) else { return false };
        let mut buf = [0u8; 1024];
        let (mut at, mut kept) = (0, 0);
        let mut changed = false;
        'file: while let Ok(n) = m.read(&file, at, &mut buf[kept..]) {
            if n == 0 {
                break;
            }
            at += n as u64;
            let end = kept + n;
            let mut from = 0;
            while let Some(len) = buf[from..end].iter().position(|&b| b == b'\n') {
                let line = core::str::from_utf8(&buf[from..from + len]).unwrap_or("");
                from += len + 1;
                let Some((due, r)) = Reminder::parse(line) else { continue };
                if due > now {
                    // The file is in order: the rest is for later.
                    break 'file;
                }
                if (last != 0 && due > last) || (last == 0 && r.start > now) {
                    self.push(d, f, lang, Kind::Reminder(r));
                    changed = true;
                }
            }
            buf.copy_within(from..end, 0);
            // A line longer than the buffer is not one of ours.
            kept = if from == 0 && end == buf.len() { 0 } else { end - from };
        }
        m.close(file);
        changed
    }

    /// Tells that mail came.
    pub fn new_mail(&mut self, d: &Display, f: &Fonts, lang: Lang, m: NewMail) {
        self.push(d, f, lang, Kind::Mail(m));
    }

    /// The user is looking at Mail: a card about it has nothing to add.
    pub fn mail_seen(&mut self, d: &Display) -> bool {
        let shown = matches!(self.showing, Some(Kind::Mail(_)));
        if shown {
            self.hide_toast(d);
            self.unread = self.unread.saturating_sub(1);
        }
        shown
    }

    /// Reads whether the user's spending limit stopped the system's AI work
    /// today or this month, and tells it once; returns true when the list
    /// changed.
    pub fn check_budget(
        &mut self,
        disk: &mut Option<Mount>,
        d: &Display,
        f: &Fonts,
        lang: Lang,
    ) -> bool {
        let Some(m) = disk.as_mut() else { return false };
        let mut buf = [0u8; 64];
        let n = m.read_file(BUDGET_STOP, &mut buf).unwrap_or(0);
        let text = core::str::from_utf8(&buf[..n]).unwrap_or("");
        let field =
            |name: &str| text.split_whitespace().find_map(|w| w.strip_prefix(name)).unwrap_or("");
        let monthly = field("stopped=") == "monthly";
        let since = field("since=").parse::<i64>().unwrap_or(0);
        // A stop of an earlier day or month is over.
        let t = time::local(syscall::time_zone(), syscall::time_now_ms());
        let first = if monthly { 1 } else { t.day };
        let current = foddi_events::day_number(t.year as u32, t.month, first);
        if since == 0 || since != current || self.budget_told == (monthly, since) {
            return false;
        }
        self.budget_told = (monthly, since);
        self.push(d, f, lang, Kind::BudgetStopped(monthly));
        true
    }

    /// Asks healthd for its newest automatic fix and tells it if it is new;
    /// returns true when the list changed.
    pub fn check_fixes(&mut self, d: &Display, f: &Fonts, lang: Lang, healthd: Handle) -> bool {
        self.put_away(d);
        let Ok(Some(fix)) = health::last_fix(healthd) else { return false };
        if fix.seq == self.fix_seq {
            return false;
        }
        self.fix_seq = fix.seq;
        // One card every ten minutes per family (ADR-0061): a further fix of
        // the same family only updates the notification already in the list.
        let now = syscall::time_now_ms();
        let recent = self.entries.iter_mut().flatten().find(|e| {
            matches!(e.kind, Kind::Fixed(old) if old.family == fix.family)
                && now.saturating_sub(e.at_ms) < FIX_BATCH_MS
        });
        if let Some(e) = recent {
            e.kind = Kind::Fixed(fix);
            println!("shell: notification updated: fix {} joins one of its family", fix.seq);
            if self.list_open {
                self.draw_list(d, f, lang);
            }
            return false;
        }
        self.push(d, f, lang, Kind::Fixed(fix));
        true
    }

    /// Adds a notification and shows its card (unless the list is open, or
    /// a failing disk is on the card and this is less urgent).
    fn push(&mut self, d: &Display, f: &Fonts, lang: Lang, kind: Kind) {
        let mut log = [0u8; 48];
        println!("shell: notification: {}", kind.describe(&mut log));
        self.entries.copy_within(0..KEEP - 1, 1);
        self.entries[0] = Some(Entry { kind, at_ms: syscall::time_now_ms() });
        if self.list_open {
            self.draw_list(d, f, lang);
            return;
        }
        self.unread = (self.unread + 1).min(KEEP);
        if self.showing.is_some_and(|k| k.is_alarm()) && !kind.is_alarm() {
            return;
        }
        if self.quiet && !kind.is_alarm() {
            println!("shell: do not disturb, no card");
            return;
        }
        self.showing = Some(kind);
        self.draw_toast(d, f, lang, kind);
        let _ = d.show(&self.toast, true);
        self.shown_ms = syscall::uptime_ms();
        if matches!(kind, Kind::Fixed(_)) {
            // The signal that also announces fixes: see `check_fixes`.
            let _ = notify_after(d.notification, crate::TIMER_HEALTH, FIX_SHOWN_MS);
        }
    }

    /// Hides the card of a fix that was shown long enough.
    fn put_away(&mut self, d: &Display) {
        if let Some(kind @ Kind::Fixed(_)) = self.showing
            && syscall::uptime_ms() >= self.shown_ms + FIX_SHOWN_MS
        {
            let mut log = [0u8; 48];
            println!("shell: notification put away: {}", kind.describe(&mut log));
            self.hide_toast(d);
        }
    }

    pub fn quiet(&self) -> bool {
        self.quiet
    }

    /// Turns Do not disturb on or off, until the next restart: while it is
    /// on, notifications only go to the list, except a failing disk. The
    /// repair card (`health_card`) is not a notification and still asks.
    pub fn set_quiet(&mut self, d: &Display, on: bool) {
        self.quiet = on;
        if on && self.showing.is_some_and(|k| !k.is_alarm()) {
            self.hide_toast(d);
        }
    }

    fn hide_toast(&mut self, d: &Display) {
        self.showing = None;
        let _ = d.show(&self.toast, false);
    }

    /// Opens or closes the list; opening it marks everything as seen.
    pub fn set_list(&mut self, d: &Display, f: &Fonts, lang: Lang, open: bool) {
        if open == self.list_open {
            return;
        }
        self.list_open = open;
        if open {
            self.hide_toast(d);
            self.unread = 0;
            self.hover_clear = false;
            self.draw_list(d, f, lang);
            let n = self.entries.iter().flatten().count();
            println!("shell: notification list open, {n} notification(s)");
        }
        let _ = d.show(&self.list, open);
    }

    /// The list was closed by a click elsewhere.
    pub fn dismissed(&mut self) {
        self.list_open = false;
        self.dismissed_ms = syscall::uptime_ms();
    }

    /// True when the list was closed by a click a moment ago.
    pub fn just_dismissed(&self) -> bool {
        self.dismissed_ms != 0 && syscall::uptime_ms() < self.dismissed_ms + 500
    }

    /// The appearance or the language changed: redraws what shows.
    pub fn restyle(&mut self, d: &Display, f: &Fonts, lang: Lang) {
        if let Some(k) = self.showing {
            self.draw_toast(d, f, lang, k);
        }
        if self.list_open {
            self.draw_list(d, f, lang);
        }
    }

    fn card() -> Rect {
        Rect::new(MARGIN, MARGIN, CARD_W, CARD_H)
    }

    /// The left edge and the bottom of the card's and the list's surfaces
    /// on the screen at `origin` sized `w` x `h`, leaving `space` (bottom,
    /// right) free for the taskbar.
    fn corner(origin: (i32, i32), w: i32, h: i32, space: (i32, i32)) -> (i32, i32) {
        let sw = CARD_W + 2 * MARGIN;
        (origin.0 + w - space.1 - sw, origin.1 + h - space.0 + MARGIN / 2)
    }

    /// Moves the card and the list after the taskbar or the screen changed.
    pub fn place(&self, d: &Display, origin: (i32, i32), w: i32, h: i32, space: (i32, i32)) {
        let (x, bottom) = Self::corner(origin, w, h, space);
        let _ = d.move_to(&self.toast, x, bottom - self.toast.height);
        let _ = d.move_to(&self.list, x, bottom - self.list.height);
    }

    /// The list's panel: as tall as its rows (one for "No notifications"),
    /// at the bottom of its surface, just above the taskbar.
    fn panel_rect(&self) -> Rect {
        let rows = self.entries.iter().flatten().count().max(1) as i32;
        let h = HEADER_H + rows * ROW_H + 8;
        Rect::new(MARGIN, MARGIN + LIST_H - h, CARD_W, h)
    }

    fn clear_rect(&self, f: &Fonts, lang: Lang) -> Rect {
        let label = tr(lang, "notice.clear");
        let w = f.medium14.width(label) + 20;
        let p = self.panel_rect();
        Rect::new(p.right() - 12 - w, p.y + 12, w, 28)
    }

    fn row_rect(&self, i: usize) -> Rect {
        let p = self.panel_rect();
        Rect::new(p.x + 6, p.y + HEADER_H + i as i32 * ROW_H, CARD_W - 12, ROW_H - 4)
    }

    /// Pointer movement over the list (the hover on "Clear all").
    pub fn hover(&mut self, d: &Display, f: &Fonts, lang: Lang, surface: u32, x: i32, y: i32) {
        if surface != self.list.id || !self.list_open {
            return;
        }
        let over = self.clear_rect(f, lang).contains(x, y);
        if over != self.hover_clear {
            self.hover_clear = over;
            self.draw_list(d, f, lang);
        }
    }

    /// A click (button released) at (x, y) on one of the surfaces.
    pub fn click(
        &mut self,
        d: &Display,
        f: &Fonts,
        lang: Lang,
        surface: u32,
        x: i32,
        y: i32,
    ) -> Option<Click> {
        if surface == self.toast.id {
            let kind = self.showing?;
            if !Self::card().contains(x, y) {
                return None;
            }
            let close = Rect::new(MARGIN + CLOSE.x, MARGIN + CLOSE.y, CLOSE.w, CLOSE.h);
            self.hide_toast(d);
            self.unread = self.unread.saturating_sub(1);
            if close.contains(x, y) {
                return Some(Click::Done);
            }
            return Some(opens(kind));
        }
        if surface != self.list.id || !self.list_open {
            return None;
        }
        if self.clear_rect(f, lang).contains(x, y) && self.entries[0].is_some() {
            self.entries = [None; KEEP];
            println!("shell: notifications cleared");
            self.draw_list(d, f, lang);
            return Some(Click::Done);
        }
        let row = (0..KEEP).find(|&i| self.row_rect(i).contains(x, y));
        if let Some(e) = row.and_then(|i| self.entries[i]) {
            self.set_list(d, f, lang, false);
            return Some(opens(e.kind));
        }
        None
    }

    fn draw_toast(&mut self, d: &Display, f: &Fonts, lang: Lang, kind: Kind) {
        let (w, h) = (self.toast.width, self.toast.height);
        let mut c = Canvas::new_argb(self.toast.pixels(), w, h, w as usize);
        c.clear();
        let card = Self::card();
        c.drop_shadow(card, 12, 14, 4, color::shadow(), color::shadow_alpha() * 14 / 15);
        let (glass, round) = ui::glass_panel(&mut c, card, 10);
        let accent = kind.accent();
        c.fill_round_rect(Rect::new(card.x + 1, card.y + 1, 4, card.h - 2), 2, accent);
        icon::draw(&mut c, kind.glyph(), card.x + 18, card.y + 18, 24, accent);
        let (mut buf, mut buf2) = ([0u8; 96], [0u8; 96]);
        let (title, text) = kind.text(lang, &mut buf, &mut buf2);
        let x = card.x + 54;
        // Long names end at the card's edge.
        let old = c.set_clip(Rect::new(x, card.y, CLOSE.x - 60, card.h));
        f.semibold16.draw(&mut c, x, card.y + 30, title, color::foreground());
        c.set_clip(Rect::new(x, card.y, card.right() - 10 - x, card.h));
        f.regular14.draw(&mut c, x, card.y + 54, text, color::foreground());
        f.regular14.draw(&mut c, x, card.y + 76, kind.hint(lang), color::muted());
        c.set_clip(old);
        let close = Rect::new(card.x + CLOSE.x, card.y + CLOSE.y, CLOSE.w, CLOSE.h);
        icon::draw(&mut c, icons::X, close.x + 6, close.y + 6, 16, color::muted());
        let _ = d.set_glass(&self.toast, (glass.x, glass.y, glass.w, glass.h), round);
        let _ = d.present_all(&self.toast);
    }

    fn draw_list(&mut self, d: &Display, f: &Fonts, lang: Lang) {
        let clear = self.clear_rect(f, lang);
        let panel = self.panel_rect();
        let rows: [Rect; KEEP] = core::array::from_fn(|i| self.row_rect(i));
        let entries = self.entries;
        let (w, h) = (self.list.width, self.list.height);
        let mut c = Canvas::new_argb(self.list.pixels(), w, h, w as usize);
        c.clear();
        c.drop_shadow(panel, 12, 14, 4, color::shadow(), color::shadow_alpha() * 14 / 15);
        let (glass, round) = ui::glass_panel(&mut c, panel, 12);
        f.semibold16.draw(
            &mut c,
            panel.x + 18,
            panel.y + 32,
            tr(lang, "notice.title"),
            color::foreground(),
        );
        let any = entries[0].is_some();
        if any {
            let state = if self.hover_clear { State::Hover } else { State::Normal };
            ui::button(
                &mut c,
                &f.medium14,
                clear,
                tr(lang, "notice.clear"),
                ButtonKind::Secondary,
                state,
            );
        } else {
            let empty = tr(lang, "notice.empty");
            let ew = f.regular14.width(empty);
            f.regular14.draw(
                &mut c,
                panel.x + (panel.w - ew) / 2,
                panel.y + HEADER_H + 36,
                empty,
                color::muted(),
            );
        }
        for (i, e) in entries.iter().enumerate() {
            let Some(e) = e else { break };
            let r = rows[i];
            if i > 0 {
                c.fill_rect(Rect::new(r.x + 12, r.y - 2, r.w - 24, 1), color::control_border());
            }
            let accent = e.kind.accent();
            icon::draw(&mut c, e.kind.glyph(), r.x + 12, r.y + 18, 20, accent);
            let (mut buf, mut buf2) = ([0u8; 96], [0u8; 96]);
            let (title, text) = e.kind.text(lang, &mut buf, &mut buf2);
            let x = r.x + 44;
            let old = c.set_clip(Rect::new(x, r.y, r.right() - 60 - x, r.h));
            f.medium14.draw(&mut c, x, r.y + 24, title, color::foreground());
            c.set_clip(Rect::new(x, r.y, r.right() - 6 - x, r.h));
            f.regular14.draw(&mut c, x, r.y + 46, text, color::muted());
            c.set_clip(old);
            let t = time::local(libfoddi::syscall::time_zone(), e.at_ms);
            let mut hm = [b'0'; 5];
            hm[0] += (t.hour / 10) as u8;
            hm[1] += (t.hour % 10) as u8;
            hm[2] = b':';
            hm[3] += (t.minute / 10) as u8;
            hm[4] += (t.minute % 10) as u8;
            let hm = core::str::from_utf8(&hm).unwrap_or("");
            let tw = f.regular14.width(hm);
            f.regular14.draw(&mut c, r.right() - 10 - tw, r.y + 24, hm, color::muted());
        }
        let _ = d.set_glass(&self.list, (glass.x, glass.y, glass.w, glass.h), round);
        let _ = d.present_all(&self.list);
    }
}

/// Texts one after the other, as many whole characters as fit.
fn join<'a>(parts: &[&str], out: &'a mut [u8; 96]) -> &'a str {
    let mut len = 0;
    for c in parts.iter().flat_map(|p| p.chars()) {
        if len + c.len_utf8() > out.len() {
            break;
        }
        len += c.encode_utf8(&mut out[len..]).len();
    }
    core::str::from_utf8(&out[..len]).unwrap_or("")
}

fn number(n: usize, out: &mut [u8; 4]) -> &str {
    let mut len = 0;
    let mut digits = [0u8; 4];
    let mut v = n.min(9999);
    loop {
        digits[len] = b'0' + (v % 10) as u8;
        len += 1;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    for i in 0..len {
        out[i] = digits[len - 1 - i];
    }
    core::str::from_utf8(&out[..len]).unwrap_or("?")
}
