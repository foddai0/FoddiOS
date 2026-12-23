//! A subset of CSS (written from CSS 2.1 and Selectors level 3): style
//! sheets with rules, `@media` blocks evaluated against the window width,
//! and selectors made of type, `*`, `.class`, `#id`, `[attr]` and
//! `[attr=value]` parts joined by descendant (" ") and child (">")
//! combinators. Selectors with anything else (pseudo-classes, sibling
//! combinators...) never match, so rules meant for states the browser does
//! not have (`:hover`) do not apply. Declarations are kept as text and
//! read by [`crate::style`].

use crate::html::{Document, ROOT};
use alloc::string::{String, ToString};
use alloc::vec::Vec;

#[derive(Debug, Clone)]
pub struct Decl {
    /// Lower case.
    pub name: String,
    pub value: String,
    pub important: bool,
}

#[derive(Debug, Clone, Default)]
struct Compound {
    tag: Option<String>,
    id: Option<String>,
    classes: Vec<String>,
    /// `[name]` (None) or `[name=value]`.
    attrs: Vec<(String, Option<String>)>,
    /// Has a part we do not support: never matches.
    never: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Combinator {
    Descendant,
    Child,
}

#[derive(Debug, Clone)]
pub struct Selector {
    /// The rightmost compound first, each with the combinator that joins
    /// it to the next one on its left.
    parts: Vec<(Compound, Combinator)>,
    pub specificity: u32,
}

#[derive(Debug, Clone)]
pub struct Rule {
    pub selectors: Vec<Selector>,
    pub decls: Vec<Decl>,
}

#[derive(Debug, Default)]
pub struct Sheet {
    pub rules: Vec<Rule>,
}

/// Removes `/* comments */`.
fn strip_comments(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find("/*") {
        out.push_str(&rest[..i]);
        match rest[i + 2..].find("*/") {
            Some(j) => rest = &rest[i + 2 + j + 2..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

/// The index just after the block that starts at `open` (a '{'), skipping
/// nested blocks and strings.
fn block_end(b: &[u8], open: usize) -> usize {
    let mut depth = 0;
    let mut i = open;
    let mut quote = 0u8;
    while i < b.len() {
        let c = b[i];
        if quote != 0 {
            if c == b'\\' {
                i += 1;
            } else if c == quote {
                quote = 0;
            }
        } else {
            match c {
                b'"' | b'\'' => quote = c,
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        return i + 1;
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    b.len()
}

/// Splits at `sep` outside parentheses, brackets and strings.
fn split_top(s: &str, sep: u8) -> Vec<&str> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let (mut depth, mut quote, mut start) = (0i32, 0u8, 0);
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if quote != 0 {
            if c == b'\\' {
                i += 1;
            } else if c == quote {
                quote = 0;
            }
        } else if c == b'"' || c == b'\'' {
            quote = c;
        } else if c == b'(' || c == b'[' {
            depth += 1;
        } else if c == b')' || c == b']' {
            depth -= 1;
        } else if c == sep && depth == 0 {
            out.push(&s[start..i]);
            start = i + 1;
        }
        i += 1;
    }
    out.push(&s[start..]);
    out
}

/// Parses the declarations of a block or a `style` attribute.
pub fn parse_declarations(s: &str) -> Vec<Decl> {
    let mut out = Vec::new();
    for d in split_top(s, b';') {
        let Some(colon) = d.find(':') else { continue };
        let name = d[..colon].trim().to_ascii_lowercase();
        let mut value = d[colon + 1..].trim();
        let mut important = false;
        if let Some(i) = value.to_ascii_lowercase().rfind("!important") {
            value = value[..i].trim_end();
            important = true;
        }
        if name.is_empty() || value.is_empty() {
            continue;
        }
        out.push(Decl { name, value: value.to_string(), important });
    }
    out
}

fn ident_end(b: &[u8], mut i: usize) -> usize {
    while i < b.len()
        && (b[i].is_ascii_alphanumeric() || matches!(b[i], b'-' | b'_') || b[i] >= 0x80)
    {
        i += 1;
    }
    i
}

fn parse_compound(s: &str) -> Option<Compound> {
    let b = s.as_bytes();
    let mut c = Compound::default();
    let mut i = 0;
    if i < b.len() && b[i] == b'*' {
        i += 1;
    } else if i < b.len() && (b[i].is_ascii_alphabetic() || b[i] == b'_') {
        let end = ident_end(b, i);
        c.tag = Some(s[i..end].to_ascii_lowercase());
        i = end;
    }
    while i < b.len() {
        match b[i] {
            b'.' | b'#' => {
                let end = ident_end(b, i + 1);
                if end == i + 1 {
                    return None;
                }
                let name = s[i + 1..end].to_string();
                if b[i] == b'.' {
                    c.classes.push(name);
                } else {
                    c.id = Some(name);
                }
                i = end;
            }
            b'[' => {
                let end = s[i..].find(']').map(|j| i + j)?;
                let inner = &s[i + 1..end];
                match inner.find('=') {
                    Some(eq)
                        if eq > 0
                            && !matches!(
                                inner.as_bytes()[eq - 1],
                                b'~' | b'|' | b'^' | b'$' | b'*'
                            ) =>
                    {
                        let v = inner[eq + 1..].trim().trim_matches(['"', '\'']);
                        c.attrs
                            .push((inner[..eq].trim().to_ascii_lowercase(), Some(v.to_string())));
                    }
                    Some(_) => c.never = true,
                    None => c.attrs.push((inner.trim().to_ascii_lowercase(), None)),
                }
                i = end + 1;
            }
            b':' => {
                let start = i;
                i += 1;
                if b.get(i) == Some(&b':') {
                    i += 1;
                }
                let end = ident_end(b, i);
                let name = s[i..end].to_ascii_lowercase();
                i = end;
                if b.get(i) == Some(&b'(') {
                    let close = s[i..].find(')').map(|j| i + j)?;
                    i = close + 1;
                }
                let double = s[start..].starts_with("::");
                match name.as_str() {
                    "link" | "any-link" if !double => c.attrs.push(("href".to_string(), None)),
                    "root" if !double => c.tag = Some("html".to_string()),
                    _ => c.never = true,
                }
            }
            _ => return None,
        }
    }
    Some(c)
}

/// A comma-separated selector list (`querySelector`); None when any
/// selector in it is not understood.
pub fn parse_selector_list(s: &str) -> Option<Vec<Selector>> {
    let mut out = Vec::new();
    let mut depth = 0;
    let mut start = 0;
    for (i, ch) in s.char_indices() {
        match ch {
            '[' | '(' => depth += 1,
            ']' | ')' => depth -= 1,
            ',' if depth == 0 => {
                out.push(parse_selector(s[start..i].trim())?);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(parse_selector(s[start..].trim())?);
    Some(out)
}

fn parse_selector(s: &str) -> Option<Selector> {
    // Put spaces around '>' so the compounds split on white space.
    let mut spaced = String::with_capacity(s.len() + 8);
    let mut depth = 0;
    for ch in s.chars() {
        match ch {
            '[' | '(' => depth += 1,
            ']' | ')' => depth -= 1,
            _ => {}
        }
        if depth == 0 && matches!(ch, '>' | '+' | '~') {
            spaced.push(' ');
            spaced.push(ch);
            spaced.push(' ');
        } else {
            spaced.push(ch);
        }
    }
    let mut parts: Vec<(Compound, Combinator)> = Vec::new();
    let mut next = Combinator::Descendant;
    let mut never = false;
    for tok in spaced.split_ascii_whitespace() {
        match tok {
            ">" => next = Combinator::Child,
            "+" | "~" => never = true,
            _ => {
                let c = parse_compound(tok)?;
                parts.push((c, next));
                next = Combinator::Descendant;
            }
        }
    }
    if parts.is_empty() {
        return None;
    }
    // Store right to left: each combinator joins a compound to the one
    // on its left.
    let combs: Vec<Combinator> = parts.iter().map(|p| p.1).collect();
    let mut out: Vec<(Compound, Combinator)> = Vec::with_capacity(parts.len());
    for (i, (c, _)) in parts.into_iter().enumerate().rev() {
        out.push((c, combs[i]));
    }
    if never {
        out[0].0.never = true;
    }
    let (mut a, mut b, mut c) = (0u32, 0u32, 0u32);
    for (comp, _) in &out {
        a += comp.id.is_some() as u32;
        b += (comp.classes.len() + comp.attrs.len()) as u32;
        c += comp.tag.is_some() as u32;
    }
    Some(Selector { parts: out, specificity: a * 10_000 + b * 100 + c })
}

fn compound_matches(c: &Compound, doc: &Document, n: usize) -> bool {
    if c.never {
        return false;
    }
    let Some(e) = doc.element(n) else { return false };
    if c.tag.as_ref().is_some_and(|t| *t != e.name) {
        return false;
    }
    if c.id.as_ref().is_some_and(|id| e.id() != Some(id.as_str())) {
        return false;
    }
    if !c.classes.iter().all(|cl| e.has_class(cl)) {
        return false;
    }
    c.attrs.iter().all(|(name, value)| match (e.attr(name), value) {
        (Some(_), None) => true,
        (Some(v), Some(want)) => v == want,
        (None, _) => false,
    })
}

impl Selector {
    /// Whether element `n` of `doc` matches.
    pub fn matches(&self, doc: &Document, n: usize) -> bool {
        self.match_from(0, doc, n)
    }

    fn match_from(&self, i: usize, doc: &Document, n: usize) -> bool {
        let (c, comb) = &self.parts[i];
        if !compound_matches(c, doc, n) {
            return false;
        }
        if i + 1 == self.parts.len() {
            return true;
        }
        let mut p = doc.nodes[n].parent;
        match comb {
            Combinator::Child => p != ROOT && self.match_from(i + 1, doc, p),
            Combinator::Descendant => {
                while p != ROOT {
                    if self.match_from(i + 1, doc, p) {
                        return true;
                    }
                    p = doc.nodes[p].parent;
                }
                false
            }
        }
    }

    /// The rightmost compound's tag, id and first class, to index rules.
    pub fn key(&self) -> (Option<&str>, Option<&str>, Option<&str>) {
        let c = &self.parts[0].0;
        (c.tag.as_deref(), c.id.as_deref(), c.classes.first().map(|s| s.as_str()))
    }
}

/// A length in a media query, in pixels.
fn media_px(v: &str) -> Option<f32> {
    let v = v.trim();
    let num = |s: &str| s.trim().parse::<f32>().ok();
    if let Some(n) = v.strip_suffix("px") {
        num(n)
    } else if let Some(n) = v.strip_suffix("rem").or_else(|| v.strip_suffix("em")) {
        num(n).map(|x| x * 16.0)
    } else {
        num(v)
    }
}

/// Evaluates a media query list for a screen `width` pixels wide.
pub fn media_matches(query: &str, width: i32) -> bool {
    let q = query.to_ascii_lowercase();
    split_top(&q, b',').iter().any(|one| {
        let mut one = one.trim();
        let negate = one.starts_with("not ");
        if negate {
            one = &one[4..];
        }
        let one = one.trim_start_matches("only ").trim();
        let mut ok = true;
        let media_type = one.split(['(', ' ']).next().unwrap_or("").trim();
        if !matches!(media_type, "" | "all" | "screen" | "and") {
            ok = false;
        }
        let mut rest = one;
        while let Some(open) = rest.find('(') {
            let close = rest[open..].find(')').map_or(rest.len(), |j| open + j);
            let feature = &rest[open + 1..close];
            if let Some((name, value)) = feature.split_once(':') {
                let w = width as f32;
                ok &= match name.trim() {
                    "min-width" => media_px(value).is_some_and(|v| w >= v),
                    "max-width" => media_px(value).is_some_and(|v| w <= v),
                    "prefers-color-scheme" => value.trim() == "light",
                    "orientation" => value.trim() == "landscape",
                    "min-resolution"
                    | "-webkit-min-device-pixel-ratio"
                    | "min--moz-device-pixel-ratio" => value.trim().starts_with('1'),
                    _ => true,
                };
            }
            rest = &rest[(close + 1).min(rest.len())..];
        }
        ok != negate
    })
}

fn parse_into(s: &str, width: i32, out: &mut Vec<Rule>) {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        while i < b.len() && (b[i].is_ascii_whitespace() || b[i] == b'}' || b[i] == b';') {
            i += 1;
        }
        if i >= b.len() {
            break;
        }
        let open = b[i..].iter().position(|&c| c == b'{').map(|j| i + j);
        let semi = b[i..].iter().position(|&c| c == b';').map(|j| i + j);
        if b[i] == b'@' && semi.is_some_and(|s| open.is_none_or(|o| s < o)) {
            // @import, @charset, @namespace...
            i = semi.unwrap() + 1;
            continue;
        }
        let Some(open) = open else { break };
        let end = block_end(b, open);
        let prelude = s[i..open].trim();
        let body = &s[open + 1..end.saturating_sub(1).max(open + 1)];
        if let Some(at) = prelude.strip_prefix('@') {
            let lower = at.to_ascii_lowercase();
            if let Some(q) = lower.strip_prefix("media") {
                if media_matches(q, width) {
                    parse_into(body, width, out);
                }
            } else if lower.starts_with("supports") || lower.starts_with("layer") {
                parse_into(body, width, out);
            }
        } else {
            let selectors: Vec<Selector> =
                split_top(prelude, b',').iter().filter_map(|p| parse_selector(p.trim())).collect();
            if !selectors.is_empty() {
                let decls = parse_declarations(body);
                if !decls.is_empty() {
                    out.push(Rule { selectors, decls });
                }
            }
        }
        i = end;
    }
}

/// Parses a style sheet for a window `width` pixels wide.
pub fn parse(source: &str, width: i32) -> Sheet {
    let mut rules = Vec::new();
    parse_into(&strip_comments(source), width, &mut rules);
    Sheet { rules }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::html;

    fn first(doc: &Document, name: &str) -> usize {
        doc.elements_named(name)[0]
    }

    #[test]
    fn parses_rules() {
        let s = parse(
            "/* c */ @charset \"utf-8\"; a, .b > i { color: red !important; margin: 0 } \
             @media print { p { color: blue } } @media screen and (min-width: 600px) { q { x: y } } \
             @font-face { font-family: X } @media (max-width: 500px) { s { x: y } }",
            800,
        );
        assert_eq!(s.rules.len(), 2);
        assert_eq!(s.rules[0].selectors.len(), 2);
        assert_eq!(s.rules[0].decls[0].name, "color");
        assert!(s.rules[0].decls[0].important);
        assert_eq!(s.rules[0].decls[1].value, "0");
        assert_eq!(s.rules[1].selectors[0].key().0, Some("q"));
    }

    #[test]
    fn matches_selectors() {
        let doc = html::parse(
            "<div id=main class='a b'><ul><li><a href=x class=l>t</a></li></ul><p lang=it><i>y</i></p></div>",
        );
        let a = first(&doc, "a");
        let i = first(&doc, "i");
        let m = |sel: &str, n: usize| parse_selector(sel).unwrap().matches(&doc, n);
        assert!(m("a", a));
        assert!(m("div a", a));
        assert!(m("#main .l", a));
        assert!(m("div.a.b ul > li > a[href]", a));
        assert!(m("a:link", a));
        assert!(!m("a:hover", a));
        assert!(!m("div > a", a));
        assert!(!m(".c a", a));
        assert!(m("p[lang=it] > i", i));
        assert!(m("p[lang='it'] i", i));
        assert!(!m("li + p i", i));
        assert!(m("*", i));
        assert_eq!(parse_selector("#a .b c").unwrap().specificity, 10_101);
    }

    #[test]
    fn media() {
        assert!(media_matches("screen", 800));
        assert!(media_matches("all and (min-width: 40em)", 800));
        assert!(!media_matches("(min-width: 1000px)", 800));
        assert!(media_matches("print, (max-width: 900px)", 800));
        assert!(!media_matches("print", 800));
        assert!(media_matches("not print", 800));
        assert!(!media_matches("(prefers-color-scheme: dark)", 800));
    }

    #[test]
    fn declarations() {
        let d = parse_declarations(
            "color: #fff; background: url('a;b.png') no-repeat; ;bad; font-size:12px",
        );
        assert_eq!(d.len(), 3);
        assert_eq!(d[1].value, "url('a;b.png') no-repeat");
    }
}
