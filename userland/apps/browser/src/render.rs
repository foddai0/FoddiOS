//! Drawing a laid-out page with the bundled fonts, and the font
//! measurements the engine lays pages out with.

use foddi_gfx::fonts::Fonts;
use foddi_gfx::{Canvas, Color, Font, Rect};
use foddi_image::Image;
use foddi_web::layout::{FontKey, Item, Metrics, Page};

static MONO: &[u8] = include_bytes!("../../../../assets/fonts/geist-mono-regular-14.ffnt");

pub struct PageFonts<'a> {
    pub f: &'a Fonts,
    pub mono: Font,
}

impl<'a> PageFonts<'a> {
    pub fn new(f: &'a Fonts) -> PageFonts<'a> {
        PageFonts { f, mono: Font::parse(MONO) }
    }

    /// The closest bundled font: Geist comes in a few sizes and weights,
    /// so sizes are rounded to them.
    pub fn pick(&self, k: FontKey) -> &Font {
        let f = self.f;
        if k.mono {
            return &self.mono;
        }
        match (k.size, k.bold) {
            (..=14, false) => &f.regular14,
            (..=14, true) => &f.medium14,
            (15..=17, false) => &f.regular16,
            (15..=17, true) => &f.semibold16,
            (18..=19, _) => &f.semibold18,
            (20..=24, _) => &f.medium20,
            (25..=36, _) => &f.medium28,
            _ => &f.medium44,
        }
    }
}

impl Metrics for PageFonts<'_> {
    fn width(&self, font: FontKey, text: &str) -> i32 {
        self.pick(font).width(text)
    }

    fn ascent(&self, font: FontKey) -> i32 {
        let f = self.pick(font);
        f.ascent + f.size / 6
    }

    fn line_height(&self, font: FontKey) -> i32 {
        let f = self.pick(font);
        f.line_height + f.size / 3
    }
}

/// Draws the part of `page` that starts `scroll` pixels down into `view`
/// (a rectangle of the canvas).
pub fn draw(
    c: &mut Canvas,
    fonts: &PageFonts,
    page: &Page,
    images: &[Image],
    view: Rect,
    scroll: i32,
) {
    let old = c.set_clip(view.intersect(&c.clip()));
    c.fill_rect(view, Color::hex(page.background));
    let (dx, dy) = (view.x, view.y - scroll);
    let top = scroll - 64;
    let bottom = scroll + view.h + 64;
    for item in &page.items {
        match item {
            Item::Rect { x, y, w, h, color } => {
                if y + h < top || *y > bottom {
                    continue;
                }
                c.fill_rect(Rect::new(x + dx, y + dy, *w, *h), Color::hex(*color));
            }
            Item::Frame { x, y, w, h, color } => {
                if y + h < top || *y > bottom {
                    continue;
                }
                let r = Rect::new(x + dx, y + dy, *w, *h);
                c.fill_round_rect(r, 4, Color::hex(*color));
                c.fill_round_rect(r.inset(1), 3, Color::hex(0xffffff));
            }
            Item::Image { x, y, w, h, image } => {
                if y + h < top || *y > bottom {
                    continue;
                }
                if let Some(img) = images.get(*image as usize) {
                    picture(c, img, Rect::new(x + dx, y + dy, *w, *h));
                }
            }
            Item::Text { x, y, font, color, text, underline } => {
                if *y < top || *y > bottom {
                    continue;
                }
                let f = fonts.pick(*font);
                let end = f.draw(c, x + dx, y + dy, text, Color::hex(*color));
                if *underline {
                    let uy = y + dy + 2.max(f.size / 8);
                    c.fill_rect(Rect::new(x + dx, uy, end - (x + dx), 1), Color::hex(*color));
                }
            }
        }
    }
    c.set_clip(old);
}

/// Draws `img` scaled into `r` (nearest pixel), composed over what is
/// there by its alpha. Only the rows and columns inside the clip are
/// computed.
fn picture(c: &mut Canvas, img: &Image, r: Rect) {
    let clip = r.intersect(&c.clip());
    if clip.w <= 0 || clip.h <= 0 || img.width == 0 || img.height == 0 {
        return;
    }
    let (iw, ih) = (img.width as i64, img.height as i64);
    let mut row = alloc::vec::Vec::with_capacity(clip.w as usize);
    for y in clip.y..clip.y + clip.h {
        let sy = ((y - r.y) as i64 * ih / r.h as i64).min(ih - 1) as usize;
        let src = &img.pixels[sy * iw as usize..(sy + 1) * iw as usize];
        row.clear();
        let mut opaque = true;
        for x in clip.x..clip.x + clip.w {
            let sx = ((x - r.x) as i64 * iw / r.w as i64).min(iw - 1) as usize;
            let p = src[sx];
            opaque &= p >> 24 == 0xff;
            row.push(p);
        }
        if opaque {
            // The window's pixels carry no alpha.
            row.iter_mut().for_each(|p| *p &= 0xff_ffff);
            c.put_row(clip.x, y, &row);
        } else {
            for (i, &p) in row.iter().enumerate() {
                let a = p >> 24;
                if a != 0 {
                    c.blend(clip.x + i as i32, y, Color(p & 0xff_ffff), a);
                }
            }
        }
    }
}
