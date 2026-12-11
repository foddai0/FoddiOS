//! Design tokens and desktop widgets.
//!
//! The colours and type come from the Maestrale design system; the controls
//! have desktop proportions (compact, small radii) rather than web ones.
//! Widgets are drawn immediate-mode style: the program keeps its own state
//! (text, focus, hover) and redraws a widget when that state changes. Hit
//! testing is just `Rect::contains`.

use crate::icon::{self, Icon};
use crate::{Canvas, Color, Font, Rect};

/// Colour tokens of the FoddiOS theme: dark graphite surfaces with a warm
/// orange accent (chosen by Valerio, 2026-12-10). The names are semantic, so
/// a light theme can come back as another set of values.
pub mod color {
    use crate::Color;

    /// Accent: default buttons, selection, switches.
    pub const PRIMARY: Color = Color::hex(0xec7a32);
    pub const PRIMARY_HOVER: Color = Color::hex(0xf38c4a);
    pub const PRIMARY_PRESSED: Color = Color::hex(0xd0662a);
    pub const PRIMARY_DISABLED: Color = Color::hex(0x5c3e2c);
    pub const ON_PRIMARY: Color = Color::hex(0xffffff);
    /// Window background.
    pub const CANVAS: Color = Color::hex(0x1c1b1f);
    /// Cards, fields and menus on the window background.
    pub const SURFACE: Color = Color::hex(0x27262b);
    pub const FOREGROUND: Color = Color::hex(0xf2f1f4);
    pub const MUTED: Color = Color::hex(0x9d9ba3);
    pub const BORDER: Color = Color::hex(0x3a393f);
    /// Selected row in a list or sidebar.
    pub const NAV_ACTIVE: Color = Color::hex(0x3f2b20);
    pub const NAV_ACTIVE_TEXT: Color = Color::hex(0xffb27c);
    pub const NAV_FILL: Color = Color::hex(0x2c2b30);
    pub const NAV_HOVER: Color = Color::hex(0x323137);
    /// Soft accent halo (focus rings).
    pub const BRAND_SOFT: Color = Color::hex(0x5a3520);
    pub const SUCCESS: Color = Color::hex(0x3fb950);
    pub const WARNING: Color = Color::hex(0xf0a030);
    pub const DANGER: Color = Color::hex(0xe5484d);
    /// Outline of buttons and fields.
    pub const CONTROL_BORDER: Color = Color::hex(0x46454c);
    pub const CONTROL_HOVER: Color = Color::hex(0x34333a);
    pub const CONTROL_PRESSED: Color = Color::hex(0x3d3c43);
    pub const SEPARATOR: Color = Color::hex(0x333238);
    /// Icon tiles of features that do not exist yet.
    pub const TILE_DISABLED: Color = Color::hex(0x4a4950);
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

/// A push button.
pub fn button(c: &mut Canvas, font: &Font, r: Rect, label: &str, kind: ButtonKind, state: State) {
    let rad = size::CONTROL_RADIUS;
    match kind {
        ButtonKind::Primary => {
            let fill = match state {
                State::Normal => color::PRIMARY,
                State::Hover => color::PRIMARY_HOVER,
                State::Pressed => color::PRIMARY_PRESSED,
                State::Disabled => color::PRIMARY_DISABLED,
            };
            c.fill_round_rect(r, rad, fill);
            centered_label(c, font, r, label, color::ON_PRIMARY);
        }
        ButtonKind::Secondary => {
            let fill = match state {
                State::Hover => color::CONTROL_HOVER,
                State::Pressed => color::CONTROL_PRESSED,
                _ => color::SURFACE,
            };
            c.fill_round_rect(r, rad, color::CONTROL_BORDER);
            c.fill_round_rect(r.inset(1), rad - 1, fill);
            let text = if state == State::Disabled { color::MUTED } else { color::FOREGROUND };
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
    c.fill_round_rect(r, size::CONTROL_RADIUS + 1, color::NAV_FILL);
    for (i, seg) in segments::<N>(r).into_iter().enumerate() {
        if i == selected {
            c.fill_round_rect(seg, size::CONTROL_RADIUS - 1, color::CONTROL_BORDER);
            c.fill_round_rect(seg.inset(1), size::CONTROL_RADIUS - 2, color::SURFACE);
        } else if hover == Some(i) {
            c.fill_round_rect(seg, size::CONTROL_RADIUS - 1, color::NAV_HOVER);
        }
        let text = if i == selected { color::FOREGROUND } else { color::MUTED };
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
        c.fill_round_rect(r.inset(-3), rad + 3, color::BRAND_SOFT);
        c.fill_round_rect(r, rad, color::PRIMARY);
        c.fill_round_rect(r.inset(2), rad - 2, color::SURFACE);
    } else {
        c.fill_round_rect(r, rad, color::CONTROL_BORDER);
        c.fill_round_rect(r.inset(1), rad - 1, color::SURFACE);
    }
    let pad = 10;
    let old = c.set_clip(r.inset(2).intersect(&c.clip()));
    let end = if text.is_empty() {
        font.draw_centered_v(c, r.x + pad, r.y, r.h, placeholder, color::MUTED);
        r.x + pad - 2
    } else {
        font.draw_centered_v(c, r.x + pad, r.y, r.h, text, color::FOREGROUND)
    };
    if focused && caret {
        let h = font.size + 2;
        c.fill_rect(Rect::new(end + 1, r.y + (r.h - h) / 2, 1, h), color::FOREGROUND);
    }
    c.set_clip(old);
}

/// A content panel: surface on canvas, no border or shadow.
pub fn panel(c: &mut Canvas, r: Rect) {
    c.fill_round_rect(r, size::PANEL_RADIUS, color::SURFACE);
}

/// The background of a popup menu.
pub fn menu_background(c: &mut Canvas, r: Rect) {
    c.fill_round_rect(r, size::MENU_RADIUS, color::CONTROL_BORDER);
    c.fill_round_rect(r.inset(1), size::MENU_RADIUS - 1, color::SURFACE);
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
        c.fill_round_rect(r, size::CONTROL_RADIUS, color::NAV_HOVER);
    }
    let tile = Rect::new(r.x + 8, r.y + (r.h - 24) / 2, 24, 24);
    let tile_color = if state == State::Disabled { color::TILE_DISABLED } else { tile_color };
    c.fill_round_rect(tile, 6, tile_color);
    icon::draw(c, glyph, tile.x + 4, tile.y + 4, 16, color::ON_PRIMARY);
    let text = if state == State::Disabled { color::MUTED } else { color::FOREGROUND };
    font.draw_centered_v(c, tile.right() + 10, r.y, r.h, label, text);
}

/// The FoddiOS mark: a primary rounded square with a white "F".
pub fn logo(c: &mut Canvas, font: &Font, r: Rect) {
    c.fill_round_rect(r, r.w * 3 / 10, color::PRIMARY);
    let x = r.x + (r.w - font.width("F")) / 2;
    font.draw_centered_v(c, x, r.y, r.h, "F", color::ON_PRIMARY);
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
    label_font.draw_centered_v(c, r.x, r.y, r.h, label, color::MUTED);
    let w = value_font.width(value);
    value_font.draw_centered_v(c, r.right() - w, r.y, r.h, value, color::FOREGROUND);
    c.fill_rect(Rect::new(r.x, r.bottom() - 1, r.w, 1), color::SEPARATOR);
}

/// The size of a [`toggle`] switch.
pub const TOGGLE_W: i32 = 40;
pub const TOGGLE_H: i32 = 20;

/// An on/off switch of [`TOGGLE_W`] x [`TOGGLE_H`] at (x, y).
pub fn toggle(c: &mut Canvas, x: i32, y: i32, on: bool, state: State) {
    let r = Rect::new(x, y, TOGGLE_W, TOGGLE_H);
    let rad = TOGGLE_H / 2;
    let knob = if on {
        let fill = if state == State::Hover { color::PRIMARY_HOVER } else { color::PRIMARY };
        c.fill_round_rect(r, rad, fill);
        color::ON_PRIMARY
    } else {
        let fill = if state == State::Hover { color::CONTROL_HOVER } else { color::SURFACE };
        c.fill_round_rect(r, rad, color::MUTED);
        c.fill_round_rect(r.inset(1), rad - 1, fill);
        color::MUTED
    };
    let d = if state == State::Hover { 14 } else { 12 };
    let cx = if on { r.right() - rad } else { r.x + rad };
    c.fill_circle(cx, r.y + rad, d / 2, knob);
}

/// A small chevron pointing right, about 6 x 11 pixels, at (x, y).
pub fn chevron(c: &mut Canvas, x: i32, y: i32, col: Color) {
    for i in 0..6 {
        c.fill_rect(Rect::new(x + i, y + i, 2, 1), col);
        c.fill_rect(Rect::new(x + i, y + 10 - i, 2, 1), col);
    }
}
