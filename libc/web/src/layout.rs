//! Layout (after the CSS 2.1 visual formatting model, simplified): block
//! boxes stacked vertically with margins (adjacent vertical margins
//! collapse), borders, padding, `width`/`max-width` and `margin: auto`
//! centring; inline content broken into lines at spaces, with alignment,
//! `white-space: pre`, list markers and line breaks. Images sit on the
//! line like words, at the size the page or the picture gives, never
//! wider than their block. Tables get automatic column widths from the
//! smallest and largest widths of their cells (CSS 2.1 section 17.5.2,
//! simplified: no `rowspan`), flex containers lay out their items in
//! lines with grow, shrink, wrapping, gaps and alignment (CSS Flexible
//! Box Layout, simplified), and runs of floated siblings sit side by side
//! with the content after them starting below. The result is a
//! [`Page`]: rectangles and text runs in page coordinates, plus the
//! rectangles of links and the positions of named anchors.

use crate::form;
use crate::html::{Document, Kind, ROOT};
use crate::style::{Align, Cross, Display, Float, Justify, Len, ListStyle, Style, Styler};
use alloc::string::String;
use alloc::vec::Vec;

/// Which font a run of text uses. The browser maps it to the closest font
/// it has.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct FontKey {
    /// Pixels.
    pub size: u8,
    pub bold: bool,
    pub mono: bool,
}

/// Font measurements, provided by the browser.
pub trait Metrics {
    /// Width of `text` in pixels.
    fn width(&self, font: FontKey, text: &str) -> i32;
    /// Pixels from the top of a line of this font to its baseline.
    fn ascent(&self, font: FontKey) -> i32;
    /// Height of a line of this font.
    fn line_height(&self, font: FontKey) -> i32;
}

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    /// A filled rectangle (backgrounds, borders, rules).
    Rect { x: i32, y: i32, w: i32, h: i32, color: u32 },
    /// A run of text with its baseline at `y`.
    Text { x: i32, y: i32, font: FontKey, color: u32, text: String, underline: bool },
    /// An outlined box for a form control or a missing image.
    Frame { x: i32, y: i32, w: i32, h: i32, color: u32 },
    /// A picture scaled to `w` x `h`; `image` is an index into
    /// [`Page::images`].
    Image { x: i32, y: i32, w: i32, h: i32, image: u32 },
}

/// A form control's area on the page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ControlArea {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    /// The control's element in the document.
    pub node: u32,
}

/// A link's area on the page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LinkArea {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    /// Index into [`Page::links`].
    pub link: u32,
}

#[derive(Debug, Default)]
pub struct Page {
    pub items: Vec<Item>,
    /// The `href` of each link, as written in the page.
    pub links: Vec<String>,
    /// The `<a>` element of each link.
    pub link_nodes: Vec<u32>,
    pub areas: Vec<LinkArea>,
    /// Where the form controls are.
    pub controls: Vec<ControlArea>,
    /// The `src` of each picture drawn, as written in the page.
    pub images: Vec<String>,
    /// Element ids and `<a name>` with the top of their box.
    pub anchors: Vec<(String, i32)>,
    pub width: i32,
    pub height: i32,
    /// The page background (from `html` or `body`).
    pub background: u32,
}

impl Page {
    /// The `<a>` element of the link under the point, if any.
    pub fn link_node_at(&self, x: i32, y: i32) -> Option<usize> {
        self.areas
            .iter()
            .find(|a| x >= a.x && x < a.x + a.w && y >= a.y && y < a.y + a.h)
            .and_then(|a| self.link_nodes.get(a.link as usize))
            .map(|&n| n as usize)
    }

    /// The link under the point, if any.
    pub fn link_at(&self, x: i32, y: i32) -> Option<&str> {
        self.areas
            .iter()
            .find(|a| x >= a.x && x < a.x + a.w && y >= a.y && y < a.y + a.h)
            .map(|a| self.links[a.link as usize].as_str())
    }

    /// The form control under the point, if any.
    pub fn control_at(&self, x: i32, y: i32) -> Option<ControlArea> {
        self.controls
            .iter()
            .find(|a| x >= a.x && x < a.x + a.w && y >= a.y && y < a.y + a.h)
            .copied()
    }

    /// The area of a control, by its element.
    pub fn control_area(&self, node: usize) -> Option<ControlArea> {
        self.controls.iter().find(|a| a.node as usize == node).copied()
    }

    pub fn anchor(&self, name: &str) -> Option<i32> {
        self.anchors.iter().find(|(n, _)| n == name).map(|&(_, y)| y)
    }
}

/// Most items a page may produce (protects memory on huge pages).
const MAX_ITEMS: usize = 300_000;

/// A piece of a line before the line is placed.
struct Frag {
    x: i32,
    w: i32,
    font: FontKey,
    color: u32,
    text: String,
    underline: bool,
    link: Option<u32>,
    /// A form control box of this height instead of plain text.
    boxed: Option<i32>,
    /// The control's element, and whether it is a checked box.
    control: Option<(u32, bool)>,
    /// A picture of this height (and width `w`) instead of text: its
    /// index in the page's list, or `None` for a picture that is missing.
    image: Option<(Option<u32>, i32)>,
}

/// The content box of the block being filled.
#[derive(Clone, Copy)]
struct Container {
    x: i32,
    width: i32,
    align: Align,
}

struct Layouter<'a> {
    doc: &'a Document,
    styler: &'a Styler,
    m: &'a dyn Metrics,
    page: Page,
    y: i32,
    /// Bottom margin not yet added (collapses with the next top margin).
    margin: i32,
    boxes: Vec<Container>,
    line: Vec<Frag>,
    /// The font of the block, for empty lines.
    line_font: FontKey,
    /// The pen position on the current line, relative to the container.
    pen: i32,
    /// The last thing on the line was white space (collapse the next).
    space: bool,
    /// A list marker waiting for the first line of its item.
    marker: Option<(String, FontKey, u32)>,
    link: Option<u32>,
    /// The size of a loaded picture, by its `src`.
    sizes: &'a dyn Fn(&str) -> Option<(i32, i32)>,
    /// The right edge of the content placed so far (for measuring).
    extent: i32,
    /// How many measurements this layout is nested in.
    depth: u8,
}

/// A position in the page's lists, to move what was placed after it.
#[derive(Clone, Copy)]
struct Mark {
    items: usize,
    areas: usize,
    controls: usize,
    anchors: usize,
}

/// Widths wider than any viewport: the largest width of content.
const UNLIMITED: i32 = 1 << 20;
/// Measurements nest no deeper than this (tables in tables in tables);
/// deeper content gets an even share of the space.
const MAX_DEPTH: u8 = 2;

/// A table cell: its element, style, first column and column count.
struct Cell {
    node: usize,
    style: Style,
    col: usize,
    span: usize,
}

/// A table's rows and the smallest and largest widths of its columns.
struct Grid {
    rows: Vec<(Style, Vec<Cell>)>,
    min: Vec<i32>,
    max: Vec<i32>,
    /// Columns with a cell of a set width in pixels: they do not grow.
    fixed: Vec<bool>,
    spacing: i32,
    /// The table has a `border` attribute: cells get a frame too.
    framed: bool,
}

/// Most columns a table may have.
const MAX_COLUMNS: usize = 64;

fn font_of(s: &Style) -> FontKey {
    FontKey { size: s.font_size.clamp(6, 96) as u8, bold: s.bold, mono: s.mono }
}

impl Layouter<'_> {
    fn container(&self) -> Container {
        *self.boxes.last().unwrap()
    }

    fn push(&mut self, item: Item) {
        if self.page.items.len() < MAX_ITEMS {
            self.page.items.push(item);
        }
    }

    /// Adds the pending margin before content.
    fn settle(&mut self) {
        self.y += self.margin;
        self.margin = 0;
    }

    /// Places the current line and starts a new one.
    fn flush(&mut self, force_empty: bool) {
        if self.line.is_empty() && !force_empty && self.marker.is_none() {
            self.pen = 0;
            self.space = true;
            return;
        }
        // Drop the trailing space of the last fragment.
        if let Some(last) = self.line.last_mut()
            && last.boxed.is_none()
            && last.text.ends_with(' ')
        {
            last.text.pop();
            last.w = self.m.width(last.font, &last.text);
        }
        self.settle();
        let c = self.container();
        let mut ascent = self.m.ascent(self.line_font);
        let mut descent = self.m.line_height(self.line_font) - ascent;
        for f in &self.line {
            let (a, h) = match (f.boxed, f.image) {
                // A picture stands on the baseline.
                (_, Some((_, h))) => (h, h + self.m.line_height(f.font) - self.m.ascent(f.font)),
                (Some(h), _) => (self.m.ascent(f.font) + (h - self.m.line_height(f.font)) / 2, h),
                _ => (self.m.ascent(f.font), self.m.line_height(f.font)),
            };
            ascent = ascent.max(a);
            descent = descent.max(h - a);
        }
        let height = ascent + descent;
        let used = self.line.last().map_or(0, |f| f.x + f.w);
        self.extent = self.extent.max(c.x + used);
        let shift = match c.align {
            Align::Left => 0,
            Align::Center => (c.width - used).max(0) / 2,
            Align::Right => (c.width - used).max(0),
        };
        let top = self.y;
        let baseline = top + ascent;
        if let Some((text, font, color)) = self.marker.take() {
            let w = self.m.width(font, &text);
            let x = c.x - w - 6;
            self.push(Item::Text { x, y: baseline, font, color, text, underline: false });
        }
        let line = core::mem::take(&mut self.line);
        let mut prev: Option<Item> = None;
        let mut prev_link: Option<(u32, i32, i32)> = None;
        for f in line {
            let x = c.x + shift + f.x;
            if let Some(h) = f.boxed {
                let y = baseline - self.m.ascent(f.font) - (h - self.m.line_height(f.font)) / 2;
                self.push(Item::Frame { x, y, w: f.w, h, color: 0x8a8a8a });
                if let Some((node, checked)) = f.control {
                    self.page.controls.push(ControlArea { x, y, w: f.w, h, node });
                    if checked {
                        self.push(Item::Rect {
                            x: x + 3,
                            y: y + 3,
                            w: f.w - 6,
                            h: h - 6,
                            color: 0x2563eb,
                        });
                    }
                }
                if !f.text.is_empty() {
                    self.push(Item::Text {
                        x: x + 6,
                        y: baseline,
                        font: f.font,
                        color: f.color,
                        text: f.text,
                        underline: false,
                    });
                }
                continue;
            }
            if let Some((image, h)) = f.image {
                if let Some(p) = prev.take() {
                    self.push(p);
                }
                let y = baseline - h;
                match image {
                    Some(image) => self.push(Item::Image { x, y, w: f.w, h, image }),
                    None => self.push(Item::Frame { x, y, w: f.w, h, color: 0xb4b4b4 }),
                }
            }
            if let Some(link) = f.link {
                match &mut prev_link {
                    Some((l, _, end)) if *l == link && *end == x => *end = x + f.w,
                    _ => {
                        if let Some((l, start, end)) = prev_link.take() {
                            self.page.areas.push(LinkArea {
                                x: start,
                                y: top,
                                w: end - start,
                                h: height,
                                link: l,
                            });
                        }
                        prev_link = Some((link, x, x + f.w));
                    }
                }
            } else if let Some((l, start, end)) = prev_link.take() {
                self.page.areas.push(LinkArea {
                    x: start,
                    y: top,
                    w: end - start,
                    h: height,
                    link: l,
                });
            }
            if f.image.is_some() {
                continue;
            }
            // Merge runs that continue each other in the same style.
            if let Some(Item::Text { x: px, font, color, text, underline, .. }) = &mut prev
                && *font == f.font
                && *color == f.color
                && *underline == f.underline
                && *px + self.m.width(*font, text) == x
            {
                text.push_str(&f.text);
                continue;
            }
            if let Some(p) = prev.take() {
                self.push(p);
            }
            prev = Some(Item::Text {
                x,
                y: baseline,
                font: f.font,
                color: f.color,
                text: f.text,
                underline: f.underline,
            });
        }
        if let Some(p) = prev {
            self.push(p);
        }
        if let Some((l, start, end)) = prev_link {
            self.page.areas.push(LinkArea { x: start, y: top, w: end - start, h: height, link: l });
        }
        self.y += height;
        self.pen = 0;
        self.space = true;
    }

    /// Adds a word (with its trailing space, if any) to the line.
    fn word(&mut self, s: &Style, word: &str) {
        let font = font_of(s);
        let c = self.container();
        let mut w = self.m.width(font, word);
        let visible = word.trim_end_matches(' ');
        if !s.nowrap && !self.line.is_empty() && self.pen + self.m.width(font, visible) > c.width {
            self.flush(false);
        }
        let mut text = String::from(word);
        // A word wider than the whole line is cut at the edge.
        if self.line.is_empty()
            && self.m.width(font, visible) > c.width
            && c.width > 20
            && !s.nowrap
        {
            let mut fit = String::new();
            for ch in word.chars() {
                fit.push(ch);
                if self.m.width(font, &fit) > c.width {
                    fit.pop();
                    let rest = &word[fit.len()..];
                    let fw = self.m.width(font, &fit);
                    self.frag(s, font, fit, fw, None);
                    self.flush(false);
                    return self.word(s, rest);
                }
            }
            text = fit;
            w = self.m.width(font, &text);
        }
        self.frag(s, font, text, w, None);
    }

    fn frag(&mut self, s: &Style, font: FontKey, text: String, w: i32, boxed: Option<i32>) {
        let color = if s.hidden { u32::MAX } else { s.color };
        self.line.push(Frag {
            x: self.pen,
            w,
            font,
            color,
            text,
            underline: s.underline,
            link: if s.hidden { None } else { self.link },
            boxed,
            image: None,
            control: None,
        });
        if s.hidden {
            // Hidden content takes space but draws nothing.
            if let Some(f) = self.line.last_mut() {
                f.text.clear();
                f.boxed = None;
            }
        }
        self.pen += w;
    }

    fn text(&mut self, s: &Style, t: &str) {
        if s.pre {
            let mut first = true;
            for line in t.split('\n') {
                if !first {
                    self.flush(true);
                }
                first = false;
                let line = line.strip_suffix('\r').unwrap_or(line).replace('\t', "    ");
                if !line.is_empty() {
                    let font = font_of(s);
                    let w = self.m.width(font, &line);
                    self.frag(s, font, line, w, None);
                }
            }
            self.space = false;
            return;
        }
        let mut word = String::new();
        let chars = t.chars().peekable();
        for ch in chars {
            if ch.is_whitespace() && ch != '\u{a0}' {
                if !word.is_empty() {
                    word.push(' ');
                    let w = core::mem::take(&mut word);
                    self.word(s, &w);
                    self.space = true;
                } else if !self.space && !self.line.is_empty() {
                    // Space after an inline element: attach it to the
                    // previous fragment.
                    if let Some(last) = self.line.last_mut()
                        && last.image.is_some()
                    {
                        self.pen += self.m.width(font_of(s), " ");
                    } else if let Some(last) = self.line.last_mut()
                        && last.boxed.is_none()
                    {
                        last.text.push(' ');
                        let nw = self.m.width(last.font, &last.text);
                        self.pen += nw - last.w;
                        last.w = nw;
                    }
                    self.space = true;
                }
                continue;
            }
            if ch == '\u{ad}' || ch == '\u{200b}' {
                continue;
            }
            word.push(if ch == '\u{a0}' { ' ' } else { ch });
            self.space = false;
        }
        if !word.is_empty() {
            self.word(s, &word);
            self.space = false;
        }
    }

    fn element_styled(&mut self, n: usize, s: Style) {
        let doc = self.doc;
        let Kind::Element(e) = &doc.nodes[n].kind else { return };
        if s.display == Display::None {
            return;
        }
        if let Some(id) = e.id().or_else(|| if e.name == "a" { e.attr("name") } else { None })
            && self.page.anchors.len() < 10_000
        {
            self.page.anchors.push((String::from(id), self.y + self.margin));
        }
        let saved_link = self.link;
        if e.name == "a"
            && let Some(href) = e.attr("href")
        {
            self.link = Some(self.page.links.len() as u32);
            self.page.links.push(String::from(href));
            self.page.link_nodes.push(n as u32);
        }
        match e.name.as_str() {
            "br" => {
                self.flush(true);
                self.link = saved_link;
                return;
            }
            "img" => {
                self.image(n, &s);
                self.link = saved_link;
                return;
            }
            "input" | "textarea" | "select" | "button" => {
                self.control(n, &s);
                self.link = saved_link;
                return;
            }
            _ => {}
        }
        match s.display {
            Display::Block
            | Display::ListItem
            | Display::Table
            | Display::Flex
            | Display::TableRow
            | Display::TableRowGroup
            | Display::TableCaption => self.block(n, &s),
            Display::TableCell => {
                if !self.line.is_empty() {
                    self.pen += 16;
                }
                self.children(n, &s);
                self.space = true;
            }
            _ => self.children(n, &s),
        }
        self.link = saved_link;
    }

    /// A picture. Its size comes from the `width` and `height` attributes
    /// or the style, completed by the picture's own proportions, and is
    /// reduced to fit the block. Without a loaded picture and without a
    /// size given by the page, the alternative text is shown instead.
    fn image(&mut self, n: usize, s: &Style) {
        let doc = self.doc;
        let Some(e) = doc.element(n) else { return };
        let c = self.container();
        let attr = |name: &str| -> Option<i32> {
            let v = e.attr(name)?.trim();
            let v = v.strip_suffix("px").unwrap_or(v);
            v.parse::<i32>().ok().filter(|v| (0..=20_000).contains(v))
        };
        let src = e.attr("src").map(str::trim).filter(|v| !v.is_empty());
        let natural = src.and_then(|v| (self.sizes)(v)).filter(|&(w, h)| w > 0 && h > 0);
        let want_w = s.width.map(|w| w.of(c.width)).or_else(|| attr("width"));
        let want_h = attr("height");
        let scale = |a: i32, num: i32, den: i32| (a as i64 * num as i64 / den.max(1) as i64) as i32;
        let size = match (want_w, want_h, natural) {
            (Some(w), Some(h), _) => Some((w, h)),
            (Some(w), None, Some((nw, nh))) => Some((w, scale(w, nh, nw))),
            (None, Some(h), Some((nw, nh))) => Some((scale(h, nw, nh), h)),
            (None, None, Some(n)) => Some(n),
            _ => None,
        };
        let Some((mut w, mut h)) = size else {
            if let Some(alt) = e.attr("alt").filter(|a| !a.trim().is_empty()) {
                let mut st = s.clone();
                st.color = 0x6b6b6b;
                self.text(&st, alt);
                self.text(&st, " ");
            }
            return;
        };
        let limit = s.max_width.map_or(c.width, |m| m.of(c.width).min(c.width));
        if w > limit {
            h = scale(h, limit, w);
            w = limit;
        }
        let (w, h) = (w.max(0), h.clamp(0, 20_000));
        if w == 0 || h == 0 {
            return;
        }
        let block = matches!(s.display, Display::Block | Display::ListItem);
        if block || (!self.line.is_empty() && self.pen + w > c.width) {
            self.flush(false);
        }
        let index = match (natural, src) {
            (Some(_), Some(src)) if !s.hidden => {
                let known = self.page.images.iter().position(|i| i == src);
                Some(known.unwrap_or_else(|| {
                    self.page.images.push(String::from(src));
                    self.page.images.len() - 1
                }) as u32)
            }
            _ => None,
        };
        self.frag(s, font_of(s), String::new(), w, None);
        if let Some(f) = self.line.last_mut()
            && !s.hidden
        {
            f.image = Some((index, h));
        }
        self.space = false;
        if block {
            self.flush(false);
        }
    }

    /// A form control: a frame with its text (not interactive yet).
    fn control(&mut self, n: usize, s: &Style) {
        let doc = self.doc;
        let Some(e) = doc.element(n) else { return };
        let font = font_of(s);
        let kind = e.attr("type").unwrap_or("text").to_ascii_lowercase();
        let (label, min_w, muted) = match e.name.as_str() {
            "button" => (collapse(&doc.text_of(n)), 0, false),
            "select" => {
                let chosen = form::selected_option(doc, n);
                (chosen.map(|o| form::option_label(doc, o)).unwrap_or_default() + " ▾", 80, false)
            }
            "textarea" => (collapse(&form::text_value(doc, n)), 240, false),
            _ => match kind.as_str() {
                "submit" | "button" | "reset" => {
                    let v = e.attr("value").map(String::from).unwrap_or_else(|| {
                        String::from(if kind == "reset" { "Reset" } else { "Submit" })
                    });
                    (v, 0, false)
                }
                "checkbox" | "radio" => (String::new(), 13, false),
                "image" | "file" | "range" | "color" => return,
                _ => match e.attr("value").filter(|v| !v.is_empty()) {
                    Some(v) => (String::from(v), 180, false),
                    None => (String::from(e.attr("placeholder").unwrap_or("")), 180, true),
                },
            },
        };
        let w = (self.m.width(font, &label) + 12).max(min_w);
        let h =
            if kind == "checkbox" || kind == "radio" { 13 } else { self.m.line_height(font) + 6 };
        let c = self.container();
        if !self.line.is_empty() && self.pen + w > c.width {
            self.flush(false);
        }
        let mut st = s.clone();
        if muted {
            st.color = 0x767676;
        }
        let label = if kind == "password" { label.chars().map(|_| '•').collect() } else { label };
        self.frag(&st, font, label, w, Some(h));
        if !s.hidden
            && let Some(f) = self.line.last_mut()
        {
            let checked =
                matches!(kind.as_str(), "checkbox" | "radio") && e.attr("checked").is_some();
            f.control = form::control(doc, n).map(|_| (n as u32, checked));
        }
        self.pen += 4;
        self.space = false;
    }

    fn children(&mut self, n: usize, s: &Style) {
        let doc = self.doc;
        let kids = &doc.nodes[n].children;
        let mut i = 0;
        while i < kids.len() {
            let c = kids[i];
            i += 1;
            match &doc.nodes[c].kind {
                Kind::Text(t) => self.text(s, t),
                Kind::Element(_) => {
                    let cs = self.styler.compute(doc, c, s);
                    if cs.float == Float::None || cs.display == Display::None {
                        self.element_styled(c, cs);
                        continue;
                    }
                    // A run of floated siblings (white space between them
                    // does not count).
                    let mut run = alloc::vec![(c, cs)];
                    while i < kids.len() {
                        let k = kids[i];
                        match &doc.nodes[k].kind {
                            Kind::Text(t) if t.trim().is_empty() => i += 1,
                            Kind::Element(_) => {
                                let ks = self.styler.compute(doc, k, s);
                                if ks.display == Display::None {
                                    i += 1;
                                } else if ks.float != Float::None {
                                    run.push((k, ks));
                                    i += 1;
                                } else {
                                    break;
                                }
                            }
                            _ => break,
                        }
                    }
                    self.floats(run);
                }
                Kind::Document => {}
            }
        }
    }

    fn block(&mut self, n: usize, s: &Style) {
        self.flush(false);
        let outer = self.container();
        let [mt, mr, mb, ml] = s.margin;
        let (bt, br, bb, bl) = (s.border[0], s.border[1], s.border[2], s.border[3]);
        let [pt, pr, pb, pl] = s.padding;
        // Horizontal geometry.
        let avail = outer.width - ml.px() - mr.px();
        // With `box-sizing: border-box` a set width includes padding and
        // border.
        let inset = if s.border_box { bl + br + pl + pr } else { 0 };
        let mut width =
            s.width.map_or(avail - bl - br - pl - pr, |w| (w.of(outer.width) - inset).max(0));
        if let Some(max) = s.max_width {
            width = width.min((max.of(outer.width) - inset).max(0));
        }
        // A table without a width is as wide as its columns want.
        let grid = (s.display == Display::Table).then(|| self.grid(n, s));
        if let Some(g) = &grid
            && s.width.is_none()
        {
            let cols = g.max.len() as i32;
            width = width.min(g.max.iter().sum::<i32>() + g.spacing * (cols + 1));
        }
        width = width.clamp(0, (avail - bl - br - pl - pr).max(0).max(width.min(outer.width)));
        let border_w = width + bl + br + pl + pr;
        let mut x = outer.x + ml.px();
        if ml == Len::Auto && mr == Len::Auto {
            x = outer.x + (outer.width - border_w).max(0) / 2;
        } else if ml == Len::Auto {
            x = outer.x + (outer.width - border_w - mr.px()).max(0);
        }
        // Vertical: margins collapse unless a border, padding or
        // background separates them.
        let separated = bt > 0 || pt > 0 || s.background.is_some();
        self.margin = self.margin.max(mt.px());
        if separated {
            self.settle();
        }
        let top = self.y + if separated { 0 } else { self.margin };
        let slot = self.page.items.len();
        if s.background.is_some() {
            self.push(Item::Rect { x: 0, y: 0, w: 0, h: 0, color: 0 });
        }
        self.y += bt + pt;
        let content_top = self.y;
        let saved = (self.line_font, self.pen);
        self.line_font = font_of(s);
        self.boxes.push(Container { x: x + bl + pl, width: width.max(1), align: s.align });
        if s.display == Display::ListItem && s.list_style != ListStyle::None {
            let marker = match s.list_style {
                ListStyle::Decimal => alloc::format!("{}.", self.ordinal(n)),
                ListStyle::Circle => String::from("◦"),
                ListStyle::Square => String::from("▪"),
                _ => String::from("•"),
            };
            self.marker = Some((marker, font_of(s), s.color));
        }
        let outer_extent = core::mem::replace(&mut self.extent, x + bl + pl);
        let content_x = x + bl + pl;
        match grid {
            Some(g) => self.table(g, content_x, width.max(1)),
            // Text directly in a flex container would need anonymous
            // items: such containers keep the normal flow.
            None if s.display == Display::Flex && self.has_text(n) => self.children(n, s),
            None if s.display == Display::Flex && s.flex.column => {
                self.flex_column(n, s, content_x, width.max(1))
            }
            None if s.display == Display::Flex => self.flex_row(n, s, content_x, width.max(1)),
            None => self.children(n, s),
        }
        self.flush(false);
        self.extent = outer_extent.max(self.extent + pr + br + mr.px());
        if s.width.is_some() || s.display == Display::Table {
            self.extent = self.extent.max(x + border_w + mr.px());
        }
        self.marker = None;
        self.boxes.pop();
        (self.line_font, self.pen) = saved;
        let sized = s.height.is_some() || s.min_height.is_some() || s.max_height.is_some();
        let closed = bb > 0 || pb > 0 || s.background.is_some() || sized;
        if closed {
            self.settle();
        }
        if sized {
            // CSS 2.1 section 10.7: the used height is `height` (or the
            // content's) clamped by `max-height`, then `min-height`.
            // Content taller than the box overflows it, drawn as usual.
            let vinset = if s.border_box { bt + bb + pt + pb } else { 0 };
            let px = |h: i32| (h - vinset).max(0);
            let mut h = s.height.map_or(self.y - content_top, px);
            if let Some(max) = s.max_height {
                h = h.min(px(max));
            }
            if let Some(min) = s.min_height {
                h = h.max(px(min));
            }
            self.y = content_top + h;
        }
        self.y += pb + bb;
        let bottom = self.y;
        if let Some(bg) = s.background
            && slot < self.page.items.len()
        {
            self.page.items[slot] =
                Item::Rect { x, y: top, w: border_w, h: bottom - top, color: bg };
        }
        let bc = s.border_color;
        for (i, &(bw, rx, ry, rw, rh)) in [
            (bt, x, top, border_w, bt),
            (bb, x, bottom - bb, border_w, bb),
            (bl, x, top, bl, bottom - top),
            (br, x + border_w - br, top, br, bottom - top),
        ]
        .iter()
        .enumerate()
        {
            let _ = i;
            if bw > 0 && rw > 0 && rh > 0 {
                self.push(Item::Rect { x: rx, y: ry, w: rw, h: rh, color: bc });
            }
        }
        self.margin = if closed { mb.px() } else { self.margin.max(mb.px()) };
        self.space = true;
    }

    fn mark(&self) -> Mark {
        Mark {
            items: self.page.items.len(),
            areas: self.page.areas.len(),
            controls: self.page.controls.len(),
            anchors: self.page.anchors.len(),
        }
    }

    /// Moves everything placed between two marks down by `dy`.
    fn shift(&mut self, from: Mark, to: Mark, dy: i32) {
        if dy == 0 {
            return;
        }
        for item in &mut self.page.items[from.items..to.items] {
            match item {
                Item::Rect { y, .. }
                | Item::Text { y, .. }
                | Item::Frame { y, .. }
                | Item::Image { y, .. } => *y += dy,
            }
        }
        for a in &mut self.page.areas[from.areas..to.areas] {
            a.y += dy;
        }
        for a in &mut self.page.controls[from.controls..to.controls] {
            a.y += dy;
        }
        for a in &mut self.page.anchors[from.anchors..to.anchors] {
            a.1 += dy;
        }
    }

    /// Lays out element `n` as a block in the box `x`, `width` (its
    /// margins included) starting at `top`; returns the bottom of its
    /// margin box.
    fn place(&mut self, n: usize, s: &Style, x: i32, width: i32, top: i32) -> i32 {
        self.flush(false);
        let saved = (self.marker.take(), self.space);
        self.y = top;
        self.margin = 0;
        self.boxes.push(Container { x, width: width.max(1), align: Align::Left });
        self.element_styled(n, s.clone());
        self.flush(false);
        self.boxes.pop();
        (self.marker, self.space) = saved;
        let bottom = self.y + self.margin;
        self.margin = 0;
        bottom
    }

    /// The width element `n` takes when laid out in `width` pixels: its
    /// largest width with [`UNLIMITED`], its smallest with 1.
    fn measure(&self, n: usize, s: &Style, width: i32) -> i32 {
        if self.depth >= MAX_DEPTH {
            // Too deep to lay out again: estimate from the text alone.
            let text = collapse(&self.doc.text_of(n));
            let font = font_of(s);
            return if width >= UNLIMITED {
                self.m.width(font, &text).min(UNLIMITED)
            } else {
                text.split(' ').map(|w| self.m.width(font, w)).max().unwrap_or(0)
            };
        }
        let mut l = Layouter {
            doc: self.doc,
            styler: self.styler,
            m: self.m,
            page: Page::default(),
            y: 0,
            margin: 0,
            boxes: alloc::vec![Container { x: 0, width, align: Align::Left }],
            line: Vec::new(),
            line_font: font_of(s),
            pen: 0,
            space: true,
            marker: None,
            link: None,
            sizes: self.sizes,
            extent: 0,
            depth: self.depth + 1,
        };
        l.element_styled(n, s.clone());
        l.flush(false);
        l.extent.clamp(0, UNLIMITED)
    }

    /// The style of a table cell, flex item or float as a block.
    fn blockified(s: &Style) -> Style {
        let mut b = s.clone();
        if !matches!(b.display, Display::Table | Display::Flex | Display::ListItem) {
            b.display = Display::Block;
        }
        b.float = Float::None;
        b
    }

    /// The rows and cells of table `n` and the widths its columns want.
    fn grid(&self, n: usize, s: &Style) -> Grid {
        let doc = self.doc;
        let mut rows = Vec::new();
        // Rows directly in the table or in row groups (and in elements
        // such as a misplaced form around them).
        let mut stack = alloc::vec![(n, s.clone())];
        let mut order: Vec<(usize, Style)> = Vec::new();
        while let Some((p, ps)) = stack.pop() {
            let mut found = Vec::new();
            for &c in &doc.nodes[p].children {
                if doc.element(c).is_none() {
                    continue;
                }
                let cs = self.styler.compute(doc, c, &ps);
                match cs.display {
                    Display::None | Display::TableCaption => {}
                    Display::TableRow => found.push((c, cs, true)),
                    Display::Table => {}
                    _ => found.push((c, cs, false)),
                }
            }
            // Keep document order: groups are expanded in place.
            for (c, cs, row) in found.into_iter().rev() {
                if row {
                    order.push((c, cs));
                } else if stack.len() < 64 {
                    stack.push((c, cs));
                }
            }
        }
        order.sort_by_key(|(c, _)| *c);
        let table = doc.element(n);
        let padding = table
            .and_then(|e| e.attr("cellpadding"))
            .and_then(|v| v.trim().parse::<i32>().ok())
            .map(|v| v.clamp(0, 100));
        let mut cols = 0;
        for (tr, rs) in order.into_iter().take(10_000) {
            let row_valign = doc.element(tr).and_then(|e| e.attr("valign")).is_some();
            let mut cells = Vec::new();
            let mut col = 0;
            for &c in &doc.nodes[tr].children {
                let Some(e) = doc.element(c) else { continue };
                let mut cs = self.styler.compute(doc, c, &rs);
                if cs.display != Display::TableCell {
                    continue;
                }
                if let Some(p) = padding
                    && cs.padding == [1, 6, 1, 6]
                {
                    cs.padding = [p; 4];
                }
                if row_valign && e.attr("valign").is_none() {
                    cs.valign = rs.valign;
                }
                let span = e
                    .attr("colspan")
                    .and_then(|v| v.trim().parse::<usize>().ok())
                    .unwrap_or(1)
                    .clamp(1, MAX_COLUMNS);
                if col + span > MAX_COLUMNS {
                    break;
                }
                cells.push(Cell { node: c, style: Self::blockified(&cs), col, span });
                col += span;
            }
            cols = cols.max(col);
            rows.push((rs, cells));
        }
        let mut min = alloc::vec![0; cols];
        let mut max = alloc::vec![0; cols];
        let mut fixed = alloc::vec![false; cols];
        let mut wide = Vec::new();
        for (_, cells) in &mut rows {
            for cell in cells {
                let mut lo = self.measure(cell.node, &cell.style, 1);
                let mut hi = self.measure(cell.node, &cell.style, UNLIMITED).max(lo);
                if let Some(crate::style::Width::Px(w)) = cell.style.width {
                    let [_, pr, _, pl] = cell.style.padding;
                    let set = w + pl + pr + cell.style.border[1] + cell.style.border[3];
                    lo = lo.max(set);
                    hi = hi.max(set);
                    if cell.span == 1 {
                        fixed[cell.col] = true;
                    }
                }
                // The cell fills its column, whatever width it asked for.
                cell.style.width = None;
                if cell.span == 1 {
                    min[cell.col] = min[cell.col].max(lo);
                    max[cell.col] = max[cell.col].max(hi);
                } else {
                    wide.push((cell.col, cell.span, lo, hi));
                }
            }
        }
        // Spanning cells widen their columns evenly when they need more.
        for (col, span, lo, hi) in wide {
            let gaps = s.spacing * (span as i32 - 1);
            for (v, want) in [(&mut min, lo), (&mut max, hi)] {
                let have: i32 = v[col..col + span].iter().sum::<i32>() + gaps;
                if want > have {
                    let each = (want - have) / span as i32 + 1;
                    for x in &mut v[col..col + span] {
                        *x += each;
                    }
                }
            }
        }
        for (lo, hi) in min.iter().zip(max.iter_mut()) {
            *hi = (*hi).max(*lo);
        }
        let framed = table
            .and_then(|e| e.attr("border"))
            .and_then(|v| v.trim().parse::<i32>().ok())
            .is_some_and(|v| v > 0);
        Grid { rows, min, max, fixed, spacing: s.spacing, framed }
    }

    /// Column widths for a table whose content box is `width` wide.
    fn columns(g: &Grid, width: i32) -> Vec<i32> {
        let n = g.min.len();
        let room = width - g.spacing * (n as i32 + 1);
        let (lo, hi): (i64, i64) =
            (g.min.iter().map(|&v| v as i64).sum(), g.max.iter().map(|&v| v as i64).sum());
        let room = room as i64;
        let mut out: Vec<i32> = if room >= hi {
            // A table wider than its content (a set width) shares the
            // rest in proportion to the columns' widths.
            // Columns of a set width keep it while others can grow.
            let extra = room - hi;
            let any_auto = g.fixed.iter().any(|f| !f);
            let grows = |i: usize| !any_auto || !g.fixed[i];
            let base: i64 = (0..n).filter(|&i| grows(i)).map(|i| g.max[i] as i64).sum();
            let count = (0..n).filter(|&i| grows(i)).count().max(1) as i64;
            (0..n)
                .map(|i| {
                    let m = g.max[i] as i64;
                    let share = match (grows(i), base > 0) {
                        (false, _) => 0,
                        (true, true) => extra * m / base,
                        (true, false) => extra / count,
                    };
                    (m + share) as i32
                })
                .collect()
        } else if room > lo && hi > lo {
            g.min
                .iter()
                .zip(&g.max)
                .map(|(&a, &b)| (a as i64 + (room - lo) * (b - a) as i64 / (hi - lo)) as i32)
                .collect()
        } else {
            g.min.clone()
        };
        // Nested too deep to measure: share the room evenly.
        if hi == 0 && n > 0 {
            out = alloc::vec![(room / n as i64).max(1) as i32; n];
        }
        out
    }

    /// Lays out a table's captions and rows in its content box.
    fn table(&mut self, g: Grid, x0: i32, width: i32) {
        self.flush(false);
        let cols = Self::columns(&g, width);
        let sp = g.spacing;
        let mut col_x = Vec::with_capacity(cols.len() + 1);
        let mut at = x0 + sp;
        for w in &cols {
            col_x.push(at);
            at += w + sp;
        }
        col_x.push(at);
        self.settle();
        let mut y = self.y + sp;
        for (rs, cells) in &g.rows {
            let row_slot = self.page.items.len();
            if rs.background.is_some() {
                self.push(Item::Rect { x: 0, y: 0, w: 0, h: 0, color: 0 });
            }
            let mut marks = Vec::with_capacity(cells.len() + 1);
            let mut ends = Vec::with_capacity(cells.len());
            for cell in cells {
                marks.push(self.mark());
                let end = (cell.col + cell.span).min(cols.len());
                let cx = col_x[cell.col];
                let cw = col_x[end] - sp - cx;
                ends.push(self.place(cell.node, &cell.style, cx, cw, y));
            }
            let bottom = ends.iter().copied().fold(y, i32::max);
            marks.push(self.mark());
            let h = bottom - y;
            for (i, cell) in cells.iter().enumerate() {
                let (from, to) = (marks[i], marks[i + 1]);
                let used = ends[i] - y;
                let dy = match cell.style.valign {
                    Cross::Center => (h - used) / 2,
                    Cross::End => h - used,
                    _ => 0,
                };
                self.shift(from, to, dy.max(0));
                // The cell's background and borders fill the row.
                let end = (cell.col + cell.span).min(cols.len());
                let (cx, cw) = (col_x[cell.col], col_x[end] - sp - col_x[cell.col]);
                if let Some(Item::Rect { y: ry, h: rh, .. }) = self.page.items.get_mut(from.items)
                    && cell.style.background.is_some()
                {
                    *ry = y;
                    *rh = h;
                }
                if g.framed {
                    self.push(Item::Frame { x: cx, y, w: cw, h, color: 0x808080 });
                }
            }
            if let Some(bg) = rs.background {
                self.page.items[row_slot] =
                    Item::Rect { x: x0 + sp, y, w: col_x[cols.len()] - sp - x0 - sp, h, color: bg };
            }
            y = bottom + sp;
            self.extent = self.extent.max(col_x[cols.len()]);
        }
        self.y = y;
        self.margin = 0;
        self.space = true;
    }

    /// Whether element `n` has text of its own (not only white space).
    fn has_text(&self, n: usize) -> bool {
        let doc = self.doc;
        doc.nodes[n]
            .children
            .iter()
            .any(|&c| matches!(&doc.nodes[c].kind, Kind::Text(t) if !t.trim().is_empty()))
    }

    /// The in-flow children of a flex container, with their styles.
    fn flex_items(&self, n: usize, s: &Style) -> Vec<(usize, Style)> {
        let doc = self.doc;
        doc.nodes[n]
            .children
            .iter()
            .filter(|&&c| doc.element(c).is_some())
            .map(|&c| (c, self.styler.compute(doc, c, s)))
            .filter(|(_, cs)| cs.display != Display::None)
            .take(5_000)
            .collect()
    }

    /// The outer width an item asks for: its `flex-basis` or `width` plus
    /// padding, borders and margins, or its largest content width.
    fn wanted(&self, n: usize, s: &Style, avail: i32, flex: bool) -> i32 {
        let basis = if flex { s.item.basis.or(s.width) } else { s.width };
        match basis {
            Some(w) => {
                let [_, mr, _, ml] = s.margin;
                w.of(avail)
                    + s.padding[1]
                    + s.padding[3]
                    + s.border[1]
                    + s.border[3]
                    + mr.px()
                    + ml.px()
            }
            None => self.measure(n, s, UNLIMITED).min(avail),
        }
    }

    /// A flex container in the row direction: items in lines.
    fn flex_row(&mut self, n: usize, s: &Style, x0: i32, width: i32) {
        self.flush(false);
        self.settle();
        let f = s.flex;
        let items: Vec<(usize, Style, i32, i32)> = self
            .flex_items(n, s)
            .into_iter()
            .map(|(c, cs)| {
                let b = Self::blockified(&cs);
                let want = self.wanted(c, &b, width, true);
                let least = if b.width.is_some() { want } else { self.measure(c, &b, 1) };
                let mut placed = b;
                placed.width = None;
                (c, placed, want, least.min(want.max(least)))
            })
            .collect();
        // Break into lines.
        let mut lines: Vec<core::ops::Range<usize>> = Vec::new();
        let mut start = 0;
        let mut used = 0;
        for (i, it) in items.iter().enumerate() {
            let add = it.2 + if i > start { f.gap[1] } else { 0 };
            if f.wrap && i > start && used + add > width {
                lines.push(start..i);
                start = i;
                used = it.2;
            } else {
                used += add;
            }
        }
        if start < items.len() {
            lines.push(start..items.len());
        }
        let mut y = self.y;
        for (li, range) in lines.into_iter().enumerate() {
            if li > 0 {
                y += f.gap[0];
            }
            let line = &items[range];
            let k = line.len() as i32;
            let gaps = f.gap[1] * (k - 1);
            let mut sizes: Vec<i32> = line.iter().map(|it| it.2).collect();
            let free = width - gaps - sizes.iter().sum::<i32>();
            let grow: i64 = line.iter().map(|it| it.1.item.grow as i64).sum();
            let mut left = free;
            if free > 0 && grow > 0 {
                for (sz, it) in sizes.iter_mut().zip(line) {
                    *sz += (free as i64 * it.1.item.grow as i64 / grow) as i32;
                }
                left = 0;
            } else if free < 0 {
                let weight: i64 = line.iter().map(|it| it.1.item.shrink as i64 * it.2 as i64).sum();
                if weight > 0 {
                    for (sz, it) in sizes.iter_mut().zip(line) {
                        let cut = (-free) as i64 * it.1.item.shrink as i64 * it.2 as i64 / weight;
                        *sz = (*sz - cut as i32).max(it.3);
                    }
                }
                left = 0;
            }
            let (mut x, between) = match f.justify {
                Justify::Start => (x0, 0),
                Justify::Center => (x0 + left / 2, 0),
                Justify::End => (x0 + left, 0),
                Justify::SpaceBetween if k > 1 => (x0, left / (k - 1)),
                Justify::SpaceBetween => (x0, 0),
                Justify::SpaceAround => (x0 + left / (2 * k), left / k),
                Justify::SpaceEvenly => (x0 + left / (k + 1), left / (k + 1)),
            };
            let mut marks = Vec::with_capacity(line.len() + 1);
            let mut ends = Vec::with_capacity(line.len());
            for (it, &sz) in line.iter().zip(&sizes) {
                marks.push(self.mark());
                ends.push(self.place(it.0, &it.1, x, sz, y));
                x += sz + f.gap[1] + between;
            }
            let bottom = ends.iter().copied().fold(y, i32::max);
            marks.push(self.mark());
            let h = bottom - y;
            for (i, it) in line.iter().enumerate() {
                let (from, to) = (marks[i], marks[i + 1]);
                let used = ends[i] - y;
                let dy = match f.align {
                    Cross::Center => (h - used) / 2,
                    Cross::End => h - used,
                    _ => 0,
                };
                self.shift(from, to, dy.max(0));
                if f.align == Cross::Stretch
                    && it.1.background.is_some()
                    && let Some(Item::Rect { y: ry, h: rh, .. }) =
                        self.page.items.get_mut(from.items)
                {
                    *rh = y + h - *ry;
                }
            }
            y = bottom;
        }
        self.y = y;
        self.margin = 0;
        self.space = true;
    }

    /// A flex container in the column direction: items stacked, with the
    /// row gap between them and cross-axis alignment.
    fn flex_column(&mut self, n: usize, s: &Style, x0: i32, width: i32) {
        self.flush(false);
        self.settle();
        let f = s.flex;
        let mut y = self.y;
        for (i, (c, cs)) in self.flex_items(n, s).into_iter().enumerate() {
            if i > 0 {
                y += f.gap[0];
            }
            let mut b = Self::blockified(&cs);
            let (x, w) = match f.align {
                Cross::Center | Cross::End => {
                    let w = self.wanted(c, &b, width, false).min(width);
                    b.width = None;
                    let off = if f.align == Cross::Center { (width - w) / 2 } else { width - w };
                    (x0 + off.max(0), w)
                }
                _ => (x0, width),
            };
            y = self.place(c, &b, x, w, y);
        }
        self.y = y;
        self.margin = 0;
        self.space = true;
    }

    /// A run of floated siblings: left floats from the left edge, right
    /// floats from the right, in lines; what follows starts below them.
    fn floats(&mut self, run: Vec<(usize, Style)>) {
        self.flush(false);
        self.settle();
        let c = self.container();
        let mut y = self.y;
        let mut bottom = y;
        let (mut left, mut right) = (c.x, c.x + c.width);
        for (n, s) in run {
            let b = Self::blockified(&s);
            let w = self.wanted(n, &b, c.width, false).clamp(1, c.width);
            if right - left < w && (left > c.x || right < c.x + c.width) {
                y = bottom;
                (left, right) = (c.x, c.x + c.width);
            }
            let mut placed = b;
            placed.width = None;
            let x = if s.float == Float::Right {
                right -= w;
                right
            } else {
                left += w;
                left - w
            };
            bottom = bottom.max(self.place(n, &placed, x, w, y));
        }
        self.y = bottom;
        self.margin = 0;
        self.space = true;
    }

    /// The number of list item `n` in its list.
    fn ordinal(&self, n: usize) -> i32 {
        let doc = self.doc;
        let parent = doc.nodes[n].parent;
        let start = doc
            .element(parent)
            .and_then(|e| e.attr("start"))
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(1);
        let before = doc.nodes[parent]
            .children
            .iter()
            .take_while(|&&c| c != n)
            .filter(|&&c| doc.nodes[c].is("li"))
            .count();
        start + before as i32
    }
}

/// Collapses white space.
fn collapse(s: &str) -> String {
    let mut out = String::new();
    for w in s.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(w);
    }
    out
}

/// Lays out `doc` for a viewport `width` pixels wide, with the page's
/// style sheets `styler`. No pictures are loaded: see
/// [`layout_with_images`].
pub fn layout(doc: &Document, styler: &Styler, width: i32, metrics: &dyn Metrics) -> Page {
    layout_with_images(doc, styler, width, metrics, &|_| None)
}

/// Like [`layout`], with the pictures the browser has loaded: `sizes`
/// gives the width and height of a picture by its `src` attribute (as
/// written in the page), or `None` when it could not be loaded.
pub fn layout_with_images(
    doc: &Document,
    styler: &Styler,
    width: i32,
    metrics: &dyn Metrics,
    sizes: &dyn Fn(&str) -> Option<(i32, i32)>,
) -> Page {
    let root = Style { display: Display::Block, ..Style::initial() };
    let mut l = Layouter {
        doc,
        styler,
        m: metrics,
        page: Page { width, background: 0xffffff, ..Page::default() },
        y: 0,
        margin: 0,
        boxes: alloc::vec![Container { x: 0, width, align: Align::Left }],
        line: Vec::new(),
        line_font: font_of(&root),
        pen: 0,
        space: true,
        marker: None,
        link: None,
        sizes,
        extent: 0,
        depth: 0,
    };
    // The page background comes from html, or from body (CSS 2.1,
    // section 14.2), even when the page leaves those tags out.
    let html_el = doc.nodes[ROOT].children.iter().copied().find(|&c| doc.nodes[c].is("html"));
    let hs = html_el.map(|h| styler.compute(doc, h, &root));
    if let Some(bg) = hs.as_ref().and_then(|s| s.background) {
        l.page.background = bg;
    } else if let Some(&b) = doc.elements_named("body").first() {
        let parent = hs.unwrap_or_else(|| root.clone());
        if let Some(bg) = styler.compute(doc, b, &parent).background {
            l.page.background = bg;
        }
    }
    l.children(ROOT, &root);
    l.flush(false);
    l.settle();
    l.page.height = l.y;
    // The body's background fills the whole page: drop its own rectangle.
    let bg = l.page.background;
    l.page
        .items
        .retain(|i| !matches!(i, Item::Rect { w, color, .. } if *color == bg && *w >= width - 16));
    // Hidden text (visibility: hidden) was given the colour u32::MAX.
    l.page.items.retain(|i| !matches!(i, Item::Text { color: u32::MAX, .. }));
    l.page
}

/// The style sheets a page uses, in document order.
pub enum StyleSource {
    /// The text of a `<style>` element.
    Inline(String),
    /// The `href` of a `<link rel="stylesheet">`.
    External(String),
}

/// Lists the style sheets of `doc` (those whose `media` matches a screen
/// `width` pixels wide).
pub fn style_sources(doc: &Document, width: i32) -> Vec<StyleSource> {
    let mut out = Vec::new();
    for n in doc.descendants(ROOT) {
        let Some(e) = doc.element(n) else { continue };
        if e.attr("media").is_some_and(|m| !crate::css::media_matches(m, width)) {
            continue;
        }
        match e.name.as_str() {
            "style" => out.push(StyleSource::Inline(doc.text_of(n))),
            "link" => {
                let rel = e.attr("rel").unwrap_or("").to_ascii_lowercase();
                if rel.split_ascii_whitespace().any(|r| r == "stylesheet")
                    && !rel.contains("alternate")
                    && let Some(h) = e.attr("href")
                {
                    out.push(StyleSource::External(String::from(h)));
                }
            }
            _ => {}
        }
    }
    out
}

/// The `src` of the page's pictures in document order, each one once.
pub fn image_sources(doc: &Document) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for n in doc.elements_named("img") {
        if let Some(src) = doc.element(n).and_then(|e| e.attr("src")).map(str::trim)
            && !src.is_empty()
            && !out.iter().any(|o| o == src)
        {
            out.push(String::from(src));
        }
    }
    out
}

/// The `href` of the page's `<base>` element, if any.
pub fn base_href(doc: &Document) -> Option<String> {
    doc.elements_named("base")
        .into_iter()
        .find_map(|b| doc.element(b)?.attr("href").map(String::from))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{css, html};

    /// Every character is `size / 2` pixels wide; lines are `size * 5/4`.
    struct Fixed;

    impl Metrics for Fixed {
        fn width(&self, f: FontKey, t: &str) -> i32 {
            t.chars().count() as i32 * f.size as i32 / 2
        }
        fn ascent(&self, f: FontKey) -> i32 {
            f.size as i32
        }
        fn line_height(&self, f: FontKey) -> i32 {
            f.size as i32 * 5 / 4
        }
    }

    fn page(src: &str, sheet: &str, width: i32) -> Page {
        let doc = html::parse(src);
        let styler = Styler::new(alloc::vec![css::parse(sheet, width)], width);
        layout(&doc, &styler, width, &Fixed)
    }

    fn texts(p: &Page) -> Vec<(i32, i32, String)> {
        p.items
            .iter()
            .filter_map(|i| match i {
                Item::Text { x, y, text, .. } => Some((*x, *y, text.clone())),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn wraps_and_collapses() {
        // 16 px font: 8 px per character; 80 px fit 10 characters.
        let p = page("<p>aaa   bbb\n ccc dddd</p>", "body { margin: 0 } p { margin: 0 }", 80);
        assert_eq!(
            texts(&p),
            alloc::vec![(0, 16, String::from("aaa bbb")), (0, 36, String::from("ccc dddd"))]
        );
        assert_eq!(p.height, 40);
    }

    #[test]
    fn margins_collapse() {
        let p = page("<p>a</p><p>b</p>", "body { margin: 0 } p { margin: 10px 0 }", 200);
        let t = texts(&p);
        assert_eq!(t[0].1, 10 + 16);
        // 10 + 20 (line) + 10 (collapsed margin) + 16 (ascent).
        assert_eq!(t[1].1, 56);
        assert_eq!(p.height, 10 + 20 + 10 + 20 + 10);
    }

    #[test]
    fn heights_and_border_box() {
        // A set height wins over the content's; min-height grows a short
        // box; max-height shrinks a tall one; percentages are auto.
        let p = page(
            "<div id=a>a</div><div id=b>b</div><div id=c>c<br>c<br>c</div><div id=d>d</div><p>e</p>",
            "body, p { margin: 0 } #a { height: 100px } #b { min-height: 50px } \
             #c { max-height: 30px } #d { height: 50% }",
            200,
        );
        let t = texts(&p);
        assert_eq!(t[0].1, 16);
        assert_eq!(t[1].1, 100 + 16);
        assert_eq!(t[2].1, 150 + 16);
        // d starts 30 px after c's top.
        let d = t.iter().find(|x| x.2 == "d").unwrap();
        assert_eq!(d.1, 180 + 16);
        let e = t.iter().find(|x| x.2 == "e").unwrap();
        assert_eq!(e.1, 200 + 16);
        // border-box: 100 px wide and high including 10 px padding.
        let p = page(
            "<div>x</div>",
            "body { margin: 0 } div { box-sizing: border-box; width: 100px; height: 100px; \
             padding: 10px; background: #123456 }",
            400,
        );
        let r = p.items.iter().find_map(|i| match i {
            Item::Rect { w, h, color: 0x123456, .. } => Some((*w, *h)),
            _ => None,
        });
        assert_eq!(r, Some((100, 100)));
        assert_eq!(p.height, 100);
    }

    #[test]
    fn links_and_anchors() {
        let p = page(
            "<p id=top>go <a href='/x'>there now</a> ok</p>",
            "body { margin: 0 } p { margin: 0 }",
            400,
        );
        assert_eq!(p.links, alloc::vec![String::from("/x")]);
        assert_eq!(p.link_at(30, 5), Some("/x"));
        assert_eq!(p.link_at(5, 5), None);
        assert_eq!(p.anchor("top"), Some(0));
        let underlined = p.items.iter().any(
            |i| matches!(i, Item::Text { underline: true, text, .. } if text.starts_with("there")),
        );
        assert!(underlined);
    }

    #[test]
    fn lists_headings_and_pre() {
        let p = page(
            "<h1>T</h1><ol><li>one<li>two</ol><pre>a  b\n\nc</pre><script>x()</script>",
            "",
            600,
        );
        let t: Vec<String> = texts(&p).into_iter().map(|x| x.2).collect();
        assert_eq!(t, ["T", "1.", "one", "2.", "two", "a  b", "c"]);
        let h1 = p.items.iter().find_map(|i| match i {
            Item::Text { font, text, .. } if text == "T" => Some(*font),
            _ => None,
        });
        assert_eq!(h1, Some(FontKey { size: 32, bold: true, mono: false }));
    }

    #[test]
    fn centred_and_backgrounds() {
        let p = page(
            "<div class=box>hi</div>",
            "body { margin: 0 } .box { max-width: 100px; margin: 0 auto; background: #eee; padding: 4px; text-align: center }",
            400,
        );
        // Box: 108 px wide at (400 - 108) / 2 = 146; text centred in it.
        assert!(p.items.contains(&Item::Rect { x: 146, y: 0, w: 108, h: 28, color: 0xeeeeee }));
        let t = texts(&p);
        assert_eq!(t[0].0, 146 + 4 + (100 - 16) / 2);
    }

    #[test]
    fn table_cells_share_a_line() {
        let p = page("<table><tr><td>a<td>b</table>", "body { margin: 0 } td { padding: 0 }", 400);
        let t = texts(&p);
        assert_eq!(t.len(), 2);
        assert_eq!(t[0].1, t[1].1);
        assert!(t[1].0 > t[0].0);
    }

    fn find(p: &Page, text: &str) -> (i32, i32) {
        texts(p)
            .into_iter()
            .find(|t| t.2 == text)
            .map(|t| (t.0, t.1))
            .unwrap_or_else(|| panic!("{text:?} not in {:?}", texts(p)))
    }

    #[test]
    fn table_columns() {
        let css = "body { margin: 0 } td { padding: 0 } table { border-spacing: 0 }";
        let src = "<table><tr><td>aa<td>bbbb cc<tr><td>x<td>y</table>";
        // Wide enough: every column gets its largest width.
        let p = page(src, css, 400);
        assert_eq!(find(&p, "aa"), (0, 16));
        assert_eq!(find(&p, "bbbb cc").0, 16);
        assert_eq!(find(&p, "x"), (0, 36));
        assert_eq!(find(&p, "y"), (16, 36));
        // Narrow: the columns get their smallest widths, the second cell
        // wraps and the first is centred vertically in the taller row.
        let p = page(src, css, 40);
        assert_eq!(find(&p, "bbbb"), (16, 16));
        assert_eq!(find(&p, "cc"), (16, 36));
        assert_eq!(find(&p, "aa"), (0, 26));
        assert_eq!(p.height, 60);
        // A cell spanning two columns widens both.
        let p = page("<table><tr><td colspan=2>wide heading text<tr><td>a<td>b</table>", css, 400);
        assert_eq!(find(&p, "b").0, 69);
        // In a wide table a column of a set width keeps it.
        let p = page(
            "<table style='width: 400px'><tr><td>a<td style='width: 100px'>b</table>",
            css,
            600,
        );
        assert_eq!(find(&p, "b").0, 300);
        // A border attribute frames the table and each cell.
        let p = page("<table border=1><tr><td>a<td>b</table>", css, 400);
        let frames = p.items.iter().filter(|i| matches!(i, Item::Frame { .. })).count();
        assert_eq!(frames, 2);
    }

    #[test]
    fn flex_rows() {
        let css = "body { margin: 0 } .f { display: flex }";
        let p = page(
            "<div class=f><div>ab</div><div style='flex: 1'>c</div><div>de</div></div>",
            css,
            200,
        );
        assert_eq!([find(&p, "ab").0, find(&p, "c").0, find(&p, "de").0], [0, 16, 184]);
        let p = page(
            "<div class=f style='justify-content: space-between'><b>ab</b> <i>cd</i> <u>ef</u></div>",
            css,
            200,
        );
        assert_eq!([find(&p, "ab").0, find(&p, "cd").0, find(&p, "ef").0], [0, 92, 184]);
        let p = page("<div class=f style='justify-content: center'><p>ab</p></div>", css, 200);
        assert_eq!(find(&p, "ab").0, 92);
        // Wrapping with gaps.
        let p = page(
            "<div class=f style='flex-wrap: wrap; gap: 4px'><p style='width: 100px; margin: 0'>a</p>\
             <p style='width: 100px; margin: 0'>b</p><p style='width: 100px; margin: 0'>c</p></div>",
            css,
            250,
        );
        assert_eq!(find(&p, "a"), (0, 16));
        assert_eq!(find(&p, "b"), (104, 16));
        assert_eq!(find(&p, "c"), (0, 16 + 24));
        // Cross-axis centring: margin boxes of 72 and 52 px, so "c" moves
        // down 10 px below its 16 px margin.
        let p =
            page("<div class=f style='align-items: center'><p>a<br>b</p><p>c</p></div>", css, 200);
        assert_eq!(find(&p, "c").1, 16 + 16 + 10);
        // A column with centred items.
        let p = page(
            "<div class=f style='flex-direction: column; align-items: center'><div>abcd</div></div>",
            css,
            200,
        );
        assert_eq!(find(&p, "abcd").0, 84);
    }

    #[test]
    fn floats_side_by_side() {
        let p = page(
            "<div style='float: left; width: 50px'>L</div> <div style='float: right; width: 50px'>R</div><p>after</p>",
            "body { margin: 0 } p { margin: 0 }",
            300,
        );
        assert_eq!(find(&p, "L"), (0, 16));
        assert_eq!(find(&p, "R"), (250, 16));
        assert_eq!(find(&p, "after"), (0, 36));
    }

    #[test]
    fn page_background_and_sources() {
        let src = "<html><head><style>body{background:#123456}</style><link rel=stylesheet href=a.css>\
                   <link rel=stylesheet media=print href=p.css><base href='https://x.org/'></head><body>x</body></html>";
        let doc = html::parse(src);
        let sources = style_sources(&doc, 800);
        assert_eq!(sources.len(), 2);
        assert!(matches!(&sources[1], StyleSource::External(h) if h == "a.css"));
        assert_eq!(base_href(&doc).as_deref(), Some("https://x.org/"));
        // The browser passes the <style> text as a sheet.
        let p = page(src, "body{background:#123456}", 800);
        assert_eq!(p.background, 0x123456);
        let p = page("<body style='background: #fef3c7'><p>x</p>", "", 800);
        assert_eq!(p.background, 0xfef3c7);
        assert!(!p.items.iter().any(|i| matches!(i, Item::Rect { .. })));
    }

    #[test]
    fn images() {
        let src = "<p>ab <img src=a.png> cd <a href=/x><img src=b.png width=40></a>\
                   <img src=gone.png width=10 height=10><img src=gone.png alt=missing></p>\
                   <img src=a.png style='display: block'><img src=wide.png><img src=a.png height=5>";
        let doc = html::parse(src);
        assert_eq!(image_sources(&doc), ["a.png", "b.png", "gone.png", "wide.png"]);
        let styler =
            Styler::new(alloc::vec![css::parse("body { margin: 0 } p { margin: 0 }", 200)], 200);
        let sizes = |s: &str| match s {
            "a.png" => Some((30, 20)),
            "b.png" => Some((80, 60)),
            "wide.png" => Some((400, 100)),
            _ => None,
        };
        let p = layout_with_images(&doc, &styler, 200, &Fixed, &sizes);
        assert_eq!(p.images, ["a.png", "b.png", "wide.png"]);
        let pics: Vec<(i32, i32, i32, i32, u32)> = p
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Image { x, y, w, h, image } => Some((*x, *y, *w, *h, *image)),
                _ => None,
            })
            .collect();
        // First line: "ab " (24 px), a.png 30x20, " cd " , b.png scaled to
        // 40x30, a 10x10 frame, then the alternative text. The tallest
        // picture (30) sets the baseline; the text needs 4 px below it.
        assert_eq!(pics[0], (24, 10, 30, 20, 0));
        assert_eq!(pics[1], (24 + 30 + 8 + 24, 0, 40, 30, 1));
        assert!(p.items.contains(&Item::Frame { x: 126, y: 20, w: 10, h: 10, color: 0xb4b4b4 }));
        assert_eq!(p.link_at(90, 5), Some("/x"));
        assert_eq!(p.link_at(30, 15), None);
        let t = texts(&p);
        assert_eq!(t[0], (0, 30, String::from("ab ")));
        assert!(t.iter().any(|x| x.2 == "missing"));
        // Then a.png as a block on a line of its own, wide.png reduced to
        // the page width, and a.png 5 px high with its proportions.
        assert_eq!(pics[2], (0, 34, 30, 20, 0));
        assert_eq!(pics[3], (0, 58, 200, 50, 2));
        assert_eq!((pics[4].2, pics[4].3), (7, 5));
        // Without loaded pictures only the sized one keeps its place.
        let p = layout(&doc, &styler, 200, &Fixed);
        assert!(p.images.is_empty());
        assert!(!p.items.iter().any(|i| matches!(i, Item::Image { .. })));
        assert!(p.items.iter().any(|i| matches!(i, Item::Frame { w: 10, h: 10, .. })));
    }

    #[test]
    fn form_controls() {
        let p = page(
            "<form><input name=q value=ciao><input type=checkbox checked><input type=hidden name=h>\
             <select><option>uno<option selected>due</select><input type=submit disabled></form>",
            "body { margin: 0 }",
            800,
        );
        // Text field, checkbox, select; the disabled button is drawn but
        // cannot be used.
        assert_eq!(p.controls.len(), 3);
        let q = p.controls[0];
        assert_eq!(p.control_at(q.x + 2, q.y + 2), Some(q));
        assert_eq!(p.control_area(q.node as usize), Some(q));
        let cb = p.controls[1];
        assert!(p.items.contains(&Item::Rect {
            x: cb.x + 3,
            y: cb.y + 3,
            w: cb.w - 6,
            h: cb.h - 6,
            color: 0x2563eb
        }));
        let t: Vec<String> = texts(&p).into_iter().map(|x| x.2).collect();
        assert!(t.iter().any(|x| x == "ciao"));
        assert!(t.iter().any(|x| x.starts_with("due")));
    }

    #[test]
    fn long_words_are_cut() {
        let p = page("<p>abcdefghijklmnopqrstuvwxyz</p>", "body { margin: 0 } p { margin: 0 }", 80);
        let t: Vec<String> = texts(&p).into_iter().map(|x| x.2).collect();
        assert_eq!(t, ["abcdefghij", "klmnopqrst", "uvwxyz"]);
    }
}
