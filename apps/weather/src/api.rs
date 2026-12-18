//! The weather service: Open-Meteo's forecast and geocoding APIs
//! (https://open-meteo.com/en/docs), free for non-commercial use without
//! a key; the data is under CC BY 4.0 (credited in the app).
//!
//! Coordinates are sent with two decimals (about a kilometre), which is
//! all a forecast needs and says less about where the user is. Units are
//! asked of the service, so the app never converts.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;
use foddi_json as json;

use crate::net::{self, FetchError, Server};

/// The units the user chose.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Units {
    pub fahrenheit: bool,
    pub wind: Wind,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Wind {
    Kmh,
    Ms,
    Mph,
    Knots,
}

impl Wind {
    pub const ALL: [Wind; 4] = [Wind::Kmh, Wind::Ms, Wind::Mph, Wind::Knots];

    fn param(self) -> &'static str {
        match self {
            Wind::Kmh => "kmh",
            Wind::Ms => "ms",
            Wind::Mph => "mph",
            Wind::Knots => "kn",
        }
    }

    pub fn symbol(self) -> &'static str {
        match self {
            Wind::Kmh => "km/h",
            Wind::Ms => "m/s",
            Wind::Mph => "mph",
            Wind::Knots => "kn",
        }
    }

    pub fn code(self) -> &'static str {
        self.param()
    }

    pub fn from_code(s: &str) -> Option<Wind> {
        Wind::ALL.into_iter().find(|w| w.param() == s)
    }

    /// Speeds in this unit per km/h, in thousandths (for colour scales
    /// defined in km/h).
    pub fn per_kmh_milli(self) -> i64 {
        match self {
            Wind::Kmh => 1000,
            Wind::Ms => 278,
            Wind::Mph => 621,
            Wind::Knots => 540,
        }
    }
}

impl Units {
    pub const DEFAULT: Units = Units { fahrenheit: false, wind: Wind::Kmh };

    pub fn temp_symbol(self) -> &'static str {
        if self.fahrenheit { "°F" } else { "°C" }
    }

    pub fn rain_symbol(self) -> &'static str {
        if self.fahrenheit { "in" } else { "mm" }
    }

    fn query(self, out: &mut String) {
        if self.fahrenheit {
            out.push_str("&temperature_unit=fahrenheit&precipitation_unit=inch");
        }
        let _ = write!(out, "&wind_speed_unit={}", self.wind.param());
    }
}

/// A place found by name.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub name: String,
    /// Region and country ("Sardinia, Italy").
    pub detail: String,
    pub lat: f64,
    pub lon: f64,
}

#[derive(Clone, Copy, Default, Debug)]
pub struct Current {
    pub time: i64,
    pub temp: f64,
    pub feels: f64,
    pub humidity: f64,
    pub day: bool,
    pub precipitation: f64,
    pub code: u8,
    pub clouds: f64,
    pub pressure: f64,
    pub wind: f64,
    pub wind_dir: f64,
    pub gusts: f64,
}

#[derive(Clone, Copy, Default, Debug)]
pub struct Hour {
    pub time: i64,
    pub temp: f64,
    pub feels: f64,
    pub rain_chance: f64,
    pub precipitation: f64,
    pub code: u8,
    pub wind: f64,
    pub wind_dir: f64,
    pub gusts: f64,
    pub clouds: f64,
    pub humidity: f64,
    pub day: bool,
}

#[derive(Clone, Copy, Default, Debug)]
pub struct Day {
    pub time: i64,
    pub code: u8,
    pub max: f64,
    pub min: f64,
    pub precipitation: f64,
    pub rain_chance: f64,
    pub wind: f64,
    pub gusts: f64,
    pub wind_dir: f64,
    pub sunrise: i64,
    pub sunset: i64,
    pub uv: f64,
}

#[derive(Clone, Default, Debug)]
pub struct Forecast {
    /// Seconds to add to UTC for the place's local time.
    pub utc_offset: i64,
    pub current: Current,
    pub hours: Vec<Hour>,
    pub days: Vec<Day>,
}

/// One point of the map's grid: hourly values from `start`, one per hour.
#[derive(Clone, Default, Debug)]
pub struct GridPoint {
    pub temp: Vec<f32>,
    pub precipitation: Vec<f32>,
    pub clouds: Vec<f32>,
    pub wind: Vec<f32>,
    pub wind_dir: Vec<f32>,
    pub pressure: Vec<f32>,
}

#[derive(Clone, Default, Debug)]
pub struct Grid {
    pub cols: usize,
    pub rows: usize,
    /// The corners: north-west and south-east, in degrees.
    pub north: f64,
    pub west: f64,
    pub south: f64,
    pub east: f64,
    /// Hour of the first value (Unix time) and the number of hours.
    pub times: Vec<i64>,
    /// Row by row from the north-west corner.
    pub points: Vec<GridPoint>,
}

fn number(v: Option<&[u8]>) -> f64 {
    v.and_then(|b| core::str::from_utf8(b).ok())
        .and_then(|s| s.trim().parse::<f64>().ok())
        .unwrap_or(f64::NAN)
}

fn numbers(v: Option<&[u8]>) -> Vec<f64> {
    let mut out = Vec::new();
    if let Some(arr) = v {
        json::items(arr, |item| out.push(number(Some(item))));
    }
    out
}

fn text(v: Option<&[u8]>) -> String {
    let mut buf = [0u8; 160];
    let n = v.and_then(|b| json::string(b, &mut buf)).unwrap_or(0);
    String::from(core::str::from_utf8(&buf[..n]).unwrap_or(""))
}

/// Writes a coordinate with two decimals ("39.22", "-0.13").
fn coord(out: &mut String, v: f64) {
    let r = foddi_math::round(v * 100.0) as i64;
    let sign = if r < 0 { "-" } else { "" };
    let a = r.unsigned_abs();
    let _ = write!(out, "{sign}{}.{:02}", a / 100, a % 100);
}

fn percent_encode(out: &mut String, s: &str) {
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char)
            }
            _ => {
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
}

/// Places named like `query`, best first.
pub fn search(server: &Server, query: &str, lang: &str) -> Result<Vec<Place>, FetchError> {
    let mut path = String::from("/v1/search?name=");
    percent_encode(&mut path, query.trim());
    let _ = write!(path, "&count=8&language={lang}&format=json");
    let body = net::get(server, server.geocoding_host, &path)?;
    Ok(parse_places(&body))
}

pub fn parse_places(body: &[u8]) -> Vec<Place> {
    let mut out = Vec::new();
    if let Some(results) = json::field(body, "results") {
        json::items(results, |r| {
            let mut detail = text(json::field(r, "admin1"));
            let country = text(json::field(r, "country"));
            if !country.is_empty() {
                if !detail.is_empty() {
                    detail.push_str(", ");
                }
                detail.push_str(&country);
            }
            let p = Place {
                name: text(json::field(r, "name")),
                detail,
                lat: number(json::field(r, "latitude")),
                lon: number(json::field(r, "longitude")),
            };
            if !p.name.is_empty() && !p.lat.is_nan() && !p.lon.is_nan() {
                out.push(p);
            }
        });
    }
    out
}

const CURRENT: &str = "temperature_2m,apparent_temperature,relative_humidity_2m,is_day,precipitation,\
weather_code,cloud_cover,pressure_msl,wind_speed_10m,wind_direction_10m,wind_gusts_10m";
const HOURLY: &str = "temperature_2m,apparent_temperature,precipitation_probability,precipitation,\
weather_code,wind_speed_10m,wind_direction_10m,wind_gusts_10m,cloud_cover,relative_humidity_2m,is_day";
const DAILY: &str = "weather_code,temperature_2m_max,temperature_2m_min,precipitation_sum,\
precipitation_probability_max,wind_speed_10m_max,wind_gusts_10m_max,wind_direction_10m_dominant,\
sunrise,sunset,uv_index_max";
/// Days of forecast.
pub const DAYS: usize = 10;

/// The forecast for one place.
pub fn forecast(server: &Server, lat: f64, lon: f64, units: Units) -> Result<Forecast, FetchError> {
    let mut path = String::from("/v1/forecast?latitude=");
    coord(&mut path, lat);
    path.push_str("&longitude=");
    coord(&mut path, lon);
    let _ = write!(
        path,
        "&current={CURRENT}&hourly={HOURLY}&daily={DAILY}&timezone=auto&timeformat=unixtime&forecast_days={DAYS}"
    );
    units.query(&mut path);
    let body = net::get(server, server.forecast_host, &path)?;
    parse_forecast(&body).ok_or(FetchError::Protocol(200))
}

pub fn parse_forecast(body: &[u8]) -> Option<Forecast> {
    let c = json::field(body, "current")?;
    let f = |k| number(json::field(c, k));
    let current = Current {
        time: f("time") as i64,
        temp: f("temperature_2m"),
        feels: f("apparent_temperature"),
        humidity: f("relative_humidity_2m"),
        day: f("is_day") != 0.0,
        precipitation: f("precipitation"),
        code: f("weather_code") as u8,
        clouds: f("cloud_cover"),
        pressure: f("pressure_msl"),
        wind: f("wind_speed_10m"),
        wind_dir: f("wind_direction_10m"),
        gusts: f("wind_gusts_10m"),
    };
    let h = json::field(body, "hourly")?;
    let col = |k| numbers(json::field(h, k));
    let time = col("time");
    let (temp, feels, chance, precipitation) = (
        col("temperature_2m"),
        col("apparent_temperature"),
        col("precipitation_probability"),
        col("precipitation"),
    );
    let (code, wind, dir, gusts) = (
        col("weather_code"),
        col("wind_speed_10m"),
        col("wind_direction_10m"),
        col("wind_gusts_10m"),
    );
    let (clouds, humidity, is_day) =
        (col("cloud_cover"), col("relative_humidity_2m"), col("is_day"));
    let at = |v: &Vec<f64>, i: usize| v.get(i).copied().unwrap_or(f64::NAN);
    let hours = (0..time.len())
        .map(|i| Hour {
            time: time[i] as i64,
            temp: at(&temp, i),
            feels: at(&feels, i),
            rain_chance: at(&chance, i),
            precipitation: at(&precipitation, i),
            code: at(&code, i) as u8,
            wind: at(&wind, i),
            wind_dir: at(&dir, i),
            gusts: at(&gusts, i),
            clouds: at(&clouds, i),
            humidity: at(&humidity, i),
            day: at(&is_day, i) != 0.0,
        })
        .collect();
    let d = json::field(body, "daily")?;
    let col = |k| numbers(json::field(d, k));
    let time = col("time");
    let (code, max, min, sum) = (
        col("weather_code"),
        col("temperature_2m_max"),
        col("temperature_2m_min"),
        col("precipitation_sum"),
    );
    let (chance, wind, gusts, dir) = (
        col("precipitation_probability_max"),
        col("wind_speed_10m_max"),
        col("wind_gusts_10m_max"),
        col("wind_direction_10m_dominant"),
    );
    let (sunrise, sunset, uv) = (col("sunrise"), col("sunset"), col("uv_index_max"));
    let days = (0..time.len())
        .map(|i| Day {
            time: time[i] as i64,
            code: at(&code, i) as u8,
            max: at(&max, i),
            min: at(&min, i),
            precipitation: at(&sum, i),
            rain_chance: at(&chance, i),
            wind: at(&wind, i),
            gusts: at(&gusts, i),
            wind_dir: at(&dir, i),
            sunrise: at(&sunrise, i) as i64,
            sunset: at(&sunset, i) as i64,
            uv: at(&uv, i),
        })
        .collect();
    let utc_offset = number(json::field(body, "utc_offset_seconds"));
    Some(Forecast {
        utc_offset: if utc_offset.is_nan() { 0 } else { utc_offset as i64 },
        current,
        hours,
        days,
    })
}

const GRID_HOURLY: &str =
    "temperature_2m,precipitation,cloud_cover,wind_speed_10m,wind_direction_10m,pressure_msl";
/// Hours of the map's time line.
pub const GRID_HOURS: usize = 48;

/// Hourly values on a `cols` x `rows` grid over the box, for the map.
#[allow(clippy::too_many_arguments)]
pub fn grid(
    server: &Server,
    north: f64,
    west: f64,
    south: f64,
    east: f64,
    cols: usize,
    rows: usize,
    units: Units,
) -> Result<Grid, FetchError> {
    let mut lats = String::new();
    let mut lons = String::new();
    for r in 0..rows {
        for c in 0..cols {
            if !lats.is_empty() {
                lats.push(',');
                lons.push(',');
            }
            coord(&mut lats, north + (south - north) * r as f64 / (rows - 1) as f64);
            coord(&mut lons, west + (east - west) * c as f64 / (cols - 1) as f64);
        }
    }
    let mut path = String::from("/v1/forecast?latitude=");
    path.push_str(&lats);
    path.push_str("&longitude=");
    path.push_str(&lons);
    let _ = write!(path, "&hourly={GRID_HOURLY}&timeformat=unixtime&forecast_hours={GRID_HOURS}");
    units.query(&mut path);
    let body = net::get(server, server.forecast_host, &path)?;
    let mut g = parse_grid(&body).ok_or(FetchError::Protocol(200))?;
    if g.points.len() != cols * rows {
        return Err(FetchError::Protocol(200));
    }
    (g.cols, g.rows, g.north, g.west, g.south, g.east) = (cols, rows, north, west, south, east);
    Ok(g)
}

/// The answer for several places: an array of forecasts (one object when
/// there is a single place).
pub fn parse_grid(body: &[u8]) -> Option<Grid> {
    let mut g = Grid::default();
    let one = |obj: &[u8], g: &mut Grid| {
        let Some(h) = json::field(obj, "hourly") else { return };
        let col =
            |k| numbers(json::field(h, k)).into_iter().map(|v| v as f32).collect::<Vec<f32>>();
        if g.times.is_empty() {
            g.times = numbers(json::field(h, "time")).into_iter().map(|v| v as i64).collect();
        }
        g.points.push(GridPoint {
            temp: col("temperature_2m"),
            precipitation: col("precipitation"),
            clouds: col("cloud_cover"),
            wind: col("wind_speed_10m"),
            wind_dir: col("wind_direction_10m"),
            pressure: col("pressure_msl"),
        });
    };
    let start = body.iter().position(|b| !b.is_ascii_whitespace())?;
    if body[start] == b'[' {
        json::items(body, |obj| one(obj, &mut g));
    } else {
        one(body, &mut g);
    }
    (!g.points.is_empty()).then_some(g)
}
