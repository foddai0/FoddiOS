//! Calendars of a Microsoft account, personal or of a company, through
//! Microsoft Graph's calendar API (v1.0). The sign-in is
//! `foddi_online::oauth`. Graph gives series already worked out into
//! occurrences for a span of time; each is kept as an event of its own,
//! with its id in [`Event::href`].

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use foddi_json as json;
use foddi_online::{Error, Web, json_field, json_quoted, split, uri_encode, wipe};

use crate::caldav::{Remote, color};
use crate::{DAY, Event, Freq, Rule, Tz, ics};

/// What the app asks for: the user's calendars, and to stay signed in.
pub const SCOPE: &str = "https://graph.microsoft.com/Calendars.ReadWrite offline_access";
pub const API: &str = "https://graph.microsoft.com/v1.0";
pub const DEVICE: &str = "https://login.microsoftonline.com/common/oauth2/v2.0/devicecode";
pub const TOKEN: &str = "https://login.microsoftonline.com/common/oauth2/v2.0/token";

const FIELDS: &str = "id,iCalUId,subject,bodyPreview,location,start,end,isAllDay,isCancelled,\
isReminderOn,reminderMinutesBeforeStart,type,attendees";
/// Pages read at most for one calendar.
const PAGES: usize = 60;

pub struct Client<'a> {
    pub web: &'a mut dyn Web,
    /// [`API`], or the stand-in of the tests.
    pub api: &'a str,
    pub token: &'a str,
}

fn yes(obj: &[u8], name: &str) -> bool {
    json::field(obj, name) == Some(b"true")
}

/// `{"dateTime":"2026-12-21T15:00:00.0000000","timeZone":"UTC"}`.
fn time(v: Option<&[u8]>) -> Option<i64> {
    let s = json_field(v?, "dateTime")?;
    let digits: String = s.split('.').next()?.chars().filter(|c| !matches!(c, '-' | ':')).collect();
    ics::moment(&digits).map(|m| m.0)
}

fn event(v: &[u8]) -> Option<Event> {
    let id = json_field(v, "id")?;
    let all_day = yes(v, "isAllDay");
    let start = time(json::field(v, "start"))?;
    let end = time(json::field(v, "end"))?;
    let mut guests = Vec::new();
    if let Some(a) = json::field(v, "attendees") {
        json::items(a, |x| {
            if guests.is_empty() && x.starts_with(b"{") {
                // Only that there are some; Graph keeps the list.
                guests.push(String::from("ATTENDEE:graph:"));
            }
        });
    }
    let reminder = json::field(v, "reminderMinutesBeforeStart")
        .and_then(|n| core::str::from_utf8(n).ok()?.parse::<i32>().ok())
        .filter(|m| *m >= 0 && yes(v, "isReminderOn"));
    Some(Event {
        // Occurrences of a series share the UID; the id tells them apart.
        uid: id.clone(),
        title: json_field(v, "subject").unwrap_or_default(),
        location: json::field(v, "location")
            .and_then(|l| json_field(l, "displayName"))
            .unwrap_or_default(),
        notes: json_field(v, "bodyPreview").unwrap_or_default().replace('\r', ""),
        start,
        end: end.max(if all_day { start + DAY } else { start }),
        tz: if all_day { Tz::Floating } else { Tz::Utc },
        all_day,
        cancelled: yes(v, "isCancelled"),
        alarm: reminder,
        extra: guests,
        href: id,
        ..Event::default()
    })
}

fn push_time(o: &mut String, name: &str, t: i64, e: &Event) {
    let mut s = String::new();
    ics::push_moment(&mut s, t, false);
    let zone = match &e.tz {
        Tz::Zone(z) => z.name,
        _ => "UTC",
    };
    o.push_str(&format!(
        "\"{name}\":{{\"dateTime\":\"{}-{}-{}T{}:{}:{}\",\"timeZone\":\"{zone}\"}}",
        &s[0..4],
        &s[4..6],
        &s[6..8],
        &s[9..11],
        &s[11..13],
        &s[13..15]
    ));
}

const DAYS: [&str; 7] =
    ["sunday", "monday", "tuesday", "wednesday", "thursday", "friday", "saturday"];

/// The rules the app's form can make; others are `None`.
fn recurrence(r: &Rule, e: &Event) -> Option<String> {
    let (y, m, d) = foddi_locale::time::civil_from_days(e.start.div_euclid(DAY));
    let first = DAYS[r.week_start as usize];
    let simple = r.by_month.is_empty() && r.by_month_day.is_empty() && r.by_set_pos.is_empty();
    if !simple || r.by_day.iter().any(|x| x.0 != 0) {
        return None;
    }
    let pattern = match r.freq {
        Freq::Daily if r.by_day.is_empty() => String::from("\"type\":\"daily\""),
        Freq::Weekly => {
            let own = foddi_locale::time::weekday(e.start.div_euclid(DAY));
            let mut days: Vec<u32> = r.by_day.iter().map(|x| x.1).collect();
            if days.is_empty() {
                days.push(own);
            }
            let names: Vec<String> =
                days.iter().map(|d| format!("\"{}\"", DAYS[*d as usize])).collect();
            format!(
                "\"type\":\"weekly\",\"daysOfWeek\":[{}],\"firstDayOfWeek\":\"{first}\"",
                names.join(",")
            )
        }
        Freq::Monthly if r.by_day.is_empty() => {
            format!("\"type\":\"absoluteMonthly\",\"dayOfMonth\":{d}")
        }
        Freq::Yearly if r.by_day.is_empty() => {
            format!("\"type\":\"absoluteYearly\",\"dayOfMonth\":{d},\"month\":{m}")
        }
        _ => return None,
    };
    let start = format!("{y:04}-{m:02}-{d:02}");
    let range = match (r.count, r.until) {
        (Some(n), _) => format!("\"type\":\"numbered\",\"numberOfOccurrences\":{n}"),
        (_, Some((t, _))) => {
            let (y, m, d) = foddi_locale::time::civil_from_days(t.div_euclid(DAY));
            format!("\"type\":\"endDate\",\"endDate\":\"{y:04}-{m:02}-{d:02}\"")
        }
        _ => String::from("\"type\":\"noEnd\""),
    };
    Some(format!(
        "\"recurrence\":{{\"pattern\":{{{pattern},\"interval\":{}}},\"range\":{{{range},\"startDate\":\"{start}\"}}}}",
        r.interval
    ))
}

/// The JSON of `e`: all of it, or what differs from `old`.
pub fn body(e: &Event, old: Option<&Event>) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    let differs = |f: fn(&Event) -> &str| old.is_none_or(|o| f(o) != f(e));
    if differs(|e| &e.title) {
        parts.push(format!("\"subject\":{}", json_quoted(&e.title)));
    }
    if differs(|e| &e.location) {
        parts.push(format!("\"location\":{{\"displayName\":{}}}", json_quoted(&e.location)));
    }
    // Graph gave only the first lines of the notes: they are sent back
    // only when the user changed them.
    if differs(|e| &e.notes) {
        parts.push(format!(
            "\"body\":{{\"contentType\":\"text\",\"content\":{}}}",
            json_quoted(&e.notes)
        ));
    }
    if old.is_none_or(|o| (o.start, o.end, o.all_day, &o.tz) != (e.start, e.end, e.all_day, &e.tz))
    {
        let mut t = String::new();
        push_time(&mut t, "start", e.start, e);
        t.push(',');
        push_time(&mut t, "end", e.end, e);
        parts.push(format!("\"isAllDay\":{},{t}", e.all_day));
    }
    if old.is_none_or(|o| o.alarm != e.alarm) {
        parts.push(match e.alarm {
            Some(m) => format!("\"isReminderOn\":true,\"reminderMinutesBeforeStart\":{m}"),
            None => String::from("\"isReminderOn\":false"),
        });
    }
    if let Some(r) = &e.rule {
        parts.push(recurrence(r, e)?);
    }
    Some(format!("{{{}}}", parts.join(",")))
}

impl Client<'_> {
    fn send(&mut self, method: &str, url: &str, body: &str) -> Result<Vec<u8>, Error> {
        // Next-page addresses come from the answer: the token goes only to
        // Graph itself.
        let host = |u: &str| split(u).map(|(h, p, _)| (h.to_ascii_lowercase(), p));
        if host(url).is_none() || host(url) != host(self.api) {
            return Err(Error::Protocol);
        }
        let mut auth = format!("Bearer {}", self.token);
        let mut headers = alloc::vec![
            ("Authorization", auth.as_str()),
            ("Accept", "application/json"),
            ("Prefer", "outlook.timezone=\"UTC\""),
        ];
        if !body.is_empty() {
            headers.push(("Content-Type", "application/json"));
        }
        let r = self.web.send(method, url, &headers, body.as_bytes());
        wipe(&mut auth);
        r?.ok()
    }

    /// Every item of a list, page after page.
    fn list(&mut self, url: String, mut f: impl FnMut(&[u8])) -> Result<(), Error> {
        let mut next = Some(url);
        for _ in 0..PAGES {
            let Some(url) = next else { return Ok(()) };
            let b = self.send("GET", &url, "")?;
            let items = json::field(&b, "value").ok_or(Error::Protocol)?;
            if !json::items(items, &mut f) {
                return Err(Error::Protocol);
            }
            next = json_field(&b, "@odata.nextLink");
        }
        // More than we read: half a calendar must not pass for all of it.
        if next.is_some() { Err(Error::TooBig) } else { Ok(()) }
    }

    pub fn calendars(&mut self) -> Result<Vec<Remote>, Error> {
        let mut out = Vec::new();
        let url = format!("{}/me/calendars?$top=50&$select=id,name,hexColor,canEdit", self.api);
        self.list(url, |v| {
            if let Some(id) = json_field(v, "id") {
                out.push(Remote {
                    id,
                    name: json_field(v, "name").unwrap_or_default(),
                    color: json_field(v, "hexColor").and_then(|c| color(&c)),
                    read_only: !yes(v, "canEdit"),
                });
            }
        })?;
        Ok(out)
    }

    /// The events of a calendar between two moments (UTC seconds).
    pub fn events(&mut self, calendar: &str, from: i64, to: i64) -> Result<Vec<Event>, Error> {
        let day = |t: i64| {
            let (y, m, d) = foddi_locale::time::civil_from_days(t.div_euclid(DAY));
            format!("{y:04}-{m:02}-{d:02}T00:00:00Z")
        };
        let url = format!(
            "{}/me/calendars/{}/calendarView?startDateTime={}&endDateTime={}&$top=200&$select={FIELDS}",
            self.api,
            uri_encode(calendar),
            day(from),
            day(to)
        );
        let mut out = Vec::new();
        self.list(url, |v| out.extend(event(v)))?;
        Ok(out)
    }

    pub fn create(&mut self, calendar: &str, e: &Event) -> Result<(), Error> {
        let url = format!("{}/me/calendars/{}/events", self.api, uri_encode(calendar));
        let b = body(e, None).ok_or(Error::Denied)?;
        self.send("POST", &url, &b).map(|_| ())
    }

    pub fn update(&mut self, old: &Event, e: &Event) -> Result<(), Error> {
        let url = format!("{}/me/events/{}", self.api, uri_encode(&old.href));
        let b = body(e, Some(old)).ok_or(Error::Denied)?;
        self.send("PATCH", &url, &b).map(|_| ())
    }

    pub fn delete(&mut self, e: &Event) -> Result<(), Error> {
        let url = format!("{}/me/events/{}", self.api, uri_encode(&e.href));
        match self.send("DELETE", &url, "") {
            Ok(_) | Err(Error::NotFound) => Ok(()),
            Err(e) => Err(e),
        }
    }
}
