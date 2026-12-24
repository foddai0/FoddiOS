//! The display protocol: programs draw into shared surfaces (windows,
//! panels, popups) and ask the display server to show them; input events
//! come back through a per-client ring. See `docs/abi/display.md`.

use core::sync::atomic::{AtomicU32, Ordering};

use crate::ipc::{self, Handle, Message, rights};

/// Start a session: `cap` = the client's event ring (one 4 KiB memory
/// object). Reply: `data[0]` screen width, `data[1]` height, `data[2]` the
/// current appearance (see [`APPEARANCE_SET`]).
pub const DISPLAY_HELLO: u64 = 1;
/// Give the server a notification (`cap`, `SEND`) to signal with `data[0]`
/// bits whenever events are queued.
pub const DISPLAY_EVENTS: u64 = 2;
/// Create a surface: `cap` = pixel memory (at least `w * h * 4` bytes),
/// `data[0]` = `w << 32 | h`, `data[1]` = `x << 32 | y` (as `i32`;
/// [`PLACE_AUTO`] lets the server place a window), `data[2]` = layer |
/// flags. Reply: `data[0]` surface id. New surfaces are hidden.
pub const SURFACE_CREATE: u64 = 3;
/// Set the title: `data[0]` id, `data[1]` length (≤ 40), `data[2..6]`
/// UTF-8 bytes.
pub const SURFACE_TITLE: u64 = 4;
/// Show the rectangle `data[1..5]` (x, y, w, h, surface coordinates) of
/// surface `data[0]`. `data[5]`, if not 0, is `dx << 32 | dy`: the
/// program scrolled the rectangle, whose content moved that far (only a
/// hint, which lets a remote desktop send a copy; the surface holds the
/// new picture as always).
pub const SURFACE_PRESENT: u64 = 5;
/// Show (`data[1]` = 1, also raises and focuses) or hide (0) a surface.
pub const SURFACE_SHOW: u64 = 6;
/// Move surface `data[0]` to `data[1]` = `x << 32 | y`.
pub const SURFACE_MOVE: u64 = 7;
/// Destroy surface `data[0]`.
pub const SURFACE_DESTROY: u64 = 8;
/// Surface `data[0]` now has `data[1]` = `w << 32 | h` pixels, already
/// drawn: in the memory it had, or in new memory `cap` when that was too
/// small. Programs send it to answer [`EventKind::Resize`].
pub const SURFACE_RESIZE: u64 = 9;
/// The pointer picture over surface `data[0]`'s content: `data[1]` one of
/// the `POINTER_*` shapes.
pub const SURFACE_CURSOR: u64 = 10;

/// Pointer shapes for [`SURFACE_CURSOR`].
pub const POINTER_ARROW: u64 = 0;
pub const POINTER_TEXT: u64 = 1;
pub const POINTER_WAIT: u64 = 2;
pub const POINTER_CROSS: u64 = 3;
pub const POINTER_HAND: u64 = 4;
pub const POINTER_RESIZE_EW: u64 = 5;
pub const POINTER_RESIZE_NS: u64 = 6;
pub const POINTER_RESIZE_NWSE: u64 = 7;
pub const POINTER_RESIZE_NESW: u64 = 8;
pub const POINTER_MOVE: u64 = 9;
pub const POINTER_NO: u64 = 10;
/// No pointer at all (a program hid it over its window).
pub const POINTER_NONE: u64 = 11;

/// Frosted glass: before blending alpha surface `data[0]`, the server
/// blurs what is below the rounded rectangle `data[1]` = `x << 32 | y`,
/// `data[2]` = `w << 32 | h` (surface coordinates), corner radius
/// `data[3]`. A width of 0 turns it off. The surface draws its own
/// translucent tint over that area.
pub const SURFACE_GLASS: u64 = 11;

/// Shell only: the `data[0]`-th window in stacking order (bottom first).
/// Reply: `data[0]` id (0 past the end), `data[1]` flags (bit 0 focused,
/// bit 1 visible), `data[2..6]` up to 32 title bytes, length in bits
/// 8..16 of `data[1]`, the owner's client id in its bits 32..64.
pub const WINDOW_LIST: u64 = 16;
/// Shell only: show, raise and focus window `data[0]`; if it is already
/// focused, hide it (minimize).
pub const WINDOW_ACTIVATE: u64 = 17;
/// Shell only: a new client capability for a program. Bit 0 of `data[0]`
/// makes it a system client (may arrange screens, like Settings). Reply:
/// `cap`, and `data[0]` its client id.
pub const CLIENT_NEW: u64 = 18;
/// Shell only: client `data[0]` has exited; destroy its surfaces.
pub const CLIENT_GONE: u64 = 19;
/// Shell only: asks the client `data[0]` to show itself again, as an
/// [`EventKind::Summon`]: `data[1]` a point and `data[2]` a size (packed),
/// `data[3]` the character that was typed, or 0.
pub const CLIENT_SUMMON: u64 = 40;

/// The `data[0]`-th output (screen). Reply: `data[0]` 1 if it exists,
/// `data[1]` x,y and `data[2]` w,h (packed) in desktop coordinates,
/// `data[3]` flags (bit 0 primary, bit 1 eased pointer movement, bit 2
/// not a screen of this machine: a remote session's, or the screen the
/// desktop waits on between sessions).
pub const OUTPUT_LIST: u64 = 20;
/// Shell and system clients: place output `data[0]` at `data[1]` (x,y
/// packed); bit 0 of `data[2]` makes it the primary one. Outputs may not
/// overlap and must all be connected through touching edges. Bit 1: more
/// screens follow; nothing changes until the call without it, which places
/// them all at once.
pub const OUTPUT_CONFIGURE: u64 = 21;
/// Shell and system clients: bit 0 of `data[0]` eases pointer movement
/// between screens (where edges only partly touch, the pointer jumps to
/// the nearest point of the neighbouring screen instead of stopping).
pub const POINTER_EASE: u64 = 22;

/// GPU driver: register (`cap` = the driver's endpoint, SEND). The
/// display server then drives the outputs through the GPU protocol.
pub const GPU_REGISTER: u64 = 24;

/// Any client: composition counters (ADR-0072). Reply: `data[0]` frames
/// composed since start, `data[1]` pixels composed, `data[2]` time spent
/// composing in time-stamp counter ticks, `data[3]` 1 when a GPU driver
/// (virtio-gpu) drives the screens, 0 on the firmware framebuffer,
/// `data[4]` the number of screens.
pub const DISPLAY_STATS: u64 = 29;

/// Shell only: locks every screen to surface `data[0]` (ADR-0096). Until it
/// is called again, with 0, only that surface is shown, on any screen, and
/// only it gets keys and the pointer; the rest is black, also when the
/// surface or the shell goes away.
pub const SCREEN_LOCK: u64 = 30;
/// Shell only. Reply: `data[0]` milliseconds since the user last touched
/// the keyboard, the mouse or a remote session's.
pub const INPUT_IDLE: u64 = 31;

/// Clients: put text on the system clipboard. `cap` = memory holding
/// `data[0]` bytes of UTF-8 (at most [`CLIPBOARD_MAX`]); no `cap` and 0
/// bytes empty the clipboard. The server keeps a copy. Reply: `data[0]`
/// the clipboard's new sequence number.
pub const CLIPBOARD_SET: u64 = 25;
/// Clients: read the system clipboard. `cap` (optional) = memory the
/// server copies the text into, as much as fits. Reply: `data[0]` the
/// text's length in bytes, `data[1]` the sequence number (it grows by one
/// with every `CLIPBOARD_SET`).
pub const CLIPBOARD_GET: u64 = 26;
/// Shell and system clients: change the appearance (theme and light or
/// dark mode) of every program: `data[0]` = theme | mode << 8 (the code of
/// `foddi_gfx::theme::Appearance`). Every client gets
/// [`EventKind::AppearanceChanged`] with the new code.
pub const APPEARANCE_SET: u64 = 27;
/// The largest text the clipboard holds, in bytes.
pub const CLIPBOARD_MAX: u64 = 4 << 20;

/// System clients: set the keyboard layout (`data[0]` a
/// [`foddi_keymap::Layout`] index; `u64::MAX` only asks). Reply: `data[0]`
/// the layout in use.
pub const KEYBOARD_LAYOUT: u64 = 28;

/// Input driver: a key press. `data[0]` is where the key is (a usage of
/// the HID keyboard page, see [`foddi_keymap::usage`]), `data[1]` the
/// modifiers held ([`foddi_keymap::mods`]); the server turns it into a
/// [`key`] code with the keyboard layout. `data[2]` is 1 when the key was
/// released instead (sent on as [`EventKind::KeyUp`]).
pub const INPUT_KEY: u64 = 32;
/// Input driver: relative mouse motion. `data[0]` dx, `data[1]` dy (as
/// `i64`, y grows downwards), `data[2]` buttons (bit 0 left, 1 right, 2
/// middle), `data[3]` wheel steps, `data[4]` when the driver read the
/// event (milliseconds since boot; 0 if unknown). Double clicks are timed
/// with `data[4]`, so a display server busy drawing between the two
/// clicks does not turn them into two single clicks.
pub const INPUT_MOUSE: u64 = 33;

/// Remote desktop server: start a list of remote screens (ADR-0063).
/// `cap` = 4 KiB of memory holding a [`remote::Damage`] ring, in which
/// the display server then notes every rectangle it changes on a remote
/// screen. Any list started earlier and not committed is dropped.
pub const REMOTE_BEGIN: u64 = 34;
/// Remote desktop server: add a screen to the list. `cap` = memory of
/// `w * h * 4` bytes that becomes the screen's picture (`0x00RRGGBB`,
/// rows of `w` pixels); `data[0]` = x, y and `data[1]` = w, h (packed),
/// `data[2]` bit 0 = primary. At most [`MAX_OUTPUTS`] screens.
pub const REMOTE_OUTPUT: u64 = 35;
/// Remote desktop server: the desktop moves to the listed screens. The
/// machine's own screens keep their last picture and get the desktop
/// back with [`REMOTE_END`]. `EINVAL` if the screens overlap or do not
/// touch; the list is then dropped and nothing changes.
pub const REMOTE_COMMIT: u64 = 36;
/// Remote desktop server: the session ended; the remote screens go away.
pub const REMOTE_END: u64 = 37;
/// Remote desktop server: the pointer is at `data[0]` (x, y packed,
/// desktop coordinates) with buttons `data[1]` (as [`INPUT_MOUSE`]) and
/// `data[2]` wheel steps; `data[4]` as for [`INPUT_MOUSE`]. The remote
/// server may also send [`INPUT_KEY`].
pub const INPUT_POINTER: u64 = 38;
/// Remote desktop server: a key already translated to a key code of
/// `foddi_keymap` (`data[0]`), with the layout of the client's keyboard
/// rather than this machine's, or a character typed without a key.
pub const INPUT_CODE: u64 = 39;

/// Badge of the input driver's capability.
pub const BADGE_INPUT: u64 = 1;
/// Badge of the desktop shell's capability.
pub const BADGE_SHELL: u64 = 2;
/// Badge bit of system clients (see [`CLIENT_NEW`]).
pub const BADGE_SYSTEM: u64 = 1 << 32;
/// Badge of the GPU driver's capability.
pub const BADGE_GPU: u64 = 3;
/// Badge of the remote desktop server's capability.
pub const BADGE_REMOTE: u64 = 4;

/// Badge of the server console's capability (ADR-0063): what it draws
/// goes to this machine's own screens and is no part of the desktop,
/// which in server mode lives on remote screens only.
pub const BADGE_CONSOLE: u64 = 5;
/// Bit 24 of the display server's fourth start argument (the colour
/// shifts are below it): the desktop is not for this machine's screens.
pub const START_CONSOLE: u64 = 1 << 24;

/// Surface layers, bottom to top.
pub const LAYER_BACKGROUND: u64 = 0;
pub const LAYER_NORMAL: u64 = 1;
pub const LAYER_TOP: u64 = 2;
/// Flag: the server draws a title bar, border and shadow, and the window
/// can be moved and closed.
pub const FLAG_DECORATED: u64 = 1 << 8;
/// Flag: a popup (menu); a click outside hides it and sends
/// [`EventKind::Dismissed`].
pub const FLAG_POPUP: u64 = 1 << 9;

/// Flag: the pixels carry straight alpha in the top byte (`0xAARRGGBB`);
/// the server blends them over what is below (floating bars, menus with
/// rounded corners, shadows).
pub const FLAG_ALPHA: u64 = 1 << 10;
/// Flag (decorated windows): the program redraws its window at another
/// size when asked with [`EventKind::Resize`], so the maximize button
/// works.
pub const FLAG_RESIZABLE: u64 = 1 << 11;
/// The surface also gets the keys that have no key code (F1, F3 to F12,
/// Insert...), as Key and KeyUp events with code 0 and their
/// [`Event::position`]: for programs that pass the keyboard on, such as a
/// virtual machine's screen.
pub const FLAG_ALL_KEYS: u64 = 1 << 12;
/// Flag: showing the surface does not give it the keyboard: for cards that
/// appear on their own, so what the user is typing keeps going where it
/// was.
pub const FLAG_NO_FOCUS: u64 = 1 << 13;
/// The popup takes the keyboard focus when it is shown (the assistant's
/// panel, where the user types). Other popups leave the focus alone.
pub const FLAG_FOCUS: u64 = 1 << 14;

/// Space at the bottom of the main screen kept free for the dock: windows
/// are not placed or dragged below it.
pub const TASKBAR_SPACE: i32 = 80;
/// Height of the menu bar at the top of the main screen: window title bars
/// stay below it.
pub const MENU_BAR_SPACE: i32 = 30;

/// Height of the taskbar at the bottom of the main screen: maximized
/// windows end above it.
pub const TASKBAR_HEIGHT: i32 = 48;

/// Lets the server choose a window's position.
pub const PLACE_AUTO: i32 = i32::MIN;

/// Height of the title bar the server draws above decorated windows.
pub const TITLE_HEIGHT: i32 = 38;

/// Key codes: Unicode scalar values for text (and `\n`, `\t`, `\x08`
/// backspace, `\x1b` escape), private-use values for the rest.
pub mod key {
    // The codes are defined with the keyboard layouts.
    pub use foddi_keymap::code::*;

    /// The system shortcut that opens Claude (Ctrl+Space). The display
    /// server sends it to the shell instead of the focused window.
    pub const ASK_CLAUDE: u32 = CTRL | ' ' as u32;

    /// The system shortcut that talks to the assistant (Ctrl+Shift+Space,
    /// ADR-0109): the panel opens and listens. Sent to the shell too.
    pub const TALK: u32 = CTRL | SHIFT | ' ' as u32;

    /// The system shortcut that opens the Start menu (Ctrl+Escape), also
    /// sent to the shell whatever has the focus. While the Start menu (or
    /// another popup of the shell) is open, keys go to it.
    pub const OPEN_START: u32 = CTRL | ESCAPE;

    /// A navigation key (arrows, Home, End, Delete, Page Up and Down, F2)
    /// arrives with [`SHIFT`] and [`CTRL`] when those are held. This drops
    /// them, for programs that treat such keys alike; other codes are
    /// returned unchanged.
    pub const fn plain(code: u32) -> u32 {
        let base = code & !(SHIFT | CTRL);
        if base >= LEFT && base <= F2 { base } else { code }
    }
}

/// What happened.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u32)]
pub enum EventKind {
    /// A key press for the focused surface; `code` is a [`key`] code.
    Key = 1,
    /// The pointer moved over the surface; (x, y) in surface coordinates.
    MouseMove = 2,
    /// `code`: 0 left, 1 right, 2 middle.
    ButtonDown = 3,
    ButtonUp = 4,
    /// The pointer left the surface.
    Leave = 5,
    /// The user clicked the window's close button.
    Close = 6,
    /// The surface gained (`code` 1) or lost (0) the keyboard focus, or
    /// its window was minimized by its caption button (2).
    Focus = 7,
    /// A popup was hidden by a click outside it.
    Dismissed = 8,
    /// Shell only: windows were added, removed, focused or retitled.
    WindowsChanged = 9,
    /// Screens were added or rearranged (sent to every client).
    OutputsChanged = 10,
    /// The mouse wheel turned over the surface: `code` is the number of
    /// steps as an `i32`, positive towards the user (scroll down).
    Scroll = 11,
    /// The user maximized or restored a resizable window: the program
    /// should redraw it `x` pixels wide and `y` high and answer with
    /// [`SURFACE_RESIZE`] (see [`Display::resize`]).
    Resize = 12,
    /// The user changed the theme or the light/dark mode (sent to every
    /// client): `code` is the new appearance code. Apply it and redraw
    /// everything.
    AppearanceChanged = 13,
    /// A key was released while the surface had the focus; `code` is its
    /// [`key`] code with the modifiers held at that moment. Sent for
    /// every key that sends [`EventKind::Key`]; programs that only type
    /// ignore it, games use it to know how long a key is held. A program
    /// that loses the focus should take every key as released.
    KeyUp = 14,
    /// The shell asks a program without a window (the assistant's panel) to
    /// show itself: it grows from the rectangle at (`x`, `y`) whose size is
    /// packed in `code` (width in bits 16-31, height in bits 0-15).
    /// `position` is the character that opened it, or 0.
    Summon = 15,
}

/// One input event.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct Event {
    pub kind: u32,
    pub code: u32,
    pub x: i32,
    pub y: i32,
    pub surface: u32,
    /// When the display server queued the event: milliseconds since boot,
    /// wrapping (for double clicks).
    pub time: u32,
    /// Key and KeyUp: which key it was, whatever the layout: its position
    /// (a usage of the HID keyboard page) in bits 0-7 and the modifiers
    /// held ([`foddi_keymap::mods`]) in bits 8-15. 0 when the server does
    /// not know it (keys from a remote desktop that sends key codes).
    pub position: u32,
    _reserved: u32,
}

impl Event {
    pub const fn new(kind: EventKind, surface: u32, code: u32, x: i32, y: i32) -> Event {
        Event { kind: kind as u32, code, x, y, surface, time: 0, position: 0, _reserved: 0 }
    }

    pub fn is(&self, kind: EventKind) -> bool {
        self.kind == kind as u32
    }
}

pub const RING_SIZE: usize = 120;

/// Single-producer (server), single-consumer (program) event ring.
#[repr(C)]
pub struct EventRing {
    /// Next slot the server writes; only the server stores it.
    pub head: AtomicU32,
    /// Next slot the program reads; only the program stores it.
    pub tail: AtomicU32,
    _reserved: [u32; 2],
    pub events: [Event; RING_SIZE],
}

const _: () = assert!(core::mem::size_of::<EventRing>() <= 4096);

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

/// Where a program maps its event ring and surfaces.
const RING_ADDR: u64 = 0x2_0000_0000;
const SURFACES_ADDR: u64 = 0x2_0020_0000;

/// A program's connection to the display server.
pub struct Display {
    ep: Handle,
    pub width: u32,
    pub height: u32,
    /// Signalled (bit [`Display::EVENT_BIT`]) when events arrive. Programs
    /// may arm their own timers on it with other bits.
    pub notification: Handle,
    /// The appearance code when the program connected
    /// (`foddi_gfx::theme::Appearance::from_code`).
    pub appearance: u32,
    next_addr: u64,
}

/// A window, panel or popup.
pub struct Surface {
    pub id: u32,
    pub width: i32,
    pub height: i32,
    addr: u64,
    /// Bytes of memory mapped at `addr`.
    capacity: u64,
    /// New memory the display server has not been told about yet.
    fresh: Option<Handle>,
}

impl Surface {
    pub fn pixels(&mut self) -> &mut [u32] {
        let n = self.width as usize * self.height as usize;
        // SAFETY: the surface memory is mapped at `addr` with room for n
        // pixels, and `&mut self` makes this borrow unique.
        unsafe { core::slice::from_raw_parts_mut(self.addr as *mut u32, n) }
    }
}

/// Packs two coordinates into one message word.
pub fn pack(a: i32, b: i32) -> u64 {
    (a as u32 as u64) << 32 | b as u32 as u64
}

/// Splits [`pack`]ed coordinates.
pub fn unpack(v: u64) -> (i32, i32) {
    ((v >> 32) as u32 as i32, v as u32 as i32)
}

fn check(msg: &Message) -> Result<(), i64> {
    match msg.label as i64 {
        0 => Ok(()),
        e => Err(e),
    }
}

impl Display {
    pub const EVENT_BIT: u64 = 1;

    /// Starts a session and asks for event notifications.
    pub fn connect(ep: Handle) -> Result<Display, i64> {
        let ring = ipc::mem_create(4096)?;
        ipc::mem_map(ring, RING_ADDR)?;
        let mut msg = Message::new(DISPLAY_HELLO);
        msg.cap = ring as u64;
        ipc::call(ep, &mut msg)?;
        check(&msg)?;
        let (width, height) = (msg.data[0] as u32, msg.data[1] as u32);
        let appearance = msg.data[2] as u32;
        let notification = ipc::notify_create()?;
        let send_only = ipc::cap_dup(notification, rights::SEND | rights::GRANT)?;
        let mut msg = Message::new(DISPLAY_EVENTS);
        msg.cap = send_only as u64;
        msg.data[0] = Self::EVENT_BIT;
        let result = ipc::call(ep, &mut msg);
        let _ = ipc::cap_close(send_only);
        result?;
        check(&msg)?;
        Ok(Display { ep, width, height, notification, appearance, next_addr: SURFACES_ADDR })
    }

    fn call(&self, label: u64, data: &[u64]) -> Result<Message, i64> {
        let mut msg = Message::new(label);
        msg.data[..data.len()].copy_from_slice(data);
        ipc::call(self.ep, &mut msg)?;
        check(&msg)?;
        Ok(msg)
    }

    /// Creates a hidden surface of `w` x `h` pixels at (x, y) with the
    /// given layer and flags, titled `title`.
    pub fn create(
        &mut self,
        w: i32,
        h: i32,
        x: i32,
        y: i32,
        layer_flags: u64,
        title: &str,
    ) -> Result<Surface, i64> {
        let size = (w as u64 * h as u64 * 4).div_ceil(4096) * 4096;
        let mem = ipc::mem_create(size)?;
        let addr = self.next_addr;
        ipc::mem_map(mem, addr)?;
        // Keep 2 MiB alignment between surfaces.
        self.next_addr += size.div_ceil(0x20_0000) * 0x20_0000;
        let mut msg = Message::new(SURFACE_CREATE);
        msg.cap = mem as u64;
        msg.data[0] = pack(w, h);
        msg.data[1] = pack(x, y);
        msg.data[2] = layer_flags;
        ipc::call(self.ep, &mut msg)?;
        check(&msg)?;
        let s = Surface {
            id: msg.data[0] as u32,
            width: w,
            height: h,
            addr,
            capacity: size,
            fresh: None,
        };
        if !title.is_empty() {
            self.set_title(&s, title)?;
        }
        Ok(s)
    }

    pub fn set_title(&self, s: &Surface, title: &str) -> Result<(), i64> {
        let mut msg = Message::new(SURFACE_TITLE);
        let bytes = title.as_bytes();
        let mut n = bytes.len().min(32);
        while !title.is_char_boundary(n) {
            n -= 1;
        }
        let mut buf = [0u8; 32];
        buf[..n].copy_from_slice(&bytes[..n]);
        msg.data[0] = s.id as u64;
        msg.data[1] = n as u64;
        for (i, w) in buf.chunks(8).enumerate() {
            msg.data[2 + i] = u64::from_le_bytes(w.try_into().unwrap());
        }
        ipc::call(self.ep, &mut msg)?;
        check(&msg)
    }

    /// Shows the rectangle (x, y, w, h) of surface `s`.
    pub fn present(&self, s: &Surface, x: i32, y: i32, w: i32, h: i32) -> Result<(), i64> {
        self.call(SURFACE_PRESENT, &[s.id as u64, x as u64, y as u64, w as u64, h as u64])
            .map(|_| ())
    }

    /// The same, saying that the program scrolled the rectangle: what it
    /// showed moved by (`dx`, `dy`) and the rest is new. The surface must
    /// hold the whole new picture; the hint only helps remote screens.
    pub fn present_scrolled(
        &self,
        s: &Surface,
        (x, y, w, h): (i32, i32, i32, i32),
        (dx, dy): (i32, i32),
    ) -> Result<(), i64> {
        let data = [s.id as u64, x as u64, y as u64, w as u64, h as u64, pack(dx, dy)];
        self.call(SURFACE_PRESENT, &data).map(|_| ())
    }

    pub fn present_all(&self, s: &Surface) -> Result<(), i64> {
        self.present(s, 0, 0, s.width, s.height)
    }

    pub fn show(&self, s: &Surface, visible: bool) -> Result<(), i64> {
        self.call(SURFACE_SHOW, &[s.id as u64, visible as u64]).map(|_| ())
    }

    pub fn move_to(&self, s: &Surface, x: i32, y: i32) -> Result<(), i64> {
        self.call(SURFACE_MOVE, &[s.id as u64, pack(x, y)]).map(|_| ())
    }

    /// Shows pointer shape `shape` (a `POINTER_*`) while the pointer is
    /// over the content of `s`.
    pub fn set_cursor(&self, s: &Surface, shape: u64) -> Result<(), i64> {
        self.call(SURFACE_CURSOR, &[s.id as u64, shape]).map(|_| ())
    }

    /// Asks for frosted glass below the rounded rectangle (x, y, w, h) of
    /// alpha surface `s` (see [`SURFACE_GLASS`]); `w` = 0 turns it off.
    pub fn set_glass(
        &self,
        s: &Surface,
        (x, y, w, h): (i32, i32, i32, i32),
        radius: i32,
    ) -> Result<(), i64> {
        self.call(SURFACE_GLASS, &[s.id as u64, pack(x, y), pack(w, h), radius as u64]).map(|_| ())
    }

    /// First half of a resize (see [`EventKind::Resize`]): gives `s` room
    /// for `w` x `h` pixels, in new memory when what it has is too small
    /// (memory only grows: nothing can be unmapped yet). The program then
    /// draws the whole surface and calls [`Display::resized`].
    pub fn resize(&mut self, s: &mut Surface, w: i32, h: i32) -> Result<(), i64> {
        if w <= 0 || h <= 0 {
            return Err(crate::syscall::EINVAL);
        }
        let size = (w as u64 * h as u64 * 4).div_ceil(4096) * 4096;
        if size > s.capacity {
            let mem = ipc::mem_create(size)?;
            let addr = self.next_addr;
            if let Err(e) = ipc::mem_map(mem, addr) {
                let _ = ipc::cap_close(mem);
                return Err(e);
            }
            self.next_addr += size.div_ceil(0x20_0000) * 0x20_0000;
            if let Some(old) = s.fresh.replace(mem) {
                let _ = ipc::cap_close(old);
            }
            (s.addr, s.capacity) = (addr, size);
        }
        (s.width, s.height) = (w, h);
        Ok(())
    }

    /// Second half of a resize: shows the surface at its new size.
    pub fn resized(&self, s: &mut Surface) -> Result<(), i64> {
        let mut msg = Message::new(SURFACE_RESIZE);
        msg.data[0] = s.id as u64;
        msg.data[1] = pack(s.width, s.height);
        if let Some(mem) = s.fresh.take() {
            msg.cap = mem as u64;
        }
        ipc::call(self.ep, &mut msg)?;
        check(&msg)
    }

    pub fn destroy(&self, s: Surface) -> Result<(), i64> {
        self.call(SURFACE_DESTROY, &[s.id as u64]).map(|_| ())
    }

    fn ring(&mut self) -> &mut EventRing {
        // SAFETY: the ring page is mapped at RING_ADDR; the server only
        // writes `head` and the slots past it.
        unsafe { &mut *(RING_ADDR as *mut EventRing) }
    }

    /// The next queued event, if any.
    pub fn next_event(&mut self) -> Option<Event> {
        self.ring().pop()
    }

    /// Waits for events or one of the program's timers; returns the bits.
    pub fn wait(&self) -> Result<u64, i64> {
        ipc::notify_wait(self.notification)
    }

    /// Maps a fresh memory object of at least `len` bytes past the
    /// surfaces, for one call. Returns its handle and address.
    fn scratch(&self, len: usize) -> Result<(Handle, u64), i64> {
        let mem = ipc::mem_create((len as u64).max(1).div_ceil(4096) * 4096)?;
        match ipc::mem_map(mem, self.next_addr) {
            Ok(_) => Ok((mem, self.next_addr)),
            Err(e) => {
                let _ = ipc::cap_close(mem);
                Err(e)
            }
        }
    }

    fn drop_scratch(&self, mem: Handle, addr: u64) {
        let _ = ipc::mem_unmap(addr);
        let _ = ipc::cap_close(mem);
    }

    /// Puts `text` (UTF-8) on the system clipboard; empty text empties
    /// it. Returns the new sequence number.
    pub fn set_clipboard(&self, text: &[u8]) -> Result<u64, i64> {
        if text.len() as u64 > CLIPBOARD_MAX {
            return Err(crate::syscall::EINVAL);
        }
        let mut msg = Message::new(CLIPBOARD_SET);
        msg.data[0] = text.len() as u64;
        if text.is_empty() {
            ipc::call(self.ep, &mut msg)?;
            check(&msg)?;
            return Ok(msg.data[0]);
        }
        let (mem, addr) = self.scratch(text.len())?;
        // SAFETY: `scratch` mapped at least `text.len()` writable bytes at
        // `addr`, used by nothing else.
        unsafe { core::ptr::copy_nonoverlapping(text.as_ptr(), addr as *mut u8, text.len()) };
        msg.cap = mem as u64;
        let result = ipc::call(self.ep, &mut msg).and_then(|_| check(&msg));
        self.drop_scratch(mem, addr);
        result.map(|_| msg.data[0])
    }

    /// The clipboard's length in bytes and sequence number, without the
    /// text.
    pub fn clipboard_info(&self) -> Result<(usize, u64), i64> {
        let msg = self.call(CLIPBOARD_GET, &[])?;
        Ok((msg.data[0] as usize, msg.data[1]))
    }

    /// Copies the clipboard's text into `buf`, as much as fits. Returns
    /// the whole text's length (larger than `buf` when it was cut) and
    /// the sequence number.
    pub fn clipboard(&self, buf: &mut [u8]) -> Result<(usize, u64), i64> {
        if buf.is_empty() {
            return self.clipboard_info();
        }
        let (mem, addr) = self.scratch(buf.len())?;
        let mut msg = Message::new(CLIPBOARD_GET);
        msg.cap = mem as u64;
        let result = ipc::call(self.ep, &mut msg).and_then(|_| check(&msg));
        if result.is_ok() {
            let n = (msg.data[0] as usize).min(buf.len());
            // SAFETY: the server wrote up to the mapping's size at `addr`,
            // which is at least `buf.len()` bytes.
            unsafe { core::ptr::copy_nonoverlapping(addr as *const u8, buf.as_mut_ptr(), n) };
        }
        self.drop_scratch(mem, addr);
        result.map(|_| (msg.data[0] as usize, msg.data[1]))
    }

    /// Shell only: the `index`-th window. Returns (id, focused, visible,
    /// title bytes, title length).
    pub fn window(&self, index: usize) -> Result<Option<WindowInfo>, i64> {
        let msg = self.call(WINDOW_LIST, &[index as u64])?;
        if msg.data[0] == 0 {
            return Ok(None);
        }
        let mut title = [0u8; 32];
        for (i, w) in msg.data[2..6].iter().enumerate() {
            title[i * 8..i * 8 + 8].copy_from_slice(&w.to_le_bytes());
        }
        Ok(Some(WindowInfo {
            id: msg.data[0] as u32,
            focused: msg.data[1] & 1 != 0,
            visible: msg.data[1] & 2 != 0,
            client: msg.data[1] >> 32,
            title,
            title_len: ((msg.data[1] >> 8) as usize & 0xff).min(32),
        }))
    }

    /// Shell only.
    pub fn activate(&self, id: u32) -> Result<(), i64> {
        self.call(WINDOW_ACTIVATE, &[id as u64]).map(|_| ())
    }

    /// Shell only: a display capability for a new program, and its client id.
    pub fn new_client(&self, system: bool) -> Result<(Handle, u64), i64> {
        let mut msg = Message::new(CLIENT_NEW);
        msg.data[0] = system as u64;
        ipc::call(self.ep, &mut msg)?;
        check(&msg)?;
        Ok((msg.cap as Handle, msg.data[0]))
    }

    /// Shell only: asks a program without a window to show itself, growing
    /// from (x, y, w, h); `typed` is the character that opened it, or 0.
    pub fn summon(
        &self,
        client: u64,
        (x, y, w, h): (i32, i32, i32, i32),
        typed: u32,
    ) -> Result<(), i64> {
        self.call(CLIENT_SUMMON, &[client, pack(x, y), pack(w, h), typed as u64]).map(|_| ())
    }

    /// Shell only.
    pub fn client_gone(&self, client: u64) -> Result<(), i64> {
        self.call(CLIENT_GONE, &[client]).map(|_| ())
    }
}

/// Composition counters ([`DISPLAY_STATS`]).
#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    pub frames: u64,
    pub pixels: u64,
    pub busy_ticks: u64,
    /// A GPU driver drives the screens (else the firmware framebuffer).
    pub gpu: bool,
    pub screens: u64,
}

impl Display {
    /// The composition counters.
    pub fn stats(&self) -> Result<Stats, i64> {
        let m = self.call(DISPLAY_STATS, &[])?;
        let d = m.data;
        Ok(Stats { frames: d[0], pixels: d[1], busy_ticks: d[2], gpu: d[3] == 1, screens: d[4] })
    }
}

/// Most screens the display server drives.
pub const MAX_OUTPUTS: usize = 5;

/// A screen in desktop coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Output {
    pub index: usize,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub primary: bool,
    /// Eased pointer movement between screens (the same for all).
    pub ease: bool,
    /// Not a screen of this machine: what it shows travels over the
    /// network, or is seen by nobody (the same for all).
    pub away: bool,
}

impl Display {
    /// The `index`-th screen.
    pub fn output(&self, index: usize) -> Result<Option<Output>, i64> {
        let msg = self.call(OUTPUT_LIST, &[index as u64])?;
        if msg.data[0] == 0 {
            return Ok(None);
        }
        let (x, y) = unpack(msg.data[1]);
        let (width, height) = unpack(msg.data[2]);
        let flags = msg.data[3];
        Ok(Some(Output {
            index,
            x,
            y,
            width,
            height,
            primary: flags & 1 != 0,
            ease: flags & 2 != 0,
            away: flags & 4 != 0,
        }))
    }

    /// All screens, and the primary one's size becomes
    /// `width` and `height`. With no answer, one screen of that size.
    pub fn outputs(&mut self) -> [Option<Output>; MAX_OUTPUTS] {
        let mut out = [None; MAX_OUTPUTS];
        for (i, slot) in out.iter_mut().enumerate() {
            match self.output(i) {
                Ok(Some(o)) => *slot = Some(o),
                _ => break,
            }
        }
        if out[0].is_none() {
            let (width, height) = (self.width as i32, self.height as i32);
            out[0] = Some(Output {
                index: 0,
                x: 0,
                y: 0,
                width,
                height,
                primary: true,
                ease: true,
                away: false,
            });
        }
        if let Some(p) = out.iter().flatten().find(|o| o.primary) {
            (self.width, self.height) = (p.width as u32, p.height as u32);
        }
        out
    }

    /// Shell and system clients: moves a screen and optionally makes it the
    /// primary one.
    pub fn configure_output(&self, index: usize, x: i32, y: i32, primary: bool) -> Result<(), i64> {
        self.call(OUTPUT_CONFIGURE, &[index as u64, pack(x, y), primary as u64]).map(|_| ())
    }

    /// Shell and system clients: places all of `outputs` at once.
    pub fn configure_outputs(&self, outputs: &[Option<Output>; MAX_OUTPUTS]) -> Result<(), i64> {
        let n = outputs.iter().flatten().count();
        for (i, o) in outputs.iter().flatten().enumerate() {
            let flags = o.primary as u64 | ((i + 1 < n) as u64) << 1;
            self.call(OUTPUT_CONFIGURE, &[o.index as u64, pack(o.x, o.y), flags])?;
        }
        Ok(())
    }

    /// Shell and system clients: turns eased pointer movement on or off.
    pub fn set_pointer_ease(&self, on: bool) -> Result<(), i64> {
        self.call(POINTER_EASE, &[on as u64]).map(|_| ())
    }

    /// (Shell) Shows only this surface and gives it all input, until
    /// [`Display::unlock_screens`].
    pub fn lock_screens(&self, s: &Surface) -> Result<(), i64> {
        self.call(SCREEN_LOCK, &[s.id as u64]).map(|_| ())
    }

    /// (Shell) Shows the desktop again.
    pub fn unlock_screens(&self) -> Result<(), i64> {
        self.call(SCREEN_LOCK, &[0]).map(|_| ())
    }

    /// (Shell) Milliseconds since the user last touched the keyboard or
    /// the mouse.
    pub fn idle_ms(&self) -> Result<u64, i64> {
        self.call(INPUT_IDLE, &[]).map(|r| r.data[0])
    }

    /// (System clients) Sets the keyboard layout.
    pub fn set_keyboard_layout(&self, layout: foddi_keymap::Layout) -> Result<(), i64> {
        self.call(KEYBOARD_LAYOUT, &[layout.index()]).map(|_| ())
    }

    /// The keyboard layout in use.
    pub fn keyboard_layout(&self) -> Result<foddi_keymap::Layout, i64> {
        let r = self.call(KEYBOARD_LAYOUT, &[u64::MAX])?;
        Ok(foddi_keymap::Layout::from_index(r.data[0]).unwrap_or_default())
    }

    /// Shell and system clients: changes every program's appearance.
    pub fn set_appearance(&self, code: u32) -> Result<(), i64> {
        self.call(APPEARANCE_SET, &[code as u64]).map(|_| ())
    }
}

/// The protocol between the display server and a GPU driver.
pub mod gpu {
    /// Reply: `data[0]` number of outputs (≤ 5); `data[1 + i]` =
    /// enabled | width << 16 | height << 32 of output i (its preferred mode).
    pub const GPU_OUTPUTS: u64 = 1;
    /// Show memory `cap` (`w * h * 4` bytes, `0x00RRGGBB`) on output
    /// `data[0]`, `data[1]` = width, `data[2]` = height. Replaces a previous
    /// buffer of that output.
    pub const GPU_SETUP: u64 = 2;
    /// Push rectangle `data[1..5]` (x, y, w, h) of output `data[0]`'s buffer
    /// to the screen.
    pub const GPU_FLUSH: u64 = 3;
}

/// What the display server and the remote desktop server share
/// (ADR-0063): the list of rectangles that changed on remote screens.
pub mod remote {
    use core::sync::atomic::{AtomicU32, Ordering};

    /// Rectangles the ring holds.
    pub const RING_SIZE: usize = 254;

    /// Set in [`Dirty::output`]: the entry is a move, not a change.
    const MOVED: u32 = 1 << 31;

    /// A changed rectangle of remote screen `output` (its number in the
    /// committed list), in that screen's own coordinates. Or a move: the
    /// display server is about to draw in the rectangle what the same
    /// screen showed at `from` (a window was moved, a program scrolled).
    /// A move is a hint: the changed rectangles that follow it cover the
    /// same pixels, and the reader checks the pixels before relying on it.
    #[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
    #[repr(C)]
    pub struct Dirty {
        output: u32,
        pub x: u16,
        pub y: u16,
        pub w: u16,
        pub h: u16,
        from_x: u16,
        from_y: u16,
    }

    impl Dirty {
        pub const fn new(output: u32, x: u16, y: u16, w: u16, h: u16) -> Dirty {
            Dirty { output, x, y, w, h, from_x: 0, from_y: 0 }
        }

        /// The rectangle will show what was at (`from_x`, `from_y`).
        pub const fn moved(output: u32, rect: (u16, u16, u16, u16), from: (u16, u16)) -> Dirty {
            let (x, y, w, h) = rect;
            Dirty { output: output | MOVED, x, y, w, h, from_x: from.0, from_y: from.1 }
        }

        pub const fn output(&self) -> u32 {
            self.output & !MOVED
        }

        /// For a move: where the content was.
        pub const fn from(&self) -> Option<(u16, u16)> {
            if self.output & MOVED != 0 { Some((self.from_x, self.from_y)) } else { None }
        }
    }

    /// Single producer (the display server), single consumer (the remote
    /// desktop server). When the ring is full the producer sets `lost`
    /// instead of waiting: the consumer then sends every screen whole.
    #[repr(C)]
    pub struct Damage {
        /// Next slot the display server writes.
        pub head: AtomicU32,
        /// Next slot the remote desktop server reads.
        pub tail: AtomicU32,
        /// Set when a rectangle did not fit.
        pub lost: AtomicU32,
        _reserved: u32,
        pub rects: [Dirty; RING_SIZE],
    }

    const _: () = assert!(core::mem::size_of::<Damage>() <= 4096);

    impl Damage {
        /// Display server: notes a rectangle.
        pub fn push(&mut self, d: Dirty) {
            let head = self.head.load(Ordering::Relaxed);
            let tail = self.tail.load(Ordering::Acquire);
            if head.wrapping_sub(tail) as usize >= RING_SIZE {
                self.lost.store(1, Ordering::Release);
                return;
            }
            self.rects[head as usize % RING_SIZE] = d;
            self.head.store(head.wrapping_add(1), Ordering::Release);
        }

        /// Remote desktop server: takes the oldest rectangle.
        pub fn pop(&mut self) -> Option<Dirty> {
            let tail = self.tail.load(Ordering::Relaxed);
            let head = self.head.load(Ordering::Acquire);
            if tail == head {
                return None;
            }
            let d = self.rects[tail as usize % RING_SIZE];
            self.tail.store(tail.wrapping_add(1), Ordering::Release);
            Some(d)
        }

        /// Remote desktop server: true (once) if rectangles were lost.
        pub fn take_lost(&mut self) -> bool {
            self.lost.swap(0, Ordering::AcqRel) != 0
        }
    }
}

/// A window as the shell sees it.
pub struct WindowInfo {
    pub id: u32,
    pub focused: bool,
    pub visible: bool,
    /// The client id (from `CLIENT_NEW`) of the program that owns it.
    pub client: u64,
    title: [u8; 32],
    title_len: usize,
}

impl WindowInfo {
    pub fn title(&self) -> &str {
        core::str::from_utf8(&self.title[..self.title_len]).unwrap_or("")
    }
}
