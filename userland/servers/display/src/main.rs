//! Display server.
//!
//! Capabilities: 0 = its endpoint (RECV), 1 = the framebuffer memory object.
//! Start arguments: width, height, pitch (bytes), colour shifts (R, G, B in
//! bytes 0..2).
//!
//! It owns the screen. One program at a time attaches a full-screen
//! surface and asks for rectangles of it to be shown (`DISPLAY_PRESENT`);
//! the server copies them to the framebuffer and draws the mouse pointer
//! on top, so moving the pointer never involves the program. Input from the
//! PS/2 driver (badge `BADGE_INPUT`) is queued in the surface's event ring.
//! Protocol: `docs/abi/display.md`.

#![no_std]
#![no_main]

use libfoddi::display::{
    BADGE_INPUT, DISPLAY_ATTACH, DISPLAY_EVENTS, DISPLAY_INFO, DISPLAY_PRESENT, Event, EventKind,
    EventRing, HEADER_SIZE, INPUT_KEY, INPUT_MOUSE, surface_size,
};
use libfoddi::ipc::{self, Handle, Message};
use libfoddi::println;
use libfoddi::syscall::{EINVAL, ENOMEM, EPERM};

libfoddi::entry!(main);

const ENDPOINT: Handle = 0;
const FRAMEBUFFER: Handle = 1;
const FB_ADDR: u64 = 0x1_0000_0000;
/// Surfaces are mapped one after another from here (there is no unmap yet,
/// so a program that restarts gets a fresh window).
const SURFACE_BASE: u64 = 0x2_0000_0000;
const SURFACE_WINDOW: u64 = 64 << 20;
const MAX_SURFACES: u64 = 16;

/// Shown where no surface is attached (Maestrale canvas).
const BACKGROUND: u32 = 0xf5f6fd;

/// The arrow pointer: B = outline, W = fill, anything else transparent.
const POINTER: [&[u8; 12]; 19] = [
    b"B...........",
    b"BB..........",
    b"BWB.........",
    b"BWWB........",
    b"BWWWB.......",
    b"BWWWWB......",
    b"BWWWWWB.....",
    b"BWWWWWWB....",
    b"BWWWWWWWB...",
    b"BWWWWWWWWB..",
    b"BWWWWWWWWWB.",
    b"BWWWWWWBBBBB",
    b"BWWWBWWB....",
    b"BWWBBWWB....",
    b"BWB..BWWB...",
    b"BB...BWWB...",
    b"B.....BWWB..",
    b"......BWWB..",
    b".......BB...",
];
const POINTER_W: i32 = 12;
const POINTER_H: i32 = 19;
const OUTLINE: u32 = 0x0f1115;
const FILL: u32 = 0xffffff;

struct Server {
    width: i32,
    height: i32,
    /// Framebuffer pixels per row.
    stride: usize,
    shifts: (u32, u32, u32),
    /// Framebuffer already uses 0x00RRGGBB.
    native: bool,
    /// Address of the attached surface (header page first).
    surface: Option<u64>,
    attached: u64,
    events: Option<(Handle, u64)>,
    x: i32,
    y: i32,
    buttons: u64,
}

impl Server {
    fn fb(&mut self) -> &mut [u32] {
        // SAFETY: the framebuffer is mapped at FB_ADDR and holds `height`
        // rows of `stride` pixels; `&mut self` makes the borrow unique.
        unsafe {
            core::slice::from_raw_parts_mut(FB_ADDR as *mut u32, self.stride * self.height as usize)
        }
    }

    fn to_fb(&self, rgb: u32) -> u32 {
        if self.native {
            return rgb;
        }
        let (r, g, b) = ((rgb >> 16) & 0xff, (rgb >> 8) & 0xff, rgb & 0xff);
        r << self.shifts.0 | g << self.shifts.1 | b << self.shifts.2
    }

    /// The surface pixel at (x, y), or the background colour.
    fn base(&self, x: i32, y: i32) -> u32 {
        match self.surface {
            Some(addr) => {
                let i = y as usize * self.width as usize + x as usize;
                // SAFETY: (x, y) is on screen and the surface holds
                // width * height pixels after its header page.
                unsafe { ((addr + HEADER_SIZE) as *const u32).add(i).read_volatile() }
            }
            None => BACKGROUND,
        }
    }

    /// Copies a rectangle of the surface (or the background) to the screen.
    fn copy(&mut self, x: i32, y: i32, w: i32, h: i32) {
        let x0 = x.clamp(0, self.width);
        let y0 = y.clamp(0, self.height);
        let x1 = x.saturating_add(w).clamp(0, self.width);
        let y1 = y.saturating_add(h).clamp(0, self.height);
        if x0 >= x1 {
            return;
        }
        if let (true, Some(addr)) = (self.native, self.surface) {
            // Fast path: same pixel format, copy whole rows.
            let (w, stride) = (self.width as usize, self.stride);
            // SAFETY: the surface holds width * height pixels after its
            // header page; nothing else borrows it here.
            let src = unsafe {
                core::slice::from_raw_parts(
                    (addr + HEADER_SIZE) as *const u32,
                    w * self.height as usize,
                )
            };
            let fb = self.fb();
            for yy in y0 as usize..y1 as usize {
                let (a, b) = (x0 as usize, x1 as usize);
                fb[yy * stride + a..yy * stride + b].copy_from_slice(&src[yy * w + a..yy * w + b]);
            }
            return;
        }
        for yy in y0..y1 {
            for xx in x0..x1 {
                let px = self.to_fb(self.base(xx, yy));
                let stride = self.stride;
                self.fb()[yy as usize * stride + xx as usize] = px;
            }
        }
    }

    fn draw_pointer(&mut self) {
        for (dy, row) in POINTER.iter().enumerate() {
            for (dx, &p) in row.iter().enumerate() {
                let (x, y) = (self.x + dx as i32, self.y + dy as i32);
                if x >= self.width || y >= self.height {
                    continue;
                }
                let rgb = match p {
                    b'B' => OUTLINE,
                    b'W' => FILL,
                    _ => continue,
                };
                let px = self.to_fb(rgb);
                let stride = self.stride;
                self.fb()[y as usize * stride + x as usize] = px;
            }
        }
    }

    fn overlaps_pointer(&self, x: i32, y: i32, w: i32, h: i32) -> bool {
        x < self.x + POINTER_W && self.x < x + w && y < self.y + POINTER_H && self.y < y + h
    }

    fn present(&mut self, x: i32, y: i32, w: i32, h: i32) {
        self.copy(x, y, w, h);
        if self.overlaps_pointer(x, y, w, h) {
            self.draw_pointer();
        }
    }

    fn ring(&mut self) -> Option<&mut EventRing> {
        // SAFETY: the header page of the attached surface holds the ring;
        // the program only writes `tail`.
        self.surface.map(|addr| unsafe { &mut *(addr as *mut EventRing) })
    }

    /// Queues events and wakes the program.
    fn send(&mut self, events: &[Event]) {
        let Some(ring) = self.ring() else { return };
        let mut any = false;
        for e in events {
            any |= ring.push(*e);
        }
        if let (true, Some((n, bits))) = (any, self.events) {
            let _ = ipc::notify_signal(n, bits);
        }
    }

    fn mouse(&mut self, dx: i64, dy: i64, buttons: u64) {
        let nx = (self.x as i64 + dx).clamp(0, self.width as i64 - 1) as i32;
        let ny = (self.y as i64 + dy).clamp(0, self.height as i64 - 1) as i32;
        let mut events = [Event { kind: 0, code: 0, x: 0, y: 0 }; 4];
        let mut n = 0;
        if (nx, ny) != (self.x, self.y) {
            self.copy(self.x, self.y, POINTER_W, POINTER_H);
            self.x = nx;
            self.y = ny;
            self.draw_pointer();
            events[n] = Event { kind: EventKind::MouseMove as u32, code: 0, x: nx, y: ny };
            n += 1;
        }
        for button in 0..3 {
            let bit = 1 << button;
            if (buttons ^ self.buttons) & bit != 0 {
                let kind =
                    if buttons & bit != 0 { EventKind::ButtonDown } else { EventKind::ButtonUp };
                events[n] = Event { kind: kind as u32, code: button, x: nx, y: ny };
                n += 1;
            }
        }
        self.buttons = buttons;
        self.send(&events[..n]);
    }

    fn attach(&mut self, mem: Handle) -> i64 {
        if self.attached == MAX_SURFACES {
            return ENOMEM;
        }
        let addr = SURFACE_BASE + self.attached * SURFACE_WINDOW;
        match ipc::mem_map(mem, addr) {
            Ok(size) if size >= surface_size(self.width as u32, self.height as u32) => {}
            Ok(_) => return EINVAL,
            Err(e) => return e,
        }
        self.attached += 1;
        self.surface = Some(addr);
        self.events = None;
        println!("display: surface attached");
        0
    }
}

fn main() -> i32 {
    let [width, height, pitch, shifts] = libfoddi::start_args();
    if ipc::mem_map(FRAMEBUFFER, FB_ADDR).is_err() {
        println!("display: cannot map the framebuffer");
        return 1;
    }
    let shifts =
        ((shifts & 0xff) as u32, ((shifts >> 8) & 0xff) as u32, ((shifts >> 16) & 0xff) as u32);
    let mut s = Server {
        width: width as i32,
        height: height as i32,
        stride: pitch as usize / 4,
        shifts,
        native: shifts == (16, 8, 0),
        surface: None,
        attached: 0,
        events: None,
        x: width as i32 / 2,
        y: height as i32 / 2,
        buttons: 0,
    };
    s.copy(0, 0, s.width, s.height);
    s.draw_pointer();
    println!("display: ready ({width}x{height})");

    let mut msg = Message::new(0);
    loop {
        let Ok((token, badge)) = ipc::recv_badged(ENDPOINT, &mut msg) else { continue };
        let mut reply = Message::new(0);
        match msg.label {
            DISPLAY_INFO => {
                reply.data[0] = width;
                reply.data[1] = height;
            }
            DISPLAY_ATTACH if msg.cap != ipc::NO_CAP => {
                reply.label = s.attach(msg.cap as Handle) as u64;
            }
            DISPLAY_EVENTS if msg.cap != ipc::NO_CAP && s.surface.is_some() => {
                s.events = Some((msg.cap as Handle, msg.data[0]));
            }
            DISPLAY_PRESENT if s.surface.is_some() => {
                let [x, y, w, h] =
                    [msg.data[0], msg.data[1], msg.data[2], msg.data[3]].map(|v| v as i32);
                s.present(x, y, w, h);
            }
            INPUT_KEY if badge == BADGE_INPUT => {
                let e =
                    Event { kind: EventKind::Key as u32, code: msg.data[0] as u32, x: s.x, y: s.y };
                s.send(&[e]);
            }
            INPUT_MOUSE if badge == BADGE_INPUT => {
                s.mouse(msg.data[0] as i64, msg.data[1] as i64, msg.data[2]);
            }
            INPUT_KEY | INPUT_MOUSE => reply.label = EPERM as u64,
            _ => reply.label = EINVAL as u64,
        }
        let _ = ipc::reply(token, &reply);
    }
}
