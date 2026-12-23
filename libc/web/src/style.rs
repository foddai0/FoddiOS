//! Styles: the built-in style sheet, the cascade (origin, `!important`,
//! specificity, order), inheritance, and reading the declarations the
//! layout uses into a [`Style`].

use crate::css::{self, Decl, Sheet};
use crate::html::{Document, Kind};
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

/// The browser's own style sheet: the usual look of HTML elements, after
/// the rendering section of the HTML standard (values rounded).
pub const USER_AGENT_CSS: &str = "
html, body, div, p, h1, h2, h3, h4, h5, h6, ul, ol, dl, dt, dd, blockquote, pre, form,
fieldset, legend, section, article, header, footer, nav,
aside, main, figure, figcaption, address, center, hr, details, summary, hgroup, menu, dir,
listing, plaintext, xmp, search { display: block }
head, script, style, title, meta, link, base, template, svg, math, noembed, iframe, object,
embed, video, audio, canvas, datalist, area, map, param, source, track, dialog, option,
optgroup, rp, [hidden], input[type=hidden] { display: none }
li { display: list-item }
table { display: table; border-spacing: 2px }
caption { display: table-caption; text-align: center }
thead, tbody, tfoot { display: table-row-group }
tr { display: table-row }
col, colgroup { display: none }
td, th { display: table-cell; padding: 1px 6px; vertical-align: middle }
body { margin: 8px }
p, dl, ul, ol, blockquote, pre, figure, listing, xmp, plaintext { margin: 1em 0 }
blockquote, figure { margin: 1em 40px }
ul, ol, menu, dir { padding-left: 40px }
ol { list-style-type: decimal }
ul ul, ol ul { list-style-type: circle }
li ul, li ol, ul ol, ol ol { margin: 0 }
dd { margin-left: 40px }
h1 { font-size: 2em; margin: 0.67em 0 }
h2 { font-size: 1.5em; margin: 0.83em 0 }
h3 { font-size: 1.17em; margin: 1em 0 }
h4 { font-size: 1em; margin: 1.33em 0 }
h5 { font-size: 0.83em; margin: 1.67em 0 }
h6 { font-size: 0.67em; margin: 2.33em 0 }
h1, h2, h3, h4, h5, h6, b, strong, th, dt, legend, caption, summary { font-weight: bold }
pre, code, kbd, samp, tt, var, listing, xmp, plaintext { font-family: monospace }
pre, listing, xmp, plaintext { white-space: pre }
a[href] { color: #0b57d0; text-decoration: underline }
u, ins { text-decoration: underline }
small, sub, sup { font-size: 0.83em }
center, caption, th { text-align: center }
hr { border-top: 1px solid #c8c8c8; margin: 0.5em 0 }
fieldset { margin: 0 2px; padding: 0.35em 0.75em; border: 1px solid #c0c0c0 }
nobr { white-space: nowrap }
";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Display {
    None,
    Block,
    Inline,
    ListItem,
    /// A table cell: a box in its row's grid, or an inline box set apart
    /// from its neighbours outside a table.
    TableCell,
    /// A grid of rows and cells with automatic column widths.
    Table,
    TableRow,
    /// `thead`, `tbody`, `tfoot`: their rows belong to the table.
    TableRowGroup,
    TableCaption,
    /// A flex container (CSS Flexible Box Layout, single- or multi-line).
    Flex,
}

/// `float`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Float {
    None,
    Left,
    Right,
}

/// `justify-content`: where the free space of a flex line goes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Justify {
    Start,
    Center,
    End,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

/// Cross-axis placement: `align-items` in a flex line, `vertical-align`
/// in a table cell.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cross {
    Stretch,
    Start,
    Center,
    End,
}

/// The flex container properties.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct FlexBox {
    pub column: bool,
    pub wrap: bool,
    pub justify: Justify,
    pub align: Cross,
    /// Gap between lines (rows) and between items (columns), pixels.
    pub gap: [i32; 2],
}

/// The flex item properties: grow and shrink factors in hundredths.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct FlexItem {
    pub grow: i32,
    pub shrink: i32,
    pub basis: Option<Width>,
}

impl FlexBox {
    pub const INITIAL: FlexBox = FlexBox {
        column: false,
        wrap: false,
        justify: Justify::Start,
        align: Cross::Stretch,
        gap: [0, 0],
    };
}

impl FlexItem {
    pub const INITIAL: FlexItem = FlexItem { grow: 0, shrink: 100, basis: None };
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ListStyle {
    None,
    Disc,
    Circle,
    Square,
    Decimal,
}

/// A box side length: pixels or `auto`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Len {
    Px(i32),
    Auto,
}

impl Len {
    pub fn px(self) -> i32 {
        match self {
            Len::Px(v) => v,
            Len::Auto => 0,
        }
    }
}

/// A width: pixels or a percentage of the containing block.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Width {
    Px(i32),
    Percent(i32),
}

impl Width {
    pub fn of(self, container: i32) -> i32 {
        match self {
            Width::Px(v) => v,
            Width::Percent(p) => container * p / 100,
        }
    }
}

/// The computed style of an element, as far as the layout uses it.
#[derive(Clone, Debug)]
pub struct Style {
    pub display: Display,
    /// 0xRRGGBB.
    pub color: u32,
    pub background: Option<u32>,
    /// Pixels.
    pub font_size: i32,
    pub bold: bool,
    pub mono: bool,
    pub underline: bool,
    pub align: Align,
    /// White space and line breaks are kept.
    pub pre: bool,
    /// Lines do not wrap.
    pub nowrap: bool,
    pub hidden: bool,
    pub list_style: ListStyle,
    /// Top, right, bottom, left.
    pub margin: [Len; 4],
    pub padding: [i32; 4],
    pub border: [i32; 4],
    pub border_color: u32,
    pub width: Option<Width>,
    pub max_width: Option<Width>,
    /// `height`, `min-height` and `max-height` in pixels. Percentages
    /// need a containing block of known height, which the flow layout
    /// does not have, so they count as `auto` (CSS 2.1 section 10.5).
    pub height: Option<i32>,
    pub min_height: Option<i32>,
    pub max_height: Option<i32>,
    /// `box-sizing: border-box`: `width` and `height` include padding and
    /// border.
    pub border_box: bool,
    pub float: Float,
    pub flex: FlexBox,
    pub item: FlexItem,
    /// `vertical-align` of a table cell.
    pub valign: Cross,
    /// `border-spacing` of a table, pixels.
    pub spacing: i32,
}

impl Style {
    /// The style of the root: what every page starts from.
    pub fn initial() -> Style {
        Style {
            display: Display::Inline,
            color: 0x000000,
            background: None,
            font_size: 16,
            bold: false,
            mono: false,
            underline: false,
            align: Align::Left,
            pre: false,
            nowrap: false,
            hidden: false,
            list_style: ListStyle::Disc,
            margin: [Len::Px(0); 4],
            padding: [0; 4],
            border: [0; 4],
            border_color: 0,
            width: None,
            max_width: None,
            height: None,
            min_height: None,
            max_height: None,
            border_box: false,
            float: Float::None,
            flex: FlexBox::INITIAL,
            item: FlexItem::INITIAL,
            valign: Cross::Start,
            spacing: 0,
        }
    }

    /// What a child inherits (the inherited properties keep their values,
    /// the others go back to their initial values).
    fn inherit(&self) -> Style {
        Style {
            display: Display::Inline,
            background: None,
            margin: [Len::Px(0); 4],
            padding: [0; 4],
            border: [0; 4],
            border_color: self.color,
            width: None,
            max_width: None,
            height: None,
            min_height: None,
            max_height: None,
            border_box: false,
            float: Float::None,
            flex: FlexBox::INITIAL,
            item: FlexItem::INITIAL,
            valign: Cross::Start,
            ..self.clone()
        }
    }
}

// ---- values -----------------------------------------------------------

const NAMED_COLORS: &[(&str, u32)] = &[
    ("black", 0x000000),
    ("white", 0xffffff),
    ("red", 0xff0000),
    ("green", 0x008000),
    ("blue", 0x0000ff),
    ("yellow", 0xffff00),
    ("gray", 0x808080),
    ("grey", 0x808080),
    ("silver", 0xc0c0c0),
    ("maroon", 0x800000),
    ("purple", 0x800080),
    ("fuchsia", 0xff00ff),
    ("lime", 0x00ff00),
    ("olive", 0x808000),
    ("navy", 0x000080),
    ("teal", 0x008080),
    ("aqua", 0x00ffff),
    ("orange", 0xffa500),
    ("darkgray", 0xa9a9a9),
    ("darkgrey", 0xa9a9a9),
    ("lightgray", 0xd3d3d3),
    ("lightgrey", 0xd3d3d3),
    ("dimgray", 0x696969),
    ("dimgrey", 0x696969),
    ("gainsboro", 0xdcdcdc),
    ("whitesmoke", 0xf5f5f5),
    ("darkblue", 0x00008b),
    ("darkred", 0x8b0000),
    ("darkgreen", 0x006400),
    ("lightblue", 0xadd8e6),
    ("steelblue", 0x4682b4),
    ("royalblue", 0x4169e1),
    ("dodgerblue", 0x1e90ff),
    ("crimson", 0xdc143c),
    ("firebrick", 0xb22222),
    ("gold", 0xffd700),
    ("brown", 0xa52a2a),
    ("pink", 0xffc0cb),
    ("beige", 0xf5f5dc),
    ("ivory", 0xfffff0),
    ("linen", 0xfaf0e6),
    ("aliceblue", 0xf0f8ff),
    ("ghostwhite", 0xf8f8ff),
    ("snow", 0xfffafa),
    ("lightyellow", 0xffffe0),
    ("lightgreen", 0x90ee90),
    ("darkorange", 0xff8c00),
    ("tomato", 0xff6347),
    ("coral", 0xff7f50),
    ("slategray", 0x708090),
    ("slategrey", 0x708090),
    ("darkslategray", 0x2f4f4f),
    ("lightslategray", 0x778899),
    ("indigo", 0x4b0082),
    ("violet", 0xee82ee),
    ("skyblue", 0x87ceeb),
    ("cornflowerblue", 0x6495ed),
    ("midnightblue", 0x191970),
    ("seagreen", 0x2e8b57),
    ("forestgreen", 0x228b22),
    ("chocolate", 0xd2691e),
    ("tan", 0xd2b48c),
    ("wheat", 0xf5deb3),
    ("khaki", 0xf0e68c),
    ("lavender", 0xe6e6fa),
    ("mintcream", 0xf5fffa),
    ("honeydew", 0xf0fff0),
    ("azure", 0xf0ffff),
    ("seashell", 0xfff5ee),
    ("oldlace", 0xfdf5e6),
    ("floralwhite", 0xfffaf0),
    ("cyan", 0x00ffff),
    ("magenta", 0xff00ff),
];

fn hex_digit(c: u8) -> Option<u32> {
    (c as char).to_digit(16)
}

/// A colour value; `Some(None)` for `transparent` (and colours with zero
/// alpha), `None` when the value is not a colour we know.
pub fn parse_color(v: &str) -> Option<Option<u32>> {
    let v = v.trim();
    let lower = v.to_ascii_lowercase();
    if lower == "transparent" {
        return Some(None);
    }
    if let Some(h) = v.strip_prefix('#') {
        let b = h.as_bytes();
        let d: Option<Vec<u32>> = b.iter().map(|&c| hex_digit(c)).collect();
        let d = d?;
        return match d.len() {
            3 | 4 => {
                if d.len() == 4 && d[3] == 0 {
                    return Some(None);
                }
                Some(Some((d[0] * 17) << 16 | (d[1] * 17) << 8 | (d[2] * 17)))
            }
            6 | 8 => {
                if d.len() == 8 && d[6] == 0 && d[7] == 0 {
                    return Some(None);
                }
                Some(Some(d[..6].iter().fold(0, |a, &x| a << 4 | x)))
            }
            _ => None,
        };
    }
    if let Some(args) = lower.strip_prefix("rgba(").or_else(|| lower.strip_prefix("rgb(")) {
        let args = args.trim_end_matches(')');
        let parts: Vec<&str> =
            args.split([',', ' ', '/']).map(|p| p.trim()).filter(|p| !p.is_empty()).collect();
        if parts.len() < 3 {
            return None;
        }
        let chan = |p: &str| -> Option<u32> {
            if let Some(pc) = p.strip_suffix('%') {
                Some((pc.parse::<f32>().ok()?.clamp(0.0, 100.0) * 2.55) as u32)
            } else {
                Some(p.parse::<f32>().ok()?.clamp(0.0, 255.0) as u32)
            }
        };
        if let Some(a) = parts.get(3) {
            let alpha = match a.strip_suffix('%') {
                Some(pc) => pc.parse::<f32>().ok()? / 100.0,
                None => a.parse::<f32>().ok()?,
            };
            if alpha <= 0.05 {
                return Some(None);
            }
        }
        return Some(Some(chan(parts[0])? << 16 | chan(parts[1])? << 8 | chan(parts[2])?));
    }
    NAMED_COLORS.iter().find(|(n, _)| *n == lower).map(|&(_, c)| Some(c))
}

/// A length in pixels. `em` and `%` are relative to `font` (the font size
/// in effect); `None` for values that are not lengths.
pub fn parse_length(v: &str, font: i32) -> Option<i32> {
    let v = v.trim().to_ascii_lowercase();
    let num = |s: &str| s.trim().parse::<f32>().ok();
    let px = if v == "0" {
        0.0
    } else if let Some(n) = v.strip_suffix("px") {
        num(n)?
    } else if let Some(n) = v.strip_suffix("rem") {
        num(n)? * 16.0
    } else if let Some(n) = v.strip_suffix("em") {
        num(n)? * font as f32
    } else if let Some(n) = v.strip_suffix("ex") {
        num(n)? * font as f32 / 2.0
    } else if let Some(n) = v.strip_suffix("pt") {
        num(n)? * 4.0 / 3.0
    } else if let Some(n) = v.strip_suffix('%') {
        num(n)? * font as f32 / 100.0
    } else if let Some(n) = v.strip_suffix("vh") {
        // The browser's page area is about 600 pixels high.
        num(n)? * 6.0
    } else {
        let n = v.strip_suffix("vw")?;
        num(n)? * 10.0
    };
    Some(px as i32)
}

fn parse_len(v: &str, font: i32) -> Option<Len> {
    if v.trim().eq_ignore_ascii_case("auto") {
        Some(Len::Auto)
    } else if v.trim().ends_with('%') {
        // Percentages of the containing block: rarely essential for
        // margins and padding; treat them as nothing.
        Some(Len::Px(0))
    } else {
        parse_length(v, font).map(Len::Px)
    }
}

fn parse_width(v: &str, font: i32) -> Option<Option<Width>> {
    let v = v.trim();
    if matches!(v, "auto" | "none" | "initial" | "unset") {
        return Some(None);
    }
    if let Some(p) = v.strip_suffix('%') {
        return Some(Some(Width::Percent(p.trim().parse::<f32>().ok()? as i32)));
    }
    parse_length(v, font).map(|px| Some(Width::Px(px)))
}

/// A `height`-like value: `Some(None)` for `auto`, `none` and
/// percentages (see [`Style::height`]), `None` when it does not parse.
fn parse_height(v: &str, font: i32) -> Option<Option<i32>> {
    let v = v.trim();
    if matches!(
        v,
        "auto" | "none" | "initial" | "unset" | "fit-content" | "min-content" | "max-content"
    ) || v.ends_with('%')
    {
        return Some(None);
    }
    parse_length(v, font).map(|px| Some(px.clamp(0, 100_000)))
}

/// An alignment keyword on the cross axis (flex lines, table cells).
fn cross(v: &str) -> Option<Cross> {
    Some(match v.trim() {
        "stretch" | "normal" => Cross::Stretch,
        "flex-start" | "start" | "self-start" | "baseline" | "top" | "text-top" => Cross::Start,
        "center" | "middle" => Cross::Center,
        "flex-end" | "end" | "self-end" | "bottom" | "text-bottom" => Cross::End,
        _ => return None,
    })
}

/// A flex factor in hundredths.
fn factor(v: &str) -> Option<i32> {
    let f = v.trim().parse::<f32>().ok()?;
    (f >= 0.0).then(|| (f * 100.0).min(1_000_000.0) as i32)
}

/// The `flex` shorthand: `none`, `auto`, or grow, shrink and basis.
fn flex_shorthand(v: &str, font: i32) -> Option<FlexItem> {
    match v.trim() {
        "none" => return Some(FlexItem { grow: 0, shrink: 0, basis: None }),
        "auto" => return Some(FlexItem { grow: 100, shrink: 100, basis: None }),
        "initial" => return Some(FlexItem::INITIAL),
        _ => {}
    }
    // A single number means `<grow> 1 0%`.
    let mut item = FlexItem { grow: 0, shrink: 100, basis: Some(Width::Percent(0)) };
    let mut numbers = 0;
    for w in words(v) {
        if let Some(n) = factor(w) {
            if numbers == 0 {
                item.grow = n;
            } else {
                item.shrink = n;
            }
            numbers += 1;
        } else {
            item.basis = parse_width(w, font)?;
        }
    }
    Some(item)
}

fn font_size(v: &str, parent: i32) -> Option<i32> {
    let v = v.trim().to_ascii_lowercase();
    let size = match v.as_str() {
        "xx-small" => 9,
        "x-small" => 10,
        "small" => 13,
        "medium" => 16,
        "large" => 18,
        "x-large" => 24,
        "xx-large" => 32,
        "smaller" => parent * 5 / 6,
        "larger" => parent * 6 / 5,
        _ => {
            if let Some(p) = v.strip_suffix('%') {
                (p.trim().parse::<f32>().ok()? * parent as f32 / 100.0) as i32
            } else {
                parse_length(&v, parent)?
            }
        }
    };
    Some(size.clamp(6, 96))
}

/// Splits a value into words, keeping `rgb(...)` groups together.
fn words(v: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let b = v.as_bytes();
    let (mut depth, mut start) = (0, None);
    for (i, &c) in b.iter().enumerate() {
        match c {
            b'(' => depth += 1,
            b')' => depth -= 1,
            _ => {}
        }
        if c.is_ascii_whitespace() && depth == 0 {
            if let Some(s) = start.take() {
                out.push(&v[s..i]);
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    if let Some(s) = start {
        out.push(&v[s..]);
    }
    out
}

/// One to four values for top, right, bottom, left.
fn four<T: Copy>(v: &str, mut one: impl FnMut(&str) -> Option<T>) -> Option<[T; 4]> {
    let w = words(v);
    let vals: Option<Vec<T>> = w.iter().map(|x| one(x)).collect();
    let vals = vals?;
    Some(match vals.len() {
        1 => [vals[0]; 4],
        2 => [vals[0], vals[1], vals[0], vals[1]],
        3 => [vals[0], vals[1], vals[2], vals[1]],
        4 => [vals[0], vals[1], vals[2], vals[3]],
        _ => return None,
    })
}

fn border_width(w: &str, font: i32) -> Option<i32> {
    match w {
        "thin" => Some(1),
        "medium" => Some(3),
        "thick" => Some(5),
        _ => parse_length(w, font),
    }
}

/// A `border` shorthand: width and colour (style `none` means no border).
fn parse_border(v: &str, font: i32) -> (Option<i32>, Option<u32>) {
    let mut width = None;
    let mut color = None;
    let mut style_none = false;
    for w in words(v) {
        let lw = w.to_ascii_lowercase();
        if matches!(lw.as_str(), "none" | "hidden") {
            style_none = true;
        } else if let Some(px) = border_width(&lw, font) {
            width = Some(px);
        } else if let Some(c) = parse_color(w) {
            color = c;
        } else if matches!(
            lw.as_str(),
            "solid" | "dashed" | "dotted" | "double" | "groove" | "ridge" | "inset" | "outset"
        ) {
            width = width.or(Some(3));
        }
    }
    if style_none { (Some(0), color) } else { (width.or(Some(0)), color) }
}

/// Applies one declaration to `s` (`parent` is the parent's style, for
/// `inherit` and relative font sizes).
fn apply(s: &mut Style, parent: &Style, d: &Decl) {
    let v = d.value.trim();
    let lower = v.to_ascii_lowercase();
    if lower == "inherit" {
        match d.name.as_str() {
            "color" => s.color = parent.color,
            "font-size" => s.font_size = parent.font_size,
            "background" | "background-color" => s.background = parent.background,
            _ => {}
        }
        return;
    }
    let f = s.font_size;
    match d.name.as_str() {
        "display" => {
            s.display = match lower.as_str() {
                "none" => Display::None,
                "inline" | "inline-block" | "inline-flex" | "inline-grid" | "inline-table"
                | "contents" => Display::Inline,
                "list-item" => Display::ListItem,
                "table-cell" => Display::TableCell,
                "table" => Display::Table,
                "table-row" => Display::TableRow,
                "table-row-group" | "table-header-group" | "table-footer-group" => {
                    Display::TableRowGroup
                }
                "table-caption" => Display::TableCaption,
                "table-column" | "table-column-group" => Display::None,
                "flex" => Display::Flex,
                _ => Display::Block,
            }
        }
        "color" => {
            if let Some(Some(c)) = parse_color(v) {
                s.color = c;
            }
        }
        "background-color" => {
            if let Some(c) = parse_color(v) {
                s.background = c;
            }
        }
        "background" => {
            if lower == "none" {
                s.background = None;
            }
            for w in words(v) {
                if let Some(c) = parse_color(w) {
                    s.background = c;
                }
            }
        }
        "font-size" => {
            if let Some(px) = font_size(v, parent.font_size) {
                s.font_size = px;
            }
        }
        "font-weight" => {
            s.bold = match lower.as_str() {
                "bold" | "bolder" => true,
                "normal" | "lighter" => false,
                n => n.parse::<u32>().map_or(s.bold, |w| w >= 600),
            }
        }
        "font-family" => {
            s.mono =
                lower.contains("mono") || lower.contains("courier") || lower.contains("consolas")
        }
        "font" => {
            for w in words(&lower) {
                let size = w.split('/').next().unwrap_or("");
                if let Some(px) = (size.ends_with("px")
                    || size.ends_with("em")
                    || size.ends_with('%')
                    || size.ends_with("pt"))
                .then(|| font_size(size, parent.font_size))
                .flatten()
                {
                    s.font_size = px;
                } else if w == "bold" || w.parse::<u32>().is_ok_and(|n| n >= 600) {
                    s.bold = true;
                }
            }
            s.mono = lower.contains("mono");
        }
        "text-decoration" | "text-decoration-line" => {
            if lower.contains("underline") {
                s.underline = true;
            } else if lower.starts_with("none") {
                s.underline = false;
            }
        }
        "text-align" => {
            s.align = match lower.as_str() {
                "center" | "-webkit-center" | "-moz-center" => Align::Center,
                "right" | "end" | "-webkit-right" => Align::Right,
                _ => Align::Left,
            }
        }
        "white-space" => {
            s.pre = matches!(lower.as_str(), "pre" | "pre-wrap" | "pre-line" | "break-spaces");
            s.nowrap = matches!(lower.as_str(), "nowrap" | "pre");
        }
        "visibility" => s.hidden = lower == "hidden" || lower == "collapse",
        "list-style-type" | "list-style" => {
            for w in words(&lower) {
                match w {
                    "none" => s.list_style = ListStyle::None,
                    "disc" => s.list_style = ListStyle::Disc,
                    "circle" => s.list_style = ListStyle::Circle,
                    "square" => s.list_style = ListStyle::Square,
                    "decimal"
                    | "decimal-leading-zero"
                    | "lower-alpha"
                    | "upper-alpha"
                    | "lower-roman"
                    | "upper-roman"
                    | "lower-latin"
                    | "upper-latin" => s.list_style = ListStyle::Decimal,
                    _ => {}
                }
            }
        }
        "margin" => {
            if let Some(m) = four(v, |x| parse_len(x, f)) {
                s.margin = m;
            }
        }
        "padding" => {
            if let Some(p) = four(v, |x| parse_len(x, f).map(Len::px)) {
                s.padding = p.map(|x| x.max(0));
            }
        }
        "width" => {
            if let Some(w) = parse_width(v, f) {
                s.width = w;
            }
        }
        "float" => {
            s.float = match lower.as_str() {
                "left" | "inline-start" => Float::Left,
                "right" | "inline-end" => Float::Right,
                _ => Float::None,
            }
        }
        "flex-direction" => s.flex.column = lower.starts_with("column"),
        "flex-wrap" => s.flex.wrap = lower.starts_with("wrap"),
        "flex-flow" => {
            for w in words(&lower) {
                match w {
                    "row" | "row-reverse" => s.flex.column = false,
                    "column" | "column-reverse" => s.flex.column = true,
                    "wrap" | "wrap-reverse" => s.flex.wrap = true,
                    "nowrap" => s.flex.wrap = false,
                    _ => {}
                }
            }
        }
        "justify-content" => {
            s.flex.justify = match lower.trim_start_matches("safe ").trim() {
                "center" => Justify::Center,
                "flex-end" | "end" | "right" => Justify::End,
                "space-between" => Justify::SpaceBetween,
                "space-around" => Justify::SpaceAround,
                "space-evenly" => Justify::SpaceEvenly,
                _ => Justify::Start,
            }
        }
        "align-items" => s.flex.align = cross(&lower).unwrap_or(Cross::Stretch),
        "vertical-align" => s.valign = cross(&lower).unwrap_or(Cross::Start),
        "gap" | "grid-gap" => {
            let w = words(v);
            let g: Vec<i32> = w.iter().filter_map(|x| parse_length(x, f)).collect();
            match g.len() {
                1 => s.flex.gap = [g[0].max(0); 2],
                2 => s.flex.gap = [g[0].max(0), g[1].max(0)],
                _ => {}
            }
        }
        "row-gap" => s.flex.gap[0] = parse_length(v, f).unwrap_or(0).max(0),
        "column-gap" => s.flex.gap[1] = parse_length(v, f).unwrap_or(0).max(0),
        "flex-grow" => s.item.grow = factor(&lower).unwrap_or(0),
        "flex-shrink" => s.item.shrink = factor(&lower).unwrap_or(100),
        "flex-basis" => {
            if let Some(b) = parse_width(&lower, f) {
                s.item.basis = b;
            }
        }
        "flex" => {
            if let Some(item) = flex_shorthand(&lower, f) {
                s.item = item;
            }
        }
        "border-spacing" => {
            if let Some(px) = words(v).first().and_then(|x| parse_length(x, f)) {
                s.spacing = px.clamp(0, 100);
            }
        }
        "height" | "min-height" | "max-height" => {
            if let Some(h) = parse_height(v, f) {
                match d.name.as_str() {
                    "height" => s.height = h,
                    "min-height" => s.min_height = h,
                    _ => s.max_height = h,
                }
            }
        }
        "box-sizing" => match lower.trim() {
            "border-box" => s.border_box = true,
            "content-box" | "initial" | "unset" => s.border_box = false,
            _ => {}
        },
        "max-width" => {
            if let Some(w) = parse_width(v, f) {
                s.max_width = w;
            }
        }
        "border" => {
            let (w, c) = parse_border(v, f);
            if let Some(w) = w {
                s.border = [w; 4];
            }
            if let Some(c) = c {
                s.border_color = c;
            }
        }
        "border-width" => {
            if let Some(b) = four(v, |x| border_width(x, f)) {
                s.border = b;
            }
        }
        "border-color" => {
            if let Some(Some(c)) = words(v).first().and_then(|w| parse_color(w)) {
                s.border_color = c;
            }
        }
        "border-style" if lower == "none" => s.border = [0; 4],
        name => {
            const SIDES: [&str; 4] = ["top", "right", "bottom", "left"];
            for (i, side) in SIDES.iter().enumerate() {
                if let Some(rest) = name.strip_prefix("margin-") {
                    if rest == *side
                        && let Some(l) = parse_len(v, f)
                    {
                        s.margin[i] = l;
                    }
                } else if let Some(rest) = name.strip_prefix("padding-") {
                    if rest == *side
                        && let Some(l) = parse_len(v, f)
                    {
                        s.padding[i] = l.px().max(0);
                    }
                } else if let Some(rest) = name.strip_prefix("border-") {
                    if rest == *side {
                        let (w, c) = parse_border(v, f);
                        if let Some(w) = w {
                            s.border[i] = w;
                        }
                        if let Some(c) = c {
                            s.border_color = c;
                        }
                    } else if rest.strip_prefix(side) == Some("-width") {
                        if let Some(w) = border_width(&lower, f) {
                            s.border[i] = w;
                        }
                    } else if rest.strip_prefix(side) == Some("-color")
                        && let Some(Some(c)) = parse_color(v)
                    {
                        s.border_color = c;
                    }
                }
            }
        }
    }
}

/// Cascade order of a declaration: (important, origin, specificity,
/// order).
type Priority = (bool, u32, u32, u32);

/// Rules indexed by the rightmost part of their selectors, so an element
/// is only tested against rules that could match it.
struct Index {
    /// (rule, selector) pairs.
    universal: Vec<(u32, u32)>,
    by_tag: BTreeMap<String, Vec<(u32, u32)>>,
    by_id: BTreeMap<String, Vec<(u32, u32)>>,
    by_class: BTreeMap<String, Vec<(u32, u32)>>,
}

impl Index {
    fn new(sheet: &Sheet) -> Index {
        let mut ix = Index {
            universal: Vec::new(),
            by_tag: BTreeMap::new(),
            by_id: BTreeMap::new(),
            by_class: BTreeMap::new(),
        };
        for (r, rule) in sheet.rules.iter().enumerate() {
            for (si, sel) in rule.selectors.iter().enumerate() {
                let entry = (r as u32, si as u32);
                match sel.key() {
                    (_, Some(id), _) => ix.by_id.entry(String::from(id)).or_default().push(entry),
                    (_, _, Some(class)) => {
                        ix.by_class.entry(String::from(class)).or_default().push(entry)
                    }
                    (Some(tag), _, _) => {
                        ix.by_tag.entry(String::from(tag)).or_default().push(entry)
                    }
                    _ => ix.universal.push(entry),
                }
            }
        }
        ix
    }
}

/// Computes styles for a document from the built-in sheet and the page's
/// sheets.
pub struct Styler {
    /// The built-in sheet first, then the page's sheets in order.
    sheets: Vec<(Sheet, Index)>,
}

impl Styler {
    pub fn new(author: Vec<Sheet>, width: i32) -> Styler {
        let ua = css::parse(USER_AGENT_CSS, width);
        let mut sheets = Vec::with_capacity(author.len() + 1);
        let ix = Index::new(&ua);
        sheets.push((ua, ix));
        for s in author {
            let ix = Index::new(&s);
            sheets.push((s, ix));
        }
        Styler { sheets }
    }

    /// The style of element `n`, whose parent has style `parent`.
    pub fn compute(&self, doc: &Document, n: usize, parent: &Style) -> Style {
        let mut s = parent.inherit();
        let Kind::Element(e) = &doc.nodes[n].kind else { return s };
        // (important, origin, specificity, order) and the declaration.
        let mut found: Vec<(Priority, &Decl)> = Vec::new();
        let mut order = 0u32;
        for (origin, (sheet, ix)) in self.sheets.iter().enumerate() {
            let mut cands: Vec<(u32, u32)> = ix.universal.clone();
            if let Some(v) = ix.by_tag.get(&e.name) {
                cands.extend_from_slice(v);
            }
            if let Some(v) = e.id().and_then(|id| ix.by_id.get(id)) {
                cands.extend_from_slice(v);
            }
            if let Some(classes) = e.attr("class") {
                for c in classes.split_ascii_whitespace() {
                    if let Some(v) = ix.by_class.get(c) {
                        cands.extend_from_slice(v);
                    }
                }
            }
            // Source order within the sheet.
            cands.sort_unstable();
            cands.dedup();
            let mut last_rule = u32::MAX;
            for (r, si) in cands {
                if r == last_rule {
                    continue;
                }
                let rule = &sheet.rules[r as usize];
                let sel = &rule.selectors[si as usize];
                if !sel.matches(doc, n) {
                    continue;
                }
                // The most specific matching selector of the rule counts.
                let spec = rule
                    .selectors
                    .iter()
                    .filter(|x| x.specificity > sel.specificity && x.matches(doc, n))
                    .map(|x| x.specificity)
                    .max()
                    .unwrap_or(sel.specificity);
                last_rule = r;
                for d in &rule.decls {
                    order += 1;
                    found.push(((d.important, origin.min(1) as u32, spec, order), d));
                }
            }
        }
        let inline = e.attr("style").map(css::parse_declarations).unwrap_or_default();
        for d in &inline {
            order += 1;
            found.push(((d.important, 1, 1_000_000, order), d));
        }
        // Presentational attributes, weaker than any author rule.
        let attr_decls = presentational(e);
        for d in &attr_decls {
            found.push(((false, 1, 0, 0), d));
        }
        found.sort_by_key(|(k, _)| *k);
        // Font size first: lengths in em depend on it.
        for (_, d) in found.iter().filter(|(_, d)| d.name == "font-size" || d.name == "font") {
            apply(&mut s, parent, d);
        }
        for (_, d) in found.iter().filter(|(_, d)| d.name != "font-size") {
            apply(&mut s, parent, d);
        }
        s
    }
}

/// Old HTML attributes that set styles (`bgcolor`, `align`, `color`...).
fn presentational(e: &crate::html::Element) -> Vec<Decl> {
    let mut out = Vec::new();
    let mut add = |name: &str, value: &str| {
        out.push(Decl { name: String::from(name), value: String::from(value), important: false })
    };
    if let Some(c) = e.attr("bgcolor") {
        add("background-color", c);
    }
    if let Some(a) = e.attr("align")
        && matches!(
            e.name.as_str(),
            "div" | "p" | "td" | "th" | "tr" | "h1" | "h2" | "h3" | "h4" | "center"
        )
    {
        add("text-align", a);
    }
    if e.name == "font" {
        if let Some(c) = e.attr("color") {
            add("color", c);
        }
        if let Some(sz) = e.attr("size").and_then(|v| v.trim().parse::<i32>().ok()) {
            let px = match sz.clamp(1, 7) {
                1 => "10px",
                2 => "13px",
                3 => "16px",
                4 => "18px",
                5 => "24px",
                6 => "32px",
                _ => "48px",
            };
            add("font-size", px);
        }
    }
    if let Some(a) = e.attr("align").map(str::to_ascii_lowercase) {
        match (e.name.as_str(), a.as_str()) {
            ("table", "center") => add("margin", "0 auto"),
            ("table" | "img", "left" | "right") => add("float", &a),
            _ => {}
        }
    }
    if let Some(v) = e.attr("valign")
        && matches!(e.name.as_str(), "td" | "th")
    {
        add("vertical-align", v);
    }
    if e.attr("nowrap").is_some() && matches!(e.name.as_str(), "td" | "th") {
        add("white-space", "nowrap");
    }
    if e.name == "table" {
        if let Some(v) = e.attr("cellspacing").and_then(|v| v.trim().parse::<i32>().ok()) {
            add("border-spacing", &alloc::format!("{v}px"));
        }
        if let Some(v) = e.attr("border").and_then(|v| v.trim().parse::<i32>().ok())
            && v > 0
        {
            add("border", &alloc::format!("{v}px solid #808080"));
        }
    }
    if let Some(w) = e.attr("width")
        && matches!(e.name.as_str(), "table" | "td" | "th" | "div")
    {
        let v = if w.ends_with('%') { String::from(w) } else { alloc::format!("{}px", w.trim()) };
        add("width", &v);
    }
    if e.name == "body"
        && let Some(c) = e.attr("text")
    {
        add("color", c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::html;

    fn style_of(src: &str, css_text: &str, name: &str) -> Style {
        let doc = html::parse(src);
        let styler = Styler::new(alloc::vec![css::parse(css_text, 800)], 800);
        // Walk from the root so inheritance applies.
        let target = doc.elements_named(name)[0];
        let mut chain = alloc::vec![target];
        let mut p = doc.nodes[target].parent;
        while p != html::ROOT {
            chain.push(p);
            p = doc.nodes[p].parent;
        }
        let mut s = Style::initial();
        for &n in chain.iter().rev() {
            s = styler.compute(&doc, n, &s);
        }
        s
    }

    #[test]
    fn colors() {
        assert_eq!(parse_color("#fff"), Some(Some(0xffffff)));
        assert_eq!(parse_color("#12345678"), Some(Some(0x123456)));
        assert_eq!(parse_color("rgb(1, 2, 3)"), Some(Some(0x010203)));
        assert_eq!(parse_color("rgba(1,2,3,0)"), Some(None));
        assert_eq!(parse_color("rgb(255 0 0 / 50%)"), Some(Some(0xff0000)));
        assert_eq!(parse_color("Navy"), Some(Some(0x000080)));
        assert_eq!(parse_color("transparent"), Some(None));
        assert_eq!(parse_color("var(--x)"), None);
    }

    #[test]
    fn lengths() {
        assert_eq!(parse_length("12px", 16), Some(12));
        assert_eq!(parse_length("1.5em", 20), Some(30));
        assert_eq!(parse_length("2rem", 10), Some(32));
        assert_eq!(parse_length("12pt", 16), Some(16));
        assert_eq!(parse_length("calc(1px + 2px)", 16), None);
    }

    #[test]
    fn cascade() {
        let s = style_of(
            "<div id=x class=c><p>t</p></div>",
            "p { color: red } div p { color: blue }",
            "p",
        );
        assert_eq!(s.color, 0x0000ff);
        let s = style_of("<p class=c>t</p>", ".c { color: green } p { color: red }", "p");
        assert_eq!(s.color, 0x008000);
        let s = style_of("<p style='color: #111'>t</p>", "p { color: red }", "p");
        assert_eq!(s.color, 0x111111);
        let s = style_of("<p style='color: #111'>t</p>", "p { color: red !important }", "p");
        assert_eq!(s.color, 0xff0000);
        // Inherited colour, not inherited background.
        let s =
            style_of("<div><span>t</span></div>", "div { color: #222; background: #eee }", "span");
        assert_eq!(s.color, 0x222222);
        assert_eq!(s.background, None);
    }

    #[test]
    fn user_agent_sheet() {
        let h1 = style_of("<h1>t</h1>", "", "h1");
        assert_eq!(h1.display, Display::Block);
        assert_eq!(h1.font_size, 32);
        assert!(h1.bold);
        assert_eq!(h1.margin[0], Len::Px(21));
        let a = style_of("<a href=x>l</a>", "", "a");
        assert!(a.underline);
        assert_eq!(style_of("<script>x</script>", "", "script").display, Display::None);
        assert_eq!(style_of("<li>x</li>", "", "li").display, Display::ListItem);
        let em = style_of(
            "<div style='font-size:20px'><p style='margin: 1em auto'>x</p></div>",
            "",
            "p",
        );
        assert_eq!(em.margin, [Len::Px(20), Len::Auto, Len::Px(20), Len::Auto]);
    }

    #[test]
    fn shorthands() {
        let s = style_of(
            "<div>x</div>",
            "div { border: 1px solid #ccc; padding: 1px 2px 3px; max-width: 50% }",
            "div",
        );
        assert_eq!(s.border, [1; 4]);
        assert_eq!(s.border_color, 0xcccccc);
        assert_eq!(s.padding, [1, 2, 3, 2]);
        assert_eq!(s.max_width, Some(Width::Percent(50)));
        let s = style_of("<div>x</div>", "div { font: bold 12px/1.5 Menlo, monospace }", "div");
        assert!(s.bold && s.mono);
        assert_eq!(s.font_size, 12);
    }
}
