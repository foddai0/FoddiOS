//! The text of an HTML message. Nothing is fetched and nothing runs:
//! pictures, styles and scripts are left out, and a link says which site it
//! really goes to.

use alloc::string::String;

/// The character an entity stands for.
fn entity(name: &str) -> Option<char> {
    if let Some(n) = name.strip_prefix('#') {
        let n = match n.strip_prefix(['x', 'X']) {
            Some(h) => u32::from_str_radix(h, 16).ok()?,
            None => n.parse().ok()?,
        };
        return char::from_u32(n).filter(|c| !c.is_control() || *c == '\n');
    }
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        "zwnj" | "zwj" | "shy" => '\u{ad}',
        "euro" => '€',
        "pound" => '£',
        "copy" => '©',
        "reg" => '®',
        "trade" => '™',
        "hellip" => '…',
        "ndash" => '–',
        "mdash" => '—',
        "lsquo" => '‘',
        "rsquo" => '’',
        "ldquo" => '“',
        "rdquo" => '”',
        "laquo" => '«',
        "raquo" => '»',
        "bull" => '•',
        "middot" => '·',
        "deg" => '°',
        "agrave" => 'à',
        "egrave" => 'è',
        "eacute" => 'é',
        "igrave" => 'ì',
        "ograve" => 'ò',
        "ugrave" => 'ù',
        "Agrave" => 'À',
        "Egrave" => 'È',
        "Eacute" => 'É',
        "Igrave" => 'Ì',
        "Ograve" => 'Ò',
        "Ugrave" => 'Ù',
        "auml" => 'ä',
        "ouml" => 'ö',
        "uuml" => 'ü',
        "szlig" => 'ß',
        "ccedil" => 'ç',
        "ntilde" => 'ñ',
        _ => return None,
    })
}

struct Out {
    s: String,
    /// Line ends asked for, not written yet.
    breaks: u32,
    space: bool,
}

impl Out {
    fn push(&mut self, c: char, keep: bool) {
        // Invisible characters that senders fill the preview with.
        if matches!(c, '\u{ad}' | '\u{34f}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{feff}')
        {
            return;
        }
        if c == '\n' && keep {
            self.breaks += 1;
            return;
        }
        if c.is_whitespace() {
            self.space = true;
            return;
        }
        if self.s.is_empty() {
            (self.breaks, self.space) = (0, false);
        }
        if self.breaks > 0 {
            self.s.extend(core::iter::repeat_n('\n', self.breaks.min(2) as usize));
        } else if self.space {
            self.s.push(' ');
        }
        (self.breaks, self.space) = (0, false);
        self.s.push(c);
    }

    fn line(&mut self, n: u32) {
        self.breaks = self.breaks.max(n);
    }
}

/// The value of attribute `name` in the inside of a tag.
fn attribute(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = lower[from..].find(name) {
        let at = from + i;
        from = at + name.len();
        let before = lower[..at].chars().next_back();
        let rest = tag[from..].trim_start();
        if !before.is_some_and(|c| c.is_whitespace() || c == '"' || c == '\'') {
            continue;
        }
        let Some(v) = rest.strip_prefix('=') else { continue };
        let v = v.trim_start();
        let raw = match v.chars().next()? {
            q @ ('"' | '\'') => v[1..].split(q).next()?,
            _ => v.split_whitespace().next()?,
        };
        return Some(unescape(raw));
    }
    None
}

fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        match rest.find(';').filter(|e| *e <= 12) {
            Some(e) if entity(&rest[1..e]).is_some() => {
                out.extend(entity(&rest[1..e]));
                rest = &rest[e + 1..];
            }
            _ => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// The site a link goes to, or the address of a `mailto:`.
fn target(href: &str) -> Option<String> {
    let h = href.trim();
    if h.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("mailto:")) {
        return Some(String::from(h[7..].split('?').next()?));
    }
    let (scheme, rest) = h.split_once("://")?;
    if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")) {
        return None;
    }
    // What is before an @ only looks like the site.
    let host = rest.split(['/', '?', '#', '\\']).next()?.rsplit('@').next()?;
    let host = host.split(':').next()?;
    (!host.is_empty() && host.len() <= 253).then(|| host.to_ascii_lowercase())
}

/// The text of an HTML page.
pub fn text(page: &str) -> String {
    let mut o = Out { s: String::new(), breaks: 0, space: false };
    let mut rest = page;
    let mut pre = 0u32;
    // The link being read: where it goes and where its text starts.
    let mut link: Option<(String, usize)> = None;
    while !rest.is_empty() {
        if let Some(t) = rest.strip_prefix("<!--") {
            rest = t.find("-->").map_or("", |e| &t[e + 3..]);
            continue;
        }
        let tag = rest.strip_prefix('<').filter(|t| {
            t.starts_with(|c: char| c.is_ascii_alphabetic() || matches!(c, '/' | '!' | '?'))
        });
        if let Some(t) = tag {
            // A `>` inside quotes does not end the tag.
            let mut quote = None;
            let end = t.char_indices().find(|&(_, c)| match (quote, c) {
                (Some(q), c) => {
                    if q == c {
                        quote = None;
                    }
                    false
                }
                (None, '"' | '\'') => {
                    quote = Some(c);
                    false
                }
                (None, c) => c == '>',
            });
            // A quote never closed must not swallow the message.
            let end = end.map(|x| x.0).or_else(|| t.find('>'));
            let Some(end) = end else { break };
            let inside = &t[..end];
            rest = &t[end + 1..];
            let close = inside.starts_with('/');
            let name: String = inside
                .trim_start_matches('/')
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric())
                .map(|c| c.to_ascii_lowercase())
                .collect();
            match name.as_str() {
                "style" | "script" | "head" | "title" | "template" if !close => {
                    // To its end, whatever is inside.
                    let stop = alloc::format!("</{name}");
                    let b = rest.as_bytes();
                    let at =
                        b.windows(stop.len()).position(|w| w.eq_ignore_ascii_case(stop.as_bytes()));
                    rest = at.map_or("", |i| &rest[i..]);
                }
                "br" => o.breaks += 1,
                "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "blockquote" | "ul" | "ol" => {
                    o.line(2)
                }
                "div" | "tr" | "table" | "section" | "article" | "header" | "footer" | "hr" => {
                    o.line(1)
                }
                "li" => {
                    o.line(1);
                    if !close {
                        o.push('•', false);
                        o.space = true;
                    }
                }
                "td" | "th" => o.space = true,
                "pre" => {
                    o.line(1);
                    pre = if close { pre.saturating_sub(1) } else { pre + 1 };
                }
                "a" => {
                    if let Some((site, from)) = link.take() {
                        let said = o.s.get(from..).unwrap_or("").trim().to_ascii_lowercase();
                        // Only when there is text that does not say it.
                        if !said.is_empty() && !said.contains(&site) {
                            o.space = true;
                            for c in alloc::format!("[{site}]").chars() {
                                o.push(c, false);
                            }
                        }
                    }
                    if !close {
                        let site = attribute(inside, "href").and_then(|h| target(&h));
                        link = site.map(|s| (s, o.s.len()));
                    }
                }
                _ => {}
            }
            continue;
        }
        if rest.starts_with('&')
            && let Some(e) = rest.find(';').filter(|e| *e <= 12)
            && let Some(c) = entity(&rest[1..e])
        {
            o.push(c, false);
            rest = &rest[e + 1..];
            continue;
        }
        let mut it = rest.chars();
        if let Some(c) = it.next() {
            o.push(c, pre > 0);
        }
        rest = it.as_str();
    }
    o.s
}
