//! Display server.
//!
//! Capabilities: 0 = its endpoint (RECV, SEND and GRANT, to mint client
//! capabilities), 1 = the framebuffer memory object.
//! Start arguments: width, height, pitch (bytes), colour shifts (R, G, B in
//! bytes 0..2).
//!
//! Programs create surfaces (windows, panels, popups) in shared memory and
//! present dirty rectangles. The server composes them in stacking order into
//! a back buffer, draws title bars, borders and shadows of windows, copies
//! the result to the framebuffer and draws the pointer on top. Input from
//! the PS/2 driver goes to the surface under the pointer or to the focused
//! one. Windows are moved by their title bar and minimized without the
//! program's help; maximizing and resizing by the edges ask the program to
//! redraw (ADR-0016).
//! Protocol: `docs/abi/display.md`; design: ADR-0008.

#![no_std]
#![no_main]

mod output;
mod pointer;

use core::sync::atomic::{AtomicU64, Ordering};

use output::Output;
use pointer::Cursor;

use foddi_gfx::fonts::Fonts;
use foddi_gfx::theme::{self, Appearance};
use foddi_gfx::ui::color;
use foddi_gfx::{Canvas, Color, Rect, frost, icon, icons, round_rect_coverage};
use foddi_keymap::Layout;
use libfoddi::display::*;
use libfoddi::ipc::{self, Handle, Message, rights};
use libfoddi::println;
use libfoddi::syscall::{self, EINVAL, ENOMEM, EPERM};

libfoddi::entry!(main);

/// Composition counters for the Task Manager (`DISPLAY_STATS`): frames
/// composed, pixels composed and time spent, in time-stamp counter ticks.
static FRAMES: AtomicU64 = AtomicU64::new(0);
static PIXELS: AtomicU64 = AtomicU64::new(0);
static BUSY: AtomicU64 = AtomicU64::new(0);

const ENDPOINT: Handle = 0;
const FRAMEBUFFER: Handle = 1;
const FB_ADDR: u64 = 0x1_0000_0000;
/// Client rings and surfaces are mapped from here, in slots of whole
/// 2 MiB steps. A slot is unmapped when its surface or client goes away
/// and reused by a later mapping that fits.
const MAP_BASE: u64 = 0x2_0000_0000;
const MAP_STEP: u64 = 0x20_0000;
/// Most freed slots remembered for reuse.
const MAX_FREE_SLOTS: usize = 64;

const MAX_CLIENTS: usize = 16;
const MAX_SURFACES: usize = 32;
/// First badge handed to programs started by the shell.
const FIRST_CLIENT_BADGE: u64 = 16;
/// The screen the desktop is on when no screen of the machine may show
/// it and no remote session has it (server mode, or no screen at all).
const PARKED_W: i32 = 1024;
const PARKED_H: i32 = 768;

/// Window frame look (Maestrale palette, desktop proportions).
const RADIUS: i32 = 10;
const SHADOW: i32 = 18;
const SHADOW_OFFSET: i32 = 6;
/// Caption buttons (minimize, maximize or restore, close) at the right end
/// of the title bar, as tall as the bar.
const BUTTON_W: i32 = 46;
const BUTTON_ICON: i32 = 16;
/// The band outside a resizable window's frame where the pointer grabs
/// an edge, and how far along an edge from a corner grabs the corner.
const GRIP: i32 = 6;
const CORNER: i32 = 16;
/// The smallest content a window can be resized to by its edges; a
/// program may answer with a larger minimum of its own.
const MIN_W: i32 = 160;
const MIN_H: i32 = 80;
/// Window edges, as bits.
const LEFT: u8 = 1;
const RIGHT: u8 = 2;
const TOP: u8 = 4;
const BOTTOM: u8 = 8;
/// Two presses on a title bar within this time are a double click.
const DOUBLE_CLICK_MS: u64 = 400;

#[derive(Clone, Copy)]
struct Client {
    badge: u64,
    ring: u64,
    /// Bytes mapped at `ring`.
    ring_size: u64,
    notify: Option<(Handle, u64)>,
}

#[derive(Clone, Copy)]
struct Surface {
    id: u32,
    owner: u64,
    addr: u64,
    /// Content rectangle on screen.
    rect: Rect,
    layer: u64,
    decorated: bool,
    popup: bool,
    /// A popup that takes the keyboard focus when shown.
    takes_focus: bool,
    alpha: bool,
    /// Frosted glass (`SURFACE_GLASS`): the rounded rectangle, in surface
    /// coordinates, below which the desktop is blurred, and its radius.
    glass: Option<(Rect, i32)>,
    visible: bool,
    /// Stacking order within the layer (higher is on top).
    z: u32,
    title: [u8; 32],
    title_len: usize,
    /// Keys without a key code are sent too (`FLAG_ALL_KEYS`).
    all_keys: bool,
    /// Showing it leaves the keyboard where it is (`FLAG_NO_FOCUS`).
    no_focus: bool,
    /// The program redraws at a new size when asked (`FLAG_RESIZABLE`).
    resizable: bool,
    /// Bytes of pixel memory mapped at `addr`.
    capacity: u64,
    /// Maximized: the content rectangle to go back to.
    restore: Option<Rect>,
    /// The content rectangle the program was asked to resize to.
    target: Option<Rect>,
    /// Resizing by the edges: the content rectangle the pointer asks for
    /// and the edges that move...
    want: Option<(Rect, u8)>,
    /// ...and the one sent with the last `Resize`, until the program
    /// answers. Only one request is out at a time, so a slow program is
    /// asked for the latest size once it answers.
    asked: Option<(Rect, u8)>,
    /// The smallest size the program answered with (its own minimum).
    min: (i32, i32),
    /// The server console's picture: shown on this machine's screens, no
    /// part of the desktop.
    console: bool,
    /// The pointer picture over the content (`SURFACE_CURSOR`).
    cursor: Cursor,
}

/// A button of the title bar.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Caption {
    Minimize,
    Maximize,
    Close,
}

const CAPTIONS: [Caption; 3] = [Caption::Minimize, Caption::Maximize, Caption::Close];

impl Surface {
    /// Whether a click at (x, y) is on the popup: on its frosted pane,
    /// which can be much smaller than the surface it moves in, or anywhere
    /// on a surface without one.
    fn holds(&self, x: i32, y: i32) -> bool {
        self.rect.contains(x, y)
            && self.glass.is_none_or(|(g, _)| {
                let edge = Rect::new(g.x - 1, g.y - 1, g.w + 2, g.h + 2);
                edge.contains(x - self.rect.x, y - self.rect.y)
            })
    }

    /// The window including title bar (decorated) or just the content.
    fn frame(&self) -> Rect {
        if self.decorated {
            let r = self.rect;
            Rect::new(r.x - 1, r.y - TITLE_HEIGHT, r.w + 2, r.h + TITLE_HEIGHT + 1)
        } else {
            self.rect
        }
    }

    /// Everything the surface may paint, shadow included.
    /// The glass pane on screen, if the surface has one.
    fn glass_rect(&self) -> Option<Rect> {
        let (g, _) = self.glass.filter(|_| self.alpha)?;
        let r = Rect::new(self.rect.x + g.x, self.rect.y + g.y, g.w, g.h).intersect(&self.rect);
        (!r.is_empty()).then_some(r)
    }

    fn footprint(&self) -> Rect {
        if !self.decorated {
            return self.rect;
        }
        let f = self.frame();
        Rect::new(f.x - SHADOW, f.y - SHADOW, f.w + 2 * SHADOW, f.h + 2 * SHADOW + SHADOW_OFFSET)
    }

    /// A caption button: they sit at the right end of the title bar, close
    /// last, between the border and the separator above the content.
    fn button(&self, b: Caption) -> Rect {
        let f = self.frame();
        let k = match b {
            Caption::Close => 1,
            Caption::Maximize => 2,
            Caption::Minimize => 3,
        };
        Rect::new(f.right() - 1 - k * BUTTON_W, f.y + 1, BUTTON_W, TITLE_HEIGHT - 2)
    }

    fn title(&self) -> &str {
        core::str::from_utf8(&self.title[..self.title_len]).unwrap_or("")
    }

    /// The edges (`LEFT`, `RIGHT`, `TOP`, `BOTTOM`) that desktop point
    /// (x, y) grabs: the frame's border and a band of `GRIP` pixels around
    /// it, near a corner both of its edges. Only resizable windows that
    /// are not maximized have them.
    fn edges(&self, x: i32, y: i32) -> u8 {
        if !self.decorated || !self.resizable || self.restore.is_some() {
            return 0;
        }
        let f = self.frame();
        let outer = Rect::new(f.x - GRIP, f.y - GRIP, f.w + 2 * GRIP, f.h + 2 * GRIP);
        let inner = Rect::new(f.x + 1, f.y + 1, f.w - 2, f.h - 2);
        if !outer.contains(x, y) || inner.contains(x, y) {
            return 0;
        }
        let mut e = 0;
        if x <= f.x {
            e |= LEFT;
        } else if x >= f.right() - 1 {
            e |= RIGHT;
        }
        if y <= f.y {
            e |= TOP;
        } else if y >= f.bottom() - 1 {
            e |= BOTTOM;
        }
        if e & (TOP | BOTTOM) != 0 && e & (LEFT | RIGHT) == 0 {
            if x < f.x + CORNER {
                e |= LEFT;
            } else if x >= f.right() - CORNER {
                e |= RIGHT;
            }
        }
        if e & (LEFT | RIGHT) != 0 && e & (TOP | BOTTOM) == 0 {
            if y < f.y + CORNER {
                e |= TOP;
            } else if y >= f.bottom() - CORNER {
                e |= BOTTOM;
            }
        }
        e
    }

    /// The pixel at desktop point (x, y), which must be inside `rect`.
    fn pixel(&self, x: i32, y: i32) -> u32 {
        let i = (y - self.rect.y) as usize * self.rect.w as usize + (x - self.rect.x) as usize;
        // SAFETY: the surface memory is mapped at `addr` and holds
        // rect.w * rect.h pixels (checked at creation); (x, y) is inside.
        unsafe { core::ptr::read_volatile((self.addr as *const u32).add(i)) }
    }
}

/// What the pointer is over.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Hit {
    None,
    Content(usize),
    Title(usize),
    Button(usize, Caption),
    /// The edges of a resizable window (bits of `LEFT`...).
    Edge(usize, u8),
}

/// The pointer picture for resizing by `edges`.
fn edge_cursor(edges: u8) -> Cursor {
    match edges {
        0 => Cursor::Arrow,
        LEFT | RIGHT => Cursor::ResizeEw,
        e if e == LEFT | TOP || e == RIGHT | BOTTOM => Cursor::ResizeNwse,
        e if e == RIGHT | TOP || e == LEFT | BOTTOM => Cursor::ResizeNesw,
        e if e & (LEFT | RIGHT) != 0 => Cursor::ResizeEw,
        _ => Cursor::ResizeNs,
    }
}

/// Logs the size a window got by its edges once the resize is over.
fn sized(s: &Surface) {
    let r = s.rect;
    println!("display: window '{}' resized to {}x{} at {},{}", s.title(), r.w, r.h, r.x, r.y);
}

/// A window being resized by its edges.
#[derive(Clone, Copy)]
struct Sizing {
    window: usize,
    edges: u8,
    /// Where the press was and the content rectangle at that moment.
    x: i32,
    y: i32,
    start: Rect,
}

struct Server {
    outputs: [Option<Output>; MAX_OUTPUTS],
    /// The GPU driver's endpoint, once it registered.
    gpu: Option<Handle>,
    /// Remote screens being listed by the remote desktop server, and the
    /// address of their damage ring (ADR-0063).
    remote_pending: [Option<Output>; MAX_OUTPUTS],
    remote_pending_ring: u64,
    /// The machine's own screens while the desktop is on remote ones.
    /// Places of screens kept by [`OUTPUT_CONFIGURE`] calls that said more
    /// would follow.
    staged: Option<[Option<Output>; MAX_OUTPUTS]>,
    local_outputs: Option<[Option<Output>; MAX_OUTPUTS]>,
    /// Server mode, or a machine without a screen: the desktop is never
    /// on this machine's screens. Between remote sessions it stays on
    /// this screen, which nobody sees.
    parked: Option<Output>,
    /// Eased pointer movement between screens.
    ease: bool,
    fonts: Fonts,
    clients: [Option<Client>; MAX_CLIENTS],
    surfaces: [Option<Surface>; MAX_SURFACES],
    next_id: u32,
    next_z: u32,
    next_badge: u64,
    slots: Slots,
    x: i32,
    y: i32,
    buttons: u64,
    focus: Option<usize>,
    /// Surface whose content got the button press (receives moves and the
    /// release even outside it).
    capture: Option<usize>,
    /// Window being dragged and the pointer offset from its content origin.
    drag: Option<(usize, i32, i32)>,
    /// Window being resized by its edges.
    sizing: Option<Sizing>,
    /// The pointer picture shown.
    cursor: Cursor,
    /// Caption button that got the button press.
    pressed: Option<(usize, Caption)>,
    /// The last press on a title bar, for double clicks: window, when the
    /// driver read it and when it was handled (milliseconds since boot).
    title_click: Option<(usize, u64, u64)>,
    /// When the input driver read the mouse event being handled
    /// (milliseconds since boot).
    input_time: u64,
    /// When the user last touched the keyboard or the mouse.
    last_input: u64,
    /// The screens are locked: the only surface that is shown and gets
    /// input (its id; ADR-0096).
    lock: Option<u32>,
    hover: Hit,
    placed: i32,
    /// The system clipboard: the server's own copy of the text (memory,
    /// address, mapped size), its length and sequence number.
    clip: Option<(Handle, u64, u64)>,
    clip_len: u64,
    clip_seq: u64,
    /// The keyboard layout that turns key positions into key codes.
    layout: Layout,
    /// The appearance code every program draws with (ADR-0031).
    appearance: u32,
}

fn map(next: &mut u64, mem: Handle) -> Result<(u64, u64), i64> {
    let addr = *next;
    let size = ipc::mem_map(mem, addr)?;
    *next += size.div_ceil(MAP_STEP).max(1) * MAP_STEP;
    Ok((addr, size))
}

/// Address space for client memory: fresh slots from a growing end, and
/// the slots of surfaces and clients that went away.
struct Slots {
    next: u64,
    /// Freed slots: (address, steps).
    free: [(u64, u64); MAX_FREE_SLOTS],
    free_count: usize,
}

impl Slots {
    /// Maps `mem`, expected to hold `expect` bytes, in a freed slot that
    /// fits, else at the end. Returns the address and the size mapped.
    fn map(&mut self, mem: Handle, expect: u64) -> Result<(u64, u64), i64> {
        let want = expect.div_ceil(MAP_STEP).max(1);
        if let Some(i) = (0..self.free_count).find(|&i| self.free[i].1 >= want) {
            let (addr, steps) = self.free[i];
            match ipc::mem_map(mem, addr) {
                Ok(size) if size.div_ceil(MAP_STEP).max(1) <= steps => {
                    // Keep what the mapping does not use.
                    let used = size.div_ceil(MAP_STEP).max(1);
                    self.free[i] = (addr + used * MAP_STEP, steps - used);
                    if used == steps {
                        self.free_count -= 1;
                        self.free[i] = self.free[self.free_count];
                    }
                    return Ok((addr, size));
                }
                // The object is larger than the program said: it does not
                // belong in this slot.
                Ok(_) => {
                    let _ = ipc::mem_unmap(addr);
                }
                Err(_) => {}
            }
        }
        map(&mut self.next, mem)
    }

    /// Unmaps the `size` bytes mapped at `addr` and keeps the slot for reuse.
    fn unmap(&mut self, addr: u64, size: u64) {
        if ipc::mem_unmap(addr).is_err() {
            return;
        }
        if self.free_count < MAX_FREE_SLOTS {
            self.free[self.free_count] = (addr, size.div_ceil(MAP_STEP).max(1));
            self.free_count += 1;
        }
    }
}

impl Server {
    // ---- outputs ------------------------------------------------------

    fn outputs(&self) -> impl Iterator<Item = &Output> + Clone {
        self.outputs.iter().flatten()
    }

    fn primary(&self) -> Rect {
        self.outputs()
            .find(|o| o.primary)
            .or(self.outputs().next())
            .map_or(Rect::default(), |o| o.rect)
    }

    /// The bounding box of all screens.
    fn bounds(&self) -> Rect {
        self.outputs().fold(Rect::default(), |acc, o| acc.union(&o.rect))
    }

    fn on_screen(&self, x: i32, y: i32) -> bool {
        self.outputs().any(|o| o.rect.contains(x, y))
    }

    /// Shows `r` (desktop coordinates) from the back buffers.
    fn flush(&self, r: Rect) {
        for o in self.outputs() {
            if !o.rect.intersect(&r).is_empty() {
                o.flush(r, self.x, self.y, self.cursor.shape());
            }
        }
    }

    fn pointer_rect(&self) -> Rect {
        let p = self.cursor.shape();
        Rect::new(self.x - p.hot_x, self.y - p.hot_y, p.width(), p.height())
    }

    /// Replaces the bootloader framebuffer by the GPU's outputs, placed
    /// left to right with the first one primary.
    fn attach_gpu(&mut self) {
        let Some(g) = self.gpu else { return };
        let mut msg = Message::new(gpu::GPU_OUTPUTS);
        if ipc::call(g, &mut msg).is_err() || msg.label != 0 {
            println!("display: the GPU did not list its outputs");
            return;
        }
        let mut new = [None; MAX_OUTPUTS];
        let mut x = 0;
        let count = (msg.data[0] as usize).min(MAX_OUTPUTS);
        for (i, &d) in msg.data[1..1 + count].iter().enumerate() {
            let (w, h) = (((d >> 16) & 0xffff) as i32, ((d >> 32) & 0xffff) as i32);
            if d & 1 == 0 || w <= 0 || h <= 0 {
                continue;
            }
            match self.gpu_output(g, i, Rect::new(x, 0, w, h)) {
                Ok(o) => {
                    new[i] = Some(o);
                    x += w;
                }
                Err(e) => println!("display: output {i} failed ({e})"),
            }
        }
        let Some(first) = new.iter_mut().flatten().next() else { return };
        first.primary = true;
        if self.parked.is_some() {
            // The desktop stays where it is: these show the console.
            self.local_outputs = Some(new);
            println!("display: the GPU's screens show the console, not the desktop");
            self.console_show();
            return;
        }
        self.outputs = new;
        let p = self.primary();
        (self.x, self.y) = (p.x + p.w / 2, p.y + p.h / 2);
        for o in self.outputs.iter().flatten() {
            let r = o.rect;
            println!("display: output {} at {},{} size {}x{}", o.index, r.x, r.y, r.w, r.h);
        }
        self.outputs_changed();
    }

    /// Buffers for GPU scanout `index`, handed to the driver.
    fn gpu_output(&mut self, g: Handle, index: usize, rect: Rect) -> Result<Output, i64> {
        let size = rect.w as u64 * rect.h as u64 * 4;
        let back = ipc::mem_create(size)?;
        let mapped = map(&mut self.slots.next, back);
        let _ = ipc::cap_close(back);
        let (back, _) = mapped?;
        let mem = ipc::mem_create(size)?;
        let (scan, _) = map(&mut self.slots.next, mem)?;
        let shared = ipc::cap_dup(mem, rights::READ | rights::WRITE | rights::GRANT)?;
        let _ = ipc::cap_close(mem);
        let mut msg = Message::new(gpu::GPU_SETUP);
        msg.cap = shared as u64;
        msg.data[..3].copy_from_slice(&[index as u64, rect.w as u64, rect.h as u64]);
        let sent = ipc::call(g, &mut msg);
        let _ = ipc::cap_close(shared);
        sent?;
        if msg.label != 0 {
            return Err(msg.label as i64);
        }
        Ok(Output {
            index,
            rect,
            primary: false,
            back,
            scan,
            stride: rect.w as usize,
            shifts: (16, 8, 0),
            gpu: Some(g),
            damage: 0,
        })
    }

    /// Moves the `n`-th output to (x, y) and optionally makes it primary.
    /// Screens may not overlap and must all be connected by touching edges.
    /// With `more` the place is only kept, until the call without it.
    fn configure(
        &mut self,
        n: usize,
        x: i32,
        y: i32,
        primary: bool,
        more: bool,
    ) -> Result<(), i64> {
        let slot =
            self.outputs.iter().enumerate().filter(|(_, o)| o.is_some()).nth(n).ok_or(EINVAL)?.0;
        // What was kept for later calls is for the screens there were then.
        let sizes = |o: &[Option<Output>; MAX_OUTPUTS]| o.map(|o| o.map(|o| (o.rect.w, o.rect.h)));
        let staged = self.staged.take().filter(|s| sizes(s) == sizes(&self.outputs));
        let mut new = self.outputs;
        for (new, staged) in new.iter_mut().zip(staged.iter().flatten()) {
            if let (Some(new), Some(staged)) = (new, staged) {
                (new.rect, new.primary) = (staged.rect, staged.primary);
            }
        }
        let o = new[slot].as_mut().unwrap();
        o.rect = Rect::new(x, y, o.rect.w, o.rect.h);
        if primary {
            for o in new.iter_mut().flatten() {
                o.primary = false;
            }
            new[slot].as_mut().unwrap().primary = true;
        }
        if more {
            self.staged = Some(new);
            return Ok(());
        }
        if !valid_layout(&new) {
            return Err(EINVAL);
        }
        self.outputs = new;
        self.rescue();
        self.outputs_changed();
        Ok(())
    }

    /// After the screens changed: the pointer and the windows left on no
    /// screen come back to the primary one, and maximized windows take
    /// the size of the screen they are on now.
    fn rescue(&mut self) {
        let p = self.primary();
        if !self.on_screen(self.x, self.y) {
            (self.x, self.y) = (p.x + p.w / 2, p.y + p.h / 2);
        }
        for s in self.surfaces.iter_mut().flatten() {
            if s.layer == LAYER_NORMAL
                && !self.outputs.iter().flatten().any(|o| !o.rect.intersect(&s.frame()).is_empty())
            {
                s.rect.x = p.x + (p.w - s.rect.w).max(0) / 2;
                s.rect.y = p.y + MENU_BAR_SPACE + TITLE_HEIGHT + 40;
                println!(
                    "display: window '{}' brought back to the main screen at {},{}",
                    s.title(),
                    s.rect.x,
                    s.rect.y
                );
            }
        }
        self.refit_maximized();
    }

    /// True while the desktop is on remote screens: this machine's own
    /// screens show a padlock and its keyboard and mouse do nothing.
    fn locked(&self) -> bool {
        self.local_outputs.is_some()
    }

    /// True while the desktop is on the screen nobody sees.
    fn is_parked(&self) -> bool {
        let first = self.outputs().next().map(|o| o.scan);
        self.parked.is_some_and(|p| first == Some(p.scan))
    }

    /// Draws the server console's picture on this machine's screens.
    fn console_show(&self) {
        if self.parked.is_none() {
            return;
        }
        let Some(local) = &self.local_outputs else { return };
        let Some(s) = self.surfaces.iter().flatten().find(|s| s.console && s.visible) else {
            return;
        };
        let (w, h) = (s.rect.w as usize, s.rect.h as usize);
        // SAFETY: the surface memory is mapped at `addr` and holds w * h
        // pixels (checked at creation).
        let picture = unsafe { core::slice::from_raw_parts(s.addr as *const u32, w * h) };
        for o in local.iter().flatten() {
            o.show(picture, w, h);
        }
    }

    // ---- remote screens (ADR-0063) ---------------------------------------

    /// Unmaps the buffers of remote screens and their damage ring.
    fn free_remote(&mut self, outputs: [Option<Output>; MAX_OUTPUTS], ring: u64) {
        for o in outputs.iter().flatten() {
            let size = o.rect.w as u64 * o.rect.h as u64 * 4;
            self.slots.unmap(o.scan, size);
            self.slots.unmap(o.back, size);
        }
        if ring != 0 {
            self.slots.unmap(ring, 4096);
        }
    }

    fn remote_begin(&mut self, ring: Handle) -> Result<(), i64> {
        let pending = core::mem::replace(&mut self.remote_pending, [None; MAX_OUTPUTS]);
        let old = core::mem::replace(&mut self.remote_pending_ring, 0);
        self.free_remote(pending, old);
        let (addr, size) = self.slots.map(ring, 4096)?;
        if size < 4096 {
            self.slots.unmap(addr, size);
            return Err(EINVAL);
        }
        self.remote_pending_ring = addr;
        Ok(())
    }

    fn remote_output(&mut self, mem: Handle, rect: Rect, primary: bool) -> Result<(), i64> {
        let index = self.remote_pending.iter().position(|o| o.is_none()).ok_or(ENOMEM)?;
        if self.remote_pending_ring == 0
            || !(320..=7680).contains(&rect.w)
            || !(320..=7680).contains(&rect.h)
        {
            return Err(EINVAL);
        }
        let size = rect.w as u64 * rect.h as u64 * 4;
        let (scan, mapped) = self.slots.map(mem, size)?;
        if mapped < size {
            self.slots.unmap(scan, mapped);
            return Err(EINVAL);
        }
        let back = ipc::mem_create(size).and_then(|m| {
            let r = self.slots.map(m, size);
            let _ = ipc::cap_close(m);
            r
        });
        let back = match back {
            Ok((addr, _)) => addr,
            Err(e) => {
                self.slots.unmap(scan, mapped);
                return Err(e);
            }
        };
        self.remote_pending[index] = Some(Output {
            index,
            rect,
            primary,
            back,
            scan,
            stride: rect.w as usize,
            shifts: (16, 8, 0),
            gpu: None,
            damage: self.remote_pending_ring,
        });
        Ok(())
    }

    fn remote_commit(&mut self) -> Result<(), i64> {
        let mut new = core::mem::replace(&mut self.remote_pending, [None; MAX_OUTPUTS]);
        let ring = core::mem::replace(&mut self.remote_pending_ring, 0);
        if new.iter().flatten().count() == 0 || !valid_layout(&new) {
            self.free_remote(new, ring);
            return Err(EINVAL);
        }
        // Exactly one primary screen: the first one marked, else the first.
        let primary = new.iter().position(|o| o.is_some_and(|o| o.primary)).unwrap_or(0);
        for (i, o) in new.iter_mut().enumerate() {
            if let Some(o) = o {
                o.primary = i == primary;
            }
        }
        let was_parked = self.is_parked();
        let old = core::mem::replace(&mut self.outputs, new);
        if was_parked {
            // The parked screen stays mapped for the time after the session.
            println!("display: the desktop goes from its parked screen to the remote session");
        } else if self.local_outputs.is_none() {
            // Nobody at this machine sees or steers the remote session.
            for o in old.iter().flatten() {
                o.lock();
            }
            println!("display: this machine's screens are locked during the remote session");
            self.local_outputs = Some(old);
        } else {
            // A new layout during a session replaces the previous one.
            let old_ring = old.iter().flatten().next().map_or(0, |o| o.damage);
            self.free_remote(old, old_ring);
        }
        let p = self.primary();
        (self.x, self.y) = (p.x + p.w / 2, p.y + p.h / 2);
        self.rescue();
        for o in self.outputs.iter().flatten() {
            let r = o.rect;
            println!("display: remote screen {} at {},{} size {}x{}", o.index, r.x, r.y, r.w, r.h);
        }
        self.outputs_changed();
        Ok(())
    }

    fn remote_end(&mut self) {
        let pending = core::mem::replace(&mut self.remote_pending, [None; MAX_OUTPUTS]);
        let ring = core::mem::replace(&mut self.remote_pending_ring, 0);
        self.free_remote(pending, ring);
        if let Some(parked) = self.parked {
            if self.is_parked() {
                return;
            }
            let mut back = [None; MAX_OUTPUTS];
            back[0] = Some(parked);
            let old = core::mem::replace(&mut self.outputs, back);
            let old_ring = old.iter().flatten().next().map_or(0, |o| o.damage);
            self.free_remote(old, old_ring);
            let p = self.primary();
            (self.x, self.y) = (p.x + p.w / 2, p.y + p.h / 2);
            self.rescue();
            println!("display: remote screens gone, the desktop waits on its parked screen");
            self.outputs_changed();
            return;
        }
        let Some(local) = self.local_outputs.take() else { return };
        let old = core::mem::replace(&mut self.outputs, local);
        let old_ring = old.iter().flatten().next().map_or(0, |o| o.damage);
        self.free_remote(old, old_ring);
        self.rescue();
        println!("display: remote screens gone, the desktop is back on this machine's screens");
        self.outputs_changed();
    }

    /// The remote pointer is at (x, y) of the desktop.
    fn pointer_at(&mut self, x: i32, y: i32, buttons: u64) {
        let b = self.bounds();
        let (nx, ny) = (x.clamp(b.x, b.right() - 1), y.clamp(b.y, b.bottom() - 1));
        if self.on_screen(nx, ny) && (nx, ny) != (self.x, self.y) {
            self.move_pointer(nx, ny);
        }
        let changed = buttons ^ self.buttons;
        self.buttons = buttons;
        for b in 0..3 {
            if changed & (1 << b) != 0 {
                self.button(b, buttons & (1 << b) != 0);
            }
        }
    }

    /// Redraws every screen and tells the shell.
    fn outputs_changed(&mut self) {
        for i in 0..MAX_OUTPUTS {
            if let Some(o) = self.outputs[i] {
                self.compose(o.rect);
            }
        }
        for i in 0..MAX_CLIENTS {
            if let Some(c) = self.clients[i] {
                self.send(c.badge, Event::new(EventKind::OutputsChanged, 0, 0, 0, 0));
            }
        }
    }

    /// Switches every program to another theme or mode: the window
    /// frames are redrawn here, the programs redraw their surfaces.
    fn set_appearance(&mut self, code: u32) {
        let a = Appearance::from_code(code);
        let moved = Appearance::from_code(self.appearance).taskbar.insets() != a.taskbar.insets();
        self.appearance = a.code();
        theme::set(a);
        println!("display: appearance {} {}", a.theme.id(), a.mode.id());
        if moved {
            self.refit_maximized();
        }
        for i in 0..MAX_OUTPUTS {
            if let Some(o) = self.outputs[i] {
                self.compose(o.rect);
            }
        }
        for i in 0..MAX_CLIENTS {
            if let Some(c) = self.clients[i] {
                let e = Event::new(EventKind::AppearanceChanged, 0, self.appearance, 0, 0);
                self.send(c.badge, e);
            }
        }
    }

    // ---- locked screens -----------------------------------------------

    /// Whether `s` is shown: visible, and not hidden by the lock.
    fn shown(&self, s: &Surface) -> bool {
        s.visible && self.lock.is_none_or(|id| id == s.id)
    }

    /// Who gets the keys: the locked screen's surface, else the focus.
    fn key_target(&self) -> Option<usize> {
        match self.lock {
            Some(id) => {
                self.surfaces.iter().position(|s| s.is_some_and(|s| s.id == id && s.visible))
            }
            None => self.focus,
        }
    }

    /// Locks every screen to the shell's surface `id`; 0 unlocks.
    fn set_lock(&mut self, id: u64) -> Result<(), i64> {
        let lock = match id {
            0 => None,
            id => Some(self.surfaces[self.find(BADGE_SHELL, id).ok_or(EINVAL)?].unwrap().id),
        };
        if lock.is_some() != self.lock.is_some() {
            println!("display: screens {}", if lock.is_some() { "locked" } else { "unlocked" });
        }
        self.lock = lock;
        // Nothing half done with the pointer goes on under the lock.
        self.capture = None;
        self.drag = None;
        self.sizing = None;
        self.pressed = None;
        self.title_click = None;
        self.hover = Hit::None;
        self.cursor = self.cursor_now();
        self.compose(self.bounds());
        Ok(())
    }

    // ---- composition --------------------------------------------------

    /// Surface indices from bottom to top.
    fn order(&self) -> ([usize; MAX_SURFACES], usize) {
        let mut order = [0; MAX_SURFACES];
        let mut n = 0;
        for (i, s) in self.surfaces.iter().enumerate() {
            // The console's picture is no part of the desktop.
            if s.is_some_and(|s| !s.console) {
                order[n] = i;
                n += 1;
            }
        }
        let key = |i: usize| {
            let s = self.surfaces[i].as_ref().unwrap();
            (s.layer, s.z)
        };
        // Insertion sort: few surfaces.
        for i in 1..n {
            let mut j = i;
            while j > 0 && key(order[j - 1]) > key(order[j]) {
                order.swap(j - 1, j);
                j -= 1;
            }
        }
        (order, n)
    }

    /// Tells remote screens that `to` is about to show what was (`dx`,
    /// `dy`) before it. Call it before composing the area.
    fn moved(&self, to: Rect, dx: i32, dy: i32) {
        if dx == 0 && dy == 0 {
            return;
        }
        for o in self.outputs.iter().flatten() {
            o.moved(to, dx, dy);
        }
    }

    /// Recomposes `r` (desktop coordinates) on every screen it touches
    /// and shows it.
    fn compose(&mut self, r: Rect) {
        let start = libfoddi::fs::tsc();
        let (order, n) = self.order();
        // Glass is blurred from what is below it, which is only on the
        // back buffer while the whole pane is being redrawn: grow the area
        // to every pane it touches (and the panes those touch).
        let mut r = r;
        for _ in 0..MAX_SURFACES {
            let mut grown = r;
            for s in self.surfaces.iter().flatten().filter(|s| self.shown(s)) {
                if let Some(g) = s.glass_rect().filter(|g| !g.intersect(&grown).is_empty()) {
                    grown = grown.union(&g);
                }
            }
            if grown == r {
                break;
            }
            r = grown;
        }
        for o in self.outputs.iter().flatten() {
            let area = r.intersect(&o.rect);
            if area.is_empty() {
                continue;
            }
            let (ox, oy) = (o.rect.x, o.rect.y);
            let local = Rect::new(area.x - ox, area.y - oy, area.w, area.h);
            let mut c = Canvas::new(o.back(), o.rect.w, o.rect.h, o.rect.w as usize);
            c.set_clip(local);
            let ground = if self.lock.is_some() { Color::hex(0) } else { color::desktop() };
            c.fill_rect(local, ground);
            for &i in &order[..n] {
                let s = self.surfaces[i].as_ref().unwrap();
                if !self.shown(s) || s.footprint().intersect(&area).is_empty() {
                    continue;
                }
                // Draw in this screen's coordinates.
                let mut t = *s;
                t.rect = Rect::new(s.rect.x - ox, s.rect.y - oy, s.rect.w, s.rect.h);
                if s.decorated {
                    let focused = self.focus == Some(i);
                    let over = match self.hover {
                        Hit::Button(h, b) if h == i => Some((b, self.pressed == Some((i, b)))),
                        _ => None,
                    };
                    draw_frame(&mut c, &t, focused, over, &self.fonts.medium14);
                }
                if let (Some(g), Some((_, radius))) = (t.glass_rect(), t.glass) {
                    // Too large for the working memory: plain translucency.
                    frost::frost(&mut c, g, radius, frost_scratch());
                }
                copy_content(&mut c, &t, local);
            }
            o.flush(area, self.x, self.y, self.cursor.shape());
            PIXELS.fetch_add(area.w as u64 * area.h as u64, Ordering::Relaxed);
        }
        FRAMES.fetch_add(1, Ordering::Relaxed);
        BUSY.fetch_add(libfoddi::fs::tsc().wrapping_sub(start), Ordering::Relaxed);
    }

    fn compose_surface(&mut self, i: usize) {
        if let Some(s) = self.surfaces[i] {
            self.compose(s.footprint());
        }
    }

    // ---- clients and events -------------------------------------------

    fn client(&mut self, badge: u64) -> Option<&mut Client> {
        self.clients.iter_mut().flatten().find(|c| c.badge == badge)
    }

    fn send(&mut self, badge: u64, mut e: Event) {
        let Some(c) = self.client(badge) else { return };
        e.time = syscall::uptime_ms() as u32;
        // SAFETY: the client's ring page is mapped at `c.ring`; the client
        // only writes `tail`.
        let ring = unsafe { &mut *(c.ring as *mut EventRing) };
        if ring.push(e)
            && let Some((n, bits)) = c.notify
        {
            let _ = ipc::notify_signal(n, bits);
        }
    }

    fn send_to(&mut self, i: usize, kind: EventKind, code: u32, x: i32, y: i32) {
        if let Some(s) = self.surfaces[i] {
            self.send(s.owner, Event::new(kind, s.id, code, x, y));
        }
    }

    fn windows_changed(&mut self) {
        self.send(BADGE_SHELL, Event::new(EventKind::WindowsChanged, 0, 0, 0, 0));
    }

    fn find(&self, owner: u64, id: u64) -> Option<usize> {
        self.surfaces.iter().position(|s| s.is_some_and(|s| s.id as u64 == id && s.owner == owner))
    }

    fn is_window(&self, i: usize) -> bool {
        self.surfaces[i].is_some_and(|s| s.layer == LAYER_NORMAL && s.decorated)
    }

    fn set_focus(&mut self, new: Option<usize>) {
        if new == self.focus {
            return;
        }
        let old = core::mem::replace(&mut self.focus, new);
        if let Some(o) = old {
            self.send_to(o, EventKind::Focus, 0, 0, 0);
            if self.is_window(o) {
                self.compose_surface(o);
            }
        }
        if let Some(n) = new {
            self.send_to(n, EventKind::Focus, 1, 0, 0);
        }
        self.windows_changed();
    }

    fn raise(&mut self, i: usize) {
        self.next_z += 1;
        if let Some(s) = self.surfaces[i].as_mut() {
            s.z = self.next_z;
        }
    }

    /// Focuses the top visible window, if any.
    fn focus_top_window(&mut self) {
        let (order, n) = self.order();
        let top = order[..n]
            .iter()
            .rev()
            .copied()
            .find(|&i| self.surfaces[i].is_some_and(|s| s.visible && s.layer == LAYER_NORMAL));
        self.set_focus(top);
    }

    fn show(&mut self, i: usize, visible: bool) {
        let Some(s) = self.surfaces[i].as_mut() else { return };
        s.visible = visible;
        if s.console {
            self.console_show();
            return;
        }
        let (layer, keyless) = (s.layer, s.no_focus || s.popup && !s.takes_focus);
        if visible && s.decorated && s.z == 0 {
            let f = s.frame();
            println!("display: window '{}' at {},{} size {}x{}", s.title(), f.x, f.y, f.w, f.h);
        }
        if visible {
            self.raise(i);
            if layer != LAYER_BACKGROUND && !keyless {
                self.set_focus(Some(i));
            }
            self.compose_surface(i);
        } else {
            self.compose_surface(i);
            if self.focus == Some(i) {
                self.focus = None;
                self.focus_top_window();
            }
            self.forget(i);
        }
        if self.is_window(i) {
            self.windows_changed();
        }
    }

    /// Drops pointer state that refers to surface `i`.
    fn forget(&mut self, i: usize) {
        if self.capture == Some(i) {
            self.capture = None;
        }
        if self.drag.is_some_and(|d| d.0 == i) {
            self.drag = None;
        }
        if self.sizing.is_some_and(|z| z.window == i) {
            self.sizing = None;
        }
        if self.pressed.is_some_and(|p| p.0 == i) {
            self.pressed = None;
        }
        if self.title_click.is_some_and(|t| t.0 == i) {
            self.title_click = None;
        }
        if matches!(self.hover, Hit::Content(h) | Hit::Title(h) | Hit::Button(h, _) | Hit::Edge(h, _) if h == i)
        {
            self.hover = Hit::None;
        }
    }

    fn destroy(&mut self, i: usize) {
        let was_window = self.is_window(i);
        let Some(s) = self.surfaces[i].take() else { return };
        self.forget(i);
        self.compose(s.footprint());
        // Nothing reads the pixels any more: give the memory back.
        self.slots.unmap(s.addr, s.capacity);
        if self.focus == Some(i) {
            self.focus = None;
            self.focus_top_window();
        }
        if was_window {
            self.windows_changed();
        }
    }

    /// The content rectangle of a window that fills the screen it is
    /// mostly on, above the taskbar on the main one.
    fn maximized_rect(&self, s: &Surface) -> Rect {
        let f = s.frame();
        let (cx, cy) = (f.x + f.w / 2, f.y + f.h / 2);
        let o =
            self.outputs().find(|o| o.rect.contains(cx, cy)).or(self.outputs().find(|o| o.primary));
        let Some(o) = o else { return s.rect };
        // The taskbar's edge of the main screen stays free (ADR-0069).
        let (top, bottom, left, right) = if o.primary {
            Appearance::from_code(self.appearance).taskbar.insets()
        } else {
            (0, 0, 0, 0)
        };
        let r = o.rect;
        Rect::new(
            r.x + 1 + left,
            r.y + top + TITLE_HEIGHT,
            r.w - 2 - left - right,
            r.h - TITLE_HEIGHT - top - bottom - 1,
        )
    }

    /// The taskbar moved: maximized windows follow the space it leaves.
    fn refit_maximized(&mut self) {
        for i in 0..MAX_SURFACES {
            let Some(s) = self.surfaces[i] else { continue };
            if s.restore.is_none() || !s.resizable {
                continue;
            }
            let target = self.maximized_rect(&s);
            if target == s.rect || target.w <= 0 || target.h <= 0 {
                continue;
            }
            self.surfaces[i].as_mut().unwrap().target = Some(target);
            self.send_to(i, EventKind::Resize, 0, target.w, target.h);
        }
    }

    /// Asks the program of a resizable window to fill the screen, or to go
    /// back to the size it had. The window changes when the program
    /// answers with `SURFACE_RESIZE`.
    fn toggle_maximize(&mut self, i: usize) {
        let Some(s) = self.surfaces[i] else { return };
        if !s.resizable || self.sizing.is_some_and(|z| z.window == i) {
            return;
        }
        let target = s.restore.unwrap_or_else(|| self.maximized_rect(&s));
        if target.w <= 0 || target.h <= 0 {
            return;
        }
        self.surfaces[i].as_mut().unwrap().target = Some(target);
        self.send_to(i, EventKind::Resize, 0, target.w, target.h);
    }

    /// The program redrew surface `i` at `w` x `h`, in new memory `mem` if
    /// the old one was too small.
    fn resize(&mut self, i: usize, w: i32, h: i32, mem: Option<Handle>) -> Result<(), i64> {
        let want = w.max(0) as u64 * h.max(0) as u64 * 4;
        let mapped = mem.map(|m| {
            let mapped = self.slots.map(m, want);
            let _ = ipc::cap_close(m);
            mapped
        });
        let new = match mapped {
            Some(m) => Some(m?),
            None => None,
        };
        let ok = w > 0 && h > 0 && w <= 4096 && h <= 4096 && self.surfaces[i].is_some();
        let (addr, capacity) = match (new, self.surfaces[i]) {
            (Some(n), _) => n,
            (None, Some(s)) => (s.addr, s.capacity),
            (None, None) => return Err(EINVAL),
        };
        if !ok || capacity < want {
            if let Some((a, c)) = new {
                self.slots.unmap(a, c);
            }
            return Err(EINVAL);
        }
        if let Some(old) = self.surfaces[i].filter(|_| new.is_some()) {
            // The program drew into the new memory: the old one is unused.
            self.slots.unmap(old.addr, old.capacity);
        }
        let held = self.sizing.is_some_and(|z| z.window == i);
        let s = self.surfaces[i].as_mut().unwrap();
        let before = s.footprint();
        (s.addr, s.capacity) = (addr, capacity);
        match s.target.take() {
            // The answer to a maximize or restore request.
            Some(t) if (t.w, t.h) == (w, h) => {
                s.restore = if s.restore.is_some() { None } else { Some(s.rect) };
                s.rect = t;
                println!(
                    "display: window '{}' {} at {},{} size {w}x{h}",
                    s.title(),
                    if s.restore.is_some() { "maximized" } else { "restored" },
                    t.x,
                    t.y
                );
            }
            _ => {
                match s.asked.take() {
                    // The answer to a resize by the edges: the edges that
                    // did not move stay where they are, also when the
                    // program chose another size (its minimum).
                    Some((a, edges)) => {
                        let x = if edges & LEFT != 0 { a.right() - w } else { a.x };
                        let y = if edges & TOP != 0 { a.bottom() - h } else { a.y };
                        s.rect = Rect::new(x, y, w, h);
                        if w > a.w {
                            s.min.0 = w;
                        }
                        if h > a.h {
                            s.min.1 = h;
                        }
                        if s.want.is_none() && !held {
                            // The last answer after the button went up.
                            sized(s);
                        }
                    }
                    None => s.rect = Rect::new(s.rect.x, s.rect.y, w, h),
                }
            }
        }
        let (after, visible) = (s.footprint(), s.visible);
        if self.drag.is_some_and(|d| d.0 == i) {
            self.drag = None;
        }
        // The pointer moved on while the program drew: ask for the latest.
        self.ask_size(i);
        if visible {
            // The pointer may now be over something else.
            self.hover = self.hit(self.x, self.y);
            self.compose(before.union(&after));
        }
        Ok(())
    }

    /// Sends `Resize` for the size the pointer asks window `i` to have,
    /// unless a request is already out or the window has that size.
    fn ask_size(&mut self, i: usize) {
        let Some(s) = self.surfaces[i].as_mut() else { return };
        if s.asked.is_some() {
            return;
        }
        let Some((r, edges)) = s.want.take() else { return };
        if r == s.rect {
            return;
        }
        s.asked = Some((r, edges));
        self.send_to(i, EventKind::Resize, u32::from(edges), r.w, r.h);
    }

    /// Where the window being resized should be for the pointer at (x, y):
    /// the moving edges follow it, no smaller than the minimum size and
    /// with the title bar below the menu bar.
    fn sizing_rect(&self, z: &Sizing, x: i32, y: i32) -> Rect {
        let r = z.start;
        let s = self.surfaces[z.window].unwrap();
        let (dx, dy) = (x - z.x, y - z.y);
        let (mut l, mut t, mut rt, mut b) = (r.x, r.y, r.right(), r.bottom());
        if z.edges & LEFT != 0 {
            l += dx;
        }
        if z.edges & RIGHT != 0 {
            rt += dx;
        }
        if z.edges & TOP != 0 {
            t = (t + dy).max(self.bounds().y + MENU_BAR_SPACE + TITLE_HEIGHT);
        }
        if z.edges & BOTTOM != 0 {
            b += dy;
        }
        let (min_w, min_h) = (MIN_W.max(s.min.0), MIN_H.max(s.min.1));
        let (max_w, max_h) = (4096, 4096);
        let w = (rt - l).clamp(min_w, max_w);
        let h = (b - t).clamp(min_h, max_h);
        if z.edges & LEFT != 0 {
            l = rt - w;
        }
        if z.edges & TOP != 0 {
            t = b - h;
        }
        Rect::new(l, t, w, h)
    }

    /// The pointer picture for what the pointer is over now.
    fn cursor_now(&self) -> Cursor {
        if let Some(z) = self.sizing {
            return edge_cursor(z.edges);
        }
        if self.drag.is_some() {
            return Cursor::Arrow;
        }
        if let Some(i) = self.capture {
            return self.surfaces[i].map_or(Cursor::Arrow, |s| s.cursor);
        }
        match self.hit(self.x, self.y) {
            Hit::Edge(_, e) => edge_cursor(e),
            Hit::Content(i) => self.surfaces[i].map_or(Cursor::Arrow, |s| s.cursor),
            _ => Cursor::Arrow,
        }
    }

    // ---- pointer --------------------------------------------------------

    fn hit(&self, x: i32, y: i32) -> Hit {
        let (order, n) = self.order();
        for &i in order[..n].iter().rev() {
            let s = self.surfaces[i].as_ref().unwrap();
            if !self.shown(s) {
                continue;
            }
            if s.layer == LAYER_NORMAL {
                let e = s.edges(x, y);
                if e != 0 {
                    return Hit::Edge(i, e);
                }
            }
            if !s.frame().contains(x, y) {
                continue;
            }
            // Fully transparent: clicks go to what is below. Not on a glass
            // pane, which is solid wherever its program has drawn it so
            // far: a program repaints its pane in place (the shell clears
            // the Start menu and draws it again when the pointer moves over
            // it), and a click that came in the middle of that would fall
            // through to the window or the desktop below.
            if s.alpha
                && s.rect.contains(x, y)
                && s.pixel(x, y) >> 24 == 0
                && !s.glass_rect().is_some_and(|g| g.contains(x, y))
            {
                continue;
            }
            if s.rect.contains(x, y) {
                return Hit::Content(i);
            }
            if let Some(b) = CAPTIONS.into_iter().find(|&b| s.button(b).contains(x, y)) {
                return Hit::Button(i, b);
            }
            return Hit::Title(i);
        }
        Hit::None
    }

    fn local(&self, i: usize) -> (i32, i32) {
        let r = self.surfaces[i].unwrap().rect;
        (self.x - r.x, self.y - r.y)
    }

    fn move_pointer(&mut self, nx: i32, ny: i32) {
        let old = self.pointer_rect();
        self.x = nx;
        self.y = ny;
        self.cursor = self.cursor_now();
        self.flush(old.union(&self.pointer_rect()));

        if let Some(z) = self.sizing {
            let r = self.sizing_rect(&z, nx, ny);
            if let Some(s) = self.surfaces[z.window].as_mut() {
                s.want = Some((r, z.edges));
            }
            self.ask_size(z.window);
            return;
        }
        if let Some((i, ox, oy)) = self.drag {
            let Some(s) = self.surfaces[i] else { return };
            let before = s.footprint();
            let b = self.bounds();
            let x = (nx - ox).clamp(b.x + 80 - s.rect.w, b.right() - 80);
            let y = (ny - oy)
                .clamp(b.y + MENU_BAR_SPACE + TITLE_HEIGHT, b.bottom() - TASKBAR_SPACE - 8);
            self.surfaces[i].as_mut().unwrap().rect = Rect::new(x, y, s.rect.w, s.rect.h);
            let after = self.surfaces[i].unwrap().footprint();
            // The frame without its shadow, which changes with what is
            // under it.
            self.moved(self.surfaces[i].unwrap().frame(), x - s.rect.x, y - s.rect.y);
            self.compose(before.union(&after));
            return;
        }
        if let Some(i) = self.capture {
            let (lx, ly) = self.local(i);
            self.send_to(i, EventKind::MouseMove, 0, lx, ly);
            return;
        }
        let hit = self.hit(nx, ny);
        if hit != self.hover {
            let old = core::mem::replace(&mut self.hover, hit);
            if let Hit::Content(o) = old
                && hit != Hit::Content(o)
            {
                self.send_to(o, EventKind::Leave, 0, 0, 0);
            }
            if let Hit::Button(o, b) = old {
                self.compose(self.surfaces[o].map_or(Rect::default(), |s| s.button(b)));
            }
            if let Hit::Button(n, b) = hit {
                self.compose(self.surfaces[n].unwrap().button(b));
            }
        }
        if let Hit::Content(i) = hit {
            let (lx, ly) = self.local(i);
            self.send_to(i, EventKind::MouseMove, 0, lx, ly);
        }
    }

    fn button(&mut self, button: u32, down: bool) {
        if down {
            // A click outside an open popup closes it.
            for i in 0..MAX_SURFACES {
                if let Some(s) = self.surfaces[i]
                    && s.popup
                    && self.shown(&s)
                    && !s.holds(self.x, self.y)
                {
                    self.show(i, false);
                    self.send_to(i, EventKind::Dismissed, 0, 0, 0);
                }
            }
            let hit = self.hit(self.x, self.y);
            let target = match hit {
                Hit::Content(i) | Hit::Title(i) | Hit::Button(i, _) | Hit::Edge(i, _) => Some(i),
                Hit::None => None,
            };
            if let Some(i) = target
                && self.surfaces[i].is_some_and(|s| s.layer == LAYER_NORMAL)
            {
                let (order, n) = self.order();
                let on_top = order[..n].last() == Some(&i);
                let focused = self.focus == Some(i);
                self.raise(i);
                self.set_focus(Some(i));
                if !on_top || !focused {
                    self.compose_surface(i);
                }
            }
            match hit {
                Hit::Button(i, b) if button == 0 => {
                    self.pressed = Some((i, b));
                    self.compose(self.surfaces[i].unwrap().button(b));
                }
                Hit::Title(i) if button == 0 => {
                    // Timed from when the driver read each press, or from
                    // when the first one was handled here: a driver that
                    // waited for this server while it was busy reads the
                    // second press late.
                    let now = self.input_time;
                    let double = self.title_click.is_some_and(|(w, read, handled)| {
                        w == i
                            && (now.saturating_sub(read) <= DOUBLE_CLICK_MS
                                || now.saturating_sub(handled) <= DOUBLE_CLICK_MS)
                    });
                    let s = self.surfaces[i].unwrap();
                    if double {
                        // Like the maximize button.
                        self.title_click = None;
                        self.toggle_maximize(i);
                    } else {
                        self.title_click = Some((i, now, syscall::uptime_ms()));
                        // A maximized window stays where it is.
                        if s.restore.is_none() {
                            self.drag = Some((i, self.x - s.rect.x, self.y - s.rect.y));
                        }
                    }
                }
                Hit::Edge(i, edges) if button == 0 => {
                    let s = self.surfaces[i].unwrap();
                    self.sizing =
                        Some(Sizing { window: i, edges, x: self.x, y: self.y, start: s.rect });
                    self.title_click = None;
                }
                Hit::Content(i) => {
                    self.capture = Some(i);
                    let (lx, ly) = self.local(i);
                    self.send_to(i, EventKind::ButtonDown, button, lx, ly);
                }
                _ => {}
            }
        } else {
            if button == 0 {
                self.drag = None;
                if let Some(z) = self.sizing.take() {
                    if let Some(s) = self.surfaces[z.window]
                        && s.want.is_none()
                        && s.asked.is_none()
                    {
                        sized(&s);
                    }
                    let old = self.pointer_rect();
                    self.cursor = self.cursor_now();
                    self.flush(old.union(&self.pointer_rect()));
                }
                if let Some((i, b)) = self.pressed.take() {
                    let r = self.surfaces[i].unwrap().button(b);
                    self.compose(r);
                    if r.contains(self.x, self.y) {
                        match b {
                            Caption::Close => self.send_to(i, EventKind::Close, 0, 0, 0),
                            Caption::Minimize => {
                                println!(
                                    "display: window '{}' minimized",
                                    self.surfaces[i].unwrap().title()
                                );
                                // Tell the program, which may keep a state
                                // of its own (Windows programs do).
                                self.send_to(i, EventKind::Focus, 2, 0, 0);
                                self.show(i, false);
                            }
                            Caption::Maximize => self.toggle_maximize(i),
                        }
                    }
                }
            }
            if let Some(i) = self.capture {
                let (lx, ly) = self.local(i);
                self.send_to(i, EventKind::ButtonUp, button, lx, ly);
                if self.buttons == 0 {
                    self.capture = None;
                }
            }
        }
    }

    fn mouse(&mut self, dx: i64, dy: i64, buttons: u64) {
        let (mut nx, mut ny) = ((self.x as i64 + dx) as i32, (self.y as i64 + dy) as i32);
        if !self.on_screen(nx, ny) {
            // Crossing only where screens touch: otherwise stay on the
            // current screen, sliding along its edge.
            let cur = self
                .outputs()
                .find(|o| o.rect.contains(self.x, self.y))
                .map_or(self.primary(), |o| o.rect);
            let (cx, cy) = (nx.clamp(cur.x, cur.right() - 1), ny.clamp(cur.y, cur.bottom() - 1));
            if self.on_screen(nx, cy) {
                ny = cy;
            } else if self.on_screen(cx, ny) {
                nx = cx;
            } else if let Some(p) = self.ease.then(|| self.eased(cur, nx, ny)).flatten() {
                (nx, ny) = p;
            } else {
                (nx, ny) = (cx, cy);
            }
        }
        if (nx, ny) != (self.x, self.y) {
            self.move_pointer(nx, ny);
            if (nx, ny) == (0, 0) {
                // The boot tests start each click from this corner and wait
                // for this line (tools/qemu-keys.py).
                println!("display: pointer in the top left corner");
            }
        }
        let changed = buttons ^ self.buttons;
        self.buttons = buttons;
        for b in 0..3 {
            if changed & (1 << b) != 0 {
                self.button(b, buttons & (1 << b) != 0);
            }
        }
    }

    /// Where the pointer lands when it leaves `cur` towards (x, y) but no
    /// screen is there: the nearest point of a screen sharing the edge it
    /// crossed, if any.
    fn eased(&self, cur: Rect, x: i32, y: i32) -> Option<(i32, i32)> {
        let across = |o: &Rect| {
            (x >= cur.right() && o.x == cur.right())
                || (x < cur.x && o.right() == cur.x)
                || (y >= cur.bottom() && o.y == cur.bottom())
                || (y < cur.y && o.bottom() == cur.y)
        };
        let distance = |o: &Rect| {
            let dx = (o.x - x).max(x - (o.right() - 1)).max(0) as i64;
            let dy = (o.y - y).max(y - (o.bottom() - 1)).max(0) as i64;
            dx * dx + dy * dy
        };
        self.outputs()
            .map(|o| o.rect)
            .filter(across)
            .min_by_key(distance)
            .map(|o| (x.clamp(o.x, o.right() - 1), y.clamp(o.y, o.bottom() - 1)))
    }

    /// Sends wheel steps to the surface under the pointer (or the one
    /// holding the pointer while a button is down).
    fn wheel(&mut self, steps: i64) {
        if steps == 0 {
            return;
        }
        let target = self.capture.or(match self.hit(self.x, self.y) {
            Hit::Content(i) => Some(i),
            _ => None,
        });
        if let Some(i) = target {
            let (lx, ly) = self.local(i);
            self.send_to(i, EventKind::Scroll, steps as i32 as u32, lx, ly);
        }
    }

    /// A key press: its code, and which key it was (`Event::position`).
    fn key(&mut self, code: u32, position: u32) {
        if self.lock.is_some() {
            if let Some(i) = self.key_target() {
                self.send_key(i, EventKind::Key, code, position);
            }
            return;
        }
        if code == key::ASK_CLAUDE || code == key::OPEN_START || code == key::TALK {
            // A system shortcut: the shell handles it, whatever has the focus.
            self.send(BADGE_SHELL, Event::new(EventKind::Key, 0, code, 0, 0));
            return;
        }
        // An open popup of the shell (the Start menu, which searches as the
        // user types) takes the keys.
        let (order, n) = self.order();
        let popup = order[..n].iter().rev().copied().find(|&i| {
            self.surfaces[i].is_some_and(|s| s.visible && s.popup && s.owner == BADGE_SHELL)
        });
        if let Some(i) = popup.or(self.focus) {
            self.send_key(i, EventKind::Key, code, position);
        }
    }

    /// A key was released: the focused window hears of it (games follow
    /// held keys). System shortcuts and the shell's popups only act on
    /// presses.
    fn key_up(&mut self, code: u32, position: u32) {
        if let Some(i) = self.key_target() {
            self.send_key(i, EventKind::KeyUp, code, position);
        }
    }

    /// A key without a key code, for a focused window that asked for all
    /// keys (`FLAG_ALL_KEYS`).
    fn unnamed_key(&mut self, position: u32, released: bool) {
        if let Some(i) = self.key_target()
            && self.surfaces[i].is_some_and(|s| s.all_keys)
        {
            let kind = if released { EventKind::KeyUp } else { EventKind::Key };
            self.send_key(i, kind, 0, position);
        }
    }

    fn send_key(&mut self, i: usize, kind: EventKind, code: u32, position: u32) {
        if let Some(s) = self.surfaces[i] {
            let mut e = Event::new(kind, s.id, code, self.x, self.y);
            e.position = position;
            self.send(s.owner, e);
        }
    }

    // ---- requests -------------------------------------------------------

    fn create(&mut self, badge: u64, msg: &Message) -> Result<u64, i64> {
        let (w, h) = unpack(msg.data[0]);
        let (mut x, mut y) = unpack(msg.data[1]);
        if w <= 0 || h <= 0 || w > 4096 || h > 4096 || msg.cap == ipc::NO_CAP {
            return Err(EINVAL);
        }
        let slot = self.surfaces.iter().position(|s| s.is_none()).ok_or(ENOMEM)?;
        let mem = msg.cap as Handle;
        let mapped = self.slots.map(mem, w as u64 * h as u64 * 4);
        let _ = ipc::cap_close(mem);
        let (addr, capacity) = mapped?;
        if capacity < w as u64 * h as u64 * 4 {
            self.slots.unmap(addr, capacity);
            return Err(EINVAL);
        }
        let layer = (msg.data[2] & 0xff).min(LAYER_TOP);
        let decorated = msg.data[2] & FLAG_DECORATED != 0;
        if x == PLACE_AUTO || y == PLACE_AUTO {
            let k = self.placed % 6;
            self.placed += 1;
            let p = self.primary();
            // Keep clear of the taskbar wherever it is (ADR-0069); at the
            // bottom that is the space windows always left free.
            let (top, bottom, left, right) =
                Appearance::from_code(self.appearance).taskbar.insets();
            let top = MENU_BAR_SPACE.max(top) + TITLE_HEIGHT + 12;
            let bottom = if bottom > 0 { TASKBAR_SPACE.max(bottom) } else { 16 };
            x = p.x + (p.w - w) / 2 - 150 + k * 36;
            y = p.y + (p.h - TASKBAR_SPACE - h) / 2 - 20 + k * 30;
            x = x.clamp(p.x + left + 16, (p.right() - right - w - 16).max(p.x + left + 16));
            y = y.clamp(p.y + top, (p.bottom() - bottom - 8 - h).max(p.y + top));
        }
        self.next_id += 1;
        self.surfaces[slot] = Some(Surface {
            id: self.next_id,
            owner: badge,
            addr,
            rect: Rect::new(x, y, w, h),
            layer,
            decorated,
            popup: msg.data[2] & FLAG_POPUP != 0,
            takes_focus: msg.data[2] & FLAG_FOCUS != 0,
            alpha: msg.data[2] & FLAG_ALPHA != 0,
            glass: None,
            visible: false,
            z: 0,
            title: [0; 32],
            title_len: 0,
            resizable: decorated && msg.data[2] & FLAG_RESIZABLE != 0,
            all_keys: msg.data[2] & FLAG_ALL_KEYS != 0,
            no_focus: msg.data[2] & FLAG_NO_FOCUS != 0,
            capacity,
            restore: None,
            target: None,
            want: None,
            asked: None,
            min: (0, 0),
            console: badge == BADGE_CONSOLE,
            cursor: Cursor::Arrow,
        });
        Ok(self.next_id as u64)
    }

    /// Replaces the clipboard with the `len` bytes at the start of memory
    /// object `src` (none: empties it), keeping a copy of its own.
    fn set_clipboard(&mut self, src: Option<Handle>, len: u64) -> Result<(), i64> {
        if len > CLIPBOARD_MAX || (len > 0 && src.is_none()) {
            return Err(EINVAL);
        }
        if let Some((mem, addr, size)) = self.clip.take() {
            self.slots.unmap(addr, size);
            let _ = ipc::cap_close(mem);
        }
        self.clip_len = 0;
        self.clip_seq += 1;
        let Some(src) = src.filter(|_| len > 0) else { return Ok(()) };
        let (from, from_size) = self.slots.map(src, len)?;
        let copy = (|| {
            if from_size < len {
                return Err(EINVAL);
            }
            let mem = ipc::mem_create(len.div_ceil(4096) * 4096)?;
            match self.slots.map(mem, len) {
                Ok((to, size)) => {
                    // SAFETY: `from` maps at least `len` bytes of the
                    // client's object, `to` at least `len` bytes of ours.
                    unsafe {
                        core::ptr::copy_nonoverlapping(
                            from as *const u8,
                            to as *mut u8,
                            len as usize,
                        )
                    };
                    Ok((mem, to, size))
                }
                Err(e) => {
                    let _ = ipc::cap_close(mem);
                    Err(e)
                }
            }
        })();
        self.slots.unmap(from, from_size);
        self.clip = Some(copy?);
        self.clip_len = len;
        Ok(())
    }

    fn handle(&mut self, badge: u64, msg: &Message, reply: &mut Message) -> Result<(), i64> {
        let shell = badge == BADGE_SHELL;
        let system = shell || badge & BADGE_SYSTEM != 0;
        let surface = |s: &Server| s.find(badge, msg.data[0]).ok_or(EINVAL);
        if matches!(msg.label, INPUT_KEY | INPUT_MOUSE | INPUT_POINTER | INPUT_CODE)
            && matches!(badge, BADGE_INPUT | BADGE_REMOTE)
        {
            self.last_input = syscall::uptime_ms();
        }
        match msg.label {
            DISPLAY_HELLO if msg.cap != ipc::NO_CAP && badge != BADGE_INPUT => {
                let mem = msg.cap as Handle;
                let slot =
                    match self.clients.iter().position(|c| c.is_some_and(|c| c.badge == badge)) {
                        Some(i) => Some(i),
                        None => self.clients.iter().position(|c| c.is_none()),
                    };
                let Some(slot) = slot else {
                    let _ = ipc::cap_close(mem);
                    return Err(ENOMEM);
                };
                let mapped = self.slots.map(mem, 4096);
                let _ = ipc::cap_close(mem);
                let (ring, ring_size) = mapped?;
                if ring_size < 4096 {
                    self.slots.unmap(ring, ring_size);
                    return Err(EINVAL);
                }
                // A program that says hello again replaces its old ring.
                if let Some(old) =
                    self.clients[slot].replace(Client { badge, ring, ring_size, notify: None })
                {
                    self.slots.unmap(old.ring, old.ring_size);
                    if let Some((n, _)) = old.notify {
                        let _ = ipc::cap_close(n);
                    }
                    if shell {
                        // The shell was restarted: what the old one drew
                        // (a lock screen, perhaps) goes; a lock stays.
                        for i in 0..MAX_SURFACES {
                            if self.surfaces[i].is_some_and(|s| s.owner == badge) {
                                self.destroy(i);
                            }
                        }
                    }
                }
                // The console draws for this machine's first screen (none:
                // 0 x 0), everybody else for the desktop's primary one.
                let local = self.local_outputs.as_ref().filter(|_| badge == BADGE_CONSOLE);
                let p = match local {
                    Some(l) => l.iter().flatten().next().map_or(Rect::default(), |o| o.rect),
                    None => self.primary(),
                };
                reply.data[0] = p.w as u64;
                reply.data[1] = p.h as u64;
                reply.data[2] = self.appearance as u64;
            }
            DISPLAY_EVENTS if msg.cap != ipc::NO_CAP => {
                let n = msg.cap as Handle;
                let c = self.client(badge).ok_or(EINVAL)?;
                if let Some((old, _)) = c.notify.replace((n, msg.data[0])) {
                    let _ = ipc::cap_close(old);
                }
            }
            SURFACE_CREATE if self.client(badge).is_some() => {
                reply.data[0] = self.create(badge, msg)?;
            }
            SURFACE_TITLE => {
                let i = surface(self)?;
                let n = (msg.data[1] as usize).min(32);
                let s = self.surfaces[i].as_mut().unwrap();
                for (k, w) in msg.data[2..6].iter().enumerate() {
                    s.title[k * 8..k * 8 + 8].copy_from_slice(&w.to_le_bytes());
                }
                s.title_len = n;
                if s.visible && s.decorated {
                    let f = s.frame();
                    self.compose(Rect::new(f.x, f.y, f.w, TITLE_HEIGHT));
                }
                if self.is_window(i) {
                    self.windows_changed();
                }
            }
            SURFACE_PRESENT => {
                let i = surface(self)?;
                let s = self.surfaces[i].unwrap();
                let [x, y, w, h] =
                    [msg.data[1], msg.data[2], msg.data[3], msg.data[4]].map(|v| v as i32);
                if s.console {
                    self.console_show();
                } else if s.visible {
                    let r = Rect::new(s.rect.x + x, s.rect.y + y, w, h).intersect(&s.rect);
                    // Scrolled content: what stays in the rectangle
                    // after the move can be a copy on remote screens.
                    let (dx, dy) = unpack(msg.data[5]);
                    if dx.abs() < r.w && dy.abs() < r.h {
                        let kept = r.intersect(&Rect::new(r.x + dx, r.y + dy, r.w, r.h));
                        self.moved(kept, dx, dy);
                    }
                    self.compose(r);
                }
            }
            SURFACE_SHOW => {
                let i = surface(self)?;
                self.show(i, msg.data[1] != 0);
            }
            SURFACE_MOVE => {
                let i = surface(self)?;
                let (x, y) = unpack(msg.data[1]);
                let s = self.surfaces[i].as_mut().unwrap();
                let before = s.footprint();
                s.rect = Rect::new(x, y, s.rect.w, s.rect.h);
                let (after, visible) = (s.footprint(), s.visible);
                if visible {
                    let frame = self.surfaces[i].unwrap().frame();
                    self.moved(frame, after.x - before.x, after.y - before.y);
                    self.compose(before.union(&after));
                }
            }
            SURFACE_GLASS => {
                let i = surface(self)?;
                let ((x, y), (w, h)) = (unpack(msg.data[1]), unpack(msg.data[2]));
                let radius = (msg.data[3] as i32).clamp(0, 4096);
                let s = self.surfaces[i].as_mut().unwrap();
                let before = s.glass;
                // Clip to the surface: a program gets glass under itself only,
                // and no later sum of coordinates can overflow.
                const FAR: i32 = 16384;
                let own = Rect::new(0, 0, s.rect.w, s.rect.h);
                let pane = Rect::new(
                    x.clamp(-FAR, FAR),
                    y.clamp(-FAR, FAR),
                    w.clamp(0, FAR),
                    h.clamp(0, FAR),
                )
                .intersect(&own);
                s.glass = (!pane.is_empty() && s.alpha).then_some((pane, radius));
                if s.visible && s.glass != before {
                    self.compose_surface(i);
                }
            }
            SURFACE_DESTROY => {
                let i = surface(self)?;
                self.destroy(i);
            }
            SURFACE_CURSOR => {
                let i = surface(self)?;
                let shape = Cursor::from_code(msg.data[1]);
                let s = self.surfaces[i].as_mut().unwrap();
                if s.cursor != shape {
                    s.cursor = shape;
                    println!("display: window '{}' pointer {}", s.title(), shape.name());
                    let old = self.pointer_rect();
                    self.cursor = self.cursor_now();
                    self.flush(old.union(&self.pointer_rect()));
                }
            }
            SURFACE_RESIZE => {
                let mem = (msg.cap != ipc::NO_CAP).then_some(msg.cap as Handle);
                let Ok(i) = surface(self) else {
                    if let Some(m) = mem {
                        let _ = ipc::cap_close(m);
                    }
                    return Err(EINVAL);
                };
                let (w, h) = unpack(msg.data[1]);
                self.resize(i, w, h, mem)?;
            }
            WINDOW_LIST if shell => {
                let (order, n) = self.order();
                let windows = order[..n].iter().copied().filter(|&i| self.is_window(i));
                if let Some(i) = windows.clone().nth(msg.data[0] as usize) {
                    let s = self.surfaces[i].unwrap();
                    reply.data[0] = s.id as u64;
                    reply.data[1] = (self.focus == Some(i)) as u64
                        | (s.visible as u64) << 1
                        | (s.title_len as u64) << 8
                        | (s.owner & 0xffff_ffff) << 32;
                    for (k, w) in s.title.chunks(8).enumerate() {
                        reply.data[2 + k] = u64::from_le_bytes(w.try_into().unwrap());
                    }
                }
            }
            WINDOW_ACTIVATE if shell => {
                let i = self
                    .surfaces
                    .iter()
                    .position(|s| s.is_some_and(|s| s.id as u64 == msg.data[0]))
                    .filter(|&i| self.is_window(i))
                    .ok_or(EINVAL)?;
                let s = self.surfaces[i].unwrap();
                if s.visible && self.focus == Some(i) {
                    self.show(i, false);
                } else {
                    if !s.visible {
                        println!("display: window '{}' shown", s.title());
                    }
                    self.show(i, true);
                }
            }
            CLIENT_NEW if shell => {
                let badge = self.next_badge | ((msg.data[0] & 1) * BADGE_SYSTEM);
                self.next_badge += 1;
                let cap = ipc::cap_mint(ENDPOINT, rights::SEND | rights::GRANT, badge)?;
                reply.cap = cap as u64;
                reply.data[0] = badge;
            }
            CLIENT_SUMMON if shell => {
                self.client(msg.data[0]).ok_or(EINVAL)?;
                let ((x, y), (w, h)) = (unpack(msg.data[1]), unpack(msg.data[2]));
                let size = (w.clamp(0, 0xffff) as u32) << 16 | h.clamp(0, 0xffff) as u32;
                let mut e = Event::new(EventKind::Summon, 0, size, x, y);
                e.position = msg.data[3] as u32;
                self.send(msg.data[0], e);
            }
            CLIENT_GONE if shell => {
                let gone = msg.data[0];
                for i in 0..MAX_SURFACES {
                    if self.surfaces[i].is_some_and(|s| s.owner == gone) {
                        self.destroy(i);
                    }
                }
                if let Some(slot) =
                    self.clients.iter().position(|c| c.is_some_and(|c| c.badge == gone))
                {
                    let c = self.clients[slot].take().unwrap();
                    if let Some((n, _)) = c.notify {
                        let _ = ipc::cap_close(n);
                    }
                    self.slots.unmap(c.ring, c.ring_size);
                }
            }
            OUTPUT_LIST => {
                if let Some(o) = self.outputs().nth(msg.data[0] as usize) {
                    reply.data[0] = 1;
                    reply.data[1] = pack(o.rect.x, o.rect.y);
                    reply.data[2] = pack(o.rect.w, o.rect.h);
                    reply.data[3] =
                        o.primary as u64 | (self.ease as u64) << 1 | (self.locked() as u64) << 2;
                }
            }
            DISPLAY_STATS => {
                let get = |c: &AtomicU64| c.load(Ordering::Relaxed);
                reply.data[0] = get(&FRAMES);
                reply.data[1] = get(&PIXELS);
                reply.data[2] = get(&BUSY);
                reply.data[3] = self.gpu.is_some() as u64;
                reply.data[4] = self.outputs().count() as u64;
            }
            OUTPUT_CONFIGURE if system => {
                let (x, y) = unpack(msg.data[1]);
                let (primary, more) = (msg.data[2] & 1 != 0, msg.data[2] & 2 != 0);
                self.configure(msg.data[0] as usize, x, y, primary, more)?;
            }
            POINTER_EASE if system => {
                self.ease = msg.data[0] & 1 != 0;
                println!(
                    "display: eased pointer movement {}",
                    if self.ease { "on" } else { "off" }
                );
                self.outputs_changed();
            }
            SCREEN_LOCK if shell => self.set_lock(msg.data[0])?,
            INPUT_IDLE if shell => {
                reply.data[0] = syscall::uptime_ms().saturating_sub(self.last_input);
            }
            APPEARANCE_SET if system => self.set_appearance(msg.data[0] as u32),
            GPU_REGISTER if badge == BADGE_GPU && msg.cap != ipc::NO_CAP && self.gpu.is_none() => {
                self.gpu = Some(msg.cap as Handle);
            }
            REMOTE_BEGIN if badge == BADGE_REMOTE && msg.cap != ipc::NO_CAP => {
                let cap = msg.cap as Handle;
                let result = self.remote_begin(cap);
                let _ = ipc::cap_close(cap);
                result?;
            }
            REMOTE_OUTPUT if badge == BADGE_REMOTE && msg.cap != ipc::NO_CAP => {
                let cap = msg.cap as Handle;
                let (x, y) = unpack(msg.data[0]);
                let (w, h) = unpack(msg.data[1]);
                let result = self.remote_output(cap, Rect::new(x, y, w, h), msg.data[2] & 1 != 0);
                let _ = ipc::cap_close(cap);
                result?;
            }
            REMOTE_COMMIT if badge == BADGE_REMOTE => self.remote_commit()?,
            REMOTE_END if badge == BADGE_REMOTE => self.remote_end(),
            INPUT_POINTER if badge == BADGE_REMOTE => {
                self.input_time = match msg.data[4] {
                    0 => syscall::uptime_ms(),
                    t => t,
                };
                let (x, y) = unpack(msg.data[0]);
                self.pointer_at(x, y, msg.data[1]);
                self.wheel(msg.data[2] as i64);
            }
            INPUT_CODE if badge == BADGE_REMOTE => {
                let code = u32::try_from(msg.data[0]).map_err(|_| EINVAL)?;
                self.key(code, 0);
            }
            INPUT_KEY if badge == BADGE_INPUT || badge == BADGE_REMOTE => {
                let code =
                    foddi_keymap::translate(self.layout, msg.data[0] as u8, msg.data[1] as u8);
                let position = (msg.data[0] & 0xff | (msg.data[1] & 0xff) << 8) as u32;
                let released = msg.data[2] == 1;
                // During a remote session this machine's keyboard only
                // lets go of keys that were down when it began.
                let ignored = badge == BADGE_INPUT && self.locked();
                match code {
                    Some(code) if released => self.key_up(code, position),
                    Some(_) if ignored => {}
                    Some(code) => self.key(code, position),
                    None if ignored && !released => {}
                    None => self.unnamed_key(position, released),
                }
            }
            KEYBOARD_LAYOUT => {
                if msg.data[0] != u64::MAX {
                    if !system {
                        return Err(EPERM);
                    }
                    self.layout = Layout::from_index(msg.data[0]).ok_or(EINVAL)?;
                    println!("display: keyboard layout {}", self.layout.code());
                }
                reply.data[0] = self.layout.index();
            }
            INPUT_MOUSE if badge == BADGE_INPUT && self.locked() => {}
            INPUT_MOUSE if badge == BADGE_INPUT => {
                // When the driver read the event; drivers that do not say
                // get the time it arrives here.
                self.input_time = match msg.data[4] {
                    0 => syscall::uptime_ms(),
                    t => t,
                };
                self.mouse(msg.data[0] as i64, msg.data[1] as i64, msg.data[2]);
                self.wheel(msg.data[3] as i64);
            }
            CLIPBOARD_SET if badge != BADGE_INPUT && badge != BADGE_GPU => {
                let cap = (msg.cap != ipc::NO_CAP).then_some(msg.cap as Handle);
                let result = self.set_clipboard(cap, msg.data[0]);
                if let Some(c) = cap {
                    let _ = ipc::cap_close(c);
                }
                result?;
                reply.data[0] = self.clip_seq;
            }
            CLIPBOARD_GET if badge != BADGE_INPUT && badge != BADGE_GPU => {
                if msg.cap != ipc::NO_CAP {
                    let cap = msg.cap as Handle;
                    let mapped = self.slots.map(cap, self.clip_len);
                    let _ = ipc::cap_close(cap);
                    let (to, size) = mapped?;
                    if let Some((_, from, _)) = self.clip {
                        let n = self.clip_len.min(size) as usize;
                        // SAFETY: the clipboard copy holds `clip_len` bytes at
                        // `from`, and the client's memory `size` bytes at `to`;
                        // they are different objects.
                        unsafe {
                            core::ptr::copy_nonoverlapping(from as *const u8, to as *mut u8, n)
                        };
                    }
                    self.slots.unmap(to, size);
                }
                reply.data[0] = self.clip_len;
                reply.data[1] = self.clip_seq;
            }
            WINDOW_LIST | WINDOW_ACTIVATE | CLIENT_NEW | CLIENT_GONE | OUTPUT_CONFIGURE
            | POINTER_EASE | SCREEN_LOCK | INPUT_IDLE | GPU_REGISTER | INPUT_KEY | INPUT_MOUSE
            | REMOTE_BEGIN | REMOTE_OUTPUT | REMOTE_COMMIT | REMOTE_END | INPUT_POINTER
            | INPUT_CODE => {
                return Err(EPERM);
            }
            _ => return Err(EINVAL),
        }
        Ok(())
    }
}

/// True if no two outputs overlap and all are connected through shared
/// edges, so the pointer can reach every screen.
fn valid_layout(outputs: &[Option<Output>; MAX_OUTPUTS]) -> bool {
    let rects = outputs.iter().flatten().map(|o| o.rect);
    let touch = |a: &Rect, b: &Rect| {
        let side = (a.right() == b.x || b.right() == a.x) && a.y < b.bottom() && b.y < a.bottom();
        let stacked =
            (a.bottom() == b.y || b.bottom() == a.y) && a.x < b.right() && b.x < a.right();
        side || stacked
    };
    let mut list = [Rect::default(); MAX_OUTPUTS];
    let mut n = 0;
    for r in rects {
        list[n] = r;
        n += 1;
    }
    for i in 0..n {
        for j in i + 1..n {
            if !list[i].intersect(&list[j]).is_empty() {
                return false;
            }
        }
    }
    // Flood fill from the first screen.
    let mut reached = [false; MAX_OUTPUTS];
    reached[0] = n > 0;
    let mut changed = true;
    while changed {
        changed = false;
        for i in 0..n {
            for j in 0..n {
                if reached[i] && !reached[j] && touch(&list[i], &list[j]) {
                    reached[j] = true;
                    changed = true;
                }
            }
        }
    }
    reached[..n].iter().all(|&r| r)
}

/// Draws a window's shadow, frame, title and caption buttons. `over` is
/// the button under the pointer and whether it is held down.
fn draw_frame(
    c: &mut Canvas,
    s: &Surface,
    focused: bool,
    over: Option<(Caption, bool)>,
    font: &foddi_gfx::Font,
) {
    let f = s.frame();
    let alpha = color::shadow_alpha() * if focused { 5 } else { 3 } / 5;
    c.drop_shadow(f, RADIUS, SHADOW, SHADOW_OFFSET, color::shadow(), alpha);
    c.fill_round_rect(f, RADIUS, color::frame_border());
    let bar = if focused { color::title_focused() } else { color::title_unfocused() };
    c.fill_round_rect(f.inset(1), RADIUS - 1, bar);
    // Separator between title bar and content.
    c.fill_rect(Rect::new(f.x + 1, s.rect.y - 1, f.w - 2, 1), color::title_separator());
    // Title centred over the whole bar, clear of the buttons.
    let text = if focused { color::title_text() } else { color::title_muted() };
    let buttons = s.button(Caption::Minimize);
    let room = Rect::new(f.x + 12, f.y, buttons.x - f.x - 20, TITLE_HEIGHT);
    let tw = font.width(s.title());
    let tx = (f.x + (f.w - tw) / 2).min(room.right() - tw).max(room.x);
    let old = c.set_clip(room.intersect(&c.clip()));
    font.draw_centered_v(c, tx, f.y, TITLE_HEIGHT - 1, s.title(), text);
    c.set_clip(old);
    for b in CAPTIONS {
        let r = s.button(b);
        let enabled = b != Caption::Maximize || s.resizable;
        let state = over.filter(|o| o.0 == b && enabled).map(|o| o.1);
        if let Some(pressed) = state {
            let fill = match (b, pressed) {
                (Caption::Close, false) => color::close_hover(),
                (Caption::Close, true) => color::close_pressed(),
                (_, false) => color::caption_hover(),
                (_, true) => color::caption_pressed(),
            };
            // Filling the bar's own shape keeps the window's rounded corner
            // under the close button.
            let old = c.set_clip(r.intersect(&c.clip()));
            c.fill_round_rect(f.inset(1), RADIUS - 1, fill);
            c.set_clip(old);
        }
        let mark = match (b, state.is_some(), enabled) {
            (_, _, false) => color::caption_disabled(),
            (Caption::Close, true, _) => Color::hex(0xffffff),
            _ => text,
        };
        let shape = match b {
            Caption::Minimize => icons::MINUS,
            Caption::Maximize if s.restore.is_some() => icons::COPY,
            Caption::Maximize => icons::SQUARE,
            Caption::Close => icons::X,
        };
        let (x, y) = (r.x + (r.w - BUTTON_ICON) / 2, r.y + (r.h - BUTTON_ICON) / 2);
        icon::draw_weight(c, shape, x, y, BUTTON_ICON, mark, 3);
    }
}

/// Cells of working memory for frosted glass: enough for a pane of
/// 1600 x 1100 pixels (the assistant's panel at its largest).
const FROST_WORDS: usize = 2 * 400 * 275;

/// The working memory of [`frost::frost`].
fn frost_scratch() -> &'static mut [u32] {
    static mut SCRATCH: [u32; FROST_WORDS] = [0; FROST_WORDS];
    // SAFETY: the server has one thread, and the slice is used only for
    // the length of one `frost` call, so no two borrows are alive at once.
    unsafe { &mut *core::ptr::addr_of_mut!(SCRATCH) }
}

/// Copies a surface's pixels inside `clip`, rounding a window's bottom
/// corners.
fn copy_content(c: &mut Canvas, s: &Surface, clip: Rect) {
    let r = s.rect.intersect(&clip);
    if r.is_empty() {
        return;
    }
    let w = s.rect.w as usize;
    // SAFETY: the surface memory is mapped at `addr` and holds w * h
    // pixels (checked at creation).
    let src = unsafe { core::slice::from_raw_parts(s.addr as *const u32, w * s.rect.h as usize) };
    let rounded = if s.decorated { s.frame().inset(1) } else { Rect::default() };
    let corner_top = s.rect.bottom() - RADIUS;
    for y in r.y..r.bottom() {
        let row = (y - s.rect.y) as usize * w;
        let (a, b) = ((r.x - s.rect.x) as usize, (r.right() - s.rect.x) as usize);
        if s.alpha {
            for (k, &px) in src[row + a..row + b].iter().enumerate() {
                c.blend(r.x + k as i32, y, Color(px), px >> 24);
            }
        } else if s.decorated && y >= corner_top {
            for (k, &px) in src[row + a..row + b].iter().enumerate() {
                let x = r.x + k as i32;
                let cov = round_rect_coverage(&rounded, RADIUS - 1, x, y);
                c.blend(x, y, Color(px), cov);
            }
        } else {
            c.put_row(r.x, y, &src[row + a..row + b]);
        }
    }
}

fn main() -> i32 {
    let [width, height, pitch, shifts] = libfoddi::start_args();
    let mut next_map = MAP_BASE;
    // Server mode, or no screen at all: the desktop is for remote sessions.
    let console = shifts & START_CONSOLE != 0 || width == 0;
    let shifts =
        ((shifts & 0xff) as u32, ((shifts >> 8) & 0xff) as u32, ((shifts >> 16) & 0xff) as u32);
    let mut outputs = [None; MAX_OUTPUTS];
    if width != 0 {
        if ipc::mem_map(FRAMEBUFFER, FB_ADDR).is_err() {
            println!("display: cannot map the framebuffer");
            return 1;
        }
        let back = ipc::mem_create(width * height * 4).and_then(|m| map(&mut next_map, m));
        let Ok((back, _)) = back else {
            println!("display: cannot allocate the back buffer");
            return 1;
        };
        outputs[0] = Some(Output {
            index: 0,
            rect: Rect::new(0, 0, width as i32, height as i32),
            primary: true,
            back,
            scan: FB_ADDR,
            stride: pitch as usize / 4,
            shifts,
            gpu: None,
            damage: 0,
        });
    }
    let (mut parked, mut local_outputs) = (None, None);
    if console {
        // Two buffers in memory stand in for a screen until a remote
        // session brings its own.
        let size = (PARKED_W * PARKED_H * 4) as u64;
        let mut buffer = || ipc::mem_create(size).and_then(|m| map(&mut next_map, m));
        let (Ok((back, _)), Ok((scan, _))) = (buffer(), buffer()) else {
            println!("display: cannot allocate the parked screen");
            return 1;
        };
        let screen = Output {
            index: 0,
            rect: Rect::new(0, 0, PARKED_W, PARKED_H),
            primary: true,
            back,
            scan,
            stride: PARKED_W as usize,
            shifts: (16, 8, 0),
            gpu: None,
            damage: 0,
        };
        parked = Some(screen);
        local_outputs = Some(core::mem::replace(&mut outputs, [None; MAX_OUTPUTS]));
        outputs[0] = Some(screen);
    }
    let (width, height) = outputs[0].map_or((0, 0), |o| (o.rect.w as u64, o.rect.h as u64));
    let mut s = Server {
        outputs,
        gpu: None,
        remote_pending: [None; MAX_OUTPUTS],
        remote_pending_ring: 0,
        staged: None,
        local_outputs,
        parked,
        ease: true,
        fonts: Fonts::load(),
        clients: [None; MAX_CLIENTS],
        surfaces: [None; MAX_SURFACES],
        next_id: 0,
        next_z: 0,
        next_badge: FIRST_CLIENT_BADGE,
        slots: Slots { next: next_map, free: [(0, 0); MAX_FREE_SLOTS], free_count: 0 },
        x: width as i32 / 2,
        y: height as i32 / 2,
        buttons: 0,
        focus: None,
        capture: None,
        drag: None,
        sizing: None,
        cursor: Cursor::Arrow,
        pressed: None,
        title_click: None,
        input_time: 0,
        last_input: 0,
        lock: None,
        hover: Hit::None,
        placed: 0,
        clip: None,
        clip_len: 0,
        clip_seq: 0,
        layout: Layout::Us,
        appearance: Appearance::DEFAULT.code(),
    };
    s.compose(s.bounds());
    println!("display: ready ({width}x{height})");
    if console {
        println!("display: the desktop is on a parked screen until a remote session takes it");
    }

    let mut msg = Message::new(0);
    loop {
        let Ok((token, badge)) = ipc::recv_badged(ENDPOINT, &mut msg) else { continue };
        let mut reply = Message::new(0);
        if let Err(e) = s.handle(badge, &msg, &mut reply) {
            reply = Message::new(e as u64);
        }
        let minted = (msg.label == CLIENT_NEW && reply.cap != ipc::NO_CAP).then_some(reply.cap);
        let _ = ipc::reply(token, &reply);
        if let Some(cap) = minted {
            // The program got its copy with the reply.
            let _ = ipc::cap_close(cap as Handle);
        }
        if msg.label == GPU_REGISTER && reply.label == 0 {
            // Only now: the driver is waiting for this reply before it
            // serves requests.
            s.attach_gpu();
        }
    }
}
