//! Installer: puts FoddiOS from the ISO (or USB stick) onto the computer's
//! disk, so it starts without the stick and can update itself (ADR-0018).
//!
//! Pages: the disk and what will happen to it, a confirmation (every file
//! on the disk is erased), progress, then "restart". Enter takes the main
//! action of a page, Escape the other one. With several disks, the arrow
//! keys or a click on the disk choose another one.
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
use foddi_locale::{Lang, Text, tr, tr_fmt};
use libfoddi::display::{
    Display, EventKind, FLAG_DECORATED, LAYER_NORMAL, PLACE_AUTO, Surface, key,
};
use libfoddi::ipc::Handle;
use libfoddi::syscall::{ENODEV, ENOSPC};
use libfoddi::{println, system};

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
    /// The chosen disk (from 0) and how many there are.
    disk_index: usize,
    disk_count: usize,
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

    /// Takes the name and size of the chosen disk.
    fn set_disk(&mut self, disk: &install::Disk) {
        self.sectors = disk.sectors;
        self.disk_index = disk.index;
        self.disk_count = disk.count;
        self.disk_label = Text::new();
        let model = disk.info.model();
        let _ = if model.is_empty() {
            self.disk_label.write_str(tr(self.lang, "installer.disk"))
        } else {
            self.disk_label.write_str(model)
        };
    }

    /// The disk card of the first page (a click on it chooses the next
    /// disk).
    fn disk_card(&self) -> Rect {
        let lines = self.f.regular14.line_count(tr(self.lang, "installer.intro"), W - 2 * PAD);
        Rect::new(PAD, PAD + 44 + 36 + lines * 22 + 12, W - 2 * PAD, 56)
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
        c.fill_round_rect(Rect::new(PAD, PAD, 44, 44), 12, color::nav_fill());
        icon::draw(c, glyph, PAD + 10, PAD + 10, 24, tint);
        self.f.medium20.draw(c, PAD + 60, PAD + 29, title, color::foreground());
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
        c.fill_rect(r, color::surface());
        self.f.regular14.draw(
            c,
            PAD,
            r.y + 16,
            tr(self.lang, self.step.key()),
            color::foreground(),
        );
        let track = Rect::new(PAD, r.y + 40, W - 2 * PAD, 8);
        c.fill_round_rect(track, 4, color::nav_fill());
        let w = (track.w * self.permille.min(1000) as i32 / 1000).max(8);
        c.fill_round_rect(Rect::new(track.x, track.y, w, 8), 4, color::primary());
        let mut pct = Text::<8>::new();
        let _ = write!(pct, "{}%", self.permille / 10);
        self.f.regular14.draw(c, PAD, r.y + 80, pct.as_str(), color::muted());
    }

    fn draw(&self, win: &mut Surface, pressed: Option<usize>) {
        let mut c = Canvas::new(win.pixels(), W, H, W as usize);
        c.fill_rect(Rect::new(0, 0, W, H), color::surface());
        let l = self.lang;
        let body = PAD + 44 + 36;
        match self.page {
            Page::Start => {
                self.header(&mut c, icons::HARD_DRIVE, color::primary(), tr(l, "installer.title"));
                if self.sectors == 0 {
                    self.text(&mut c, body, "installer.no_disk", color::muted());
                } else {
                    self.text(&mut c, body, "installer.intro", color::muted());
                    let card = self.disk_card();
                    c.fill_round_rect(card, 10, color::nav_fill());
                    icon::draw(
                        &mut c,
                        icons::HARD_DRIVE,
                        card.x + 16,
                        card.y + 16,
                        24,
                        color::foreground(),
                    );
                    self.f.medium14.draw(
                        &mut c,
                        card.x + 56,
                        card.y + 24,
                        self.disk_label.as_str(),
                        color::foreground(),
                    );
                    let mut sz = Text::<96>::new();
                    let _ = sz.write_str(size_text(self.sectors).as_str());
                    if self.disk_count > 1 {
                        // "32 GB • Disk 1 of 2: arrow keys or click to change".
                        let mut n = Text::<16>::new();
                        let _ = write!(n, "{}/{}", self.disk_index + 1, self.disk_count);
                        let mut buf = [0u8; 80];
                        let which = tr_fmt(l, "installer.disk.choose", n.as_str(), &mut buf);
                        let _ = write!(sz, " \u{2022} {which}");
                    }
                    self.f.regular14.draw(
                        &mut c,
                        card.x + 56,
                        card.y + 44,
                        sz.as_str(),
                        color::muted(),
                    );
                    let key = if self.can_install() {
                        "installer.warning"
                    } else {
                        "installer.too_small"
                    };
                    self.text(&mut c, card.y + card.h + 28, key, color::danger());
                }
            }
            Page::Confirm => {
                self.header(
                    &mut c,
                    icons::CIRCLE_ALERT,
                    color::danger(),
                    tr(l, "installer.confirm.title"),
                );
                let y = self.text(&mut c, body, "installer.confirm.text", color::foreground()) + 8;
                let mut t = Text::<64>::new();
                let _ = write!(
                    t,
                    "{} \u{2022} {}",
                    self.disk_label.as_str(),
                    size_text(self.sectors).as_str()
                );
                self.f.medium14.draw(&mut c, PAD, y + 18, t.as_str(), color::foreground());
            }
            Page::Working => {
                self.header(
                    &mut c,
                    icons::DOWNLOAD,
                    color::primary(),
                    tr(l, "installer.working.title"),
                );
                self.text(&mut c, body + 110, "installer.working.text", color::muted());
                self.progress(&mut c);
            }
            Page::Done => {
                self.header(
                    &mut c,
                    icons::CIRCLE_CHECK,
                    color::success(),
                    tr(l, "installer.done.title"),
                );
                self.text(&mut c, body, "installer.done.text", color::muted());
            }
            Page::Failed(code) => {
                self.header(
                    &mut c,
                    icons::CIRCLE_ALERT,
                    color::danger(),
                    tr(l, "installer.failed.title"),
                );
                let y = self.text(&mut c, body, "installer.failed.text", color::muted());
                let mut t = Text::<64>::new();
                let _ = write!(t, "{} \u{2022} {code}", tr(l, self.step.key()));
                self.f.regular14.draw(&mut c, PAD, y + 24, t.as_str(), color::foreground());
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
    foddi_gfx::theme::apply(d.appearance);
    let f = Fonts::load();
    let mut disk = match install::Disk::open(BLOCK) {
        Ok(disk) => Some(disk),
        Err(e) => {
            println!("installer: no disk: error {e}");
            None
        }
    };
    let mut ui = Ui {
        f: &f,
        lang,
        disk_label: Text::new(),
        sectors: 0,
        disk_index: 0,
        disk_count: 0,
        page: Page::Start,
        step: install::Step::Partition,
        permille: 0,
        hover: None,
    };
    if let Some(disk) = disk.as_ref() {
        ui.set_disk(disk);
    }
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
    println!("installer: ready, disk of {} sectors ({} disk(s))", ui.sectors, ui.disk_count);

    let mut pressed = None;
    loop {
        if d.wait().is_err() {
            return 1;
        }
        let mut action = None;
        let mut redraw = false;
        // How far to move in the list of disks (modulo their number).
        let mut next_disk = None;
        while let Some(e) = d.next_event() {
            if e.is(EventKind::Close) && ui.page != Page::Working {
                println!("installer: closed");
                return 0;
            }
            if e.is(EventKind::AppearanceChanged) {
                foddi_gfx::theme::apply(e.code);
                redraw = true;
                continue;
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
                // A click on the disk card chooses the next disk.
                if ui.page == Page::Start && ui.sectors != 0 && ui.disk_card().contains(e.x, e.y) {
                    next_disk = Some(1);
                }
            } else if e.is(EventKind::Key) && (e.code == key::DOWN || e.code == key::UP) {
                next_disk = Some(if e.code == key::DOWN { 1 } else { ui.disk_count.max(1) - 1 });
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
        if let (Some(step), Page::Start, Some(disk)) = (next_disk, ui.page, disk.as_mut())
            && disk.count > 1
        {
            let index = (disk.index + step) % disk.count;
            match disk.select(index) {
                Ok(()) => println!(
                    "installer: chose disk {} of {}: {} sectors",
                    index + 1,
                    disk.count,
                    disk.sectors
                ),
                Err(e) => println!("installer: cannot choose disk {}: error {e}", index + 1),
            }
            ui.set_disk(disk);
            redraw = true;
        }
        if let Some(i) = action.filter(|&i| i < ui.buttons().len()) {
            ui.hover = None;
            match (ui.page, i) {
                (Page::Start, 0) if ui.can_install() => ui.page = Page::Confirm,
                (Page::Confirm, 0) => {
                    ui.page = Page::Working;
                    ui.draw(&mut win, None);
                    let _ = d.present_all(&win);
                    println!(
                        "installer: installing on disk {} ({} sectors)",
                        ui.disk_index + 1,
                        ui.sectors
                    );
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
                    let e = system::restart(POWER);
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
