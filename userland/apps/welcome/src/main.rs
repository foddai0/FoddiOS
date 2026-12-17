//! Welcome app: greets the user by name and explains the desktop.
//!
//! When FoddiOS runs live (from the ISO or a USB stick) it also offers the
//! installer.
//!
//! Capabilities: 0 = display server endpoint (SEND, client badge), and
//! when live 1 = the shell's app endpoint (asks it for the installer).
//! Start arguments: language index | name length << 8 | live << 16, then
//! the name (up to 24 UTF-8 bytes) in arguments 1-3.

#![no_std]
#![no_main]

use foddi_gfx::fonts::Fonts;
use foddi_gfx::ui::{self, ButtonKind, State, color, size};
use foddi_gfx::{Canvas, Rect};
use foddi_locale::{Lang, tr, tr_fmt};
use libfoddi::display::{Display, EventKind, FLAG_DECORATED, LAYER_NORMAL, PLACE_AUTO};
use libfoddi::println;

libfoddi::entry!(main);

const W: i32 = 460;
const PAD: i32 = 28;

fn main() -> i32 {
    let args = libfoddi::start_args();
    let lang = Lang::from_index(args[0] & 0xff);
    let mut name = [0u8; 24];
    for i in 0..3 {
        name[i * 8..i * 8 + 8].copy_from_slice(&args[1 + i].to_le_bytes());
    }
    let name =
        core::str::from_utf8(&name[..((args[0] >> 8 & 0xff) as usize).min(24)]).unwrap_or("");
    let Ok(mut d) = Display::connect(0) else { return 1 };
    foddi_gfx::theme::apply(d.appearance);
    let f = Fonts::load();
    let text = tr(lang, "welcome.text");
    let line = 22;
    let lines = f.regular14.line_count(text, W - 2 * PAD);
    let h = PAD + 44 + 20 + 30 + lines * line + 24 + size::CONTROL_HEIGHT + PAD;
    let title = tr(lang, "app.welcome");
    let Ok(mut win) = d.create(W, h, PLACE_AUTO, PLACE_AUTO, LAYER_NORMAL | FLAG_DECORATED, title)
    else {
        return 1;
    };
    let label = tr(lang, "welcome.start");
    let bw = ui::button_width(&f.medium14, label);
    let button = Rect::new(W - PAD - bw, h - PAD - size::CONTROL_HEIGHT, bw, size::CONTROL_HEIGHT);
    let live = args[0] & 1 << 16 != 0;
    let install_label = tr(lang, "welcome.install");
    let iw = ui::button_width(&f.medium14, install_label);
    // Left of the main button, only when live.
    let install = live.then(|| Rect::new(PAD, button.y, iw, size::CONTROL_HEIGHT));
    let mut hello = [0u8; 64];
    let hello = tr_fmt(lang, "welcome.hello", name, &mut hello);

    let draw = |win: &mut libfoddi::display::Surface, state: State, install_state: State| {
        let mut c = Canvas::new(win.pixels(), W, h, W as usize);
        c.fill_rect(Rect::new(0, 0, W, h), color::surface());
        ui::logo(&mut c, &f.medium28, Rect::new(PAD, PAD, 44, 44));
        f.medium20.draw(&mut c, PAD, PAD + 44 + 20 + 16, hello, color::foreground());
        f.regular14.draw_wrapped(
            &mut c,
            PAD,
            PAD + 44 + 20 + 30 + 16,
            W - 2 * PAD,
            line,
            text,
            color::muted(),
        );
        ui::button(&mut c, &f.medium14, button, label, ButtonKind::Primary, state);
        if let Some(r) = install {
            ui::button(&mut c, &f.medium14, r, install_label, ButtonKind::Secondary, install_state);
        }
    };
    draw(&mut win, State::Normal, State::Normal);
    let _ = d.present_all(&win);
    let _ = d.show(&win, true);
    println!("welcome: ready");
    if let Some(r) = install {
        println!("welcome: install button at {},{} in the window", r.x + r.w / 2, r.y + r.h / 2);
    }

    let (mut hover, mut pressed) = (false, false);
    let (mut ihover, mut ipressed) = (false, false);
    loop {
        if d.wait().is_err() {
            return 1;
        }
        while let Some(e) = d.next_event() {
            if e.is(EventKind::Close) {
                return 0;
            }
            let restyle = e.is(EventKind::AppearanceChanged);
            if restyle {
                foddi_gfx::theme::apply(e.code);
            }
            let over = button.contains(e.x, e.y) && !e.is(EventKind::Leave);
            let iover = install.is_some_and(|r| r.contains(e.x, e.y)) && !e.is(EventKind::Leave);
            if e.is(EventKind::ButtonDown) && e.code == 0 {
                pressed = over;
                ipressed = iover;
            } else if e.is(EventKind::ButtonUp) && e.code == 0 {
                if pressed && over {
                    return 0;
                }
                if ipressed && iover {
                    match libfoddi::shell::open_installer(1) {
                        Ok(()) => println!("welcome: opened the installer"),
                        Err(e) => println!("welcome: cannot open the installer: error {e}"),
                    }
                }
                pressed = false;
                ipressed = false;
            } else if e.is(EventKind::Key) && e.code == '\n' as u32 {
                return 0;
            }
            let changed = over != hover || iover != ihover || restyle;
            if changed || e.is(EventKind::ButtonDown) || e.is(EventKind::ButtonUp) {
                hover = over;
                ihover = iover;
                let state = |h: bool, p: bool| match (h, p) {
                    (true, true) => State::Pressed,
                    (true, false) => State::Hover,
                    _ => State::Normal,
                };
                draw(&mut win, state(hover, pressed), state(ihover, ipressed));
                let _ = d.present_all(&win);
            }
        }
    }
}
