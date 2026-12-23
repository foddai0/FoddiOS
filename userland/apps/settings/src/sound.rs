//! System > Sound (ADR-0090): the volume, which output and input the
//! computer uses, and which programs may use the microphone. `audiod`
//! holds all of it and signals every change, so the page also follows the
//! taskbar's volume and headphones that are plugged in while it is open.

use core::fmt::Write;

use foddi_gfx::ui::{self, ButtonKind, State, color};
use foddi_gfx::{Canvas, Rect, icon, icons};
use foddi_locale::{Text, tr, tr_dyn};
use foddi_sound::settings::{MAX_PATH, MAX_PROGRAMS, file_name};
use libfoddi::audio::{self, Audio, PortInfo, Sound};
use libfoddi::ipc::Handle;
use libfoddi::println;

use crate::{CONTENT_W, CONTENT_X, SOUND_CHANGED, Settings, Target};

/// audiod's endpoint, with the badge that may change its settings.
const AUDIO: Handle = 15;
/// Where the buffer shared with audiod is mapped.
const BUF: u64 = 0x2500_0000;

const VOLUME: Rect = Rect::new(CONTENT_X, 80, CONTENT_W, 72);
const MUTE: Rect = Rect::new(CONTENT_X + 16, 80 + 18, 36, 36);
const TEST_W: i32 = 108;
const TEST: Rect = Rect::new(CONTENT_X + CONTENT_W - 20 - TEST_W, 80 + 19, TEST_W, 34);
const PERCENT_W: i32 = 52;
const SLIDER: Rect =
    Rect::new(CONTENT_X + 62, 80 + 18, CONTENT_W - 62 - 20 - TEST_W - 12 - PERCENT_W, 36);

/// The two columns, outputs and inputs: "Automatic", then the ports.
const PORTS_Y: i32 = 164;
const PORTS_H: i32 = 224;
const PORT_ROW_H: i32 = 25;
/// Ports shown in a column.
const PORTS: usize = 6;

const MICROPHONE: Rect = Rect::new(CONTENT_X, 400, CONTENT_W, 206);
const MICROPHONE_ROW: Rect = Rect::new(CONTENT_X, 400, CONTENT_W, 64);
const PROGRAM_ROW_H: i32 = 33;
/// Programs shown at once; the wheel scrolls through the others.
const SHOWN: usize = 4;

/// The sample sound: two short notes.
const NOTES: [f64; 2] = [660.0, 880.0];
const NOTE_FRAMES: usize = audio::RATE as usize / 4;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Part {
    Mute,
    Volume,
    Test,
    /// Row `n` of the outputs or the inputs; 0 is "Automatic".
    Output(usize),
    Input(usize),
    /// The switch for the microphone as a whole.
    Microphone,
    /// Program `n` of the list: its switch, and the button that forgets
    /// the answer.
    Program(usize),
    Forget(usize),
}

type Ports = [Option<PortInfo>; PORTS];

pub struct Page {
    /// `None` before the page was opened, and without a sound card.
    audio: Option<Audio>,
    watching: bool,
    now: Sound,
    outputs: Ports,
    inputs: Ports,
    programs: [(Text<MAX_PATH>, bool); MAX_PROGRAMS],
    count: usize,
    scroll: usize,
    pub dragging: bool,
}

/// The column of the outputs (0) or the inputs (1).
fn column(i: i32) -> Rect {
    let w = (CONTENT_W - 12) / 2;
    Rect::new(CONTENT_X + i * (w + 12), PORTS_Y, w, PORTS_H)
}

fn port_row(col: i32, row: usize) -> Rect {
    let c = column(col);
    Rect::new(c.x + 10, c.y + 42 + row as i32 * PORT_ROW_H, c.w - 20, PORT_ROW_H)
}

fn program_row(i: usize) -> Rect {
    let y = MICROPHONE_ROW.bottom() + 4 + i as i32 * PROGRAM_ROW_H;
    Rect::new(CONTENT_X + 20, y, CONTENT_W - 40, PROGRAM_ROW_H)
}

fn forget_button(i: usize) -> Rect {
    let r = program_row(i);
    Rect::new(r.right() - 28, r.y + 3, 28, 28)
}

fn program_switch(i: usize) -> (i32, i32) {
    let r = program_row(i);
    (forget_button(i).x - 12 - ui::TOGGLE_W, r.y + (r.h - ui::TOGGLE_H) / 2)
}

/// The ports of one direction, those with something plugged in first.
fn read_ports(audio: &mut Audio, direction: u64) -> Ports {
    let mut all = [None; 16];
    let mut n = 0;
    while n < all.len()
        && let Ok(Some(p)) = audio.port(n, direction)
    {
        all[n] = Some(p);
        n += 1;
    }
    let all = &all[..n];
    let plugged = all.iter().flatten().filter(|p| !p.empty);
    let mut order = plugged.chain(all.iter().flatten().filter(|p| p.empty)).copied();
    core::array::from_fn(|_| order.next())
}

impl Page {
    pub fn new() -> Page {
        Page {
            audio: None,
            watching: false,
            now: Sound::default(),
            outputs: [None; PORTS],
            inputs: [None; PORTS],
            programs: core::array::from_fn(|_| (Text::new(), false)),
            count: 0,
            scroll: 0,
            dragging: false,
        }
    }

    /// The page opens: connects to audiod the first time.
    pub fn open(&mut self) {
        if self.audio.is_none() {
            self.audio = Audio::connect(AUDIO, BUF)
                .inspect_err(|e| println!("settings: sound: no sound card (error {e})"))
                .ok();
        }
        self.scroll = 0;
        self.reload();
        if self.audio.is_some() {
            println!(
                "settings: sound: volume {}{}, {} output(s), {} input(s), {} program(s)",
                self.now.volume,
                if self.now.muted { " (muted)" } else { "" },
                self.outputs.iter().flatten().count(),
                self.inputs.iter().flatten().count(),
                self.count
            );
        }
    }

    /// Asks audiod, once, to signal its changes on `notification`.
    pub fn follow(&mut self, notification: Handle) {
        if let Some(a) = self.audio.as_mut().filter(|_| !self.watching) {
            self.watching = true;
            if let Err(e) = a.watch(notification, SOUND_CHANGED) {
                println!("settings: sound: changes are not followed: error {e}");
            }
        }
    }

    pub fn reload(&mut self) {
        let Some(a) = self.audio.as_mut() else { return };
        self.now = a.sound().unwrap_or(self.now);
        self.outputs = read_ports(a, audio::PLAYBACK);
        self.inputs = read_ports(a, audio::CAPTURE);
        self.count = 0;
        while self.count < MAX_PROGRAMS
            && let Ok((path, allowed)) = a.answer(self.count)
            && !path.is_empty()
        {
            let mut text = Text::new();
            let _ = text.write_str(path);
            self.programs[self.count] = (text, allowed);
            self.count += 1;
        }
        self.scroll = self.scroll.min(self.count.saturating_sub(SHOWN));
    }

    fn set(&mut self, what: u64, value: u64) {
        if let Some(a) = self.audio.as_mut()
            && let Err(e) = a.set(what, value)
        {
            println!("settings: sound: not changed: error {e}");
        }
    }

    /// Sets the volume; a volume above 0 also ends the mute.
    fn set_volume(&mut self, volume: i32) -> bool {
        let volume = volume.clamp(0, 100) as u8;
        let unmute = self.now.muted && volume > 0;
        if volume == self.now.volume && !unmute {
            return false;
        }
        self.set(audio::SET_VOLUME, volume as u64);
        if unmute {
            self.set(audio::SET_MUTED, 0);
        }
        (self.now.volume, self.now.muted) = (volume, self.now.muted && !unmute);
        true
    }

    /// The pointer moved to `x` with the slider's knob held; returns
    /// whether the page has to be drawn again.
    pub fn drag_to(&mut self, x: i32) -> bool {
        self.set_volume(ui::slider_value(SLIDER, x))
    }

    pub fn end_drag(&mut self) -> bool {
        if self.dragging {
            println!("settings: sound: volume {}", self.now.volume);
        }
        core::mem::take(&mut self.dragging)
    }

    /// The wheel: over the volume, 5 a step (up is louder); over the
    /// programs, through the list.
    pub fn wheel(&mut self, x: i32, y: i32, steps: i32) -> bool {
        if VOLUME.contains(x, y) {
            return self.set_volume(self.now.volume as i32 - 5 * steps);
        }
        if !MICROPHONE.contains(x, y) {
            return false;
        }
        let max = self.count.saturating_sub(SHOWN) as i32;
        let to = (self.scroll as i32 + steps).clamp(0, max) as usize;
        core::mem::replace(&mut self.scroll, to) != to
    }

    pub fn click(&mut self, part: Part) {
        match part {
            Part::Volume => {}
            Part::Mute => {
                let mute = !self.now.muted;
                println!("settings: sound: {}", if mute { "muted" } else { "on" });
                self.set(audio::SET_MUTED, mute as u64);
            }
            Part::Test => {
                if let Err(e) = self.play_sample() {
                    println!("settings: sound: cannot play the sample: error {e}");
                }
                return;
            }
            Part::Output(row) | Part::Input(row) => {
                let (ports, what, name) = match part {
                    Part::Output(_) => (&self.outputs, audio::SET_OUTPUT, "output"),
                    _ => (&self.inputs, audio::SET_INPUT, "input"),
                };
                let id = match row.checked_sub(1) {
                    None => 0,
                    Some(i) => match ports.get(i) {
                        Some(Some(p)) => p.id,
                        _ => return,
                    },
                };
                println!("settings: sound: {name} {id}");
                self.set(what, id as u64);
            }
            Part::Microphone => {
                let on = !self.now.microphone;
                println!("settings: sound: microphone {}", if on { "on" } else { "off" });
                self.set(audio::SET_MICROPHONE, on as u64);
            }
            Part::Program(i) | Part::Forget(i) => {
                let Some((path, allowed)) = self.programs[..self.count].get(i) else { return };
                let (answer, what) = match (part, allowed) {
                    (Part::Forget(_), _) => (audio::FORGET, "forgotten"),
                    (_, true) => (audio::DENY, "not allowed"),
                    (_, false) => (audio::ALLOW, "allowed"),
                };
                println!("settings: sound: microphone {what} for {}", file_name(path.as_str()));
                if let Some(a) = self.audio.as_mut()
                    && let Err(e) = a.permit(path.as_str(), answer)
                {
                    println!("settings: sound: not changed: error {e}");
                }
            }
        }
        self.reload();
    }

    /// Plays two short notes at the current volume. They fit in the
    /// stream's queue, so nothing has to wait for them.
    fn play_sample(&mut self) -> Result<(), i64> {
        let Some(a) = self.audio.as_mut() else { return Ok(()) };
        const { assert!(NOTES.len() * NOTE_FRAMES * audio::FRAME <= audio::STREAM_QUEUE) };
        let stream = a.open(audio::PLAYBACK)?;
        let mut part = [0u8; 256 * audio::FRAME];
        let mut result = Ok(());
        'play: for hz in NOTES {
            let mut at = 0;
            while at < NOTE_FRAMES {
                let n = (NOTE_FRAMES - at).min(256);
                for (i, frame) in part.chunks_exact_mut(audio::FRAME).take(n).enumerate() {
                    let t = (at + i) as f64;
                    let turn = core::f64::consts::TAU * hz * t / audio::RATE as f64;
                    // Fades in for 5 ms and then slowly out, without a click.
                    let fade = (t / 240.0).min(1.0) * (1.0 - t / NOTE_FRAMES as f64);
                    let v = (foddi_math::sin(turn) * fade * 12_000.0) as i16;
                    frame[..2].copy_from_slice(&v.to_le_bytes());
                    frame[2..].copy_from_slice(&v.to_le_bytes());
                }
                if let Err(e) = a.write(stream, &part[..n * audio::FRAME]) {
                    result = Err(e);
                    break 'play;
                }
                at += n;
            }
        }
        // What is queued still plays.
        a.close(stream, false)?;
        println!("settings: sound: sample played");
        result
    }
}

impl Settings<'_> {
    pub fn sound_target(&self, x: i32, y: i32) -> Option<Target> {
        if self.crumb_rect().contains(x, y) {
            return Some(Target::Crumb);
        }
        let page = &self.sound;
        page.audio.as_ref()?;
        let part = if MUTE.contains(x, y) {
            Part::Mute
        } else if SLIDER.contains(x, y) {
            Part::Volume
        } else if TEST.contains(x, y) {
            Part::Test
        } else if MICROPHONE_ROW.contains(x, y) {
            Part::Microphone
        } else if let Some(i) = (0..SHOWN).find(|&i| program_row(i).contains(x, y)) {
            let n = i + page.scroll;
            if n >= page.count {
                return None;
            }
            if forget_button(i).contains(x, y) { Part::Forget(n) } else { Part::Program(n) }
        } else {
            let (col, ports, make) = if x < column(1).x {
                (0, &page.outputs, Part::Output as fn(usize) -> Part)
            } else {
                (1, &page.inputs, Part::Input as fn(usize) -> Part)
            };
            let rows = 1 + ports.iter().flatten().count();
            let row = (0..rows).find(|&r| port_row(col, r).contains(x, y))?;
            if rows == 1 {
                return None;
            }
            make(row)
        };
        Some(Target::Sound(part))
    }

    pub fn draw_sound(&self, c: &mut Canvas) {
        let (f, l) = (self.f, self.lang);
        self.crumb_title(c, tr(l, "settings.sound"));
        let page = &self.sound;
        if page.audio.is_none() {
            let r = Rect::new(CONTENT_X, 80, CONTENT_W, 76);
            let (title, desc) = (tr(l, "sound.none"), tr(l, "sound.none.desc"));
            return self.head(c, r, icons::VOLUME_X, title, desc);
        }
        let look = |p| self.state(Target::Sound(p));

        // The volume.
        Self::card(c, VOLUME, State::Normal);
        if look(Part::Mute) != State::Normal {
            c.fill_round_rect(MUTE, 8, color::nav_hover());
        }
        let glyph = match (page.now.muted, page.now.volume) {
            (true, _) | (_, 0) => icons::VOLUME_X,
            (_, 1..=49) => icons::VOLUME_1,
            _ => icons::VOLUME_2,
        };
        icon::draw(c, glyph, MUTE.x + 8, MUTE.y + 8, 20, color::foreground());
        let state = if page.dragging { State::Pressed } else { look(Part::Volume) };
        ui::slider(c, SLIDER, page.now.volume as i32, page.now.muted, state);
        let mut percent = Text::<8>::new();
        let _ = write!(percent, "{}%", page.now.volume);
        let x = SLIDER.right() + PERCENT_W - f.medium14.width(percent.as_str());
        let (text, y, h) = (percent.as_str(), SLIDER.y, SLIDER.h);
        f.medium14.draw_centered_v(c, x, y, h, text, color::foreground());
        let label = tr(l, "sound.test");
        ui::button(c, &f.medium14, TEST, label, ButtonKind::Secondary, look(Part::Test));

        // The outputs and the inputs.
        let columns = [
            ("sound.output", "sound.output.none", &page.outputs, page.now.output),
            ("sound.input", "sound.input.none", &page.inputs, page.now.input),
        ];
        for (col, (title, none, ports, chosen)) in columns.into_iter().enumerate() {
            let r = column(col as i32);
            Self::card(c, r, State::Normal);
            f.medium14.draw(c, r.x + 20, r.y + 28, tr_dyn(l, title), color::foreground());
            if ports[0].is_none() {
                f.regular14.draw(c, r.x + 20, r.y + 58, tr_dyn(l, none), color::muted());
                continue;
            }
            // A chosen port that this computer does not have (any more)
            // means the same as "Automatic".
            let chosen = ports.iter().flatten().any(|p| p.id == chosen).then_some(chosen);
            self.draw_port(c, col as i32, 0, tr(l, "sound.automatic"), "", chosen.is_none());
            for (i, p) in ports.iter().flatten().enumerate() {
                let mut key = Text::<20>::new();
                let _ = write!(key, "sound.port.{}", p.kind);
                let mut name = Text::<64>::new();
                let _ = name.write_str(tr_dyn(l, key.as_str()));
                // The second of a kind gets a number.
                let same = ports[..i].iter().flatten().filter(|o| o.kind == p.kind).count();
                if same > 0 {
                    let _ = write!(name, " {}", same + 1);
                }
                let note = match (p.empty, p.in_use) {
                    (true, _) => tr(l, "sound.port.empty"),
                    (_, true) => tr(l, "sound.port.in_use"),
                    _ => "",
                };
                self.draw_port(c, col as i32, i + 1, name.as_str(), note, chosen == Some(p.id));
            }
        }

        // The microphone and the programs that asked for it.
        Self::card(c, MICROPHONE, State::Normal);
        let on = page.now.microphone;
        let desc = if on { "sound.microphone.desc" } else { "sound.microphone.off" };
        let switch = Target::Sound(Part::Microphone);
        self.toggle_row(c, MICROPHONE_ROW, "sound.microphone", desc, on, switch, false);
        let line = Rect::new(MICROPHONE.x + 20, MICROPHONE_ROW.bottom(), MICROPHONE.w - 40, 1);
        c.fill_rect(line, color::separator());
        if page.count == 0 {
            let text = tr(l, "sound.programs.none");
            let (x, y) = (MICROPHONE.x + 20, line.y + 30);
            f.regular14.draw_wrapped(c, x, y, MICROPHONE.w - 40, 20, text, color::muted());
        }
        for i in 0..SHOWN.min(page.count) {
            let n = i + page.scroll;
            let Some((path, allowed)) = page.programs[..page.count].get(n) else { break };
            let r = program_row(i);
            let (sx, sy) = program_switch(i);
            let mut short = [0u8; 256];
            let name = ui::shorten(&f.medium14, file_name(path.as_str()), 180, &mut short);
            f.medium14.draw_centered_v(c, r.x, r.y, r.h, name, color::foreground());
            let x = r.x + f.medium14.width(name) + 12;
            let mut short = [0u8; 256];
            let place = ui::shorten(&f.regular14, path.as_str(), sx - 16 - x, &mut short);
            f.regular14.draw_centered_v(c, x, r.y, r.h, place, color::muted());
            ui::toggle(c, sx, sy, *allowed, look(Part::Program(n)));
            let b = forget_button(i);
            if look(Part::Forget(n)) != State::Normal {
                c.fill_round_rect(b, 6, color::nav_hover());
            }
            icon::draw(c, icons::X, b.x + 7, b.y + 7, 14, color::muted());
        }
        if page.count > SHOWN {
            let h = SHOWN as i32 * PROGRAM_ROW_H - 8;
            let track = Rect::new(MICROPHONE.right() - 8, program_row(0).y + 4, 3, h);
            let thumb = h * SHOWN as i32 / page.count as i32;
            let y = track.y + (h - thumb) * page.scroll as i32 / (page.count - SHOWN) as i32;
            c.fill_round_rect(Rect::new(track.x, y, track.w, thumb), 1, color::muted());
        }
    }

    /// One choice of a column: a round mark, its name and a note.
    fn draw_port(&self, c: &mut Canvas, col: i32, row: usize, name: &str, note: &str, on: bool) {
        let f = self.f;
        let r = port_row(col, row);
        let part = if col == 0 { Part::Output(row) } else { Part::Input(row) };
        if self.state(Target::Sound(part)) != State::Normal {
            c.fill_round_rect(r, 6, color::nav_hover());
        }
        let (x, y) = (r.x + 18, r.y + r.h / 2);
        c.fill_circle(x, y, 7, if on { color::primary() } else { color::muted() });
        c.fill_circle(x, y, if on { 3 } else { 6 }, color::surface());
        let nw = f.regular14.width(note);
        f.regular14.draw_centered_v(c, r.right() - 10 - nw, r.y, r.h, note, color::muted());
        let mut short = [0u8; 256];
        let room = r.right() - 20 - nw - (x + 16);
        let name = ui::shorten(&f.regular14, name, room, &mut short);
        f.regular14.draw_centered_v(c, x + 16, r.y, r.h, name, color::foreground());
    }
}
