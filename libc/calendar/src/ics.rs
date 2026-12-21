//! The iCalendar text format (RFC 5545): unfolding and folding, content
//! lines with parameters, escaped text, dates.

use alloc::sync::Arc;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;
use foddi_locale::time::{Zone, civil_from_days, days_from_civil, month_days};

use crate::rule::Rule;
use crate::zone::{Custom, Observance, Tz, parse_offset};
use crate::{Error, Event};

const DAY: i64 = 86_400;
/// Events read from one file at most.
pub const MAX_EVENTS: usize = 20_000;

/// One content line: `NAME;PARAM=VALUE:VALUE`.
pub struct Line<'a> {
    pub name: String,
    params: &'a str,
    pub value: &'a str,
}

impl<'a> Line<'a> {
    pub fn parse(s: &'a str) -> Option<Line<'a>> {
        // The first colon outside quotes ends the parameters.
        let mut quoted = false;
        let colon = s.bytes().position(|c| {
            quoted ^= c == b'"';
            c == b':' && !quoted
        })?;
        let head = &s[..colon];
        let (name, params) = head.split_once(';').unwrap_or((head, ""));
        // Groups (`item1.SUMMARY`) are a vCard habit; drop them.
        let name = name.rsplit('.').next()?.trim();
        if name.is_empty() {
            return None;
        }
        Some(Line { name: name.to_ascii_uppercase(), params, value: &s[colon + 1..] })
    }

    pub fn param(&self, name: &str) -> Option<&'a str> {
        let mut quoted = false;
        self.params
            .split(move |c| {
                quoted ^= c == '"';
                c == ';' && !quoted
            })
            .find_map(|p| {
                let (k, v) = p.split_once('=')?;
                k.trim().eq_ignore_ascii_case(name).then_some(v.trim().trim_matches('"'))
            })
    }
}

/// Joins folded lines.
pub fn unfold(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in text.trim_start_matches('\u{feff}').split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        match (line.strip_prefix([' ', '\t']), out.last_mut()) {
            (Some(rest), Some(last)) => last.push_str(rest),
            _ if line.trim().is_empty() => {}
            _ => out.push(String::from(line)),
        }
    }
    out
}

/// Adds a content line, folded to 75 octets.
pub fn push_line(out: &mut String, line: &str) {
    let mut room = 75;
    for c in line.chars() {
        // A line break inside a value would start a new property.
        if c == '\r' || c == '\n' {
            continue;
        }
        if c.len_utf8() > room {
            out.push_str("\r\n ");
            room = 74;
        }
        out.push(c);
        room -= c.len_utf8();
    }
    out.push_str("\r\n");
}

/// `s` as a TEXT value.
pub fn escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' | ';' | ',' => {
                o.push('\\');
                o.push(c);
            }
            '\n' => o.push_str("\\n"),
            c if c.is_control() && c != '\t' => {}
            c => o.push(c),
        }
    }
    o
}

/// A TEXT value as text.
pub fn unescape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            o.push(c);
            continue;
        }
        match it.next() {
            Some('n' | 'N') => o.push('\n'),
            Some(c) => o.push(c),
            None => {}
        }
    }
    o
}

/// `20261221`, `20261221T150000` or `20261221T150000Z`: the seconds,
/// whether they are UTC, whether it is a date alone.
pub fn moment(s: &str) -> Option<(i64, bool, bool)> {
    let s = s.trim();
    let n = |r: core::ops::Range<usize>| {
        s.get(r).filter(|x| x.bytes().all(|c| c.is_ascii_digit()))?.parse::<i64>().ok()
    };
    let (y, m, d) = (n(0..4)?, n(4..6)? as u32, n(6..8)? as u32);
    if y < 1600 || !(1..=12).contains(&m) || !(1..=month_days(y, m)).contains(&d) {
        return None;
    }
    let day = days_from_civil(y, m, d) * DAY;
    if s.len() == 8 {
        return Some((day, false, true));
    }
    let (h, mi, sec) = (n(9..11)?, n(11..13)?, n(13..15)?);
    if s.as_bytes()[8] != b'T' || h > 23 || mi > 59 || sec > 60 {
        return None;
    }
    let utc = match s.get(15..)? {
        "" => false,
        "Z" => true,
        _ => return None,
    };
    Some((day + h * 3600 + mi * 60 + sec.min(59), utc, false))
}

pub fn push_date(o: &mut String, t: i64) {
    let (y, m, d) = civil_from_days(t.div_euclid(DAY));
    let _ = write!(o, "{y:04}{m:02}{d:02}");
}

pub fn push_moment(o: &mut String, t: i64, utc: bool) {
    push_date(o, t);
    let s = t.rem_euclid(DAY);
    let _ = write!(o, "T{:02}{:02}{:02}", s / 3600, s / 60 % 60, s % 60);
    if utc {
        o.push('Z');
    }
}

/// `P1DT2H30M` or `-PT15M` in seconds.
pub fn duration(s: &str) -> Option<i64> {
    let s = s.trim();
    let (sign, s) = match s.strip_prefix('-') {
        Some(r) => (-1, r),
        None => (1, s.strip_prefix('+').unwrap_or(s)),
    };
    let mut n: Option<i64> = None;
    let mut total = 0i64;
    for c in s.strip_prefix('P')?.chars() {
        if let Some(d) = c.to_digit(10) {
            n = Some(n.unwrap_or(0).checked_mul(10)?.checked_add(d as i64)?);
            continue;
        }
        let unit = match c {
            'T' => continue,
            'W' => 7 * DAY,
            'D' => DAY,
            'H' => 3600,
            'M' => 60,
            'S' => 1,
            _ => return None,
        };
        total = total.checked_add(n.take()?.checked_mul(unit)?)?;
    }
    n.is_none().then_some(sign * total)
}

/// Where the zones of a file are looked up.
pub(crate) struct Zones(Vec<Arc<Custom>>);

impl Zones {
    fn find(&self, id: &str) -> Tz {
        // What the file says about its zone counts before what we know.
        if let Some(c) = self.0.iter().find(|c| c.id == id && !c.parts.is_empty()) {
            // A zone we know under the same name is the same zone, and
            // small to write.
            return Zone::by_name(id).map_or_else(|| Tz::Custom(c.clone()), Tz::Zone);
        }
        let id = id.trim_start_matches('/');
        let known = |z: &&Zone| id == z.name || id.ends_with(&alloc::format!("/{}", z.name));
        if matches!(id, "Etc/UTC" | "GMT" | "Etc/GMT" | "Z") {
            return Tz::Utc;
        }
        foddi_locale::time::ZONES.iter().find(known).map_or(Tz::Floating, |z| Tz::Zone(*z))
    }
}

/// The lines of one component, `BEGIN` and `END` not included.
type Body<'a> = &'a [String];

/// Calls `f` with the name and lines of each component directly inside
/// `lines`, and `line` with the lines outside of them.
pub(crate) fn components<'a>(
    lines: Body<'a>,
    mut f: impl FnMut(&str, Body<'a>),
    mut line: impl FnMut(&'a str),
) {
    let mut i = 0;
    while i < lines.len() {
        let Some(name) = strip_ci(&lines[i], "BEGIN:") else {
            line(&lines[i]);
            i += 1;
            continue;
        };
        let name = name.trim().to_ascii_uppercase();
        let mut depth = 1;
        let mut end = i + 1;
        while end < lines.len() {
            if strip_ci(&lines[end], "BEGIN:").is_some() {
                depth += 1;
            } else if strip_ci(&lines[end], "END:").is_some() {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            end += 1;
        }
        // A component cut short is not read: half an event would be wrong.
        if end < lines.len() {
            f(&name, &lines[i + 1..end]);
        }
        i = end + 1;
    }
}

fn strip_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix).then(|| &s[prefix.len()..])
}

/// A component as text again.
fn raw(name: &str, body: Body) -> String {
    let mut o = alloc::format!("BEGIN:{name}\r\n");
    for l in body {
        push_line(&mut o, l);
    }
    let _ = write!(o, "END:{name}\r\n");
    o
}

fn zone(body: Body) -> Option<Custom> {
    let mut id = None;
    let mut parts = Vec::new();
    components(
        body,
        |_, b| {
            let (mut onset, mut rule, mut from, mut to) = (None, None, None, None);
            for l in b.iter().filter_map(|l| Line::parse(l)) {
                match l.name.as_str() {
                    "DTSTART" => onset = moment(l.value).map(|m| m.0),
                    "RRULE" => rule = Rule::parse(l.value),
                    "TZOFFSETFROM" => from = parse_offset(l.value),
                    "TZOFFSETTO" => to = parse_offset(l.value),
                    _ => {}
                }
            }
            if let (Some(onset), Some(from), Some(to)) = (onset, from, to) {
                parts.push(Observance { onset, rule, from, to });
            }
        },
        |l| {
            if let Some(l) = Line::parse(l)
                && l.name == "TZID"
            {
                id = Some(String::from(l.value.trim()));
            }
        },
    );
    Some(Custom { id: id?, parts, raw: raw("VTIMEZONE", body) })
}

struct When {
    t: i64,
    tz: Tz,
    date: bool,
}

fn when(l: &Line, zones: &Zones) -> Option<When> {
    let (t, utc, date) = moment(l.value)?;
    let tz = match l.param("TZID") {
        _ if date => Tz::Floating,
        _ if utc => Tz::Utc,
        Some(id) => zones.find(id),
        None => Tz::Floating,
    };
    Some(When { t, tz, date })
}

/// The minutes before the start at which an alarm component fires.
pub(crate) fn alarm_minutes(raw: &str) -> Option<i32> {
    let lines = unfold(raw);
    let l = lines.iter().filter_map(|l| Line::parse(l)).find(|l| l.name == "TRIGGER")?;
    if l.param("RELATED").is_some_and(|r| r.eq_ignore_ascii_case("END")) {
        return None;
    }
    let s = duration(l.value)?;
    i32::try_from(-s / 60).ok().filter(|m| (0..=60 * 24 * 60).contains(m))
}

fn event(body: Body, zones: &Zones, private: bool) -> Option<Event> {
    let mut e = Event::default();
    let mut start = None;
    let mut end = None;
    let mut span = None;
    let mut alarms = Vec::new();
    let mut extra = Vec::new();
    let mut parts = String::new();
    components(
        body,
        |name, b| {
            let text = raw(name, b);
            if name == "VALARM" {
                alarms.push(text);
            } else {
                parts.push_str(&text);
            }
        },
        |text| {
            let Some(l) = Line::parse(text) else { return };
            match l.name.as_str() {
                "UID" => e.uid = String::from(l.value.trim()),
                "SUMMARY" => e.title = unescape(l.value),
                "LOCATION" => e.location = unescape(l.value),
                "DESCRIPTION" => e.notes = unescape(l.value),
                "DTSTART" => start = when(&l, zones),
                "DTEND" => end = when(&l, zones),
                "DURATION" => span = duration(l.value).filter(|d| *d >= 0),
                "RRULE" => match Rule::parse(l.value) {
                    Some(r) => e.rule = Some(r),
                    None => extra.push(String::from(text)),
                },
                "EXDATE" => {
                    for v in l.value.split(',') {
                        let one = Line { name: String::new(), params: l.params, value: v };
                        if let Some(w) = when(&one, zones) {
                            e.except.push((w.t, w.tz));
                        }
                    }
                }
                "RECURRENCE-ID" => e.instead_of = when(&l, zones).map(|w| (w.t, w.tz)),
                "STATUS" => {
                    e.cancelled = l.value.trim().eq_ignore_ascii_case("CANCELLED");
                    extra.push(String::from(text));
                }
                "SEQUENCE" => e.sequence = l.value.trim().parse().unwrap_or(0),
                "X-FODDI-HREF" if private => e.href = unescape(l.value),
                "X-FODDI-ETAG" if private => e.etag = unescape(l.value),
                "DTSTAMP" | "LAST-MODIFIED" | "X-FODDI-HREF" | "X-FODDI-ETAG" => {}
                _ => extra.push(String::from(text)),
            }
        },
    );
    let start = start?;
    e.all_day = start.date;
    e.start = start.t;
    e.end = match (end, span) {
        (Some(w), _) if w.date == start.date => {
            if w.tz == start.tz {
                w.t
            } else {
                // Keep the length; the start's zone rules.
                let z = Zone::from_id(0);
                start.t + w.tz.to_utc(w.t, &z) - start.tz.to_utc(start.t, &z)
            }
        }
        (_, Some(d)) => start.t + d,
        _ if start.date => start.t + DAY,
        _ => start.t,
    };
    e.end = e.end.max(if start.date { e.start + DAY } else { e.start });
    e.tz = start.tz;
    e.alarm = alarms.iter().find_map(|a| alarm_minutes(a));
    e.alarms = alarms;
    e.extra = extra;
    e.parts = parts;
    if e.uid.is_empty() {
        // Required, but some files leave it out: made from the content, so
        // the same event read again is the same.
        let hash = e
            .title
            .bytes()
            .fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3));
        e.uid = alloc::format!("{}-{hash:016x}", e.start);
    }
    Some(e)
}

/// The events of an iCalendar file, and its name if it gives one. Events
/// that cannot be read are counted, not guessed.
pub struct File {
    pub name: Option<String>,
    pub events: Vec<Event>,
    pub skipped: usize,
}

/// Reads a file. `private` is for our own copies on disk, which say where
/// each event came from; a file from elsewhere must not.
pub fn parse(text: &str, private: bool) -> Result<File, Error> {
    let lines = unfold(text);
    let mut out = File { name: None, events: Vec::new(), skipped: 0 };
    let mut any = false;
    // Zones first: some files put them after the events.
    components(
        &lines,
        |name, body| {
            if name != "VCALENDAR" {
                return;
            }
            any = true;
            let mut zones = Zones(Vec::new());
            components(
                body,
                |n, b| {
                    if n == "VTIMEZONE"
                        && let Some(z) = zone(b)
                    {
                        zones.0.push(Arc::new(z));
                    }
                },
                |_| {},
            );
            components(
                body,
                |n, b| {
                    if n != "VEVENT" {
                        return;
                    }
                    match event(b, &zones, private) {
                        Some(e) if out.events.len() < MAX_EVENTS => out.events.push(e),
                        _ => out.skipped += 1,
                    }
                },
                |l| {
                    if let Some(l) = Line::parse(l)
                        && l.name == "X-WR-CALNAME"
                    {
                        out.name = Some(unescape(l.value));
                    }
                },
            );
        },
        |_| {},
    );
    if any { Ok(out) } else { Err(Error::NotCalendar) }
}

fn push_when(o: &mut String, name: &str, t: i64, tz: &Tz, date: bool) {
    let mut l = String::from(name);
    if date {
        l.push_str(";VALUE=DATE:");
        push_date(&mut l, t);
    } else {
        if let Some(id) = tz.id() {
            // Quotes cannot be inside a parameter value.
            let id = id.replace('"', "");
            let quote = if id.contains([':', ';', ',']) { "\"" } else { "" };
            let _ = write!(l, ";TZID={quote}{id}{quote}");
        }
        l.push(':');
        push_moment(&mut l, t, *tz == Tz::Utc);
    }
    push_line(o, &l);
}

fn push_event(o: &mut String, e: &Event, stamp: i64, private: bool) {
    let mut text = |name: &str, v: &str| {
        if !v.is_empty() {
            push_line(o, &alloc::format!("{name}:{}", escape(v)));
        }
    };
    text("BEGIN", "VEVENT");
    text("UID", &e.uid);
    text("SUMMARY", &e.title);
    text("LOCATION", &e.location);
    text("DESCRIPTION", &e.notes);
    if private {
        text("X-FODDI-HREF", &e.href);
        text("X-FODDI-ETAG", &e.etag);
    }
    let mut l = String::from("DTSTAMP:");
    push_moment(&mut l, stamp, true);
    push_line(o, &l);
    if e.sequence > 0 {
        push_line(o, &alloc::format!("SEQUENCE:{}", e.sequence));
    }
    push_when(o, "DTSTART", e.start, &e.tz, e.all_day);
    push_when(o, "DTEND", e.end, &e.tz, e.all_day);
    if let Some((t, tz)) = &e.instead_of {
        push_when(o, "RECURRENCE-ID", *t, tz, e.all_day);
    }
    if let Some(r) = &e.rule {
        push_line(o, &alloc::format!("RRULE:{}", r.write()));
    }
    for (t, tz) in &e.except {
        push_when(o, "EXDATE", *t, tz, e.all_day);
    }
    for x in &e.extra {
        push_line(o, x);
    }
    if e.alarms.iter().find_map(|a| alarm_minutes(a)) == e.alarm {
        e.alarms.iter().for_each(|a| o.push_str(a));
    } else if let Some(m) = e.alarm {
        o.push_str("BEGIN:VALARM\r\nACTION:DISPLAY\r\n");
        push_line(o, &alloc::format!("DESCRIPTION:{}", escape(&e.title)));
        let _ = write!(o, "TRIGGER:-PT{m}M\r\nEND:VALARM\r\n");
    }
    o.push_str(&e.parts);
    o.push_str("END:VEVENT\r\n");
}

/// An iCalendar file with `events`. `stamp` is now, in UTC seconds.
/// `private` keeps where each event came from (our own copies on disk).
pub fn write<'a>(
    name: Option<&str>,
    events: impl Iterator<Item = &'a Event> + Clone,
    stamp: i64,
    private: bool,
) -> String {
    let mut o =
        String::from("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//FoddiOS//Calendar//EN\r\n");
    if let Some(n) = name {
        push_line(&mut o, &alloc::format!("X-WR-CALNAME:{}", escape(n)));
    }
    let mut done: Vec<&str> = Vec::new();
    for e in events.clone() {
        for tz in [&e.tz].into_iter().chain(e.except.iter().map(|x| &x.1)) {
            if let Some(id) = tz.id()
                && !done.contains(&id)
            {
                done.push(id);
                o.push_str(&tz.component().unwrap_or_default());
            }
        }
    }
    for e in events {
        push_event(&mut o, e, stamp, private);
    }
    o.push_str("END:VCALENDAR\r\n");
    o
}
