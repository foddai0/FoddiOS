//! The Backup page (sidebar > Backup, S7 step 2b, ADR-0058). Without a
//! plan it offers to set one up: where the backups go (a folder on any
//! volume, such as the USB disk), an optional second destination that
//! holds a copy, and the passphrase. Then it shows the recovery code once,
//! the last run, each destination's state and the latest snapshots, with
//! "Back up now" and a restore of a snapshot into
//! `Restored backups` in the user's folder. The work is done by `backupd`
//! (`libfoddi::backup`). For Dropbox, Google Drive and OneDrive the user
//! signs in first, on a phone or another computer: the page shows a QR
//! code and what to type, and never sees the account's password or token.

use crate::{CONTENT_W, CONTENT_X, Settings, Target};
use core::fmt::Write;
use foddi_gfx::ui::{self, ButtonKind, State, color};
use foddi_gfx::{Canvas, Color, Rect, icon, icons};
use foddi_locale::{Text, time, tr, tr_fmt};
use foddi_qr::QrCode;
use libfoddi::backup::{self as bk, TextBuf};
use libfoddi::home::{Home, RESTORED};
use libfoddi::ipc::Handle;
use libfoddi::{println, syscall};

/// backupd's endpoint.
pub const BACKUP: Handle = 10;
/// Where the text object shared with backupd is mapped.
const TEXT_BUF: u64 = 0x1200_0000;

pub const FIELD_MAX: usize = 120;
pub const PASS_MIN: usize = 8;
const DEFAULT_DEST: &str = "/usb/FoddiOS-Backup";
/// The folder in a cloud drive.
const DEFAULT_FOLDER: &str = "FoddiOS-Backup";
const MAX_DESTS: usize = 4;
const SNAPS_SHOWN: usize = 4;

// Set-up form: the kind of destination, then its fields in rows.
const KIND_Y: i32 = 80 + 64;
const ROW0_Y: i32 = 80 + 142;
const ROW_PITCH: i32 = 70;
const FIELD_H: i32 = 34;
const FULL_W: i32 = CONTENT_W - 40;
const HALF_W: i32 = (FULL_W - 16) / 2;

/// Where the folder, WebDAV server, S3 bucket or SMB share is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Folder,
    WebDav,
    S3,
    Smb,
    Cloud,
}
const KINDS: [(Kind, &str); 5] = [
    (Kind::Folder, "backup.kind.folder"),
    (Kind::WebDav, "backup.kind.webdav"),
    (Kind::S3, "backup.kind.s3"),
    (Kind::Smb, "backup.kind.smb"),
    (Kind::Cloud, "backup.kind.cloud"),
];

/// The cloud drives' names, in the order of `bk::CLOUDS`.
const CLOUD_NAMES: [&str; 3] =
    ["backup.cloud.dropbox", "backup.cloud.gdrive", "backup.cloud.onedrive"];

fn cloud_button(i: usize) -> Rect {
    Rect::new(CONTENT_X + 20 + i as i32 * 118, ROW0_Y, 110, FIELD_H)
}
const SIGN_IN: Rect = Rect::new(CONTENT_X + CONTENT_W - 20 - 160, ROW0_Y, 160, FIELD_H);

// The sign-in panel, in place of the rest of the page.
const PANEL: Rect = Rect::new(CONTENT_X, 80, CONTENT_W, 316);
const QR_BOX: Rect = Rect::new(CONTENT_X + 20, 80 + 48, 220, 220);
const STEPS_X: i32 = QR_BOX.right() + 20;
const STEPS_W: i32 = PANEL.right() - 20 - STEPS_X;
const CODE_FIELD: Rect = Rect::new(STEPS_X, 80 + 188, STEPS_W, FIELD_H);
const CANCEL: Rect = Rect::new(PANEL.right() - 20 - 110, PANEL.bottom() - 50, 110, 34);
const CONFIRM: Rect = Rect::new(CANCEL.x - 12 - 110, CANCEL.y, 110, 34);

fn kind_button(i: usize) -> Rect {
    Rect::new(CONTENT_X + 20 + i as i32 * 114, KIND_Y, 106, 30)
}

// The slots of the form's text fields.
const F_DEST: usize = 0;
const F_COPY: usize = 1;
const F_PASS: usize = 2;
const F_USER: usize = 3;
const F_SECRET: usize = 4;
const F_REGION: usize = 5;
const SLOTS: usize = 6;

/// A field of the form: its slot, where it is (row, left or right half or
/// the whole row), its label and its placeholder.
struct Field {
    slot: usize,
    row: i32,
    /// 0 the whole row, 1 the left half, 2 the right half.
    half: u8,
    label: &'static str,
    hint: &'static str,
}

const fn fld(slot: usize, row: i32, half: u8, label: &'static str, hint: &'static str) -> Field {
    Field { slot, row, half, label, hint }
}

const FOLDER_FORM: [Field; 3] = [
    fld(F_DEST, 0, 0, "backup.dest", "backup.dest.hint"),
    fld(F_COPY, 1, 0, "backup.copy", "backup.copy.hint"),
    fld(F_PASS, 2, 0, "backup.passphrase", "backup.passphrase.hint"),
];
const WEBDAV_FORM: [Field; 5] = [
    fld(F_DEST, 0, 0, "backup.webdav.url", "backup.webdav.url.hint"),
    fld(F_USER, 1, 1, "backup.webdav.user", "backup.webdav.user.hint"),
    fld(F_SECRET, 1, 2, "backup.webdav.password", "backup.webdav.password.hint"),
    fld(F_COPY, 2, 0, "backup.copy", "backup.copy.hint"),
    fld(F_PASS, 3, 0, "backup.passphrase", "backup.passphrase.hint"),
];
const S3_FORM: [Field; 6] = [
    fld(F_DEST, 0, 0, "backup.s3.url", "backup.s3.url.hint"),
    fld(F_USER, 1, 1, "backup.s3.key", "backup.s3.key.hint"),
    fld(F_SECRET, 1, 2, "backup.s3.secret", "backup.s3.secret.hint"),
    fld(F_REGION, 2, 1, "backup.s3.region", "backup.s3.region.hint"),
    fld(F_COPY, 2, 2, "backup.copy", "backup.copy.hint"),
    fld(F_PASS, 3, 0, "backup.passphrase", "backup.passphrase.hint"),
];

const SMB_FORM: [Field; 6] = [
    fld(F_DEST, 0, 0, "backup.smb.url", "backup.smb.url.hint"),
    fld(F_USER, 1, 1, "backup.webdav.user", "backup.smb.user.hint"),
    fld(F_SECRET, 1, 2, "backup.webdav.password", "backup.smb.password.hint"),
    fld(F_REGION, 2, 1, "backup.smb.domain", "backup.smb.domain.hint"),
    fld(F_COPY, 2, 2, "backup.copy", "backup.copy.hint"),
    fld(F_PASS, 3, 0, "backup.passphrase", "backup.passphrase.hint"),
];

const CLOUD_FORM: [Field; 3] = [
    fld(F_DEST, 1, 1, "backup.cloud.folder", "backup.cloud.folder.hint"),
    fld(F_COPY, 1, 2, "backup.copy", "backup.copy.hint"),
    fld(F_PASS, 2, 0, "backup.passphrase", "backup.passphrase.hint"),
];

fn form(kind: Kind) -> &'static [Field] {
    match kind {
        Kind::Folder => &FOLDER_FORM,
        Kind::WebDav => &WEBDAV_FORM,
        Kind::S3 => &S3_FORM,
        Kind::Smb => &SMB_FORM,
        Kind::Cloud => &CLOUD_FORM,
    }
}

fn rows(kind: Kind) -> i32 {
    form(kind).iter().map(|f| f.row).max().unwrap_or(0) + 1
}

fn field_rect(f: &Field) -> Rect {
    let y = ROW0_Y + f.row * ROW_PITCH;
    let x = CONTENT_X + 20;
    // The passphrase leaves room for the button.
    let w = if f.slot == F_PASS { FULL_W - 140 } else { FULL_W };
    match f.half {
        1 => Rect::new(x, y, HALF_W, FIELD_H),
        2 => Rect::new(x + HALF_W + 16, y, HALF_W, FIELD_H),
        _ => Rect::new(x, y, w, FIELD_H),
    }
}

fn setup_card(kind: Kind) -> Rect {
    Rect::new(CONTENT_X, 80, CONTENT_W, ROW0_Y - 80 + rows(kind) * ROW_PITCH - 16)
}

fn setup_button(kind: Kind) -> Rect {
    Rect::new(CONTENT_X + CONTENT_W - 20 - 120, ROW0_Y + (rows(kind) - 1) * ROW_PITCH, 120, FIELD_H)
}

/// Whether the slot holds a secret (shown masked, wiped after the setup).
fn secret_slot(slot: usize) -> bool {
    slot == F_PASS || slot == F_SECRET
}
// With a plan.
const STATUS_CARD: Rect = Rect::new(CONTENT_X, 80, CONTENT_W, 92);
const RUN_BUTTON: Rect = Rect::new(CONTENT_X + CONTENT_W - 20 - 140, 80 + 36, 140, 26);
const FORGET_BUTTON: Rect = Rect::new(RUN_BUTTON.x - 12 - 120, 80 + 36, 120, 26);
const CODE_CARD: Rect = Rect::new(CONTENT_X, 184, CONTENT_W, 96);
const CODE_DONE: Rect = Rect::new(CONTENT_X + CONTENT_W - 20 - 100, 184 + 50, 100, 34);
const ROW_H: i32 = 30;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    Kind(Kind),
    Field(usize),
    SetUp,
    RunNow,
    Forget,
    CodeDone,
    Restore(usize),
    /// Chooses a cloud drive.
    Cloud(usize),
    SignIn,
    /// Signs in again for a destination of the plan.
    SignInAgain(usize),
    /// Hands over the code that the cloud's page showed.
    Confirm,
    Cancel,
}

/// A sign-in to a cloud drive under way.
pub struct SignIn {
    /// The page to open.
    url: Text<320>,
    /// What to type there; empty when the page shows a code instead.
    code: Text<40>,
    /// Seconds between two questions to backupd.
    pub interval: u32,
    /// The next one is set.
    pub armed: bool,
}

impl SignIn {
    /// Whether the page asks by itself how it went.
    pub fn polls(&self) -> bool {
        !self.code.as_str().is_empty()
    }
}

pub struct Page {
    /// backupd's status words; `None` when it does not answer.
    pub status: Option<[u64; 6]>,
    pub dests: [Text<FIELD_MAX>; MAX_DESTS],
    /// The cloud drive of each destination, if it is one.
    pub dest_clouds: [Option<usize>; MAX_DESTS],
    pub dest_count: usize,
    /// The cloud drives this build can sign in to (a bit each), and the
    /// destinations whose account needs a new sign-in (a bit each).
    pub clouds: u64,
    pub refused: u64,
    /// The chosen cloud drive, and the one signed in to.
    pub cloud: usize,
    pub signed_in: Option<usize>,
    pub sign_in: Option<SignIn>,
    /// Sign in pressed: starts after the next redraw, which says so.
    pub signing_in: bool,
    /// The newest snapshots, newest first: (position, time ms, files).
    pub snaps: [(usize, u64, u64); SNAPS_SHOWN],
    pub snap_count: usize,
    /// The form: the kind of destination, the fields by slot (`F_*`) and
    /// the focused slot.
    pub kind: Kind,
    pub fields: [Text<FIELD_MAX>; SLOTS],
    pub focus: usize,
    /// The recovery code, shown once after the setup.
    pub code: Option<Text<32>>,
    /// The last thing that happened (catalog key, is an error).
    pub note: Option<(&'static str, bool)>,
    /// "Back up now" was pressed: the run starts after the next redraw.
    pub running: bool,
    /// Set up pressed: runs after the next redraw, which says so.
    pub setting_up: bool,
    /// Forget was pressed once: the next press forgets the plan.
    pub forget_armed: bool,
}

impl Page {
    pub fn new() -> Page {
        let mut fields =
            [Text::new(), Text::new(), Text::new(), Text::new(), Text::new(), Text::new()];
        let _ = fields[F_DEST].write_str(DEFAULT_DEST);
        Page {
            status: None,
            dests: [Text::new(), Text::new(), Text::new(), Text::new()],
            dest_clouds: [None; MAX_DESTS],
            dest_count: 0,
            clouds: 0,
            refused: 0,
            cloud: 0,
            signed_in: None,
            sign_in: None,
            signing_in: false,
            snaps: [(0, 0, 0); SNAPS_SHOWN],
            snap_count: 0,
            kind: Kind::Folder,
            fields,
            focus: F_PASS,
            code: None,
            note: None,
            running: false,
            setting_up: false,
            forget_armed: false,
        }
    }

    /// How many kinds of destination are offered: the clouds, last, only
    /// when this build can sign in to one.
    fn kinds(&self) -> usize {
        KINDS.len() - usize::from(self.clouds == 0)
    }

    fn needs_sign_in(&self, dest: usize) -> bool {
        self.refused & 1 << dest != 0
            && self.dest_clouds[dest].is_some_and(|c| self.clouds & 1 << c != 0)
    }

    fn has_plan(&self) -> bool {
        self.status.is_some_and(|s| s[0] == bk::STATE_READY)
    }

    pub fn reload(&mut self) {
        self.status = bk::call(BACKUP, bk::BK_STATUS).ok().map(|m| m.data);
        self.dest_count = 0;
        self.snap_count = 0;
        (self.clouds, self.refused) =
            bk::call(BACKUP, bk::BK_CLOUDS).map_or((0, 0), |m| (m.data[1], m.data[2]));
        if self.clouds & 1 << self.cloud == 0 {
            self.cloud = (0..bk::CLOUDS.len()).find(|i| self.clouds & 1 << i != 0).unwrap_or(0);
        }
        if !self.has_plan() {
            return;
        }
        let Ok(mut buf) = TextBuf::new(TEXT_BUF) else { return };
        if let Ok(r) = buf.call(BACKUP, bk::BK_PLAN, "") {
            for line in buf.text(&r).lines() {
                if let Some(rest) = line.strip_prefix("destination ")
                    && self.dest_count < MAX_DESTS
                {
                    let (kind, addr) = rest.split_once(' ').unwrap_or(("", rest));
                    self.dest_clouds[self.dest_count] = bk::CLOUDS.iter().position(|c| *c == kind);
                    // Without the options (user=, region=, key=).
                    let addr = addr.split_whitespace().next().unwrap_or("");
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

/// "Sign in again", in place of a destination's state.
fn again_button(i: usize, top: i32) -> Rect {
    Rect::new(CONTENT_X + CONTENT_W - 20 - 150, top + 44 + i as i32 * ROW_H + 2, 150, ROW_H - 4)
}

fn draw_qr(c: &mut Canvas, text: &str) {
    let Some(qr) = QrCode::encode(text.as_bytes()) else { return };
    // Black on white in every theme, with a margin of four modules.
    c.fill_round_rect(QR_BOX, 8, Color::hex(0xffffff));
    let module = QR_BOX.w / (qr.size as i32 + 8);
    let side = module * qr.size as i32;
    let (x0, y0) = (QR_BOX.x + (QR_BOX.w - side) / 2, QR_BOX.y + (QR_BOX.h - side) / 2);
    for y in 0..qr.size {
        for x in 0..qr.size {
            if qr.get(x, y) {
                let (x, y) = (x0 + x as i32 * module, y0 + y as i32 * module);
                c.fill_rect(Rect::new(x, y, module, module), Color::hex(0));
            }
        }
    }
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
        if let Some(s) = &b.sign_in {
            return if CANCEL.contains(x, y) {
                Some(Target::Backup(Action::Cancel))
            } else if !s.polls() && CONFIRM.contains(x, y) {
                Some(Target::Backup(Action::Confirm))
            } else {
                None
            };
        }
        if !b.has_plan() {
            if b.kind == Kind::Cloud && !b.signing_in {
                let shown = |&i: &usize| b.clouds & 1 << i != 0;
                if let Some(i) =
                    (0..bk::CLOUDS.len()).filter(shown).find(|&i| cloud_button(i).contains(x, y))
                {
                    return Some(Target::Backup(Action::Cloud(i)));
                }
                if b.signed_in != Some(b.cloud) && SIGN_IN.contains(x, y) {
                    return Some(Target::Backup(Action::SignIn));
                }
            }
            if let Some(i) = (0..b.kinds()).find(|&i| kind_button(i).contains(x, y)) {
                return Some(Target::Backup(Action::Kind(KINDS[i].0)));
            }
            if let Some(f) = form(b.kind).iter().find(|f| field_rect(f).contains(x, y)) {
                return Some(Target::Backup(Action::Field(f.slot)));
            }
            return setup_button(b.kind).contains(x, y).then_some(Target::Backup(Action::SetUp));
        }
        if RUN_BUTTON.contains(x, y) && !b.running {
            return Some(Target::Backup(Action::RunNow));
        }
        if FORGET_BUTTON.contains(x, y) && !b.running {
            return Some(Target::Backup(Action::Forget));
        }
        if b.code.is_some() && CODE_DONE.contains(x, y) {
            return Some(Target::Backup(Action::CodeDone));
        }
        let (top, snaps_top) = self.backup_lists_top();
        if let Some(i) = (0..b.dest_count)
            .filter(|&i| b.needs_sign_in(i))
            .find(|&i| again_button(i, top).contains(x, y))
        {
            return Some(Target::Backup(Action::SignInAgain(i)));
        }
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
        if let Some(s) = &b.sign_in {
            self.draw_sign_in(c, s);
            return;
        }
        if !b.has_plan() {
            let r = setup_card(b.kind);
            Self::card(c, r, State::Normal);
            f.medium14.draw(c, r.x + 20, r.y + 28, tr(l, "backup.setup"), color::foreground());
            f.regular14.draw(c, r.x + 20, r.y + 48, tr(l, "backup.setup.desc"), color::muted());
            for (i, (kind, key)) in KINDS[..b.kinds()].iter().enumerate() {
                let kind_style =
                    if *kind == b.kind { ButtonKind::Primary } else { ButtonKind::Secondary };
                ui::button(
                    c,
                    &f.regular14,
                    kind_button(i),
                    tr(l, key),
                    kind_style,
                    self.state(Target::Backup(Action::Kind(*kind))),
                );
            }
            if b.kind == Kind::Cloud {
                self.draw_clouds(c);
            }
            for fd in form(b.kind) {
                let fr = field_rect(fd);
                f.regular14.draw(c, fr.x, fr.y - 10, tr(l, fd.label), color::foreground());
                let mut masked = Text::<FIELD_MAX>::new();
                let shown = if secret_slot(fd.slot) {
                    for _ in 0..b.fields[fd.slot].as_str().chars().count() {
                        let _ = masked.write_char('*');
                    }
                    masked.as_str()
                } else {
                    b.fields[fd.slot].as_str()
                };
                let focused = b.focus == fd.slot;
                ui::text_field(c, &f.regular14, fr, shown, tr(l, fd.hint), focused, focused);
            }
            ui::button(
                c,
                &f.medium14,
                setup_button(b.kind),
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
            let notice = tr(
                l,
                match b.kind {
                    Kind::Folder => "backup.notice",
                    Kind::Smb => "backup.notice.smb",
                    Kind::Cloud => "backup.notice.cloud",
                    _ => "backup.notice.net",
                },
            );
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
        ui::button(
            c,
            &f.medium14,
            FORGET_BUTTON,
            tr(l, "backup.forget"),
            ButtonKind::Secondary,
            self.state(Target::Backup(Action::Forget)),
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
            let mut dest = Text::<160>::new();
            if let Some(cloud) = b.dest_clouds[i] {
                let _ = write!(dest, "{}: ", tr(l, CLOUD_NAMES[cloud]));
            }
            let _ = dest.write_str(b.dests[i].as_str());
            f.regular14.draw_centered_v(c, r.x + 120, y, ROW_H, dest.as_str(), color::foreground());
            if b.needs_sign_in(i) {
                let action = Action::SignInAgain(i);
                ui::button(
                    c,
                    &f.regular14,
                    again_button(i, top),
                    tr(
                        l,
                        if b.signing_in { "backup.cloud.starting" } else { "backup.cloud.again" },
                    ),
                    ButtonKind::Primary,
                    self.state(Target::Backup(action)),
                );
                continue;
            }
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
            f.regular14.draw_wrapped(c, r.x + 4, r.bottom() + 24, r.w - 8, 18, tr(l, key), tint);
        }
    }

    /// The choice of the cloud drive and its sign-in, in the form.
    fn draw_clouds(&self, c: &mut Canvas) {
        let (f, l, b) = (self.f, self.lang, &self.backup);
        let label = tr(l, "backup.cloud.which");
        f.regular14.draw(c, CONTENT_X + 20, ROW0_Y - 10, label, color::foreground());
        for (i, name) in CLOUD_NAMES.iter().enumerate().filter(|(i, _)| b.clouds & 1 << i != 0) {
            let style = if i == b.cloud { ButtonKind::Primary } else { ButtonKind::Secondary };
            let state = self.state(Target::Backup(Action::Cloud(i)));
            ui::button(c, &f.regular14, cloud_button(i), tr(l, name), style, state);
        }
        if b.signed_in == Some(b.cloud) {
            let r = SIGN_IN;
            icon::draw(c, icons::CIRCLE_CHECK, r.x + 8, r.y + 7, 20, color::success());
            let text = tr(l, "backup.cloud.signed_in");
            f.regular14.draw_centered_v(c, r.x + 36, r.y, r.h, text, color::foreground());
        } else {
            let key = if b.signing_in { "backup.cloud.starting" } else { "backup.cloud.sign_in" };
            let state = self.state(Target::Backup(Action::SignIn));
            ui::button(c, &f.medium14, SIGN_IN, tr(l, key), ButtonKind::Secondary, state);
        }
    }

    /// The sign-in panel: a QR code of the cloud's page and the steps.
    fn draw_sign_in(&self, c: &mut Canvas, s: &SignIn) {
        let (f, l, b) = (self.f, self.lang, &self.backup);
        let r = PANEL;
        Self::card(c, r, State::Normal);
        let mut line = [0u8; 96];
        let title = tr_fmt(l, "backup.cloud.title", tr(l, CLOUD_NAMES[b.cloud]), &mut line);
        f.medium14.draw(c, r.x + 20, r.y + 30, title, color::foreground());
        draw_qr(c, s.url.as_str());
        let x = STEPS_X;
        let step = |c: &mut Canvas, y: i32, key: &'static str| {
            f.regular14.draw_wrapped(c, x, y, STEPS_W, 18, tr(l, key), color::muted());
        };
        if s.polls() {
            step(c, r.y + 64, "backup.cloud.step.open");
            f.medium14.draw(c, x, r.y + 106, s.url.as_str(), color::nav_active_text());
            step(c, r.y + 138, "backup.cloud.step.type");
            f.medium20.draw(c, x, r.y + 172, s.code.as_str(), color::nav_active_text());
            step(c, r.y + 204, "backup.cloud.step.approve");
        } else {
            step(c, r.y + 64, "backup.cloud.step.scan");
            step(c, r.y + 118, "backup.cloud.step.code");
            let hint = tr(l, "backup.cloud.code.hint");
            let typed = b.fields[F_USER].as_str();
            // The end of a long code stays in view.
            let mut from = 0;
            while f.regular14.width(&typed[from..]) > CODE_FIELD.w - 28 {
                from += 1;
            }
            ui::text_field(c, &f.regular14, CODE_FIELD, &typed[from..], hint, true, true);
            ui::button(
                c,
                &f.medium14,
                CONFIRM,
                tr(l, "backup.cloud.confirm"),
                ButtonKind::Primary,
                self.state(Target::Backup(Action::Confirm)),
            );
        }
        ui::button(
            c,
            &f.medium14,
            CANCEL,
            tr(l, "backup.cloud.cancel"),
            ButtonKind::Secondary,
            self.state(Target::Backup(Action::Cancel)),
        );
        let mut y = r.bottom() + 24;
        if let Some((key, error)) = b.note {
            let tint = if error { color::danger() } else { color::muted() };
            f.regular14.draw(c, r.x + 4, y, tr(l, key), tint);
            y += 24;
        }
        let notice = tr(l, "backup.cloud.privacy");
        f.regular14.draw_wrapped(c, r.x + 4, y, r.w - 8, 18, notice, color::muted());
    }

    /// Starts the sign-in to the chosen cloud (after the page said so).
    pub fn backup_sign_in(&mut self) {
        let b = &mut self.backup;
        b.signing_in = false;
        let name = bk::CLOUDS[b.cloud];
        let started = TextBuf::new(TEXT_BUF).and_then(|mut buf| {
            let r = buf.call(BACKUP, bk::BK_SIGNIN, name)?;
            let (mut url, mut code) = (Text::new(), Text::new());
            let (u, c) = buf.text(&r).split_once('\n').ok_or(syscall::EINVAL)?;
            url.write_str(u).map_err(|_| syscall::EINVAL)?;
            code.write_str(c).map_err(|_| syscall::EINVAL)?;
            let interval = (r.data[1] as u32).clamp(1, 60);
            Ok(SignIn { url, code, interval, armed: false })
        });
        match started {
            Ok(s) => {
                println!("settings: backup: signing in to {name}");
                b.note = None;
                b.fields[F_USER] = Text::new();
                b.focus = F_USER;
                b.sign_in = Some(s);
            }
            Err(e) => {
                println!("settings: backup: sign-in to {name} refused: error {e}");
                b.note = Some(("backup.err.sign_in", true));
            }
        }
    }

    /// Asks backupd how the sign-in stands; true when the page changed.
    pub fn backup_poll(&mut self) -> bool {
        let b = &mut self.backup;
        let Some(s) = b.sign_in.as_mut() else { return false };
        s.armed = false;
        let mut code = Text::<FIELD_MAX>::new();
        if !s.polls() {
            let _ = code.write_str(b.fields[F_USER].as_str().trim());
            if code.as_str().is_empty() {
                return false;
            }
        }
        let r = TextBuf::new(TEXT_BUF).and_then(|mut buf| {
            let r = buf.call(BACKUP, bk::BK_SIGNIN_POLL, code.as_str());
            buf.clear();
            r
        });
        code.wipe();
        let error = match r {
            Ok(r) if r.data[1] == bk::SIGNIN_DONE => {
                println!("settings: backup: signed in to {}", bk::CLOUDS[b.cloud]);
                b.sign_in = None;
                b.fields[F_USER].wipe();
                b.focus = F_PASS;
                if b.has_plan() {
                    b.note = Some(("backup.cloud.renewed", false));
                } else {
                    b.signed_in = Some(b.cloud);
                    b.note = None;
                }
                self.backup.reload();
                return true;
            }
            Ok(r) => {
                s.interval = (r.data[2] as u32).clamp(1, 60);
                return false;
            }
            Err(syscall::EACCES) => "backup.cloud.denied",
            Err(syscall::ETIMEDOUT | syscall::ENOENT) => "backup.cloud.expired",
            // The network may come back before the code ends.
            Err(_) if s.polls() => return false,
            Err(_) => "backup.err.sign_in",
        };
        println!("settings: backup: sign-in: {error}");
        b.note = Some((error, true));
        // A mistyped code can be typed again; the rest starts over.
        if s.polls() || error == "backup.cloud.expired" {
            b.sign_in = None;
        }
        true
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
        if let Some(s) = &self.backup.sign_in {
            // Only the code a cloud's page showed is typed here.
            if s.polls() || k == key::TAB {
                return false;
            }
            if k == key::ENTER {
                self.backup_activate(Action::Confirm);
                return true;
            }
        } else if self.backup.signing_in {
            return false;
        }
        // With a plan, Enter closes the recovery code, then backs up now.
        if self.backup.has_plan() && self.backup.sign_in.is_none() {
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
            let order = form(b.kind);
            let at = order.iter().position(|f| f.slot == b.focus).unwrap_or(0);
            b.focus = order[(at + 1) % order.len()].slot;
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
        let kind = b.kind;
        let field = |slot: usize| {
            let mut t = Text::<FIELD_MAX>::new();
            let _ = t.write_str(b.fields[slot].as_str().trim());
            t
        };
        let (dest, copy, user, region) =
            (field(F_DEST), field(F_COPY), field(F_USER), field(F_REGION));
        let (dest, copy, user, region) =
            (dest.as_str(), copy.as_str(), user.as_str(), region.as_str());
        let secret = b.fields[F_SECRET].as_str();
        let pass = b.fields[F_PASS].as_str();
        let folder_ok = |p: &str| p.starts_with('/') && p.matches('/').count() >= 2;
        let dest_ok = match kind {
            Kind::Folder => folder_ok(dest),
            Kind::WebDav | Kind::S3 => {
                dest.starts_with("https://")
                    && dest.len() > 8
                    && !dest.contains(char::is_whitespace)
                    // No user info in the address: it would be kept and
                    // logged outside the secrets file.
                    && !dest[8..].split('/').next().unwrap_or("").contains('@')
            }
            // One plain folder name.
            Kind::Cloud => {
                (1..=64).contains(&dest.len())
                    && !dest.starts_with('.')
                    && !dest.ends_with('.')
                    && dest.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
            }
            // smb://host/share, a folder inside it optional.
            Kind::Smb => {
                dest.strip_prefix("smb://").is_some_and(|rest| {
                    let host = rest.split('/').next().unwrap_or("");
                    !host.is_empty()
                        && !host.contains('@')
                        && rest.split('/').nth(1).is_some_and(|share| !share.is_empty())
                }) && !dest.contains(char::is_whitespace)
            }
        };
        if !dest_ok || (!copy.is_empty() && !folder_ok(copy)) {
            b.note = Some((
                match kind {
                    Kind::Folder => "backup.err.folder",
                    // The name in the cloud, or the folder of the copy.
                    Kind::Cloud if !dest_ok => "backup.err.cloud_folder",
                    Kind::Cloud => "backup.err.folder",
                    _ => "backup.err.url",
                },
                true,
            ));
            return;
        }
        let bad_word = |t: &str| t.is_empty() || t.contains(char::is_whitespace);
        if kind == Kind::Cloud && b.signed_in != Some(b.cloud) {
            b.note = Some(("backup.err.not_signed_in", true));
            return;
        }
        if !matches!(kind, Kind::Folder | Kind::Cloud)
            && (bad_word(user) || bad_word(secret) || region.contains(char::is_whitespace))
        {
            b.note = Some(("backup.err.account", true));
            return;
        }
        if pass.chars().count() < PASS_MIN {
            b.note = Some(("backup.err.short", true));
            return;
        }
        // The whole data disk, but not the backups kept on it (`backupd`
        // leaves out what was restored).
        let mut req = Text::<1024>::new();
        let _ = write!(req, "{pass}\nname System\nsource /disk\n");
        for d in [dest, copy] {
            if d.starts_with("/disk/") {
                let _ = writeln!(req, "exclude {d}");
            }
        }
        let _ = writeln!(req, "schedule daily 02:30");
        match kind {
            Kind::Folder => {
                let _ = writeln!(req, "destination folder {dest}");
            }
            Kind::WebDav => {
                let _ = writeln!(req, "destination webdav {dest} user={user}\nsecret 1 {secret}");
            }
            Kind::S3 => {
                let region = if region.is_empty() { "us-east-1" } else { region };
                let _ = writeln!(
                    req,
                    "destination s3 {dest} region={region} key={user}\nsecret 1 {secret}"
                );
            }
            // backupd has the account's token.
            Kind::Cloud => {
                let _ = writeln!(req, "destination {} {dest}", bk::CLOUDS[b.cloud]);
            }
            Kind::Smb => {
                let _ = write!(req, "destination smb {dest} user={user}");
                if !region.is_empty() {
                    let _ = write!(req, " domain={region}");
                }
                let _ = writeln!(req, "\nsecret 1 {secret}");
            }
        }
        if !copy.is_empty() {
            let _ = writeln!(req, "destination folder {copy}");
        }
        let result = TextBuf::new(TEXT_BUF).and_then(|mut buf| {
            let r = buf.call(BACKUP, bk::BK_SETUP, req.as_str());
            let code = r.map(|r| {
                let mut t = Text::<32>::new();
                let _ = t.write_str(buf.text(&r));
                (t, r.data[1] != 0)
            });
            buf.clear();
            code
        });
        // Settings does not keep the passphrase in memory.
        req.wipe();
        b.fields[F_PASS].wipe();
        b.fields[F_SECRET].wipe();
        match result {
            Ok((code, open)) => {
                println!("settings: backup: set up to {dest}");
                b.fields[F_USER] = Text::new();
                b.fields[F_REGION] = Text::new();
                b.signed_in = None;
                b.code = (!code.as_str().is_empty()).then_some(code);
                b.note = open.then_some(("backup.cloud.unused", true));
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
        let b = &mut self.backup;
        if (0..b.dest_count).any(|i| b.needs_sign_in(i)) {
            b.note = Some(("backup.err.account_refused", true));
        }
    }

    pub fn backup_activate(&mut self, a: Action) {
        if !matches!(a, Action::Forget) {
            self.backup.forget_armed = false;
        }
        match a {
            Action::Kind(k) => {
                let b = &mut self.backup;
                if b.kind != k {
                    b.kind = k;
                    b.note = None;
                    // A folder path is no address, and the other way round.
                    b.fields[F_DEST] = Text::new();
                    // An account of one kind is no account of the other.
                    b.fields[F_SECRET].wipe();
                    b.fields[F_USER] = Text::new();
                    b.fields[F_REGION] = Text::new();
                    match k {
                        Kind::Folder => {
                            let _ = b.fields[F_DEST].write_str(DEFAULT_DEST);
                        }
                        Kind::Cloud => {
                            let _ = b.fields[F_DEST].write_str(DEFAULT_FOLDER);
                        }
                        _ => {}
                    }
                    b.focus = F_DEST;
                    println!("settings: backup: kind {:?}", k);
                }
            }
            Action::Cloud(i) => {
                self.backup.cloud = i;
                self.backup.note = None;
                println!("settings: backup: cloud {}", bk::CLOUDS[i]);
            }
            Action::SignIn => self.backup.signing_in = true,
            Action::SignInAgain(i) => {
                if let Some(cloud) = self.backup.dest_clouds[i] {
                    self.backup.cloud = cloud;
                    self.backup.signing_in = true;
                }
            }
            Action::Confirm => {
                self.backup_poll();
            }
            Action::Cancel => {
                // An account signed in to that only the user can let go of.
                let open = bk::call(BACKUP, bk::BK_SIGNIN_CANCEL).is_ok_and(|m| m.data[1] != 0);
                let b = &mut self.backup;
                b.sign_in = None;
                b.signed_in = None;
                b.fields[F_USER].wipe();
                b.focus = F_PASS;
                b.note = open.then_some(("backup.cloud.unused", true));
                println!("settings: backup: sign-in cancelled");
            }
            Action::Field(i) => self.backup.focus = i,
            Action::SetUp => self.backup.setting_up = true,
            Action::RunNow => self.backup.running = true,
            Action::Forget if !self.backup.forget_armed => {
                self.backup.forget_armed = true;
                self.backup.note = Some(("backup.forget.confirm", true));
                println!("settings: backup: forget armed");
            }
            Action::Forget => {
                self.backup.forget_armed = false;
                // The plan, the saved passphrase and secrets go; the backups
                // stay where they are.
                let r = bk::call(BACKUP, bk::BK_FORGET);
                let ok = r.is_ok();
                // Cloud accounts where only the user can close the access.
                let open = r.is_ok_and(|m| m.data[1] != 0);
                println!("settings: backup: forget {}", if ok { "done" } else { "failed" });
                self.backup.code = None;
                self.backup.signed_in = None;
                self.backup.note = Some(match (ok, open) {
                    (true, true) => ("backup.forgotten.open", true),
                    (true, false) => ("backup.forgotten", false),
                    _ => ("backup.err.setup", true),
                });
                self.backup.reload();
            }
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
                let mut req = Text::<160>::new();
                let result = crate::disk()
                    .and_then(|mut m| {
                        let home = Home::load(&mut m)?;
                        home.make(&mut m, RESTORED)?;
                        let (home, d) = (home.as_str(), d.as_str());
                        let _ = write!(req, "{pos}\n\n/disk/{home}/{RESTORED}/{d}\n");
                        TextBuf::new(TEXT_BUF)
                    })
                    .and_then(|mut buf| buf.call(BACKUP, bk::BK_RESTORE, req.as_str()));
                self.backup.note = Some(match result {
                    Ok(r) => {
                        println!("settings: backup: restored {} files", r.data[1]);
                        let system = r.data[3] > 0;
                        (if system { "backup.restored.system" } else { "backup.restored" }, false)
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
