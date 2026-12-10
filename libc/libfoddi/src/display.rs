//! The display protocol: programs draw into a shared surface and ask the
//! display server to show it; input events come back through a ring in the
//! same surface. See `docs/abi/display.md`.
//!
//! A surface is one memory object: a 4 KiB header page holding the
//! [`EventRing`], then `width * height` pixels (`0x00RRGGBB`, rows of
//! `width` pixels).

use core::sync::atomic::{AtomicU32, Ordering};

use crate::ipc::{self, Handle, Message, rights};

/// Screen size. Reply: `data[0]` width, `data[1]` height.
pub const DISPLAY_INFO: u64 = 1;
/// Attach a surface (`cap` = memory object of at least
/// `surface_size(width, height)` bytes). It replaces the shown surface.
pub const DISPLAY_ATTACH: u64 = 2;
/// Give the server a notification (`cap`, needs `SEND`) to signal with
/// `data[0]` bits whenever events are queued.
pub const DISPLAY_EVENTS: u64 = 3;
/// Show the rectangle `data[0..4]` (x, y, w, h) of the surface.
pub const DISPLAY_PRESENT: u64 = 4;

/// Input driver → display: a key press. `data[0]` is a [`Key`] code.
pub const INPUT_KEY: u64 = 16;
/// Input driver → display: relative mouse motion. `data[0]` dx, `data[1]`
/// dy (as `i64`, y grows downwards), `data[2]` buttons (bit 0 left, 1 right,
/// 2 middle).
pub const INPUT_MOUSE: u64 = 17;

/// Badge of the input driver's capability; only it may send `INPUT_*`.
pub const BADGE_INPUT: u64 = 1;
/// Badge of the application's capability.
pub const BADGE_APP: u64 = 2;

/// Size of the header page in front of the pixels.
pub const HEADER_SIZE: u64 = 4096;

pub const fn surface_size(width: u32, height: u32) -> u64 {
    HEADER_SIZE + width as u64 * height as u64 * 4
}

/// Key codes: Unicode scalar values for text (and `\n`, `\t`, `\x08`
/// backspace, `\x1b` escape), private-use values for the rest.
pub mod key {
    pub const ENTER: u32 = '\n' as u32;
    pub const TAB: u32 = '\t' as u32;
    pub const BACKSPACE: u32 = 0x08;
    pub const ESCAPE: u32 = 0x1b;
    pub const LEFT: u32 = 0xe000;
    pub const RIGHT: u32 = 0xe001;
    pub const UP: u32 = 0xe002;
    pub const DOWN: u32 = 0xe003;
    pub const HOME: u32 = 0xe004;
    pub const END: u32 = 0xe005;
    pub const DELETE: u32 = 0xe006;
    /// Shift was held (added to TAB for Shift+Tab).
    pub const SHIFT: u32 = 0x10_0000;
}

/// What happened.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u32)]
pub enum EventKind {
    Key = 1,
    MouseMove = 2,
    ButtonDown = 3,
    ButtonUp = 4,
}

/// One input event. For keys `code` is a key code; for mouse events it is
/// the button (0 left, 1 right, 2 middle) and (x, y) the pointer position.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct Event {
    pub kind: u32,
    pub code: u32,
    pub x: i32,
    pub y: i32,
}

pub const RING_SIZE: usize = 128;

/// Single-producer (server), single-consumer (program) ring in the
/// surface's header page.
#[repr(C)]
pub struct EventRing {
    /// Next slot the server writes; only the server stores it.
    pub head: AtomicU32,
    /// Next slot the program reads; only the program stores it.
    pub tail: AtomicU32,
    _reserved: [u32; 2],
    pub events: [Event; RING_SIZE],
}

impl EventRing {
    /// Server side: queues `e`; returns false when the ring is full.
    pub fn push(&mut self, e: Event) -> bool {
        let head = self.head.load(Ordering::Relaxed);
        let tail = self.tail.load(Ordering::Acquire);
        if head.wrapping_sub(tail) as usize >= RING_SIZE {
            return false;
        }
        self.events[head as usize % RING_SIZE] = e;
        self.head.store(head.wrapping_add(1), Ordering::Release);
        true
    }

    /// Program side: takes the oldest event.
    pub fn pop(&mut self) -> Option<Event> {
        let tail = self.tail.load(Ordering::Relaxed);
        let head = self.head.load(Ordering::Acquire);
        if tail == head {
            return None;
        }
        let e = self.events[tail as usize % RING_SIZE];
        self.tail.store(tail.wrapping_add(1), Ordering::Release);
        Some(e)
    }
}

/// Where a program maps its surface.
const SURFACE_ADDR: u64 = 0x2_0000_0000;

/// A program's connection to the display server.
pub struct Display {
    ep: Handle,
    pub width: u32,
    pub height: u32,
    /// Notification signalled (bit [`Display::EVENT_BIT`]) when events
    /// arrive. Programs may arm their own timers on it with other bits.
    pub notification: Handle,
}

impl Display {
    pub const EVENT_BIT: u64 = 1;

    /// Creates a surface the size of the screen, attaches it and asks for
    /// event notifications.
    pub fn connect(ep: Handle) -> Result<Display, i64> {
        let mut msg = Message::new(DISPLAY_INFO);
        ipc::call(ep, &mut msg)?;
        let (width, height) = (msg.data[0] as u32, msg.data[1] as u32);
        let mem = ipc::mem_create(surface_size(width, height))?;
        ipc::mem_map(mem, SURFACE_ADDR)?;
        let mut msg = Message::new(DISPLAY_ATTACH);
        msg.cap = mem as u64;
        ipc::call(ep, &mut msg)?;
        check(&msg)?;
        let notification = ipc::notify_create()?;
        let mut msg = Message::new(DISPLAY_EVENTS);
        // The server only needs to signal it.
        let send_only = ipc::cap_dup(notification, rights::SEND | rights::GRANT)?;
        msg.cap = send_only as u64;
        msg.data[0] = Self::EVENT_BIT;
        let result = ipc::call(ep, &mut msg);
        let _ = ipc::cap_close(send_only);
        result?;
        check(&msg)?;
        Ok(Display { ep, width, height, notification })
    }

    /// The surface's pixels.
    pub fn pixels(&mut self) -> &mut [u32] {
        let n = self.width as usize * self.height as usize;
        // SAFETY: the surface is mapped at SURFACE_ADDR with room for the
        // header page and n pixels, and `&mut self` makes this borrow unique.
        unsafe { core::slice::from_raw_parts_mut((SURFACE_ADDR + HEADER_SIZE) as *mut u32, n) }
    }

    fn ring(&mut self) -> &mut EventRing {
        // SAFETY: the header page is mapped and holds the ring; the server
        // only writes `head` and the slots past it.
        unsafe { &mut *(SURFACE_ADDR as *mut EventRing) }
    }

    /// The next queued input event, if any.
    pub fn next_event(&mut self) -> Option<Event> {
        self.ring().pop()
    }

    /// Shows the rectangle (x, y, w, h) of the surface on the screen.
    pub fn present(&self, x: i32, y: i32, w: i32, h: i32) -> Result<(), i64> {
        let mut msg = Message::new(DISPLAY_PRESENT);
        msg.data[..4].copy_from_slice(&[x as u64, y as u64, w as u64, h as u64]);
        ipc::call(self.ep, &mut msg)?;
        check(&msg)
    }

    /// Waits for events or one of the program's timers; returns the bits.
    pub fn wait(&self) -> Result<u64, i64> {
        ipc::notify_wait(self.notification)
    }
}

fn check(msg: &Message) -> Result<(), i64> {
    match msg.label as i64 {
        0 => Ok(()),
        e => Err(e),
    }
}
