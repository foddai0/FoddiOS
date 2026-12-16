//! USB keyboards and mice in the HID boot protocol (Device Class
//! Definition for HID 1.11, appendix B; usages from the HID Usage Tables,
//! keyboard page 0x07). Keys and motion go to the display server like the
//! PS/2 driver's. USB keyboards do not repeat keys themselves, so the
//! driver does (500 ms delay, then 30 keys a second).

use crate::usb::{EpKind, Usb};
use libfoddi::display::{INPUT_KEY, INPUT_MOUSE, key};
use libfoddi::ipc::{self, Message};
use libfoddi::println;
use libfoddi::syscall;

const REPEAT_DELAY_MS: u64 = 500;
const REPEAT_EVERY_MS: u64 = 33;

/// Usages 4..=56 of the keyboard page, US layout, without and with Shift.
const NORMAL: &[u8; 53] = b"abcdefghijklmnopqrstuvwxyz1234567890\n\x1b\x08\t -=[]\\\\;'`,./";
const SHIFTED: &[u8; 53] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ!@#$%^&*()\n\x1b\x08\t _+{}||:\"~<>?";
/// Keypad usages 84..=99.
const KEYPAD: &[u8; 16] = b"/*-+\n1234567890.";

const USAGE_CAPS_LOCK: u8 = 57;
const MOD_CTRL: u8 = 0x11;
const MOD_SHIFT: u8 = 0x22;

#[derive(Clone, Copy)]
struct Repeat {
    slot: usize,
    usage: u8,
    code: u32,
    next_ms: u64,
}

/// State shared by all keyboards.
pub struct KeyState {
    caps: bool,
    /// The Caps Lock light must be updated on the keyboards.
    pub leds_dirty: bool,
    repeat: Option<Repeat>,
}

impl KeyState {
    pub const fn new() -> KeyState {
        KeyState { caps: false, leds_dirty: false, repeat: None }
    }

    pub fn release_all(&mut self) {
        self.repeat = None;
    }
}

/// The key code of a usage, or `None` for keys we do not report.
fn translate(usage: u8, mods: u8, caps: bool) -> Option<u32> {
    let shift = mods & MOD_SHIFT != 0;
    let ctrl = mods & MOD_CTRL != 0;
    let c = match usage {
        4..=56 => {
            let i = (usage - 4) as usize;
            let mut c = if shift { SHIFTED[i] } else { NORMAL[i] };
            if caps && c.is_ascii_alphabetic() {
                c ^= 0x20;
            }
            c
        }
        84..=99 => KEYPAD[(usage - 84) as usize],
        _ => {
            let nav = match usage {
                59 => key::F2,
                74 => key::HOME,
                75 => key::PAGE_UP,
                76 => key::DELETE,
                77 => key::END,
                78 => key::PAGE_DOWN,
                79 => key::RIGHT,
                80 => key::LEFT,
                81 => key::DOWN,
                82 => key::UP,
                _ => return None,
            };
            // Navigation keys carry the modifiers (Shift selects, Ctrl
            // moves by words or to the ends).
            let mods = (if shift { key::SHIFT } else { 0 }) | if ctrl { key::CTRL } else { 0 };
            return Some(nav | mods);
        }
    };
    Some(match c {
        b'\t' if shift => key::TAB | key::SHIFT,
        c if ctrl && c >= b' ' => c.to_ascii_lowercase() as u32 | key::CTRL,
        c => c as u32,
    })
}

fn send(display: ipc::Handle, label: u64, data: &[u64]) {
    let mut msg = Message::new(label);
    msg.data[..data.len()].copy_from_slice(data);
    let _ = ipc::call(display, &mut msg);
}

impl Usb {
    /// Switches a HID interface to the boot protocol and starts asking for
    /// reports.
    pub fn hid_start(&mut self, slot: usize, interface: u8, keyboard: bool) {
        // SET_PROTOCOL (boot) and SET_IDLE (report only on changes). Some
        // devices stall these; they then already speak the boot protocol.
        let _ = self.control(slot, 0x21, 0x0b, 0, interface as u16, 0, None);
        let _ = self.control(slot, 0x21, 0x0a, 0, interface as u16, 0, None);
        if keyboard {
            self.kbd.leds_dirty = true;
        }
        for i in 1..self.dev[slot].eps.len() {
            let ep = &self.dev[slot].eps[i];
            if ep.interface == interface && matches!(ep.kind, EpKind::Keyboard | EpKind::Mouse) {
                self.queue_interrupt(slot, i);
            }
        }
    }

    pub fn keyboard_report(&mut self, slot: usize, i: usize, r: &[u8]) {
        // Byte 0 modifiers, byte 1 reserved, then up to six keys held.
        // Usage 1 everywhere means too many keys are held: ignore.
        if r.len() < 3 || r[2] == 1 {
            return;
        }
        let place = self.describe(slot);
        let ep = &mut self.dev[slot].eps[i];
        if !ep.seen {
            ep.seen = true;
            println!("usb: {place}: keyboard is sending keys");
        }
        let prev = ep.prev;
        let mut now = [0u8; 8];
        now[..r.len()].copy_from_slice(r);
        ep.prev = now;
        let mods = r[0];
        let held = |u: u8| r[2..].contains(&u);
        if let Some(rep) = self.kbd.repeat
            && rep.slot == slot
            && !held(rep.usage)
        {
            self.kbd.repeat = None;
        }
        for &usage in &r[2..] {
            if usage < 4 || prev[2..].contains(&usage) {
                continue;
            }
            if usage == USAGE_CAPS_LOCK {
                self.kbd.caps = !self.kbd.caps;
                self.kbd.leds_dirty = true;
                continue;
            }
            if let Some(code) = translate(usage, mods, self.kbd.caps) {
                send(self.display, INPUT_KEY, &[code as u64]);
                let next_ms = syscall::uptime_ms() + REPEAT_DELAY_MS;
                self.kbd.repeat = Some(Repeat { slot, usage, code, next_ms });
            }
        }
    }

    pub fn mouse_report(&mut self, slot: usize, i: usize, r: &[u8]) {
        if r.len() < 3 {
            return;
        }
        let place = self.describe(slot);
        let ep = &mut self.dev[slot].eps[i];
        if !ep.seen {
            ep.seen = true;
            println!("usb: {place}: mouse is moving");
        }
        let buttons = (r[0] & 7) as u64;
        let dx = r[1] as i8 as i64;
        let dy = r[2] as i8 as i64;
        // The wheel counts up when turned away from the user; the display
        // protocol counts towards the user.
        let dz = if r.len() >= 4 { -(r[3] as i8 as i64) } else { 0 };
        let now = libfoddi::syscall::uptime_ms();
        send(self.display, INPUT_MOUSE, &[dx as u64, dy as u64, buttons, dz as u64, now]);
    }

    /// Repeats a held key when it is time. Returns how long until the next
    /// repeat, if a key is held.
    pub fn repeat_keys(&mut self) -> Option<u64> {
        let rep = self.kbd.repeat.as_mut()?;
        let now = syscall::uptime_ms();
        if now >= rep.next_ms {
            rep.next_ms = now + REPEAT_EVERY_MS;
            let code = rep.code;
            send(self.display, INPUT_KEY, &[code as u64]);
        }
        Some(rep.next_ms.saturating_sub(now).max(1))
    }

    /// Lights Caps Lock on every keyboard (SET_REPORT, output report).
    pub fn update_leds(&mut self) {
        self.kbd.leds_dirty = false;
        let leds = [if self.kbd.caps { 1 << 1 } else { 0 }];
        for slot in 1..self.dev.len() {
            if !self.dev[slot].used {
                continue;
            }
            let mut interfaces = [None; 4];
            for (n, ep) in
                self.dev[slot].eps.iter().filter(|e| e.kind == EpKind::Keyboard).enumerate()
            {
                if n < interfaces.len() {
                    interfaces[n] = Some(ep.interface);
                }
            }
            for interface in interfaces.into_iter().flatten() {
                let _ = self.control(slot, 0x21, 0x09, 0x0200, interface as u16, 1, Some(&leds));
            }
        }
    }
}
