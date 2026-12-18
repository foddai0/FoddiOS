//! Weather: forecasts and a live weather map.
//!
//! The Forecast page shows the conditions now (temperature, feels like,
//! wind with its direction and gusts, humidity, pressure, precipitation,
//! UV index, sunrise and sunset), the next 48 hours (temperature curve,
//! rain bars and chances, wind) and the next 10 days. The Map page draws
//! our own map (Natural Earth) with a colour layer (wind, temperature,
//! rain, clouds or pressure) over a 48-hour time line, wind particles that
//! drift with the forecast wind, and the values at any point clicked.
//! Places are looked up by name; the star saves them; the units (°C or
//! °F, km/h, m/s, mph or knots) are remembered.
//!
//! The data comes from Open-Meteo (see `api.rs`); nothing is sent until
//! the user looks up or opens a place, and no location is guessed.
//!
//! Capabilities: 0 = display server endpoint (SEND, client badge),
//! 1 = netd (SEND, a badge of its own), 2 = vfs (SEND).
//! Start arguments: as for the welcome app (language in argument 0).

#![no_std]
#![no_main]

extern crate alloc;

mod api;
mod config;
mod heap;
mod map;
mod net;
mod view;
mod wmo;

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use foddi_gfx::Canvas;
use foddi_gfx::fonts::Fonts;
use foddi_locale::{Lang, tr};
use libfoddi::display::{Display, EventKind, FLAG_DECORATED, LAYER_NORMAL, PLACE_AUTO};
use libfoddi::fs::Mount;
use libfoddi::ipc::{self, Handle};
use libfoddi::println;

use api::{Forecast, Grid, Place, Units};
use map::{BaseMap, Layer, Particles, View};
use net::{FetchError, Server};

libfoddi::entry!(main);

const VFS: Handle = 2;
const FS_BUF: u64 = 0x1800_0000;

pub const W: i32 = 980;
pub const H: i32 = 660;
pub const HEADER_H: i32 = 62;

/// Notification bits: the animation frame, the time line's play step and
/// the periodic refresh.
const FRAME: u64 = 2;
const PLAY: u64 = 4;
const REFRESH: u64 = 8;
const FRAME_MS: u64 = 70;
const PLAY_MS: u64 = 800;
const REFRESH_MS: u64 = 30 * 60 * 1000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Forecast,
    Map,
}

/// How the last request went.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Load {
    Idle,
    Failed(FetchError),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Target {
    Search,
    /// A row of the search results or saved places.
    Result(usize),
    Star,
    Page(usize),
    Units,
    /// In the units popup: temperature (0, 1) and wind (0..4).
    UnitTemp(usize),
    UnitWind(usize),
    Retry,
    Layer(usize),
    ZoomIn,
    ZoomOut,
    Play,
    /// The time line, at an hour.
    Hour(usize),
    /// The "forecast here" button of the map's point card.
    ForecastHere,
    Map,
}

pub struct App {
    pub lang: Lang,
    pub server: Server,
    pub disk: Option<Mount>,
    pub units: Units,
    pub page: Page,
    /// The search field.
    pub query: String,
    pub focused: bool,
    pub caret: bool,
    /// The dropdown under the search field: search results, or the saved
    /// places when the field is empty.
    pub results: Vec<Place>,
    pub searched: bool,
    pub dropdown: bool,
    pub units_open: bool,
    pub place: Option<Place>,
    pub saved: Vec<Place>,
    pub forecast: Option<Forecast>,
    /// When the forecast arrived (Unix seconds).
    pub updated: i64,
    pub load: Load,
    /// First hour shown in the hourly strip.
    pub hour_scroll: usize,
    /// How far the forecast page is scrolled down, in pixels.
    pub page_scroll: i32,
    /// The whole forecast page, taller than the window (`view::page_height`).
    pub page_image: Vec<u32>,
    // The map.
    pub base: BaseMap,
    pub view: View,
    pub layer: Layer,
    pub grid: Option<Grid>,
    /// The view the grid was fetched for.
    pub grid_view: Option<View>,
    pub hour: usize,
    pub playing: bool,
    pub map_load: Load,
    /// The map drawn without particles, for this view, layer and hour.
    pub map_image: Vec<u32>,
    pub map_key: Option<(View, Layer, usize, usize)>,
    pub particles: Particles,
    pub drag: Option<(i32, i32, View)>,
    pub dragged: bool,
    /// The point clicked on the map.
    pub probe: Option<(i32, i32)>,
    pub hover: Option<Target>,
    pub pressed: Option<Target>,
    pub window_focused: bool,
    pub frame_armed: bool,
}

pub fn now() -> i64 {
    (libfoddi::syscall::time_now_ms() / 1000) as i64
}

impl App {
    fn save(&mut self) {
        config::save(&mut self.disk, self.units, self.place.as_ref(), &self.saved);
    }

    /// Fetches the forecast for the current place.
    pub fn refresh(&mut self) {
        let Some(p) = self.place.clone() else { return };
        match api::forecast(&self.server, p.lat, p.lon, self.units) {
            Ok(f) => {
                println!(
                    "weather: forecast for {} ({} hours, {} days)",
                    p.name,
                    f.hours.len(),
                    f.days.len()
                );
                self.hour_scroll = 0;
                self.forecast = Some(f);
                self.updated = now();
                self.load = Load::Idle;
            }
            Err(e) => {
                println!("weather: forecast failed: {e:?}");
                self.load = Load::Failed(e);
            }
        }
    }

    pub fn select(&mut self, p: Place) {
        self.page_scroll = 0;
        println!("weather: place {} ({:.2}, {:.2})", p.name, p.lat, p.lon);
        self.view.lon = p.lon;
        self.view.lat = p.lat;
        self.place = Some(p);
        self.forecast = None;
        self.grid = None;
        self.grid_view = None;
        self.probe = None;
        self.dropdown = false;
        self.focused = false;
        self.query.clear();
        self.refresh();
        self.save();
        if self.page == Page::Map {
            self.ensure_grid();
        }
    }

    pub fn is_saved(&self) -> bool {
        self.place.as_ref().is_some_and(|p| self.saved.iter().any(|s| same(s, p)))
    }

    pub fn toggle_star(&mut self) {
        let Some(p) = self.place.clone() else { return };
        if let Some(i) = self.saved.iter().position(|s| same(s, &p)) {
            self.saved.remove(i);
            println!("weather: place removed");
        } else {
            if self.saved.len() >= config::MAX_PLACES {
                self.saved.remove(0);
            }
            self.saved.push(p);
            println!("weather: place saved");
        }
        self.save();
    }

    pub fn search(&mut self) {
        let q = self.query.trim();
        if q.is_empty() {
            return;
        }
        let lang = if self.lang == Lang::Italian { "it" } else { "en" };
        match api::search(&self.server, q, lang) {
            Ok(r) => {
                println!("weather: found {} places for '{}'", r.len(), q);
                self.results = r;
                self.load = Load::Idle;
            }
            Err(e) => {
                println!("weather: search failed: {e:?}");
                self.results.clear();
                self.load = Load::Failed(e);
            }
        }
        self.searched = true;
        self.dropdown = true;
    }

    /// The rows of the dropdown: the results, or the saved places.
    pub fn dropdown_rows(&self) -> &[Place] {
        if self.query.is_empty() {
            &self.saved
        } else if self.searched {
            &self.results
        } else {
            &[]
        }
    }

    pub fn set_units(&mut self, u: Units) {
        if u == self.units {
            return;
        }
        self.units = u;
        println!("weather: units {} {}", u.temp_symbol(), u.wind.symbol());
        self.save();
        self.refresh();
    }

    // ---- map ----

    /// Fetches the grid when the view left the one it was fetched for, or
    /// zoomed in or out a lot.
    pub fn ensure_grid(&mut self) {
        let v = self.view;
        if let Some(g) = &self.grid
            && let Some(gv) = self.grid_view
        {
            let (n, w, s, e) = v.bounds();
            let inside = n <= g.north && s >= g.south && w >= g.west && e <= g.east;
            let ratio = v.scale / gv.scale;
            if inside && (0.6..1.7).contains(&ratio) {
                return;
            }
        }
        let (n, w, s, e) = v.bounds();
        // A margin, so small pans need no new request.
        let (mh, mw) = ((n - s) * 0.15, (e - w) * 0.15);
        let (n, s) = ((n + mh).min(89.0), (s - mh).max(-89.0));
        let (w, e) = (w - mw, e + mw);
        match api::grid(&self.server, n, w, s, e, 9, 7, Units::DEFAULT) {
            Ok(g) => {
                println!("weather: map grid {}x{}, {} hours", g.cols, g.rows, g.times.len());
                let t = now();
                // Start at the current hour.
                self.hour = g.times.iter().position(|&h| h + 3600 > t).unwrap_or(0);
                self.grid = Some(g);
                self.grid_view = Some(v);
                self.map_load = Load::Idle;
            }
            Err(e) => {
                println!("weather: map data failed: {e:?}");
                self.map_load = Load::Failed(e);
            }
        }
        self.map_key = None;
    }

    pub fn hours(&self) -> usize {
        self.grid.as_ref().map_or(0, |g| g.times.len())
    }

    pub fn set_layer(&mut self, l: Layer) {
        self.layer = l;
        self.map_key = None;
        println!("weather: layer {l:?}");
    }

    pub fn set_hour(&mut self, h: usize) {
        let h = h.min(self.hours().saturating_sub(1));
        if h != self.hour {
            self.hour = h;
            self.map_key = None;
            println!("weather: hour {h}");
        }
    }

    /// Redraws the map image when what it shows changed.
    pub fn render_map(&mut self, f: &Fonts) {
        let key =
            (self.view, self.layer, self.hour, self.grid.as_ref().map_or(0, |g| g.points.len()));
        if self.map_key == Some(key) {
            return;
        }
        let (w, h) = (self.view.w, self.view.h);
        self.map_image.resize((w * h) as usize, 0);
        let mut c = Canvas::new(&mut self.map_image, w, h, w as usize);
        map::draw_base(&mut c, &self.base, &self.view);
        if let Some(g) = &self.grid {
            map::draw_field(&mut c, g, &self.view, self.layer, self.hour);
        }
        map::draw_lines(&mut c, &self.base, &self.view);
        view::draw_cities(&mut c, &f.regular14, &self.base, &self.view);
        self.map_key = Some(key);
        self.particles.reset(self.grid.as_ref(), &self.view, self.hour);
    }

    /// Draws the forecast page, which scrolls, into `page_image`.
    pub fn render_page(&mut self, f: &Fonts) {
        let h = view::page_height(self);
        self.page_scroll = self.page_scroll.clamp(0, h - H);
        let mut image = core::mem::take(&mut self.page_image);
        image.resize((W * h) as usize, 0);
        let mut c = Canvas::new(&mut image, W, h, W as usize);
        view::draw_page(&mut c, f, self);
        self.page_image = image;
    }

    pub fn animating(&self) -> bool {
        self.page == Page::Map
            && self.window_focused
            && self.grid.is_some()
            && self.layer == Layer::Wind
    }
}

fn same(a: &Place, b: &Place) -> bool {
    a.name == b.name && (a.lat - b.lat).abs() < 0.01 && (a.lon - b.lon).abs() < 0.01
}

fn test_server(disk: &mut Option<Mount>) -> bool {
    let Some(m) = disk.as_mut() else { return false };
    match m.open("weather-test-server") {
        Ok(f) => {
            m.close(f);
            true
        }
        Err(_) => false,
    }
}

fn main() -> i32 {
    let lang = Lang::from_index(libfoddi::start_args()[0] & 0xff);
    let Ok(mut d) = Display::connect(0) else { return 1 };
    foddi_gfx::theme::apply(d.appearance);
    let f = Fonts::load();
    let Ok(mut win) = d.create(
        W,
        H,
        PLACE_AUTO,
        PLACE_AUTO,
        LAYER_NORMAL | FLAG_DECORATED,
        tr(lang, "app.weather"),
    ) else {
        return 1;
    };
    let mut disk = Mount::connect(VFS, "disk", FS_BUF).ok();
    let server = if test_server(&mut disk) { Server::TEST } else { Server::REAL };
    let cfg = config::load(&mut disk);
    let view = View { lon: 12.5, lat: 42.0, scale: 32.0, w: W, h: H - HEADER_H };
    let mut app = App {
        lang,
        server,
        disk,
        units: cfg.units.unwrap_or(Units::DEFAULT),
        page: Page::Forecast,
        query: String::new(),
        focused: false,
        caret: true,
        results: Vec::new(),
        searched: false,
        dropdown: false,
        units_open: false,
        place: None,
        saved: cfg.places,
        forecast: None,
        updated: 0,
        load: Load::Idle,
        hour_scroll: 0,
        page_scroll: 0,
        page_image: Vec::new(),
        base: BaseMap::load(),
        view,
        layer: Layer::Wind,
        grid: None,
        grid_view: None,
        hour: 0,
        playing: false,
        map_load: Load::Idle,
        map_image: vec![0; (view.w * view.h) as usize],
        map_key: None,
        particles: Particles::new(libfoddi::syscall::time_now_ms()),
        drag: None,
        dragged: false,
        probe: None,
        hover: None,
        pressed: None,
        window_focused: true,
        frame_armed: false,
    };
    let redraw = |win: &mut libfoddi::display::Surface, d: &Display, app: &mut App| {
        // While the map is dragged its old image is shifted instead.
        if app.page == Page::Map && !app.dragged {
            app.render_map(&f);
        }
        if app.page == Page::Forecast {
            app.render_page(&f);
        }
        let mut c = Canvas::new(win.pixels(), W, H, W as usize);
        view::draw(&mut c, &f, app);
        let _ = d.present_all(win);
    };
    redraw(&mut win, &d, &mut app);
    let _ = d.show(&win, true);
    println!(
        "weather: ready ({}, {} saved places, {} map rings)",
        if server.forecast_host == Server::TEST.forecast_host {
            "test server"
        } else {
            "open-meteo.com"
        },
        app.saved.len(),
        app.base.cities.len()
    );
    if let Some(p) = cfg.current {
        app.place = Some(p.clone());
        app.view.lon = p.lon;
        app.view.lat = p.lat;
        view::draw_busy(&mut win, &d, &f, &app);
        app.refresh();
        redraw(&mut win, &d, &mut app);
    }
    let _ = ipc::notify_after(d.notification, REFRESH, REFRESH_MS);

    loop {
        if app.animating() && !app.frame_armed {
            let _ = ipc::notify_after(d.notification, FRAME, FRAME_MS);
            app.frame_armed = true;
        }
        let Ok(bits) = d.wait() else { return 1 };
        let mut dirty = false;
        if bits & FRAME != 0 {
            app.frame_armed = false;
            if app.animating() {
                app.particles.step();
                dirty = true;
            }
        }
        if bits & PLAY != 0 && app.playing {
            let next = (app.hour + 1) % app.hours().max(1);
            app.set_hour(next);
            let _ = ipc::notify_after(d.notification, PLAY, PLAY_MS);
            dirty = true;
        }
        if bits & REFRESH != 0 {
            let _ = ipc::notify_after(d.notification, REFRESH, REFRESH_MS);
            if app.place.is_some() {
                app.refresh();
                app.grid_view = None;
                if app.page == Page::Map {
                    app.ensure_grid();
                }
                dirty = true;
            }
        }
        while let Some(e) = d.next_event() {
            if e.is(EventKind::Close) {
                println!("weather: closed");
                return 0;
            }
            if e.is(EventKind::AppearanceChanged) {
                foddi_gfx::theme::apply(e.code);
                dirty = true;
                continue;
            }
            if e.is(EventKind::Focus) {
                app.window_focused = e.code != 0;
                dirty = true;
                continue;
            }
            match view::handle(&mut app, &f, &e) {
                view::Effect::None => {}
                view::Effect::Redraw => dirty = true,
                view::Effect::Busy(action) => {
                    view::draw_busy(&mut win, &d, &f, &app);
                    view::run(&mut app, action);
                    dirty = true;
                }
                view::Effect::Play => {
                    let _ = ipc::notify_after(d.notification, PLAY, PLAY_MS);
                    dirty = true;
                }
            }
        }
        if dirty {
            redraw(&mut win, &d, &mut app);
        }
    }
}
