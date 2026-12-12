//! PS/2 keyboard and mouse driver (userspace), for the i8042 controller.
//!
//! Capabilities: 0 = I/O ports 0x60-0x64, 1 = IRQ 1 (keyboard), 2 = IRQ 12
//! (mouse), 3 = display server endpoint (SEND, input badge).
//! Start argument 0: 1 = crash on purpose (supervision test).
//!
//! Keyboard: scancode set 1, US layout for now (layouts come with the
//! setup's keyboard choice). Mouse: standard 3-byte packets. Both are
//! forwarded to the display server as `INPUT_KEY` / `INPUT_MOUSE`.

#![no_std]
#![no_main]

use libfoddi::device::{irq_ack, irq_bind, port_in, port_out};
use libfoddi::display::{INPUT_KEY, INPUT_MOUSE, key};
use libfoddi::ipc::{self, Message};
use libfoddi::println;

libfoddi::entry!(main);

const PORTS: ipc::Handle = 0;
const KBD_IRQ: ipc::Handle = 1;
const MOUSE_IRQ: ipc::Handle = 2;
const DISPLAY: ipc::Handle = 3;
const DATA: u16 = 0x60;
const STATUS: u16 = 0x64;
const COMMAND: u16 = 0x64;

/// Status register bits.
const OUTPUT_FULL: u8 = 1 << 0;
const INPUT_FULL: u8 = 1 << 1;
const FROM_MOUSE: u8 = 1 << 5;

/// Scancode set 1 to ASCII, US layout, without and with Shift.
const NORMAL: &[u8; 58] =
    b"\0\x1b1234567890-=\x08\tqwertyuiop[]\n\0asdfghjkl;'`\0\\zxcvbnm,./\0*\0 ";
const SHIFTED: &[u8; 58] =
    b"\0\x1b!@#$%^&*()_+\x08\tQWERTYUIOP{}\n\0ASDFGHJKL:\"~\0|ZXCVBNM<>?\0*\0 ";

const LEFT_SHIFT: u8 = 0x2a;
const RIGHT_SHIFT: u8 = 0x36;
const CAPS_LOCK: u8 = 0x3a;
/// Left Ctrl; right Ctrl is the same code after an 0xe0 prefix.
const CTRL: u8 = 0x1d;

fn status() -> u8 {
    port_in(PORTS, STATUS).unwrap_or(0)
}

/// Waits until the controller accepts a byte. Gives up after a while: a
/// missing device must not hang the driver.
fn wait_input() -> bool {
    (0..100_000).any(|_| status() & INPUT_FULL == 0)
}

fn wait_output() -> bool {
    (0..100_000).any(|_| status() & OUTPUT_FULL != 0)
}

fn command(c: u8) {
    if wait_input() {
        let _ = port_out(PORTS, COMMAND, c);
    }
}

fn write_data(b: u8) {
    if wait_input() {
        let _ = port_out(PORTS, DATA, b);
    }
}

fn read_data() -> Option<u8> {
    wait_output().then(|| port_in(PORTS, DATA).unwrap_or(0))
}

/// Sends a byte to the mouse and waits for its acknowledgement (0xFA).
fn mouse_command(b: u8) -> bool {
    command(0xd4);
    write_data(b);
    (0..4).any(|_| read_data() == Some(0xfa))
}

/// Enables the auxiliary (mouse) port and its interrupt, then turns on
/// data reporting with default settings. Returns `None` without a mouse,
/// otherwise whether it has a wheel.
fn init_mouse() -> Option<bool> {
    command(0xa8); // enable the auxiliary port
    command(0x20); // read the configuration byte
    let config = read_data()?;
    // Bit 1: mouse interrupt on; bit 5: mouse clock disabled (clear it).
    command(0x60);
    write_data((config | 1 << 1) & !(1 << 5));
    if !mouse_command(0xf6) {
        return None;
    }
    // Wheel mice switch to 4-byte packets after the sample rates 200, 100,
    // 80 and then report device id 3.
    for rate in [200, 100, 80] {
        let _ = mouse_command(0xf3) && mouse_command(rate);
    }
    let wheel = mouse_command(0xf2) && read_data() == Some(3);
    mouse_command(0xf4).then_some(wheel)
}

fn drain() {
    while status() & OUTPUT_FULL != 0 {
        let _ = port_in(PORTS, DATA);
    }
}

struct Keyboard {
    shift: bool,
    caps: bool,
    ctrl: bool,
    extended: bool,
}

impl Keyboard {
    /// The modifier bits navigation keys carry (Shift selects, Ctrl moves
    /// by words or to the ends).
    fn mods(&self) -> u32 {
        (if self.shift { key::SHIFT } else { 0 }) | if self.ctrl { key::CTRL } else { 0 }
    }

    /// Turns a scancode byte into a key code, if it completes a key press.
    fn byte(&mut self, code: u8) -> Option<u32> {
        if code == 0xe0 {
            self.extended = true;
            return None;
        }
        let released = code & 0x80 != 0;
        let k = code & 0x7f;
        if core::mem::take(&mut self.extended) {
            if k == CTRL {
                self.ctrl = !released;
                return None;
            }
            if released {
                return None;
            }
            let nav = match k {
                0x48 => key::UP,
                0x50 => key::DOWN,
                0x4b => key::LEFT,
                0x4d => key::RIGHT,
                0x47 => key::HOME,
                0x4f => key::END,
                0x53 => key::DELETE,
                0x49 => key::PAGE_UP,
                0x51 => key::PAGE_DOWN,
                0x1c => return Some(key::ENTER), // keypad Enter
                // Also the fake Shift codes some keyboards send around
                // navigation keys: they must not change the Shift state.
                _ => return None,
            };
            return Some(nav | self.mods());
        }
        match k {
            LEFT_SHIFT | RIGHT_SHIFT => {
                self.shift = !released;
                None
            }
            CTRL => {
                self.ctrl = !released;
                None
            }
            CAPS_LOCK if !released => {
                self.caps = !self.caps;
                None
            }
            _ if released => None,
            0x3c => Some(key::F2 | self.mods()),
            k if (k as usize) < NORMAL.len() => {
                let mut c = if self.shift { SHIFTED[k as usize] } else { NORMAL[k as usize] };
                if self.caps && c.is_ascii_alphabetic() {
                    c ^= 0x20;
                }
                match c {
                    0 => None,
                    b'\t' if self.shift => Some(key::TAB | key::SHIFT),
                    c if self.ctrl && c >= b' ' => Some(c.to_ascii_lowercase() as u32 | key::CTRL),
                    c => Some(c as u32),
                }
            }
            _ => None,
        }
    }
}

/// Motion of one or more packets: dx, dy (growing downwards), wheel
/// steps (positive towards the user) and buttons.
type Motion = (i64, i64, i64, u64);

struct Mouse {
    packet: [u8; 4],
    len: usize,
    /// 4 with a wheel, else 3.
    size: usize,
}

impl Mouse {
    /// Collects packet bytes; returns the motion of a full packet.
    fn byte(&mut self, b: u8) -> Option<Motion> {
        // The first byte always has bit 3 set; resynchronize if not.
        if self.len == 0 && b & 0x08 == 0 {
            return None;
        }
        self.packet[self.len] = b;
        self.len += 1;
        if self.len < self.size {
            return None;
        }
        self.len = 0;
        let [flags, x, y, z] = self.packet;
        if flags & 0xc0 != 0 {
            return None; // overflow: the values are meaningless
        }
        let dx = x as i64 - if flags & 0x10 != 0 { 256 } else { 0 };
        let dy = y as i64 - if flags & 0x20 != 0 { 256 } else { 0 };
        // The wheel is a 4-bit two's complement number.
        let dz = if self.size == 4 { ((z << 4) as i8 >> 4) as i64 } else { 0 };
        Some((dx, -dy, dz, (flags & 0x07) as u64))
    }
}

fn send(label: u64, data: &[u64]) {
    let mut msg = Message::new(label);
    msg.data[..data.len()].copy_from_slice(data);
    let _ = ipc::call(DISPLAY, &mut msg);
}

fn main() -> i32 {
    let Ok(notification) = ipc::notify_create() else {
        println!("ps2: cannot create notification");
        return 1;
    };
    drain();
    let mouse = init_mouse();
    drain();
    let wheel = mouse == Some(true);
    if irq_bind(KBD_IRQ, notification, 1).is_err() {
        println!("ps2: cannot bind IRQ 1");
        return 1;
    }
    println!("ps2: keyboard ready");
    if mouse.is_some() && irq_bind(MOUSE_IRQ, notification, 2).is_ok() {
        println!("ps2: mouse ready{}", if wheel { " (wheel)" } else { "" });
    } else {
        println!("ps2: no mouse");
    }
    if libfoddi::start_args()[0] == 1 {
        // Crash test (requested by init): fail like a buggy driver would.
        println!("ps2: crash test, reading address 0");
        // SAFETY: deliberately invalid; the kernel kills this process.
        let _ = unsafe { core::ptr::read_volatile(core::ptr::null::<u8>()) };
    }

    let mut kbd = Keyboard { shift: false, caps: false, ctrl: false, extended: false };
    let mut ms = Mouse { packet: [0; 4], len: 0, size: if wheel { 4 } else { 3 } };
    // Motion read but not sent yet: consecutive packets with the same
    // buttons are merged, so a slow display server never falls behind.
    let mut pending: Option<Motion> = None;
    let flush = |pending: &mut Option<Motion>| {
        if let Some((dx, dy, dz, buttons)) = pending.take() {
            let now = libfoddi::syscall::uptime_ms();
            send(INPUT_MOUSE, &[dx as u64, dy as u64, buttons, dz as u64, now]);
        }
    };
    loop {
        let Ok(bits) = ipc::notify_wait(notification) else { return 1 };
        // Acknowledge first: bytes that arrive while we read or while the
        // display server is busy raise a new interrupt instead of being
        // left in the controller unnoticed.
        if bits & 1 != 0 {
            let _ = irq_ack(KBD_IRQ);
        }
        if bits & 2 != 0 {
            let _ = irq_ack(MOUSE_IRQ);
        }
        loop {
            let st = status();
            if st & OUTPUT_FULL == 0 {
                if pending.is_none() {
                    break;
                }
                // Send the merged motion, then look again: more may have
                // come in meanwhile.
                flush(&mut pending);
                continue;
            }
            let b = port_in(PORTS, DATA).unwrap_or(0);
            if st & FROM_MOUSE != 0 {
                if let Some((dx, dy, dz, buttons)) = ms.byte(b) {
                    match pending {
                        Some((px, py, pz, pb)) if pb == buttons => {
                            pending = Some((px + dx, py + dy, pz + dz, pb))
                        }
                        _ => {
                            flush(&mut pending);
                            pending = Some((dx, dy, dz, buttons));
                        }
                    }
                }
            } else if let Some(k) = kbd.byte(b) {
                flush(&mut pending);
                send(INPUT_KEY, &[k as u64]);
            }
        }
    }
}
