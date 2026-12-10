//! Maestrale design tokens and widget drawing.
//!
//! Widgets are drawn immediate-mode style: the program keeps its own state
//! (text, focus, hover) and redraws a widget when that state changes. Hit
//! testing is just `Rect::contains`.

use crate::{Canvas, Color, Font, Rect};

/// Maestrale colour tokens (light theme).
pub mod color {
    use crate::Color;

    pub const PRIMARY: Color = Color::hex(0x2453c4);
    pub const PRIMARY_HOVER: Color = Color::hex(0x1e47ab);
    pub const PRIMARY_PRESSED: Color = Color::hex(0x193c91);
    pub const ON_PRIMARY: Color = Color::hex(0xffffff);
    pub const CANVAS: Color = Color::hex(0xf5f6fd);
    pub const SURFACE: Color = Color::hex(0xffffff);
    pub const FOREGROUND: Color = Color::hex(0x0f1115);
    pub const MUTED: Color = Color::hex(0x6b7079);
    pub const BORDER: Color = Color::hex(0xe2e2e2);
    pub const NAV_ACTIVE: Color = Color::hex(0xcee0fd);
    pub const NAV_ACTIVE_TEXT: Color = Color::hex(0x04204e);
    pub const NAV_FILL: Color = Color::hex(0xecf1f8);
    pub const NAV_HOVER: Color = Color::hex(0xe5ebf5);
    pub const BRAND_SOFT: Color = Color::hex(0xe8eefb);
    pub const SUCCESS: Color = Color::hex(0x15803d);
    pub const WARNING: Color = Color::hex(0xb45309);
}

/// Maestrale sizes, in pixels.
pub mod size {
    pub const RADIUS_SM: i32 = 10;
    pub const RADIUS_MD: i32 = 14;
    pub const RADIUS_LG: i32 = 18;
    pub const RADIUS_XL: i32 = 22;
    pub const FIELD_HEIGHT: i32 = 52;
    pub const BUTTON_HEIGHT: i32 = 44;
    pub const BUTTON_PADDING: i32 = 24;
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
    /// Filled with the primary colour: the main action of a screen.
    Primary,
    /// Soft fill: secondary actions.
    Secondary,
}

/// The width a pill button needs for `label`.
pub fn button_width(font: &Font, label: &str) -> i32 {
    font.width(label) + 2 * size::BUTTON_PADDING
}

/// A pill-shaped button with a centred label. `background` is the colour
/// behind the button (for anti-aliasing the ends).
pub fn button(c: &mut Canvas, font: &Font, r: Rect, label: &str, kind: ButtonKind, state: State) {
    let (fill, text) = match (kind, state) {
        (ButtonKind::Primary, State::Normal) => (color::PRIMARY, color::ON_PRIMARY),
        (ButtonKind::Primary, State::Hover) => (color::PRIMARY_HOVER, color::ON_PRIMARY),
        (ButtonKind::Primary, State::Pressed) => (color::PRIMARY_PRESSED, color::ON_PRIMARY),
        (ButtonKind::Primary, State::Disabled) => (Color::hex(0xa9bbe6), color::ON_PRIMARY),
        (ButtonKind::Secondary, State::Normal) => (color::NAV_FILL, color::FOREGROUND),
        (ButtonKind::Secondary, State::Hover) => (color::NAV_HOVER, color::FOREGROUND),
        (ButtonKind::Secondary, State::Pressed) => (color::NAV_ACTIVE, color::NAV_ACTIVE_TEXT),
        (ButtonKind::Secondary, State::Disabled) => (color::NAV_FILL, color::MUTED),
    };
    c.fill_round_rect(r, r.h / 2, fill);
    let x = r.x + (r.w - font.width(label)) / 2;
    font.draw_centered_v(c, x, r.y, r.h, label, text);
}

/// A selectable pill (segmented control, navigation item). The selected one
/// uses Maestrale's "nav active" colours.
pub fn chip(c: &mut Canvas, font: &Font, r: Rect, label: &str, selected: bool, hover: bool) {
    let (fill, text) = if selected {
        (color::NAV_ACTIVE, color::NAV_ACTIVE_TEXT)
    } else if hover {
        (color::NAV_HOVER, color::FOREGROUND)
    } else {
        (color::NAV_FILL, color::FOREGROUND)
    };
    c.fill_round_rect(r, r.h / 2, fill);
    let x = r.x + (r.w - font.width(label)) / 2;
    font.draw_centered_v(c, x, r.y, r.h, label, text);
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
    c.fill_round_rect(r, size::RADIUS_MD, color::SURFACE);
    if focused {
        c.stroke_round_rect(r, size::RADIUS_MD, 2, color::PRIMARY);
    } else {
        c.stroke_round_rect(r, size::RADIUS_MD, 1, color::BORDER);
    }
    let pad = 18;
    let old = c.set_clip(r.inset(3));
    let end = if text.is_empty() {
        font.draw_centered_v(c, r.x + pad, r.y, r.h, placeholder, color::MUTED);
        // The caret sits just before the placeholder.
        r.x + pad - 5
    } else {
        font.draw_centered_v(c, r.x + pad, r.y, r.h, text, color::FOREGROUND)
    };
    if focused && caret {
        let h = font.size + 4;
        c.fill_rect(Rect::new(end + 1, r.y + (r.h - h) / 2, 2, h), color::PRIMARY);
    }
    c.set_clip(old);
}

/// A content panel: surface on canvas, no border or shadow.
pub fn panel(c: &mut Canvas, r: Rect) {
    c.fill_round_rect(r, size::RADIUS_XL, color::SURFACE);
}

/// The FoddiOS mark: a primary rounded square with a white "F".
pub fn logo(c: &mut Canvas, font: &Font, r: Rect) {
    c.fill_round_rect(r, r.w * 3 / 10, color::PRIMARY);
    let x = r.x + (r.w - font.width("F")) / 2;
    font.draw_centered_v(c, x, r.y, r.h, "F", color::ON_PRIMARY);
}
