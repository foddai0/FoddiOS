//! Desktop notifications for disk alerts (ADR-0026) and failed backups
//! (ADR-0058).
//!
//! `storaged` reads every disk's self-monitoring now and then and signals
//! the shell's notification when a disk starts failing or needs
//! attention. The shell then shows a card above the right end of the
//! taskbar. A click on the card opens Settings; its × closes it. An alert
//! that was closed comes back only if it goes away and returns.
//!
//! Once a minute the shell also reads how the last backup went (the state
//! file `backupd` writes after each run); a run that failed (or reached
//! none of the destinations) is told once, on the same card, unless a
//! disk alert is showing.

use foddi_gfx::fonts::Fonts;
use foddi_gfx::ui::color;
use foddi_gfx::{Canvas, Rect, icon, icons};
use foddi_locale::{Lang, tr, tr_fmt};
use libfoddi::display::{Display, FLAG_ALPHA, LAYER_TOP, Surface};
use libfoddi::fs::Mount;
use libfoddi::ipc::Handle;
use libfoddi::println;
use libfoddi::storage::{Alerts, Storage};

/// Shadow margin around the card inside its surface.
const MARGIN: i32 = 16;
const CARD_W: i32 = 360;
const CARD_H: i32 = 96;
/// The close button, in card coordinates.
const CLOSE: Rect = Rect::new(CARD_W - 36, 8, 28, 28);
/// backupd's plan and the state of its last run (ADR-0058).
const BACKUP_PLAN: &str = "FoddiOS/backup/plan";
const BACKUP_STATE: &str = "FoddiOS/backup/state";

pub struct Notice {
    surface: Surface,
    storage: Storage,
    shown: bool,
    /// The alerts the user has already been told about (failing,
    /// attention), so a closed card does not come back by itself.
    told: (u64, u64),
    /// What the card shows now.
    showing: Showing,
    /// The end time of the failed backup run already told.
    backup_told: u64,
}

#[derive(Clone, Copy, PartialEq)]
enum Showing {
    Nothing,
    Disk { disk: usize, failing: bool },
    Backup,
}

/// What a click on the notice asks for.
pub enum Click {
    Close,
    Open,
}

impl Notice {
    /// Creates the (hidden) card at the bottom right of the screen at
    /// `origin` sized `w` x `h`, `above` pixels over its bottom edge, and
    /// asks `storaged` to signal `bits` on the display notification.
    pub fn new(
        d: &mut Display,
        storage: Handle,
        origin: (i32, i32),
        w: i32,
        h: i32,
        above: i32,
        bits: u64,
    ) -> Result<Notice, i64> {
        let (sw, sh) = (CARD_W + 2 * MARGIN, CARD_H + 2 * MARGIN);
        let x = origin.0 + w - sw;
        let y = origin.1 + h - above - sh + MARGIN / 2;
        let surface = d.create(sw, sh, x, y, LAYER_TOP | FLAG_ALPHA, "")?;
        let storage = Storage(storage);
        if let Err(e) = storage.watch(d.notification, bits, libfoddi::storage::WATCH_DESKTOP) {
            println!("shell: no disk alerts: error {e}");
        }
        Ok(Notice {
            surface,
            storage,
            shown: false,
            told: (0, 0),
            showing: Showing::Nothing,
            backup_told: 0,
        })
    }

    pub fn surface_id(&self) -> u32 {
        self.surface.id
    }

    /// Asks storaged for the alerts and shows the card for a new one.
    pub fn check(&mut self, d: &Display, fonts: &Fonts, lang: Lang) {
        let Ok(a) = self.storage.alerts() else { return };
        let Alerts { failing, attention, .. } = a;
        let attention = attention & !failing;
        let new_failing = failing & !self.told.0;
        let new_attention = attention & !self.told.1;
        // Forget alerts that went away, so they are told again if they
        // come back.
        self.told = (failing, attention);
        let (disk, is_failing) = if new_failing != 0 {
            (new_failing.trailing_zeros() as usize, true)
        } else if new_attention != 0 {
            (new_attention.trailing_zeros() as usize, false)
        } else {
            if failing == 0 && attention == 0 && matches!(self.showing, Showing::Disk { .. }) {
                self.hide(d);
            }
            return;
        };
        let state = if is_failing { "is failing" } else { "needs attention" };
        println!("shell: notification: disk {} {state}", disk + 1);
        self.showing = Showing::Disk { disk, failing: is_failing };
        self.draw(d, fonts, lang);
        self.shown = true;
        let _ = d.show(&self.surface, true);
    }

    /// Reads how the last backup went (backupd's state file, so the
    /// desktop never waits for a run in progress) and tells a new failure
    /// once.
    pub fn check_backup(
        &mut self,
        disk: &mut Option<Mount>,
        d: &Display,
        fonts: &Fonts,
        lang: Lang,
    ) {
        let Some(m) = disk.as_mut() else { return };
        let mut buf = [0u8; 128];
        let planned = m.open(BACKUP_PLAN).map(|f| m.close(f)).is_ok();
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
            if self.showing == Showing::Backup {
                self.hide(d);
            }
            return;
        }
        if last == self.backup_told || matches!(self.showing, Showing::Disk { .. }) {
            return;
        }
        self.backup_told = last;
        println!("shell: notification: the last backup failed");
        self.showing = Showing::Backup;
        self.draw(d, fonts, lang);
        self.shown = true;
        let _ = d.show(&self.surface, true);
    }

    /// The appearance changed: redraws the card if it is shown.
    pub fn restyle(&mut self, d: &Display, fonts: &Fonts, lang: Lang) {
        if self.shown {
            self.draw(d, fonts, lang);
        }
    }

    pub fn hide(&mut self, d: &Display) {
        self.shown = false;
        self.showing = Showing::Nothing;
        let _ = d.show(&self.surface, false);
    }

    /// What a click at (x, y) on the card's surface means.
    pub fn click(&self, x: i32, y: i32) -> Option<Click> {
        let card = Rect::new(MARGIN, MARGIN, CARD_W, CARD_H);
        if !self.shown || !card.contains(x, y) {
            return None;
        }
        let close = Rect::new(MARGIN + CLOSE.x, MARGIN + CLOSE.y, CLOSE.w, CLOSE.h);
        Some(if close.contains(x, y) { Click::Close } else { Click::Open })
    }

    fn draw(&mut self, d: &Display, f: &Fonts, lang: Lang) {
        let (failing, disk) = match self.showing {
            Showing::Disk { disk, failing } => (failing, Some(disk)),
            Showing::Backup => (true, None),
            Showing::Nothing => return,
        };
        let (w, h) = (self.surface.width, self.surface.height);
        let mut c = Canvas::new_argb(self.surface.pixels(), w, h, w as usize);
        c.clear();
        let card = Rect::new(MARGIN, MARGIN, CARD_W, CARD_H);
        c.drop_shadow(card, 12, 14, 4, color::shadow(), color::shadow_alpha() * 14 / 15);
        c.fill_round_rect(card, 10, color::control_border());
        c.fill_round_rect(card.inset(1), 9, color::surface());
        let accent = if failing { color::danger() } else { color::warning() };
        c.fill_round_rect(Rect::new(card.x + 1, card.y + 1, 4, card.h - 2), 2, accent);
        icon::draw(&mut c, icons::CIRCLE_ALERT, card.x + 18, card.y + 18, 24, accent);
        let mut n = [0u8; 4];
        let mut buf = [0u8; 96];
        let (title, text) = match disk {
            None => (tr(lang, "notice.backup.failed"), "notice.backup.failed.text"),
            Some(disk) => {
                let number = number(disk + 1, &mut n);
                if failing {
                    (
                        tr_fmt(lang, "notice.disk.failing", number, &mut buf),
                        "notice.disk.failing.text",
                    )
                } else {
                    (
                        tr_fmt(lang, "notice.disk.attention", number, &mut buf),
                        "notice.disk.attention.text",
                    )
                }
            }
        };
        let x = card.x + 54;
        f.semibold16.draw(&mut c, x, card.y + 30, title, color::foreground());
        f.regular14.draw(&mut c, x, card.y + 54, tr(lang, text), color::foreground());
        f.regular14.draw(&mut c, x, card.y + 76, tr(lang, "notice.open_settings"), color::muted());
        let close = Rect::new(card.x + CLOSE.x, card.y + CLOSE.y, CLOSE.w, CLOSE.h);
        icon::draw(&mut c, icons::X, close.x + 6, close.y + 6, 16, color::muted());
        let _ = d.present_all(&self.surface);
    }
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
