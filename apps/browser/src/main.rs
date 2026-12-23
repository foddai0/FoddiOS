//! Browser: opens web pages with FoddiOS's own web engine (`foddi-web`,
//! ADR-0023).
//!
//! Capabilities: 0 = display server endpoint (SEND, client badge), 1 =
//! netd endpoint (SEND and GRANT, a badge of its own). Start arguments:
//! as for the welcome app (language in argument 0).
//!
//! A toolbar with Back, Forward, Reload and the address field (an address
//! or words to search for), the page below it, and a status line that
//! shows where the link under the pointer leads. Pages load over HTTP and
//! HTTPS (TLS 1.3 and 1.2), gzip-compressed or not; their HTML, style
//! sheets and PNG, JPEG and GIF pictures are laid out by the engine.
//! Forms work (text fields, boxes, lists, GET and POST) and cookies are
//! kept while the browser runs. No scripts.

#![no_std]
#![no_main]

extern crate alloc;

mod heap;
mod net;
mod render;

use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::RefCell;
use foddi_gfx::fonts::Fonts;
use foddi_gfx::icon::{self, Icon};
use foddi_gfx::icons;
use foddi_gfx::ui::{self, color};
use foddi_gfx::{Canvas, Rect};
use foddi_image::Image;
use foddi_locale::{Lang, tr, tr_fmt};
use foddi_web::cookie::Jar;
use foddi_web::css;
use foddi_web::fetch;
use foddi_web::form::{self, Control, Method};
use foddi_web::html;
use foddi_web::layout::{self, Page, StyleSource};
use foddi_web::script::{self, NetResponse, PageHost, ScriptSource, Scripts};
use foddi_web::style::Styler;
use foddi_web::text;
use foddi_web::url::{self, Url};
use libfoddi::display::{
    Display, Event, EventKind, FLAG_DECORATED, LAYER_NORMAL, PLACE_AUTO, Surface, key,
};
use libfoddi::ipc::{self, Handle};
use libfoddi::println;

use net::FetchError;
use render::PageFonts;

libfoddi::entry!(main);

const DISPLAY: Handle = 0;

const W: i32 = 1000;
const H: i32 = 620;
const TOOLBAR_H: i32 = 52;
const STATUS_H: i32 = 26;
const SCROLLBAR_W: i32 = 10;
/// The page's viewport in the window.
const VIEW: Rect = Rect::new(0, TOOLBAR_H, W - SCROLLBAR_W, H - TOOLBAR_H - STATUS_H);

/// Parts of the window, for partial redraws.
const TOOLBAR: u32 = 1;
const PAGE: u32 = 2;
const STATUS: u32 = 4;
const ALL: u32 = TOOLBAR | PAGE | STATUS;

const TIMER_CARET: u64 = 1 << 1;
/// A page script's timer may be due.
const TIMER_SCRIPT: u64 = 1 << 2;
/// External scripts fetched per page.
const MAX_SCRIPTS: usize = 32;
const BLINK_MS: u64 = 530;

/// Where words typed in the address field are searched (DuckDuckGo's
/// version for simple browsers, which needs no scripts).
const SEARCH: &str = "https://lite.duckduckgo.com/lite/?q=";
const HOME: &str = "about:home";
/// Most external style sheets loaded for a page.
const MAX_SHEETS: usize = 8;
/// Most pictures loaded for a page, the largest one in pixels, and the
/// most pixels of all of them together (4 bytes each).
const MAX_IMAGES: usize = 24;
const MAX_IMAGE_PIXELS: usize = 4 << 20;
const MAX_PAGE_PIXELS: usize = 12 << 20;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Target {
    Back,
    Forward,
    Reload,
    Address,
}

const BUTTONS: [(Target, Icon); 3] = [
    (Target::Back, icons::ARROW_LEFT),
    (Target::Forward, icons::ARROW_RIGHT),
    (Target::Reload, icons::ROTATE_CW),
];

fn button_rect(i: usize) -> Rect {
    Rect::new(10 + i as i32 * 38, (TOOLBAR_H - 34) / 2, 34, 34)
}

fn address_rect() -> Rect {
    let x = button_rect(BUTTONS.len() - 1).right() + 10;
    Rect::new(x, (TOOLBAR_H - 34) / 2, W - x - 12, 34)
}

struct App<'a> {
    f: &'a Fonts,
    pf: PageFonts<'a>,
    lang: Lang,
    win: Surface,
    /// What the address field shows.
    address: String,
    editing: bool,
    /// The whole address is selected: typing replaces it.
    select_all: bool,
    caret: bool,
    history: Vec<Url>,
    /// Index of the current page in `history`.
    at: usize,
    page: Page,
    /// The page's pictures, in the order of `page.images`.
    images: Vec<Image>,
    /// The page's document and styles, kept so that form controls can
    /// change and the page be laid out again. With scripts, the document
    /// lives in `scripts`.
    doc: Option<html::Document>,
    scripts: Option<Scripts>,
    styler: Option<Styler>,
    /// The text field being typed into.
    focus: Option<usize>,
    jar: Jar,
    /// The URL the page's links are relative to.
    base: Url,
    scroll: i32,
    /// How far the page moved on the screen since it was last shown.
    scrolled: i32,
    /// What the status line says when no link is under the pointer.
    status: String,
    hover_link: Option<String>,
    hover: Option<Target>,
    pressed: Option<Target>,
}

/// What page scripts see of the system: the clock and the console, which
/// goes to the log.
struct ScriptHost {
    /// Console lines this page has logged.
    lines: usize,
}

/// Console lines a page may put in the system log: a page must not crowd
/// the system's own lines out of it.
const MAX_CONSOLE_LINES: usize = 200;

/// A URL for the log: without its query and fragment, which can hold what
/// the user searched for or a token.
fn log_url(url: &str) -> &str {
    url.split(['?', '#']).next().unwrap_or("")
}

impl PageHost for ScriptHost {
    fn now(&mut self) -> f64 {
        libfoddi::syscall::time_now_ms() as f64
    }
    fn console(&mut self, level: &str, text: &str) {
        self.lines += 1;
        if self.lines > MAX_CONSOLE_LINES {
            if self.lines == MAX_CONSOLE_LINES + 1 {
                println!("browser: console: more lines from this page are not logged");
            }
            return;
        }
        let mut t = String::from(text);
        if t.len() > 200 {
            let mut cut = 200;
            while !t.is_char_boundary(cut) {
                cut -= 1;
            }
            t.truncate(cut);
            t.push_str("...");
        }
        println!("browser: console {level}: {t}");
    }
}

/// Requests one turn of the page's scripts may make before the browser
/// stops serving them until the next event or timer.
const MAX_REQUESTS_PER_TURN: usize = 64;

/// Runs the requests the page's scripts made (fetch, XMLHttpRequest), and
/// the ones their answers lead to, under the rules of `foddi_web::fetch`.
fn serve_requests(s: &mut Scripts, jar: &mut Jar) {
    let Some(page) = Url::parse(s.url()) else { return };
    let mut served = 0;
    while s.has_requests() {
        for url in s.take_module_requests() {
            served += 1;
            let answer = if served > MAX_REQUESTS_PER_TURN {
                Err(String::from("too many requests"))
            } else {
                load_module(&page, &url, jar)
            };
            match &answer {
                Ok(t) => println!("browser: module {} ({} bytes)", log_url(&url), t.len()),
                Err(why) => println!("browser: module {} failed: {why}", log_url(&url)),
            }
            s.module_loaded(&url, answer.as_deref().map_err(|e| e.as_str()));
        }
        for r in s.take_requests() {
            served += 1;
            let answer = if served > MAX_REQUESTS_PER_TURN {
                NetResponse::Failed(String::from("too many requests"))
            } else {
                serve_one(&page, &r, jar)
            };
            if let NetResponse::Failed(why) = &answer {
                println!("browser: script request {} {} failed: {why}", r.method, log_url(&r.url));
            } else {
                println!("browser: script request {} {}", r.method, log_url(&r.url));
            }
            s.respond(r.id, answer);
        }
    }
}

/// Fetches a module's source: in CORS mode like a script's `fetch`, and
/// only with a JavaScript MIME type (HTML section 8.1.4.2, "fetch a single
/// module script").
fn load_module(page: &Url, url: &str, jar: &mut Jar) -> Result<String, String> {
    let r = script::NetRequest {
        id: 0,
        method: String::from("GET"),
        url: String::from(url),
        headers: Vec::new(),
        body: None,
    };
    let plan = fetch::plan(page, &r).map_err(String::from)?;
    let req = net::Request {
        method: "GET",
        body: &[],
        content_type: None,
        accept: "*/*",
        headers: &plan.headers,
        cookies: net::Cookies::SameOrigin(page),
    };
    let f = net::fetch(&plan.url, &req, jar).map_err(|e| match e {
        net::FetchError::Refused(why) => String::from(why),
        e => format!("{e:?}"),
    })?;
    if f.status != 200 || f.truncated || f.body.len() > script::MAX_SCRIPT {
        return Err(format!("status {}", f.status));
    }
    if fetch::readable(page, &f.url, &f.headers).is_none() {
        return Err(String::from("blocked by the same-origin policy"));
    }
    if !matches!(
        f.mime.as_str(),
        "text/javascript"
            | "application/javascript"
            | "application/x-javascript"
            | "text/ecmascript"
    ) {
        return Err(format!("not a JavaScript MIME type ({})", f.mime));
    }
    Ok(text::decode(&f.body, f.charset.as_deref()))
}

fn serve_one(page: &Url, r: &script::NetRequest, jar: &mut Jar) -> NetResponse {
    let plan = match fetch::plan(page, r) {
        Ok(p) => p,
        Err(why) => return NetResponse::Failed(String::from(why)),
    };
    let body = r.body.as_deref().unwrap_or("").as_bytes();
    let req = net::Request {
        method: &plan.method,
        body,
        content_type: plan.content_type.as_deref(),
        accept: &plan.accept,
        headers: &plan.headers,
        cookies: net::Cookies::SameOrigin(page),
    };
    match net::fetch(&plan.url, &req, jar) {
        Ok(f) if f.truncated => NetResponse::Failed(String::from("answer too large")),
        Ok(f) => match fetch::readable(page, &f.url, &f.headers) {
            Some(headers) => NetResponse::Done {
                status: f.status,
                url: f.url.to_text(),
                headers,
                text: text::decode(&f.body, f.charset.as_deref()),
            },
            None => NetResponse::Failed(String::from("blocked by the same-origin policy")),
        },
        Err(net::FetchError::Refused(why)) => NetResponse::Failed(String::from(why)),
        Err(e) => NetResponse::Failed(format!("{e:?}")),
    }
}

/// The page's document, wherever it lives.
fn page_doc<'a>(
    doc: &'a Option<html::Document>,
    scripts: &'a Option<Scripts>,
) -> Option<&'a html::Document> {
    match scripts {
        Some(s) => Some(s.doc()),
        None => doc.as_ref(),
    }
}

fn page_doc_mut<'a>(
    doc: &'a mut Option<html::Document>,
    scripts: &'a mut Option<Scripts>,
) -> Option<&'a mut html::Document> {
    match scripts {
        Some(s) => Some(s.doc_mut()),
        None => doc.as_mut(),
    }
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}

/// The look of the browser's own pages.
const OWN_CSS: &str = "body { margin: 0; background: #f6f5f3; color: #1f1d1a } \
    .wrap { max-width: 640px; margin: 0 auto; padding: 40px 24px } \
    h1 { font-size: 28px; margin: 0 0 12px } p { margin: 0 0 12px; color: #4a4740 } \
    .note { font-size: 14px; color: #7a766d } \
    ul { padding-left: 24px } li { margin: 6px 0 } a[href] { color: #c25a17 } \
    .detail { font-family: monospace; font-size: 14px; color: #7a766d }";

fn own_page(title: &str, body: &str) -> String {
    format!(
        "<!doctype html><html><head><title>{}</title><style>{OWN_CSS}</style></head>\
         <body><div class=wrap>{body}</div></body></html>",
        escape(title)
    )
}

impl App<'_> {
    fn home_page(&self) -> String {
        let l = self.lang;
        let sites = [
            ("https://it.wikipedia.org/", "Wikipedia (italiano)"),
            ("https://en.wikipedia.org/", "Wikipedia (English)"),
            ("https://lite.duckduckgo.com/lite/", "DuckDuckGo Lite"),
            ("https://example.com/", "example.com"),
        ];
        let mut list = String::new();
        for (href, name) in sites {
            list.push_str(&format!("<li><a href=\"{href}\">{name}</a></li>"));
        }
        own_page(
            tr(l, "browser.home.title"),
            &format!(
                "<h1>{}</h1><p>{}</p><p class=note>{}</p><h3>{}</h3><ul>{list}</ul>",
                escape(tr(l, "browser.home.title")),
                escape(tr(l, "browser.home.intro")),
                escape(tr(l, "browser.home.note")),
                escape(tr(l, "browser.home.sites")),
            ),
        )
    }

    fn error_page(&self, url: &Url, e: &FetchError) -> String {
        let l = self.lang;
        let mut buf = [0u8; 512];
        let (what, hint) = match e {
            FetchError::NoNetwork => (String::from(tr(l, "browser.error.offline")), ""),
            FetchError::NotFound => {
                (tr_fmt(l, "browser.error.notfound", &url.host, &mut buf).to_string(), "")
            }
            FetchError::Connect(code) => {
                (tr_fmt(l, "browser.error.connect", &format!("{code}"), &mut buf).to_string(), "")
            }
            FetchError::Tls(t) => (
                tr_fmt(l, "browser.error.tls", &format!("{t}"), &mut buf).to_string(),
                tr(l, "browser.error.tls_hint"),
            ),
            FetchError::Protocol => (String::from(tr(l, "browser.error.protocol")), ""),
            FetchError::TooManyRedirects => (String::from(tr(l, "browser.error.redirects")), ""),
            // Only scripts' requests are refused; pages never are.
            FetchError::Refused(_) => (String::from(tr(l, "browser.error.protocol")), ""),
        };
        own_page(
            tr(l, "browser.error.title"),
            &format!(
                "<h1>{}</h1><p>{}</p><p class=note>{}</p><p class=detail>{}</p>",
                escape(tr(l, "browser.error.title")),
                escape(&what),
                escape(hint),
                escape(&url.to_text()),
            ),
        )
    }

    // ---- loading ------------------------------------------------------------

    /// Opens `url` and, with `record`, adds it to the history.
    fn open(&mut self, d: &Display, url: Url, record: bool) {
        self.open_with(d, url, record, &net::Request::get(net::ACCEPT_PAGE));
    }

    /// Opens `url` with a given request (a form's POST).
    fn open_with(&mut self, d: &Display, url: Url, record: bool, req: &net::Request) {
        // A link to another part of the same page only scrolls.
        let current = self.history.get(self.at);
        if let (Some(cur), Some(frag)) = (current, &url.fragment)
            && cur.without_fragment() == url.without_fragment()
            && record
        {
            if let Some(y) = self.page.anchor(frag) {
                self.scroll_to(y);
            }
            self.push_history(url);
            self.present(d);
            return;
        }
        if record {
            self.push_history(url.clone());
        }
        self.address = url.to_text();
        self.editing = false;
        self.hover_link = None;
        let mut buf = [0u8; 256];
        self.status = tr_fmt(self.lang, "browser.loading", &url.host_port(), &mut buf).to_string();
        self.present(d);
        println!("browser: loading {}", url.to_text());
        let t0 = libfoddi::syscall::uptime_ms();

        let (source, base, cut, status) = if url.scheme == "about" {
            (self.home_page(), url.clone(), false, 200)
        } else {
            match net::fetch(&url, req, &mut self.jar) {
                Ok(r) => {
                    let decoded = text::decode(&r.body, r.charset.as_deref());
                    let src = if r.mime.contains("html") || r.mime.is_empty() {
                        decoded
                    } else if r.mime.starts_with("text/")
                        || r.mime.ends_with("json")
                        || r.mime.ends_with("xml")
                    {
                        format!("<pre style='margin:8px'>{}</pre>", escape(&decoded))
                    } else {
                        let mut b = [0u8; 256];
                        own_page(
                            tr(self.lang, "browser.error.title"),
                            &format!(
                                "<h1>{}</h1>",
                                escape(tr_fmt(self.lang, "browser.error.type", &r.mime, &mut b))
                            ),
                        )
                    };
                    (src, r.url, r.truncated, r.status)
                }
                Err(e) => {
                    println!("browser: cannot load {}: {e:?}", url.to_text());
                    (self.error_page(&url, &e), url.clone(), false, 0)
                }
            }
        };
        // Redirects change the address shown.
        if base.without_fragment() != url.without_fragment() {
            if let Some(h) = self.history.get_mut(self.at) {
                *h = base.clone();
            }
            self.address = base.to_text();
        }
        let doc = html::parse(&source);
        drop(source);
        // Scripts get the document's own URL: its origin decides what
        // their requests may reach, so `<base href>` must not change it.
        let page_url = base.clone();
        let mut base = base;
        if let Some(b) = layout::base_href(&doc).and_then(|h| base.join(&h)) {
            base = b;
        }
        self.doc = None;
        self.scripts = None;
        let scripts = if base.scheme == "about" {
            Err(doc)
        } else {
            self.run_scripts(d, doc, &base, &page_url)
        };
        let (doc, scripts) = match scripts {
            Ok(s) => (None, Some(s)),
            Err(doc) => (Some(doc), None),
        };
        let doc_ref = page_doc(&doc, &scripts).expect("page document");
        let width = VIEW.w;
        let mut sheets = Vec::new();
        let mut external = 0;
        for s in layout::style_sources(doc_ref, width) {
            match s {
                StyleSource::Inline(t) => sheets.push(css::parse(&t, width)),
                StyleSource::External(href) => {
                    if external >= MAX_SHEETS || base.scheme == "about" {
                        continue;
                    }
                    let Some(u) = base.join(&href) else { continue };
                    external += 1;
                    if let Ok(r) =
                        net::fetch(&u, &net::Request::get(net::ACCEPT_PAGE), &mut self.jar)
                        && r.status == 200
                    {
                        let t = text::decode(&r.body, r.charset.as_deref());
                        sheets.push(css::parse(&t, width));
                    }
                }
            }
        }
        let styler = Styler::new(sheets, width);
        let loaded =
            if base.scheme == "about" { Vec::new() } else { self.load_images(d, doc_ref, &base) };
        let sizes = |src: &str| {
            loaded.iter().find(|(s, _)| s == src).map(|(_, i)| (i.width as i32, i.height as i32))
        };
        self.page = layout::layout_with_images(doc_ref, &styler, width, &self.pf, &sizes);
        // Keep the pictures the page shows, in its order.
        let mut loaded = loaded;
        self.images = self
            .page
            .images
            .iter()
            .map(|src| {
                let i = loaded.iter().position(|(s, _)| s == src).unwrap();
                loaded.swap_remove(i).1
            })
            .collect();
        self.base = base.clone();
        self.focus = None;
        let title = doc_ref.title();
        let title = if title.is_empty() { base.host.clone() } else { title };
        // "Browser - page title": the shell knows its windows by the name
        // at the start, and titles hold 32 bytes.
        let mut full = format!("{} - {}", tr(self.lang, "app.browser"), title);
        while full.len() > 32 {
            full.pop();
        }
        let _ = d.set_title(&self.win, &full);
        self.scroll = 0;
        if let Some(y) = base.fragment.as_deref().and_then(|f| self.page.anchor(f)) {
            self.scroll_to(y);
        }
        self.status = if cut { String::from(tr(self.lang, "browser.cut")) } else { String::new() };
        println!(
            "browser: loaded {} (status {status}, {} items, {} links, {} images, height {}, {} ms, title '{title}')",
            base.to_text(),
            self.page.items.len(),
            self.page.links.len(),
            self.images.len(),
            self.page.height,
            libfoddi::syscall::uptime_ms() - t0,
        );
        self.doc = doc;
        self.scripts = scripts;
        self.styler = Some(styler);
        self.present(d);
        self.arm_script_timer(d);
    }

    /// Runs the page's scripts (inline and fetched, in order) and its load
    /// events. Gives the document back when it has no scripts.
    fn run_scripts(
        &mut self,
        d: &Display,
        doc: html::Document,
        base: &Url,
        page_url: &Url,
    ) -> Result<Scripts, html::Document> {
        if doc.elements_named("script").is_empty() {
            return Err(doc);
        }
        let host: Rc<RefCell<dyn PageHost>> = Rc::new(RefCell::new(ScriptHost { lines: 0 }));
        let lang = if self.lang == Lang::Italian { "it-IT" } else { "en-US" };
        let mut s = Scripts::new(doc, &page_url.to_text(), lang, host);
        let t0 = libfoddi::syscall::uptime_ms();
        let mut fetched = 0;
        let sources = s.sources();
        let count = sources.len();
        for src in sources {
            match src {
                ScriptSource::Inline(t) => s.run(&t),
                ScriptSource::Module(t) => s.run_module(&t),
                ScriptSource::ImportMap(t) => s.import_map(&t),
                ScriptSource::ModuleExternal(href) => {
                    if let Some(u) = base.join(&href) {
                        s.run_module_url(&u.to_text());
                    }
                }
                ScriptSource::External(href) => {
                    let Some(u) = base.join(&href) else { continue };
                    if !matches!(u.scheme.as_str(), "http" | "https") || fetched >= MAX_SCRIPTS {
                        continue;
                    }
                    fetched += 1;
                    let mut buf = [0u8; 256];
                    let what = format!("{fetched}");
                    self.status = tr_fmt(self.lang, "browser.scripts", &what, &mut buf).to_string();
                    self.present_parts(d, STATUS);
                    match net::fetch(&u, &net::Request::get("*/*"), &mut self.jar) {
                        Ok(r)
                            if r.status == 200
                                && !r.truncated
                                && r.body.len() <= script::MAX_SCRIPT =>
                        {
                            let t = text::decode(&r.body, r.charset.as_deref());
                            s.run(&t);
                        }
                        Ok(r) => println!(
                            "browser: script {} not run (status {})",
                            u.to_text(),
                            r.status
                        ),
                        Err(e) => println!("browser: script {} not loaded: {e:?}", u.to_text()),
                    }
                }
            }
        }
        // Modules (and what scripts fetch while the page loads) come
        // before the load events, as deferred scripts do.
        serve_requests(&mut s, &mut self.jar);
        s.loaded();
        serve_requests(&mut s, &mut self.jar);
        let _ = s.take_dirty();
        println!(
            "browser: ran {count} scripts ({fetched} fetched) in {} ms",
            libfoddi::syscall::uptime_ms() - t0
        );
        Ok(s)
    }

    /// Asks to be woken when the page's next timer is due.
    fn arm_script_timer(&self, d: &Display) {
        let Some(due) = self.scripts.as_ref().and_then(|s| s.next_timer()) else { return };
        let now = libfoddi::syscall::time_now_ms() as f64;
        let wait = (due - now).clamp(1.0, 3_600_000.0) as u64;
        let _ = ipc::notify_after(d.notification, TIMER_SCRIPT, wait);
    }

    /// Runs the page's due timers and shows what they changed.
    fn script_timers(&mut self, d: &Display) {
        let Some(s) = self.scripts.as_mut() else { return };
        s.run_timers(64);
        serve_requests(s, &mut self.jar);
        if s.take_dirty() {
            self.relayout();
            self.present_parts(d, PAGE);
        }
        self.arm_script_timer(d);
    }

    /// Sends a click to the page's scripts; returns whether they cancelled
    /// the default action.
    fn script_click(&mut self, d: &Display, node: usize) -> bool {
        let Some(s) = self.scripts.as_mut() else { return false };
        let prevented = s.event(node, "click");
        serve_requests(s, &mut self.jar);
        if s.take_dirty() {
            self.relayout();
            self.present_parts(d, PAGE);
        }
        self.arm_script_timer(d);
        prevented
    }

    /// Lays the page out again after a form control changed.
    fn relayout(&mut self) {
        let (Some(doc), Some(styler)) = (page_doc(&self.doc, &self.scripts), &self.styler) else {
            return;
        };
        let images = core::mem::take(&mut self.images);
        let srcs = core::mem::take(&mut self.page.images);
        let sizes = |src: &str| {
            let i = srcs.iter().position(|s| s == src)?;
            images.get(i).map(|im| (im.width as i32, im.height as i32))
        };
        let page = layout::layout_with_images(doc, styler, VIEW.w, &self.pf, &sizes);
        // The pictures, in the new page's order.
        let mut images: Vec<Option<Image>> = images.into_iter().map(Some).collect();
        self.images = page
            .images
            .iter()
            .filter_map(|src| srcs.iter().position(|s| s == src).and_then(|i| images[i].take()))
            .collect();
        self.page = page;
        self.scroll_to(self.scroll);
    }

    /// Sends the form that `from` (a submit button or a text field)
    /// belongs to.
    fn submit(&mut self, d: &Display, from: usize) {
        let Some(doc) = page_doc(&self.doc, &self.scripts) else { return };
        let Some(sub) = form::submit(doc, from) else { return };
        let target = if sub.action.is_empty() {
            Some(self.base.clone())
        } else {
            self.base.join(&sub.action)
        };
        let Some(mut target) = target else { return };
        if !matches!(target.scheme.as_str(), "http" | "https") {
            return;
        }
        target.fragment = None;
        match sub.method {
            Method::Get => {
                let path = target.path.split('?').next().unwrap_or("/");
                target.path = format!("{path}?{}", sub.data);
                println!("browser: submit GET {}", target.to_text());
                self.open(d, target, true);
            }
            Method::Post => {
                println!("browser: submit POST {} ({} bytes)", target.to_text(), sub.data.len());
                let req = net::Request {
                    method: "POST",
                    body: sub.data.as_bytes(),
                    content_type: Some("application/x-www-form-urlencoded"),
                    accept: net::ACCEPT_PAGE,
                    headers: &[],
                    cookies: net::Cookies::All,
                };
                self.open_with(d, target, true, &req);
            }
        }
    }

    /// A click on a form control.
    fn use_control(&mut self, d: &Display, node: usize) {
        let Some(doc) = page_doc_mut(&mut self.doc, &mut self.scripts) else { return };
        let Some(kind) = form::control(doc, node) else { return };
        let name = doc.element(node).and_then(|e| e.attr("name")).unwrap_or("").to_string();
        match kind {
            Control::Text | Control::TextArea => {
                println!("browser: field '{name}'");
                self.focus = Some(node);
                self.editing = false;
                self.present_parts(d, TOOLBAR | PAGE);
            }
            Control::Checkbox | Control::Radio => {
                form::toggle(doc, node);
                println!("browser: checked '{name}'");
                self.focus = None;
                self.relayout();
                self.present_parts(d, PAGE);
            }
            Control::Select => {
                form::select_next(doc, node);
                self.focus = None;
                self.relayout();
                self.present_parts(d, PAGE);
            }
            Control::Submit => self.submit(d, node),
            Control::Reset | Control::Button => {}
        }
    }

    /// A key while a text field has the focus.
    fn field_key(&mut self, d: &Display, node: usize, k: u32) {
        let Some(doc) = page_doc_mut(&mut self.doc, &mut self.scripts) else { return };
        let textarea = form::control(doc, node) == Some(Control::TextArea);
        let mut value = form::text_value(doc, node);
        match k {
            key::ESCAPE => {
                self.focus = None;
                self.present_parts(d, PAGE);
                return;
            }
            key::ENTER if !textarea => {
                self.focus = None;
                let from = form::default_button(doc, node).unwrap_or(node);
                return self.submit(d, from);
            }
            key::ENTER => value.push('\n'),
            key::BACKSPACE => {
                value.pop();
            }
            _ => {
                let Some(ch) = char::from_u32(k).filter(|c| !c.is_control() && k < 0xe000) else {
                    return;
                };
                if value.len() >= 4096 {
                    return;
                }
                value.push(ch);
            }
        }
        form::set_text_value(doc, node, &value);
        self.relayout();
        self.present_parts(d, PAGE);
    }

    /// Fetches and decodes the page's pictures (PNG, JPEG and GIF), within
    /// the limits on their number and size. Returns them by `src`.
    fn load_images(
        &mut self,
        d: &Display,
        doc: &html::Document,
        base: &Url,
    ) -> Vec<(String, Image)> {
        let mut out: Vec<(String, Image)> = Vec::new();
        let mut pixels = 0;
        let sources = layout::image_sources(doc);
        let total = sources.len().min(MAX_IMAGES);
        for (i, src) in sources.into_iter().take(MAX_IMAGES).enumerate() {
            let Some(u) = base.join(&src) else { continue };
            if !matches!(u.scheme.as_str(), "http" | "https") {
                continue;
            }
            // Formats that cannot be shown yet are not fetched at all.
            let path = u.path.split(['?', '#']).next().unwrap_or("").to_ascii_lowercase();
            if [".webp", ".svg", ".avif", ".ico"].iter().any(|e| path.ends_with(e)) {
                continue;
            }
            let mut buf = [0u8; 256];
            let what = format!("{}/{total}", i + 1);
            self.status = tr_fmt(self.lang, "browser.images", &what, &mut buf).to_string();
            self.present_parts(d, STATUS);
            let Ok(r) = net::fetch(&u, &net::Request::get(net::ACCEPT_IMAGE), &mut self.jar) else {
                continue;
            };
            if r.status != 200 || r.truncated {
                continue;
            }
            let room = MAX_IMAGE_PIXELS.min(MAX_PAGE_PIXELS - pixels);
            match foddi_image::decode(&r.body, room) {
                Ok(img) => {
                    pixels += img.pixels.len();
                    println!("browser: image {} ({}x{})", u.to_text(), img.width, img.height);
                    out.push((src, img));
                }
                Err(e) => println!("browser: image {} not shown: {e:?}", u.to_text()),
            }
        }
        out
    }

    fn push_history(&mut self, url: Url) {
        if !self.history.is_empty() {
            self.history.truncate(self.at + 1);
        }
        self.history.push(url);
        if self.history.len() > 100 {
            self.history.remove(0);
        }
        self.at = self.history.len() - 1;
    }

    fn go(&mut self, d: &Display, delta: isize) {
        let next = self.at as isize + delta;
        if next < 0 || next as usize >= self.history.len() {
            return;
        }
        self.at = next as usize;
        let url = self.history[self.at].clone();
        println!("browser: history {}", if delta < 0 { "back" } else { "forward" });
        self.open(d, url, false);
    }

    fn submit_address(&mut self, d: &Display) {
        match url::from_input(&self.address, SEARCH) {
            Some(u) => self.open(d, u, true),
            None => {
                self.editing = false;
                self.present_parts(d, TOOLBAR);
            }
        }
    }

    // ---- scrolling ----------------------------------------------------------

    fn max_scroll(&self) -> i32 {
        (self.page.height - VIEW.h).max(0)
    }

    fn scroll_to(&mut self, y: i32) -> bool {
        let y = y.clamp(0, self.max_scroll());
        let old = core::mem::replace(&mut self.scroll, y);
        self.scrolled += old - y;
        old != y
    }

    // ---- drawing ------------------------------------------------------------

    fn present(&mut self, d: &Display) {
        self.present_parts(d, ALL);
    }

    /// Redraws and shows only some parts of the window: typing in the
    /// address field must stay cheap while a big page is shown.
    fn present_parts(&mut self, d: &Display, parts: u32) {
        let f = self.f;
        let (address, editing, caret, select_all) =
            (self.address.clone(), self.editing, self.caret, self.select_all);
        let (hover, pressed) = (self.hover, self.pressed);
        let (can_back, can_fwd) = (self.at > 0, self.at + 1 < self.history.len());
        let status = self.hover_link.clone().unwrap_or_else(|| self.status.clone());
        let (scroll, height) = (self.scroll, self.page.height);
        let lang = self.lang;
        let mut c = Canvas::new(self.win.pixels(), W, H, W as usize);
        if parts & TOOLBAR != 0 {
            c.fill_rect(Rect::new(0, 0, W, TOOLBAR_H), color::canvas());
            c.fill_rect(Rect::new(0, TOOLBAR_H - 1, W, 1), color::separator());
            for (i, (t, glyph)) in BUTTONS.iter().enumerate() {
                let r = button_rect(i);
                let enabled = match t {
                    Target::Back => can_back,
                    Target::Forward => can_fwd,
                    _ => true,
                };
                if enabled && pressed == Some(*t) {
                    c.fill_round_rect(r, 8, color::control_pressed());
                } else if enabled && hover == Some(*t) {
                    c.fill_round_rect(r, 8, color::control_hover());
                }
                let col = if enabled { color::foreground() } else { color::tile_disabled() };
                icon::draw(&mut c, *glyph, r.x + 7, r.y + 7, 20, col);
            }
            let ar = address_rect();
            let shown =
                if !editing && address.starts_with("about:") { "" } else { address.as_str() };
            ui::text_field(
                &mut c,
                &f.regular14,
                ar,
                shown,
                tr(lang, "browser.address"),
                editing,
                caret && !select_all,
            );
            if editing && select_all && !address.is_empty() {
                // Selection highlight behind the whole address.
                let w = f.regular14.width(&address);
                let sel = Rect::new(ar.x + 9, ar.y + 8, w + 2, ar.h - 16);
                c.fill_rect(sel, color::brand_soft());
                f.regular14.draw_centered_v(
                    &mut c,
                    ar.x + 10,
                    ar.y,
                    ar.h,
                    &address,
                    color::foreground(),
                );
            }
        }
        if parts & PAGE != 0 {
            render::draw(&mut c, &self.pf, &self.page, &self.images, VIEW, scroll);
            if let Some(a) = self.focus.and_then(|n| self.page.control_area(n)) {
                let r = Rect::new(VIEW.x + a.x - 2, VIEW.y + a.y - scroll - 2, a.w + 4, a.h + 4);
                let old = c.set_clip(VIEW);
                c.stroke_round_rect(r, 5, 2, foddi_gfx::Color::hex(0x2563eb));
                c.set_clip(old);
            }
            // Scroll bar.
            let track = Rect::new(W - SCROLLBAR_W, TOOLBAR_H, SCROLLBAR_W, VIEW.h);
            c.fill_rect(track, color::canvas());
            if height > VIEW.h {
                let th = (track.h * VIEW.h / height).max(24);
                let ty = track.y + (track.h - th) * scroll / (height - VIEW.h).max(1);
                c.fill_round_rect(Rect::new(track.x + 3, ty + 2, 4, th - 4), 2, color::muted());
            }
        }
        let sr = Rect::new(0, H - STATUS_H, W, STATUS_H);
        if parts & STATUS != 0 {
            c.fill_rect(sr, color::canvas());
            c.fill_rect(Rect::new(0, sr.y, W, 1), color::separator());
            let old = c.set_clip(sr.inset(2));
            f.regular14.draw_centered_v(&mut c, 12, sr.y, sr.h, &status, color::muted());
            c.set_clip(old);
        }
        if parts == ALL {
            self.scrolled = 0;
            let _ = d.present_all(&self.win);
            return;
        }
        for (bit, r) in [
            (TOOLBAR, Rect::new(0, 0, W, TOOLBAR_H)),
            (PAGE, Rect::new(0, TOOLBAR_H, W, VIEW.h)),
            (STATUS, sr),
        ] {
            if parts & bit == 0 {
                continue;
            }
            // After scrolling, the page area says how far its content
            // moved (a remote desktop then sends a copy).
            let moved = if bit == PAGE { core::mem::take(&mut self.scrolled) } else { 0 };
            let _ = if moved != 0 {
                d.present_scrolled(&self.win, (VIEW.x, VIEW.y, VIEW.w, VIEW.h), (0, moved))
                    .and_then(|_| d.present(&self.win, VIEW.right(), r.y, SCROLLBAR_W, r.h))
            } else {
                d.present(&self.win, r.x, r.y, r.w, r.h)
            };
        }
    }

    // ---- input --------------------------------------------------------------

    fn target_at(&self, x: i32, y: i32) -> Option<Target> {
        for (i, (t, _)) in BUTTONS.iter().enumerate() {
            if button_rect(i).contains(x, y) {
                return Some(*t);
            }
        }
        address_rect().contains(x, y).then_some(Target::Address)
    }

    fn link_at(&self, x: i32, y: i32) -> Option<String> {
        if !VIEW.contains(x, y) {
            return None;
        }
        let href = self.page.link_at(x - VIEW.x, y - VIEW.y + self.scroll)?;
        Some(self.base.join(href).map_or_else(|| String::from(href), |u| u.to_text()))
    }

    fn click(&mut self, d: &Display, t: Target) {
        match t {
            Target::Back => self.go(d, -1),
            Target::Forward => self.go(d, 1),
            Target::Reload => {
                if let Some(u) = self.history.get(self.at).cloned() {
                    self.open(d, u, false);
                }
            }
            Target::Address => {
                if self.focus.take().is_some() {
                    self.present_parts(d, PAGE);
                }
                if !self.editing {
                    self.editing = true;
                    self.select_all = true;
                    if self.address.starts_with("about:") {
                        self.address.clear();
                    }
                }
                self.present_parts(d, TOOLBAR);
            }
        }
    }

    fn key(&mut self, d: &Display, k: u32) {
        if k == key::CTRL | 'l' as u32 {
            self.click(d, Target::Address);
            return;
        }
        if k == key::CTRL | 'r' as u32 {
            self.click(d, Target::Reload);
            return;
        }
        if let Some(node) = self.focus.filter(|_| !self.editing) {
            return self.field_key(d, node, k);
        }
        if self.editing {
            match k {
                key::ENTER => self.submit_address(d),
                k if k == key::CTRL | 'v' as u32 => {
                    // Paste the clipboard's text (a link, usually).
                    let mut buf = [0u8; 2000];
                    let Ok((len, _)) = d.clipboard(&mut buf) else { return };
                    let n = len.min(buf.len());
                    let text = String::from_utf8_lossy(&buf[..n]);
                    if self.select_all {
                        self.address.clear();
                        self.select_all = false;
                    }
                    for c in text.trim().chars().filter(|c| !c.is_control()) {
                        if self.address.len() < 2000 {
                            self.address.push(c);
                        }
                    }
                    self.present_parts(d, TOOLBAR);
                }
                k if k == key::CTRL | 'c' as u32 => {
                    let _ = d.set_clipboard(self.address.as_bytes());
                }
                key::ESCAPE => {
                    self.editing = false;
                    self.address =
                        self.history.get(self.at).map(|u| u.to_text()).unwrap_or_default();
                    self.present_parts(d, TOOLBAR);
                }
                key::BACKSPACE => {
                    if self.select_all {
                        self.address.clear();
                    } else {
                        self.address.pop();
                    }
                    self.select_all = false;
                    self.present_parts(d, TOOLBAR);
                }
                _ => {
                    let Some(ch) = char::from_u32(k).filter(|c| !c.is_control() && k < 0xe000)
                    else {
                        return;
                    };
                    if self.select_all {
                        self.address.clear();
                        self.select_all = false;
                    }
                    if self.address.len() < 2000 {
                        self.address.push(ch);
                    }
                    self.present_parts(d, TOOLBAR);
                }
            }
            return;
        }
        let page = VIEW.h - 40;
        let y = match key::plain(k) {
            key::UP => self.scroll - 40,
            key::DOWN => self.scroll + 40,
            key::PAGE_UP => self.scroll - page,
            key::PAGE_DOWN | 0x20 => self.scroll + page,
            key::HOME => 0,
            key::END => self.max_scroll(),
            key::BACKSPACE => return self.go(d, -1),
            _ => return,
        };
        if self.scroll_to(y) {
            self.present_parts(d, PAGE);
        }
    }

    /// Handles an event; returns true when the window was closed.
    fn event(&mut self, d: &Display, e: Event) -> bool {
        if e.is(EventKind::Close) {
            return true;
        }
        if e.is(EventKind::Key) {
            self.key(d, e.code);
            return false;
        }
        if e.is(EventKind::Scroll) {
            if self.scroll_to(self.scroll + 48 * e.code as i32) {
                println!("browser: scrolled to {}", self.scroll);
                self.present_parts(d, PAGE);
            }
            return false;
        }
        let leave = e.is(EventKind::Leave);
        let target = if leave { None } else { self.target_at(e.x, e.y) };
        if e.is(EventKind::MouseMove) || leave {
            let link = if leave { None } else { self.link_at(e.x, e.y) };
            let mut parts = 0;
            if target != self.hover {
                self.hover = target;
                parts |= TOOLBAR;
            }
            if link != self.hover_link {
                self.hover_link = link;
                parts |= STATUS;
            }
            if parts != 0 {
                self.present_parts(d, parts);
            }
        } else if e.is(EventKind::ButtonDown) && e.code == 0 {
            self.pressed = target;
            if target.is_some() {
                self.present_parts(d, TOOLBAR);
            }
        } else if e.is(EventKind::ButtonUp) && e.code == 0 {
            let pressed = self.pressed.take();
            if let Some(t) = target.filter(|t| Some(*t) == pressed) {
                self.click(d, t);
                return false;
            }
            if pressed.is_some() {
                self.present_parts(d, TOOLBAR);
                return false;
            }
            if VIEW.contains(e.x, e.y)
                && let Some(a) = self.page.control_at(e.x - VIEW.x, e.y - VIEW.y + self.scroll)
            {
                if self.editing {
                    self.editing = false;
                    self.address =
                        self.history.get(self.at).map(|u| u.to_text()).unwrap_or_default();
                }
                if self.script_click(d, a.node as usize) {
                    return false;
                }
                self.use_control(d, a.node as usize);
                return false;
            }
            if self.focus.is_some() && VIEW.contains(e.x, e.y) {
                self.focus = None;
                self.present_parts(d, PAGE);
            }
            if let Some(link) = self.link_at(e.x, e.y) {
                let node = self.page.link_node_at(e.x - VIEW.x, e.y - VIEW.y + self.scroll);
                if let Some(n) = node
                    && self.script_click(d, n)
                {
                    return false;
                }
                if link.trim_start().to_ascii_lowercase().starts_with("javascript:") {
                    return false;
                }
                if let Some(u) = Url::parse(&link) {
                    println!("browser: link {}", u.to_text());
                    self.open(d, u, true);
                }
                return false;
            }
            if self.editing && VIEW.contains(e.x, e.y) {
                self.editing = false;
                self.address = self.history.get(self.at).map(|u| u.to_text()).unwrap_or_default();
                self.present_parts(d, TOOLBAR);
            }
        }
        false
    }
}

fn main() -> i32 {
    let lang = Lang::from_index(libfoddi::start_args()[0] & 0xff);
    let Ok(mut d) = Display::connect(DISPLAY) else { return 1 };
    foddi_gfx::theme::apply(d.appearance);
    let f = Fonts::load();
    let Ok(win) = d.create(
        W,
        H,
        PLACE_AUTO,
        PLACE_AUTO,
        LAYER_NORMAL | FLAG_DECORATED,
        tr(lang, "app.browser"),
    ) else {
        return 1;
    };
    let home = Url::parse(HOME).unwrap();
    let mut app = App {
        f: &f,
        pf: PageFonts::new(&f),
        lang,
        win,
        address: String::new(),
        editing: false,
        select_all: false,
        caret: true,
        history: Vec::new(),
        at: 0,
        page: Page::default(),
        images: Vec::new(),
        doc: None,
        scripts: None,
        styler: None,
        focus: None,
        jar: Jar::new(),
        base: home.clone(),
        scroll: 0,
        scrolled: 0,
        status: String::new(),
        hover_link: None,
        hover: None,
        pressed: None,
    };
    let _ = d.show(&app.win, true);
    app.open(&d, home, true);
    app.editing = true;
    app.address.clear();
    app.present(&d);
    let _ = ipc::notify_after(d.notification, TIMER_CARET, BLINK_MS);
    println!("browser: ready");

    loop {
        let Ok(bits) = d.wait() else { return 1 };
        while let Some(e) = d.next_event() {
            if e.is(EventKind::AppearanceChanged) {
                foddi_gfx::theme::apply(e.code);
                app.present(&d);
                continue;
            }
            if app.event(&d, e) {
                println!("browser: closed");
                return 0;
            }
        }
        if bits & TIMER_SCRIPT != 0 {
            app.script_timers(&d);
        }
        if bits & TIMER_CARET != 0 {
            app.caret = !app.caret;
            if app.editing {
                app.present_parts(&d, TOOLBAR);
            }
            let _ = ipc::notify_after(d.notification, TIMER_CARET, BLINK_MS);
        }
    }
}
