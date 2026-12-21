//! Design tokens and desktop widgets.
//!
//! The colours and type come from the Maestrale design system; the controls
//! have desktop proportions (compact, small radii) rather than web ones.
//! Widgets are drawn immediate-mode style: the program keeps its own state
//! (text, focus, hover) and redraws a widget when that state changes. Hit
//! testing is just `Rect::contains`.

use crate::icon::{self, Icon};
use crate::theme::{self, Wallpaper};
use crate::{Canvas, Color, Font, Rect, aurora};

/// Semantic colour tokens of the current appearance (see [`crate::theme`]).
/// Each is a function because the user can change theme and mode while a
/// program runs.
pub mod color {
    use crate::Color;
    use crate::theme::{self, Brand, Mode, Neutral};

    fn n() -> &'static Neutral {
        theme::get().tokens().0
    }

    fn b() -> &'static Brand {
        theme::get().tokens().1
    }

    macro_rules! tokens {
        ($set:ident: $($name:ident),* $(,)?) => {
            $(
                #[inline]
                pub fn $name() -> Color {
                    $set().$name
                }
            )*
        };
    }

    tokens!(n: canvas, surface, foreground, muted, border, nav_fill, nav_hover, control_border,
        control_hover, control_pressed, separator, tile_disabled, success, warning, danger,
        on_tile, desktop, title_focused, title_unfocused, frame_border,
        title_separator, title_text, title_muted, caption_hover, caption_pressed,
        caption_disabled, close_hover, close_pressed, shadow, taskbar, taskbar_edge, overlay,
        tooltip, tooltip_border, card_hover);
    tokens!(b: primary, primary_hover, primary_pressed, primary_disabled, on_primary,
        nav_active, nav_active_text, brand_soft, selection, wall_top, wall_bottom);

    /// The alpha (0-255) of the window shadow, the taskbar, its top edge
    /// and the hover overlay.
    pub fn shadow_alpha() -> u32 {
        n().shadow_alpha
    }
    pub fn taskbar_alpha() -> u32 {
        n().taskbar_alpha
    }
    pub fn taskbar_edge_alpha() -> u32 {
        n().taskbar_edge_alpha
    }
    pub fn overlay_alpha() -> u32 {
        n().overlay_alpha
    }

    /// The aurora's sky (top, bottom) and lights.
    pub fn aurora_sky() -> [Color; 2] {
        b().aurora_sky
    }
    pub fn aurora_lights() -> [Color; 3] {
        b().aurora_lights
    }

    /// The wallpaper's glows.
    pub fn wall_glows() -> [Color; 3] {
        b().wall_glows
    }

    /// The number of chart series colours.
    pub const SERIES: usize = 6;

    /// Chart series colour `i` (wrapping after [`SERIES`]): the accent
    /// first, then cyan, green, amber, violet and rose, each at least 3:1
    /// against `canvas` and `surface` (ADR-0062).
    pub fn series(i: usize) -> Color {
        let i = i % SERIES;
        if i == 0 {
            return b().primary;
        }
        const DARK: [u32; SERIES - 1] = [0x4cc9e0, 0x4fc27a, 0xf0b44a, 0xa98cf0, 0xf27a9a];
        const LIGHT: [u32; SERIES - 1] = [0x0e7490, 0x15803d, 0xa16207, 0x6d4fc4, 0xbe185d];
        Color::hex(if is_light() { LIGHT[i - 1] } else { DARK[i - 1] })
    }

    /// True in light mode.
    pub fn is_light() -> bool {
        theme::get().mode == Mode::Light
    }

    /// A colour with no token of its own (file type tints, say), given
    /// for each mode.
    pub fn by_mode(dark: u32, light: u32) -> Color {
        Color::hex(if is_light() { light } else { dark })
    }
}

/// Sizes in pixels.
pub mod size {
    /// Buttons, segmented controls, menu rows.
    pub const CONTROL_HEIGHT: i32 = 32;
    pub const FIELD_HEIGHT: i32 = 34;
    pub const CONTROL_RADIUS: i32 = 6;
    pub const MENU_RADIUS: i32 = 10;
    pub const PANEL_RADIUS: i32 = 14;
    pub const BUTTON_PADDING: i32 = 16;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Normal,
    Hover,
    Pressed,
    Disabled,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ButtonKind {
    /// Filled with the primary colour: the default action of a window.
    Primary,
    /// White with an outline: other actions.
    Secondary,
}

/// The width a button needs for `label` (at least 88 px, like desktop
/// dialog buttons).
pub fn button_width(font: &Font, label: &str) -> i32 {
    (font.width(label) + 2 * size::BUTTON_PADDING).max(88)
}

fn centered_label(c: &mut Canvas, font: &Font, r: Rect, label: &str, color: Color) {
    let x = r.x + (r.w - font.width(label)) / 2;
    font.draw_centered_v(c, x, r.y, r.h, label, color);
}

/// A push button: a pill, its ends half as round as it is tall
/// (ADR-0080).
pub fn button(c: &mut Canvas, font: &Font, r: Rect, label: &str, kind: ButtonKind, state: State) {
    let rad = r.h / 2;
    match kind {
        ButtonKind::Primary => {
            let fill = match state {
                State::Normal => color::primary(),
                State::Hover => color::primary_hover(),
                State::Pressed => color::primary_pressed(),
                State::Disabled => color::primary_disabled(),
            };
            c.fill_round_rect(r, rad, fill);
            centered_label(c, font, r, label, color::on_primary());
        }
        ButtonKind::Secondary => {
            let fill = match state {
                State::Hover => color::control_hover(),
                State::Pressed => color::control_pressed(),
                _ => color::surface(),
            };
            c.fill_round_rect(r, rad, color::control_border());
            c.fill_round_rect(r.inset(1), rad - 1, fill);
            let text = if state == State::Disabled { color::muted() } else { color::foreground() };
            centered_label(c, font, r, label, text);
        }
    }
}

/// Rectangles of the segments of a segmented control in `r`.
pub fn segments<const N: usize>(r: Rect) -> [Rect; N] {
    let inner = r.inset(2);
    let w = inner.w / N as i32;
    core::array::from_fn(|i| Rect::new(inner.x + i as i32 * w, inner.y, w, inner.h))
}

/// A segmented control (mutually exclusive choices side by side).
pub fn segmented<const N: usize>(
    c: &mut Canvas,
    font: &Font,
    r: Rect,
    labels: [&str; N],
    selected: usize,
    hover: Option<usize>,
) {
    // A pill holding pills, like the buttons.
    c.fill_round_rect(r, r.h / 2, color::nav_fill());
    for (i, seg) in segments::<N>(r).into_iter().enumerate() {
        let rad = seg.h / 2;
        if i == selected {
            c.fill_round_rect(seg, rad, color::control_border());
            c.fill_round_rect(seg.inset(1), rad - 1, color::surface());
        } else if hover == Some(i) {
            c.fill_round_rect(seg, rad, color::nav_hover());
        }
        let text = if i == selected { color::foreground() } else { color::muted() };
        centered_label(c, font, seg, labels[i], text);
    }
}

/// A single-line text field. Shows `placeholder` when `text` is empty and
/// a caret after the text when `caret` is true.
pub fn text_field(
    c: &mut Canvas,
    font: &Font,
    r: Rect,
    text: &str,
    placeholder: &str,
    focused: bool,
    caret: bool,
) {
    let rad = size::CONTROL_RADIUS;
    if focused {
        // Focus ring: primary outline plus a soft halo.
        c.fill_round_rect(r.inset(-3), rad + 3, color::brand_soft());
        c.fill_round_rect(r, rad, color::primary());
        c.fill_round_rect(r.inset(2), rad - 2, color::surface());
    } else {
        c.fill_round_rect(r, rad, color::control_border());
        c.fill_round_rect(r.inset(1), rad - 1, color::surface());
    }
    let pad = 10;
    let old = c.set_clip(r.inset(2).intersect(&c.clip()));
    let end = if text.is_empty() {
        font.draw_centered_v(c, r.x + pad, r.y, r.h, placeholder, color::muted());
        r.x + pad - 2
    } else {
        font.draw_centered_v(c, r.x + pad, r.y, r.h, text, color::foreground())
    };
    if focused && caret {
        let h = font.size + 2;
        c.fill_rect(Rect::new(end + 1, r.y + (r.h - h) / 2, 1, h), color::foreground());
    }
    c.set_clip(old);
}

/// A content panel: surface on canvas, no border or shadow.
pub fn panel(c: &mut Canvas, r: Rect) {
    c.fill_round_rect(r, size::PANEL_RADIUS, color::surface());
}

/// How opaque the tint of a glass panel is: text stays easy to read while
/// the blurred desktop still shows through.
pub const GLASS_TINT: u32 = 196;

/// A panel of frosted glass on an alpha canvas: a rim, a translucent tint
/// in the surface colour and a faint light along the top edge. Returns the
/// area and radius to hand to the display server (`Display::set_glass`),
/// which blurs what is below it.
pub fn glass_panel(c: &mut Canvas, r: Rect, radius: i32) -> (Rect, i32) {
    let inner = r.inset(1);
    c.fill_round_rect(r, radius, color::control_border());
    c.clear_round_rect(inner, radius - 1);
    c.fill_round_rect_alpha(inner, radius - 1, color::surface(), GLASS_TINT);
    let light = Rect::new(inner.x + radius, inner.y, inner.w - 2 * radius, 1);
    c.fill_rect_alpha(light, color::taskbar_edge(), color::taskbar_edge_alpha());
    (inner, radius - 1)
}

/// The background of a popup menu.
pub fn menu_background(c: &mut Canvas, r: Rect) {
    c.fill_round_rect(r, size::MENU_RADIUS, color::control_border());
    c.fill_round_rect(r.inset(1), size::MENU_RADIUS - 1, color::surface());
}

/// A menu row with a coloured icon tile and a label.
pub fn menu_item(
    c: &mut Canvas,
    font: &Font,
    r: Rect,
    tile_color: Color,
    glyph: Icon,
    label: &str,
    state: State,
) {
    if matches!(state, State::Hover | State::Pressed) {
        c.fill_round_rect(r, size::CONTROL_RADIUS, color::nav_hover());
    }
    let tile = Rect::new(r.x + 8, r.y + (r.h - 24) / 2, 24, 24);
    let tile_color = if state == State::Disabled { color::tile_disabled() } else { tile_color };
    app_tile(c, tile, icon_radius(24, 6), tile_color);
    icon::draw(c, glyph, tile.x + 4, tile.y + 4, 16, color::on_tile());
    let text = if state == State::Disabled { color::muted() } else { color::foreground() };
    font.draw_centered_v(c, tile.right() + 10, r.y, r.h, label, text);
}

/// The FoddiOS mark: a primary rounded square with a white "F".
pub fn logo(c: &mut Canvas, font: &Font, r: Rect) {
    c.fill_round_rect(r, icon_radius(r.w, r.w * 3 / 10), color::primary());
    let x = r.x + (r.w - font.width("F")) / 2;
    font.draw_centered_v(c, x, r.y, r.h, "F", color::on_primary());
}

/// A label on the left and a value on the right, with a separator below
/// (property lists such as "About").
pub fn property_row(
    c: &mut Canvas,
    label_font: &Font,
    value_font: &Font,
    r: Rect,
    label: &str,
    value: &str,
) {
    label_font.draw_centered_v(c, r.x, r.y, r.h, label, color::muted());
    let w = value_font.width(value);
    value_font.draw_centered_v(c, r.right() - w, r.y, r.h, value, color::foreground());
    c.fill_rect(Rect::new(r.x, r.bottom() - 1, r.w, 1), color::separator());
}

/// The size of a [`toggle`] switch.
pub const TOGGLE_W: i32 = 40;
pub const TOGGLE_H: i32 = 20;

/// An on/off switch of [`TOGGLE_W`] x [`TOGGLE_H`] at (x, y).
pub fn toggle(c: &mut Canvas, x: i32, y: i32, on: bool, state: State) {
    let r = Rect::new(x, y, TOGGLE_W, TOGGLE_H);
    let rad = TOGGLE_H / 2;
    let knob = if on {
        let fill = if state == State::Hover { color::primary_hover() } else { color::primary() };
        c.fill_round_rect(r, rad, fill);
        color::on_primary()
    } else {
        let fill = if state == State::Hover { color::control_hover() } else { color::surface() };
        c.fill_round_rect(r, rad, color::muted());
        c.fill_round_rect(r.inset(1), rad - 1, fill);
        color::muted()
    };
    let d = if state == State::Hover { 14 } else { 12 };
    let cx = if on { r.right() - rad } else { r.x + rad };
    c.fill_circle(cx, r.y + rad, d / 2, knob);
}

/// Room at both ends of a [`slider`]'s track for half its knob.
const SLIDER_PAD: i32 = 9;

/// The position of the knob of a slider `r` that stands at `value`.
fn slider_knob(r: Rect, value: i32) -> i32 {
    r.x + SLIDER_PAD + (r.w - 2 * SLIDER_PAD) * value.clamp(0, 100) / 100
}

/// The value (0-100) that a pointer at `x` chooses on the slider `r`.
pub fn slider_value(r: Rect, x: i32) -> i32 {
    let track = (r.w - 2 * SLIDER_PAD).max(1);
    ((x - r.x - SLIDER_PAD) * 100 + track / 2).div_euclid(track).clamp(0, 100)
}

/// A slider standing at `value` (0-100): a thin track in the middle of
/// `r`, filled up to the knob; grey when what it sets is `off` (muted
/// sound, say).
pub fn slider(c: &mut Canvas, r: Rect, value: i32, off: bool, state: State) {
    let knob = slider_knob(r, value);
    let y = r.y + r.h / 2;
    let track = Rect::new(r.x + SLIDER_PAD, y - 2, r.w - 2 * SLIDER_PAD, 4);
    c.fill_round_rect(track, 2, color::control_border());
    let fill = match (off, state) {
        (true, _) => color::muted(),
        (_, State::Hover | State::Pressed) => color::primary_hover(),
        _ => color::primary(),
    };
    c.fill_round_rect(Rect::new(track.x, track.y, knob - track.x, track.h), 2, fill);
    c.fill_circle(knob, y, if state == State::Normal { 7 } else { 8 }, fill);
    c.fill_circle(knob, y, 3, color::surface());
}

/// The corner radius of an icon tile `size` pixels wide outside the
/// taskbar: `usual`, or a full circle when the user asked for round icons
/// everywhere (Settings > Appearance > Taskbar).
pub fn icon_radius(size: i32, usual: i32) -> i32 {
    let bar = crate::theme::get().taskbar;
    if bar.round_icons && bar.shape_everywhere { size / 2 } else { usual }
}

/// An app icon's tile (ADR-0069): `fill`, flat in the upper part and a
/// little deeper towards the bottom, so the tile reads as a lit surface
/// rather than a flat block of colour. The glyph goes on top.
pub fn app_tile(c: &mut Canvas, r: Rect, radius: i32, fill: Color) {
    let radius = radius.min(r.w / 2).min(r.h / 2).max(0);
    let black = Color::hex(0x000000);
    let area = r.intersect(&c.clip());
    for y in area.y..area.bottom() {
        // 0 at the top, 255 at the bottom.
        let t = ((y - r.y) * 255 / (r.h - 1).max(1)) as u32;
        let row = if t <= 140 { fill } else { black.over(fill, (t - 140) * 44 / 115) };
        for x in area.x..area.right() {
            let cov = crate::round_rect_coverage(&r, radius, x, y);
            if cov > 0 {
                c.blend(x, y, row, cov);
            }
        }
    }
}

/// A soft app icon tile (ADR-0069): a faint neutral pane over whatever
/// is behind it (white in dark mode, black in light mode), with a
/// slightly stronger hairline around it. The app's colour is in the
/// glyph, which goes on top in the colour [`soft_ink`] gives.
pub fn soft_tile(c: &mut Canvas, r: Rect, radius: i32) {
    let pane = match crate::theme::get().mode {
        crate::theme::Mode::Dark => Color::hex(0xffffff),
        crate::theme::Mode::Light => Color::hex(0x000000),
    };
    let radius = radius.min(r.w / 2).min(r.h / 2).max(1);
    let inner = r.inset(1);
    let area = r.intersect(&c.clip());
    for y in area.y..area.bottom() {
        for x in area.x..area.right() {
            let out = crate::round_rect_coverage(&r, radius, x, y);
            if out == 0 {
                continue;
            }
            let ins = crate::round_rect_coverage(&inner, radius - 1, x, y).min(out);
            c.blend(x, y, pane, (ins * 18 + (out - ins) * 40) / 255);
        }
    }
}

/// The glyph colour on a [`soft_tile`] for an app of colour `fill`:
/// lighter than the colour in dark mode, deeper in light mode, so it
/// reads on the pane.
pub fn soft_ink(fill: Color) -> Color {
    match crate::theme::get().mode {
        crate::theme::Mode::Dark => Color::hex(0xffffff).over(fill, 90),
        crate::theme::Mode::Light => Color::hex(0x000000).over(fill, 60),
    }
}

/// The moment of a moving wallpaper shown where it stands still (small
/// pictures in Settings, screens drawn once).
pub const WALLPAPER_STILL_MS: u64 = 20_000;

/// Paints the current wallpaper into `r` as it looks standing still. The
/// same picture at any size, so Settings can show it small.
pub fn wallpaper(c: &mut Canvas, r: Rect) {
    wallpaper_at(c, r, WALLPAPER_STILL_MS);
}

/// Paints the current wallpaper into `r` as it looks at time `t_ms`
/// (only the moving ones change with it).
pub fn wallpaper_at(c: &mut Canvas, r: Rect, t_ms: u64) {
    paint_wallpaper(c, r, theme::get().wallpaper, t_ms);
}

/// Paints wallpaper `kind` in the current theme's colours into `r`.
pub fn paint_wallpaper(c: &mut Canvas, r: Rect, kind: Wallpaper, t_ms: u64) {
    let pal = aurora::Palette::current();
    match kind {
        Wallpaper::Aurora => aurora::paint(c, r, t_ms, &pal),
        Wallpaper::Currents => aurora::paint_currents(c, r, t_ms, &pal),
        Wallpaper::Glow => glow_wallpaper(c, r),
        Wallpaper::Plain => aurora::paint_sky(c, r, &pal),
    }
}

/// The glow wallpaper: a vertical gradient lit by soft glows (smooth
/// radial falloff computed per pixel), all from the theme's wallpaper
/// tokens.
fn glow_wallpaper(c: &mut Canvas, r: Rect) {
    let (w, h) = (r.w, r.h);
    let [g0, g1, g2] = color::wall_glows();
    let (top, bottom) = (color::wall_top(), color::wall_bottom());
    // (centre x, centre y, radius, colour, strength 0..256)
    let glows = [
        (w * 3 / 4, h * 19 / 20, h * 11 / 10, g0.0, 200i64),
        (w * 4 / 5, h, h * 9 / 20, g1.0, 150),
        (w / 8, h / 10, h * 3 / 5, g2.0, 140),
    ];
    let area = c.clip().intersect(&r);
    let mut row = [0u32; 4096];
    for cy in area.y..area.bottom() {
        let y = cy - r.y;
        // Vertical base gradient from `top` to `bottom`.
        let t = y as i64 * 256 / h.max(1) as i64;
        let lerp = |a: u32, b: u32| (a as i64 + (b as i64 - a as i64) * t / 256) as u32;
        let base =
            [lerp(top.r(), bottom.r()), lerp(top.g(), bottom.g()), lerp(top.b(), bottom.b())];
        let (x0, x1) = (area.x, area.right().min(area.x + 4096));
        for cx in x0..x1 {
            let x = cx - r.x;
            let mut px = [base[0] as i64, base[1] as i64, base[2] as i64];
            for &(gx, gy, rad, col, strength) in &glows {
                let (dx, dy) = ((x - gx) as i64, (y - gy) as i64);
                let (d2, r2) = (dx * dx + dy * dy, rad as i64 * rad as i64);
                if d2 >= r2 {
                    continue;
                }
                // Falloff (1 - d²/r²)², in 1/256 steps.
                let f = 256 - d2 * 256 / r2;
                let a = f * f / 256 * strength / 256;
                let rgb = [(col >> 16) as i64 & 0xff, (col >> 8) as i64 & 0xff, col as i64 & 0xff];
                for k in 0..3 {
                    px[k] += (rgb[k] - px[k]) * a / 256;
                }
            }
            // A little ordered dither hides banding in the dark gradient.
            let n = [0, 2, 1, 3][((x & 1) + 2 * (y & 1)) as usize] - 1;
            let ch = |v: i64| (v + n).clamp(0, 255) as u32;
            row[(cx - x0) as usize] = ch(px[0]) << 16 | ch(px[1]) << 8 | ch(px[2]);
        }
        c.put_row(x0, cy, &row[..(x1 - x0) as usize]);
    }
}

/// A small chevron pointing right, about 6 x 11 pixels, at (x, y).
pub fn chevron(c: &mut Canvas, x: i32, y: i32, col: Color) {
    for i in 0..6 {
        c.fill_rect(Rect::new(x + i, y + i, 2, 1), col);
        c.fill_rect(Rect::new(x + i, y + 10 - i, 2, 1), col);
    }
}

/// `text` cut in the middle with "..." to fit `max` pixels: the start and
/// the end of a file name (with its extension) both stay visible.
pub fn shorten<'a>(f: &Font, text: &'a str, max: i32, out: &'a mut [u8]) -> &'a str {
    if f.width(text) <= max {
        return text;
    }
    let mut keep = text.chars().count().min(out.len() / 8);
    while keep > 1 {
        keep -= 1;
        let (head, tail) = (keep.div_ceil(2), keep / 2);
        let a = text.char_indices().nth(head).map_or(text.len(), |c| c.0);
        let b = text.char_indices().rev().nth(tail.max(1) - 1).map_or(0, |c| c.0);
        let mut n = 0;
        for part in [&text[..a], "...", &text[b..]] {
            let Some(to) = out.get_mut(n..n + part.len()) else { return "..." };
            to.copy_from_slice(part.as_bytes());
            n += part.len();
        }
        if core::str::from_utf8(&out[..n]).is_ok_and(|s| f.width(s) <= max) {
            return core::str::from_utf8(&out[..n]).unwrap_or("...");
        }
    }
    "..."
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slider_gives_back_the_value_under_its_knob() {
        for w in [60, 137, 196, 400] {
            let r = Rect::new(23, 5, w, 36);
            for value in [0, 25, 50, 75, 100] {
                let back = slider_value(r, slider_knob(r, value));
                assert!((back - value).abs() <= 2, "{value} came back as {back} at width {w}");
            }
            assert_eq!((slider_value(r, -500), slider_value(r, 5000)), (0, 100));
        }
    }
}
