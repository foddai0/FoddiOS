//! The guest's keyboard: an 8042 keyboard controller (ports 0x60 and 0x64)
//! with a PS/2 keyboard on it (IRQ 1), written from the IBM PS/2 Hardware
//! Interface Technical Reference (keyboard and auxiliary device controller,
//! and the 101/102-key keyboard).
//!
//! The controller always translates to scancode set 1, as every PC
//! firmware sets it up: the translation bit of its command byte stays on.
//! There is no auxiliary device (mouse).
//!
//! Keys come from the machine's screen window as positions and the
//! modifiers held ([`foddi_keymap`]); FoddiOS does not report the modifier
//! keys on their own, so the presses and releases of Shift, Ctrl, AltGr and
//! Caps Lock the guest needs to see are made here, around the other keys.

use foddi_keymap::{mods, set1, usage_set1};

pub const DATA: u16 = 0x60;
pub const COMMAND: u16 = 0x64;
pub const IRQ: u8 = 1;

const STATUS_FULL: u8 = 1 << 0;
const STATUS_SYSTEM: u8 = 1 << 2;
const STATUS_COMMAND: u8 = 1 << 3;
const STATUS_UNLOCKED: u8 = 1 << 4;

/// Command byte: keyboard interrupt, system flag, keyboard off, auxiliary
/// device off, translation.
const CONFIG_IRQ: u8 = 1 << 0;
const CONFIG_SYSTEM: u8 = 1 << 2;
const CONFIG_KEYBOARD_OFF: u8 = 1 << 4;
const CONFIG_AUX_OFF: u8 = 1 << 5;
const CONFIG_TRANSLATE: u8 = 1 << 6;

const ACK: u8 = 0xfa;
const RESEND: u8 = 0xfe;
const RELEASE: u8 = 0x80;
const PREFIX: u8 = 0xe0;

const QUEUE: usize = 128;
/// The most bytes one key event can make: four modifiers and the key, each
/// with a prefix, and Caps Lock pressed and released.
const EVENT_MAX: usize = 12;

/// What the next byte written to the data port is for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Expect {
    /// A command for the keyboard.
    Keyboard,
    /// The parameter of keyboard command `u8`.
    Parameter(u8),
    /// The controller's command byte.
    Config,
    /// The controller's output port.
    OutputPort,
    /// A byte to return as if the keyboard had sent it.
    Echo,
    /// A byte for the auxiliary device, which is not there.
    Aux,
}

pub struct Keyboard {
    config: u8,
    expect: Expect,
    last_was_command: bool,
    /// The byte the guest reads next on the data port.
    output: Option<u8>,
    last: u8,
    /// An answer of the controller itself, sent before the keyboard's bytes.
    answer: Option<u8>,
    queue: [u8; QUEUE],
    head: usize,
    len: usize,
    /// A new byte became readable: IRQ 1 is due.
    raise: bool,
    scanning: bool,
    /// The modifiers the guest believes are held ([`mods`]; Caps Lock: on).
    held: u8,
    /// The keys down, by position.
    down: [u32; 8],
    /// The guest pulsed the processor's reset line.
    pub reset: bool,
}

impl Keyboard {
    pub fn new() -> Keyboard {
        Keyboard {
            config: CONFIG_IRQ | CONFIG_SYSTEM | CONFIG_AUX_OFF | CONFIG_TRANSLATE,
            expect: Expect::Keyboard,
            last_was_command: false,
            output: None,
            last: 0,
            answer: None,
            queue: [0; QUEUE],
            head: 0,
            len: 0,
            raise: false,
            scanning: true,
            held: 0,
            down: [0; 8],
            reset: false,
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        for &b in bytes {
            if self.len < QUEUE {
                self.queue[(self.head + self.len) % QUEUE] = b;
                self.len += 1;
            }
        }
        self.load();
    }

    /// Moves the next byte into the output register, if it is free.
    fn load(&mut self) {
        if self.output.is_some() {
            return;
        }
        if let Some(b) = self.answer.take() {
            self.output = Some(b);
        } else if self.len > 0 && self.config & CONFIG_KEYBOARD_OFF == 0 {
            self.output = Some(self.queue[self.head]);
            self.head = (self.head + 1) % QUEUE;
            self.len -= 1;
        } else {
            return;
        }
        self.raise = true;
    }

    /// Whether IRQ 1 has a new edge to deliver.
    pub fn take_interrupt(&mut self) -> bool {
        if self.config & CONFIG_IRQ == 0 {
            return false;
        }
        core::mem::take(&mut self.raise)
    }

    pub fn read(&mut self, port: u16) -> u8 {
        if port == COMMAND {
            let full = if self.output.is_some() { STATUS_FULL } else { 0 };
            let command = if self.last_was_command { STATUS_COMMAND } else { 0 };
            return full | command | STATUS_SYSTEM | STATUS_UNLOCKED;
        }
        if let Some(b) = self.output.take() {
            self.last = b;
            self.raise = false;
            self.load();
        }
        self.last
    }

    pub fn write(&mut self, port: u16, v: u8) {
        self.last_was_command = port == COMMAND;
        if port == COMMAND {
            self.command(v);
            return;
        }
        match core::mem::replace(&mut self.expect, Expect::Keyboard) {
            Expect::Keyboard => self.keyboard_command(v),
            Expect::Parameter(c) => self.parameter(c, v),
            Expect::Config => {
                self.config = v & !0x88 | CONFIG_AUX_OFF | CONFIG_TRANSLATE;
                self.load();
            }
            Expect::OutputPort => self.reset |= v & 1 == 0,
            Expect::Echo => self.push(&[v]),
            Expect::Aux => {}
        }
    }

    fn reply(&mut self, b: u8) {
        self.answer = Some(b);
        self.load();
    }

    fn command(&mut self, v: u8) {
        self.expect = Expect::Keyboard;
        match v {
            0x20 => self.reply(self.config),
            0x60 => self.expect = Expect::Config,
            0xa9 => self.reply(1), // auxiliary interface test: clock stuck low
            0xaa => self.reply(0x55), // self test passed
            0xab => self.reply(0), // keyboard interface test passed
            0xad => self.config |= CONFIG_KEYBOARD_OFF,
            0xae => {
                self.config &= !CONFIG_KEYBOARD_OFF;
                self.load();
            }
            0xd0 => self.reply(0x03), // output port: no reset, A20 on
            0xd1 => self.expect = Expect::OutputPort,
            0xd2 => self.expect = Expect::Echo,
            0xd3 | 0xd4 => self.expect = Expect::Aux,
            // Pulse output lines: a clear bit 0 pulses the reset line.
            0xf0..=0xff => self.reset |= v & 1 == 0,
            _ => {}
        }
    }

    fn keyboard_command(&mut self, v: u8) {
        match v {
            // LEDs, scancode set, typematic rate: a parameter follows.
            0xed | 0xf0 | 0xf3 => {
                self.expect = Expect::Parameter(v);
                self.push(&[ACK]);
            }
            0xee => self.push(&[0xee]),            // echo
            0xf2 => self.push(&[ACK, 0xab, 0x41]), // identify (translated)
            0xf4 => {
                self.scanning = true;
                self.push(&[ACK]);
            }
            0xf5 | 0xf6 => {
                self.scanning = v == 0xf6;
                self.push(&[ACK]);
            }
            0xff => {
                self.scanning = true;
                self.len = 0;
                self.held = 0;
                self.down = [0; 8];
                self.push(&[ACK, 0xaa]); // the self test passed
            }
            _ => self.push(&[RESEND]),
        }
    }

    fn parameter(&mut self, command: u8, v: u8) {
        match (command, v) {
            // Which scancode set: 2 (0x41 once translated).
            (0xf0, 0) => self.push(&[ACK, 0x41]),
            _ => self.push(&[ACK]),
        }
    }

    fn scancode(&mut self, extended: bool, code: u8) {
        if extended {
            self.push(&[PREFIX, code]);
        } else {
            self.push(&[code]);
        }
    }

    /// Presses and releases modifier keys until the guest holds `want`.
    fn hold(&mut self, want: u8) {
        let keys = [
            (mods::SHIFT, false, set1::LEFT_SHIFT),
            (mods::CTRL, false, set1::CTRL),
            (mods::ALTGR, true, set1::ALT),
        ];
        for (bit, extended, code) in keys {
            if (self.held ^ want) & bit != 0 {
                let release = if want & bit == 0 { RELEASE } else { 0 };
                self.scancode(extended, code | release);
                self.held ^= bit;
            }
        }
    }

    /// A key of the screen window: its position, the modifiers held and
    /// whether it was released. Position 0 releases every key (the window
    /// lost the keyboard).
    pub fn key(&mut self, position: u8, modifiers: u8, released: bool) {
        if position == 0 {
            for u in 1..=u8::MAX {
                self.release(u);
            }
            self.hold(0);
            return;
        }
        if released {
            self.release(position);
            if self.down == [0; 8] {
                self.hold(0);
            }
            return;
        }
        // Keys the guest does not read are lost whole, never in part.
        let Some((extended, code)) = usage_set1(position) else { return };
        if !self.scanning || QUEUE - self.len < EVENT_MAX {
            return;
        }
        if (self.held ^ modifiers) & mods::CAPS != 0 {
            self.push(&[set1::CAPS_LOCK, set1::CAPS_LOCK | RELEASE]);
            self.held ^= mods::CAPS;
        }
        self.hold(modifiers);
        self.scancode(extended, code);
        self.down[position as usize / 32] |= 1 << (position % 32);
    }

    fn release(&mut self, position: u8) {
        let (word, bit) = (position as usize / 32, 1 << (position % 32));
        if self.down[word] & bit != 0 {
            self.down[word] &= !bit;
            if let Some((extended, code)) = usage_set1(position) {
                self.scancode(extended, code | RELEASE);
            }
        }
    }
}
