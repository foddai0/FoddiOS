//! PS/2 keyboard driver (userspace).
//!
//! Capabilities: 0 = I/O ports 0x60-0x64, 1 = IRQ 1, 2 = console endpoint
//! (SEND). It waits for the keyboard interrupt on a notification, reads
//! scancode set 1 bytes from port 0x60, turns them into characters (US
//! layout for now; layouts arrive with localization in M10) and sends them
//! to the console server.

#![no_std]
#![no_main]

use libfoddi::device::{irq_ack, irq_bind, port_in};
use libfoddi::ipc::{self, Message};
use libfoddi::println;

libfoddi::entry!(main);

const PORTS: ipc::Handle = 0;
const IRQ: ipc::Handle = 1;
const CONSOLE: ipc::Handle = 2;
const DATA: u16 = 0x60;
const STATUS: u16 = 0x64;
const KEY: u64 = 2;

/// Scancode set 1 to ASCII, US layout, without and with Shift.
const NORMAL: &[u8; 58] =
    b"\0\x1b1234567890-=\x08\tqwertyuiop[]\n\0asdfghjkl;'`\0\\zxcvbnm,./\0*\0 ";
const SHIFTED: &[u8; 58] =
    b"\0\x1b!@#$%^&*()_+\x08\tQWERTYUIOP{}\n\0ASDFGHJKL:\"~\0|ZXCVBNM<>?\0*\0 ";

const LEFT_SHIFT: u8 = 0x2a;
const RIGHT_SHIFT: u8 = 0x36;
const CAPS_LOCK: u8 = 0x3a;

fn main() -> i32 {
    let Ok(notification) = ipc::notify_create() else {
        println!("kbd: cannot create notification");
        return 1;
    };
    // Drain anything left in the controller's output buffer.
    while port_in(PORTS, STATUS).unwrap_or(0) & 1 != 0 {
        let _ = port_in(PORTS, DATA);
    }
    if irq_bind(IRQ, notification, 1).is_err() {
        println!("kbd: cannot bind IRQ 1");
        return 1;
    }
    println!("kbd: ready");
    if libfoddi::start_args()[0] == 1 {
        // Crash test (requested by init): fail like a buggy driver would.
        println!("kbd: crash test, reading address 0");
        // SAFETY: deliberately invalid; the kernel kills this process.
        let _ = unsafe { core::ptr::read_volatile(core::ptr::null::<u8>()) };
    }

    let (mut shift, mut caps) = (false, false);
    let mut extended = false;
    loop {
        if ipc::notify_wait(notification).is_err() {
            return 1;
        }
        while port_in(PORTS, STATUS).unwrap_or(0) & 1 != 0 {
            let code = port_in(PORTS, DATA).unwrap_or(0);
            if code == 0xe0 {
                extended = true;
                continue;
            }
            let released = code & 0x80 != 0;
            let key = code & 0x7f;
            if extended {
                // Arrow keys and friends: not handled yet.
                extended = false;
                continue;
            }
            match key {
                LEFT_SHIFT | RIGHT_SHIFT => shift = !released,
                CAPS_LOCK if !released => caps = !caps,
                _ if released => {}
                k if (k as usize) < NORMAL.len() => {
                    let mut c = if shift { SHIFTED[k as usize] } else { NORMAL[k as usize] };
                    if caps && c.is_ascii_alphabetic() {
                        c ^= 0x20;
                    }
                    if c != 0 && c != 0x1b {
                        let mut msg = Message::new(KEY);
                        msg.data[0] = c as u64;
                        let _ = ipc::call(CONSOLE, &mut msg);
                    }
                }
                _ => {}
            }
        }
        let _ = irq_ack(IRQ);
    }
}
