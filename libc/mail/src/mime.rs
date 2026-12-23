//! Reading a message: header fields, parts, text and attachments.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use foddi_locale::time::days_from_civil;

use crate::charset::{base64_decode, decode, header_text, quoted_decode};
use crate::{Address, html};

const MAX_PARTS: usize = 200;
const MAX_DEPTH: usize = 12;
const MAX_ADDRESSES: usize = 500;
/// The most text shown of a message.
const MAX_TEXT: usize = 512 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Attachment {
    /// A file name without folders; may be empty.
    pub name: String,
    /// In lower case, such as `application/pdf`.
    pub kind: String,
    pub data: Vec<u8>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Message {
    pub from: Address,
    pub reply_to: Vec<Address>,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub subject: String,
    pub date: i64,
    /// With their angle brackets.
    pub message_id: String,
    pub references: Vec<String>,
    /// What it says, as plain text.
    pub text: String,
    /// It came as HTML only: pictures and layout were left out.
    pub from_html: bool,
    pub attachments: Vec<Attachment>,
    /// Calendar parts (invitations), as iCalendar text.
    pub calendars: Vec<String>,
}

/// The header fields and where the body starts.
pub fn split(b: &[u8]) -> (Vec<(&str, Vec<u8>)>, &[u8]) {
    let mut fields: Vec<(&str, Vec<u8>)> = Vec::new();
    let mut rest = b;
    while !rest.is_empty() {
        let end = rest.iter().position(|&c| c == b'\n').map_or(rest.len(), |n| n + 1);
        let line = rest[..end].trim_ascii_end();
        rest = &rest[end..];
        if line.is_empty() {
            break;
        }
        if matches!(line[0], b' ' | b'\t') {
            // The line before goes on.
            if let Some((_, v)) = fields.last_mut()
                && v.len() + line.len() < 256 * 1024
            {
                v.push(b' ');
                v.extend_from_slice(line.trim_ascii());
            }
            continue;
        }
        let Some(colon) = line.iter().position(|&c| c == b':') else { continue };
        if let Ok(name) = core::str::from_utf8(line[..colon].trim_ascii())
            && fields.len() < 2000
        {
            fields.push((name, line[colon + 1..].trim_ascii().to_vec()));
        }
    }
    (fields, rest)
}

type Fields<'a> = [(&'a str, Vec<u8>)];

pub fn field<'a>(f: &'a Fields, name: &str) -> &'a [u8] {
    f.iter().find(|x| x.0.eq_ignore_ascii_case(name)).map_or(&[], |x| &x.1)
}

/// Splits at `sep` outside quotes, comments and angle brackets.
fn pieces(s: &str, sep: char) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut start, mut quoted, mut skip) = (0, false, false);
    let (mut comment, mut angle) = (0u32, false);
    for (i, c) in s.char_indices() {
        if skip {
            skip = false;
            continue;
        }
        match c {
            '\\' if quoted || comment > 0 => skip = true,
            '"' if comment == 0 => quoted = !quoted,
            _ if quoted => {}
            '(' => comment += 1,
            ')' => comment = comment.saturating_sub(1),
            '<' if comment == 0 => angle = true,
            '>' if comment == 0 => angle = false,
            c if c == sep && comment == 0 && !angle => {
                out.push(&s[start..i]);
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

fn unquote(s: &str) -> String {
    let s = s.trim();
    let Some(inner) = s.strip_prefix('"') else { return s.to_string() };
    let mut out = String::new();
    let mut it = inner.chars();
    while let Some(c) = it.next() {
        match c {
            '\\' => out.extend(it.next()),
            '"' => break,
            c => out.push(c),
        }
    }
    out
}

/// Whether `s` can be an address in a command: one `@`, no spaces,
/// brackets or control characters.
pub fn good_address(s: &str) -> bool {
    let ok = |c: char| !c.is_whitespace() && !c.is_control() && !"<>()[],;:\\\"".contains(c);
    s.len() <= 254
        && s.chars().all(ok)
        && s.split_once('@').is_some_and(|(a, b)| {
            !a.is_empty() && b.contains('.') && !b.contains('@') && !b.starts_with('.')
        })
}

/// The addresses of a field such as `To`.
pub fn addresses(b: &[u8]) -> Vec<Address> {
    let raw = decode("", b);
    let mut out = Vec::new();
    for p in pieces(&raw, ',').into_iter().flat_map(|p| pieces(p, ';')) {
        // A group: "Friends: anna@…, bruno@…;".
        let p = match pieces(p, ':')[..] {
            [_, rest] => rest,
            _ => p,
        };
        let (name, email) = match (p.rfind('<'), p.rfind('>')) {
            (Some(a), Some(b)) if a < b => (&p[..a], &p[a + 1..b]),
            _ => {
                // "anna@example.com (Anna)"
                let (email, name) = p.split_once('(').unwrap_or((p, ""));
                (name.trim_end().trim_end_matches(')'), email)
            }
        };
        let email = email.trim();
        if email.is_empty() || out.len() >= MAX_ADDRESSES {
            continue;
        }
        let name = header_text(unquote(name).as_bytes());
        out.push(Address {
            name: name.trim().to_string(),
            email: email.chars().filter(|c| !c.is_control()).collect(),
        });
    }
    out
}

/// A field with parameters: its value in lower case, and the parameters
/// (RFC 2045, with the continued and encoded ones of RFC 2231).
fn params(b: &[u8]) -> (String, Vec<(String, String)>) {
    let raw = decode("", b);
    let mut it = pieces(&raw, ';').into_iter();
    let value = it.next().unwrap_or("").trim().to_ascii_lowercase();
    let mut plain: Vec<(String, String)> = Vec::new();
    // name, number, encoded, value
    let mut parts: Vec<(String, u32, bool, String)> = Vec::new();
    for p in it.take(100) {
        let Some((k, v)) = p.split_once('=') else { continue };
        let k = k.trim().to_ascii_lowercase();
        let v = unquote(v);
        let mut names = k.split('*');
        let base = names.next().unwrap_or("").to_string();
        match (names.next(), names.next()) {
            (None, _) => plain.push((base, header_text(v.as_bytes()))),
            (Some(""), None) => parts.push((base, 0, true, v)),
            (Some(n), more) => {
                let Ok(n) = n.parse() else { continue };
                parts.push((base, n, more == Some(""), v));
            }
        }
    }
    parts.sort_by(|a, b| (&a.0, a.1).cmp(&(&b.0, b.1)));
    let mut i = 0;
    while i < parts.len() {
        let name = parts[i].0.clone();
        let mut set = String::new();
        let mut bytes = Vec::new();
        while i < parts.len() && parts[i].0 == name {
            let (_, n, encoded, v) = &parts[i];
            let mut v = v.as_str();
            if *n == 0 && *encoded {
                // charset'language'text
                let mut x = v.splitn(3, '\'');
                if let (Some(s), Some(_), Some(t)) = (x.next(), x.next(), x.next()) {
                    set = s.to_string();
                    v = t;
                }
            }
            if *encoded {
                // Like quoted-printable, with % for =.
                let q: Vec<u8> = v
                    .bytes()
                    .flat_map(|c| match c {
                        b'%' => alloc::vec![b'='],
                        b'=' => b"=3D".to_vec(),
                        c => alloc::vec![c],
                    })
                    .collect();
                bytes.extend(quoted_decode(&q, false));
            } else {
                bytes.extend_from_slice(v.as_bytes());
            }
            i += 1;
        }
        // The encoded form wins over a plain one of the same name.
        plain.retain(|p| p.0 != name);
        plain.push((name, decode(&set, &bytes)));
    }
    (value, plain)
}

/// A name that can be a file's: no folders, no control characters, nothing
/// that Windows programs would trip over.
pub fn file_name(s: &str) -> String {
    let s = s.rsplit(['/', '\\']).next().unwrap_or("");
    // Marks that turn the reading direction hide what a file really is.
    let bad = |c: char| {
        c.is_control()
            || ":*?\"<>|".contains(c)
            || matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    };
    let mut out: String = s.chars().filter(|c| !bad(*c)).collect();
    while out.len() > 120 {
        // Keep the end: it says what kind of file it is.
        let dot = out.rfind('.').filter(|d| out.len() - d < 16 && *d > 0);
        let cut = dot.unwrap_or(out.len());
        let last = out[..cut].char_indices().last().map_or(0, |x| x.0);
        out.remove(last);
    }
    out.trim().trim_start_matches('.').trim_end_matches(['.', ' ']).to_string()
}

struct Reader {
    parts: usize,
    out: Message,
    /// A plain text was found (an HTML one is then the same again).
    plain: bool,
}

impl Reader {
    fn part(&mut self, b: &[u8], depth: usize) {
        self.parts += 1;
        if self.parts > MAX_PARTS || depth > MAX_DEPTH {
            return;
        }
        let (fields, body) = split(b);
        self.body(&fields, body, depth);
    }

    fn body(&mut self, fields: &Fields, body: &[u8], depth: usize) {
        let (mut kind, params_) = params(field(fields, "content-type"));
        if !kind.contains('/') {
            kind = "text/plain".to_string();
        }
        let get = |p: &[(String, String)], n: &str| {
            p.iter().find(|x| x.0 == n).map(|x| x.1.clone()).filter(|v| !v.is_empty())
        };
        if kind.starts_with("multipart/") {
            let Some(mark) = get(&params_, "boundary") else { return };
            let parts = parts(body, mark.as_bytes());
            if kind == "multipart/alternative" {
                return self.alternatives(&parts, depth);
            }
            for p in parts {
                self.part(p, depth + 1);
            }
            return;
        }
        let how = decode("", field(fields, "content-transfer-encoding")).to_ascii_lowercase();
        let data = match how.trim() {
            "base64" => base64_decode(body),
            "quoted-printable" => quoted_decode(body, false),
            _ => body.to_vec(),
        };
        let (place, more) = params(field(fields, "content-disposition"));
        let name = get(&more, "filename").or_else(|| get(&params_, "name")).unwrap_or_default();
        let name = file_name(&name);
        let text = || decode(&get(&params_, "charset").unwrap_or_default(), &data);
        if kind == "text/calendar" || kind == "application/ics" {
            if self.out.calendars.len() < 20 {
                self.out.calendars.push(text());
            }
            // Invitations often come twice: as a part and as a file.
            if place != "attachment" {
                return;
            }
        } else if place != "attachment" && name.is_empty() && kind.starts_with("text/") {
            let (t, from_html) = if kind == "text/html" {
                (html::text(&text()), true)
            } else {
                (tidy(&text()), false)
            };
            if t.trim().is_empty() {
                return;
            }
            if !self.out.text.is_empty() {
                self.out.text.push_str("\n\n");
            }
            self.out.from_html |= from_html;
            self.plain |= !from_html;
            push_limited(&mut self.out.text, &t);
            return;
        }
        // A picture of the layout, not something sent along.
        if place != "attachment"
            && !field(fields, "content-id").is_empty()
            && kind.starts_with("image/")
        {
            return;
        }
        self.out.attachments.push(Attachment { name, kind, data });
    }

    /// The same thing said in several ways: the plain text is taken, else
    /// the first that has something to say. Calendars are taken as well.
    fn alternatives(&mut self, parts: &[&[u8]], depth: usize) {
        let kind_of = |p: &[u8]| params(field(&split(p).0, "content-type")).0;
        let before = self.out.text.len();
        let mut ordered: Vec<(u8, &[u8])> = parts
            .iter()
            .map(|p| {
                let k = kind_of(p);
                let order = match k.as_str() {
                    "text/plain" | "" => 0,
                    "text/html" => 2,
                    "text/calendar" => 3,
                    _ => 1,
                };
                (order, *p)
            })
            .collect();
        ordered.sort_by_key(|p| p.0);
        for (order, p) in ordered {
            if order == 3 || self.out.text.len() == before {
                self.part(p, depth + 1);
            }
        }
    }
}

fn push_limited(out: &mut String, t: &str) {
    let room = MAX_TEXT.saturating_sub(out.len());
    let mut end = t.len().min(room);
    while !t.is_char_boundary(end) {
        end -= 1;
    }
    out.push_str(&t[..end]);
}

/// Plain text with Unix line ends and nothing invisible.
fn tidy(s: &str) -> String {
    let s: String = s
        .chars()
        .filter(|c| *c == '\n' || *c == '\t' || !c.is_control())
        .filter(|c| !matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{feff}'))
        .collect();
    s.trim_end().to_string()
}

/// The parts of a multipart body between its marks.
fn parts<'a>(body: &'a [u8], mark: &[u8]) -> Vec<&'a [u8]> {
    let mut out = Vec::new();
    let mut start = None;
    let mut at = 0;
    while at < body.len() && out.len() < MAX_PARTS {
        let end = body[at..].iter().position(|&c| c == b'\n').map_or(body.len(), |n| at + n + 1);
        let line = body[at..end].trim_ascii_end();
        if let Some(tail) = line.strip_prefix(b"--").and_then(|l| l.strip_prefix(mark))
            && (tail.is_empty() || tail == b"--")
        {
            if let Some(s) = start {
                // The line end before the mark belongs to the mark.
                let part = &body[s..at.max(s)];
                let part = part.strip_suffix(b"\n").unwrap_or(part);
                out.push(part.strip_suffix(b"\r").unwrap_or(part));
            }
            start = Some(end);
            if !tail.is_empty() {
                return out;
            }
        }
        at = end;
    }
    // Cut short: what is there of the last part still counts.
    if let Some(s) = start.filter(|s| *s < body.len()) {
        out.push(&body[s..]);
    }
    out
}

/// A date (RFC 5322, 3.3) as UTC seconds.
pub fn date(b: &[u8]) -> Option<i64> {
    let s = decode("", b);
    let s = s.split_once(',').map_or(s.as_str(), |x| x.1);
    let mut it = s.split_whitespace();
    let day: u32 = it.next()?.parse().ok()?;
    let name = it.next()?.to_ascii_lowercase();
    const MONTHS: [&str; 12] =
        ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let month = MONTHS.iter().position(|m| name.starts_with(m))? as u32 + 1;
    let mut year: i64 = it.next()?.parse().ok()?;
    if year < 100 {
        year += if year < 50 { 2000 } else { 1900 };
    }
    let mut clock = it.next()?.split(':').map(|x| x.parse::<i64>().ok());
    let (h, m) = (clock.next()??, clock.next()??);
    let sec = clock.next().flatten().unwrap_or(0);
    if !(1..=31).contains(&day) || !(1900..=9999).contains(&year) || h > 24 || m > 60 || sec > 61 {
        return None;
    }
    let zone = match it.next() {
        Some(z) if z.len() == 5 && (z.starts_with('+') || z.starts_with('-')) => {
            let n: i64 = z.get(1..)?.parse().ok()?;
            let off = n / 100 * 3600 + n % 100 * 60;
            if z.starts_with('-') { -off } else { off }
        }
        Some("EST") => -5 * 3600,
        Some("EDT") => -4 * 3600,
        Some("CST") => -6 * 3600,
        Some("CDT") => -5 * 3600,
        Some("MST") => -7 * 3600,
        Some("MDT") => -6 * 3600,
        Some("PST") => -8 * 3600,
        Some("PDT") => -7 * 3600,
        _ => 0,
    };
    Some(days_from_civil(year, month, day) * 86_400 + h * 3600 + m * 60 + sec - zone)
}

/// The message ids in a field, with their brackets.
pub fn ids(b: &[u8]) -> Vec<String> {
    let s = decode("", b);
    let mut out = Vec::new();
    for p in s.split('<').skip(1).take(100) {
        if let Some((id, _)) = p.split_once('>')
            && id.len() <= 500
            && !id.is_empty()
            && id.bytes().all(|c| c.is_ascii_graphic())
        {
            out.push(alloc::format!("<{id}>"));
        }
    }
    out
}

/// The fields that both a list and a whole message show.
pub fn heading(fields: &Fields) -> Message {
    let list = |n: &str| addresses(field(fields, n));
    Message {
        from: list("from").into_iter().next().unwrap_or_default(),
        reply_to: list("reply-to"),
        to: list("to"),
        cc: list("cc"),
        subject: header_text(field(fields, "subject")).trim().to_string(),
        date: date(field(fields, "date")).unwrap_or(0),
        message_id: ids(field(fields, "message-id")).pop().unwrap_or_default(),
        references: ids(field(fields, "references")),
        ..Message::default()
    }
}

/// Reads a whole message.
pub fn parse(b: &[u8]) -> Message {
    let (fields, body) = split(b);
    let mut r = Reader { parts: 1, out: heading(&fields), plain: false };
    r.body(&fields, body, 0);
    r.out
}
