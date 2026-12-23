//! A small XML reader for the answers of WebDAV servers: elements by their
//! local name (namespaces are not told apart) and text. No document type
//! definitions, so no entities but the five of the standard.

use alloc::string::String;
use alloc::vec::Vec;

const MAX_DEPTH: usize = 40;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Node {
    /// The name without its prefix.
    pub name: String,
    /// Attributes, names without their prefix.
    pub attrs: Vec<(String, String)>,
    pub text: String,
    pub children: Vec<Node>,
}

impl Node {
    pub fn child(&self, name: &str) -> Option<&Node> {
        self.children.iter().find(|c| c.name == name)
    }

    pub fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Node> + 'a {
        self.children.iter().filter(move |c| c.name == name)
    }

    /// Follows child names.
    pub fn path(&self, names: &[&str]) -> Option<&Node> {
        names.iter().try_fold(self, |n, name| n.child(name))
    }

    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|a| a.0 == name).map(|a| a.1.as_str())
    }
}

/// Decodes `&amp;`, `&#232;` and the like.
fn decode(s: &str, out: &mut String) {
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let end = rest.bytes().take(12).position(|c| c == b';');
        let c = end.and_then(|e| match &rest[1..e] {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            n => {
                let n = n.strip_prefix('#')?;
                let v = match n.strip_prefix('x') {
                    Some(h) => u32::from_str_radix(h, 16).ok()?,
                    None => n.parse().ok()?,
                };
                char::from_u32(v)
            }
        });
        match (c, end) {
            (Some(c), Some(e)) => {
                out.push(c);
                rest = &rest[e + 1..];
            }
            _ => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
}

fn local(name: &str) -> String {
    String::from(name.rsplit(':').next().unwrap_or(name))
}

fn attributes(mut s: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    while let Some((k, rest)) = s.split_once('=') {
        let rest = rest.trim_start();
        let Some(q) = rest.chars().next().filter(|c| matches!(c, '"' | '\'')) else { break };
        let Some((v, after)) = rest[1..].split_once(q) else { break };
        let mut value = String::new();
        decode(v, &mut value);
        out.push((local(k.trim()), value));
        s = after;
    }
    out
}

/// The root element of `text`; `None` when it is not well formed.
pub fn parse(text: &str) -> Option<Node> {
    let mut stack: Vec<(&str, Node)> = Vec::new();
    let mut rest = text;
    loop {
        let i = rest.find('<')?;
        if let Some((_, top)) = stack.last_mut() {
            decode(&rest[..i], &mut top.text);
        }
        rest = &rest[i..];
        if let Some(r) = rest.strip_prefix("<!--") {
            rest = &r[r.find("-->")? + 3..];
        } else if let Some(r) = rest.strip_prefix("<![CDATA[") {
            let e = r.find("]]>")?;
            stack.last_mut()?.1.text.push_str(&r[..e]);
            rest = &r[e + 3..];
        } else if let Some(r) = rest.strip_prefix("<?") {
            rest = &r[r.find("?>")? + 2..];
        } else if rest.starts_with("<!") {
            return None;
        } else if let Some(r) = rest.strip_prefix("</") {
            let e = r.find('>')?;
            let (open, node) = stack.pop()?;
            if open != r[..e].trim_end() {
                return None;
            }
            rest = &r[e + 1..];
            match stack.last_mut() {
                Some((_, parent)) => parent.children.push(node),
                None => return Some(node),
            }
        } else {
            let mut quote = None;
            let e = rest.bytes().position(|c| {
                match quote {
                    Some(q) if c == q => quote = None,
                    None if matches!(c, b'"' | b'\'') => quote = Some(c),
                    _ => {}
                }
                quote.is_none() && c == b'>'
            })?;
            let tag = &rest[1..e];
            rest = &rest[e + 1..];
            let (tag, empty) = match tag.strip_suffix('/') {
                Some(t) => (t, true),
                None => (tag, false),
            };
            let n = tag.find(|c: char| c.is_ascii_whitespace()).unwrap_or(tag.len());
            let (name, attrs) = tag.split_at(n);
            if name.is_empty() || stack.len() >= MAX_DEPTH {
                return None;
            }
            let node = Node { name: local(name), attrs: attributes(attrs), ..Node::default() };
            match (empty, stack.last_mut()) {
                (true, Some((_, parent))) => parent.children.push(node),
                (true, None) => return Some(node),
                (false, _) => stack.push((name, node)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_elements() {
        let n = parse(
            "<?xml version=\"1.0\"?>\n<!-- a --><d:multistatus xmlns:d='DAV:'><d:response a:b=\"1&amp;2\">\
             <d:href>/a&amp;b&#232;/</d:href><e/><x><![CDATA[<raw>&amp;]]></x></d:response></d:multistatus>",
        )
        .unwrap();
        assert_eq!(n.name, "multistatus");
        let r = n.child("response").unwrap();
        assert_eq!(r.attr("b"), Some("1&2"));
        assert_eq!(r.child("href").unwrap().text, "/a&b\u{e8}/");
        assert_eq!(r.child("x").unwrap().text, "<raw>&amp;");
        assert!(r.child("e").is_some() && n.path(&["response", "nope"]).is_none());
    }

    #[test]
    fn refuses_what_is_broken() {
        for bad in [
            "",
            "text",
            "<a>",
            "<a></b>",
            "<a><b></a>",
            "<!DOCTYPE a [<!ENTITY b 'c'>]><a/>",
            "<a b='>",
        ] {
            assert_eq!(parse(bad), None, "{bad}");
        }
        assert_eq!(parse(&"<a>".repeat(1000)), None);
        assert_eq!(parse("<a>&nope; &</a>").unwrap().text, "&nope; &");
    }
}
