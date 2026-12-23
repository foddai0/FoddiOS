//! The session's screens: memory the display server draws remote screens
//! into, the ring of changed rectangles, and input sent the other way
//! (`REMOTE_*`, `INPUT_*` in `libfoddi::display`).

use foddi_frd::layout::Layout;
use libfoddi::display::remote::{Damage, Dirty};
use libfoddi::display::{
    CLIPBOARD_GET, CLIPBOARD_SET, INPUT_CODE, INPUT_POINTER, KEYBOARD_LAYOUT, MAX_OUTPUTS,
    REMOTE_BEGIN, REMOTE_COMMIT, REMOTE_END, REMOTE_OUTPUT, pack,
};
use libfoddi::ipc::{self, Handle, Message, rights};
use libfoddi::syscall::{EINVAL, uptime_ms};

/// Where the damage ring is mapped.
const RING_ADDR: u64 = 0x3000_0000;
/// Where screen `i`'s picture is mapped: room for the largest screen (7680 x 7680 pixels) each.
const SCREEN_ADDR: u64 = 0x1_0000_0000;
const SCREEN_STEP: u64 = 0x1000_0000;
/// Where the copy of what the client shows of screen `i` is mapped.
const SHADOW_ADDR: u64 = 0x2_0000_0000;
/// Where clipboard text on its way to the client is mapped, and after it
/// the text arriving from the client.
const CLIP_ADDR: u64 = 0x3800_0000;
/// The most clipboard text that travels: the protocol's limit.
pub const CLIP_MAX: usize = foddi_frd::clipboard::MAX_TOTAL as usize;

#[derive(Clone, Copy)]
struct Screen {
    w: i32,
    h: i32,
}

pub struct Screens {
    display: Handle,
    screens: [Screen; MAX_OUTPUTS],
    count: usize,
    /// How many screens have their copy of the client's picture mapped.
    shadows: usize,
    ring: bool,
    /// The two memory objects for clipboard text (out, in), mapped at
    /// `CLIP_ADDR` and `CLIP_MAX` after it once they are made.
    clip: Option<(Handle, Handle)>,
}

fn call(ep: Handle, label: u64, data: &[u64], cap: Option<Handle>) -> Result<(), i64> {
    let mut msg = Message::new(label);
    msg.data[..data.len()].copy_from_slice(data);
    if let Some(c) = cap {
        msg.cap = c as u64;
    }
    ipc::call(ep, &mut msg)?;
    match msg.label as i64 {
        0 => Ok(()),
        e => Err(e),
    }
}

impl Screens {
    pub const fn new(display: Handle) -> Screens {
        Screens {
            display,
            screens: [Screen { w: 0, h: 0 }; MAX_OUTPUTS],
            count: 0,
            shadows: 0,
            ring: false,
            clip: None,
        }
    }

    pub fn count(&self) -> usize {
        self.count
    }

    pub fn size(&self, i: usize) -> (i32, i32) {
        (self.screens[i].w, self.screens[i].h)
    }

    fn unmap(&mut self) {
        for i in 0..self.count {
            let _ = ipc::mem_unmap(SCREEN_ADDR + i as u64 * SCREEN_STEP);
        }
        for i in 0..self.shadows {
            let _ = ipc::mem_unmap(SHADOW_ADDR + i as u64 * SCREEN_STEP);
        }
        self.shadows = 0;
        if self.ring {
            let _ = ipc::mem_unmap(RING_ADDR);
        }
        self.count = 0;
        self.ring = false;
    }

    fn share(&self, mem: Handle, label: u64, data: &[u64]) -> Result<(), i64> {
        let dup = ipc::cap_dup(mem, rights::READ | rights::WRITE | rights::GRANT)?;
        let r = call(self.display, label, data, Some(dup));
        let _ = ipc::cap_close(dup);
        r
    }

    /// Moves the desktop to the screens of `layout`; the first one is the
    /// primary. On an error the desktop is back on the machine's own
    /// screens and no screen is kept here.
    pub fn set(&mut self, layout: &Layout) -> Result<(), i64> {
        if layout.count == 0 || layout.count > MAX_OUTPUTS {
            return Err(EINVAL);
        }
        // The previous screens stay with the display server until it has
        // the new ones (`REMOTE_COMMIT` swaps them), so the desktop does
        // not go to the machine's own screens and back; only this side's
        // view of them goes now.
        self.unmap();
        let ring = ipc::mem_create(4096)?;
        let mapped = ipc::mem_map(ring, RING_ADDR);
        let shared = mapped.and_then(|_| self.share(ring, REMOTE_BEGIN, &[]));
        let _ = ipc::cap_close(ring);
        if let Err(e) = shared {
            let _ = ipc::mem_unmap(RING_ADDR);
            return Err(e);
        }
        self.ring = true;
        for (i, s) in layout.screens().iter().enumerate() {
            let (w, h) = (s.w as i32, s.h as i32);
            let size = w as u64 * h as u64 * 4;
            // The copy of what the client shows, to send only what differs.
            let shadow = ipc::mem_create(size).and_then(|mem| {
                let r = ipc::mem_map(mem, SHADOW_ADDR + i as u64 * SCREEN_STEP);
                let _ = ipc::cap_close(mem);
                r
            });
            if let Err(e) = shadow {
                let _ = call(self.display, REMOTE_END, &[], None);
                self.unmap();
                return Err(e);
            }
            self.shadows = i + 1;
            let made = ipc::mem_create(size).and_then(|mem| {
                let r = ipc::mem_map(mem, SCREEN_ADDR + i as u64 * SCREEN_STEP).and_then(|_| {
                    self.count = i + 1;
                    self.share(mem, REMOTE_OUTPUT, &[pack(s.x, s.y), pack(w, h), (i == 0) as u64])
                });
                let _ = ipc::cap_close(mem);
                r
            });
            if let Err(e) = made {
                let _ = call(self.display, REMOTE_END, &[], None);
                self.unmap();
                return Err(e);
            }
            self.screens[i] = Screen { w, h };
        }
        if let Err(e) = call(self.display, REMOTE_COMMIT, &[], None) {
            let _ = call(self.display, REMOTE_END, &[], None);
            self.unmap();
            return Err(e);
        }
        Ok(())
    }

    /// The session ended: the desktop goes back to the machine's screens.
    pub fn end(&mut self) {
        if self.count > 0 || self.ring {
            let _ = call(self.display, REMOTE_END, &[], None);
        }
        self.unmap();
    }

    fn damage(&mut self) -> Option<&mut Damage> {
        // SAFETY: while `ring` is set, 4 KiB of shared memory are mapped at
        // RING_ADDR; `Damage` fits them, is valid for any bit pattern, and
        // this single-threaded program is the only consumer.
        self.ring.then(|| unsafe { &mut *(RING_ADDR as *mut Damage) })
    }

    pub fn next_dirty(&mut self) -> Option<Dirty> {
        self.damage()?.pop()
    }

    pub fn take_lost(&mut self) -> bool {
        self.damage().is_some_and(|d| d.take_lost())
    }

    /// `w` pixels of row `y` of screen `i`, from column `x`; empty if the
    /// run is not inside the screen.
    pub fn row(&self, i: usize, x: i32, y: i32, w: i32) -> &[u32] {
        if i >= self.count {
            return &[];
        }
        let s = &self.screens[i];
        if x < 0 || y < 0 || w < 0 || x + w > s.w || y >= s.h {
            return &[];
        }
        let base = SCREEN_ADDR + i as u64 * SCREEN_STEP;
        let at = (y as usize * s.w as usize + x as usize) * 4;
        // SAFETY: screen `i`'s memory of `s.w * s.h` pixels is mapped at
        // `base` while it is counted, and the bounds were checked above.
        // The display server writes it at the same time: a torn row only
        // shows pixels of two frames, and the changed rectangle comes
        // again through the ring.
        unsafe { core::slice::from_raw_parts((base + at as u64) as *const u32, w as usize) }
    }

    /// The same run of the copy of what the client shows.
    pub fn shadow(&mut self, i: usize, x: i32, y: i32, w: i32) -> &mut [u32] {
        if i >= self.shadows || i >= self.count {
            return &mut [];
        }
        let s = &self.screens[i];
        if x < 0 || y < 0 || w < 0 || x + w > s.w || y >= s.h {
            return &mut [];
        }
        let base = SHADOW_ADDR + i as u64 * SCREEN_STEP;
        let at = (y as usize * s.w as usize + x as usize) * 4;
        // SAFETY: screen `i`'s copy of `s.w * s.h` pixels is mapped at
        // `base` while it is counted, the bounds were checked above, and
        // only this single-threaded program has the memory: the borrow of
        // `self` makes this the one reference.
        unsafe { core::slice::from_raw_parts_mut((base + at as u64) as *mut u32, w as usize) }
    }

    /// How many pixels of the rectangle `to` = (x, y, w, h) of screen `i`
    /// are now what the client shows at `from`: what a copy would get
    /// right. Zero if either rectangle is not inside the screen.
    pub fn moved_right(&mut self, i: usize, to: (i32, i32, i32, i32), from: (i32, i32)) -> usize {
        let (x, y, w, h) = to;
        let mut right = 0;
        for r in 0..h {
            let now = self.row(i, x, y + r, w);
            let (at, len) = (now.as_ptr(), now.len());
            let old = self.shadow(i, from.0, from.1 + r, w);
            if len == 0 || old.len() != len {
                return 0;
            }
            // SAFETY: `row` gave these `len` pixels of the screen's
            // memory, which stays mapped and is another mapping than the
            // shadow that `old` borrows.
            let now = unsafe { core::slice::from_raw_parts(at, len) };
            right += now.iter().zip(old.iter()).filter(|(n, o)| *n & 0x00ff_ffff == **o).count();
        }
        right
    }

    /// The client copied `from` to `to`: the same in the copy of what it
    /// shows. The rectangles may overlap.
    pub fn shadow_move(&mut self, i: usize, to: (i32, i32, i32, i32), from: (i32, i32)) {
        let (x, y, w, h) = to;
        if i >= self.shadows || i >= self.count {
            return;
        }
        let s = &self.screens[i];
        let inside = |x: i32, y: i32| x >= 0 && y >= 0 && x + w <= s.w && y + h <= s.h;
        if w <= 0 || h <= 0 || !inside(x, y) || !inside(from.0, from.1) {
            return;
        }
        let base = (SHADOW_ADDR + i as u64 * SCREEN_STEP) as *mut u32;
        let stride = s.w as usize;
        for k in 0..h {
            // Downwards moves start at the bottom row, so no row is read
            // after it was written.
            let r = if y > from.1 { h - 1 - k } else { k };
            let src = (from.1 + r) as usize * stride + from.0 as usize;
            let dst = (y + r) as usize * stride + x as usize;
            // SAFETY: both runs of `w` pixels are inside the screen's
            // copy (checked above), which only this single-threaded
            // program has; `copy` allows them to overlap within a row.
            unsafe { core::ptr::copy(base.add(src), base.add(dst), w as usize) };
        }
    }

    /// Adler-32 (RFC 1950) of the copy of what the client shows on screen
    /// `i`, as the bytes of its pixels. For the boot tests' log only: never
    /// sent, never used to find or cache content.
    pub fn shadow_sum(&mut self, i: usize) -> u32 {
        let (w, h) = self.size(i);
        let (mut a, mut b) = (1u32, 0u32);
        for y in 0..h {
            for p in self.shadow(i, 0, y, w).iter() {
                for byte in p.to_le_bytes() {
                    a += byte as u32;
                    b += a;
                }
                // Far below the 5552 bytes after which the sums could
                // overflow.
                a %= 65521;
                b %= 65521;
            }
        }
        b << 16 | a
    }

    // ---- clipboard --------------------------------------------------------

    /// The memory for clipboard text, made at the first use and kept.
    fn clip_mem(&mut self) -> Result<(Handle, Handle), i64> {
        if let Some(c) = self.clip {
            return Ok(c);
        }
        let make = |addr: u64| {
            let mem = ipc::mem_create(CLIP_MAX as u64)?;
            match ipc::mem_map(mem, addr) {
                Ok(_) => Ok(mem),
                Err(e) => {
                    let _ = ipc::cap_close(mem);
                    Err(e)
                }
            }
        };
        let out = make(CLIP_ADDR)?;
        let into = match make(CLIP_ADDR + CLIP_MAX as u64) {
            Ok(m) => m,
            Err(e) => {
                let _ = ipc::mem_unmap(CLIP_ADDR);
                let _ = ipc::cap_close(out);
                return Err(e);
            }
        };
        self.clip = Some((out, into));
        Ok((out, into))
    }

    /// Length and sequence number of the desktop's clipboard.
    pub fn clipboard_state(&self) -> Option<(u64, u64)> {
        let mut msg = Message::new(CLIPBOARD_GET);
        ipc::call(self.display, &mut msg).ok()?;
        (msg.label == 0).then_some((msg.data[0], msg.data[1]))
    }

    /// Copies the desktop's clipboard text for sending; its length, or
    /// `None` if it cannot be read or is larger than `CLIP_MAX`.
    pub fn clipboard_take(&mut self) -> Option<usize> {
        let (out, _) = self.clip_mem().ok()?;
        let dup = ipc::cap_dup(out, rights::READ | rights::WRITE | rights::GRANT).ok()?;
        let mut msg = Message::new(CLIPBOARD_GET);
        msg.cap = dup as u64;
        let r = ipc::call(self.display, &mut msg);
        let _ = ipc::cap_close(dup);
        r.ok()?;
        (msg.label == 0 && msg.data[0] <= CLIP_MAX as u64).then_some(msg.data[0] as usize)
    }

    /// The text copied by `clipboard_take`.
    pub fn clipboard_out(&self) -> &[u8] {
        if self.clip.is_none() {
            return &[];
        }
        // SAFETY: while `clip` is set, CLIP_MAX bytes are mapped at
        // CLIP_ADDR; only this single-threaded program reads them, and the
        // display server writes them only inside `clipboard_take`.
        unsafe { core::slice::from_raw_parts(CLIP_ADDR as *const u8, CLIP_MAX) }
    }

    /// Where text arriving from the client is put together.
    pub fn clipboard_in(&mut self) -> &mut [u8] {
        if self.clip_mem().is_err() {
            return &mut [];
        }
        // SAFETY: CLIP_MAX bytes are mapped after the outgoing text for as
        // long as `clip` is set; `&mut self` makes this borrow unique.
        unsafe {
            core::slice::from_raw_parts_mut((CLIP_ADDR + CLIP_MAX as u64) as *mut u8, CLIP_MAX)
        }
    }

    /// Fills both text buffers with zeros, so nothing of a session's
    /// clipboard stays in this program after it.
    pub fn clipboard_wipe(&mut self) {
        if self.clip.is_some() {
            // SAFETY: while `clip` is set, 2 * CLIP_MAX bytes are mapped
            // from CLIP_ADDR, and no borrow of them is alive here.
            unsafe { core::ptr::write_bytes(CLIP_ADDR as *mut u8, 0, 2 * CLIP_MAX) };
        }
    }

    /// Makes the first `len` bytes of the arriving text the desktop's
    /// clipboard; returns the clipboard's new sequence number.
    pub fn clipboard_put(&mut self, len: usize) -> Result<u64, i64> {
        let (_, into) = self.clip_mem()?;
        let mut msg = Message::new(CLIPBOARD_SET);
        msg.data[0] = len as u64;
        let dup = if len > 0 {
            let d = ipc::cap_dup(into, rights::READ | rights::GRANT)?;
            msg.cap = d as u64;
            Some(d)
        } else {
            None
        };
        let r = ipc::call(self.display, &mut msg);
        if let Some(d) = dup {
            let _ = ipc::cap_close(d);
        }
        r?;
        match msg.label as i64 {
            0 => Ok(msg.data[0]),
            e => Err(e),
        }
    }

    /// A key code of `foddi_keymap` for the window that has the focus.
    pub fn code(&self, code: u32) {
        let _ = call(self.display, INPUT_CODE, &[code as u64], None);
    }

    /// The keyboard layout of the machine, for clients that do not tell
    /// theirs.
    pub fn machine_layout(&self) -> Option<foddi_keymap::Layout> {
        let mut msg = Message::new(KEYBOARD_LAYOUT);
        msg.data[0] = u64::MAX;
        ipc::call(self.display, &mut msg).ok()?;
        if msg.label != 0 {
            return None;
        }
        foddi_keymap::Layout::from_index(msg.data[0])
    }

    /// The pointer at `at` (desktop coordinates), with the buttons held
    /// and wheel steps.
    pub fn pointer(&self, at: (i32, i32), buttons: u64, wheel: i64) {
        let data = [pack(at.0, at.1), buttons, wheel as u64, 0, uptime_ms()];
        let _ = call(self.display, INPUT_POINTER, &data, None);
    }
}
