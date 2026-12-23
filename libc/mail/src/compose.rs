//! Making a message: UTF-8 text, attachments, and the fields that keep a
//! conversation together.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use foddi_locale::time::{utc, weekday};

use crate::Address;
use crate::charset::header_encode;
use crate::mime::{Attachment, Message, addresses, good_address};

#[derive(Clone, Debug, Default)]
pub struct Draft {
    pub from: Address,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    /// They get it, and nobody is told.
    pub bcc: Vec<Address>,
    pub subject: String,
    pub text: String,
    pub attachments: Vec<Attachment>,
    /// The message answered and those before it.
    pub in_reply_to: String,
    pub references: Vec<String>,
}

/// The addresses typed in a field, or the first that cannot be one.
pub fn receivers(typed: &str) -> Result<Vec<Address>, String> {
    let all = addresses(typed.as_bytes());
    match all.iter().find(|a| !good_address(&a.email)) {
        Some(a) => Err(a.email.clone()),
        None => Ok(all),
    }
}

fn one(a: &Address) -> String {
    let email: String = a.email.chars().filter(|c| !c.is_control()).collect();
    if a.name.is_empty() {
        return email;
    }
    let plain = |c: char| c.is_ascii_alphanumeric() || " -'".contains(c);
    let name = if a.name.chars().all(plain) {
        a.name.clone()
    } else if a.name.is_ascii() && !a.name.contains("=?") {
        let safe: String = a.name.chars().filter(|c| !c.is_control()).collect();
        format!("\"{}\"", safe.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        header_encode(&a.name)
    };
    format!("{name} <{email}>")
}

fn list(all: &[Address]) -> String {
    let all: Vec<String> = all.iter().map(one).collect();
    all.join(",\r\n ")
}

/// A date as mail writes it, in UTC: the sender's time zone says where
/// they are, and is left out.
pub fn date(t: i64) -> String {
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] =
        ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let d = utc(t);
    format!(
        "{}, {:02} {} {} {:02}:{:02}:{:02} +0000",
        DAYS[weekday(t.div_euclid(86_400)) as usize],
        d.day,
        MONTHS[d.month as usize - 1],
        d.year,
        d.hour,
        d.minute,
        t.rem_euclid(60)
    )
}

/// Quoted-printable, lines of at most 76 characters (RFC 2045, 6.7).
pub fn quoted_encode(s: &str) -> String {
    let mut out = String::new();
    for (i, line) in s.split('\n').enumerate() {
        if i > 0 {
            out.push_str("\r\n");
        }
        let line = line.strip_suffix('\r').unwrap_or(line);
        let mut len = 0;
        let last = line.len().saturating_sub(1);
        for (k, b) in line.bytes().enumerate() {
            let blank = matches!(b, b' ' | b'\t');
            let plain = (matches!(b, b'!'..=b'~') && b != b'=') || (blank && k != last);
            let n = if plain { 1 } else { 3 };
            if len + n > 75 {
                out.push_str("=\r\n");
                len = 0;
            }
            if plain {
                out.push(b as char);
            } else {
                out.push_str(&format!("={b:02X}"));
            }
            len += n;
        }
    }
    out
}

/// A name for a parameter: plain, or as RFC 2231 writes others.
fn parameter(name: &str, v: &str) -> String {
    let safe: String = v.chars().filter(|c| !c.is_control()).collect();
    if safe.is_ascii() {
        return format!("{name}=\"{}\"", safe.replace('\\', "_").replace('"', "'"));
    }
    format!("{name}*=utf-8''{}", foddi_online::uri_encode(&safe))
}

/// The message as it is sent. `id` is random: it names the message and the
/// marks between its parts. The hidden receivers are in it only with `bcc`,
/// for a service that takes them from there and removes them.
pub fn write(d: &Draft, now: i64, id: &str, bcc: bool) -> Vec<u8> {
    let id: String = id.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    let site = d.from.email.rsplit('@').next().filter(|s| s.is_ascii() && !s.is_empty());
    let mut o = String::new();
    let mut put = |name: &str, v: &str| {
        if !v.is_empty() {
            o.push_str(&format!("{name}: {v}\r\n"));
        }
    };
    put("Date", &date(now));
    put("From", &one(&d.from));
    put("To", &list(&d.to));
    put("Cc", &list(&d.cc));
    if bcc {
        put("Bcc", &list(&d.bcc));
    }
    put("Subject", &header_encode(d.subject.trim()));
    put("Message-ID", &format!("<{id}@{}>", site.unwrap_or("localhost")));
    put("In-Reply-To", &d.in_reply_to);
    put("References", &d.references.join("\r\n "));
    put("MIME-Version", "1.0");
    let text = format!(
        "Content-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\n{}\r\n",
        quoted_encode(&d.text)
    );
    if d.attachments.is_empty() {
        o.push_str(&text);
        return o.into_bytes();
    }
    let mark = format!("=_{id}");
    o.push_str(&format!(
        "Content-Type: multipart/mixed; boundary=\"{mark}\"\r\n\r\n--{mark}\r\n{text}"
    ));
    for a in &d.attachments {
        let good = |c: char| c.is_ascii_alphanumeric() || "/.+-".contains(c);
        let kind = if a.kind.contains('/') && a.kind.chars().all(good) {
            a.kind.as_str()
        } else {
            "application/octet-stream"
        };
        o.push_str(&format!(
            "--{mark}\r\nContent-Type: {kind}\r\nContent-Transfer-Encoding: base64\r\n\
             Content-Disposition: attachment;\r\n {}\r\n\r\n",
            parameter("filename", &a.name)
        ));
        // 57 bytes make a line of 76 characters.
        for chunk in a.data.chunks(57) {
            o.push_str(&foddi_online::base64(chunk));
            o.push_str("\r\n");
        }
    }
    o.push_str(&format!("--{mark}--\r\n"));
    o.into_bytes()
}

/// The subject of an answer (`Re`) or of a message passed on (`Fwd`), with
/// the prefix once.
pub fn subject(prefix: &str, s: &str) -> String {
    let mut s = s.trim();
    'again: loop {
        for p in ["re:", "r:", "fwd:", "fw:", "i:"] {
            if s.get(..p.len()).is_some_and(|x| x.eq_ignore_ascii_case(p)) {
                s = s[p.len()..].trim_start();
                continue 'again;
            }
        }
        break;
    }
    format!("{prefix}: {s}")
}

/// An answer to `m`: to who wrote it, or to `all`, never to `me`. `said`
/// is the line above the quoted text.
pub fn answer(m: &Message, me: &Address, all: bool, said: &str) -> Draft {
    let mine = |a: &Address| a.email.eq_ignore_ascii_case(&me.email);
    let mut to =
        if m.reply_to.is_empty() { alloc::vec![m.from.clone()] } else { m.reply_to.clone() };
    // Answering what I wrote goes on with those it went to.
    if to.iter().all(mine) {
        to = m.to.clone();
    }
    let mut cc = Vec::new();
    if all {
        for a in m.to.iter().chain(&m.cc) {
            let there = |v: &[Address]| v.iter().any(|x| x.email.eq_ignore_ascii_case(&a.email));
            if !mine(a) && !there(&to) && !there(&cc) {
                cc.push(a.clone());
            }
        }
    }
    let mut references = m.references.clone();
    if !m.message_id.is_empty() {
        references.push(m.message_id.clone());
    }
    // The first and the last ones are enough to find the conversation.
    if references.len() > 20 {
        references.drain(1..references.len() - 19);
    }
    let mut text = format!("\n\n{said}\n");
    for l in m.text.lines().take(2000) {
        text.push_str(if l.starts_with('>') { ">" } else { "> " });
        text.push_str(l);
        text.push('\n');
    }
    Draft {
        from: me.clone(),
        to,
        cc,
        subject: subject("Re", &m.subject),
        text,
        in_reply_to: m.message_id.clone(),
        references,
        ..Draft::default()
    }
}

/// `m` passed on, with its attachments. `head` is what is above it.
pub fn forward(m: &Message, me: &Address, head: &str) -> Draft {
    Draft {
        from: me.clone(),
        subject: subject("Fwd", &m.subject),
        text: format!("\n\n{head}\n\n{}", m.text),
        attachments: m.attachments.clone(),
        ..Draft::default()
    }
}

/// Addresses as a field shows them for editing.
pub fn show(all: &[Address]) -> String {
    let all: Vec<String> = all
        .iter()
        .map(|a| {
            if a.name.is_empty() {
                a.email.clone()
            } else if a.name.contains([',', ';', '<', '>', '"', '(', ':']) {
                format!("\"{}\" <{}>", a.name.replace(['"', '\\'], "'"), a.email)
            } else {
                format!("{} <{}>", a.name, a.email)
            }
        })
        .collect();
    all.join(", ").to_string()
}
