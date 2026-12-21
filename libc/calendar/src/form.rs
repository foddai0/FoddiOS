//! The form that makes and changes events: what it holds, and how that
//! becomes an [`Event`].

use alloc::string::String;
use alloc::vec::Vec;

use crate::{Calendar, DAY, Event, Freq, Rule, Tz, zone_from_utc};
use foddi_locale::time::{Zone, weekday};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Repeat {
    Never,
    Daily,
    Weekly,
    Monthly,
    Yearly,
    /// A rule the form cannot show; it stays as it is.
    Other,
}

pub const REPEATS: [Repeat; 5] =
    [Repeat::Never, Repeat::Daily, Repeat::Weekly, Repeat::Monthly, Repeat::Yearly];
/// Minutes before the start.
pub const ALARMS: [Option<i32>; 9] =
    [None, Some(0), Some(5), Some(10), Some(15), Some(30), Some(60), Some(120), Some(24 * 60)];

/// The list a field of the form opens.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Drop {
    Repeat,
    Alarm,
    Calendar,
    /// The little month to pick the start's or the end's day.
    StartDay,
    EndDay,
}

/// What is being changed.
#[derive(Clone)]
pub struct Editing {
    pub old: Event,
    /// Only this occurrence of a series (its start in the event's zone).
    pub only: Option<i64>,
}

#[derive(Clone)]
pub struct Form {
    pub title: String,
    pub location: String,
    pub notes: String,
    pub all_day: bool,
    /// Days since 1970, in the zone of the screen; the end day is the last
    /// day, included.
    pub start_day: i64,
    pub end_day: i64,
    pub start_time: String,
    pub end_time: String,
    pub repeat: Repeat,
    pub alarm: Option<i32>,
    pub calendar: u32,
    pub editing: Option<Editing>,
    pub open: Option<Drop>,
    /// The month the little calendar shows.
    pub month: (i64, u32),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Problem {
    /// A time cannot be read.
    Time,
    /// It ends before it starts.
    Order,
}

pub fn time_text(seconds: i64) -> String {
    let m = seconds.rem_euclid(DAY) / 60;
    alloc::format!("{:02}:{:02}", m / 60, m % 60)
}

/// `15`, `1530`, `15:30`, `15.30`, `3pm` as seconds of the day.
pub fn parse_time(s: &str) -> Option<i64> {
    let s = s.trim().to_ascii_lowercase();
    let (body, half) = match s.strip_suffix("pm").map(|b| (b, 12)) {
        Some(x) => (x.0, Some(x.1)),
        None => s.strip_suffix("am").map_or((s.as_str(), None), |b| (b, Some(0))),
    };
    let body = body.trim();
    let (h, m) = match body.split_once([':', '.', ',']) {
        Some((h, m)) if m.len() == 2 => (h, m),
        Some(_) => return None,
        None if body.len() > 2 => body.split_at_checked(body.len() - 2)?,
        None => (body, "0"),
    };
    let digits = |x: &str| x.bytes().all(|c| c.is_ascii_digit()).then(|| x.parse::<i64>().ok())?;
    let (mut h, m) = (digits(h)?, digits(m)?);
    if let Some(add) = half {
        if !(1..=12).contains(&h) {
            return None;
        }
        h = h % 12 + add;
    }
    (h < 24 && m < 60).then_some(h * 3600 + m * 60)
}

impl Form {
    /// A new event of an hour.
    pub fn new(start: i64, all_day: bool, calendar: u32) -> Form {
        let end = if all_day { start } else { start + 3600 };
        Form {
            title: String::new(),
            location: String::new(),
            notes: String::new(),
            all_day,
            start_day: start.div_euclid(DAY),
            end_day: end.div_euclid(DAY),
            start_time: time_text(if all_day { 9 * 3600 } else { start }),
            end_time: time_text(if all_day { 10 * 3600 } else { end }),
            repeat: Repeat::Never,
            alarm: if all_day { None } else { Some(15) },
            calendar,
            editing: None,
            open: None,
            month: (1970, 1),
        }
    }

    /// The form for `e`; with `only`, for that occurrence alone.
    pub fn edit(e: &Event, only: Option<i64>, calendar: u32, here: &Zone) -> Form {
        let start = only.unwrap_or(e.start);
        let end = start + e.end - e.start;
        let show = |t: i64| {
            if e.all_day { t } else { zone_from_utc(here, e.tz.to_utc(t, here)) }
        };
        let (s, t) = (show(start), show(end));
        let mut f = Form::new(s, e.all_day, calendar);
        f.title = e.title.clone();
        f.location = e.location.clone();
        f.notes = e.notes.clone();
        // A whole day ends at the midnight after it.
        f.end_day =
            if e.all_day { (t - 1).div_euclid(DAY).max(f.start_day) } else { t.div_euclid(DAY) };
        if !e.all_day {
            f.end_time = time_text(t);
        }
        f.alarm = e.alarm;
        f.repeat = if only.is_some() { Repeat::Never } else { repeat_of(e) };
        f.editing = Some(Editing { old: e.clone(), only });
        f
    }

    /// Start and end in wall-clock seconds of the screen's zone.
    fn span(&self) -> Result<(i64, i64), Problem> {
        if self.all_day {
            let end = (self.end_day + 1) * DAY;
            let start = self.start_day * DAY;
            return if end > start { Ok((start, end)) } else { Err(Problem::Order) };
        }
        let s = parse_time(&self.start_time).ok_or(Problem::Time)?;
        let e = parse_time(&self.end_time).ok_or(Problem::Time)?;
        let (s, e) = (self.start_day * DAY + s, self.end_day * DAY + e);
        if e >= s { Ok((s, e)) } else { Err(Problem::Order) }
    }

    /// Moves the end along when the start day changes.
    pub fn set_start_day(&mut self, day: i64) {
        self.end_day += day - self.start_day;
        self.start_day = day;
    }

    /// The event the form describes. `uid` is for a new one.
    pub fn event(&self, uid: impl FnOnce() -> String, here: &Zone) -> Result<Event, Problem> {
        let (start, end) = self.span()?;
        let mut e = match &self.editing {
            Some(ed) => {
                let mut e = ed.old.clone();
                if let Some(own) = ed.only {
                    // A copy that stands in for one occurrence.
                    e.end = own + e.end - e.start;
                    e.start = own;
                    e.instead_of = Some((own, e.tz.clone()));
                    e.rule = None;
                    e.except.clear();
                }
                e.sequence += 1;
                e
            }
            None => Event { uid: uid(), tz: Tz::Zone(*here), ..Event::default() },
        };
        e.title = String::from(self.title.trim());
        e.location = String::from(self.location.trim());
        e.notes = self.notes.clone();
        e.alarm = self.alarm;
        // The times stay as they were written unless they were changed, so
        // an event of another zone stays in its zone.
        let before = self
            .editing
            .as_ref()
            .and_then(|ed| Form::edit(&ed.old, ed.only, 0, here).span().ok().map(|s| (s, ed)));
        let same = before
            .as_ref()
            .is_some_and(|(s, ed)| *s == (start, end) && ed.old.all_day == self.all_day);
        if !same {
            if let Some(((old, _), _)) = before
                && e.rule.is_some()
            {
                shift_series(&mut e, old, start, self.all_day, here);
            }
            e.all_day = self.all_day;
            e.tz = if self.all_day { Tz::Floating } else { Tz::Zone(*here) };
            (e.start, e.end) = (start, end);
        }
        match self.repeat {
            Repeat::Other => {}
            r if self
                .editing
                .as_ref()
                .is_some_and(|ed| ed.only.is_none() && repeat_of(&ed.old) == r) => {}
            r => {
                e.rule = rule_of(r);
                e.except.clear();
            }
        }
        Ok(e)
    }
}

/// Moves what is said about single occurrences along with the series.
fn shift_series(e: &mut Event, old: i64, new: i64, all_day: bool, here: &Zone) {
    let was_all_day = e.all_day;
    for (t, tz) in &mut e.except {
        let shown = if was_all_day { *t } else { zone_from_utc(here, tz.to_utc(*t, here)) };
        let moved = shown + new - old;
        *t = if all_day { moved.div_euclid(DAY) * DAY } else { moved };
        *tz = if all_day { Tz::Floating } else { Tz::Zone(*here) };
    }
    // "Every Monday" moved to a Tuesday is every Tuesday.
    if let Some(r) = &mut e.rule
        && r.by_day.len() == 1
        && r.by_day[0] == (0, weekday(old.div_euclid(DAY)))
    {
        r.by_day[0].1 = weekday(new.div_euclid(DAY));
    }
}

fn rule_of(r: Repeat) -> Option<Rule> {
    Some(Rule::new(match r {
        Repeat::Daily => Freq::Daily,
        Repeat::Weekly => Freq::Weekly,
        Repeat::Monthly => Freq::Monthly,
        Repeat::Yearly => Freq::Yearly,
        Repeat::Never | Repeat::Other => return None,
    }))
}

pub fn repeat_of(e: &Event) -> Repeat {
    let Some(r) = &e.rule else { return Repeat::Never };
    let mut plain = r.clone();
    let day = weekday(e.start.div_euclid(DAY));
    if r.freq == Freq::Weekly && r.by_day == [(0, day)] {
        plain.by_day.clear();
    }
    plain.week_start = 1;
    let kind = match r.freq {
        Freq::Daily => Repeat::Daily,
        Freq::Weekly => Repeat::Weekly,
        Freq::Monthly => Repeat::Monthly,
        Freq::Yearly => Repeat::Yearly,
    };
    if rule_of(kind) == Some(plain) { kind } else { Repeat::Other }
}

/// All the parts of the event after the change: what a server keeps as one
/// file. The series, if any, comes first.
pub fn resource(have: &Calendar, new: &Event, here: &Zone) -> Vec<Event> {
    let key = |e: &Event| {
        e.instead_of
            .as_ref()
            .map(|(t, tz)| if e.all_day { t.div_euclid(DAY) * DAY } else { tz.to_utc(*t, here) })
    };
    let mut all: Vec<Event> =
        have.resource(&new.uid).filter(|e| key(e) != key(new)).cloned().collect();
    all.push(new.clone());
    all.sort_by_key(|e| e.instead_of.is_some());
    // A moved series no longer has the occurrences that were changed.
    if let Some(s) = all.first().filter(|e| e.rule.is_some()).cloned()
        && new.instead_of.is_none()
    {
        let one = Calendar { events: alloc::vec![Event { except: Vec::new(), ..s.clone() }] };
        all.retain(|e| {
            let Some((t, tz)) = &e.instead_of else { return true };
            let at = if s.all_day { *t } else { zone_from_utc(here, tz.to_utc(*t, here)) };
            one.occurrences(at, at + 1, here).iter().any(|o| o.start == at)
        });
    } else if new.instead_of.is_none() {
        all.retain(|e| e.instead_of.is_none());
    }
    all
}

/// The next half hour from now, for a new event.
pub fn next_slot(now_wall: i64) -> i64 {
    (now_wall + 1800 - 1).div_euclid(1800) * 1800
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;
    use alloc::vec;
    use foddi_locale::time::days_from_civil;

    fn at(y: i64, m: u32, d: u32, h: i64) -> i64 {
        days_from_civil(y, m, d) * DAY + h * 3600
    }

    fn rome() -> Zone {
        Zone::by_name("Europe/Rome").unwrap()
    }

    #[test]
    fn times_as_people_type_them() {
        for (s, t) in [
            ("9", 9 * 3600),
            ("930", 9 * 3600 + 1800),
            ("15:05", 15 * 3600 + 300),
            ("15.30", 15 * 3600 + 1800),
            (" 3pm ", 15 * 3600),
            ("12am", 0),
            ("12:15 PM", 12 * 3600 + 900),
        ] {
            assert_eq!(parse_time(s), Some(t), "{s}");
        }
        for s in ["", "24", "9:5", "9:60", "13pm", "0am", "-1", "+9", "a", "1234:00", "è", "9è"] {
            assert_eq!(parse_time(s), None, "{s}");
        }
    }

    #[test]
    fn a_new_event() {
        let here = rome();
        let mut f = Form::new(at(2026, 12, 21, 15), false, 1);
        f.title = " Dentist ".to_string();
        let e = f.event(|| "u".to_string(), &here).unwrap();
        assert_eq!((e.title.as_str(), e.uid.as_str()), ("Dentist", "u"));
        assert_eq!((e.start, e.end), (at(2026, 12, 21, 15), at(2026, 12, 21, 16)));
        f.end_time = "14".to_string();
        assert_eq!(f.event(String::new, &here), Err(Problem::Order));
        f.end_time = "x".to_string();
        assert_eq!(f.event(String::new, &here), Err(Problem::Time));
        // The last day of whole days is included.
        f.all_day = true;
        f.end_day += 1;
        let e = f.event(String::new, &here).unwrap();
        assert_eq!((e.end - e.start, e.all_day), (2 * DAY, true));
        assert_eq!(Form::edit(&e, None, 1, &here).end_day, f.end_day);
    }

    fn weekly() -> Event {
        // Mondays at 10 in Rome.
        Event {
            uid: "w".to_string(),
            start: at(2026, 12, 21, 10),
            end: at(2026, 12, 21, 11),
            tz: Tz::Zone(rome()),
            rule: Some(Rule::new(Freq::Weekly)),
            except: vec![(at(2026, 12, 28, 10), Tz::Zone(rome()))],
            ..Event::default()
        }
    }

    #[test]
    fn a_new_title_changes_nothing_else() {
        let here = Zone::by_name("Europe/London").unwrap();
        let old = weekly();
        let mut f = Form::edit(&old, None, 1, &here);
        assert_eq!(f.start_time, "09:00");
        f.title = "New".to_string();
        let e = f.event(String::new, &here).unwrap();
        let same = Event { title: "New".to_string(), sequence: 1, ..old };
        assert_eq!(e, same);
    }

    #[test]
    fn a_moved_series_takes_its_exceptions_along() {
        let here = rome();
        let mut f = Form::edit(&weekly(), None, 1, &here);
        f.set_start_day(f.start_day + 1);
        f.start_time = "12".to_string();
        f.end_time = "13".to_string();
        let e = f.event(String::new, &here).unwrap();
        let c = Calendar { events: vec![e] };
        let days: Vec<i64> = c
            .occurrences(at(2026, 12, 20, 0), at(2027, 1, 10, 0), &here)
            .iter()
            .map(|o| o.start)
            .collect();
        assert_eq!(days, [at(2026, 12, 22, 12), at(2027, 1, 5, 12)]);
    }

    #[test]
    fn one_day_of_a_series() {
        let here = rome();
        let mut c = Calendar { events: vec![weekly()] };
        let own = at(2027, 1, 4, 10);
        let mut f = Form::edit(&c.events[0], Some(own), 1, &here);
        f.start_time = "16".to_string();
        f.end_time = "17".to_string();
        let e = f.event(String::new, &here).unwrap();
        c.events = resource(&c, &e, &here);
        assert_eq!(c.events.len(), 2);
        assert!(c.events[0].rule.is_some());
        let starts = |c: &Calendar| -> Vec<i64> {
            let all = c.occurrences(at(2026, 12, 20, 0), at(2027, 1, 12, 0), &here);
            all.iter().map(|o| o.start).collect()
        };
        assert_eq!(starts(&c), [at(2026, 12, 21, 10), at(2027, 1, 4, 16), at(2027, 1, 11, 10)]);
        // Changing that day again keeps one copy of it.
        let mut f = Form::edit(&c.events[1], None, 1, &here);
        f.title = "Again".to_string();
        let e = f.event(String::new, &here).unwrap();
        c.events = resource(&c, &e, &here);
        assert_eq!((c.events.len(), c.events[1].title.as_str()), (2, "Again"));
        // The series no longer repeats: the changed day goes with it.
        let mut f = Form::edit(&c.events[0], None, 1, &here);
        f.repeat = Repeat::Never;
        let e = f.event(String::new, &here).unwrap();
        c.events = resource(&c, &e, &here);
        assert_eq!(starts(&c), [at(2026, 12, 21, 10)]);
    }
}
