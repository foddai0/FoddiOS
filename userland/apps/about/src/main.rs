//! About FoddiOS: version and system information.
//!
//! Capabilities: 0 = display server endpoint (SEND, client badge), 1 = the
//! update service's endpoint (SEND), which knows the running version.
//! Start arguments: as for the welcome app (language in argument 0).

#![no_std]
#![no_main]

use core::fmt::Write;

use foddi_gfx::fonts::Fonts;
use foddi_gfx::ui::{self, ButtonKind, State, color, size};
use foddi_gfx::{Canvas, Rect};
use foddi_locale::{Lang, Text, tr};
use libfoddi::display::{Display, EventKind, FLAG_DECORATED, LAYER_NORMAL, PLACE_AUTO};
use libfoddi::update::Updates;
use libfoddi::{ipc, println, syscall};

libfoddi::entry!(main);

const W: i32 = 420;
const PAD: i32 = 28;
const ROW: i32 = 36;
const NOTICE_LINE: i32 = 19;
const TICK: u64 = 2;

fn uptime() -> Text<32> {
    let s = syscall::uptime_ms() / 1000;
    let mut t = Text::new();
    let (h, m, s) = (s / 3600, s % 3600 / 60, s % 60);
    let _ = if h == 0 { write!(t, "{m} min {s} s") } else { write!(t, "{h} h {m} min") };
    t
}

fn main() -> i32 {
    let lang = Lang::from_index(libfoddi::start_args()[0] & 0xff);
    let Ok(mut d) = Display::connect(0) else { return 1 };
    foddi_gfx::theme::apply(d.appearance);
    let f = Fonts::load();
    let rows_y = PAD + 48 + 24;
    // The trademark notice under the rows: FoddiOS is independent of the
    // companies whose products it works with.
    let notice = tr(lang, "about.trademarks");
    let notice_top = rows_y + 5 * ROW + 16;
    let notice_h = f.regular14.line_count(notice, W - 2 * PAD) * NOTICE_LINE;
    let h = notice_top + notice_h + 16 + size::CONTROL_HEIGHT + PAD;
    let Ok(mut win) = d.create(
        W,
        h,
        PLACE_AUTO,
        PLACE_AUTO,
        LAYER_NORMAL | FLAG_DECORATED,
        tr(lang, "app.about"),
    ) else {
        return 1;
    };
    let ok = tr(lang, "about.ok");
    let bw = ui::button_width(&f.medium14, ok);
    let button = Rect::new(W - PAD - bw, h - PAD - size::CONTROL_HEIGHT, bw, size::CONTROL_HEIGHT);
    let mut screen = Text::<24>::new();
    let _ = write!(screen, "{} \u{d7} {}", d.width, d.height);
    let uptime_row = Rect::new(PAD, rows_y + 3 * ROW, W - 2 * PAD, ROW);
    let mut version = Text::<48>::new();
    let _ = match Updates::new(1).status() {
        Ok(s) if s.build != 0 => write!(version, "{} (build {})", libfoddi::VERSION, s.build),
        _ => version.write_str(libfoddi::VERSION),
    };

    let draw = |win: &mut libfoddi::display::Surface, state: State| {
        let mut c = Canvas::new(win.pixels(), W, h, W as usize);
        c.fill_rect(Rect::new(0, 0, W, h), color::surface());
        ui::logo(&mut c, &f.medium28, Rect::new(PAD, PAD, 48, 48));
        f.medium20.draw(&mut c, PAD + 64, PAD + 22, "FoddiOS", color::foreground());
        f.regular14.draw(&mut c, PAD + 64, PAD + 42, version.as_str(), color::muted());
        let up = uptime();
        let rows = [
            (tr(lang, "about.version"), version.as_str()),
            (tr(lang, "about.kernel"), tr(lang, "about.kernel.value")),
            (tr(lang, "about.screen"), screen.as_str()),
            (tr(lang, "about.uptime"), up.as_str()),
            (tr(lang, "about.language"), lang.native_name()),
        ];
        for (i, (label, value)) in rows.iter().enumerate() {
            let r = Rect::new(PAD, rows_y + i as i32 * ROW, W - 2 * PAD, ROW);
            ui::property_row(&mut c, &f.regular14, &f.medium14, r, label, value);
        }
        f.regular14.draw_wrapped(
            &mut c,
            PAD,
            notice_top + f.regular14.baseline(),
            W - 2 * PAD,
            NOTICE_LINE,
            notice,
            color::muted(),
        );
        ui::button(&mut c, &f.medium14, button, ok, ButtonKind::Secondary, state);
    };
    draw(&mut win, State::Normal);
    let _ = d.present_all(&win);
    let _ = d.show(&win, true);
    let _ = ipc::notify_after(d.notification, TICK, 1000);
    println!("about: ready");

    let (mut hover, mut pressed) = (false, false);
    loop {
        let Ok(bits) = d.wait() else { return 1 };
        let mut dirty = None;
        while let Some(e) = d.next_event() {
            if e.is(EventKind::Close) {
                println!("about: closed");
                return 0;
            }
            if e.is(EventKind::AppearanceChanged) {
                foddi_gfx::theme::apply(e.code);
                dirty = Some(Rect::new(0, 0, W, h));
                continue;
            }
            let over = button.contains(e.x, e.y) && !e.is(EventKind::Leave);
            if e.is(EventKind::ButtonDown) && e.code == 0 {
                pressed = over;
            } else if e.is(EventKind::ButtonUp) && e.code == 0 {
                if pressed && over {
                    println!("about: closed");
                    return 0;
                }
                pressed = false;
            }
            if over != hover || e.is(EventKind::ButtonDown) || e.is(EventKind::ButtonUp) {
                hover = over;
                dirty = Some(dirty.map_or(button, |r: Rect| r.union(&button)));
            }
        }
        if bits & TICK != 0 {
            let _ = ipc::notify_after(d.notification, TICK, 1000);
            dirty = Some(dirty.map_or(uptime_row, |r: Rect| r.union(&uptime_row)));
        }
        if let Some(r) = dirty {
            let state = match (hover, pressed) {
                (true, true) => State::Pressed,
                (true, false) => State::Hover,
                _ => State::Normal,
            };
            draw(&mut win, state);
            let _ = d.present(&win, r.x, r.y, r.w, r.h);
        }
    }
}
