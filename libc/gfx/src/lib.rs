//! foddi-gfx: software 2D drawing for FoddiOS user programs.
//!
//! Pixels are `u32` values in `0x00RRGGBB` form. A [`Canvas`] borrows a
//! pixel buffer (usually a display surface) and draws filled and rounded
//! rectangles, circles and anti-aliased text with the bundled Geist fonts.
//! [`ui`] holds the Maestrale design tokens and widget drawing helpers.
//! No heap is needed.

#![cfg_attr(not(test), no_std)]

pub mod anim;
pub mod aurora;
pub mod chart;
pub mod font;
pub mod fonts;
pub mod frost;
pub mod icon;
pub mod icons;
pub mod theme;
pub mod ui;

pub use font::Font;

/// An sRGB colour.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Color(pub u32);

impl Color {
    /// From `0xRRGGBB`.
    pub const fn hex(rgb: u32) -> Color {
        Color(rgb & 0x00ff_ffff)
    }

    pub const fn r(self) -> u32 {
        (self.0 >> 16) & 0xff
    }

    pub const fn g(self) -> u32 {
        (self.0 >> 8) & 0xff
    }

    pub const fn b(self) -> u32 {
        self.0 & 0xff
    }

    /// Mixes `self` over `under` with `alpha` (0 = only `under`, 255 =
    /// only `self`).
    pub fn over(self, under: Color, alpha: u32) -> Color {
        if alpha >= 255 {
            return self;
        }
        let inv = 255 - alpha;
        let mix = |a: u32, b: u32| (a * alpha + b * inv + 127) / 255;
        Color(
            mix(self.r(), under.r()) << 16
                | mix(self.g(), under.g()) << 8
                | mix(self.b(), under.b()),
        )
    }
}

/// A rectangle in pixels; `w` and `h` may be 0.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { x, y, w, h }
    }

    pub const fn right(&self) -> i32 {
        self.x + self.w
    }

    pub const fn bottom(&self) -> i32 {
        self.y + self.h
    }

    pub const fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.right() && y < self.bottom()
    }

    pub fn intersect(&self, o: &Rect) -> Rect {
        let x = self.x.max(o.x);
        let y = self.y.max(o.y);
        let w = (self.right().min(o.right()) - x).max(0);
        let h = (self.bottom().min(o.bottom()) - y).max(0);
        Rect { x, y, w, h }
    }

    pub fn union(&self, o: &Rect) -> Rect {
        if self.is_empty() {
            return *o;
        }
        if o.is_empty() {
            return *self;
        }
        let x = self.x.min(o.x);
        let y = self.y.min(o.y);
        Rect { x, y, w: self.right().max(o.right()) - x, h: self.bottom().max(o.bottom()) - y }
    }

    pub const fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }

    /// Shrinks the rectangle by `d` on every side (grows for negative `d`).
    pub const fn inset(&self, d: i32) -> Rect {
        Rect { x: self.x + d, y: self.y + d, w: self.w - 2 * d, h: self.h - 2 * d }
    }

    /// A `w` x `h` rectangle centred in this one.
    pub const fn centered(&self, w: i32, h: i32) -> Rect {
        Rect { x: self.x + (self.w - w) / 2, y: self.y + (self.h - h) / 2, w, h }
    }
}

/// Subsamples per axis for anti-aliased edges (4 x 4 = 16 levels).
const SS: i64 = 4;

/// A drawing target over a pixel buffer, with a clip rectangle.
pub struct Canvas<'a> {
    pixels: &'a mut [u32],
    width: i32,
    height: i32,
    /// Pixels per row.
    stride: usize,
    clip: Rect,
    /// Pixels carry alpha in the top byte (`0xAARRGGBB`, straight alpha):
    /// drawing composes over what is there, including transparent pixels.
    argb: bool,
}

impl<'a> Canvas<'a> {
    /// A canvas whose pixels have an alpha channel (for surfaces created
    /// with the display's alpha flag). Starts as it is: clear it with
    /// [`Canvas::clear`] for full transparency.
    pub fn new_argb(pixels: &'a mut [u32], width: i32, height: i32, stride: usize) -> Canvas<'a> {
        let mut c = Canvas::new(pixels, width, height, stride);
        c.argb = true;
        c
    }

    /// Darkens `r` (within the clip): every colour keeps `keep` parts in
    /// 256 of its brightness. Much cheaper than blending black over it.
    pub fn dim(&mut self, r: Rect, keep: u32) {
        let r = r.intersect(&self.clip);
        let keep = keep.min(256);
        for y in r.y..r.bottom() {
            let row = y as usize * self.stride;
            for p in &mut self.pixels[row + r.x as usize..row + r.right() as usize] {
                let rb = (((*p & 0x00ff_00ff) * keep) >> 8) & 0x00ff_00ff;
                let g = (((*p & 0x0000_ff00) * keep) >> 8) & 0x0000_ff00;
                *p = (*p & 0xff00_0000) | rb | g;
            }
        }
    }

    /// Makes a rounded rectangle fully transparent on an alpha canvas (or
    /// black on an opaque one), with anti-aliased corners: what was there
    /// keeps the part of its opacity the shape does not cover.
    pub fn clear_round_rect(&mut self, r: Rect, radius: i32) {
        let radius = radius.min(r.w / 2).min(r.h / 2).max(0);
        let area = r.intersect(&self.clip);
        for y in area.y..area.bottom() {
            let row = y as usize * self.stride;
            for x in area.x..area.right() {
                let cov = round_rect_coverage(&r, radius, x, y);
                if cov == 0 {
                    continue;
                }
                let p = &mut self.pixels[row + x as usize];
                if self.argb {
                    let a = (*p >> 24) * (255 - cov) / 255;
                    *p = if a == 0 { 0 } else { (a << 24) | (*p & 0x00ff_ffff) };
                } else {
                    *p = Color(0).over(Color(*p), cov).0;
                }
            }
        }
    }

    /// Makes the clip area fully transparent (or black on an opaque canvas).
    pub fn clear(&mut self) {
        let r = self.clip;
        for y in r.y..r.bottom() {
            let row = y as usize * self.stride;
            self.pixels[row + r.x as usize..row + r.right() as usize].fill(0);
        }
    }

    /// Scales the opacity of the clip area of an alpha canvas to `keep`
    /// (0..=255): what was drawn there so far fades as one sheet.
    pub fn fade(&mut self, keep: u32) {
        if keep >= 255 || !self.argb {
            return;
        }
        let r = self.clip;
        for y in r.y..r.bottom() {
            let row = y as usize * self.stride;
            for p in &mut self.pixels[row + r.x as usize..row + r.right() as usize] {
                *p = (*p & 0xff_ffff) | ((*p >> 24) * keep / 255) << 24;
            }
        }
    }

    /// `pixels` must hold at least `stride * height` values.
    pub fn new(pixels: &'a mut [u32], width: i32, height: i32, stride: usize) -> Canvas<'a> {
        assert!(pixels.len() >= stride * height as usize);
        Canvas { pixels, width, height, stride, clip: Rect::new(0, 0, width, height), argb: false }
    }

    pub fn width(&self) -> i32 {
        self.width
    }

    pub fn height(&self) -> i32 {
        self.height
    }

    pub fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.width, self.height)
    }

    /// Restricts drawing to `r` (within the canvas); returns the old clip.
    pub fn set_clip(&mut self, r: Rect) -> Rect {
        let old = self.clip;
        self.clip = r.intersect(&self.bounds());
        old
    }

    pub fn clip(&self) -> Rect {
        self.clip
    }

    /// Copies `row` to (x, y) and the pixels after it, inside the clip.
    pub fn put_row(&mut self, x: i32, y: i32, row: &[u32]) {
        let r = Rect::new(x, y, row.len() as i32, 1).intersect(&self.clip);
        if r.is_empty() {
            return;
        }
        let start = y as usize * self.stride;
        let skip = (r.x - x) as usize;
        self.pixels[start + r.x as usize..start + r.right() as usize]
            .copy_from_slice(&row[skip..skip + r.w as usize]);
    }

    pub fn get(&self, x: i32, y: i32) -> Color {
        if !self.bounds().contains(x, y) {
            return Color(0);
        }
        Color(self.pixels[y as usize * self.stride + x as usize])
    }

    /// Blends `c` over pixel (x, y) with `alpha`, if it is inside the clip.
    #[inline]
    pub fn blend(&mut self, x: i32, y: i32, c: Color, alpha: u32) {
        if alpha == 0 || !self.clip.contains(x, y) {
            return;
        }
        let p = &mut self.pixels[y as usize * self.stride + x as usize];
        if !self.argb {
            *p = c.over(Color(*p), alpha).0;
            return;
        }
        // Porter-Duff "over" with straight alpha.
        let da = *p >> 24;
        let oa = alpha + da * (255 - alpha) / 255;
        if oa == 0 {
            return;
        }
        let mix = |s: u32, d: u32| (s * alpha + d * da * (255 - alpha) / 255) / oa;
        let d = Color(*p);
        *p = oa << 24 | mix(c.r(), d.r()) << 16 | mix(c.g(), d.g()) << 8 | mix(c.b(), d.b());
    }

    pub fn fill_rect(&mut self, r: Rect, c: Color) {
        let r = r.intersect(&self.clip);
        let v = if self.argb { c.0 | 0xff00_0000 } else { c.0 };
        for y in r.y..r.bottom() {
            let row = y as usize * self.stride;
            self.pixels[row + r.x as usize..row + r.right() as usize].fill(v);
        }
    }

    /// Fills `r` with `c` at the given opacity.
    pub fn fill_rect_alpha(&mut self, r: Rect, c: Color, alpha: u32) {
        let r = r.intersect(&self.clip);
        for y in r.y..r.bottom() {
            for x in r.x..r.right() {
                self.blend(x, y, c, alpha);
            }
        }
    }

    /// A vertical gradient from `top` to `bottom`.
    pub fn fill_gradient(&mut self, r: Rect, top: Color, bottom: Color) {
        let h = r.h.max(1) as u32;
        for i in 0..r.h {
            let c = bottom.over(top, i as u32 * 255 / h);
            self.fill_rect(Rect::new(r.x, r.y + i, r.w, 1), c);
        }
    }

    /// Fills a rectangle with rounded corners of `radius`, anti-aliased.
    pub fn fill_round_rect(&mut self, r: Rect, radius: i32, c: Color) {
        self.fill_round_rect_alpha(r, radius, c, 255);
    }

    pub fn fill_round_rect_alpha(&mut self, r: Rect, radius: i32, c: Color, alpha: u32) {
        let radius = radius.min(r.w / 2).min(r.h / 2).max(0);
        let area = r.intersect(&self.clip);
        for y in area.y..area.bottom() {
            for x in area.x..area.right() {
                let cov = round_rect_coverage(&r, radius, x, y);
                if cov > 0 {
                    self.blend(x, y, c, cov * alpha / 255);
                }
            }
        }
    }

    /// Draws the outline of a rounded rectangle, `width` pixels thick,
    /// inside `r`.
    pub fn stroke_round_rect(&mut self, r: Rect, radius: i32, width: i32, c: Color) {
        let radius = radius.min(r.w / 2).min(r.h / 2).max(0);
        let inner = r.inset(width);
        let inner_radius = (radius - width).max(0);
        let area = r.intersect(&self.clip);
        for y in area.y..area.bottom() {
            for x in area.x..area.right() {
                let outer = round_rect_coverage(&r, radius, x, y);
                if outer == 0 {
                    continue;
                }
                let hole = if inner.is_empty() {
                    0
                } else {
                    round_rect_coverage(&inner, inner_radius, x, y)
                };
                self.blend(x, y, c, outer.saturating_sub(hole));
            }
        }
    }

    /// Fills a circle centred at (cx, cy), anti-aliased.
    pub fn fill_circle(&mut self, cx: i32, cy: i32, radius: i32, c: Color) {
        let r = Rect::new(cx - radius, cy - radius, 2 * radius, 2 * radius);
        self.fill_round_rect(r, radius, c);
    }

    /// Blends an 8-bit alpha mask (`w` x `h`, row by row) in colour `c`.
    pub fn draw_mask(&mut self, x: i32, y: i32, w: i32, h: i32, mask: &[u8], c: Color) {
        let area = Rect::new(x, y, w, h).intersect(&self.clip);
        for py in area.y..area.bottom() {
            let row = ((py - y) * w) as usize;
            for px in area.x..area.right() {
                let a = mask[row + (px - x) as usize] as u32;
                self.blend(px, py, c, a);
            }
        }
    }

    /// A soft drop shadow around the rounded rectangle `r` (moved down by
    /// `offset_y`), fading out over `size` pixels from `alpha`. Only the
    /// outside of the shape and the strip its offset uncovers are drawn:
    /// the shape itself goes on top.
    pub fn drop_shadow(
        &mut self,
        r: Rect,
        radius: i32,
        size: i32,
        offset_y: i32,
        c: Color,
        alpha: u32,
    ) {
        let s = Rect::new(r.x, r.y + offset_y, r.w, r.h);
        let area = s.inset(-size).intersect(&self.clip);
        let reach = (size * 4) as i64;
        for y in area.y..area.bottom() {
            let dy = (s.y + radius - y).max(y - (s.bottom() - 1 - radius)).max(0) as i64;
            let mut x = area.x - 1;
            while x + 1 < area.right() {
                x += 1;
                let under_caster = y >= r.y + radius && y < r.bottom() - radius;
                if dy == 0 && under_caster && x >= s.x && x < s.right() - 1 {
                    // Hidden under the shape that casts it: jump past it.
                    x = s.right() - 1;
                    continue;
                }
                // Distance (in 1/4 px) from the rounded rectangle's edge.
                let dx = (s.x + radius - x).max(x - (s.right() - 1 - radius)).max(0) as i64;
                let d = (((dx * dx + dy * dy) * 16) as u64).isqrt() as i64 - radius as i64 * 4;
                if d >= reach {
                    continue;
                }
                if d <= 0 {
                    // Inside the shadow but not under the caster (the strip
                    // the offset uncovers): full strength.
                    if !r.contains(x, y) {
                        self.blend(x, y, c, alpha);
                    }
                    continue;
                }
                let f = (reach - d) as u32;
                self.blend(x, y, c, alpha * f * f / (reach * reach) as u32);
            }
        }
    }
}

/// Coverage (0..=255) of pixel (x, y) by a rounded rectangle.
pub fn round_rect_coverage(r: &Rect, radius: i32, x: i32, y: i32) -> u32 {
    if !r.contains(x, y) {
        return 0;
    }
    if radius == 0 {
        return 255;
    }
    // Which corner box, if any, is the pixel in? (cx, cy) is the centre of
    // that corner's circle.
    let cx = if x < r.x + radius {
        r.x + radius
    } else if x >= r.right() - radius {
        r.right() - radius
    } else {
        return 255;
    };
    let cy = if y < r.y + radius {
        r.y + radius
    } else if y >= r.bottom() - radius {
        r.bottom() - radius
    } else {
        return 255;
    };
    // Supersample the pixel against the circle, in units of 1/(2*SS) px.
    let rr = (radius as i64 * SS * 2).pow(2);
    let mut inside = 0;
    for sy in 0..SS {
        let dy = (y - cy) as i64 * SS * 2 + sy * 2 + 1;
        for sx in 0..SS {
            let dx = (x - cx) as i64 * SS * 2 + sx * 2 + 1;
            if dx * dx + dy * dy <= rr {
                inside += 1;
            }
        }
    }
    (inside * 255 / (SS * SS)) as u32
}
