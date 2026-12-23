//! An IMAP client (RFC 3501; special-use folders, RFC 6154; MOVE, RFC
//! 6851; UIDPLUS, RFC 4315), for one connection that is already encrypted.
//!
//! Reading never marks a message as read by itself (`BODY.PEEK`).

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use foddi_online::{base64, wipe};

use crate::mime::{self, field};
use crate::{Error, Folder, Lines, Mark, Page, Role, Stream, Summary};

/// The largest message read.
pub const MAX_MESSAGE: usize = 40 << 20;
/// The largest single response.
const MAX_RESPONSE: usize = MAX_MESSAGE + (1 << 20);
const MAX_FOLDERS: usize = 1000;
const MAX_DEPTH: usize = 12;

/// A value in a response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Val {
    Nil,
    Atom(String),
    Text(Vec<u8>),
    List(Vec<Val>),
}

impl Val {
    fn bytes(&self) -> &[u8] {
        match self {
            Val::Atom(s) => s.as_bytes(),
            Val::Text(b) => b,
            _ => &[],
        }
    }

    fn is(&self, s: &str) -> bool {
        matches!(self, Val::Atom(a) if a.eq_ignore_ascii_case(s))
    }

    fn list(&self) -> &[Val] {
        if let Val::List(v) = self { v } else { &[] }
    }

    fn number(&self) -> Option<u64> {
        core::str::from_utf8(self.bytes()).ok()?.parse().ok()
    }
}

/// Reads the values of a response line with its literals.
pub fn values(b: &[u8]) -> Option<Vec<Val>> {
    let mut at = 0;
    let v = items(b, &mut at, 0)?;
    (at == b.len()).then_some(v)
}

fn items(b: &[u8], at: &mut usize, depth: usize) -> Option<Vec<Val>> {
    if depth > MAX_DEPTH {
        return None;
    }
    let mut out = Vec::new();
    while *at < b.len() {
        match b[*at] {
            b' ' => *at += 1,
            b')' => return Some(out),
            b'(' => {
                *at += 1;
                out.push(Val::List(items(b, at, depth + 1)?));
                if b.get(*at) != Some(&b')') {
                    return None;
                }
                *at += 1;
            }
            b'"' => {
                let mut s = Vec::new();
                *at += 1;
                loop {
                    match *b.get(*at)? {
                        b'"' => break,
                        b'\\' => {
                            *at += 1;
                            s.push(*b.get(*at)?);
                        }
                        c => s.push(c),
                    }
                    *at += 1;
                }
                *at += 1;
                out.push(Val::Text(s));
            }
            b'{' => {
                let n = literal(&b[*at..])?;
                let start = *at + b[*at..].iter().position(|&c| c == b'\n')? + 1;
                let end = start.checked_add(n)?;
                out.push(Val::Text(b.get(start..end)?.to_vec()));
                *at = end;
            }
            _ => {
                let from = *at;
                // Section names have spaces and brackets inside [].
                let mut square = 0;
                while let Some(&c) = b.get(*at) {
                    match c {
                        b'[' => square += 1,
                        b']' => square -= 1,
                        b' ' | b'(' | b')' if square <= 0 => break,
                        _ => {}
                    }
                    *at += 1;
                }
                let s = String::from_utf8_lossy(&b[from..*at]).into_owned();
                out.push(if s.eq_ignore_ascii_case("NIL") { Val::Nil } else { Val::Atom(s) });
            }
        }
    }
    Some(out)
}

/// The size in `{123}` at the start of `b`.
fn literal(b: &[u8]) -> Option<usize> {
    let b = b.strip_prefix(b"{")?;
    let end = b.iter().position(|&c| c == b'}')?;
    let n = b[..end].strip_suffix(b"+").unwrap_or(&b[..end]);
    core::str::from_utf8(n).ok()?.parse().ok()
}

/// A quoted string; `None` for what cannot be in one.
fn quoted(s: &str) -> Option<String> {
    let good = s.bytes().all(|c| (0x20..0x7f).contains(&c));
    good.then(|| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")))
}

/// Folder names are in a UTF-7 of their own (RFC 3501, 5.1.3).
pub fn folder_name(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i + 1..];
        let Some(end) = rest.find('-') else {
            out.push('&');
            break;
        };
        if end == 0 {
            out.push('&');
        } else {
            let b = crate::charset::base64_decode(rest[..end].replace(',', "/").as_bytes());
            let units = b.chunks_exact(2).map(|p| u16::from_be_bytes([p[0], p[1]]));
            out.extend(char::decode_utf16(units).map(|c| c.unwrap_or('\u{fffd}')));
        }
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out.chars().filter(|c| !c.is_control()).collect()
}

pub struct Imap<S> {
    io: Lines<S>,
    tag: u32,
    can: Vec<String>,
    /// The folder open now, its UIDVALIDITY and number of messages.
    open: Option<(String, u64, usize)>,
}

impl<S: Stream> Imap<S> {
    /// Waits for the greeting and signs in.
    pub fn connect(stream: S, user: &str, password: &str) -> Result<Imap<S>, Error> {
        let mut c = Imap { io: Lines::new(stream), tag: 0, can: Vec::new(), open: None };
        let hello = c.io.line()?;
        if !hello.starts_with(b"* OK") && !hello.starts_with(b"* PREAUTH") {
            return Err(if hello.starts_with(b"* BYE") { Error::Busy } else { Error::Protocol });
        }
        c.capability()?;
        if hello.starts_with(b"* OK") {
            c.sign_in(user, password)?;
            c.capability()?;
        }
        Ok(c)
    }

    fn capability(&mut self) -> Result<(), Error> {
        let mut can = Vec::new();
        self.command("CAPABILITY", |v| {
            if v.first().is_some_and(|x| x.is("CAPABILITY")) {
                can = v[1..]
                    .iter()
                    .filter_map(|x| core::str::from_utf8(x.bytes()).ok())
                    .map(|s| s.to_ascii_uppercase())
                    .collect();
            }
        })?;
        self.can = can;
        Ok(())
    }

    pub fn can(&self, what: &str) -> bool {
        self.can.iter().any(|c| c == what)
    }

    fn sign_in(&mut self, user: &str, password: &str) -> Result<(), Error> {
        if user.contains('\0') || password.contains('\0') {
            return Err(Error::SignIn);
        }
        let r = if self.can("AUTH=PLAIN") {
            let mut both = format!("\0{user}\0{password}");
            let mut line = base64(both.as_bytes());
            wipe(&mut both);
            line.push_str("\r\n");
            let r = self.exchange("AUTHENTICATE PLAIN", line.as_bytes(), |_| {});
            wipe(&mut line);
            r
        } else if self.can("LOGINDISABLED") {
            return Err(Error::Denied);
        } else {
            let (Some(u), Some(mut p)) = (quoted(user), quoted(password)) else {
                return Err(Error::SignIn);
            };
            let mut line = format!("LOGIN {u} {p}");
            wipe(&mut p);
            let r = self.command(&line, |_| {});
            wipe(&mut line);
            r
        };
        r.map_err(|e| if e == Error::Denied { Error::SignIn } else { e })
    }

    /// One response, its literals inside.
    fn response(&mut self) -> Result<Vec<u8>, Error> {
        let mut out = Vec::new();
        loop {
            let line = self.io.line()?;
            out.extend_from_slice(&line);
            let size = line
                .ends_with(b"}")
                .then(|| line.iter().rposition(|&c| c == b'{').and_then(|i| literal(&line[i..])))
                .flatten();
            let Some(n) = size else { return Ok(out) };
            if n > MAX_MESSAGE || out.len() + n > MAX_RESPONSE {
                return Err(Error::TooBig);
            }
            out.extend_from_slice(b"\r\n");
            self.io.exact(n, &mut out)?;
        }
    }

    fn command(&mut self, line: &str, f: impl FnMut(&[Val])) -> Result<(), Error> {
        self.exchange(line, &[], f)
    }

    /// Sends a command, gives the untagged responses to `f` and waits for
    /// the end. `more` goes out when the server asks to go on.
    fn exchange(
        &mut self,
        line: &str,
        more: &[u8],
        mut f: impl FnMut(&[Val]),
    ) -> Result<(), Error> {
        if line.contains(['\r', '\n']) {
            return Err(Error::Protocol);
        }
        self.tag += 1;
        let tag = format!("F{} ", self.tag);
        let mut out = format!("{tag}{line}\r\n");
        let sent = self.io.send(out.as_bytes());
        wipe(&mut out);
        sent?;
        let mut more = Some(more).filter(|m| !m.is_empty());
        loop {
            let r = self.response()?;
            if let Some(rest) = r.strip_prefix(b"* ") {
                if rest.starts_with(b"BYE") {
                    return Err(Error::Connect);
                }
                // A status text need not follow the syntax.
                let status = [&b"OK"[..], b"NO", b"BAD"].iter().any(|s| rest.starts_with(s));
                match values(rest) {
                    Some(v) => f(&v),
                    None if status => {
                        // The code in brackets still counts.
                        let end = rest.iter().position(|&c| c == b']').map_or(0, |n| n + 1);
                        if let Some(v) = values(&rest[..end]) {
                            f(&v);
                        }
                    }
                    None => return Err(Error::Protocol),
                }
            } else if r.starts_with(b"+") {
                // Without anything to say, an empty line ends an exchange
                // that asks for more (as a refused sign-in does).
                let data = more.take().unwrap_or(b"\r\n");
                self.io.send(data)?;
            } else if let Some(rest) = r.strip_prefix(tag.as_bytes()) {
                return match rest {
                    r if r.starts_with(b"OK") => Ok(()),
                    r if r.starts_with(b"NO") => {
                        let text = String::from_utf8_lossy(r).to_ascii_uppercase();
                        Err(match () {
                            _ if text.contains("[UNAVAILABLE]") => Error::Busy,
                            _ if text.contains("[NONEXISTENT]") => Error::NotFound,
                            _ if text.contains("[TRYCREATE]") => Error::NotFound,
                            _ => Error::Denied,
                        })
                    }
                    _ => Err(Error::Protocol),
                };
            } else {
                return Err(Error::Protocol);
            }
        }
    }

    /// The folders, the known ones first.
    pub fn folders(&mut self) -> Result<Vec<Folder>, Error> {
        let mut out: Vec<(Folder, bool)> = Vec::new();
        self.command("LIST \"\" \"*\"", |v| {
            let [kind, flags, sep, name] = v else { return };
            if !kind.is("LIST") || out.len() >= MAX_FOLDERS {
                return;
            }
            let has = |f: &str| flags.list().iter().any(|x| x.is(f));
            let Ok(id) = core::str::from_utf8(name.bytes()) else { return };
            if has("\\Noselect") || has("\\NonExistent") || has("\\All") || quoted(id).is_none() {
                return;
            }
            let shown = folder_name(id);
            let last = match core::str::from_utf8(sep.bytes()) {
                Ok(s) if !s.is_empty() => shown.rsplit(s).next().unwrap_or("").to_string(),
                _ => shown,
            };
            let marked = [
                ("\\Flagged", Role::Flagged),
                ("\\Drafts", Role::Drafts),
                ("\\Sent", Role::Sent),
                ("\\Archive", Role::Archive),
                ("\\Junk", Role::Junk),
                ("\\Trash", Role::Trash),
            ]
            .into_iter()
            .find(|(f, _)| has(f));
            let role = match marked {
                _ if id.eq_ignore_ascii_case("INBOX") => Role::Inbox,
                Some((_, r)) => r,
                None => Role::Other,
            };
            out.push((Folder { id: id.to_string(), name: last, role }, marked.is_some()));
        })?;
        // Servers without special-use: by the usual names.
        for role in [Role::Drafts, Role::Sent, Role::Junk, Role::Trash, Role::Archive] {
            if out.iter().any(|(f, _)| f.role == role) {
                continue;
            }
            let found = out.iter_mut().find(|(f, _)| f.role == Role::Other && usual(role, &f.name));
            if let Some((f, _)) = found {
                f.role = role;
            }
        }
        let mut out: Vec<Folder> = out.into_iter().map(|x| x.0).collect();
        out.sort_by_key(|f| (f.role, f.name.to_lowercase()));
        Ok(out)
    }

    fn select(&mut self, folder: &str) -> Result<(u64, usize), Error> {
        let name = quoted(folder).ok_or(Error::NotFound)?;
        self.open = None;
        let (mut total, mut validity) = (0, 0);
        self.command(&format!("SELECT {name}"), |v| match v {
            [n, what, ..] if what.is("EXISTS") => total = n.number().unwrap_or(0) as usize,
            [ok, Val::Atom(code), ..] if ok.is("OK") => {
                if let Some(n) = code
                    .strip_prefix("[UIDVALIDITY ")
                    .and_then(|n| n.trim_end_matches(']').parse().ok())
                {
                    validity = n;
                }
            }
            _ => {}
        })?;
        self.open = Some((folder.to_string(), validity, total));
        Ok((validity, total))
    }

    /// The UID in an id, in the folder it belongs to.
    fn uid(&mut self, folder: &str, id: &str) -> Result<u32, Error> {
        let (validity, uid) = id.split_once('.').ok_or(Error::NotFound)?;
        let (validity, uid) = (
            validity.parse::<u64>().map_err(|_| Error::NotFound)?,
            uid.parse::<u32>().map_err(|_| Error::NotFound)?,
        );
        let now = match &self.open {
            Some((f, v, _)) if f == folder => *v,
            _ => self.select(folder)?.0,
        };
        // The server numbered the folder anew: the id means nothing now.
        if now != validity { Err(Error::Changed) } else { Ok(uid) }
    }

    /// The newest `count` messages after skipping `skip`.
    pub fn list(&mut self, folder: &str, skip: usize, count: usize) -> Result<Page, Error> {
        let (validity, total) = self.select(folder)?;
        if skip >= total || count == 0 {
            return Ok(Page { messages: Vec::new(), total });
        }
        let last = total - skip;
        let first = last.saturating_sub(count) + 1;
        let messages = self.summaries(&format!("FETCH {first}:{last}"), validity)?;
        Ok(Page { messages, total })
    }

    fn summaries(&mut self, what: &str, validity: u64) -> Result<Vec<Summary>, Error> {
        let mut out = Vec::new();
        let ask = format!(
            "{what} (UID FLAGS INTERNALDATE BODY.PEEK[HEADER.FIELDS \
             (DATE FROM TO SUBJECT CONTENT-TYPE)])"
        );
        self.command(&ask, |v| {
            if let [_, kind, Val::List(items)] = v
                && kind.is("FETCH")
                && let Some(s) = summary(items, validity)
            {
                out.push(s);
            }
        })?;
        out.reverse();
        Ok(out)
    }

    /// The messages that hold `text`, newest first, at most `count`.
    pub fn search(&mut self, folder: &str, text: &str, count: usize) -> Result<Page, Error> {
        let (validity, _) = self.select(folder)?;
        let clean: String = text.chars().filter(|c| !c.is_control()).take(200).collect();
        let mut found: Vec<u64> = Vec::new();
        let on = |v: &[Val], found: &mut Vec<u64>| {
            if v.first().is_some_and(|x| x.is("SEARCH")) {
                found.extend(v[1..].iter().filter_map(|x| x.number()));
            }
        };
        match quoted(&clean) {
            Some(q) => self.command(&format!("UID SEARCH TEXT {q}"), |v| on(v, &mut found))?,
            None => {
                let line = format!("UID SEARCH CHARSET UTF-8 TEXT {{{}}}", clean.len());
                let data = format!("{clean}\r\n");
                self.exchange(&line, data.as_bytes(), |v| on(v, &mut found))?;
            }
        }
        found.sort_unstable();
        let total = found.len();
        let last = &found[total.saturating_sub(count)..];
        if last.is_empty() {
            return Ok(Page::default());
        }
        let set: Vec<String> = last.iter().map(|n| n.to_string()).collect();
        let messages = self.summaries(&format!("UID FETCH {}", set.join(",")), validity)?;
        Ok(Page { messages, total })
    }

    /// A whole message.
    pub fn fetch(&mut self, folder: &str, id: &str) -> Result<Vec<u8>, Error> {
        let uid = self.uid(folder, id)?;
        let mut out = None;
        self.command(&format!("UID FETCH {uid} (UID BODY.PEEK[])"), |v| {
            if let [_, kind, Val::List(items)] = v
                && kind.is("FETCH")
                && get(items, "UID").and_then(Val::number) == Some(uid as u64)
                && let Some(b) = get(items, "BODY[]")
            {
                out = Some(b.bytes().to_vec());
            }
        })?;
        out.ok_or(Error::NotFound)
    }

    pub fn mark(&mut self, folder: &str, id: &str, m: Mark) -> Result<(), Error> {
        let uid = self.uid(folder, id)?;
        let (on, flag) = match m {
            Mark::Seen(on) => (on, "\\Seen"),
            Mark::Flagged(on) => (on, "\\Flagged"),
        };
        let sign = if on { '+' } else { '-' };
        self.command(&format!("UID STORE {uid} {sign}FLAGS.SILENT ({flag})"), |_| {})
    }

    pub fn move_to(&mut self, folder: &str, id: &str, to: &str) -> Result<(), Error> {
        let uid = self.uid(folder, id)?;
        let name = quoted(to).ok_or(Error::NotFound)?;
        if self.can("MOVE") {
            return self.command(&format!("UID MOVE {uid} {name}"), |_| {});
        }
        self.command(&format!("UID COPY {uid} {name}"), |_| {})?;
        self.remove_uid(uid)
    }

    /// Deletes a message for good.
    pub fn delete(&mut self, folder: &str, id: &str) -> Result<(), Error> {
        let uid = self.uid(folder, id)?;
        self.remove_uid(uid)
    }

    fn remove_uid(&mut self, uid: u32) -> Result<(), Error> {
        self.command(&format!("UID STORE {uid} +FLAGS.SILENT (\\Deleted)"), |_| {})?;
        // Without UIDPLUS, EXPUNGE would also take what others marked: the
        // message stays marked, and the server hides or removes it later.
        if self.can("UIDPLUS") {
            self.command(&format!("UID EXPUNGE {uid}"), |_| {})?;
        }
        Ok(())
    }

    /// Adds a message to a folder, as read.
    pub fn append(&mut self, folder: &str, raw: &[u8], draft: bool) -> Result<(), Error> {
        let name = quoted(folder).ok_or(Error::NotFound)?;
        let flags = if draft { "\\Seen \\Draft" } else { "\\Seen" };
        let mut data = raw.to_vec();
        data.extend_from_slice(b"\r\n");
        self.exchange(&format!("APPEND {name} ({flags}) {{{}}}", raw.len()), &data, |_| {})
    }

    /// Asks whether anything is new; also keeps the connection open.
    pub fn still_there(&mut self) -> Result<(), Error> {
        self.command("NOOP", |_| {})
    }

    pub fn close(mut self) {
        let _ = self.command("LOGOUT", |_| {});
    }
}

/// The value after `name` in the answer to a FETCH.
fn get<'a>(items: &'a [Val], name: &str) -> Option<&'a Val> {
    let at = items.chunks_exact(2).position(|p| match &p[0] {
        Val::Atom(a) => {
            let same = a.len() >= name.len() && a[..].is_char_boundary(name.len());
            same && a[..name.len()].eq_ignore_ascii_case(name)
                && (a.len() == name.len() || name.ends_with('['))
        }
        _ => false,
    })?;
    items.get(at * 2 + 1)
}

fn summary(items: &[Val], validity: u64) -> Option<Summary> {
    let uid = get(items, "UID")?.number()?;
    let flags = get(items, "FLAGS")?.list();
    let has = |f: &str| flags.iter().any(|x| x.is(f));
    let (fields, _) = mime::split(get(items, "BODY[")?.bytes());
    let h = mime::heading(&fields);
    let kind = String::from_utf8_lossy(field(&fields, "content-type")).to_ascii_lowercase();
    Some(Summary {
        id: format!("{validity}.{uid}"),
        from: h.from,
        to: h.to,
        subject: h.subject,
        // The server's own date when the sender's makes no sense.
        date: if h.date != 0 { h.date } else { arrived(get(items, "INTERNALDATE")) },
        seen: has("\\Seen"),
        flagged: has("\\Flagged"),
        answered: has("\\Answered"),
        attachments: kind.starts_with("multipart/mixed"),
    })
}

/// `"21-Dec-2026 10:00:00 +0100"`.
fn arrived(v: Option<&Val>) -> i64 {
    let s = v.map_or(String::new(), |v| String::from_utf8_lossy(v.bytes()).into_owned());
    let mut it = s.trim().splitn(2, ' ');
    let day = it.next().unwrap_or("").replace('-', " ");
    mime::date(format!("{day} {}", it.next().unwrap_or("")).as_bytes()).unwrap_or(0)
}

/// Names of the known folders where the server does not mark them.
fn usual(role: Role, name: &str) -> bool {
    let names: &[&str] = match role {
        Role::Drafts => &["drafts", "bozze", "draft"],
        Role::Sent => {
            &["sent", "sent items", "sent messages", "inviata", "posta inviata", "inviati"]
        }
        Role::Junk => {
            &["junk", "spam", "junk e-mail", "junk email", "bulk mail", "posta indesiderata"]
        }
        Role::Trash => {
            &["trash", "deleted items", "deleted messages", "cestino", "posta eliminata"]
        }
        Role::Archive => &["archive", "archivio"],
        _ => &[],
    };
    let name = name.to_lowercase();
    names.contains(&name.as_str())
}
