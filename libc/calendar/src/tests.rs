use super::*;
use crate::caldav::{feed_address, start_address, subscribe};
use alloc::collections::VecDeque;
use foddi_locale::time::{days_from_civil, utc as fields};
use foddi_online::{Response, Web};

fn rome() -> Zone {
    Zone::by_name("Europe/Rome").unwrap()
}

fn at(y: i64, m: u32, d: u32, h: i64, min: i64) -> i64 {
    days_from_civil(y, m, d) * DAY + h * 3600 + min * 60
}

fn show(t: i64) -> String {
    let d = fields(t);
    format!("{:04}-{:02}-{:02} {:02}:{:02}", d.year, d.month, d.day, d.hour, d.minute)
}

/// The first occurrences of a rule from a start.
fn dates(rule: &str, start: i64, n: usize) -> Vec<String> {
    let mut out = Vec::new();
    let r = Rule::parse(rule).unwrap();
    r.expand(
        start,
        i64::MIN / 4,
        i64::MAX / 4,
        |t| t,
        |t| {
            out.push(show(t)[..10].to_string());
            out.len() < n
        },
    );
    out
}

#[test]
fn rules() {
    let s = at(2026, 12, 21, 9, 0); // a Monday
    assert_eq!(dates("FREQ=DAILY;COUNT=3", s, 9), ["2026-12-21", "2026-12-22", "2026-12-23"]);
    assert_eq!(
        dates("FREQ=WEEKLY;BYDAY=MO,WE;INTERVAL=2", s, 4),
        ["2026-12-21", "2026-12-23", "2027-01-04", "2027-01-06"]
    );
    assert_eq!(dates("FREQ=MONTHLY;BYDAY=-1FR", s, 3), ["2026-12-25", "2027-01-29", "2027-02-26"]);
    assert_eq!(dates("FREQ=MONTHLY;BYDAY=2TU", s, 2), ["2027-01-12", "2027-02-09"]);
    // The 31st only where there is one.
    assert_eq!(
        dates("FREQ=MONTHLY", at(2026, 12, 31, 9, 0), 3),
        ["2026-12-31", "2027-01-31", "2027-03-31"]
    );
    assert_eq!(
        dates("FREQ=MONTHLY;BYMONTHDAY=-1", s, 3),
        ["2026-12-31", "2027-01-31", "2027-02-28"]
    );
    assert_eq!(dates("FREQ=YEARLY", at(2024, 2, 29, 9, 0), 2), ["2024-02-29", "2028-02-29"]);
    assert_eq!(
        dates("FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1", s, 2),
        ["2026-12-31", "2027-01-29"]
    );
    assert_eq!(dates("FREQ=YEARLY;BYMONTH=11;BYDAY=4TH", s, 2), ["2027-11-25", "2028-11-23"]);
    assert_eq!(dates("FREQ=DAILY;UNTIL=20261222", s, 9), ["2026-12-21", "2026-12-22"]);
    // The week starts on the day the rule says (the RFC's own example).
    let t = at(1997, 8, 5, 9, 0);
    assert_eq!(
        dates("FREQ=WEEKLY;INTERVAL=2;COUNT=4;BYDAY=TU,SU;WKST=MO", t, 9),
        ["1997-08-05", "1997-08-10", "1997-08-19", "1997-08-24"]
    );
    assert_eq!(
        dates("FREQ=WEEKLY;INTERVAL=2;COUNT=4;BYDAY=TU,SU;WKST=SU", t, 9),
        ["1997-08-05", "1997-08-17", "1997-08-19", "1997-08-31"]
    );
    // A day that never comes ends.
    assert!(dates("FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=30", s, 1).is_empty());
    for bad in [
        "",
        "FREQ=HOURLY",
        "FREQ=DAILY;INTERVAL=0",
        "FREQ=YEARLY;BYWEEKNO=3",
        "FREQ=WEEKLY;BYDAY=XX",
        "FREQ=WEEKLY;BYDAY=\u{e8}",
    ] {
        assert_eq!(Rule::parse(bad), None, "{bad}");
    }
    for r in [
        "FREQ=WEEKLY;INTERVAL=2;COUNT=4;BYDAY=TU,SU;WKST=SU",
        "FREQ=MONTHLY;UNTIL=20270101T000000Z;BYDAY=-1FR",
    ] {
        assert_eq!(Rule::parse(r).unwrap().write(), r);
    }
}

#[test]
fn a_window_far_from_the_start() {
    let r = Rule::parse("FREQ=WEEKLY;INTERVAL=3").unwrap();
    let start = at(1990, 1, 1, 9, 0);
    let mut all = Vec::new();
    r.expand(
        start,
        start,
        at(2030, 1, 1, 0, 0),
        |t| t,
        |t| {
            all.push(t);
            true
        },
    );
    let (from, to) = (at(2026, 5, 1, 0, 0), at(2026, 9, 1, 0, 0));
    let mut some = Vec::new();
    r.expand(
        start,
        from,
        to,
        |t| t,
        |t| {
            some.push(t);
            true
        },
    );
    assert_eq!(some, all.into_iter().filter(|t| (from..to).contains(t)).collect::<Vec<_>>());
    assert!(some.len() >= 5);
}

const FILE: &str = "\u{feff}BEGIN:VCALENDAR\r\nVERSION:2.0\r\nX-WR-CALNAME:Lavoro\\, ufficio\r\n\
BEGIN:VTIMEZONE\r\nTZID:W. Europe Standard Time\r\nBEGIN:STANDARD\r\nDTSTART:16010101T030000\r\n\
TZOFFSETFROM:+0200\r\nTZOFFSETTO:+0100\r\nRRULE:FREQ=YEARLY;INTERVAL=1;BYDAY=-1SU;BYMONTH=10\r\n\
END:STANDARD\r\nBEGIN:DAYLIGHT\r\nDTSTART:16010101T020000\r\nTZOFFSETFROM:+0100\r\n\
TZOFFSETTO:+0200\r\nRRULE:FREQ=YEARLY;INTERVAL=1;BYDAY=-1SU;BYMONTH=3\r\nEND:DAYLIGHT\r\n\
END:VTIMEZONE\r\n\
BEGIN:VEVENT\r\nUID:a1\r\nSUMMARY:Riunione\\, con un titolo che \r\n continua\r\n\
DTSTART;TZID=\"W. Europe Standard Time\":20270322T100000\r\nDTEND;TZID=\"W. Europe Standard Time\":20270322T113000\r\n\
RRULE:FREQ=WEEKLY;COUNT=4\r\nEXDATE;TZID=W. Europe Standard Time:20270405T100000\r\n\
ATTENDEE;CN=\"Rossi: Anna\":mailto:anna@example.com\r\nX-FODDI-HREF:/evil\r\n\
BEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-PT15M\r\nEND:VALARM\r\nEND:VEVENT\r\n\
BEGIN:VEVENT\r\nUID:a1\r\nRECURRENCE-ID;TZID=W. Europe Standard Time:20270329T100000\r\nSUMMARY:Spostata\r\n\
DTSTART;TZID=W. Europe Standard Time:20270330T160000\r\nDURATION:PT30M\r\nEND:VEVENT\r\n\
BEGIN:VEVENT\r\nUID:b2\r\nSUMMARY:Ferie\r\nDTSTART;VALUE=DATE:20270324\r\nDTEND;VALUE=DATE:20270327\r\nEND:VEVENT\r\n\
BEGIN:VEVENT\r\nUID:broken\r\nSUMMARY:Senza data\r\nEND:VEVENT\r\n\
END:VCALENDAR\r\n";

fn lines(c: &Calendar, from: i64, to: i64) -> Vec<String> {
    c.occurrences(from, to, &rome())
        .iter()
        .map(|o| format!("{} {} {}", show(o.start), show(o.end), c.events[o.event].title))
        .collect()
}

#[test]
fn reads_a_file() {
    let f = ics::parse(FILE, false).unwrap();
    assert_eq!((f.name.as_deref(), f.events.len(), f.skipped), (Some("Lavoro, ufficio"), 3, 1));
    let e = &f.events[0];
    assert_eq!((e.alarm, e.has_guests(), e.href.as_str()), (Some(15), true, ""));
    let c = Calendar { events: f.events };
    let want = [
        "2027-03-22 10:00 2027-03-22 11:30 Riunione, con un titolo che continua",
        "2027-03-24 00:00 2027-03-27 00:00 Ferie",
        "2027-03-30 16:00 2027-03-30 16:30 Spostata",
        "2027-04-12 10:00 2027-04-12 11:30 Riunione, con un titolo che continua",
    ];
    assert_eq!(lines(&c, at(2027, 1, 1, 0, 0), at(2028, 1, 1, 0, 0)), want);
    // The clocks change on 28 March: 10:00 is another moment in UTC.
    let o = c.occurrences(at(2027, 1, 1, 0, 0), at(2028, 1, 1, 0, 0), &rome());
    assert_eq!(
        (show(o[0].utc), show(o[3].utc)),
        ("2027-03-22 09:00".into(), "2027-04-12 08:00".into())
    );
    // The middle of a holiday is part of it.
    assert_eq!(c.occurrences(at(2027, 3, 25, 0, 0), at(2027, 3, 26, 0, 0), &rome()).len(), 1);
    assert_eq!(c.occurrences(at(2027, 3, 27, 0, 0), at(2027, 3, 28, 0, 0), &rome()).len(), 0);
    assert_eq!(ics::parse("hello", false).err(), Some(Error::NotCalendar));
}

#[test]
fn writes_what_it_reads() {
    let f = ics::parse(FILE, false).unwrap();
    let text = ics::write(Some("Lavoro, ufficio"), f.events.iter(), 0, false);
    assert!(text.lines().all(|l| l.len() <= 76), "folded");
    let g = ics::parse(&text, false).unwrap();
    assert_eq!((g.name, g.events, g.skipped), (f.name, f.events, 0));
    assert!(text.contains("CN=\"Rossi: Anna\"") && text.contains("TRIGGER:-PT15M"));
}

#[test]
fn zones_we_write_are_zones_others_read() {
    // Each VTIMEZONE read back as a stranger's agrees with the zone.
    for z in foddi_locale::time::ZONES {
        let raw = Tz::Zone(z).component().unwrap().replace(z.name, "Somewhere/Else");
        let text = format!(
            "BEGIN:VCALENDAR\r\n{raw}BEGIN:VEVENT\r\nUID:x\r\nDTSTART;TZID=Somewhere/Else:20270101T120000\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
        );
        let tz = ics::parse(&text, false).unwrap().events[0].tz.clone();
        assert!(matches!(tz, Tz::Custom(_)));
        for day in 0..800 {
            let wall = at(2027, 1, 1, 12, 0) + day * DAY;
            assert_eq!(tz.to_utc(wall, &rome()), zone_to_utc(&z, wall), "{} day {day}", z.name);
        }
    }
}

#[test]
fn hours_the_clocks_skip_or_repeat() {
    let z = rome();
    assert_eq!(show(zone_to_utc(&z, at(2027, 3, 28, 2, 30))), "2027-03-28 01:30");
    assert_eq!(show(zone_to_utc(&z, at(2027, 10, 31, 2, 30))), "2027-10-31 00:30");
    for t in (at(2027, 1, 1, 0, 0)..at(2028, 1, 1, 0, 0)).step_by(5400) {
        let back = zone_to_utc(&z, zone_from_utc(&z, t));
        assert!(back == t || back == t - 3600);
    }
}

#[test]
fn one_occurrence_out() {
    let mut c = Calendar { events: ics::parse(FILE, false).unwrap().events };
    let (from, to) = (at(2027, 1, 1, 0, 0), at(2028, 1, 1, 0, 0));
    // The changed one, by the time it had in the series.
    c.remove_occurrence(0, at(2027, 3, 29, 10, 0), &rome());
    let l = lines(&c, from, to);
    assert_eq!((c.events.len(), l.len()), (2, 3));
    assert!(!l.iter().any(|x| x.contains("Spostata")));
    let text = ics::write(None, c.events.iter(), 0, false);
    assert_eq!(lines(&Calendar { events: ics::parse(&text, false).unwrap().events }, from, to), l);
}

#[test]
fn imports() {
    let new = || ics::parse(FILE, false).unwrap().events;
    let mut c = Calendar::default();
    assert_eq!(c.import(new()), (2, 0));
    assert_eq!((c.import(new()), c.events.len()), ((0, 2), 3));
    // A newer copy here stays.
    c.events.iter_mut().for_each(|e| e.sequence = 5);
    c.events[0].title = "Mio".into();
    assert_eq!((c.import(new()), c.events[0].title.as_str()), ((0, 0), "Mio"));
}

#[test]
fn own_files_keep_the_server_place() {
    let e = Event {
        uid: "u".into(),
        href: "/c/a,b.ics".into(),
        etag: "\"1;2\"".into(),
        title: "x\ny".into(),
        alarm: Some(10),
        ..Event::default()
    };
    let text = ics::write(None, [&e].into_iter(), 0, true);
    let back = &ics::parse(&text, true).unwrap().events[0];
    assert_eq!(
        (back.href.as_str(), back.etag.as_str(), back.title.as_str(), back.alarm),
        ("/c/a,b.ics", "\"1;2\"", "x\ny", Some(10))
    );
    assert_eq!(ics::parse(&text, false).unwrap().events[0].href, "");
    assert!(!ics::write(None, [&e].into_iter(), 0, false).contains("FODDI-"));
}

#[test]
fn broken_files_do_not_panic() {
    let mut seed = 7u32;
    for _ in 0..4000 {
        let mut b = FILE.as_bytes().to_vec();
        for _ in 0..4 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let i = seed as usize % b.len();
            b[i] = (seed >> 24) as u8;
        }
        if let Ok(f) = ics::parse(&String::from_utf8_lossy(&b), false) {
            Calendar { events: f.events }.occurrences(
                at(2027, 1, 1, 0, 0),
                at(2027, 6, 1, 0, 0),
                &rome(),
            );
        }
    }
}

// ---- servers ----------------------------------------------------------

/// Answers in turn; notes what was asked.
#[derive(Default)]
struct Fake {
    answers: VecDeque<(u16, String, Option<String>)>,
    asked: Vec<String>,
}

impl Fake {
    fn say(mut self, status: u16, body: &str) -> Fake {
        self.answers.push_back((status, body.into(), None));
        self
    }
    fn go(mut self, to: &str) -> Fake {
        self.answers.push_back((301, String::new(), Some(to.into())));
        self
    }
}

impl Web for Fake {
    fn send(
        &mut self,
        m: &str,
        url: &str,
        h: &[(&str, &str)],
        b: &[u8],
    ) -> Result<Response, Error> {
        let h: Vec<String> = h.iter().map(|(k, v)| format!("{k}: {v}")).collect();
        self.asked.push(format!("{m} {url} [{}] {}", h.join("; "), String::from_utf8_lossy(b)));
        let (status, body, location) = self.answers.pop_front().ok_or(Error::Connect)?;
        Ok(Response { status, location, etag: Some("\"f1\"".into()), body: body.into_bytes() })
    }
}

fn multi(items: &[(&str, &str)]) -> String {
    let mut o = String::from("<?xml version='1.0'?><D:multistatus xmlns:D='DAV:' xmlns:C='c'>");
    for (href, props) in items {
        o.push_str(&format!("<D:response><D:href>{href}</D:href><D:propstat><D:prop>{props}</D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat><D:propstat><D:prop><C:calendar-color/></D:prop><D:status>HTTP/1.1 404 Not Found</D:status></D:propstat></D:response>"));
    }
    o + "</D:multistatus>"
}

#[test]
fn finds_calendars() {
    assert_eq!(
        start_address("dav.example.com").unwrap(),
        "https://dav.example.com/.well-known/caldav"
    );
    assert_eq!(
        start_address(" https://dav.example.com/x/ ").unwrap(),
        "https://dav.example.com/x/"
    );
    assert_eq!(start_address("http://dav.example.com/x"), None);
    assert_eq!(feed_address("webcal://a.example/b.ics").unwrap(), "https://a.example/b.ics");
    let cal = "<D:resourcetype><D:collection/><C:calendar/></D:resourcetype>";
    let mut w = Fake::default()
        .go("https://p1.example.com/dav/")
        .say(207, &multi(&[("/dav/", "<D:current-user-principal><D:href>/me/</D:href></D:current-user-principal>")]))
        .say(207, &multi(&[("/me/", "<C:calendar-home-set><D:href>https://p2.example.com/cal/</D:href></C:calendar-home-set>")]))
        .say(207, &multi(&[
            ("/cal/", "<D:resourcetype><D:collection/></D:resourcetype>"),
            ("/cal/home/", &format!("{cal}<D:displayname>Casa &amp; co</D:displayname><X:calendar-color xmlns:X='x'>#FF8800FF</X:calendar-color>")),
            ("/cal/todo/", &format!("{cal}<C:supported-calendar-component-set><C:comp name='VTODO'/></C:supported-calendar-component-set>")),
            ("/cal/team/", &format!("{cal}<D:current-user-privilege-set><D:privilege><D:read/></D:privilege></D:current-user-privilege-set>")),
        ]));
    let home = "https://dav.example.com/.well-known/caldav";
    let mut c = caldav::Client { web: &mut w, home, user: "me", password: "pw" };
    let r = c.discover(home).unwrap();
    assert_eq!(r.len(), 2);
    assert_eq!(
        (r[0].id.as_str(), r[0].name.as_str(), r[0].color, r[0].read_only),
        ("https://p2.example.com/cal/home/", "Casa & co", Some(0xff8800), false)
    );
    assert!(r[1].read_only);
    assert!(w.asked.iter().all(|a| a.contains("Authorization: Basic bWU6cHc=")));
}

#[test]
fn a_password_stays_with_its_site() {
    let home = "https://dav.example.com/x/";
    let mut w = Fake::default().go("https://elsewhere.example.org/");
    let mut c = caldav::Client { web: &mut w, home, user: "me", password: "pw" };
    assert_eq!(c.discover(home).err(), Some(Error::Protocol));
    assert_eq!(w.asked.len(), 1);
    let mut w = Fake::default().say(401, "");
    let mut c = caldav::Client { web: &mut w, home, user: "me", password: "pw" };
    assert_eq!(c.discover(home).err(), Some(Error::SignIn));
}

#[test]
fn follows_a_server() {
    let one = |uid: &str, title: &str| {
        format!(
            "<D:getetag>\"{title}\"</D:getetag><C:calendar-data><![CDATA[BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:{uid}\r\nSUMMARY:{title}\r\nDTSTART:20270101T100000Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n]]></C:calendar-data>"
        )
    };
    let tag = |t: &str| format!("<D:getetag>\"{t}\"</D:getetag>");
    let url = "https://dav.example.com/c/";
    let mut w = Fake::default()
        .say(207, &multi(&[("/c/a.ics", &tag("A")), ("/c/b.ics", &tag("B"))]))
        .say(207, &multi(&[("/c/a.ics", &one("a", "A")), ("/c/b.ics", &one("b", "B"))]))
        // Nothing new, then b changed and a went away.
        .say(207, &multi(&[("/c/a.ics", &tag("A")), ("/c/b.ics", &tag("B"))]))
        .say(207, &multi(&[("/c/b.ics", &tag("B2"))]))
        .say(207, &multi(&[("/c/b.ics", &one("b", "B2"))]))
        // The connection fails half way: the copy stays as it was.
        .say(207, &multi(&[("/c/c.ics", &tag("C"))]))
        .say(204, "")
        .say(412, "")
        .say(201, "")
        .say(404, "");
    let mut have = Calendar::default();
    let mut c = caldav::Client { web: &mut w, home: url, user: "me", password: "pw" };
    assert_eq!(c.sync(url, &mut have, 0), Ok(2));
    assert_eq!(c.sync(url, &mut have, 0), Ok(0));
    assert_eq!(have.events.len(), 2);
    assert_eq!(c.sync(url, &mut have, 0), Ok(2));
    assert_eq!(
        (have.events.len(), have.events[0].title.as_str(), have.events[0].href.as_str()),
        (1, "B2", "/c/b.ics")
    );
    w.answers.insert(1, (500, String::new(), None));
    let mut c = caldav::Client { web: &mut w, home: url, user: "me", password: "pw" };
    assert_eq!(c.sync(url, &mut have, 0), Err(Error::Http(500)));
    assert_eq!(have.events[0].title, "B2");
    assert_eq!(c.put(url, &have.events, 0), Ok(()));
    assert_eq!(c.put(url, &have.events, 0), Err(Error::Changed));
    let new = Event { uid: "n/../1".into(), ..Event::default() };
    assert_eq!(c.put(url, &[new], 0), Ok(()));
    assert_eq!(c.delete(url, &have.events[0]), Ok(()));
    let n = w.asked.len();
    assert!(
        w.asked[n - 4].starts_with("PUT https://dav.example.com/c/b.ics")
            && w.asked[n - 4].contains("If-Match: \"B2\"")
    );
    assert!(
        w.asked[n - 2].starts_with("PUT https://dav.example.com/c/n1.ics")
            && w.asked[n - 2].contains("If-None-Match: *")
    );
    assert!(w.asked[n - 1].starts_with("DELETE https://dav.example.com/c/b.ics"));
}

#[test]
fn published_calendars() {
    let mut w = Fake::default()
        .go("https://b.example.org/x.ics")
        .say(200, FILE)
        .say(304, "")
        .say(200, "<html>");
    let (f, etag) = subscribe(&mut w, "https://a.example/x.ics", "").unwrap().unwrap();
    assert_eq!((f.events.len(), etag.as_str()), (3, "\"f1\""));
    assert!(subscribe(&mut w, "https://a.example/x.ics", &etag).unwrap().is_none());
    assert_eq!(subscribe(&mut w, "https://a.example/x.ics", "").err(), Some(Error::NotCalendar));
    assert!(w.asked.iter().all(|a| !a.contains("Authorization")));
}

#[test]
fn microsoft() {
    let ev = r#"{"id":"E/1=","subject":"Call \u00e8","bodyPreview":"a\r\nb","location":{"displayName":"Teams"},"start":{"dateTime":"2027-01-05T09:00:00.0000000","timeZone":"UTC"},"end":{"dateTime":"2027-01-05T09:30:00.0000000","timeZone":"UTC"},"isAllDay":false,"isCancelled":false,"isReminderOn":true,"reminderMinutesBeforeStart":15,"attendees":[{"type":"required"}]}"#;
    let day = r#"{"id":"E2","subject":"Ferie","start":{"dateTime":"2027-01-06T00:00:00.0000000","timeZone":"UTC"},"end":{"dateTime":"2027-01-07T00:00:00.0000000","timeZone":"UTC"},"isAllDay":true,"isReminderOn":false,"reminderMinutesBeforeStart":15}"#;
    let api = "https://graph.example/v1.0";
    let mut w = Fake::default()
        .say(200, r##"{"value":[{"id":"A=","name":"Calendario","hexColor":"","canEdit":true},{"id":"B","name":"Festivi","hexColor":"#ff0000","canEdit":false}]}"##)
        .say(200, &format!(r#"{{"value":[{ev}],"@odata.nextLink":"https://graph.example/v1.0/next?$skip=1"}}"#))
        .say(200, &format!(r#"{{"value":[{day}]}}"#))
        .say(200, r#"{"value":[],"@odata.nextLink":"https://evil.example/"}"#)
        .say(201, "{}").say(200, "{}").say(204, "");
    let mut g = graph::Client { web: &mut w, api, token: "tk" };
    let c = g.calendars().unwrap();
    assert_eq!(
        (c.len(), c[0].read_only, c[1].read_only, c[1].color),
        (2, false, true, Some(0xff0000))
    );
    let e = g.events("A=", at(2027, 1, 1, 0, 0), at(2027, 2, 1, 0, 0)).unwrap();
    assert_eq!(
        (e[0].title.as_str(), e[0].alarm, e[0].has_guests(), e[0].notes.as_str()),
        ("Call \u{e8}", Some(15), true, "a\nb")
    );
    assert_eq!((e[1].all_day, e[1].alarm), (true, None));
    let cal = Calendar { events: e.clone() };
    assert_eq!(
        lines(&cal, at(2027, 1, 1, 0, 0), at(2027, 2, 1, 0, 0)),
        [
            "2027-01-05 10:00 2027-01-05 10:30 Call \u{e8}",
            "2027-01-06 00:00 2027-01-07 00:00 Ferie"
        ]
    );
    // The token does not follow an address to another host.
    assert_eq!(g.events("A=", 0, 1).err(), Some(Error::Protocol));
    let mut new = Event {
        title: "Palestra".into(),
        start: at(2027, 1, 5, 18, 0),
        end: at(2027, 1, 5, 19, 0),
        tz: Tz::Zone(rome()),
        rule: Rule::parse("FREQ=WEEKLY;BYDAY=TU,TH;COUNT=8"),
        ..Event::default()
    };
    g.create("A=", &new).unwrap();
    let mut moved = e[0].clone();
    moved.start += 3600;
    moved.end += 3600;
    g.update(&e[0], &moved).unwrap();
    g.delete(&e[0]).unwrap();
    new.rule = Rule::parse("FREQ=MONTHLY;BYDAY=-1FR");
    assert_eq!(g.create("A=", &new), Err(Error::Denied));
    let n = w.asked.len();
    assert!(
        w.asked[n - 3].contains(r#""timeZone":"Europe/Rome""#)
            && w.asked[n - 3].contains(r#""daysOfWeek":["tuesday","thursday"]"#)
            && w.asked[n - 3].contains(r#""numberOfOccurrences":8"#)
    );
    // Only what changed: the notes we hold are not all of them.
    assert!(
        w.asked[n - 2].starts_with("PATCH https://graph.example/v1.0/me/events/E%2F1%3D")
            && !w.asked[n - 2].contains("body")
            && w.asked[n - 2].contains("T10:00:00")
    );
}
