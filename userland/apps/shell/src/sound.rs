//! Sound on the desktop (ADR-0090): the volume button of the taskbar and
//! its flyout, the sign that a program records, and the question whether a
//! program may use the microphone.
//!
//! `audiod` holds the settings and permissions and signals the shell when
//! they change; the shell keeps them on the disk (`FoddiOS/sound`), a
//! moment after the last change, and hands them back at the next start.
//! Without a sound card there is no button.

use foddi_gfx::font::Font;
use foddi_gfx::fonts::Fonts;
use foddi_gfx::icon::{self, Icon};
use foddi_gfx::ui::{self, ButtonKind, State, color};
use foddi_gfx::{Canvas, Rect, icons};
use foddi_locale::{Lang, Text, tr, tr_fmt};
use foddi_sound::settings::{MAX_FILE, MAX_PATH, file_name};

/// The program's name as the user reads it: the voice service records for
/// the assistant, and says so (ADR-0109).
fn shown_name(lang: Lang, path: &str) -> &str {
    if path == "/boot/voiced" { tr(lang, "microphone.program.voiced") } else { file_name(path) }
}
use libfoddi::audio::{self, Audio, Sound};
use libfoddi::display::{Display, FLAG_ALPHA, FLAG_POPUP, LAYER_TOP, Surface};
use libfoddi::fs::Mount;
use libfoddi::ipc;
use libfoddi::println;
use libfoddi::syscall;

use core::fmt::Write;

const FILE: &str = "FoddiOS/sound";
/// Where the buffer shared with audiod is mapped.
const BUF: u64 = 0x1600_0000;
/// The settings are saved this long after the last change (a dragged
/// slider changes them many times).
const SAVE_MS: u64 = 1000;

/// Shadow margin around the panels inside their surfaces.
pub const MARGIN: i32 = 16;
const PANEL_W: i32 = 320;
const PANEL_H: i32 = 112;
const MUTE: Rect = Rect::new(MARGIN + 12, MARGIN + 14, 36, 36);
const SLIDER: Rect = Rect::new(MARGIN + 60, MARGIN + 14, 196, 36);
const LINK: Rect = Rect::new(MARGIN + 12, MARGIN + 64, PANEL_W - 24, 34);

const CARD_W: i32 = 460;
const CARD_H: i32 = 204;
const DENY: Rect = Rect::new(MARGIN + CARD_W - 284, MARGIN + CARD_H - 52, 132, 36);
const ALLOW: Rect = Rect::new(MARGIN + CARD_W - 144, MARGIN + CARD_H - 52, 124, 36);
/// A click right after the question appeared was meant for something
/// else.
const SETTLE_MS: u64 = 600;

type PathText = Text<MAX_PATH>;

/// What a click on the flyout asks of the desktop.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Part {
    Mute,
    Slider,
    Settings,
}

pub struct SoundUi {
    audio: Audio,
    pub now: Sound,
    /// The program that records, if it is known.
    recorder: PathText,
    flyout: Surface,
    pub open: bool,
    hover: Option<Part>,
    dragging: bool,
    /// Uptime (ms) when a click outside closed the flyout: a click on the
    /// button closes it this way, and must not open it again.
    dismissed_ms: u64,
    card: Surface,
    /// Where the question is on the screen.
    card_at: (i32, i32),
    asking: PathText,
    asked_ms: u64,
    /// The file as it is on the disk.
    saved: [u8; MAX_FILE],
    saved_len: usize,
    save_bit: u64,
    /// The last change that a save waits for.
    changed_ms: u64,
}

/// The speaker icon for a volume.
pub fn volume_icon(s: Sound) -> Icon {
    match (s.muted, s.volume) {
        (true, _) | (_, 0) => icons::VOLUME_X,
        (_, 1..=49) => icons::VOLUME_1,
        _ => icons::VOLUME_2,
    }
}

impl SoundUi {
    /// The size of the flyout's and the question's surfaces.
    pub const FLYOUT: (i32, i32) = (PANEL_W + 2 * MARGIN, PANEL_H + 2 * MARGIN);
    const CARD: (i32, i32) = (CARD_W + 2 * MARGIN, CARD_H + 2 * MARGIN);

    /// Connects to audiod, gives it the saved settings and asks it to
    /// signal `bits.0`; `bits.1` is the timer for saving. `None` without
    /// a sound card. The panels get their places from [`SoundUi::place`].
    pub fn new(d: &mut Display, disk: &mut Option<Mount>, bits: (u64, u64)) -> Option<SoundUi> {
        let mut audio = Audio::connect(crate::AUDIO, BUF).ok()?;
        let info = audio.info().ok()?;
        let mut saved = [0u8; MAX_FILE];
        let mut saved_len = 0;
        if let Some(m) = disk.as_mut()
            && let Ok(n) = m.read_file(FILE, &mut saved)
        {
            saved_len = n;
            if let Err(e) = audio.load_settings(&saved[..n]) {
                println!("shell: sound settings not read: error {e}");
            }
        }
        let made = (|| {
            audio.watch(d.notification, bits.0)?;
            let flags = LAYER_TOP | FLAG_POPUP | FLAG_ALPHA;
            let (w, h) = Self::FLYOUT;
            let flyout = d.create(w, h, 0, 0, flags, "")?;
            let (w, h) = Self::CARD;
            let card = d.create(w, h, 0, 0, LAYER_TOP | FLAG_ALPHA, "")?;
            Ok::<_, i64>((flyout, card))
        })();
        let (flyout, card) =
            made.inspect_err(|e| println!("shell: no sound controls: error {e}")).ok()?;
        let now = audio.sound().ok()?;
        println!(
            "shell: sound: volume {}{}, input {}",
            now.volume,
            if now.muted { " (muted)" } else { "" },
            if info.flags & (audio::CAN_CAPTURE | audio::ASK_CAPTURE) != 0 { "yes" } else { "no" }
        );
        Some(SoundUi {
            audio,
            now,
            recorder: Text::new(),
            flyout,
            open: false,
            hover: None,
            dragging: false,
            dismissed_ms: 0,
            card,
            card_at: (0, 0),
            asking: Text::new(),
            asked_ms: 0,
            saved,
            saved_len,
            save_bit: bits.1,
            changed_ms: 0,
        })
    }

    /// Puts both panels where the taskbar and the main screen say: the
    /// flyout at `flyout_at`, the question in the middle, a little above
    /// the screen's centre.
    pub fn place(&mut self, d: &Display, flyout_at: (i32, i32), screen: Rect) {
        let _ = d.move_to(&self.flyout, flyout_at.0, flyout_at.1);
        let (w, h) = Self::CARD;
        self.card_at = (screen.x + (screen.w - w) / 2, screen.y + (screen.h - h) * 2 / 5);
        let _ = d.move_to(&self.card, self.card_at.0, self.card_at.1);
    }

    pub fn flyout_id(&self) -> u32 {
        self.flyout.id
    }

    pub fn card_id(&self) -> u32 {
        self.card.id
    }

    pub fn recording(&self) -> bool {
        self.now.recording > 0
    }

    /// audiod knows `path` as the program that holds `badge`.
    pub fn register(&mut self, badge: u64, path: &str) {
        if let Err(e) = self.audio.set_program(badge, path) {
            println!("shell: the program cannot ask for the microphone: error {e}");
        }
    }

    /// audiod signalled: reads what changed and shows it. Returns whether
    /// the taskbar has to be drawn again.
    pub fn check(&mut self, d: &Display, f: &Fonts, lang: Lang) -> bool {
        let Ok(now) = self.audio.sound() else { return false };
        let before = core::mem::replace(&mut self.now, now);
        if now.recording != before.recording {
            self.recorder = Text::new();
            for i in 0..now.recording {
                if let Ok(path) = self.audio.recorder(i)
                    && !path.is_empty()
                {
                    let _ = self.recorder.write_str(path);
                    break;
                }
            }
            println!(
                "shell: microphone {}",
                if now.recording > 0 { "in use, shown on the taskbar" } else { "no longer in use" }
            );
        }
        if self.open && now != before {
            self.draw(d, f, lang);
        }
        self.check_question(d, f, lang);
        self.changed_ms = syscall::uptime_ms();
        let _ = ipc::notify_after(d.notification, self.save_bit, SAVE_MS);
        now != before
    }

    // ---- the settings file ------------------------------------------------

    /// The save timer fired: saves unless another change came meanwhile.
    pub fn save_later(&mut self, disk: &mut Option<Mount>) {
        if self.changed_ms != 0 && syscall::uptime_ms() + 10 >= self.changed_ms + SAVE_MS {
            self.save(disk);
        }
    }

    /// Saves the settings if they differ from the file.
    pub fn save(&mut self, disk: &mut Option<Mount>) {
        self.changed_ms = 0;
        let Some(m) = disk.as_mut() else { return };
        let Ok(text) = self.audio.settings_file() else { return };
        let text = text.as_bytes();
        if text.is_empty() || text == &self.saved[..self.saved_len] {
            return;
        }
        if let Ok(dir) = m.create("FoddiOS", true) {
            m.close(dir);
        }
        match m.save(FILE, text) {
            Ok(()) => {
                self.saved[..text.len()].copy_from_slice(text);
                self.saved_len = text.len();
                println!("shell: sound settings saved");
            }
            Err(e) => println!("shell: sound settings not saved: error {e}"),
        }
    }

    // ---- the volume flyout ------------------------------------------------

    pub fn set_open(&mut self, d: &Display, f: &Fonts, lang: Lang, open: bool) {
        if open == self.open {
            return;
        }
        self.open = open;
        self.hover = None;
        self.dragging = false;
        if open {
            self.draw(d, f, lang);
            println!("shell: volume open, {}", self.now.volume);
        }
        let _ = d.show(&self.flyout, open);
    }

    /// The flyout was closed by a click elsewhere.
    pub fn dismissed(&mut self) {
        self.open = false;
        self.dragging = false;
        self.dismissed_ms = syscall::uptime_ms();
    }

    /// True when the flyout was closed by a click a moment ago.
    pub fn just_dismissed(&self) -> bool {
        self.dismissed_ms != 0 && syscall::uptime_ms() < self.dismissed_ms + 500
    }

    fn part_at(x: i32, y: i32) -> Option<Part> {
        [(MUTE, Part::Mute), (SLIDER, Part::Slider), (LINK, Part::Settings)]
            .into_iter()
            .find(|(r, _)| r.contains(x, y))
            .map(|(_, p)| p)
    }

    /// Sets the volume; a volume above 0 also ends the mute.
    pub fn set_volume(&mut self, volume: i32) {
        let volume = volume.clamp(0, 100);
        if volume as u8 != self.now.volume {
            let _ = self.audio.set(audio::SET_VOLUME, volume as u64);
        }
        if self.now.muted && volume > 0 {
            let _ = self.audio.set(audio::SET_MUTED, 0);
        }
    }

    pub fn set_muted(&mut self, mute: bool) {
        println!("shell: sound {}", if mute { "muted" } else { "on" });
        let _ = self.audio.set(audio::SET_MUTED, mute as u64);
    }

    /// The wheel over the button or the flyout: 5 a step, up is louder.
    pub fn wheel(&mut self, steps: i32) {
        self.set_volume(self.now.volume as i32 - 5 * steps);
    }

    pub fn moved(&mut self, d: &Display, f: &Fonts, lang: Lang, at: Option<(i32, i32)>) {
        if let (true, Some((x, _))) = (self.dragging, at) {
            self.set_volume(ui::slider_value(SLIDER, x));
            return;
        }
        let part = at.and_then(|(x, y)| Self::part_at(x, y));
        if part != self.hover {
            self.hover = part;
            self.draw(d, f, lang);
        }
    }

    pub fn press(&mut self, x: i32, y: i32) {
        if Self::part_at(x, y) == Some(Part::Slider) {
            self.dragging = true;
            self.set_volume(ui::slider_value(SLIDER, x));
        }
    }

    /// The button was released; returns true when Settings should open.
    pub fn release(&mut self, x: i32, y: i32) -> bool {
        if core::mem::take(&mut self.dragging) {
            println!("shell: volume {}", ui::slider_value(SLIDER, x));
            return false;
        }
        match Self::part_at(x, y) {
            Some(Part::Mute) => {
                self.set_muted(!self.now.muted);
                false
            }
            Some(Part::Settings) => true,
            _ => false,
        }
    }

    /// Draws the flyout and the question again (theme changes).
    pub fn restyle(&mut self, d: &Display, f: &Fonts, lang: Lang) {
        if self.open {
            self.draw(d, f, lang);
        }
        if !self.asking.as_str().is_empty() {
            self.draw_question(d, f, lang);
        }
    }

    fn draw(&mut self, d: &Display, f: &Fonts, lang: Lang) {
        let (s, hover) = (self.now, self.hover);
        let (w, h) = (self.flyout.width, self.flyout.height);
        let mut c = Canvas::new_argb(self.flyout.pixels(), w, h, w as usize);
        c.clear();
        let panel = Rect::new(MARGIN, MARGIN, PANEL_W, PANEL_H);
        c.drop_shadow(panel, 12, 14, 4, color::shadow(), color::shadow_alpha() * 14 / 15);
        let (glass, round) = ui::glass_panel(&mut c, panel, 12);
        let look = |p| if hover == Some(p) { State::Hover } else { State::Normal };
        if hover == Some(Part::Mute) {
            c.fill_round_rect(MUTE, 8, color::nav_hover());
        }
        icon::draw(&mut c, volume_icon(s), MUTE.x + 8, MUTE.y + 8, 20, color::foreground());
        ui::slider(&mut c, SLIDER, s.volume as i32, s.muted, look(Part::Slider));
        let mut pct = Text::<8>::new();
        let _ = write!(pct, "{}%", s.volume);
        let pw = f.medium14.width(pct.as_str());
        let x = panel.right() - 14 - pw;
        f.medium14.draw_centered_v(
            &mut c,
            x,
            SLIDER.y,
            SLIDER.h,
            pct.as_str(),
            color::foreground(),
        );
        let label = tr(lang, "volume.settings");
        ui::button(&mut c, &f.medium14, LINK, label, ButtonKind::Secondary, look(Part::Settings));
        let _ = d.set_glass(&self.flyout, (glass.x, glass.y, glass.w, glass.h), round);
        let _ = d.present_all(&self.flyout);
    }

    // ---- the taskbar's words ----------------------------------------------

    /// The volume button's tip.
    pub fn volume_tip<'b>(&self, lang: Lang, out: &'b mut [u8]) -> &'b str {
        if self.now.muted {
            return tr_fmt(lang, "volume.tip.muted", "", out);
        }
        let mut n = Text::<4>::new();
        let _ = write!(n, "{}", self.now.volume);
        tr_fmt(lang, "volume.tip", n.as_str(), out)
    }

    /// The recording sign's tip: who records.
    pub fn recording_tip<'b>(&self, lang: Lang, f: &Font, out: &'b mut [u8]) -> &'b str {
        match shown_name(lang, self.recorder.as_str()) {
            "" => tr_fmt(lang, "microphone.in_use", "", out),
            name => {
                let mut short = [0u8; 96];
                let name = ui::shorten(f, name, 180, &mut short);
                tr_fmt(lang, "microphone.in_use_by", name, out)
            }
        }
    }

    // ---- the question -------------------------------------------------------

    /// Shows, changes or hides the question about the microphone.
    fn check_question(&mut self, d: &Display, f: &Fonts, lang: Lang) {
        let mut path = PathText::new();
        let _ = path.write_str(self.audio.asking().unwrap_or(""));
        if path.as_str() == self.asking.as_str() {
            return;
        }
        self.asking = path;
        let show = !self.asking.as_str().is_empty();
        if show {
            println!("shell: may {} use the microphone?", file_name(self.asking.as_str()));
            self.asked_ms = syscall::uptime_ms();
            self.draw_question(d, f, lang);
        }
        let _ = d.show(&self.card, show);
        if show {
            println!(
                "shell: microphone question shown, Allow at {},{}",
                self.card_at.0 + ALLOW.x + ALLOW.w / 2,
                self.card_at.1 + ALLOW.y + ALLOW.h / 2
            );
        }
    }

    /// A button released at (x, y) on the question.
    pub fn answer(&mut self, x: i32, y: i32) {
        if self.asking.as_str().is_empty() || syscall::uptime_ms() < self.asked_ms + SETTLE_MS {
            return;
        }
        let answer = if ALLOW.contains(x, y) {
            audio::ALLOW
        } else if DENY.contains(x, y) {
            audio::DENY
        } else {
            return;
        };
        println!(
            "shell: microphone {} for {}",
            if answer == audio::ALLOW { "allowed" } else { "not allowed" },
            file_name(self.asking.as_str())
        );
        if let Err(e) = self.audio.permit(self.asking.as_str(), answer) {
            println!("shell: the answer was not taken: error {e}");
        }
    }

    fn draw_question(&mut self, d: &Display, f: &Fonts, lang: Lang) {
        let mut path = PathText::new();
        let _ = path.write_str(self.asking.as_str());
        let path = path.as_str();
        let (w, h) = (self.card.width, self.card.height);
        let mut c = Canvas::new_argb(self.card.pixels(), w, h, w as usize);
        c.clear();
        let card = Rect::new(MARGIN, MARGIN, CARD_W, CARD_H);
        c.drop_shadow(card, 12, 14, 4, color::shadow(), color::shadow_alpha());
        let (glass, round) = ui::glass_panel(&mut c, card, 12);
        let tile = Rect::new(card.x + 20, card.y + 20, 40, 40);
        c.fill_round_rect(tile, ui::icon_radius(tile.w, 10), color::brand_soft());
        icon::draw(&mut c, icons::MIC, tile.x + 9, tile.y + 9, 22, color::nav_active_text());
        let (x, wide) = (card.x + 76, CARD_W - 96);
        let mut short = [0u8; 96];
        let name = ui::shorten(&f.semibold16, shown_name(lang, path), 150, &mut short);
        let mut buf = [0u8; 192];
        let title = tr_fmt(lang, "microphone.ask", name, &mut buf);
        f.semibold16.draw(&mut c, x, card.y + 36, title, color::foreground());
        let mut short = [0u8; 256];
        let line = ui::shorten(&f.regular14, path, wide, &mut short);
        f.regular14.draw(&mut c, x, card.y + 58, line, color::muted());
        let text = tr(lang, "microphone.ask.text");
        f.regular14.draw_wrapped(&mut c, x, card.y + 86, wide, 20, text, color::foreground());
        for (r, key, kind) in [
            (DENY, "microphone.deny", ButtonKind::Secondary),
            (ALLOW, "microphone.allow", ButtonKind::Secondary),
        ] {
            ui::button(
                &mut c,
                &f.medium14,
                r,
                foddi_locale::tr_dyn(lang, key),
                kind,
                State::Normal,
            );
        }
        let _ = d.set_glass(&self.card, (glass.x, glass.y, glass.w, glass.h), round);
        let _ = d.present_all(&self.card);
    }
}
