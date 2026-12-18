//! Games: chess, Italian draughts and a 3D drive in one window (ADR-0078).
//!
//! Capabilities: 0 = display server endpoint (SEND, client badge). Start
//! arguments: as for the welcome app (language in argument 0).
//!
//! The games themselves (rules, computer players, drawing, screens) are
//! the `foddi-games` library, which is also tested on the host; this
//! program gives it a window, the pointer, the keys and the clock.

#![no_std]
#![no_main]

extern crate alloc;

mod heap;

use foddi_games::ui::{App, HEIGHT, Input, WIDTH};
use foddi_gfx::Canvas;
use foddi_locale::{Lang, tr};
use libfoddi::display::{
    Display, EventKind, FLAG_DECORATED, LAYER_NORMAL, TASKBAR_SPACE, TITLE_HEIGHT, key,
};
use libfoddi::{ipc, println, syscall};

libfoddi::entry!(main);

/// The notification bit of the frame timer.
const TICK: u64 = 2;

fn main() -> i32 {
    let lang = Lang::from_index(libfoddi::start_args()[0] & 0xff);
    let Ok(mut d) = Display::connect(0) else { return 1 };
    foddi_gfx::theme::apply(d.appearance);
    // In the middle of the screen, above the taskbar.
    let x = ((d.width as i32 - WIDTH) / 2).max(0);
    let y = ((d.height as i32 - TASKBAR_SPACE - HEIGHT) / 2 + 4).max(TITLE_HEIGHT + 4);
    let Ok(mut win) =
        d.create(WIDTH, HEIGHT, x, y, LAYER_NORMAL | FLAG_DECORATED, tr(lang, "app.games"))
    else {
        return 1;
    };
    let mut seed = [0u8; 8];
    syscall::random(&mut seed);
    let mut app = App::new(lang, syscall::uptime_ms, u64::from_le_bytes(seed));
    let draw = |app: &mut App, win: &mut libfoddi::display::Surface| {
        let mut c = Canvas::new(win.pixels(), WIDTH, HEIGHT, WIDTH as usize);
        app.draw(&mut c);
    };
    draw(&mut app, &mut win);
    let _ = d.present_all(&win);
    let _ = d.show(&win, true);
    println!("games: ready");

    let mut armed = false;
    loop {
        for line in app.s.log.drain(..) {
            println!("{line}");
        }
        if !armed && let Some(ms) = app.frame_ms() {
            armed = ipc::notify_after(d.notification, TICK, ms).is_ok();
        }
        let Ok(bits) = d.wait() else { return 1 };
        let mut dirty = false;
        while let Some(e) = d.next_event() {
            let input = if e.is(EventKind::Close) {
                println!("games: closed");
                return 0;
            } else if e.is(EventKind::AppearanceChanged) {
                foddi_gfx::theme::apply(e.code);
                dirty = true;
                continue;
            } else if e.is(EventKind::MouseMove) {
                Input::Move(e.x, e.y)
            } else if e.is(EventKind::ButtonDown) && e.code == 0 {
                Input::Down(e.x, e.y)
            } else if e.is(EventKind::ButtonUp) && e.code == 0 {
                Input::Up(e.x, e.y)
            } else if e.is(EventKind::Leave) {
                Input::Leave
            } else if e.is(EventKind::Key) {
                Input::Key(key::plain(e.code))
            } else if e.is(EventKind::KeyUp) {
                Input::KeyUp(key::plain(e.code))
            } else if e.is(EventKind::Focus) && e.code != 1 {
                Input::Blur
            } else {
                continue;
            };
            dirty |= app.input(input);
        }
        if bits & TICK != 0 {
            armed = false;
            dirty |= app.input(Input::Tick);
        }
        if dirty {
            draw(&mut app, &mut win);
            let _ = d.present_all(&win);
        }
    }
}
