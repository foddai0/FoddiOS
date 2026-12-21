//! Calendars: events and their occurrences ([`Calendar`]), iCalendar files
//! (`ics`), and the messages of the services a calendar can come from:
//! CalDAV servers (`caldav`) and Microsoft Graph (`graph`). No input or
//! output here: the Calendar app gives the connection ([`foddi_online::Web`])
//! and keeps the files.
//!
//! Times are wall-clock seconds since 1970 in the event's own zone
//! ([`Tz`]); [`Calendar::occurrences`] gives them in the zone of the
//! screen.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod caldav;
pub mod form;
pub mod graph;
pub mod ics;
pub mod rule;
#[cfg(test)]
mod tests;
pub mod zone;

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use foddi_locale::time::Zone;

pub use rule::{Freq, Rule};
pub use zone::{Tz, zone_from_utc, zone_to_utc};

pub const DAY: i64 = 86_400;

pub use foddi_online::Error;

/// One `VEVENT`: a single event, a series, or the changed copy of one
/// occurrence of a series.
#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    pub uid: String,
    pub title: String,
    pub location: String,
    pub notes: String,
    /// Wall-clock seconds in `tz`; midnights for whole days.
    pub start: i64,
    /// The end, not included.
    pub end: i64,
    pub tz: Tz,
    pub all_day: bool,
    pub rule: Option<Rule>,
    /// Occurrences taken out of the series (`EXDATE`).
    pub except: Vec<(i64, Tz)>,
    /// The occurrence of the series this replaces (`RECURRENCE-ID`).
    pub instead_of: Option<(i64, Tz)>,
    pub cancelled: bool,
    pub sequence: u32,
    /// Remind this many minutes before the start.
    pub alarm: Option<i32>,
    /// The alarms as they came.
    pub alarms: Vec<String>,
    /// Lines we do not use, kept to be written back (guests, categories).
    pub extra: Vec<String>,
    /// Components we do not use.
    pub parts: String,
    /// Where the event is on its server, and which version.
    pub href: String,
    pub etag: String,
}

impl Default for Event {
    fn default() -> Event {
        Event {
            uid: String::new(),
            title: String::new(),
            location: String::new(),
            notes: String::new(),
            start: 0,
            end: 0,
            tz: Tz::Floating,
            all_day: false,
            rule: None,
            except: Vec::new(),
            instead_of: None,
            cancelled: false,
            sequence: 0,
            alarm: None,
            alarms: Vec::new(),
            extra: Vec::new(),
            parts: String::new(),
            href: String::new(),
            etag: String::new(),
        }
    }
}

/// One time an event takes place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Occurrence {
    /// Index of the event in [`Calendar::events`].
    pub event: usize,
    /// Wall-clock seconds in the zone asked for (midnights for whole days).
    pub start: i64,
    pub end: i64,
    /// The start in UTC seconds.
    pub utc: i64,
    /// The start in the event's own zone: what names it in the series.
    pub own: i64,
}

#[derive(Clone, Debug, Default)]
pub struct Calendar {
    pub events: Vec<Event>,
}

impl Event {
    /// The instant that names an occurrence: UTC seconds, or the day.
    fn key(&self, t: i64, tz: &Tz, here: &Zone) -> i64 {
        if self.all_day { t.div_euclid(DAY) * DAY } else { tz.to_utc(t, here) }
    }

    fn occurrence(&self, index: usize, own: i64, here: &Zone) -> Occurrence {
        let len = self.end - self.start;
        if self.all_day {
            let utc = zone_to_utc(here, own);
            return Occurrence { event: index, start: own, end: own + len, utc, own };
        }
        let utc = self.tz.to_utc(own, here);
        // The end moves with the clock, so an event over a change of the
        // clocks still ends at the hour it says.
        let end = self.tz.to_utc(own + len, here).max(utc);
        Occurrence {
            event: index,
            start: zone_from_utc(here, utc),
            end: zone_from_utc(here, end),
            utc,
            own,
        }
    }

    /// Whether the event has people invited or an organizer.
    pub fn has_guests(&self) -> bool {
        let is = |l: &String, n: &str| {
            l.get(..n.len()).is_some_and(|h| h.eq_ignore_ascii_case(n))
                && matches!(l.as_bytes().get(n.len()), Some(b':' | b';'))
        };
        self.extra.iter().any(|l| is(l, "ATTENDEE") || is(l, "ORGANIZER"))
    }
}

impl Calendar {
    /// The occurrences that touch [`from`, `to`) (wall-clock seconds in
    /// `here`), by start; whole days first within a day.
    pub fn occurrences(&self, from: i64, to: i64, here: &Zone) -> Vec<Occurrence> {
        // The replaced occurrences, to leave out of their series.
        let mut replaced: Vec<(&str, i64)> = self
            .events
            .iter()
            .filter_map(|e| {
                let (t, tz) = e.instead_of.as_ref()?;
                Some((e.uid.as_str(), e.key(*t, tz, here)))
            })
            .collect();
        replaced.sort_unstable();
        let mut out = Vec::new();
        for (i, e) in self.events.iter().enumerate().filter(|(_, e)| !e.cancelled) {
            let mut add = |own: i64| {
                let o = e.occurrence(i, own, here);
                // An event without length still shows.
                if o.start < to && (o.end > from || (o.end == o.start && o.start >= from)) {
                    out.push(o);
                }
            };
            let rule = match &e.rule {
                Some(r) if e.instead_of.is_none() => r,
                _ => {
                    add(e.start);
                    continue;
                }
            };
            let except: Vec<i64> = e.except.iter().map(|(t, tz)| e.key(*t, tz, here)).collect();
            // Zones differ by a day at most.
            let (lo, hi) = (from - (e.end - e.start) - DAY, to + DAY);
            rule.expand(
                e.start,
                lo,
                hi,
                |t| if e.all_day { t } else { e.tz.to_utc(t, here) },
                |t| {
                    let key = e.key(t, &e.tz, here);
                    if !except.contains(&key)
                        && replaced.binary_search(&(e.uid.as_str(), key)).is_err()
                    {
                        add(t);
                    }
                    true
                },
            );
        }
        out.sort_by_key(|o| {
            let e = &self.events[o.event];
            (o.start.div_euclid(DAY), !e.all_day, o.start, o.end, o.event)
        });
        out
    }

    /// Takes the occurrence `own` out of the series of event `index`.
    pub fn remove_occurrence(&mut self, index: usize, own: i64, here: &Zone) {
        let e = &mut self.events[index];
        let tz = e.tz.clone();
        if !e.except.iter().any(|(t, _)| *t == own) {
            e.except.push((own, tz.clone()));
            e.sequence += 1;
        }
        let e = &self.events[index];
        let (uid, key) = (e.uid.clone(), e.key(own, &tz, here));
        self.events.retain(|x| {
            x.uid != uid || x.instead_of.as_ref().is_none_or(|(t, tz)| x.key(*t, tz, here) != key)
        });
    }

    /// Everything about `uid`: the series and its changed occurrences.
    pub fn resource<'a>(&'a self, uid: &'a str) -> impl Iterator<Item = &'a Event> + Clone + 'a {
        self.events.iter().filter(move |e| e.uid == uid)
    }

    pub fn remove(&mut self, uid: &str) {
        self.events.retain(|e| e.uid != uid);
    }

    /// Adds the events of a file: one already here is replaced when the
    /// file's copy is as new or newer. Returns how many were added and how
    /// many replaced.
    pub fn import(&mut self, new: Vec<Event>) -> (usize, usize) {
        let newest = |events: &[Event]| {
            let mut m: BTreeMap<String, u32> = BTreeMap::new();
            for e in events {
                match m.get_mut(&e.uid) {
                    Some(s) => *s = (*s).max(e.sequence),
                    None => {
                        m.insert(e.uid.clone(), e.sequence);
                    }
                }
            }
            m
        };
        let (old, mut uids) = (newest(&self.events), newest(&new));
        // Older copies of what is here are left out.
        uids.retain(|uid, seq| old.get(uid).is_none_or(|o| *o <= *seq));
        let replaced = uids.keys().filter(|u| old.contains_key(*u)).count();
        let added = uids.len() - replaced;
        self.events.retain(|e| !uids.contains_key(&e.uid));
        self.events.extend(new.into_iter().filter(|e| uids.contains_key(&e.uid)));
        (added, replaced)
    }
}
