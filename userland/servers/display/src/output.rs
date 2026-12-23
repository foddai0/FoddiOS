//! Screens. Each output has a back buffer that windows are composed into
//! and a scanout buffer the user sees: the bootloader's framebuffer, or
//! memory shared with the GPU driver. The pointer is drawn only on the
//! scanout buffer, so moving it needs no recomposition.

use foddi_gfx::{Color, Rect};
use libfoddi::display::{gpu, remote};
use libfoddi::ipc::{self, Handle, Message};

use crate::pointer::{self, Shape};

/// Colours of the padlock screen.
const LOCK_BACK: Color = Color(0x0010_1820);
const LOCK_FRONT: Color = Color(0x0090_a0b0);

#[derive(Clone, Copy)]
pub struct Output {
    /// Scanout number on the GPU (0 for the bootloader framebuffer).
    pub index: usize,
    /// Position and size in desktop coordinates.
    pub rect: Rect,
    pub primary: bool,
    /// Back buffer: `rect.w * rect.h` pixels, 0x00RRGGBB.
    pub back: u64,
    /// Scanout buffer and its row length in pixels.
    pub scan: u64,
    pub stride: usize,
    /// Colour bit positions of the scanout buffer (R, G, B).
    pub shifts: (u32, u32, u32),
    /// GPU driver to tell about changes, if the scanout belongs to one.
    pub gpu: Option<Handle>,
    /// For a remote screen (ADR-0063): where the damage ring shared with
    /// the remote desktop server is mapped. 0 for other screens.
    pub damage: u64,
}

impl Output {
    pub fn back(&self) -> &'static mut [u32] {
        let n = self.rect.w as usize * self.rect.h as usize;
        // SAFETY: the back buffer is mapped at `back` with n pixels and is
        // used only by this single-threaded server, one borrow at a time.
        unsafe { core::slice::from_raw_parts_mut(self.back as *mut u32, n) }
    }

    fn scan(&self) -> &'static mut [u32] {
        let n = self.stride * self.rect.h as usize;
        // SAFETY: the scanout buffer is mapped at `scan` with `stride`
        // pixels per row and `rect.h` rows.
        unsafe { core::slice::from_raw_parts_mut(self.scan as *mut u32, n) }
    }

    fn native(&self) -> bool {
        self.shifts == (16, 8, 0)
    }

    fn convert(&self, rgb: u32) -> u32 {
        if self.native() {
            return rgb & 0x00ff_ffff;
        }
        let (r, g, b) = ((rgb >> 16) & 0xff, (rgb >> 8) & 0xff, rgb & 0xff);
        r << self.shifts.0 | g << self.shifts.1 | b << self.shifts.2
    }

    /// Copies `r` (desktop coordinates) from the back buffer to the screen
    /// and draws the pointer `shape` over it, with its hot spot at (px, py).
    pub fn flush(&self, r: Rect, px: i32, py: i32, shape: &Shape) {
        let local = Rect::new(r.x - self.rect.x, r.y - self.rect.y, r.w, r.h)
            .intersect(&Rect::new(0, 0, self.rect.w, self.rect.h));
        if local.is_empty() {
            return;
        }
        let (w, stride) = (self.rect.w as usize, self.stride);
        let (back, scan) = (self.back(), self.scan());
        for y in local.y as usize..local.bottom() as usize {
            let (a, b) = (local.x as usize, local.right() as usize);
            let src = &back[y * w + a..y * w + b];
            let dst = &mut scan[y * stride + a..y * stride + b];
            if self.native() {
                dst.copy_from_slice(src);
            } else {
                for (d, s) in dst.iter_mut().zip(src) {
                    *d = self.convert(*s);
                }
            }
        }
        let (px, py) = (px - shape.hot_x, py - shape.hot_y);
        let p = Rect::new(px, py, shape.width(), shape.height());
        if !p.intersect(&r).is_empty() {
            self.draw_pointer(px, py, shape);
        }
        self.push(local);
    }

    /// Shows a padlock on a dark screen instead of the desktop: what this
    /// machine's own screens show while the desktop is on remote screens.
    /// The back buffer is drawn again when the desktop comes back.
    pub fn lock(&self) {
        let (w, h) = (self.rect.w, self.rect.h);
        let back = self.back();
        back.fill(LOCK_BACK.0);
        let mut bar = |x: i32, y: i32, bw: i32, bh: i32, c: Color| {
            for row in y.max(0)..(y + bh).min(h) {
                for col in x.max(0)..(x + bw).min(w) {
                    back[row as usize * w as usize + col as usize] = c.0;
                }
            }
        };
        // Shackle (two legs and the top), body, keyhole.
        let (cx, cy) = (w / 2, h / 2);
        bar(cx - 34, cy - 70, 12, 50, LOCK_FRONT);
        bar(cx + 22, cy - 70, 12, 50, LOCK_FRONT);
        bar(cx - 34, cy - 82, 68, 12, LOCK_FRONT);
        bar(cx - 52, cy - 20, 104, 80, LOCK_FRONT);
        bar(cx - 6, cy + 6, 12, 28, LOCK_BACK);
        let scan = self.scan();
        for y in 0..h as usize {
            for x in 0..w as usize {
                scan[y * self.stride + x] = self.convert(back[y * w as usize + x]);
            }
        }
        self.push(Rect::new(0, 0, w, h));
    }

    /// Shows a picture of `w` x `h` pixels at the screen's top left corner
    /// and nothing else: the server console on a machine whose desktop is
    /// on remote screens only.
    pub fn show(&self, picture: &[u32], w: usize, h: usize) {
        let (sw, sh) = (self.rect.w as usize, self.rect.h as usize);
        let back = self.back();
        back.fill(LOCK_BACK.0);
        let cols = w.min(sw);
        for y in 0..h.min(sh) {
            back[y * sw..y * sw + cols].copy_from_slice(&picture[y * w..y * w + cols]);
        }
        let scan = self.scan();
        for y in 0..sh {
            for x in 0..sw {
                scan[y * self.stride + x] = self.convert(back[y * sw + x]);
            }
        }
        self.push(Rect::new(0, 0, self.rect.w, self.rect.h));
    }

    fn draw_pointer(&self, px: i32, py: i32, shape: &Shape) {
        let (back, scan) = (self.back(), self.scan());
        let w = self.rect.w as usize;
        for (dy, row) in shape.rows.iter().enumerate() {
            for (dx, &a) in row.iter().enumerate() {
                let (x, y) = (px + dx as i32 - self.rect.x, py + dy as i32 - self.rect.y);
                if a == b' ' || x < 0 || y < 0 || x >= self.rect.w || y >= self.rect.h {
                    continue;
                }
                let under = Color(back[y as usize * w + x as usize]);
                scan[y as usize * self.stride + x as usize] =
                    self.convert(pointer::color(a, under).0);
            }
        }
    }

    /// For a remote screen: says that the part of `to` (desktop
    /// coordinates) on this screen is about to show what the screen had
    /// (`dx`, `dy`) before it, so the remote desktop server can send a
    /// copy. Small areas are not worth a hint.
    pub fn moved(&self, to: Rect, dx: i32, dy: i32) {
        if self.damage == 0 {
            return;
        }
        let screen = Rect::new(0, 0, self.rect.w, self.rect.h);
        let to = Rect::new(to.x - self.rect.x, to.y - self.rect.y, to.w, to.h).intersect(&screen);
        let from = Rect::new(to.x - dx, to.y - dy, to.w, to.h).intersect(&screen);
        if from.w < 32 || from.h < 32 {
            return;
        }
        // SAFETY: as in `push`.
        let ring = unsafe { &mut *(self.damage as *mut remote::Damage) };
        ring.push(remote::Dirty::moved(
            self.index as u32,
            ((from.x + dx) as u16, (from.y + dy) as u16, from.w as u16, from.h as u16),
            (from.x as u16, from.y as u16),
        ));
    }

    /// Tells the GPU driver that `local` changed.
    pub fn push(&self, local: Rect) {
        if let Some(g) = self.gpu {
            let mut msg = Message::new(gpu::GPU_FLUSH);
            msg.data[..5].copy_from_slice(&[
                self.index as u64,
                local.x as u64,
                local.y as u64,
                local.w as u64,
                local.h as u64,
            ]);
            let _ = ipc::call(g, &mut msg);
        }
        if self.damage != 0 && !local.is_empty() {
            // SAFETY: `damage` is where the server mapped 4 KiB of memory
            // for this session's ring, which stays mapped as long as an
            // output refers to it; only this single-threaded server
            // writes the producer side.
            let ring = unsafe { &mut *(self.damage as *mut remote::Damage) };
            ring.push(remote::Dirty::new(
                self.index as u32,
                local.x as u16,
                local.y as u16,
                local.w as u16,
                local.h as u16,
            ));
        }
    }
}
