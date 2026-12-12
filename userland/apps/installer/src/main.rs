//! Installer: puts FoddiOS from the ISO (or USB stick) onto the computer's
//! disk, so it starts without the stick and can update itself (ADR-0016).
//!
//! Pages: the disk and what will happen to it, a confirmation (every file
//! on the disk is erased), progress, then "restart". Enter takes the main
//! action of a page, Escape the other one.
//!
//! Capabilities: 0 = display server endpoint (SEND, client badge), 1 = vfs
//! (SEND, for `/boot`), 2 = the block endpoint (SEND and GRANT), 3 = power
//! (restart). Start argument 0: the language index.

#![no_std]
#![no_main]

mod install;

use core::fmt::Write;

use foddi_gfx::fonts::Fonts;
use foddi_gfx::icon::{self, Icon};
use foddi_gfx::ui::{self, ButtonKind, State, color, size};
use foddi_gfx::{Canvas, Color, Rect, icons};
use foddi_locale::{Lang, Text, tr};
use libfoddi::display::{Display, EventKind, FLAG_DECORATED, LAYER_NORMAL, PLACE_AUTO, Surface};
use libfoddi::ipc::Handle;
use libfoddi::syscall::{ENODEV, ENOSPC};
use libfoddi::{println, process};

libfoddi::entry!(main);

const VFS: Handle = 1;
const BLOCK: Handle = 2;
const POWER: Handle = 3;

const W: i32 = 560;
const H: i32 = 380;
const PAD: i32 = 32;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    /// The disk and the plan; or why we cannot install.
    Start,
    Confirm,
    Working,
    Done,
    Failed(i64),
}

struct Ui<'a> {
    f: &'a Fonts,
    lang: Lang,
    disk_label: Text<48>,
    /// Size of the disk in sectors, 0 without one.
    sectors: u64,
    page: Page,
    step: install::Step,
    permille: u32,
    hover: Option<usize>,
}

/// "32 GB" in decimal units, as disks are sold.
fn size_text(sectors: u64) -> Text<16> {
    let mut t = Text::new();
    let bytes = sectors * 512;
    let gb = bytes / 1_000_000_000;
    let _ = if gb >= 1000 {
        write!(t, "{}.{} TB", gb / 1000, gb % 1000 / 100)
    } else if gb >= 10 {
        write!(t, "{gb} GB")
    } else {
        write!(t, "{}.{} GB", gb, bytes % 1_000_000_000 / 100_000_000)
    };
    t
}

impl Ui<'_> {
    fn can_install(&self) -> bool {
        self.sectors >= install::MIN_SECTORS
    }

    /// The buttons of the page, right to left: (label, primary).
    fn buttons(&self) -> &'static [(&'static str, bool)] {
        match self.page {
            Page::Start if self.can_install() => {
                &[("installer.install", true), ("installer.cancel", false)]
            }
            Page::Start | Page::Failed(_) => &[("installer.close", true)],
            Page::Confirm => &[("installer.erase", true), ("installer.back", false)],
            Page::Working => &[],
            Page::Done => &[("installer.restart", true), ("installer.close", false)],
        }
    }

    fn button_rects(&self) -> [Option<Rect>; 2] {
        let mut out = [None; 2];
        let mut x = W - PAD;
        for (i, (key, _)) in self.buttons().iter().enumerate() {
            let w = ui::button_width(&self.f.medium14, tr(self.lang, key));
            x -= w;
            out[i] = Some(Rect::new(x, H - PAD - size::CONTROL_HEIGHT, w, size::CONTROL_HEIGHT));
            x -= 12;
        }
        out
    }

    fn header(&self, c: &mut Canvas, glyph: Icon, tint: Color, title: &str) {
        c.fill_round_rect(Rect::new(PAD, PAD, 44, 44), 12, color::NAV_FILL);
        icon::draw(c, glyph, PAD + 10, PAD + 10, 24, tint);
        self.f.medium20.draw(c, PAD + 60, PAD + 29, title, color::FOREGROUND);
    }

    fn text(&self, c: &mut Canvas, y: i32, key: &'static str, col: Color) -> i32 {
        let lines = self.f.regular14.line_count(tr(self.lang, key), W - 2 * PAD);
        self.f.regular14.draw_wrapped(c, PAD, y, W - 2 * PAD, 22, tr(self.lang, key), col);
        y + lines * 22
    }

    /// The area that changes while installing: step, bar and percentage.
    fn progress_rect() -> Rect {
        Rect::new(PAD, PAD + 44 + 36, W - 2 * PAD, 90)
    }

    /// Draws the step, the bar and the percentage (no icons: this runs
    /// deep inside the installation, where stack is short).
    fn progress(&self, c: &mut Canvas) {
        let r = Self::progress_rect();
        c.fill_rect(r, color::SURFACE);
        self.f.regular14.draw(c, PAD, r.y + 16, tr(self.lang, self.step.key()), color::FOREGROUND);
        let track = Rect::new(PAD, r.y + 40, W - 2 * PAD, 8);
        c.fill_round_rect(track, 4, color::NAV_FILL);
        let w = (track.w * self.permille.min(1000) as i32 / 1000).max(8);
        c.fill_round_rect(Rect::new(track.x, track.y, w, 8), 4, color::PRIMARY);
        let mut pct = Text::<8>::new();
        let _ = write!(pct, "{}%", self.permille / 10);
        self.f.regular14.draw(c, PAD, r.y + 80, pct.as_str(), color::MUTED);
    }

    fn draw(&self, win: &mut Surface, pressed: Option<usize>) {
        let mut c = Canvas::new(win.pixels(), W, H, W as usize);
        c.fill_rect(Rect::new(0, 0, W, H), color::SURFACE);
        let l = self.lang;
        let body = PAD + 44 + 36;
        match self.page {
            Page::Start => {
                self.header(&mut c, icons::HARD_DRIVE, color::PRIMARY, tr(l, "installer.title"));
                if self.sectors == 0 {
                    self.text(&mut c, body, "installer.no_disk", color::MUTED);
                } else {
                    let y = self.text(&mut c, body, "installer.intro", color::MUTED) + 12;
                    let card = Rect::new(PAD, y, W - 2 * PAD, 56);
                    c.fill_round_rect(card, 10, color::NAV_FILL);
                    icon::draw(
                        &mut c,
                        icons::HARD_DRIVE,
                        card.x + 16,
                        card.y + 16,
                        24,
                        color::FOREGROUND,
                    );
                    self.f.medium14.draw(
                        &mut c,
                        card.x + 56,
                        card.y + 24,
                        self.disk_label.as_str(),
                        color::FOREGROUND,
                    );
                    let sz = size_text(self.sectors);
                    self.f.regular14.draw(
                        &mut c,
                        card.x + 56,
                        card.y + 44,
                        sz.as_str(),
                        color::MUTED,
                    );
                    let key = if self.can_install() {
                        "installer.warning"
                    } else {
                        "installer.too_small"
                    };
                    self.text(&mut c, card.y + card.h + 28, key, color::DANGER);
                }
            }
            Page::Confirm => {
                self.header(
                    &mut c,
                    icons::CIRCLE_ALERT,
                    color::DANGER,
                    tr(l, "installer.confirm.title"),
                );
                let y = self.text(&mut c, body, "installer.confirm.text", color::FOREGROUND) + 8;
                let mut t = Text::<64>::new();
                let _ = write!(
                    t,
                    "{} \u{2022} {}",
                    self.disk_label.as_str(),
                    size_text(self.sectors).as_str()
                );
                self.f.medium14.draw(&mut c, PAD, y + 18, t.as_str(), color::FOREGROUND);
            }
            Page::Working => {
                self.header(
                    &mut c,
                    icons::DOWNLOAD,
                    color::PRIMARY,
                    tr(l, "installer.working.title"),
                );
                self.text(&mut c, body + 110, "installer.working.text", color::MUTED);
                self.progress(&mut c);
            }
            Page::Done => {
                self.header(
                    &mut c,
                    icons::CIRCLE_CHECK,
                    color::SUCCESS,
                    tr(l, "installer.done.title"),
                );
                self.text(&mut c, body, "installer.done.text", color::MUTED);
            }
            Page::Failed(code) => {
                self.header(
                    &mut c,
                    icons::CIRCLE_ALERT,
                    color::DANGER,
                    tr(l, "installer.failed.title"),
                );
                let y = self.text(&mut c, body, "installer.failed.text", color::MUTED);
                let mut t = Text::<64>::new();
                let _ = write!(t, "{} \u{2022} {code}", tr(l, self.step.key()));
                self.f.regular14.draw(&mut c, PAD, y + 24, t.as_str(), color::FOREGROUND);
            }
        }
        for (i, r) in self.button_rects().iter().enumerate() {
            let (Some(r), Some((key, primary))) = (r, self.buttons().get(i)) else { continue };
            let kind = if *primary { ButtonKind::Primary } else { ButtonKind::Secondary };
            let state = match (self.hover == Some(i), pressed == Some(i)) {
                (_, true) => State::Pressed,
                (true, _) => State::Hover,
                _ => State::Normal,
            };
            ui::button(&mut c, &self.f.medium14, *r, tr(l, key), kind, state);
        }
    }
}

fn main() -> i32 {
    let lang = Lang::from_index(libfoddi::start_args()[0] & 0xff);
    let Ok(mut d) = Display::connect(0) else { return 1 };
    let f = Fonts::load();
    let mut disk = match install::Disk::open(BLOCK) {
        Ok(disk) => Some(disk),
        Err(e) => {
            println!("installer: no disk: error {e}");
            None
        }
    };
    let sectors = disk.as_ref().map_or(0, |d| d.sectors);
    let mut ui = Ui {
        f: &f,
        lang,
        disk_label: Text::new(),
        sectors,
        page: Page::Start,
        step: install::Step::Partition,
        permille: 0,
        hover: None,
    };
    let _ = write!(ui.disk_label, "{}", tr(lang, "installer.disk"));
    let Ok(mut win) = d.create(
        W,
        H,
        PLACE_AUTO,
        PLACE_AUTO,
        LAYER_NORMAL | FLAG_DECORATED,
        tr(lang, "installer.window"),
    ) else {
        return 1;
    };
    ui.draw(&mut win, None);
    let _ = d.present_all(&win);
    let _ = d.show(&win, true);
    println!("installer: ready, disk of {sectors} sectors");

    let mut pressed = None;
    loop {
        if d.wait().is_err() {
            return 1;
        }
        let mut action = None;
        let mut redraw = false;
        while let Some(e) = d.next_event() {
            if e.is(EventKind::Close) && ui.page != Page::Working {
                println!("installer: closed");
                return 0;
            }
            let rects = ui.button_rects();
            let over = (!e.is(EventKind::Leave))
                .then(|| rects.iter().position(|r| r.is_some_and(|r| r.contains(e.x, e.y))))
                .flatten();
            if e.is(EventKind::ButtonDown) && e.code == 0 {
                pressed = over;
                redraw = true;
            } else if e.is(EventKind::ButtonUp) && e.code == 0 {
                if pressed.is_some() && pressed == over {
                    action = over;
                }
                pressed = None;
                redraw = true;
            } else if e.is(EventKind::Key) && e.code == '\n' as u32 {
                action = Some(0);
            } else if e.is(EventKind::Key) && e.code == 0x1b {
                action = Some(1);
            }
            if over != ui.hover {
                ui.hover = over;
                redraw = true;
            }
        }
        if let Some(i) = action.filter(|&i| i < ui.buttons().len()) {
            ui.hover = None;
            match (ui.page, i) {
                (Page::Start, 0) if ui.can_install() => ui.page = Page::Confirm,
                (Page::Confirm, 0) => {
                    ui.page = Page::Working;
                    ui.draw(&mut win, None);
                    let _ = d.present_all(&win);
                    println!("installer: installing on the disk ({sectors} sectors)");
                    let result = match disk.as_mut() {
                        Some(disk) => {
                            let mut progress = |step: install::Step, permille: u32| {
                                if (step, permille / 10) == (ui.step, ui.permille / 10) {
                                    return;
                                }
                                ui.step = step;
                                ui.permille = permille;
                                let mut c = Canvas::new(win.pixels(), W, H, W as usize);
                                ui.progress(&mut c);
                                let r = Ui::progress_rect();
                                let _ = d.present(&win, r.x, r.y, r.w, r.h);
                            };
                            install::install(disk, BLOCK, VFS, &mut progress)
                        }
                        None => Err(ENODEV),
                    };
                    ui.page = match result {
                        Ok(()) => Page::Done,
                        Err(e) => {
                            println!("installer: failed during {:?}: error {e}", ui.step);
                            Page::Failed(if e == 0 { ENOSPC } else { e })
                        }
                    };
                }
                (Page::Confirm, _) => ui.page = Page::Start,
                (Page::Done, 0) => {
                    println!("installer: restarting");
                    let e = process::restart(POWER);
                    println!("installer: cannot restart: error {e}");
                }
                _ => {
                    println!("installer: closed");
                    return 0;
                }
            }
            redraw = true;
        }
        if redraw {
            ui.draw(&mut win, pressed);
            let _ = d.present_all(&win);
        }
    }
}
