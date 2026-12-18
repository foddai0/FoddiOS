//! What the weather app remembers in `FoddiOS/weather.conf`: the units,
//! the place shown last and the saved places. One setting per line:
//!
//! ```text
//! units=c            (c or f)
//! wind=kmh           (kmh, ms, mph or kn)
//! current=Cagliari|Sardinia, Italy|39.22|9.11
//! place=Cagliari|Sardinia, Italy|39.22|9.11
//! ```
//!
//! Coordinates are kept with two decimals, as they are sent.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;
use libfoddi::fs::Mount;
use libfoddi::println;

use crate::api::{Place, Units, Wind};

const DIR: &str = "FoddiOS";
const PATH: &str = "FoddiOS/weather.conf";
/// Saved places at most.
pub const MAX_PLACES: usize = 12;

#[derive(Default)]
pub struct Config {
    pub units: Option<Units>,
    pub current: Option<Place>,
    pub places: Vec<Place>,
}

fn parse_place(s: &str) -> Option<Place> {
    let mut parts = s.split('|');
    let name = parts.next()?.trim();
    let detail = parts.next()?.trim();
    let lat = parts.next()?.trim().parse::<f64>().ok()?;
    let lon = parts.next()?.trim().parse::<f64>().ok()?;
    if name.is_empty() || !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        return None;
    }
    Some(Place { name: String::from(name), detail: String::from(detail), lat, lon })
}

fn write_place(out: &mut String, key: &str, p: &Place) {
    // The separator cannot appear in a name.
    let clean = |s: &str| s.replace(['|', '\n', '\r'], " ");
    let _ =
        writeln!(out, "{key}={}|{}|{:.2}|{:.2}", clean(&p.name), clean(&p.detail), p.lat, p.lon);
}

pub fn load(disk: &mut Option<Mount>) -> Config {
    let mut cfg = Config::default();
    let Some(m) = disk.as_mut() else { return cfg };
    let Ok(f) = m.open(PATH) else { return cfg };
    let mut buf = alloc::vec![0u8; 8192];
    let n = m.read(&f, 0, &mut buf).unwrap_or(0);
    m.close(f);
    let text = core::str::from_utf8(&buf[..n]).unwrap_or("");
    let mut units = Units::DEFAULT;
    let mut any_units = false;
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        match k.trim() {
            "units" => {
                units.fahrenheit = v.trim() == "f";
                any_units = true;
            }
            "wind" => {
                if let Some(w) = Wind::from_code(v.trim()) {
                    units.wind = w;
                    any_units = true;
                }
            }
            "current" => cfg.current = parse_place(v),
            "place" if cfg.places.len() < MAX_PLACES => {
                if let Some(p) = parse_place(v) {
                    cfg.places.push(p);
                }
            }
            _ => {}
        }
    }
    if any_units {
        cfg.units = Some(units);
    }
    cfg
}

pub fn save(disk: &mut Option<Mount>, units: Units, current: Option<&Place>, places: &[Place]) {
    let Some(m) = disk.as_mut() else { return };
    if let Ok(f) = m.create(DIR, true) {
        m.close(f);
    }
    let mut out = String::new();
    let _ = writeln!(out, "units={}", if units.fahrenheit { "f" } else { "c" });
    let _ = writeln!(out, "wind={}", units.wind.code());
    if let Some(p) = current {
        write_place(&mut out, "current", p);
    }
    for p in places {
        write_place(&mut out, "place", p);
    }
    match m.save(PATH, out.as_bytes()) {
        Ok(()) => println!("weather: settings saved ({} places)", places.len()),
        Err(e) => println!("weather: settings not saved: error {e}"),
    }
}
