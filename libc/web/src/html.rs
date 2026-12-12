//! HTML parsing: a tokenizer and a tree builder written from the WHATWG
//! HTML standard, simplified. The tree builder keeps the rules that matter
//! for real pages: void elements, raw text elements (`script`, `style`,
//! `title`, `textarea`), implied end tags (`p`, `li`, `dt`/`dd`, table
//! rows and cells, `option`, headings), end tags that close everything
//! opened after their element, and stray end tags ignored. Malformed input
//! never fails: it only builds a different tree.

use crate::entity;
use alloc::string::String;
use alloc::vec::Vec;

/// Node 0 of every document.
pub const ROOT: usize = 0;
/// Deepest nesting kept; deeper elements become children of the last one.
const MAX_DEPTH: usize = 200;
/// Most nodes in a document; the rest of the page is dropped.
const MAX_NODES: usize = 400_000;

#[derive(Debug)]
pub struct Element {
    /// Lower case.
    pub name: String,
    /// Names in lower case, values with references decoded.
    pub attrs: Vec<(String, String)>,
}

impl Element {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }

    /// Sets an attribute (a form control's state, changed by the user).
    pub fn set_attr(&mut self, name: &str, value: &str) {
        match self.attrs.iter_mut().find(|(n, _)| n == name) {
            Some((_, v)) => *v = String::from(value),
            None => self.attrs.push((String::from(name), String::from(value))),
        }
    }

    pub fn remove_attr(&mut self, name: &str) {
        self.attrs.retain(|(n, _)| n != name);
    }

    pub fn id(&self) -> Option<&str> {
        self.attr("id")
    }

    pub fn has_class(&self, class: &str) -> bool {
        self.attr("class").is_some_and(|c| c.split_ascii_whitespace().any(|x| x == class))
    }
}

#[derive(Debug)]
pub enum Kind {
    Document,
    Element(Element),
    Text(String),
}

#[derive(Debug)]
pub struct Node {
    pub parent: usize,
    pub children: Vec<usize>,
    pub kind: Kind,
}

impl Node {
    pub fn element(&self) -> Option<&Element> {
        match &self.kind {
            Kind::Element(e) => Some(e),
            _ => None,
        }
    }

    pub fn is(&self, name: &str) -> bool {
        self.element().is_some_and(|e| e.name == name)
    }
}

pub struct Document {
    pub nodes: Vec<Node>,
}

impl Document {
    pub fn element(&self, n: usize) -> Option<&Element> {
        self.nodes[n].element()
    }

    pub fn element_mut(&mut self, n: usize) -> Option<&mut Element> {
        match &mut self.nodes.get_mut(n)?.kind {
            Kind::Element(e) => Some(e),
            _ => None,
        }
    }

    /// The nearest ancestor of `n` (or `n` itself) named `name`.
    pub fn ancestor_named(&self, mut n: usize, name: &str) -> Option<usize> {
        loop {
            if self.nodes[n].is(name) {
                return Some(n);
            }
            if n == ROOT {
                return None;
            }
            n = self.nodes[n].parent;
        }
    }

    /// Every node below `n` in document order (not `n` itself).
    pub fn descendants(&self, n: usize) -> Vec<usize> {
        let mut out = Vec::new();
        let mut stack: Vec<usize> = self.nodes[n].children.iter().rev().copied().collect();
        while let Some(i) = stack.pop() {
            out.push(i);
            stack.extend(self.nodes[i].children.iter().rev());
        }
        out
    }

    /// The elements named `name`, in document order.
    pub fn elements_named(&self, name: &str) -> Vec<usize> {
        self.descendants(ROOT).into_iter().filter(|&i| self.nodes[i].is(name)).collect()
    }

    /// The text inside `n`, concatenated.
    pub fn text_of(&self, n: usize) -> String {
        let mut s = String::new();
        for i in self.descendants(n) {
            if let Kind::Text(t) = &self.nodes[i].kind {
                s.push_str(t);
            }
        }
        s
    }

    /// The page title with its white space collapsed.
    pub fn title(&self) -> String {
        let Some(&t) = self.elements_named("title").first() else { return String::new() };
        let text = self.text_of(t);
        let mut out = String::new();
        for w in text.split_whitespace() {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(w);
        }
        out
    }
}

// ---- tokenizer ------------------------------------------------------------

#[derive(Debug, PartialEq)]
enum Token {
    Start { name: String, attrs: Vec<(String, String)>, self_closing: bool },
    End(String),
    Text(String),
}

fn is_void(name: &str) -> bool {
    matches!(
        name,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "source"
            | "track"
            | "wbr"
            | "param"
            | "keygen"
            | "basefont"
            | "frame"
    )
}

fn is_raw_text(name: &str) -> bool {
    matches!(name, "script" | "style" | "title" | "textarea" | "xmp" | "iframe" | "noembed")
}

struct Tokenizer<'a> {
    s: &'a str,
    at: usize,
    /// After a raw text start tag: the text up to its end tag comes next.
    raw: Option<String>,
}

fn find_ci(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    (0..=hay.len() - needle.len()).find(|&i| hay[i..i + needle.len()].eq_ignore_ascii_case(needle))
}

impl<'a> Tokenizer<'a> {
    fn next(&mut self) -> Option<Token> {
        let b = self.s.as_bytes();
        if let Some(name) = self.raw.take() {
            let mut close = String::from("</");
            close.push_str(&name);
            let rest = &b[self.at..];
            let end = find_ci(rest, close.as_bytes()).unwrap_or(rest.len());
            let text = &self.s[self.at..self.at + end];
            self.at += end;
            let text = if matches!(name.as_str(), "title" | "textarea") {
                entity::decode(text)
            } else {
                String::from(text)
            };
            if !text.is_empty() {
                return Some(Token::Text(text));
            }
        }
        loop {
            if self.at >= b.len() {
                return None;
            }
            if b[self.at] != b'<' {
                let end =
                    b[self.at..].iter().position(|&c| c == b'<').map_or(b.len(), |i| self.at + i);
                // A '<' that does not start markup is text: look further.
                let mut end = end;
                while end < b.len() && !self.starts_markup(end) {
                    end = b[end + 1..]
                        .iter()
                        .position(|&c| c == b'<')
                        .map_or(b.len(), |i| end + 1 + i);
                }
                let text = entity::decode(&self.s[self.at..end]);
                self.at = end;
                return Some(Token::Text(text));
            }
            if !self.starts_markup(self.at) {
                // A lone '<' as text.
                let end = b[self.at + 1..]
                    .iter()
                    .position(|&c| c == b'<')
                    .map_or(b.len(), |i| self.at + 1 + i);
                let text = entity::decode(&self.s[self.at..end]);
                self.at = end;
                return Some(Token::Text(text));
            }
            let rest = &b[self.at..];
            if rest.starts_with(b"<!--") {
                let end = find_ci(&rest[4..], b"-->").map_or(b.len(), |i| self.at + 4 + i + 3);
                self.at = end.min(b.len());
                continue;
            }
            if rest.starts_with(b"<!") || rest.starts_with(b"<?") {
                let end = rest.iter().position(|&c| c == b'>').map_or(b.len(), |i| self.at + i + 1);
                self.at = end;
                continue;
            }
            if rest.starts_with(b"</") {
                self.at += 2;
                let name = self.name();
                // Skip anything up to '>'.
                let end = b[self.at..]
                    .iter()
                    .position(|&c| c == b'>')
                    .map_or(b.len(), |i| self.at + i + 1);
                self.at = end;
                return Some(Token::End(name));
            }
            self.at += 1;
            let name = self.name();
            let (attrs, self_closing) = self.attributes();
            if is_raw_text(&name) && !self_closing {
                self.raw = Some(name.clone());
            }
            return Some(Token::Start { name, attrs, self_closing });
        }
    }

    /// '<' at `i` followed by a letter, '/', '!' or '?'.
    fn starts_markup(&self, i: usize) -> bool {
        let b = self.s.as_bytes();
        match b.get(i + 1) {
            Some(c) if c.is_ascii_alphabetic() || *c == b'!' || *c == b'?' => true,
            Some(b'/') => b.get(i + 2).is_some_and(|c| c.is_ascii_alphabetic()),
            _ => false,
        }
    }

    fn name(&mut self) -> String {
        let b = self.s.as_bytes();
        let start = self.at;
        while self.at < b.len()
            && !b[self.at].is_ascii_whitespace()
            && !matches!(b[self.at], b'/' | b'>')
        {
            self.at += 1;
        }
        self.s[start..self.at].to_ascii_lowercase()
    }

    fn skip_space(&mut self) {
        let b = self.s.as_bytes();
        while self.at < b.len() && b[self.at].is_ascii_whitespace() {
            self.at += 1;
        }
    }

    fn attributes(&mut self) -> (Vec<(String, String)>, bool) {
        let b = self.s.as_bytes();
        let mut attrs: Vec<(String, String)> = Vec::new();
        let mut self_closing = false;
        loop {
            self.skip_space();
            if self.at >= b.len() {
                return (attrs, self_closing);
            }
            match b[self.at] {
                b'>' => {
                    self.at += 1;
                    return (attrs, self_closing);
                }
                b'/' => {
                    self.at += 1;
                    self_closing = b.get(self.at) == Some(&b'>');
                    continue;
                }
                _ => {}
            }
            self_closing = false;
            let start = self.at;
            self.at += 1;
            while self.at < b.len()
                && !b[self.at].is_ascii_whitespace()
                && !matches!(b[self.at], b'/' | b'>' | b'=')
            {
                self.at += 1;
            }
            let name = self.s[start..self.at].to_ascii_lowercase();
            self.skip_space();
            let mut value = String::new();
            if b.get(self.at) == Some(&b'=') {
                self.at += 1;
                self.skip_space();
                match b.get(self.at) {
                    Some(&q @ (b'"' | b'\'')) => {
                        let vstart = self.at + 1;
                        let end = b[vstart..]
                            .iter()
                            .position(|&c| c == q)
                            .map_or(b.len(), |i| vstart + i);
                        value = entity::decode(&self.s[vstart..end]);
                        self.at = (end + 1).min(b.len());
                    }
                    _ => {
                        let vstart = self.at;
                        while self.at < b.len()
                            && !b[self.at].is_ascii_whitespace()
                            && b[self.at] != b'>'
                        {
                            self.at += 1;
                        }
                        value = entity::decode(&self.s[vstart..self.at]);
                    }
                }
            }
            if !attrs.iter().any(|(n, _)| *n == name) {
                attrs.push((name, value));
            }
        }
    }
}

// ---- tree builder ---------------------------------------------------------

/// Elements that close an open `p` when they start.
fn closes_p(name: &str) -> bool {
    matches!(
        name,
        "address"
            | "article"
            | "aside"
            | "blockquote"
            | "center"
            | "details"
            | "dialog"
            | "dir"
            | "div"
            | "dl"
            | "fieldset"
            | "figcaption"
            | "figure"
            | "footer"
            | "form"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "header"
            | "hgroup"
            | "hr"
            | "main"
            | "menu"
            | "nav"
            | "ol"
            | "p"
            | "pre"
            | "section"
            | "summary"
            | "table"
            | "ul"
            | "li"
            | "dd"
            | "dt"
            | "listing"
            | "plaintext"
    )
}

fn is_heading(name: &str) -> bool {
    matches!(name, "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
}

/// Elements that stop the search for an element "in scope".
fn scope_boundary(name: &str) -> bool {
    matches!(
        name,
        "html"
            | "table"
            | "td"
            | "th"
            | "caption"
            | "marquee"
            | "object"
            | "applet"
            | "template"
            | "button"
    )
}

struct Builder {
    doc: Document,
    stack: Vec<usize>,
}

impl Builder {
    fn current(&self) -> usize {
        *self.stack.last().unwrap_or(&ROOT)
    }

    fn name_of(&self, n: usize) -> &str {
        self.doc.nodes[n].element().map_or("", |e| e.name.as_str())
    }

    fn add(&mut self, kind: Kind) -> Option<usize> {
        if self.doc.nodes.len() >= MAX_NODES {
            return None;
        }
        let parent = self.current();
        let id = self.doc.nodes.len();
        self.doc.nodes.push(Node { parent, children: Vec::new(), kind });
        self.doc.nodes[parent].children.push(id);
        Some(id)
    }

    /// Position in the stack of an open `name`, searching down to a scope
    /// boundary (and also stopping at the extra `stop` names).
    fn in_scope(&self, name: &str, stop: &[&str]) -> Option<usize> {
        for (i, &n) in self.stack.iter().enumerate().rev() {
            let el = self.name_of(n);
            if el == name {
                return Some(i);
            }
            if scope_boundary(el) || stop.contains(&el) {
                return None;
            }
        }
        None
    }

    fn close_to(&mut self, depth: usize) {
        self.stack.truncate(depth);
    }

    fn close_if_open(&mut self, name: &str, stop: &[&str]) {
        if let Some(i) = self.in_scope(name, stop) {
            self.close_to(i);
        }
    }

    fn start(&mut self, name: String, attrs: Vec<(String, String)>, self_closing: bool) {
        let n = name.as_str();
        if closes_p(n) {
            self.close_if_open("p", &[]);
        }
        match n {
            "li" => self.close_if_open("li", &["ul", "ol"]),
            "dt" | "dd" => {
                self.close_if_open("dt", &["dl"]);
                self.close_if_open("dd", &["dl"]);
            }
            "tr" => {
                self.close_if_open("td", &["table"]);
                self.close_if_open("th", &["table"]);
                self.close_if_open("tr", &["table", "tbody", "thead", "tfoot"]);
            }
            "td" | "th" => {
                self.close_if_open("td", &["tr", "table"]);
                self.close_if_open("th", &["tr", "table"]);
            }
            "tbody" | "thead" | "tfoot" => {
                for t in ["td", "th", "tr", "tbody", "thead", "tfoot"] {
                    self.close_if_open(t, &["table"]);
                }
            }
            "option" | "optgroup" => self.close_if_open("option", &["select"]),
            "a" => self.close_if_open("a", &[]),
            "body" | "html" | "head"
                // Already implied: keep the attributes of a late one out.
                if self.doc.nodes.iter().any(|x| x.is(n)) => {
                    return;
                }
            _ => {}
        }
        if is_heading(n) && is_heading(self.name_of(self.current())) {
            self.stack.pop();
        }
        let void = is_void(n);
        let Some(id) = self.add(Kind::Element(Element { name, attrs })) else { return };
        if !void && !self_closing && self.stack.len() < MAX_DEPTH {
            self.stack.push(id);
        }
    }

    fn end(&mut self, name: &str) {
        match name {
            "br" => {
                self.start(String::from("br"), Vec::new(), false);
                return;
            }
            "p" if self.in_scope("p", &[]).is_none() => {
                // "</p>" without a "<p>" makes an empty paragraph.
                self.start(String::from("p"), Vec::new(), false);
            }
            "body" | "html" => return,
            _ => {}
        }
        let stop: &[&str] = match name {
            "li" => &["ul", "ol"],
            "td" | "th" | "tr" => &["table"],
            _ => &[],
        };
        let found = if is_heading(name) {
            ["h1", "h2", "h3", "h4", "h5", "h6"].iter().filter_map(|h| self.in_scope(h, stop)).max()
        } else if matches!(
            name,
            "table" | "td" | "th" | "caption" | "button" | "object" | "template"
        ) {
            self.stack.iter().rposition(|&n| self.name_of(n) == name)
        } else {
            self.in_scope(name, stop)
        };
        if let Some(i) = found {
            self.close_to(i);
        }
    }

    fn text(&mut self, text: String) {
        let cur = self.current();
        if let Some(&last) = self.doc.nodes[cur].children.last()
            && let Kind::Text(t) = &mut self.doc.nodes[last].kind
        {
            t.push_str(&text);
            return;
        }
        self.add(Kind::Text(text));
    }
}

/// Parses a document.
pub fn parse(source: &str) -> Document {
    let mut b = Builder {
        doc: Document {
            nodes: alloc::vec![Node { parent: ROOT, children: Vec::new(), kind: Kind::Document }],
        },
        stack: Vec::new(),
    };
    let mut t = Tokenizer { s: source, at: 0, raw: None };
    while let Some(tok) = t.next() {
        match tok {
            Token::Start { name, attrs, self_closing } => b.start(name, attrs, self_closing),
            Token::End(name) => b.end(&name),
            Token::Text(text) => b.text(text),
        }
    }
    b.doc
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;
    use alloc::string::ToString;

    /// The tree as nested `name(children)` and quoted text.
    fn dump(d: &Document, n: usize) -> String {
        let mut s = String::new();
        for &c in &d.nodes[n].children {
            match &d.nodes[c].kind {
                Kind::Element(e) => {
                    s.push_str(&e.name);
                    if !d.nodes[c].children.is_empty() {
                        s.push('(');
                        s.push_str(&dump(d, c));
                        s.push(')');
                    }
                    s.push(' ');
                }
                Kind::Text(t) => s.push_str(&format!("{:?} ", t)),
                Kind::Document => {}
            }
        }
        s.trim_end().to_string()
    }

    fn tree(src: &str) -> String {
        dump(&parse(src), ROOT)
    }

    #[test]
    fn basic() {
        assert_eq!(tree("<p>Hi <b>there</b></p>"), "p(\"Hi \" b(\"there\"))");
        assert_eq!(tree("<!DOCTYPE html><!-- c --><P CLASS=x>a"), "p(\"a\")");
        let d = parse("<a href='/x?a=1&amp;b=2' Title=\"T\" hidden>l</a>");
        let a = d.element(1).unwrap();
        assert_eq!(a.attr("href"), Some("/x?a=1&b=2"));
        assert_eq!(a.attr("title"), Some("T"));
        assert_eq!(a.attr("hidden"), Some(""));
    }

    #[test]
    fn implied_ends() {
        assert_eq!(tree("<p>a<p>b"), "p(\"a\") p(\"b\")");
        assert_eq!(tree("<p>a<div>b</div>"), "p(\"a\") div(\"b\")");
        assert_eq!(
            tree("<ul><li>a<li>b<ul><li>c</ul><li>d</ul>"),
            "ul(li(\"a\") li(\"b\" ul(li(\"c\"))) li(\"d\"))"
        );
        assert_eq!(
            tree("<table><tr><td>1<td>2<tr><td>3</table>x"),
            "table(tr(td(\"1\") td(\"2\")) tr(td(\"3\"))) \"x\""
        );
        assert_eq!(tree("<dl><dt>a<dd>b<dt>c</dl>"), "dl(dt(\"a\") dd(\"b\") dt(\"c\"))");
        assert_eq!(tree("<h1>a<h2>b"), "h1(\"a\") h2(\"b\")");
        assert_eq!(tree("<a href=1>x<a href=2>y"), "a(\"x\") a(\"y\")");
    }

    #[test]
    fn void_and_stray() {
        assert_eq!(tree("a<br>b<img src=x>c</br>d"), "\"a\" br \"b\" img \"c\" br \"d\"");
        assert_eq!(tree("<div>a</span>b</div>c"), "div(\"ab\") \"c\"");
        assert_eq!(tree("<div><span>a</div>b"), "div(span(\"a\")) \"b\"");
        assert_eq!(tree("x</p>y"), "\"x\" p \"y\"");
        assert_eq!(tree("<svg><path/><circle /></svg>"), "svg(path circle)");
    }

    #[test]
    fn raw_text() {
        let d = parse(
            "<script>if (a<b) { x = '</p>'; }</script><style>p>b{}</style><title>A &amp; B</title>",
        );
        assert_eq!(d.text_of(1), "if (a<b) { x = '</p>'; }");
        assert_eq!(d.text_of(3), "p>b{}");
        assert_eq!(d.title(), "A & B");
        assert_eq!(tree("1 < 2 and 3<4 <<b>x</b>"), "\"1 < 2 and 3<4 <\" b(\"x\")");
    }

    #[test]
    fn title_and_text() {
        let d = parse(
            "<html><head><title>\n  Hello   world </title></head><body><p>x</p></body></html>",
        );
        assert_eq!(d.title(), "Hello world");
        assert_eq!(d.elements_named("p").len(), 1);
    }

    #[test]
    fn deep_nesting_is_bounded() {
        let src = "<div>".repeat(5000) + "x";
        let d = parse(&src);
        assert!(d.nodes.len() > 5000);
    }
}
