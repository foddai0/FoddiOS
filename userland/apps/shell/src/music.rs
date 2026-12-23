//! The music player (ADR-0110): a small glass to the right of a floating
//! taskbar with the song that plays, and the panel that grows out of it,
//! with the cover, the position in the song, previous, play and next, a
//! search and the songs. A docked taskbar, or one that leaves no room next
//! to it, has a button among the system icons instead.
//!
//! `musicd` has the library and plays; this only draws what it says and
//! passes on what is clicked. Without songs in the `Music` folder, or
//! without a sound card, there is no player.

use foddi_gfx::anim::{self, Ease, Timeline};
use foddi_gfx::font::Font;
use foddi_gfx::fonts::Fonts;
use foddi_gfx::icon;
use foddi_gfx::ui::{self, State, color};
use foddi_gfx::{Canvas, Color, Rect, icons, round_rect_coverage};
use foddi_locale::{Lang, Text, tr};
use libfoddi::display::{Display, FLAG_ALPHA, FLAG_NO_FOCUS, FLAG_POPUP, LAYER_TOP, Surface};
use libfoddi::ipc;
use libfoddi::music::{self, Music};
use libfoddi::println;
use libfoddi::syscall;

use core::fmt::Write;

use crate::TIMER_MUSIC;

/// Where the buffer shared with musicd is mapped.
const BUF: u64 = 0x1a00_0000;
/// And the cover's pixels: too many for the stack.
const COVER: u64 = 0x1a10_0000;
const COVER_LEN: usize = (ART * ART) as usize;

/// Shadow margin around both glasses inside their surfaces.
pub const MARGIN: i32 = 16;
/// The small glass: as wide as it wants, and with the cover only.
const CHIP_W: i32 = 212;
const CHIP_NARROW: i32 = 170;
const CHIP_SMALL: i32 = 52;
pub const CHIP_H: i32 = 52;
const CHIP_GAP: i32 = 8;

pub const PANEL_W: i32 = 360;
const PANEL_H: i32 = 540;
const PANEL_MIN: i32 = 330;
const RADIUS: i32 = 16;
const PAD: i32 = 16;
const ART: i32 = 92;
const SEEK_Y: i32 = PAD + ART + 8;
const SEEK_H: i32 = 24;
const CTL_Y: i32 = SEEK_Y + SEEK_H + 6;
const CTL_H: i32 = 46;
const FIND_Y: i32 = CTL_Y + CTL_H + 12;
const FIND_H: i32 = 42;
const LIST_Y: i32 = FIND_Y + FIND_H + 10;
const ROW_H: i32 = 52;
const ROWS_MAX: usize = 6;

/// The position is read again this often while the panel is open, and the
/// small bars of the song that plays move this often.
const BEAT_MS: u64 = 200;
const JUST_MS: u64 = 300;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Part {
    /// The play button of the small glass.
    ChipPlay,
    /// The rest of the small glass.
    Chip,
    Seek,
    Previous,
    Play,
    Next,
    /// A song of the list, by its row.
    Song(usize),
}

struct Row {
    id: u32,
    ms: u64,
    title: Text<120>,
    artist: Text<120>,
}

impl Row {
    const NONE: Row = Row { id: 0, ms: 0, title: Text::new(), artist: Text::new() };
}

pub struct MusicUi {
    music: Music,
    now: music::State,
    title: Text<120>,
    artist: Text<120>,
    album: Text<120>,
    /// The cover of song `.0`, if it has one.
    cover: Option<(u32, bool)>,
    pixels: &'static mut [u32],
    chip: Surface,
    /// Where the small glass goes: its panel's width, 0 without room.
    chip_w: i32,
    chip_shown: bool,
    panel: Surface,
    panel_h: i32,
    pub open: bool,
    from_top: bool,
    grow: Timeline,
    /// The panel was drawn at its full size.
    grown: bool,
    dismissed_ms: u64,
    hover: Option<Part>,
    pressed: Option<Part>,
    /// The position is dragged to this many ms.
    seeking: Option<u64>,
    query: Text<48>,
    rows: [Row; ROWS_MAX],
    /// The first song shown and how many the search finds.
    first: u64,
    found: u64,
}

fn copy<const N: usize>(s: &str) -> Text<N> {
    let mut t = Text::new();
    let _ = t.write_str(s);
    t
}

impl MusicUi {
    /// Connects to musicd, which signals `bits` when something changes.
    pub fn new(d: &mut Display, bits: u64) -> Option<MusicUi> {
        let made = (|| {
            let mut music = Music::connect(crate::MUSIC, BUF)?;
            music.watch(d.notification, bits)?;
            let flags = LAYER_TOP | FLAG_ALPHA;
            let m = 2 * MARGIN;
            let chip = d.create(CHIP_W + m, CHIP_H + m, 0, 0, flags | FLAG_NO_FOCUS, "")?;
            let panel = d.create(PANEL_W + m, PANEL_H + m, 0, 0, flags | FLAG_POPUP, "")?;
            let mem = ipc::mem_create(COVER_LEN as u64 * 4)?;
            ipc::mem_map(mem, COVER)?;
            // SAFETY: just mapped there, zeroed and writable, for this many
            // pixels, and nothing else in the shell uses that range.
            let pixels = unsafe { core::slice::from_raw_parts_mut(COVER as *mut u32, COVER_LEN) };
            Ok::<_, i64>((music, chip, panel, pixels))
        })();
        let (music, chip, panel, pixels) =
            made.inspect_err(|e| println!("shell: no music player: error {e}")).ok()?;
        Some(MusicUi {
            music,
            now: music::State::default(),
            title: Text::new(),
            artist: Text::new(),
            album: Text::new(),
            cover: None,
            pixels,
            chip,
            chip_w: 0,
            chip_shown: false,
            panel,
            panel_h: PANEL_H,
            open: false,
            from_top: false,
            grow: Timeline::done(),
            grown: false,
            dismissed_ms: 0,
            hover: None,
            pressed: None,
            seeking: None,
            query: Text::new(),
            rows: [const { Row::NONE }; ROWS_MAX],
            first: 0,
            found: 0,
        })
    }

    /// There is music to play.
    pub fn any(&self) -> bool {
        self.now.songs > 0
    }

    /// The width of the small glass next to a bar that leaves `room`.
    pub fn chip_width(room: i32) -> i32 {
        let room = room - CHIP_GAP - 12;
        match room {
            CHIP_NARROW.. => room.min(CHIP_W),
            CHIP_SMALL.. => CHIP_SMALL,
            _ => 0,
        }
    }

    /// Puts both glasses in their places on `screen`: the small one after
    /// the floating bar `bar`, the panel at `end` (the right edge it may
    /// reach), between the bar and the other side of the screen.
    pub fn place(
        &mut self,
        d: &Display,
        screen: Rect,
        bar: Option<Rect>,
        end: i32,
        depth: (i32, bool),
    ) {
        let m = MARGIN;
        self.chip_w = bar.map_or(0, |b| Self::chip_width(screen.right() - b.right()));
        let mut right = end;
        if let Some(b) = bar.filter(|_| self.chip_w > 0) {
            let x = b.right() + CHIP_GAP;
            right = x + self.chip_w;
            let _ = d.move_to(&self.chip, x - m, b.y - m);
        }
        let (depth, top) = depth;
        self.from_top = top;
        self.panel_h = (screen.h - depth - 2 * 12).clamp(PANEL_MIN, PANEL_H);
        let right = right.clamp(screen.x + PANEL_W + 12, (screen.right() - 12).max(PANEL_W));
        // The surface has the panel's full height; what is above a lower
        // panel stays empty.
        let y = if top { screen.y + depth - m } else { screen.bottom() - depth - PANEL_H - m };
        let _ = d.move_to(&self.panel, right - PANEL_W - m, y);
    }

    /// The panel inside its surface, once open.
    fn whole(&self) -> Rect {
        let y = if self.from_top { 0 } else { PANEL_H - self.panel_h };
        Rect::new(MARGIN, MARGIN + y, PANEL_W, self.panel_h)
    }

    fn rows_shown(&self) -> usize {
        (((self.panel_h - LIST_Y - 8) / ROW_H).max(0) as usize).min(ROWS_MAX)
    }

    fn rect(&self, p: Part) -> Rect {
        let w = self.whole();
        let ctl = |x: i32, size: i32| {
            Rect::new(
                w.x + PANEL_W / 2 + x - size / 2,
                w.y + CTL_Y + (CTL_H - size) / 2,
                size,
                size,
            )
        };
        match p {
            Part::Chip => Rect::new(MARGIN, MARGIN, self.chip_w, CHIP_H),
            Part::ChipPlay => Rect::new(MARGIN + self.chip_w - 44, MARGIN + 8, 36, 36),
            Part::Seek => Rect::new(w.x + PAD + 42, w.y + SEEK_Y, PANEL_W - 2 * PAD - 84, SEEK_H),
            Part::Previous => ctl(-58, 38),
            Part::Play => ctl(0, CTL_H),
            Part::Next => ctl(58, 38),
            Part::Song(k) => {
                Rect::new(w.x + 10, w.y + LIST_Y + k as i32 * ROW_H, PANEL_W - 20, ROW_H - 2)
            }
        }
    }

    pub fn owns(&self, surface: u32) -> bool {
        surface == self.chip.id || surface == self.panel.id
    }

    pub fn on_panel(&self, surface: u32) -> bool {
        surface == self.panel.id
    }

    pub fn part_at(&self, surface: u32, x: i32, y: i32) -> Option<Part> {
        let hit = |p: Part| self.rect(p).contains(x, y).then_some(p);
        if surface == self.chip.id {
            if self.chip_w > CHIP_SMALL {
                return hit(Part::ChipPlay).or(hit(Part::Chip));
            }
            return hit(Part::Chip);
        }
        let songs = (0..self.rows_shown())
            .filter(|k| (*k as u64) < self.found - self.first.min(self.found))
            .map(Part::Song);
        [Part::Seek, Part::Previous, Part::Play, Part::Next].into_iter().chain(songs).find_map(hit)
    }

    // ---- what musicd says -------------------------------------------------

    /// Reads the state; returns whether music came or went (the taskbar
    /// may have to change).
    pub fn refresh(&mut self, d: &Display, f: &Fonts, lang: Lang) -> bool {
        let before = (self.any(), self.now.library);
        self.read_state();
        if self.now.library != before.1 {
            self.cover = None;
            self.load_rows();
        }
        self.load_cover();
        self.draw_all(d, f, lang);
        self.arm(d);
        self.any() != before.0
    }

    fn read_state(&mut self) {
        let Ok((now, [title, artist, album])) = self.music.state() else {
            self.now = music::State::default();
            return;
        };
        if now.song != self.now.song
            || title != self.title.as_str()
            || now.loaded != self.now.loaded
        {
            self.title = copy(title);
            self.artist = copy(artist);
            self.album = copy(album);
        }
        self.now = now;
    }

    fn load_cover(&mut self) {
        let id = self.now.song;
        if !self.now.loaded || self.cover.is_some_and(|c| c.0 == id) {
            return;
        }
        let there = match self.music.cover(id, ART as usize) {
            Ok(rgba) => {
                for (p, b) in self.pixels.iter_mut().zip(rgba.chunks_exact(4)) {
                    *p = u32::from_be_bytes([255, b[0], b[1], b[2]]);
                }
                true
            }
            Err(_) => false,
        };
        self.cover = Some((id, there));
    }

    /// Reads the songs that show, from number `first` on.
    fn load_rows(&mut self) {
        self.rows = [const { Row::NONE }; ROWS_MAX];
        let Ok((_, all, text)) =
            self.music.list(music::LIST_SONGS, self.first, self.query.as_str())
        else {
            self.found = 0;
            return;
        };
        self.found = all;
        for (row, line) in self.rows.iter_mut().zip(text.lines()) {
            let mut part = line.split('\t');
            let mut number = || part.next().and_then(|n| n.parse::<u64>().ok()).unwrap_or(0);
            (row.id, row.ms) = (number() as u32, number());
            row.title = copy(part.next().unwrap_or(""));
            row.artist = copy(part.next().unwrap_or(""));
        }
    }

    /// The next frame, or the next look at the position.
    pub fn tick(&mut self, d: &Display, f: &Fonts, lang: Lang) {
        if self.open && self.grown {
            self.read_state();
        }
        self.draw_all(d, f, lang);
        self.arm(d);
    }

    fn arm(&self, d: &Display) {
        let ms = if self.open && !self.grown {
            anim::FRAME_SMALL
        } else if self.now.playing && self.open {
            BEAT_MS
        } else if self.now.playing && self.chip_shown && anim::enabled() {
            // The small bars only.
            2 * BEAT_MS
        } else {
            return;
        };
        let _ = ipc::notify_after(d.notification, TIMER_MUSIC, ms);
    }

    // ---- input ------------------------------------------------------------

    pub fn set_open(&mut self, d: &Display, f: &Fonts, lang: Lang, open: bool) {
        if open == self.open {
            return;
        }
        self.open = open;
        (self.hover, self.pressed, self.seeking) = (None, None, None);
        if open {
            // The search starts afresh, and new files are looked for.
            self.query = Text::new();
            self.first = 0;
            let _ = self.music.control(music::CONTROL_RESCAN, 0);
            self.read_state();
            self.load_rows();
            self.load_cover();
            self.grow = Timeline::new(syscall::uptime_ms(), anim::MEDIUM, Ease::Decelerate);
            self.draw_all(d, f, lang);
            self.arm(d);
            println!("shell: music player open, {} songs", self.found);
        }
        let _ = d.show(&self.panel, open);
        if !open {
            self.draw_chip(d, f, lang);
        }
    }

    /// The display server hid the panel after a click outside it.
    pub fn dismissed(&mut self) {
        self.open = false;
        self.seeking = None;
        self.dismissed_ms = syscall::uptime_ms();
    }

    pub fn just_dismissed(&self) -> bool {
        self.dismissed_ms != 0 && syscall::uptime_ms() - self.dismissed_ms < JUST_MS
    }

    pub fn moved(&mut self, d: &Display, f: &Fonts, lang: Lang, part: Option<Part>, x: i32) {
        if self.seeking.is_some() {
            self.seeking = Some(self.seek_at(x));
        } else if core::mem::replace(&mut self.hover, part) == part {
            return;
        }
        self.draw_all(d, f, lang);
    }

    fn seek_at(&self, x: i32) -> u64 {
        let r = self.rect(Part::Seek);
        (x - r.x).clamp(0, r.w) as u64 * self.now.length_ms / r.w as u64
    }

    pub fn press(&mut self, part: Option<Part>, x: i32) {
        self.pressed = part;
        if part == Some(Part::Seek) && self.now.loaded {
            self.seeking = Some(self.seek_at(x));
        }
    }

    /// The button went up over `part`. Returns true when the small glass
    /// was clicked, which opens or closes the panel.
    pub fn release(&mut self, part: Option<Part>) -> bool {
        if let Some(ms) = self.seeking.take() {
            self.pressed = None;
            println!("shell: music goes to {} s", ms / 1000);
            self.control(music::CONTROL_SEEK, ms);
            return false;
        }
        let Some(p) = self.pressed.take().filter(|p| Some(*p) == part) else { return false };
        match p {
            Part::Chip => return true,
            Part::ChipPlay | Part::Play => {
                println!("shell: music {}", if self.now.playing { "paused" } else { "plays" });
                self.control(music::CONTROL_TOGGLE, 0);
            }
            Part::Previous => self.control(music::CONTROL_PREVIOUS, 0),
            Part::Next => self.control(music::CONTROL_NEXT, 0),
            Part::Song(k) => self.play_row(k),
            Part::Seek => {}
        }
        false
    }

    /// Row `k` was chosen: plays it, and then the others found.
    fn play_row(&mut self, k: usize) {
        let row = &self.rows[k];
        if row.title.as_str().is_empty() {
            return;
        }
        println!("shell: music, song {} of the list", self.first + k as u64 + 1);
        if let Err(e) = self.music.play_song(row.id, self.query.as_str()) {
            println!("shell: the song does not play: error {e}");
        }
    }

    fn control(&mut self, what: u64, value: u64) {
        if let Err(e) = self.music.control(what, value) {
            println!("shell: the music service answers with error {e}");
        }
    }

    /// The wheel over the list.
    pub fn wheel(&mut self, d: &Display, f: &Fonts, lang: Lang, steps: i32) {
        let last = self.found.saturating_sub(self.rows_shown() as u64);
        let to = self.first.saturating_add_signed(steps as i64).min(last);
        if to != self.first {
            self.first = to;
            self.load_rows();
            self.draw_all(d, f, lang);
        }
    }

    /// A character typed with the panel open, or `None` for backspace:
    /// the search.
    pub fn typed(&mut self, d: &Display, f: &Fonts, lang: Lang, ch: Option<char>) {
        match ch {
            Some(c) => {
                let _ = self.query.write_char(c);
            }
            None => self.query.pop(),
        }
        self.first = 0;
        self.load_rows();
        println!("shell: music search finds {}", self.found);
        self.draw_all(d, f, lang);
    }

    /// Enter: the first song found.
    pub fn enter(&mut self) {
        self.play_row(0);
    }

    // ---- drawing ----------------------------------------------------------

    fn state(&self, p: Part) -> State {
        match (self.hover == Some(p), self.pressed == Some(p)) {
            (true, true) => State::Pressed,
            (true, false) => State::Hover,
            _ => State::Normal,
        }
    }

    pub fn draw_all(&mut self, d: &Display, f: &Fonts, lang: Lang) {
        self.draw_chip(d, f, lang);
        if self.open {
            self.draw_panel(d, f, lang);
        }
    }

    fn draw_chip(&mut self, d: &Display, f: &Fonts, lang: Lang) {
        let show = self.any() && self.chip_w > 0;
        if show {
            let r = self.rect(Part::Chip);
            let play = self.rect(Part::ChipPlay);
            let play_state = self.state(Part::ChipPlay);
            let over = self.open || self.hover == Some(Part::Chip);
            let art = self.art();
            let (w, h) = (self.chip.width, self.chip.height);
            let mut c = Canvas::new_argb(self.chip.pixels(), w, h, w as usize);
            c.clear();
            // The same glass as the taskbar's.
            let round = foddi_gfx::theme::Taskbar::FLOAT_RADIUS;
            c.drop_shadow(r, round, 8, 2, color::shadow(), color::shadow_alpha() / 3);
            let alpha = color::taskbar_alpha() * 58 / 100;
            c.fill_round_rect_alpha(r, round, color::taskbar(), alpha);
            if over {
                c.fill_round_rect_alpha(r, round, color::foreground(), 14);
            }
            let cover = Rect::new(r.x + 8, r.y + 8, 36, 36);
            draw_art(&mut c, cover, 10, art, self.pixels);
            if r.w > CHIP_SMALL {
                let x = cover.right() + 10;
                let wide = play.x - 6 - x;
                let (title, artist) = if self.now.loaded {
                    (self.title.as_str(), self.artist.as_str())
                } else {
                    (tr(lang, "music.title"), tr(lang, "music.start"))
                };
                let one = artist.is_empty();
                let line = fit(&f.medium14, title, wide);
                f.medium14.draw(
                    &mut c,
                    x,
                    r.y + if one { 31 } else { 23 },
                    line.as_str(),
                    color::foreground(),
                );
                let line = fit(&f.regular14, artist, wide);
                f.regular14.draw(&mut c, x, r.y + 40, line.as_str(), color::muted());
                pane(&mut c, play, 10, play_state, false);
                let hover = play_state != State::Normal;
                if self.now.playing && !hover {
                    bars(&mut c, centred(play, 18), color::primary_hover());
                } else {
                    let g = if self.now.playing { Glyph::Pause } else { Glyph::Play };
                    glyph(&mut c, centred(play, 18), g, color::foreground());
                }
            } else if self.now.playing {
                // Only the cover: the bars go over it.
                c.fill_round_rect_alpha(cover, 10, Color::hex(0x000000), 90);
                bars(&mut c, centred(cover, 18), Color::hex(0xffffff));
            }
            let _ = d.set_glass(&self.chip, (r.x, r.y, r.w, r.h), round);
            let _ = d.present_all(&self.chip);
        }
        if show != self.chip_shown {
            self.chip_shown = show;
            let _ = d.show(&self.chip, show);
            if show {
                println!("shell: music player next to the taskbar, {} px wide", self.chip_w);
            }
        }
    }

    /// The song whose cover shows, and whether its picture is there.
    fn art(&self) -> Option<(u32, bool)> {
        self.now.loaded.then(|| {
            let there = self.cover.is_some_and(|c| c == (self.now.song, true));
            (seed(self.album.as_str(), self.artist.as_str(), self.title.as_str()), there)
        })
    }

    fn draw_panel(&mut self, d: &Display, f: &Fonts, lang: Lang) {
        let now = syscall::uptime_ms();
        let t = self.grow.at(now);
        self.grown = self.grow.finished(now);
        let whole = self.whole();
        let art = self.art();
        let parts = [Part::Previous, Part::Play, Part::Next];
        let states = parts.map(|p| self.state(p));
        let rects = parts.map(|p| self.rect(p));
        let seek = self.rect(Part::Seek);
        let seek_hot = self.seeking.is_some() || self.hover == Some(Part::Seek);
        let shown = self.rows_shown();
        let row_state: [State; ROWS_MAX] = core::array::from_fn(|k| self.state(Part::Song(k)));
        let row_rect: [Rect; ROWS_MAX] = core::array::from_fn(|k| self.rect(Part::Song(k)));
        let (w, h) = (self.panel.width, self.panel.height);
        let mut c = Canvas::new_argb(self.panel.pixels(), w, h, w as usize);
        c.clear();
        // It grows out of the bar like the quick panel.
        let part = anim::lerp(whole.h * 2 / 5, whole.h, t);
        let top = if self.from_top { whole.y } else { whole.bottom() - part };
        let panel = Rect::new(whole.x, top, PANEL_W, part);
        c.drop_shadow(panel, RADIUS, 14, 4, color::shadow(), color::shadow_alpha() * 14 / 15);
        let (glass, round) = ui::glass_panel(&mut c, panel, RADIUS);
        let old = c.set_clip(glass);

        let cover = Rect::new(whole.x + PAD, whole.y + PAD, ART, ART);
        draw_art(&mut c, cover, 14, art, self.pixels);
        let x = cover.right() + 14;
        let wide = whole.right() - PAD - x;
        if self.now.loaded {
            let mut y = cover.y + 30;
            let texts = [
                (&f.semibold18, self.title.as_str(), color::foreground()),
                (&f.regular14, self.artist.as_str(), color::foreground()),
                (&f.regular14, self.album.as_str(), color::muted()),
            ];
            for (font, text, ink) in texts {
                if !text.is_empty() {
                    font.draw(&mut c, x, y, fit(font, text, wide).as_str(), ink);
                    y += 23;
                }
            }
        } else {
            let y = cover.y + 40;
            f.semibold18.draw(&mut c, x, y, tr(lang, "music.title"), color::foreground());
            f.regular14.draw(&mut c, x, y + 23, tr(lang, "music.choose"), color::muted());
        }

        // The position: the time played, the track, the length.
        let length = if self.now.loaded { self.now.length_ms } else { 0 };
        let at = self.seeking.unwrap_or(self.now.position_ms).min(length);
        let times = [minutes(at), minutes(length)];
        let ink = color::muted();
        f.regular14.draw_centered_v(&mut c, whole.x + PAD, seek.y, seek.h, times[0].as_str(), ink);
        let tw = f.regular14.width(times[1].as_str());
        let tx = whole.right() - PAD - tw;
        f.regular14.draw_centered_v(&mut c, tx, seek.y, seek.h, times[1].as_str(), ink);
        let track = Rect::new(seek.x, seek.y + seek.h / 2 - 3, seek.w, 6);
        c.fill_round_rect_alpha(track, 3, color::foreground(), 36);
        let done = (at * track.w as u64 / length.max(1)) as i32;
        if done > 0 {
            c.fill_round_rect(Rect::new(track.x, track.y, done.max(6), 6), 3, color::primary());
        }
        if seek_hot && length > 0 {
            c.fill_circle(track.x + done, track.y + 3, 7, color::primary_hover());
        }

        let play = if self.now.playing { Glyph::Pause } else { Glyph::Play };
        for (k, g) in [Glyph::Previous, play, Glyph::Next].into_iter().enumerate() {
            let (r, state) = (rects[k], states[k]);
            let ink = if k == 1 {
                let fill =
                    if state == State::Normal { color::primary() } else { color::primary_hover() };
                let r = if state == State::Pressed { r.inset(1) } else { r };
                c.fill_round_rect(r, 15, fill);
                color::on_primary()
            } else {
                pane(&mut c, r, 11, state, false);
                color::foreground()
            };
            glyph(&mut c, centred(r, if k == 1 { 22 } else { 20 }), g, ink);
        }

        let find = Rect::new(whole.x + PAD, whole.y + FIND_Y, PANEL_W - 2 * PAD, FIND_H);
        c.fill_round_rect_alpha(find, 13, color::foreground(), 20);
        icon::draw(&mut c, icons::SEARCH, find.x + 13, find.y + 12, 18, color::muted());
        let (text, ink) = match self.query.as_str() {
            "" => (tr(lang, "music.search"), color::muted()),
            q => (q, color::foreground()),
        };
        let end = f.regular14.draw_centered_v(&mut c, find.x + 42, find.y, find.h, text, ink);
        let caret = if self.query.as_str().is_empty() { find.x + 40 } else { end + 1 };
        c.fill_rect(Rect::new(caret, find.y + 13, 1, 16), color::foreground());

        if self.found == 0 {
            let y = whole.y + LIST_Y + 24;
            f.regular14.draw(&mut c, whole.x + PAD + 4, y, tr(lang, "music.none"), color::muted());
        }
        for (k, row) in self.rows.iter().enumerate().take(shown) {
            if row.title.as_str().is_empty() {
                break;
            }
            let (r, state) = (row_rect[k], row_state[k]);
            let on = self.now.loaded && row.id == self.now.song;
            if on {
                c.fill_round_rect_alpha(r, 12, color::primary(), 52);
            }
            pane(&mut c, r, 12, state, false);
            let tile = Rect::new(r.x + 8, r.y + 6, 38, 38);
            // The songs of one artist look alike.
            let s = seed("", row.artist.as_str(), row.title.as_str());
            draw_art(&mut c, tile, 10, Some((s, false)), &[]);
            let length = minutes(row.ms);
            let lw = f.regular14.width(length.as_str());
            if on && self.now.playing {
                bars(&mut c, Rect::new(r.right() - 32, r.y + 16, 18, 18), color::primary_hover());
            } else {
                let lx = r.right() - 10 - lw;
                f.regular14.draw_centered_v(&mut c, lx, r.y, r.h, length.as_str(), color::muted());
            }
            let x = tile.right() + 12;
            let wide = r.right() - 20 - lw.max(24) - x;
            let one = row.artist.as_str().is_empty();
            let line = fit(&f.medium14, row.title.as_str(), wide);
            f.medium14.draw(
                &mut c,
                x,
                r.y + if one { 30 } else { 22 },
                line.as_str(),
                color::foreground(),
            );
            let line = fit(&f.regular14, row.artist.as_str(), wide);
            f.regular14.draw(&mut c, x, r.y + 40, line.as_str(), color::muted());
        }
        // Where in the list this is.
        let (all, first) = (self.found as i32, self.first as i32);
        if all > shown as i32 && shown > 0 {
            let room = shown as i32 * ROW_H - 4;
            let len = (room * shown as i32 / all).max(20);
            let y = whole.y + LIST_Y + (room - len) * first / (all - shown as i32);
            let bar = Rect::new(whole.right() - 7, y, 3, len);
            c.fill_round_rect_alpha(bar, 1, color::foreground(), 60);
        }

        c.set_clip(old);
        c.fade((80 + t.clamp(0, anim::ONE) * 175 / anim::ONE) as u32);
        let _ = d.set_glass(&self.panel, (glass.x, glass.y, glass.w, glass.h), round);
        let _ = d.present_all(&self.panel);
    }
}

/// `text`, cut at its end to `wide` px.
fn fit(font: &Font, text: &str, wide: i32) -> Text<124> {
    if font.width(text) <= wide {
        return copy(text);
    }
    let room = wide - font.width("...");
    let ends = text.char_indices().map(|(i, _)| i).take_while(|i| font.width(&text[..*i]) <= room);
    let mut t = copy(text[..ends.last().unwrap_or(0)].trim_end());
    let _ = t.write_str("...");
    t
}

fn centred(r: Rect, size: i32) -> Rect {
    Rect::new(r.x + (r.w - size) / 2, r.y + (r.h - size) / 2, size, size)
}

/// `3:07`.
fn minutes(ms: u64) -> Text<12> {
    let mut t = Text::new();
    let _ = write!(t, "{}:{:02}", ms / 60_000, ms / 1000 % 60);
    t
}

fn pane(c: &mut Canvas, r: Rect, radius: i32, state: State, shown: bool) {
    let alpha = match state {
        State::Pressed => 36,
        State::Hover => 24,
        _ if shown => 16,
        _ => return,
    };
    c.fill_round_rect_alpha(r, radius, color::foreground(), alpha);
}

/// The small bars that move while music plays (they stand still with the
/// animations off).
fn bars(c: &mut Canvas, r: Rect, ink: Color) {
    let t = if anim::enabled() { (syscall::uptime_ms() / BEAT_MS) as i32 } else { 0 };
    for k in 0..4 {
        // Heights that look uneven, without repeating soon.
        let v = (t * (k + 3) * 5 + k * k * 7 + (t / 3) * (7 - k)) % 11;
        let h = 5 + v;
        c.fill_round_rect(Rect::new(r.x + k * 5, r.y + (r.h - h) / 2, 3, h), 1, ink);
    }
}

#[derive(Clone, Copy)]
enum Glyph {
    Play,
    Pause,
    Previous,
    Next,
}

/// The signs of the player's buttons, filled, in a square of 24 units.
fn glyph(c: &mut Canvas, r: Rect, g: Glyph, ink: Color) {
    let inside = |x: i32, y: i32| -> bool {
        // In quarters of a unit, from the centre.
        let (x, y) = (x - 48, y - 48);
        let (ay, bar) = (y.abs(), |from: i32, to: i32| (from..to).contains(&x) && y.abs() < 28);
        match g {
            Glyph::Play => (-20..28).contains(&x) && ay * 48 < (28 - x) * 30,
            Glyph::Pause => bar(-22, -8) || bar(8, 22),
            Glyph::Next => bar(16, 24) || ((-24..14).contains(&x) && ay * 38 < (14 - x) * 28),
            Glyph::Previous => bar(-24, -16) || ((-14..24).contains(&x) && ay * 38 < (x + 14) * 28),
        }
    };
    for y in 0..r.h {
        for x in 0..r.w {
            // Four samples each way for smooth edges.
            let mut n = 0;
            for s in 0..16 {
                let u = |v: i32, s: i32| (v * 8 + 2 * s + 1) * 96 / (8 * r.w);
                n += inside(u(x, s % 4), u(y, s / 4)) as u32;
            }
            if n > 0 {
                c.blend(r.x + x, r.y + y, ink, n * 255 / 16);
            }
        }
    }
}

/// A number that stands for an album (or an artist, or a title), for the
/// colours of its cover.
fn seed(album: &str, artist: &str, title: &str) -> u32 {
    let name = [album, artist, title].into_iter().find(|s| !s.is_empty()).unwrap_or("");
    name.bytes().fold(0x811c_9dc5, |h, b| (h ^ b as u32).wrapping_mul(0x0100_0193))
}

/// A cover: the picture, or one made of the song's seed: two colours of a
/// quiet palette, a disc of light and waves.
fn draw_art(c: &mut Canvas, r: Rect, radius: i32, art: Option<(u32, bool)>, pixels: &[u32]) {
    let Some((seed, picture)) = art else {
        ui::soft_tile(c, r, radius);
        let s = r.w / 2;
        let at = centred(r, s);
        icon::draw(c, icons::MUSIC, at.x, at.y, s, color::nav_active_text());
        return;
    };
    const PAIRS: [(u32, u32); 8] = [
        (0x1c2f6b, 0x36b7d6),
        (0x3a1f5c, 0xf0a36b),
        (0x0c1638, 0x4fb8e0),
        (0x7a3b2e, 0xefc08a),
        (0x4a69a8, 0xc4d6f5),
        (0x1f4a3d, 0x7cc49a),
        (0x1d2b58, 0x8f9ff0),
        (0x104a5a, 0x8fdcb8),
    ];
    let seed = seed ^ seed >> 15;
    let (dark, light) = PAIRS[(seed % 8) as usize];
    let (dark, light) = (Color::hex(dark), Color::hex(light));
    let lit = Color::hex(0xffffff).over(light, 110);
    // The disc's centre and radius, in 1/64 of the side.
    let (dx, dy) = (16 + (seed >> 4 & 31) as i32, 14 + (seed >> 9 & 15) as i32);
    let disc = 7 + (seed >> 14 & 7) as i32;
    let wave = 34 + (seed >> 18 & 15) as i32;
    let area = r.intersect(&c.clip());
    for y in area.y..area.bottom() {
        for x in area.x..area.right() {
            let cov = round_rect_coverage(&r, radius, x, y);
            if cov == 0 {
                continue;
            }
            if picture {
                // The picture has the size of the large cover.
                let (px, py) = ((x - r.x) * ART / r.w, (y - r.y) * ART / r.h);
                let p = pixels.get((py * ART + px) as usize).copied().unwrap_or(0);
                c.blend(x, y, Color::hex(p & 0xff_ffff), cov);
                continue;
            }
            // Sixteenths of 1/64, for soft edges.
            let (u, v) = ((x - r.x) * 1024 / r.w, (y - r.y) * 1024 / r.h);
            let mut col = light.over(dark, ((u + 3 * v) / 16).clamp(0, 255) as u32);
            let (a, b) = (u - dx * 16, v - dy * 16);
            let near = disc * disc * 256 - a * a - b * b;
            if near > 0 {
                col = lit.over(col, (near * 8 / (disc * 16)).clamp(0, 255) as u32);
            }
            // A slow wave, darker below it: a parabola each half period.
            let phase = (u + (seed >> 22 & 511) as i32) % 1024;
            let half = phase % 512;
            let bend = half * (512 - half) / 1024 * if phase < 512 { 1 } else { -1 };
            let below = v - wave * 16 - bend;
            if below > 0 {
                col = dark.over(col, (below * 6).clamp(0, 120) as u32);
            }
            c.blend(x, y, col, cov);
        }
    }
}
