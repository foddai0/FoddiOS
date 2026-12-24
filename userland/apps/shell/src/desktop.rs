//! The desktop: wallpaper, the taskbar at the bottom, the Start menu and
//! app processes.
//!
//! The taskbar spans the bottom of the main screen. In the middle sit the
//! Start button (the FoddiOS mark, it opens the Start menu above it) and one
//! icon per app: a short bar under an icon marks a running app, a longer
//! accent-coloured bar the app in front, and a click opens the app or brings its
//! window to the front. At the right are the system icons (notifications,
//! Claude, the language, and with a sound card the volume and the sign
//! that a program records, see `sound`) and the time and date; a click on the time and date opens
//! the calendar flyout (`calendar`).

use core::fmt::Write;

use foddi_gfx::fonts::Fonts;
use foddi_gfx::icon::{self, Icon};
use foddi_gfx::theme::{BarEdge, Mode, Taskbar};
use foddi_gfx::ui::{self, State, color};
use foddi_gfx::{Canvas, Color, Rect, aurora, icons};
use foddi_keymap::Layout;
use foddi_locale::{Lang, Text, time, tr, tr_dyn};
use libfoddi::display::{
    Display, Event, EventKind, FLAG_ALPHA, FLAG_POPUP, LAYER_BACKGROUND, LAYER_TOP, MAX_OUTPUTS,
    Surface, TASKBAR_SPACE, key,
};
use libfoddi::ipc::{self, Handle, rights};
use libfoddi::println;
use libfoddi::process::{self, Grant};
use libfoddi::syscall;

use crate::calendar::{self, Calendar, Part};
use crate::consent_card::ConsentCard;
use crate::health_card::HealthCard;
use crate::input;
use crate::lock::Lock;
use crate::music::{self, MusicUi};
use crate::notify::{Center, Click, NewMail};
use crate::profile;
use crate::quick::{self, Quick};
use crate::setup::Name;
use crate::sound::{self, SoundUi};
use crate::winmenu::{self, WinApp};
use crate::{
    APP_EXIT_SHIFT, CONSENT_CHANGED, CONSENT_READY, MUSIC_CHANGED, POWER_BUTTON, SOUND,
    TIMER_CARET, TIMER_CLOCK, TIMER_DISKS, TIMER_HEALTH, TIMER_MUSIC, TIMER_QUICK, TIMER_SOUND,
    TIMER_UPDATES, TIMER_WALL,
};
use libfoddi::fs::Mount;
use libfoddi::health;

/// Room for the name of the button under the pointer, next to the taskbar
/// inside its surface: above or below a bar at the bottom or the top,
/// beside one at the left or the right.
const TIP_ROOM: i32 = 34;
const TIP_ROOM_SIDE: i32 = 190;
/// Gap between the centre buttons (Start and the apps).
const BUTTON_GAP: i32 = 4;
/// Tray buttons (notifications, Claude, language, clock): their length
/// along the bar.
const TRAY_W: i32 = 36;
const LANG_W: i32 = 44;
const CLOCK_W: i32 = 96;
/// The clock on one line, in the slim bar at the top.
const CLOCK_W_SLIM: i32 = 132;
/// How much of the taskbar tint's opacity stays over frosted glass, in
/// percent: docked, and floating (which shows more of the desktop).
const DOCK_TINT: u32 = 80;
const FLOAT_TINT: u32 = 58;
/// A floating bar: space between its round corners and the first and last
/// button, and between the apps and the tray.
const FLOAT_PAD: i32 = 10;
const FLOAT_SPLIT: i32 = 17;
/// Gap between the Start menu and the taskbar.
const MENU_GAP: i32 = 10;
/// Shadow margin around the app menu inside its surface.
const MENU_MARGIN: i32 = 16;
const MENU_W: i32 = 300;
const ROW_H: i32 = 40;
/// As low as a row gets on a small screen: the icon and a little air.
const ROW_H_MIN: i32 = 26;
/// The strip with the power buttons at the bottom of the Start menu.
const POWER_H: i32 = 56;
const MAX_TASKS: usize = 8;
const MAX_RUNNING: usize = 8;
/// Mail's file that says whether to look for new messages, and how often.
const MAIL_NOTICES: &str = "FoddiOS/mail/notices";
const MAIL_EVERY_MS: u64 = 5 * 60_000;

/// An app of the taskbar and the Start menu.
struct App {
    /// Program name in the initrd; empty for apps not written yet.
    program: &'static str,
    title: &'static str,
    glyph: Icon,
    color: Color,
    /// May change system-wide display settings.
    system: bool,
    /// The service capability it gets besides the display.
    service: Service,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Service {
    /// Nothing besides the display (`service none` in `app.txt`).
    Display,
    /// The vfs (reads and writes files).
    Files,
    /// claude-d (talks to Claude).
    Claude,
    /// claude-d with the Settings badge, and the update service.
    ClaudeSettings,
    /// The shell's app endpoint, only when running live (the welcome app
    /// asks the shell for the installer).
    Installer,
    /// The update service (About shows the running version).
    Updates,
    /// System control (the process list, ending processes), plus a netd
    /// badge of its own and storaged's look-only badge for the
    /// performance graphs (the Task Manager, ADR-0072).
    Monitor,
    /// netd, with a badge of its own for each start (the browser).
    Net,
    /// Disk management (`storaged`): the Disk Manager.
    Storage,
    /// netd with a badge of its own, and the vfs (`service netfiles`: the
    /// weather app's forecasts and saved places).
    NetFiles,
    /// As `Accounts`, with claude-d without tools and the shell to open
    /// Calendar before `authd`, each with Mail's badge.
    Mail,
    /// As `NetFiles`, plus `authd` with the app's own badge (`service
    /// accounts`): for apps that sign in to the user's accounts and keep
    /// their passwords and tokens there (ADR-0096).
    Accounts,
    /// The vfs, system control, claude-d and a netd badge of its own (the
    /// terminal).
    Terminal,
    /// The virtual machine manager (`vmmd`): the Virtual machines app.
    Vms,
    /// The local model service (`llmd`): the Local models app.
    Models,
}

/// `Running::app` of a Windows program (winrun), which is not in `APPS`.
const WINDOWS_PROGRAM: usize = usize::MAX;
/// `Running::app` of the installer, which is not in `APPS` either.
const INSTALLER: usize = usize::MAX - 1;

/// netd badges for apps start above this (init uses 1 and 2).
const NET_BADGE_BASE: u64 = libfoddi::net::APP_BADGE_BASE;

/// An app tile in the theme's accent colour instead of its own.
const BRAND_TILE: Color = Color(1 << 24);

/// The colour of an app's tile.
fn tile_color(c: Color) -> Color {
    if c == BRAND_TILE { color::primary() } else { c }
}

include!(concat!(env!("OUT_DIR"), "/registry.rs"));

/// Start menu rows: the apps, then the installed Windows programs.
const MAX_ROWS: usize = APPS.len() + winmenu::MAX;
/// The tile of a Windows program in the Start menu.
const WINDOWS_TILE: Color = Color::hex(0x3b82f6);
/// Where the launch block of a Windows program is mapped while it is
/// written (one page).
const LAUNCH_BUF: u64 = 0x1700_0000;
/// Where a launch block that a program passed is mapped, and the shell's
/// own copy of it (at most `MAX_LAUNCH` bytes each, as winrun reads).
const LAUNCH_FROM: u64 = 0x1710_0000;
const LAUNCH_COPY: u64 = 0x1720_0000;
const MAX_LAUNCH: u64 = 128 << 10;

/// The height of the Start menu's panel with `rows` rows.
/// What the Start menu has besides its rows.
const MENU_REST: i32 = 76 + 8 + POWER_H;

/// The height of the Start menu on a screen `sh` high: its rows get lower
/// when they would not all fit.
fn menu_height(geom: &BarGeom, rows: usize, sh: i32) -> i32 {
    let bar = if geom.vertical() { 0 } else { geom.depth() + MENU_GAP };
    let fits = (sh - bar - MENU_GAP - MENU_REST) / rows as i32;
    MENU_REST + rows as i32 * fits.clamp(ROW_H_MIN, ROW_H)
}

/// Where the taskbar is and how its buttons are laid out (ADR-0069),
/// worked out from the setting and the main screen's size.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct BarGeom {
    cfg: Taskbar,
    /// The taskbar's surface on the main screen (relative to the screen's
    /// corner): the bar and the room for the names of its buttons. Fully
    /// transparent pixels let clicks through to the windows below.
    strip: Rect,
    /// The bar inside the surface.
    bar: Rect,
    /// Side of a centre button, of the app tile inside it and of its glyph.
    button: i32,
    tile: i32,
    glyph: i32,
    /// Along the bar, from its start: where the centre buttons begin and
    /// where the tray ends.
    first: i32,
    tray_end: i32,
    /// The clock's length along the bar.
    clock: i32,
    /// Tray buttons before the bell: the volume, the music player when it
    /// has no place next to the bar, and the sign that a program records.
    extras: i32,
}

impl BarGeom {
    fn new(cfg: Taskbar, w: i32, h: i32, extras: i32) -> BarGeom {
        let vertical = cfg.edge.vertical();
        let thick = cfg.thickness();
        let slim = cfg.edge == BarEdge::Top;
        let (button, tile, glyph) = if slim { (30, 22, 14) } else { (40, 28, 18) };
        let n = PINNED as i32 + 1;
        let centre = n * button + (n - 1) * BUTTON_GAP;
        let clock = match (vertical, slim) {
            (true, _) => 44,
            (false, true) => CLOCK_W_SLIM,
            (false, false) => CLOCK_W,
        };
        let icons = (extras + 3) * (TRAY_W + 4);
        let tray = icons + if vertical { 32 } else { LANG_W } + 4 + clock;
        // The screen's size along the bar and across it.
        let (along, across) = if vertical { (h, w) } else { (w, h) };
        let tip = if vertical { TIP_ROOM_SIDE } else { TIP_ROOM };
        // The bar's length and start along its edge, and the layout in it.
        let (len, start, first, tray_end) = if cfg.floating {
            let len = (FLOAT_PAD + centre + FLOAT_SPLIT + tray + FLOAT_PAD).min(along);
            (len, (along - len) / 2, FLOAT_PAD, len - FLOAT_PAD)
        } else {
            // In the middle, or as far before it as the tray needs.
            let end = along - 8;
            (along, 0, ((along - centre) / 2).min(end - tray - centre).max(0), end)
        };
        let margin = if cfg.floating { Taskbar::FLOAT_MARGIN } else { 0 };
        // The surface: along the edge it is the bar (a floating one with
        // room at both ends for the names of its end buttons); across it
        // is the margin, the bar and the room for the names. A docked bar
        // at the bottom keeps the extra room it always had.
        let grow = if cfg.floating && !vertical { 80.min(start) } else { 0 };
        let (s_start, s_len) = (start - grow, len + 2 * grow);
        let s_across = match (cfg.edge, cfg.floating) {
            (BarEdge::Bottom, false) => TASKBAR_SPACE + TIP_ROOM,
            _ => margin + thick + tip,
        };
        // Offsets across: from the screen edge the bar sits on.
        let far = matches!(cfg.edge, BarEdge::Bottom | BarEdge::Right);
        let s_pos = if far { across - s_across } else { 0 };
        let b_pos = if far { s_across - margin - thick } else { margin };
        let (strip, bar) = if vertical {
            (Rect::new(s_pos, s_start, s_across, s_len), Rect::new(b_pos, grow, thick, len))
        } else {
            (Rect::new(s_start, s_pos, s_len, s_across), Rect::new(grow, b_pos, len, thick))
        };
        BarGeom { cfg, strip, bar, button, tile, glyph, first, tray_end, clock, extras }
    }

    fn vertical(&self) -> bool {
        self.cfg.edge.vertical()
    }

    /// A rectangle on the bar: `len` long from `at` along it, `cross`
    /// wide and centred across it.
    fn item(&self, at: i32, len: i32, cross: i32) -> Rect {
        let b = self.bar;
        if self.vertical() {
            Rect::new(b.x + (b.w - cross) / 2, b.y + at, cross, len)
        } else {
            Rect::new(b.x + at, b.y + (b.h - cross) / 2, len, cross)
        }
    }

    /// Centre button `k` (0 is Start).
    fn button(&self, k: usize) -> Rect {
        self.item(self.first + k as i32 * (self.button + BUTTON_GAP), self.button, self.button)
    }

    /// The tray buttons: the quick panel, notifications, Claude, the
    /// keyboard layout, the clock. Sound's buttons ([`BarGeom::extra`])
    /// are between the first two.
    fn tray(&self) -> [Rect; 5] {
        let cross = self.cfg.thickness() - 8;
        let (claude, lang) = (TRAY_W, if self.vertical() { 32 } else { LANG_W });
        let clock = self.tray_end - self.clock;
        let lang_at = clock - 4 - lang;
        let claude_at = lang_at - 4 - claude;
        let bell_at = claude_at - 4 - claude;
        let quick_at = bell_at - (self.extras + 1) * (TRAY_W + 4);
        [
            self.item(quick_at, claude, cross),
            self.item(bell_at, claude, cross),
            self.item(claude_at, claude, cross),
            self.item(lang_at, lang, cross),
            self.item(clock, self.clock, cross),
        ]
    }

    /// Tray button number `k` before the bell, counted from the bell.
    fn extra(&self, k: i32) -> Rect {
        let step = (k + 1) * (TRAY_W + 4);
        let bell = self.tray()[1];
        let (dx, dy) = if self.vertical() { (0, -step) } else { (-step, 0) };
        Rect::new(bell.x + dx, bell.y + dy, bell.w, bell.h)
    }

    /// The width of the music player next to the bar on a screen `sw`
    /// wide; 0 where there is no place for it.
    fn music_room(&self, sw: i32) -> i32 {
        if self.vertical() || !self.cfg.floating || self.bar.h < music::CHIP_H {
            return 0;
        }
        MusicUi::chip_width(sw - self.strip.x - self.bar.right())
    }

    /// How far the bar's inner side is from its screen edge.
    fn depth(&self) -> i32 {
        self.cfg.thickness() + if self.cfg.floating { Taskbar::FLOAT_MARGIN } else { 0 }
    }

    /// Where a flyout `w` x `h` (its panel `margin` inside its surface)
    /// goes on a screen `sw` x `sh`: next to the bar, at the middle of the
    /// screen along the bar or at the bar's tray end (`at_end`).
    fn flyout(&self, sw: i32, sh: i32, w: i32, h: i32, margin: i32, at_end: bool) -> (i32, i32) {
        let gap = self.depth() + MENU_GAP - margin;
        let (along, size) = if self.vertical() { (sh, h) } else { (sw, w) };
        let end =
            if self.vertical() { self.strip.y + self.bar.y } else { self.strip.x + self.bar.x }
                + self.tray_end
                + if self.cfg.floating { FLOAT_PAD } else { 0 };
        let pos = if at_end { end - size + margin } else { (along - size) / 2 };
        let pos = pos.clamp(-margin, (along - size + margin).max(-margin));
        match self.cfg.edge {
            BarEdge::Bottom => (pos, sh - gap - h),
            BarEdge::Top => (pos, gap),
            BarEdge::Left => (gap, pos),
            BarEdge::Right => (sw - gap - w, pos),
        }
    }

    /// Space the notification cards keep free at the bottom and at the
    /// right of the screen.
    fn card_space(&self) -> (i32, i32) {
        match self.cfg.edge {
            BarEdge::Bottom if !self.cfg.floating => (TASKBAR_SPACE + TIP_ROOM, 0),
            BarEdge::Bottom => (self.depth() + TIP_ROOM, 0),
            BarEdge::Right => (24, self.depth()),
            _ => (24, 0),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Target {
    /// The Start button (the FoddiOS mark) in the middle of the taskbar.
    Start,
    /// An app button on the taskbar.
    App(usize),
    /// The sliders among the system icons: opens the quick panel.
    TrayQuick,
    /// The bell among the system icons: opens the notification list.
    TrayBell,
    /// The speaker among the system icons: opens the volume flyout.
    TrayVolume,
    /// The music player among the system icons, when it is not next to the
    /// taskbar.
    TrayMusic,
    /// The microphone among the system icons, there while a program
    /// records: opens Settings > Sound.
    TrayMicrophone,
    /// The Claude icon among the system icons: opens its panel.
    TrayClaude,
    /// The keyboard layout among the system icons (a click switches it).
    TrayLayout,
    /// The time and date (a click opens the calendar).
    TrayClock,
    MenuItem(usize),
    /// The padlock at the top of the Start menu.
    Lock,
    /// The power buttons at the bottom of the Start menu.
    Restart,
    ShutDown,
}

#[derive(Clone, Copy)]
struct Running {
    process: Handle,
    client: u64,
    app: usize,
    /// What healthd was last told: a window of it is on the screen.
    shown: Option<bool>,
}

/// An open window, from the display server's list.
#[derive(Clone, Copy)]
struct Task {
    id: u32,
    focused: bool,
    visible: bool,
    /// The owner's client id.
    client: u64,
    title: [u8; 32],
    title_len: usize,
}

impl Task {
    fn title(&self) -> &str {
        core::str::from_utf8(&self.title[..self.title_len]).unwrap_or("")
    }
}

pub struct Desktop<'a> {
    fonts: &'a Fonts,
    lang: Lang,
    name: Name,
    /// The main screen: the taskbar and the Start menu live there.
    origin: (i32, i32),
    width: i32,
    height: i32,
    /// One wallpaper per screen, with the screen's rectangle.
    walls: [Option<(Surface, Rect)>; MAX_OUTPUTS],
    /// The taskbar's place and layout.
    geom: BarGeom,
    /// The moving wallpaper's clock.
    motion: WallClock,
    /// The desktop is on screens that are not this machine's: a moving
    /// wallpaper stays still, since every frame of it would cross the
    /// network (or be drawn for nobody).
    away: bool,
    /// The account of the remote session that has the desktop now.
    session: Option<libfoddi::remote::Name>,
    /// The account whose remote session ended and locked the screens.
    left_by: Option<libfoddi::remote::Name>,
    bar: Surface,
    menu: Surface,
    menu_open: bool,
    /// What the user typed while the Start menu is open: the apps whose
    /// name or id contains it (ASCII, lower case).
    query: [u8; 24],
    query_len: usize,
    tasks: [Option<Task>; MAX_TASKS],
    running: [Option<Running>; MAX_RUNNING],
    hover: Option<Target>,
    pressed: Option<Target>,
    /// The minute shown by the clock.
    shown_minute: i64,
    /// The last netd badge given to an app.
    net_badge: u64,
    /// The notification centre, if its surfaces could be made.
    notices: Option<Center>,
    health: Option<HealthCard>,
    /// Questions about other AI programs.
    consent: Option<ConsentCard>,
    /// The keyboard layout.
    layout: Layout,
    /// The disk, where the appearance (when Settings changes it) and the
    /// keyboard layout are saved.
    disk: Option<Mount>,
    /// The calendar flyout above the clock, if it could be made.
    calendar: Option<Calendar>,
    /// The quick panel, if it could be made.
    quick: Option<Quick>,
    /// The display client of the assistant's panel, while it runs.
    chat: Option<u64>,
    /// Set while the assistant's panel is being started: the rectangle it
    /// grows from and the character that opened it.
    chat_from: Option<((i32, i32, i32, i32), u32)>,
    /// netd for the quick panel's network tile (a badge of the shell's
    /// own), connected when the panel first opens.
    net: Option<libfoddi::net::Net>,
    /// A panel opened next to the button clicked: no tooltip until
    /// the pointer moves to something else.
    no_tip: bool,
    /// The computer had an address when the quick panel opened; `None`
    /// when netd did not say.
    online: Option<bool>,
    /// The volume and the microphone, with a sound card.
    sound: Option<SoundUi>,
    /// The music player (ADR-0110), with a sound card.
    music: Option<MusicUi>,
    /// The music player has a button in the tray.
    music_button: bool,
    /// The page the next start of Settings opens on (start argument 0,
    /// bits 24-31; 0 = Home).
    settings_page: u64,
    /// The next start of Mail only looks for new messages, and when the
    /// next look is due (uptime, ms).
    mail_check: bool,
    mail_next_ms: u64,
    /// Mail's number for the message whose notification was clicked.
    mail_wanted: u64,
    /// The Windows programs of the Start menu (`winmenu`).
    win: [Option<WinApp>; winmenu::MAX],
    win_count: usize,
    /// The lock screen, while the screens are locked.
    lock: Option<Lock<'a>>,
    /// The sizes of the screens when their arrangement was last put back.
    screen_sizes: [(i32, i32); MAX_OUTPUTS],
    /// The user asked to lock (done once the event is handled).
    lock_wanted: bool,
    /// The capability to `authd` that Settings gets.
    auth_settings: Option<Handle>,
}

impl<'a> Desktop<'a> {
    pub fn new(
        d: &mut Display,
        fonts: &'a Fonts,
        lang: Lang,
        name: &Name,
        mut disk: Option<Mount>,
    ) -> Result<Desktop<'a>, i64> {
        // Set by `main` or by the setup.
        let layout = d.keyboard_layout().unwrap_or_default();
        let outputs = d.outputs();
        let p =
            outputs.iter().flatten().find(|o| o.primary).copied().unwrap_or(outputs[0].unwrap());
        let (w, h) = (p.width, p.height);
        let mut sound = SoundUi::new(d, &mut disk, (SOUND, TIMER_SOUND));
        // The voice service records under audiod badge 5 for the Claude
        // app, whose panel listens (ADR-0109): the user is asked once, like
        // for any program, and the prompt names the assistant.
        if let Some(s) = sound.as_mut() {
            s.register(5, "/boot/voiced");
        }
        let geom = BarGeom::new(foddi_gfx::theme::get().taskbar, w, h, tray_extras(&sound, false));
        let g = geom.strip;
        let bar = d.create(g.w, g.h, p.x + g.x, p.y + g.y, LAYER_TOP | FLAG_ALPHA, "")?;
        let mut win = [None; winmenu::MAX];
        let win_count = winmenu::scan(&mut disk, &mut win);
        if win_count > 0 {
            println!("shell: start menu has {win_count} Windows program(s)");
        }
        let menu_h = menu_height(&geom, APPS.len() + win_count, h);
        let m = MENU_MARGIN;
        let (mx, my) = geom.flyout(w, h, MENU_W + 2 * m, menu_h + 2 * m, m, false);
        let menu = d.create(
            MENU_W + 2 * m,
            menu_h + 2 * m,
            p.x + mx,
            p.y + my,
            LAYER_TOP | FLAG_POPUP | FLAG_ALPHA,
            "",
        )?;
        let mut desk = Desktop {
            fonts,
            lang,
            name: *name,
            origin: (p.x, p.y),
            width: w,
            height: h,
            walls: [const { None }; MAX_OUTPUTS],
            geom,
            motion: WallClock::new(),
            away: outputs.iter().flatten().any(|o| o.away),
            session: None,
            left_by: None,
            bar,
            menu,
            menu_open: false,
            query: [0; 24],
            query_len: 0,
            tasks: [None; MAX_TASKS],
            running: [None; MAX_RUNNING],
            hover: None,
            pressed: None,
            shown_minute: -1,
            net_badge: NET_BADGE_BASE,
            notices: None,
            health: None,
            consent: None,
            layout,
            disk,
            calendar: None,
            quick: None,
            chat: None,
            chat_from: None,
            net: None,
            online: None,
            no_tip: false,
            sound,
            music: None,
            music_button: false,
            settings_page: 0,
            mail_check: false,
            mail_next_ms: 0,
            mail_wanted: 0,
            win,
            win_count,
            lock: None,
            screen_sizes: libfoddi::screens::sizes(&outputs),
            lock_wanted: false,
            auth_settings: ipc::cap_mint(
                crate::AUTHD,
                rights::SEND | rights::GRANT,
                libfoddi::auth::BADGE_SETTINGS,
            )
            .ok(),
        };
        let (cw, ch) = calendar::size();
        let (cx, cy) = geom.flyout(w, h, cw, ch, (cw - calendar::PANEL_W) / 2, true);
        desk.calendar = Calendar::new(d, p.x + cx, p.y + cy)
            .map_err(|e| println!("shell: no calendar: error {e}"))
            .ok();
        let (qw, qh) = quick::size(desk.sound.is_some());
        let (qx, qy) = geom.flyout(w, h, qw, qh, quick::MARGIN, true);
        desk.quick = Quick::new(d, p.x + qx, p.y + qy, desk.sound.is_some())
            .map_err(|e| println!("shell: no quick panel: error {e}"))
            .ok();
        desk.place_sound(d);
        if desk.sound.is_some() {
            desk.music = MusicUi::new(d, MUSIC_CHANGED);
        }
        desk.place_music(d);
        desk.place_walls(d, &outputs);
        println!("shell: wallpaper {}", foddi_gfx::theme::get().wallpaper.id());
        desk.motion.arm(d, aurora::FRAME_MS);
        desk.draw_bar(d);
        let _ = d.show(&desk.bar, true);
        // The songs found before the shell was there.
        desk.check_music(d);
        desk.draw_menu(d);
        desk.arm_clock(d);
        // A desktop that starts inside a remote session (the first start
        // was done from another computer) knows whose it is.
        desk.session = desk.remote_account();
        let bits = (TIMER_DISKS, TIMER_UPDATES);
        let space = geom.card_space();
        desk.notices =
            Center::new(d, crate::STORAGE, crate::UPDATES, (p.x, p.y), w, h, space, bits)
                .map_err(|e| println!("shell: no notification centre: error {e}"))
                .ok();
        desk.check_notices(d, TIMER_DISKS | TIMER_UPDATES);
        if let Some(n) = &mut desk.notices {
            n.check_reminders(&mut desk.disk, d, desk.fonts, desk.lang);
        }
        desk.health =
            HealthCard::new(d, crate::HEALTH, (p.x, p.y), w, h, geom.card_space(), TIMER_HEALTH)
                .map_err(|e| println!("shell: no health card: error {e}"))
                .ok();
        desk.check_health(d);
        desk.consent = ConsentCard::new(d, (p.x, p.y), w, h)
            .map_err(|e| println!("shell: no questions from other AI programs: error {e}"))
            .ok();
        // The power button shuts down like Start > Shut down (ADR-0071).
        match libfoddi::system::power_button(crate::SYSTEM, d.notification, POWER_BUTTON) {
            Ok(true) => println!("shell: the power button shuts down the computer"),
            Ok(false) => println!("shell: this computer has no power button the system can see"),
            Err(e) => println!("shell: cannot watch the power button: error {e}"),
        }
        desk.log_bar();
        println!("shell: desktop ready");
        Ok(desk)
    }

    // ---- screens ----------------------------------------------------------

    /// Gives every screen a wallpaper, reusing those whose size fits.
    fn place_walls(
        &mut self,
        d: &mut Display,
        outputs: &[Option<libfoddi::display::Output>; MAX_OUTPUTS],
    ) {
        let t = self.motion.now();
        for (slot, o) in self.walls.iter_mut().zip(outputs) {
            let old = slot.take();
            let Some(o) = o else {
                if let Some((s, _)) = old {
                    let _ = d.destroy(s);
                }
                continue;
            };
            let r = Rect::new(o.x, o.y, o.width, o.height);
            match old {
                Some((s, at)) if at.w == r.w && at.h == r.h => {
                    if at != r {
                        let _ = d.move_to(&s, r.x, r.y);
                    }
                    *slot = Some((s, r));
                }
                old => {
                    if let Some((s, _)) = old {
                        let _ = d.destroy(s);
                    }
                    let Ok(mut s) = d.create(r.w, r.h, r.x, r.y, LAYER_BACKGROUND, "") else {
                        continue;
                    };
                    draw_wallpaper(&mut s, t);
                    let _ = d.show(&s, true);
                    *slot = Some((s, r));
                }
            }
        }
    }

    /// Puts the taskbar, the Start menu, the calendar and the cards where
    /// the taskbar setting and the main screen's size say; the taskbar
    /// gets a new surface when its size changed.
    fn place_bar(&mut self, d: &mut Display) {
        let (ox, oy) = self.origin;
        let (w, h) = (self.width, self.height);
        let cfg = foddi_gfx::theme::get().taskbar;
        // The music player is next to a floating bar when it fits there,
        // else it has a button.
        let without = BarGeom::new(cfg, w, h, tray_extras(&self.sound, false));
        self.music_button =
            self.music.as_ref().is_some_and(|m| m.any()) && without.music_room(w) == 0;
        let extras = tray_extras(&self.sound, self.music_button);
        self.geom = BarGeom::new(cfg, w, h, extras);
        let g = self.geom.strip;
        if (self.bar.width, self.bar.height) == (g.w, g.h) {
            let _ = d.move_to(&self.bar, ox + g.x, oy + g.y);
            self.draw_bar(d);
        } else {
            match d.create(g.w, g.h, ox + g.x, oy + g.y, LAYER_TOP | FLAG_ALPHA, "") {
                Ok(new) => {
                    let old = core::mem::replace(&mut self.bar, new);
                    let _ = d.destroy(old);
                    self.draw_bar(d);
                    let _ = d.show(&self.bar, true);
                }
                Err(e) => println!("shell: cannot resize the taskbar: error {e}"),
            }
        }
        let m = MENU_MARGIN;
        let (mx, my) = self.geom.flyout(w, h, self.menu.width, self.menu.height, m, false);
        let _ = d.move_to(&self.menu, ox + mx, oy + my);
        if let Some(cal) = &self.calendar {
            let (cw, ch) = calendar::size();
            let (cx, cy) = self.geom.flyout(w, h, cw, ch, (cw - calendar::PANEL_W) / 2, true);
            let _ = d.move_to(&cal.surface, ox + cx, oy + cy);
        }
        if let Some(q) = &self.quick {
            let (qw, qh) = quick::size(self.sound.is_some());
            let (qx, qy) = self.geom.flyout(w, h, qw, qh, quick::MARGIN, true);
            let _ = d.move_to(&q.surface, ox + qx, oy + qy);
        }
        self.place_sound(d);
        self.place_music(d);
        let space = self.geom.card_space();
        if let Some(n) = &self.notices {
            n.place(d, self.origin, w, h, space);
        }
        if let Some(c) = &self.consent {
            c.place(d, self.origin, self.width, self.height);
        }
        if let Some(c) = &self.health {
            c.place(d, self.origin, w, h, space);
        }
    }

    /// Puts the volume flyout and the question about the microphone in
    /// their places.
    fn place_sound(&mut self, d: &Display) {
        let (ox, oy) = self.origin;
        let (w, h) = (self.width, self.height);
        let (fw, fh) = SoundUi::FLYOUT;
        let (x, y) = self.geom.flyout(w, h, fw, fh, sound::MARGIN, true);
        if let Some(s) = &mut self.sound {
            s.place(d, (ox + x, oy + y), Rect::new(ox, oy, w, h));
        }
    }

    /// Puts the music player in its place.
    fn place_music(&mut self, d: &Display) {
        let (ox, oy) = self.origin;
        let g = self.geom;
        let bar = Rect::new(ox + g.strip.x + g.bar.x, oy + g.strip.y + g.bar.y, g.bar.w, g.bar.h);
        let next_to = (g.music_room(self.width) > 0).then_some(bar);
        let screen = Rect::new(ox, oy, self.width, self.height);
        if let Some(m) = &mut self.music {
            let end = match g.cfg.edge {
                BarEdge::Left => bar.right() + MENU_GAP + music::PANEL_W,
                BarEdge::Right => bar.x - MENU_GAP,
                _ => bar.right(),
            };
            let depth = if g.vertical() { MENU_GAP } else { g.depth() + MENU_GAP };
            m.place(d, screen, next_to, end, (depth, g.cfg.edge == BarEdge::Top));
            m.draw_all(d, self.fonts, self.lang);
        }
    }

    /// Settings changed the theme or the mode: redraw everything and save
    /// it for the next boot.
    fn restyle(&mut self, d: &mut Display, code: u32) {
        let before = foddi_gfx::theme::get();
        foddi_gfx::theme::apply(code);
        let now = foddi_gfx::theme::get();
        if now.wallpaper != before.wallpaper {
            println!("shell: wallpaper {}", now.wallpaper.id());
            self.motion.frames = 0;
        }
        if now.taskbar != before.taskbar {
            self.set_menu(d, false);
            self.set_calendar(d, false);
            self.set_quick(d, false);
            self.set_volume_open(d, false);
            self.set_music(d, false);
            self.place_bar(d);
            self.log_bar();
        }
        let t = self.motion.now();
        for (s, _) in self.walls.iter_mut().flatten() {
            draw_wallpaper(s, t);
            let _ = d.present_all(s);
        }
        self.motion.arm(d, aurora::FRAME_MS);
        self.draw_bar(d);
        self.draw_menu(d);
        if let Some(cal) = self.calendar.as_mut().filter(|c| c.open) {
            cal.draw(d, self.fonts, self.lang);
        }
        self.draw_quick(d);
        if let Some(n) = self.notices.as_mut() {
            n.restyle(d, self.fonts, self.lang);
        }
        if let Some(s) = self.sound.as_mut() {
            s.restyle(d, self.fonts, self.lang);
        }
        if let Some(m) = self.music.as_mut() {
            m.draw_all(d, self.fonts, self.lang);
        }
        if let Some(c) = self.consent.as_mut() {
            c.draw(d, self.fonts, self.lang);
        }
        profile::save_appearance(&mut self.disk, foddi_gfx::theme::get());
    }

    /// The account connected by remote desktop now, as remoted reports it.
    fn remote_account(&mut self) -> Option<libfoddi::remote::Name> {
        let status = self.disk.as_mut().and_then(libfoddi::remote::Status::read)?;
        status.client.map(|c| c.account)
    }

    /// A remote session began or ended (the screens change at both
    /// moments, and remoted has written who is connected before). When
    /// one ends, or another account takes the desktop over, the screens
    /// lock (ADR-0096): whoever comes next signs in at the lock screen,
    /// with the password when there is one. Only the account whose
    /// session ended is let in again without it: it had the desktop open
    /// and has just signed in to the remote desktop server again.
    fn session_changed(&mut self, d: &mut Display) {
        let now = self.remote_account();
        if now == self.session {
            return;
        }
        let before = core::mem::replace(&mut self.session, now);
        // No account names in these lines: the journal may go to a
        // diagnosis (ADR-0042).
        if let Some(who) = now
            && self.lock.is_some()
        {
            if self.left_by == Some(who) {
                self.unlock(d, false);
                println!("shell: desktop unlocked for the account that left it");
            } else {
                println!("shell: the desktop stays locked for another account");
            }
            return;
        }
        // A lock that was there already (the padlock, no input for a
        // while) stays as it is, and opens for nobody by itself.
        if let Some(who) = before
            && self.lock.is_none()
        {
            self.lock(d);
            if self.lock.is_some() {
                self.left_by = Some(who);
                println!("shell: locked when a remote session ended");
            }
        }
    }

    /// Takes the lock screen away: after a sign-in at it, or for the
    /// account whose remote session had locked the screens.
    fn unlock(&mut self, d: &mut Display, signed_in: bool) {
        self.left_by = None;
        if let Some(lock) = self.lock.take() {
            self.motion = if signed_in { lock.close(d) } else { lock.dismiss(d) };
            self.motion.arm(d, aurora::FRAME_MS);
            self.draw_bar(d);
            if let Some(c) = self.consent.as_mut() {
                c.locked(d, self.fonts, self.lang, false);
            }
        }
    }

    /// Screens were added or rearranged: follow the main one.
    fn outputs_changed(&mut self, d: &mut Display) {
        // Other screens than before: they may have a saved arrangement.
        let sizes = libfoddi::screens::sizes(&d.outputs());
        if core::mem::replace(&mut self.screen_sizes, sizes) != sizes {
            profile::restore_screens(&mut self.disk, d);
        }
        let outputs = d.outputs();
        let Some(p) = outputs.iter().flatten().find(|o| o.primary).copied() else { return };
        let away = outputs.iter().flatten().any(|o| o.away);
        if away != self.away {
            self.away = away;
            if away {
                println!(
                    "shell: the wallpaper stays still while the desktop is not on this machine"
                );
            } else {
                println!("shell: the wallpaper may move again");
                self.motion.arm(d, aurora::FRAME_MS);
            }
        }
        self.set_menu(d, false);
        self.place_walls(d, &outputs);
        self.origin = (p.x, p.y);
        (self.width, self.height) = (p.width, p.height);
        self.set_calendar(d, false);
        self.set_volume_open(d, false);
        self.place_bar(d);
        let n = outputs.iter().flatten().count();
        println!("shell: {n} screen(s), primary at {},{} size {}x{}", p.x, p.y, p.width, p.height);
        self.log_bar();
    }

    /// Draws the next frame of a moving wallpaper and asks for the one
    /// after it. The wait grows with the time the frame took (drawing it
    /// and composing the screen, see [`frame_wait`]), so the wallpaper
    /// never takes more than about an eighth of one processor, and far
    /// less on a slow computer.
    fn wall_frame(&mut self, d: &Display) {
        self.motion.fired();
        if !wallpaper_moves() || self.away {
            return;
        }
        let start = syscall::uptime_ms();
        let t = self.motion.now();
        for (s, _) in self.walls.iter_mut().flatten() {
            draw_wallpaper(s, t);
            let _ = d.present_all(s);
        }
        let took = syscall::uptime_ms().saturating_sub(start);
        self.motion.frames += 1;
        match self.motion.frames {
            2 => println!("shell: wallpaper moving, {took} ms a frame"),
            3 => println!("shell: wallpaper still moving"),
            _ => {}
        }
        self.motion.arm(d, frame_wait(took));
    }

    // ---- layout -------------------------------------------------------------

    /// The Start button (taskbar-surface coordinates).
    fn start_rect(&self) -> Rect {
        self.geom.button(0)
    }

    /// The button of pinned app `i`.
    fn icon_rect(&self, i: usize) -> Rect {
        self.geom.button(i + 1)
    }

    fn clock_rect(&self) -> Rect {
        self.geom.tray()[4]
    }

    fn lang_rect(&self) -> Rect {
        self.geom.tray()[3]
    }

    fn claude_rect(&self) -> Rect {
        self.geom.tray()[2]
    }

    fn bell_rect(&self) -> Rect {
        self.geom.tray()[1]
    }

    fn quick_rect(&self) -> Rect {
        self.geom.tray()[0]
    }

    /// The volume button, with a sound card.
    fn volume_rect(&self) -> Option<Rect> {
        (self.geom.extras > 0).then(|| self.geom.extra(0))
    }

    /// The microphone sign, while a program records.
    fn microphone_rect(&self) -> Option<Rect> {
        let k = 1 + self.music_button as i32;
        (self.geom.extras > k).then(|| self.geom.extra(k))
    }

    /// The music player's button, when it is not next to the bar.
    fn music_rect(&self) -> Option<Rect> {
        (self.music_button && self.geom.extras > 1).then(|| self.geom.extra(1))
    }

    fn state(&self, t: Target) -> State {
        if self.pressed == Some(t) && self.hover == Some(t) {
            State::Pressed
        } else if self.hover == Some(t) {
            State::Hover
        } else {
            State::Normal
        }
    }

    /// The open windows of app `i`, matched by title: the app's name, or
    /// the name followed by " - " and what the window shows (the browser
    /// adds the page title).
    fn windows_of(&self, i: usize) -> impl Iterator<Item = &Task> {
        let title = tr(self.lang, APPS[i].title);
        self.tasks.iter().flatten().filter(move |t| {
            t.title() == title
                || t.title().strip_prefix(title).is_some_and(|rest| rest.starts_with(" - "))
        })
    }

    // ---- drawing ------------------------------------------------------------

    /// Redraws the taskbar, its tooltip and the clock.
    fn draw_bar(&mut self, d: &Display) {
        let f = self.fonts;
        let g = self.geom;
        let cfg = g.cfg;
        let (w, h) = (self.bar.width, self.bar.height);
        let lang = self.lang;
        let start = self.start_rect();
        let start_state = self.state(Target::Start);
        let menu_open = self.menu_open;
        let buttons: [Rect; PINNED] = core::array::from_fn(|i| self.icon_rect(i));
        let states: [State; PINNED] = core::array::from_fn(|i| self.state(Target::App(i)));
        let open: [bool; PINNED] = core::array::from_fn(|i| self.windows_of(i).next().is_some());
        let front: [bool; PINNED] =
            core::array::from_fn(|i| self.windows_of(i).any(|t| t.focused && t.visible));
        let quick = self.quick_rect();
        let quick_open = self.quick.as_ref().is_some_and(|q| q.open);
        let quick_state = if quick_open { State::Hover } else { self.state(Target::TrayQuick) };
        let bell = self.bell_rect();
        let bell_state = self.state(Target::TrayBell);
        let (unread, list_open) =
            self.notices.as_ref().map_or((false, false), |n| (n.unread(), n.list_open()));
        let claude = self.claude_rect();
        let claude_state = self.state(Target::TrayClaude);
        let lang_r = self.lang_rect();
        let layout_state = self.state(Target::TrayLayout);
        let layout = self.layout;
        let clock = self.clock_rect();
        let clock_open = self.calendar.as_ref().is_some_and(|c| c.open);
        let clock_state = if clock_open { State::Hover } else { self.state(Target::TrayClock) };
        let now = time::local(syscall::time_zone(), syscall::time_now_ms());
        let volume = self.volume_rect().zip(self.sound.as_ref()).map(|(r, s)| {
            let state = if s.open { State::Hover } else { self.state(Target::TrayVolume) };
            (r, sound::volume_icon(s.now), state, !s.open)
        });
        let microphone = self.microphone_rect().map(|r| (r, self.state(Target::TrayMicrophone)));
        let music = self.music_rect().map(|r| {
            let open = self.music.as_ref().is_some_and(|m| m.open);
            (r, if open { State::Hover } else { self.state(Target::TrayMusic) })
        });
        let mut tip_text = [0u8; 160];
        let sound = self.sound.as_ref();
        let tip = match self.hover.filter(|_| !self.no_tip) {
            // Not over the open menu, which the tip would poke out of.
            Some(Target::Start) if !menu_open => Some((start, tr(lang, "taskbar.start"))),
            Some(Target::App(i)) if i < PINNED => Some((buttons[i], tr(lang, APPS[i].title))),
            Some(Target::TrayQuick) => Some((quick, tr(lang, "quick.title"))),
            Some(Target::TrayBell) => Some((bell, tr(lang, "notice.title"))),
            Some(Target::TrayVolume) => volume
                .filter(|v| v.3)
                .zip(sound)
                .map(|(v, s)| (v.0, s.volume_tip(lang, &mut tip_text))),
            Some(Target::TrayMicrophone) => microphone
                .zip(sound)
                .map(|(m, s)| (m.0, s.recording_tip(lang, &f.medium14, &mut tip_text))),
            Some(Target::TrayMusic) => music.map(|m| (m.0, tr(lang, "music.title"))),
            Some(Target::TrayClaude) => Some((claude, tr(lang, "app.claude"))),
            Some(Target::TrayLayout) => Some((lang_r, tr(lang, layout_tip(layout)))),
            _ => None,
        };
        let mut c = Canvas::new_argb(self.bar.pixels(), w, h, w as usize);
        c.clear();
        let bar = g.bar;
        // Highlights have rounder corners in a floating bar, and are round
        // with round icons.
        let button_round = if cfg.round_icons { g.button / 2 } else { 6 };
        let tray_round = if cfg.floating { 10 } else { 6 };
        if cfg.floating {
            // A sheet of glass with round corners and a soft shadow, no
            // rim, and more of the desktop showing through than a docked
            // bar lets.
            let round = Taskbar::FLOAT_RADIUS;
            c.drop_shadow(bar, round, 8, 2, color::shadow(), color::shadow_alpha() / 3);
            let alpha = color::taskbar_alpha() * FLOAT_TINT / 100;
            c.fill_round_rect_alpha(bar, round, color::taskbar(), alpha);
            // A hairline between the apps and the tray.
            let n = PINNED as i32 + 1;
            let at = g.first + n * g.button + (n - 1) * BUTTON_GAP + FLOAT_SPLIT / 2;
            let line = g.item(at, 1, g.button - 16);
            c.fill_rect_alpha(line, color::taskbar_edge(), 2 * color::taskbar_edge_alpha());
        } else {
            // Translucent, with a hairline on the side facing the desktop.
            c.fill_rect_alpha(bar, color::taskbar(), color::taskbar_alpha() * DOCK_TINT / 100);
            let edge = match cfg.edge {
                BarEdge::Bottom => Rect::new(bar.x, bar.y, bar.w, 1),
                BarEdge::Top => Rect::new(bar.x, bar.bottom() - 1, bar.w, 1),
                BarEdge::Left => Rect::new(bar.right() - 1, bar.y, 1, bar.h),
                BarEdge::Right => Rect::new(bar.x, bar.y, 1, bar.h),
            };
            c.fill_rect_alpha(edge, color::taskbar_edge(), color::taskbar_edge_alpha());
        }

        // Start: the FoddiOS mark on a tile in the accent colour.
        let pill = if menu_open { State::Hover } else { start_state };
        hover_pill(&mut c, start, pill, button_round);
        let tile = centred(start, g.tile);
        ui::app_tile(&mut c, tile, cfg.tile_radius(g.tile), color::primary());
        let mark = "F";
        let mark_font = if g.tile >= 28 { &f.semibold18 } else { &f.medium14 };
        let mw = mark_font.width(mark);
        mark_font.draw_centered_v(
            &mut c,
            tile.x + (tile.w - mw) / 2,
            tile.y,
            tile.h,
            mark,
            color::on_primary(),
        );

        // The apps: a line icon on a coloured tile (or alone, with one-colour
        // icons), and a mark next to it while the app runs: long and in
        // the accent colour for the app in front.
        for (i, app) in APPS.iter().enumerate().take(PINNED) {
            let r = buttons[i];
            let ready = !app.program.is_empty();
            hover_pill(
                &mut c,
                r,
                if open[i] && states[i] == State::Normal { State::Disabled } else { states[i] },
                button_round,
            );
            let lift = if states[i] == State::Pressed { 1 } else { 0 };
            let t = centred(r, g.tile);
            let t = Rect::new(t.x, t.y + lift, t.w, t.h);
            if cfg.minimal_icons {
                let s = g.glyph + 4;
                let ink = if ready { color::foreground() } else { color::muted() };
                icon::draw(&mut c, app.glyph, t.x + (t.w - s) / 2, t.y + (t.h - s) / 2, s, ink);
            } else if cfg.soft_icons && ready {
                let fill = tile_color(app.color);
                ui::soft_tile(&mut c, t, cfg.tile_radius(g.tile));
                let s = g.glyph + 2;
                let (ix, iy) = (t.x + (t.w - s) / 2, t.y + (t.h - s) / 2);
                icon::draw_weight(&mut c, app.glyph, ix, iy, s, ui::soft_ink(fill), 3);
            } else {
                let fill = if ready { tile_color(app.color) } else { color::tile_disabled() };
                if ready {
                    ui::app_tile(&mut c, t, cfg.tile_radius(g.tile), fill);
                } else {
                    c.fill_round_rect(t, cfg.tile_radius(g.tile), fill);
                }
                let s = g.glyph;
                let ink = if ready { color::on_tile() } else { color::muted() };
                icon::draw(&mut c, app.glyph, t.x + (t.w - s) / 2, t.y + (t.h - s) / 2, s, ink);
            }
            if open[i] {
                let (len, col) =
                    if front[i] { (16, color::primary()) } else { (6, color::muted()) };
                // Under the icon, or on the screen-edge side of a bar at the side.
                let line = match cfg.edge {
                    BarEdge::Left => Rect::new(r.x - 2, r.y + (r.h - len) / 2, 3, len),
                    BarEdge::Right => Rect::new(r.right() - 1, r.y + (r.h - len) / 2, 3, len),
                    _ => Rect::new(r.x + (r.w - len) / 2, r.bottom() - 3, len, 3),
                };
                c.fill_round_rect(line, 1, col);
            }
        }

        // System icons: the quick panel, the microphone while a program
        // records, the volume, notifications (a dot while some are unseen),
        // Claude and the language, then the time and date.
        let s = 18;
        hover_pill(&mut c, quick, quick_state, tray_round);
        let (qx, qy) = (quick.x + (quick.w - s) / 2, quick.y + (quick.h - s) / 2);
        icon::draw(&mut c, icons::SLIDERS_HORIZONTAL, qx, qy, s, color::foreground());
        if let Some((r, state)) = microphone {
            // Filled, so it stands out from the other icons.
            hover_pill(&mut c, r, state, tray_round);
            let disc = centred(r, 26);
            c.fill_circle(disc.x + 13, disc.y + 13, 13, color::danger());
            let white = Color::hex(0xffffff);
            icon::draw(&mut c, icons::MIC, disc.x + 5, disc.y + 5, 16, white);
        }
        if let Some((r, glyph, state, _)) = volume {
            hover_pill(&mut c, r, state, tray_round);
            let at = centred(r, s);
            icon::draw(&mut c, glyph, at.x, at.y, s, color::foreground());
        }
        if let Some((r, state)) = music {
            hover_pill(&mut c, r, state, tray_round);
            let at = centred(r, s);
            icon::draw(&mut c, icons::MUSIC, at.x, at.y, s, color::foreground());
        }
        hover_pill(&mut c, bell, if list_open { State::Hover } else { bell_state }, tray_round);
        let (bx, by) = (bell.x + (bell.w - s) / 2, bell.y + (bell.h - s) / 2);
        icon::draw(&mut c, icons::BELL, bx, by, s, color::foreground());
        if unread {
            c.fill_round_rect(Rect::new(bx + s - 5, by - 2, 8, 8), 4, color::primary());
        }
        hover_pill(&mut c, claude, claude_state, tray_round);
        let spark = if cfg.minimal_icons { color::foreground() } else { Color::hex(0x6366f1) };
        icon::draw(
            &mut c,
            icons::SPARKLES,
            claude.x + (claude.w - s) / 2,
            claude.y + (claude.h - s) / 2,
            s,
            spark,
        );
        hover_pill(&mut c, lang_r, layout_state, tray_round);
        let code = tr(lang, layout_label(layout));
        let cw = f.medium14.width(code);
        f.medium14.draw_centered_v(
            &mut c,
            lang_r.x + (lang_r.w - cw) / 2,
            lang_r.y,
            lang_r.h,
            code,
            color::foreground(),
        );
        hover_pill(&mut c, clock, clock_state, tray_round);
        let mut time_text = Text::<8>::new();
        let _ = write!(time_text, "{:02}:{:02}", now.hour, now.minute);
        let days = time::days_from_civil(now.year, now.month, now.day);
        let mut day_key = Text::<8>::new();
        let _ = write!(day_key, "day.{}", (days + 4).rem_euclid(7));
        let mut month_key = Text::<12>::new();
        let _ = write!(month_key, "month.{}", now.month);
        let mut date_text = Text::<24>::new();
        if cfg.edge.vertical() {
            // No room for the day's name beside the bar's buttons.
            let _ = write!(date_text, "{} {}", now.day, tr_dyn(lang, month_key.as_str()));
        } else {
            let _ = write!(
                date_text,
                "{} {} {}",
                tr_dyn(lang, day_key.as_str()),
                now.day,
                tr_dyn(lang, month_key.as_str())
            );
        }
        let tw = f.medium14.width(time_text.as_str());
        let dw = f.regular14.width(date_text.as_str());
        if cfg.edge == BarEdge::Top {
            // The slim bar: the date, then the time, on one line.
            let x = clock.right() - 8 - tw;
            f.medium14.draw_centered_v(
                &mut c,
                x,
                clock.y,
                clock.h,
                time_text.as_str(),
                color::foreground(),
            );
            f.regular14.draw_centered_v(
                &mut c,
                x - 8 - dw,
                clock.y,
                clock.h,
                date_text.as_str(),
                color::muted(),
            );
        } else {
            // Two lines: at the right of a bar at the bottom, centred in
            // one at the side.
            let top = clock.y + (clock.h - 40) / 2;
            let (tx, dx) = if cfg.edge.vertical() {
                (clock.x + (clock.w - tw) / 2, clock.x + (clock.w - dw) / 2)
            } else {
                (clock.right() - 8 - tw, clock.right() - 8 - dw)
            };
            f.medium14.draw(&mut c, tx, top + 17, time_text.as_str(), color::foreground());
            f.regular14.draw(&mut c, dx, top + 35, date_text.as_str(), color::muted());
        }

        // The name of the button under the pointer, next to it on the
        // side of the desktop.
        if let Some((r, label)) = tip {
            let lw = f.medium14.width(label) + 20;
            let across = (r.x + r.w / 2 - lw / 2).clamp(4, (w - 4 - lw).max(4));
            let tip = match cfg.edge {
                BarEdge::Bottom => Rect::new(across, bar.y - 34, lw, 26),
                BarEdge::Top => Rect::new(across, bar.bottom() + 8, lw, 26),
                BarEdge::Left => Rect::new(bar.right() + 8, r.y + (r.h - 26) / 2, lw, 26),
                BarEdge::Right => Rect::new(bar.x - 8 - lw, r.y + (r.h - 26) / 2, lw, 26),
            };
            c.fill_round_rect_alpha(tip, 7, color::tooltip(), 236);
            c.stroke_round_rect(tip, 7, 1, color::tooltip_border());
            f.medium14.draw_centered_v(
                &mut c,
                tip.x + 10,
                tip.y,
                tip.h,
                label,
                color::foreground(),
            );
        }
        // Glass: the server blurs the desktop below the bar itself.
        let (glass, round) = if cfg.floating { (bar, Taskbar::FLOAT_RADIUS) } else { (bar, 0) };
        let _ = d.set_glass(&self.bar, (glass.x, glass.y, glass.w, glass.h), round);
        let _ = d.present_all(&self.bar);
    }

    fn query(&self) -> &str {
        core::str::from_utf8(&self.query[..self.query_len]).unwrap_or("")
    }

    /// True when app `i` matches what was typed in the Start menu.
    fn matches(&self, i: usize) -> bool {
        let q = self.query();
        if q.is_empty() {
            return true;
        }
        let has = |s: &str| {
            s.as_bytes()
                .windows(q.len())
                .any(|w| w.iter().zip(q.bytes()).all(|(a, b)| a.to_ascii_lowercase() == b))
        };
        match self.win_app(i) {
            Some(w) => has(w.name()),
            None => has(APPS[i].program) || has(tr(self.lang, APPS[i].title)),
        }
    }

    /// The Windows program of Start menu entry `i`, if it is one (entries
    /// past `APPS`).
    fn win_app(&self, i: usize) -> Option<&WinApp> {
        i.checked_sub(APPS.len()).and_then(|j| self.win.get(j)?.as_ref())
    }

    /// Whether Start menu entry `i` can be opened.
    fn can_open(&self, i: usize) -> bool {
        self.win_app(i).is_some() || APPS.get(i).is_some_and(|a| !a.program.is_empty())
    }

    /// The entry (an app, or a Windows program past `APPS`) shown in row
    /// `row` of the Start menu.
    fn menu_app(&self, row: usize) -> Option<usize> {
        (0..APPS.len() + self.win_count).filter(|&i| self.matches(i)).nth(row)
    }

    /// A key while the Start menu is open: typing searches, Enter opens
    /// the first app found, Escape closes the menu.
    fn menu_key(&mut self, d: &Display, code: u32) {
        match code {
            key::ESCAPE => return self.set_menu(d, false),
            key::ENTER => {
                if let Some(i) = self.menu_app(0).filter(|&i| self.can_open(i)) {
                    let what =
                        self.win_app(i).map_or(APPS.get(i).map_or("", |a| a.program), |w| w.name());
                    println!("shell: start menu search '{}' opens {}", self.query(), what);
                    self.set_menu(d, false);
                    self.open_entry(d, i);
                }
                return;
            }
            key::BACKSPACE => self.query_len = self.query_len.saturating_sub(1),
            c if (0x20..0x7f).contains(&c) && self.query_len < self.query.len() => {
                self.query[self.query_len] = (c as u8).to_ascii_lowercase();
                self.query_len += 1;
            }
            _ => return,
        }
        self.draw_menu(d);
    }

    /// The height of a row, from that of the menu.
    fn row_h(&self) -> i32 {
        let rows = (APPS.len() + self.win_count) as i32;
        (self.menu.height - 2 * MENU_MARGIN - MENU_REST) / rows
    }

    /// Menu rows in menu-surface coordinates.
    fn menu_rows(&self) -> [Rect; MAX_ROWS] {
        let m = MENU_MARGIN;
        let h = self.row_h();
        core::array::from_fn(|i| Rect::new(m + 8, m + 76 + i as i32 * h, MENU_W - 16, h))
    }

    /// The Restart and Shut down buttons, side by side under the apps
    /// (menu-surface coordinates).
    fn power_rects(&self) -> [Rect; 2] {
        let m = MENU_MARGIN;
        let y = m + 76 + (APPS.len() + self.win_count) as i32 * self.row_h() + 8 + 10;
        let w = (MENU_W - 16 - 8) / 2;
        [Rect::new(m + 8, y, w, 36), Rect::new(m + 8 + w + 8, y, w, 36)]
    }

    /// The padlock at the right of the user's name.
    fn lock_rect(&self) -> Rect {
        Rect::new(MENU_MARGIN + MENU_W - 16 - 36, MENU_MARGIN + 18, 36, 36)
    }

    fn draw_menu(&mut self, d: &Display) {
        let f = self.fonts;
        let m = MENU_MARGIN;
        let (w, h) = (self.menu.width, self.menu.height);
        let states: [State; MAX_ROWS] = core::array::from_fn(|row| match self.menu_app(row) {
            Some(i) if self.can_open(i) => self.state(Target::MenuItem(row)),
            _ => State::Disabled,
        });
        let rows = self.menu_rows();
        let visible: [Option<usize>; MAX_ROWS] = core::array::from_fn(|row| self.menu_app(row));
        let win = self.win;
        let (query, query_len) = (self.query, self.query_len);
        let power = self.power_rects();
        let power_states = [self.state(Target::Restart), self.state(Target::ShutDown)];
        let (padlock, padlock_state) = (self.lock_rect(), self.state(Target::Lock));
        let name = self.name;
        let lang = self.lang;
        let mut c = Canvas::new_argb(self.menu.pixels(), w, h, w as usize);
        c.clear();
        let panel = Rect::new(m, m, MENU_W, h - 2 * m);
        c.drop_shadow(panel, 12, 14, 4, color::shadow(), color::shadow_alpha() * 14 / 15);
        let (glass, round) = ui::glass_panel(&mut c, panel, 12);
        // Header: avatar with the initial, name, system name.
        let avatar = Rect::new(m + 16, m + 16, 40, 40);
        c.fill_circle(avatar.x + 20, avatar.y + 20, 20, color::primary());
        let initial = name.as_str().chars().next().unwrap_or('?');
        let mut buf = [0u8; 4];
        let initial = initial.to_uppercase().next().unwrap_or(initial).encode_utf8(&mut buf);
        let iw = f.semibold18.width(initial);
        f.semibold18.draw_centered_v(
            &mut c,
            avatar.x + (40 - iw) / 2,
            avatar.y,
            40,
            initial,
            color::on_primary(),
        );
        f.semibold16.draw(&mut c, m + 68, m + 33, name.as_str(), color::foreground());
        if query_len == 0 {
            f.regular14.draw(&mut c, m + 68, m + 52, "FoddiOS", color::muted());
        } else {
            let mut buf = [0u8; 64];
            let q = core::str::from_utf8(&query[..query_len]).unwrap_or("");
            let text = foddi_locale::tr_fmt(lang, "menu.search", q, &mut buf);
            f.regular14.draw(&mut c, m + 68, m + 52, text, color::primary());
        }
        if matches!(padlock_state, State::Hover | State::Pressed) {
            c.fill_round_rect(padlock, 6, color::nav_hover());
        }
        icon::draw(&mut c, icons::LOCK, padlock.x + 9, padlock.y + 9, 18, color::foreground());
        c.fill_rect(Rect::new(m + 12, m + 68, MENU_W - 24, 1), color::separator());
        let mut shown = 0;
        for (row, i) in visible.iter().enumerate().filter_map(|(r, i)| Some((r, (*i)?))) {
            shown += 1;
            if let Some(w) = i.checked_sub(APPS.len()).and_then(|j| win[j].as_ref()) {
                let r = rows[row];
                ui::menu_item(
                    &mut c,
                    &f.medium14,
                    r,
                    WINDOWS_TILE,
                    icons::APP_WINDOW,
                    w.name(),
                    states[row],
                );
                continue;
            }
            let app = &APPS[i];
            let label = tr(lang, app.title);
            let tile = tile_color(app.color);
            ui::menu_item(&mut c, &f.medium14, rows[row], tile, app.glyph, label, states[row]);
            if app.program.is_empty() {
                let soon = tr(lang, "menu.soon");
                let sw = f.regular14.width(soon);
                let r = rows[row];
                f.regular14.draw_centered_v(
                    &mut c,
                    r.right() - 10 - sw,
                    r.y,
                    r.h,
                    soon,
                    color::muted(),
                );
            }
        }
        if shown == 0 {
            let r = rows[0];
            f.regular14.draw_centered_v(
                &mut c,
                r.x + 12,
                r.y,
                r.h,
                tr(lang, "menu.no_results"),
                color::muted(),
            );
        }
        // Power: restart and shut down.
        c.fill_rect(Rect::new(m + 12, power[0].y - 10, MENU_W - 24, 1), color::separator());
        let buttons = [
            (power_states[0], icons::ROTATE_CW, "menu.restart"),
            (power_states[1], icons::POWER, "menu.shutdown"),
        ];
        for (r, (state, glyph, label)) in power.into_iter().zip(buttons) {
            if matches!(state, State::Hover | State::Pressed) {
                c.fill_round_rect(r, 6, color::nav_hover());
            }
            let label = tr(lang, label);
            let w = 16 + 8 + f.medium14.width(label);
            let x = r.x + (r.w - w) / 2;
            icon::draw(&mut c, glyph, x, r.y + (r.h - 16) / 2, 16, color::foreground());
            f.medium14.draw_centered_v(&mut c, x + 24, r.y, r.h, label, color::foreground());
        }
        let _ = d.set_glass(&self.menu, (glass.x, glass.y, glass.w, glass.h), round);
        let _ = d.present_all(&self.menu);
    }

    fn redraw_target(&mut self, d: &Display, t: Option<Target>) {
        match t {
            Some(
                Target::Start
                | Target::App(_)
                | Target::TrayQuick
                | Target::TrayBell
                | Target::TrayVolume
                | Target::TrayMusic
                | Target::TrayMicrophone
                | Target::TrayClaude
                | Target::TrayLayout
                | Target::TrayClock,
            ) => self.draw_bar(d),
            Some(Target::MenuItem(_) | Target::Lock | Target::Restart | Target::ShutDown) => {
                self.draw_menu(d)
            }
            None => {}
        }
    }

    // ---- notifications --------------------------------------------------

    /// storaged or updated signalled (`bits`): asks them what changed.
    fn check_notices(&mut self, d: &Display, bits: u64) {
        let Some(n) = &mut self.notices else { return };
        let mut changed = false;
        if bits & TIMER_DISKS != 0 {
            changed |= n.check_disks(d, self.fonts, self.lang);
        }
        if bits & TIMER_UPDATES != 0 {
            changed |= n.check_updates(d, self.fonts, self.lang);
        }
        if changed {
            self.draw_bar(d);
        }
    }

    fn check_health(&mut self, d: &Display) {
        if let Some(h) = &mut self.health {
            h.check(d, self.fonts, self.lang);
        }
        // healthd signals the same bit for its automatic fixes (ADR-0061).
        if let Some(n) = &mut self.notices
            && n.check_fixes(d, self.fonts, self.lang, crate::HEALTH)
        {
            self.draw_bar(d);
        }
    }

    /// A click on the health card's buttons.
    fn health_click(&mut self, d: &Display, e: &Event) -> bool {
        let Some(h) = &mut self.health else { return false };
        if e.surface != h.surface_id() {
            return false;
        }
        if e.is(EventKind::ButtonUp) && e.code == 0 {
            h.click(d, e.x, e.y);
        }
        true
    }

    fn set_notice_list(&mut self, d: &Display, open: bool) {
        if let Some(n) = &mut self.notices {
            n.set_list(d, self.fonts, self.lang, open);
            self.draw_bar(d);
        }
    }

    /// Events on the notification card or list: true when handled.
    fn notice_event(&mut self, d: &Display, e: &Event) -> bool {
        let Some(n) = &mut self.notices else { return false };
        if !n.owns(e.surface) {
            return false;
        }
        if e.is(EventKind::Dismissed) {
            n.dismissed();
            self.draw_bar(d);
        } else if e.is(EventKind::MouseMove) {
            n.hover(d, self.fonts, self.lang, e.surface, e.x, e.y);
        } else if e.is(EventKind::ButtonUp) && e.code == 0 {
            let click = n.click(d, self.fonts, self.lang, e.surface, e.x, e.y);
            if click.is_some() {
                self.draw_bar(d);
            }
            let app = match click {
                Some(Click::OpenSettings | Click::OpenHistory) => "settings",
                Some(Click::OpenCalendar) => "calendar",
                Some(Click::OpenMail(mark)) => {
                    // Mail asks for it when it gets the keyboard.
                    self.mail_wanted = mark;
                    "mail"
                }
                _ => return true,
            };
            if let Some(i) = APPS.iter().position(|a| a.program == app) {
                self.set_menu(d, false);
                if let Some(Click::OpenHistory) = click {
                    self.settings_page = SETTINGS_PAGE_HISTORY;
                }
                let _ = self.show_app(d, i);
                self.settings_page = 0;
            }
        }
        true
    }

    // ---- calendar ---------------------------------------------------------

    fn set_calendar(&mut self, d: &Display, open: bool) {
        let Some(cal) = self.calendar.as_mut() else { return };
        if cal.open == open {
            return;
        }
        cal.set_open(d, self.fonts, self.lang, open);
        if open {
            let (_, y, m) = cal.month();
            println!("shell: calendar open, {y}-{m:02}");
        }
        self.draw_bar(d);
    }

    /// Input on the calendar flyout. Returns true when it was for it.
    fn calendar_event(&mut self, d: &Display, e: &Event) -> bool {
        let (f, lang) = (self.fonts, self.lang);
        let Some(cal) = self.calendar.as_mut() else { return false };
        if e.surface != cal.surface.id {
            return false;
        }
        if e.is(EventKind::Dismissed) {
            cal.open = false;
            self.draw_bar(d);
            return true;
        }
        if e.is(EventKind::Scroll) {
            cal.scroll(d, f, lang, e.code as i32);
            let (view, y, m) = cal.month();
            println!("shell: calendar scrolled, {y}-{m:02} ({view:?})");
            return true;
        }
        let part = cal.part_at(f, lang, e.x, e.y);
        if e.is(EventKind::MouseMove) {
            cal.hover(d, f, lang, part);
        } else if e.is(EventKind::Leave) {
            cal.hover(d, f, lang, None);
        } else if e.is(EventKind::ButtonDown) && e.code == 0 {
            cal.press(d, f, lang, part);
        } else if e.is(EventKind::ButtonUp) && e.code == 0 {
            match cal.release(d, f, lang, part) {
                Some(Part::Settings) => {
                    println!("shell: calendar opens Date & time settings");
                    self.set_calendar(d, false);
                    if let Some(i) = APPS.iter().position(|a| a.program == "settings") {
                        self.settings_page = SETTINGS_PAGE_TIME;
                        self.open_app(d, i);
                        self.settings_page = 0;
                    }
                }
                Some(p) => {
                    let (view, y, m) = cal.month();
                    println!("shell: calendar {p:?}, {y}-{m:02} ({view:?})");
                }
                None => {}
            }
        }
        true
    }

    // ---- quick panel and assistant ----------------------------------------

    fn set_quick(&mut self, d: &Display, open: bool) {
        if self.quick.as_ref().is_none_or(|q| q.open == open) {
            return;
        }
        if open {
            self.check_online();
            let look = self.quick_look();
            println!("shell: quick panel open, {look:?}");
            if let Some(q) = self.quick.as_mut() {
                q.set_look(look);
            }
        }
        let from_top = self.geom.cfg.edge == BarEdge::Top;
        if let Some(q) = self.quick.as_mut() {
            q.set_open(d, self.fonts, self.lang, self.name.as_str(), open, from_top);
        }
        self.draw_bar(d);
    }

    fn draw_quick(&mut self, d: &Display) {
        let look = self.quick_look();
        if let Some(q) = self.quick.as_mut().filter(|q| q.open) {
            q.set_look(look);
            q.draw(d, self.fonts, self.lang, self.name.as_str());
        }
    }

    /// Asks netd whether the computer is on a network.
    fn check_online(&mut self) {
        if self.net.is_none() {
            self.net_badge += 1;
            let look = libfoddi::net::BADGE_LOOK | self.net_badge;
            self.net = ipc::cap_mint(crate::NET, rights::SEND, look)
                .and_then(|h| libfoddi::net::Net::connect(h, NET_BUF))
                .map_err(|e| println!("shell: no network state: error {e}"))
                .ok();
        }
        self.online = self.net.as_mut().and_then(|n| n.status().ok()).map(|s| {
            let v6 = s.ipv6.iter().flatten().next().is_some();
            s.ipv4.is_some() || v6
        });
    }

    fn quick_look(&self) -> quick::Look {
        let now = foddi_gfx::theme::get();
        quick::Look {
            online: self.online,
            volume: self.sound.as_ref().map(|s| s.now),
            quiet: self.notices.as_ref().is_some_and(|n| n.quiet()),
            dark: now.mode == Mode::Dark,
            motion: now.motion,
        }
    }

    /// Input on the quick panel. Returns true when it was for it.
    fn quick_event(&mut self, d: &Display, e: &Event) -> bool {
        let Some(q) = self.quick.as_mut() else { return false };
        if e.surface != q.surface.id {
            return false;
        }
        if e.is(EventKind::Dismissed) {
            q.dismissed();
            self.draw_bar(d);
            return true;
        }
        if e.is(EventKind::Key) {
            // Typing asks the assistant; Escape closes.
            if e.code == key::ESCAPE {
                self.set_quick(d, false);
            } else if let Some(ch) = typed(e.code) {
                self.open_chat(d, ch);
            }
            return true;
        }
        let part = q.part_at(e.x, e.y);
        if let Some(s) = self.sound.as_mut() {
            // audiod signals the change, which draws the panel again.
            if e.is(EventKind::Scroll) {
                s.wheel(e.code as i32);
                return true;
            }
            if q.dragging && (e.is(EventKind::MouseMove) || e.is(EventKind::ButtonUp)) {
                s.set_volume(q.volume_at(e.x));
                if e.is(EventKind::ButtonUp) {
                    println!("shell: volume {}", q.volume_at(e.x));
                    q.dragging = false;
                }
                return true;
            }
            if part == Some(quick::Part::Volume) && e.is(EventKind::ButtonDown) && e.code == 0 {
                q.dragging = true;
                s.set_volume(q.volume_at(e.x));
                return true;
            }
        }
        if e.is(EventKind::MouseMove) || e.is(EventKind::Leave) {
            let part = if e.is(EventKind::Leave) { None } else { part };
            if !q.hover(part) {
                return true;
            }
        } else if e.is(EventKind::ButtonDown) && e.code == 0 {
            q.press(part);
        } else if e.is(EventKind::ButtonUp) && e.code == 0 {
            if let Some(p) = q.release(part) {
                self.quick_click(d, p);
            }
        } else {
            return true;
        }
        self.draw_quick(d);
        true
    }

    fn quick_click(&mut self, d: &Display, p: quick::Part) {
        println!("shell: quick panel {p:?}");
        let mut look = foddi_gfx::theme::get();
        match p {
            quick::Part::Quiet => {
                if let Some(n) = self.notices.as_mut() {
                    n.set_quiet(d, !n.quiet());
                }
            }
            quick::Part::Dark => {
                look.mode = if look.mode == Mode::Dark { Mode::Light } else { Mode::Dark };
            }
            quick::Part::Motion => look.motion = !look.motion,
            quick::Part::Mute => {
                if let Some(s) = self.sound.as_mut() {
                    s.set_muted(!s.now.muted);
                }
            }
            quick::Part::Volume => {}
            quick::Part::Network | quick::Part::Settings => {
                self.set_quick(d, false);
                if let Some(i) = APPS.iter().position(|a| a.program == "settings") {
                    self.open_app(d, i);
                }
            }
            quick::Part::ShutDown => {
                self.set_quick(d, false);
                self.shut_down(d);
            }
            quick::Part::Ask => self.open_chat(d, 0),
        }
        // The new appearance comes back as an event, which redraws and
        // saves it.
        if look != foddi_gfx::theme::get()
            && let Err(e) = d.set_appearance(look.code())
        {
            println!("shell: cannot set the appearance: error {e}");
        }
    }

    /// Shows the assistant's panel (ADR-0095), growing from where the
    /// quick panel is; `ch` is the character that opened it, or 0. The
    /// quick panel stays until the other one is there.
    fn open_chat(&mut self, d: &Display, ch: u32) {
        let (qw, qh) = quick::size(self.sound.is_some());
        let m = quick::MARGIN;
        let (x, y) = self.geom.flyout(self.width, self.height, qw, qh, m, true);
        let from = (self.origin.0 + x + m, self.origin.1 + y + m, qw - 2 * m, qh - 2 * m);
        if let Some(q) = self.quick.as_mut().filter(|q| q.open)
            && core::mem::replace(&mut q.handing_over, true)
        {
            return;
        }
        if let Some(client) = self.chat {
            if let Err(e) = d.summon(client, from, ch) {
                println!("shell: cannot show the assistant's panel: error {e}");
            }
            return;
        }
        println!("shell: opening the assistant's panel");
        self.chat_from = Some((from, ch));
        self.start_app(d, CLAUDE_APP);
        self.chat_from = None;
    }

    // ---- music ------------------------------------------------------------

    fn set_music(&mut self, d: &Display, open: bool) {
        let Some(m) = self.music.as_mut() else { return };
        if m.open != open {
            m.set_open(d, self.fonts, self.lang, open);
            self.draw_bar(d);
        }
    }

    /// Opens the player or closes it, after a click on its glass or its
    /// button.
    fn toggle_music(&mut self, d: &Display) {
        self.set_menu(d, false);
        self.set_quick(d, false);
        self.set_calendar(d, false);
        self.set_volume_open(d, false);
        let open = self.music.as_ref().is_some_and(|m| !m.open && !m.just_dismissed());
        self.no_tip = open;
        self.set_music(d, open);
    }

    /// musicd signalled: another song, or other songs.
    fn check_music(&mut self, d: &mut Display) {
        let Some(m) = self.music.as_mut() else { return };
        if m.refresh(d, self.fonts, self.lang) {
            // The first song came or the last one went.
            self.set_music(d, false);
            self.place_bar(d);
            self.log_bar();
        }
    }

    /// Input on the music player. Returns true when it was for it.
    fn music_event(&mut self, d: &Display, e: &Event) -> bool {
        let (f, lang) = (self.fonts, self.lang);
        let Some(m) = self.music.as_mut().filter(|m| m.owns(e.surface)) else { return false };
        let part = m.part_at(e.surface, e.x, e.y);
        if e.is(EventKind::Dismissed) {
            m.dismissed();
            self.draw_bar(d);
        } else if e.is(EventKind::Key) && m.open {
            match e.code {
                key::ESCAPE => self.set_music(d, false),
                key::BACKSPACE => m.typed(d, f, lang, None),
                key::ENTER => m.enter(),
                code => {
                    if let Some(ch) = typed(code).and_then(char::from_u32) {
                        m.typed(d, f, lang, Some(ch));
                    }
                }
            }
        } else if e.is(EventKind::Scroll) {
            if m.on_panel(e.surface) {
                m.wheel(d, f, lang, e.code as i32);
            } else if let Some(s) = self.sound.as_mut() {
                s.wheel(e.code as i32);
            }
        } else if e.is(EventKind::MouseMove) {
            m.moved(d, f, lang, part, e.x);
        } else if e.is(EventKind::Leave) {
            m.moved(d, f, lang, None, e.x);
        } else if e.is(EventKind::ButtonDown) && e.code == 0 {
            m.press(part, e.x);
            m.draw_all(d, f, lang);
        } else if e.is(EventKind::ButtonUp) && e.code == 0 {
            if m.release(part) {
                self.toggle_music(d);
            } else {
                m.draw_all(d, f, lang);
            }
        }
        true
    }

    // ---- sound ------------------------------------------------------------

    fn set_volume_open(&mut self, d: &Display, open: bool) {
        let Some(s) = self.sound.as_mut() else { return };
        if s.open != open {
            s.set_open(d, self.fonts, self.lang, open);
            self.draw_bar(d);
        }
    }

    /// audiod signalled: the volume, a recording or a question changed.
    fn check_sound(&mut self, d: &mut Display) {
        let Some(s) = self.sound.as_mut() else { return };
        let changed = s.check(d, self.fonts, self.lang);
        if tray_extras(&self.sound, self.music_button) != self.geom.extras {
            // The sign came or went: a floating bar changes its length.
            self.place_bar(d);
            self.log_bar();
            if let Some(r) = self.microphone_rect() {
                let (x, y) = (self.origin.0 + self.geom.strip.x, self.origin.1 + self.geom.strip.y);
                println!("shell: recording sign at {},{}", x + r.x + r.w / 2, y + r.y + r.h / 2);
            }
        } else if changed {
            self.draw_bar(d);
        }
        if changed {
            self.draw_quick(d);
        }
    }

    /// Opens Settings on the Sound page.
    fn open_sound_settings(&mut self, d: &Display) {
        self.set_volume_open(d, false);
        println!("shell: opening Sound settings");
        if let Some(i) = APPS.iter().position(|a| a.program == "settings") {
            self.settings_page = SETTINGS_PAGE_SOUND;
            self.open_app(d, i);
            self.settings_page = 0;
        }
    }

    /// Input on the volume flyout or on the question about the
    /// microphone. Returns true when it was for them.
    fn sound_event(&mut self, d: &Display, e: &Event) -> bool {
        let (f, lang) = (self.fonts, self.lang);
        let Some(s) = self.sound.as_mut() else { return false };
        if e.surface == s.card_id() {
            if e.is(EventKind::ButtonUp) && e.code == 0 {
                s.answer(e.x, e.y);
            }
            return true;
        }
        if e.surface != s.flyout_id() {
            return false;
        }
        if e.is(EventKind::Dismissed) {
            s.dismissed();
            self.draw_bar(d);
        } else if e.is(EventKind::Scroll) {
            s.wheel(e.code as i32);
        } else if e.is(EventKind::MouseMove) {
            s.moved(d, f, lang, Some((e.x, e.y)));
        } else if e.is(EventKind::Leave) {
            s.moved(d, f, lang, None);
        } else if e.is(EventKind::ButtonDown) && e.code == 0 {
            s.press(e.x, e.y);
        } else if e.is(EventKind::ButtonUp) && e.code == 0 && s.release(e.x, e.y) {
            self.open_sound_settings(d);
        }
        true
    }

    // ---- clock ----------------------------------------------------------

    fn arm_clock(&mut self, d: &Display) {
        let now = syscall::time_now_ms();
        self.shown_minute = (now / 60_000) as i64;
        if let Err(e) = ipc::notify_after(d.notification, TIMER_CLOCK, 60_000 - now % 60_000 + 50) {
            // Without it the clock, and the backup and update cards, stop.
            println!("shell: cannot arm the clock: error {e}");
        }
    }

    // ---- windows and apps ---------------------------------------------

    fn refresh_tasks(&mut self, d: &Display) {
        let mut tasks = [None; MAX_TASKS];
        for (n, slot) in tasks.iter_mut().enumerate() {
            let Ok(Some(w)) = d.window(n) else { break };
            let t = w.title().as_bytes();
            let mut title = [0u8; 32];
            title[..t.len()].copy_from_slice(t);
            *slot = Some(Task {
                id: w.id,
                focused: w.focused,
                visible: w.visible,
                client: w.client,
                title,
                title_len: t.len(),
            });
        }
        self.tasks = tasks;
        self.draw_bar(d);
        let open = self.tasks.iter().flatten().count();
        println!("shell: {open} window(s) open");
        self.report_windows();
    }

    /// Tells healthd which desktop programs have a window on the screen,
    /// so it can tell when one is kept out of sight (ADR-0061).
    fn report_windows(&mut self) {
        // The installer is never a candidate: ending it could leave a
        // half-written installation.
        for r in self.running.iter_mut().flatten().filter(|r| r.app != INSTALLER) {
            let client = r.client & 0xffff_ffff;
            let shown = self.tasks.iter().flatten().any(|t| t.client == client && t.visible);
            if r.shown != Some(shown) {
                let pid = process::pid(r.process);
                let asked = syscall::uptime_ms();
                let result = health::app_window(crate::HEALTH, pid, shown);
                let took = syscall::uptime_ms().saturating_sub(asked);
                if took >= 2000 {
                    println!("shell: healthd took {took} ms to answer");
                }
                match result {
                    Ok(()) => r.shown = Some(shown),
                    Err(e) => println!("shell: cannot tell healthd about pid {pid}: error {e}"),
                }
            }
        }
    }

    fn log_bar(&self) {
        let first = self.start_rect();
        let g = self.geom;
        let (x, y) = (self.origin.0 + g.strip.x + first.x, self.origin.1 + g.strip.y + first.y);
        let style = if g.cfg.floating { "floating" } else { "docked" };
        println!("shell: taskbar {} {style}, buttons at {x},{y}", g.cfg.edge.id());
    }

    /// Opens the Claude app, for a user who asked for it in the setup.
    pub fn open_claude(&mut self, d: &Display) {
        self.start_app(d, CLAUDE_APP);
    }

    pub fn start_app(&mut self, d: &Display, index: usize) {
        self.start_app_for(d, index, None);
    }

    /// Starts app `index`; Files may get a path to open (a memory object
    /// and the path's length, `SHELL_OPEN_PATH`).
    fn start_app_for(&mut self, d: &Display, index: usize, open: Option<(Handle, u64)>) {
        let app = &APPS[index];
        if app.program.is_empty() {
            return;
        }
        let Some(slot) = self.running.iter().position(|r| r.is_none()) else { return };
        let Ok((cap, client)) = d.new_client(app.system) else {
            println!("shell: no display capability for {}", app.program);
            return;
        };
        // Start arguments: language | name length << 8, then the name.
        let mut name = [0u8; 24];
        name[..self.name.len].copy_from_slice(&self.name.bytes[..self.name.len]);
        let word = |k: usize| u64::from_le_bytes(name[k * 8..k * 8 + 8].try_into().unwrap());
        let mut args = [self.lang.index() | (self.name.len as u64) << 8, word(0), word(1), word(2)];
        if app.program == "settings" {
            args[0] |= core::mem::take(&mut self.settings_page) << 24;
        }
        if core::mem::take(&mut self.mail_check) {
            args[0] |= libfoddi::shell::START_CHECK;
        }
        let panel = self.chat_from.take();
        if let Some(((x, y, w, h), ch)) = panel {
            // Bit 40: the assistant's panel, with where it grows from and
            // the character typed in place of the name.
            args[0] |= 1 << 40;
            args[1] = libfoddi::display::pack(x, y);
            args[2] = libfoddi::display::pack(w, h);
            args[3] = ch as u64;
        }
        let mut net_cap = None;
        let mut storage_cap = None;
        let mut audio_cap = None;
        let mut containers_cap = None;
        let net_grants;
        let monitor_grants;
        let net_files_grants;
        let accounts_grants;
        let terminal_grants;
        let terminal_plain;
        let settings_grants;
        let files_grants;
        let grants = match app.service {
            Service::Installer if crate::live() => {
                // Bit 16: running live, offer the installer.
                args[0] |= 1 << 16;
                &[Grant::all(cap), Grant::only(crate::SHELL_APPS, rights::SEND)][..]
            }
            Service::Installer | Service::Display => &[Grant::all(cap)],
            Service::Files => match open {
                Some((path, len)) => {
                    // Capability 3: the path to open, its length from bit 32.
                    args[0] |= len << 32;
                    files_grants = [
                        Grant::all(cap),
                        Grant::only(crate::VFS, rights::SEND),
                        Grant::only(crate::SHELL_APPS, rights::SEND),
                        Grant::all(path),
                    ];
                    &files_grants[..]
                }
                None => &[
                    Grant::all(cap),
                    Grant::only(crate::VFS, rights::SEND),
                    Grant::only(crate::SHELL_APPS, rights::SEND),
                ][..],
            },
            // Handle 2: the voice service, for the panel (ADR-0109).
            Service::Claude => &[
                Grant::all(cap),
                Grant::only(crate::CLAUDE, rights::SEND),
                Grant::only(crate::VOICE, rights::SEND),
            ],
            Service::Updates => &[Grant::all(cap), Grant::only(crate::UPDATES, rights::SEND)],
            Service::ClaudeSettings => {
                // Settings may change the firewall: a netd badge with the
                // administrator bit, a new one for each start.
                self.net_badge += 1;
                let badge = libfoddi::net::BADGE_ADMIN | self.net_badge;
                let control = libfoddi::audio::MAY_CONTROL | self.net_badge;
                audio_cap = ipc::cap_mint(crate::AUDIO, rights::SEND | rights::GRANT, control)
                    .inspect_err(|e| println!("shell: no sound capability for settings: {e}"))
                    .ok();
                match ipc::cap_mint(crate::NET, rights::SEND | rights::GRANT, badge) {
                    Ok(h) => {
                        net_cap = Some(h);
                        settings_grants = [
                            Grant::all(cap),
                            Grant::only(crate::CLAUDE_SETTINGS, rights::SEND),
                            Grant::only(crate::VFS, rights::SEND),
                            Grant::only(crate::UPDATES, rights::SEND),
                            Grant::only(crate::STORAGE, rights::SEND),
                            Grant::only(crate::HEALTH, rights::SEND),
                            Grant::only(h, rights::SEND),
                            Grant::only(crate::OPTIMIZE, rights::SEND),
                            Grant::only(crate::TIME, rights::SEND),
                            Grant::only(crate::SECURITY, rights::SEND),
                            Grant::only(crate::BACKUP, rights::SEND),
                            Grant::only(crate::NVGPU, rights::SEND | rights::GRANT),
                            // Handle 12: Apps runs and uninstalls Windows
                            // programs through the shell (ADR-0082).
                            Grant::only(crate::SHELL_APPS, rights::SEND),
                            // Handle 13: Accounts sets the password.
                            Grant::only(
                                self.auth_settings.unwrap_or(crate::SHELL_APPS),
                                rights::SEND,
                            ),
                            // Handle 14: wifid (ADR-0097).
                            Grant::only(crate::WIFI, rights::SEND),
                            // Handle 15, last because it may be missing: audiod,
                            // to change the volume and
                            // the microphone permissions (ADR-0090).
                            Grant::only(audio_cap.unwrap_or(crate::SHELL_APPS), rights::SEND),
                        ];
                        let n = settings_grants.len() - audio_cap.is_none() as usize;
                        &settings_grants[..n]
                    }
                    Err(e) => {
                        println!("shell: no network capability for {}: error {e}", app.program);
                        &[
                            Grant::all(cap),
                            Grant::only(crate::CLAUDE_SETTINGS, rights::SEND),
                            Grant::only(crate::VFS, rights::SEND),
                            Grant::only(crate::UPDATES, rights::SEND),
                            Grant::only(crate::STORAGE, rights::SEND),
                            Grant::only(crate::HEALTH, rights::SEND),
                        ][..]
                    }
                }
            }
            Service::Monitor => {
                // Without either capability the Task Manager still lists
                // processes; its network and disk graphs say "not available".
                // Look-only (SEC8): netd answers it only for the counters
                // and the status.
                self.net_badge += 1;
                let look = libfoddi::net::BADGE_LOOK | self.net_badge;
                net_cap = ipc::cap_mint(crate::NET, rights::SEND | rights::GRANT, look)
                    .inspect_err(|e| println!("shell: no network capability for taskmgr: {e}"))
                    .ok();
                // GRANT too: spawning passes only capabilities that have it.
                let monitor = libfoddi::storage::MONITOR_BADGE;
                storage_cap = ipc::cap_mint(crate::STORAGE, rights::SEND | rights::GRANT, monitor)
                    .inspect_err(|e| println!("shell: no storage capability for taskmgr: {e}"))
                    .ok();
                // Handle 2 is netd and handle 3 storaged; bits 16 and 17
                // of argument 0 say which were given.
                let mut n = 2;
                let mut grants =
                    [Grant::all(cap), Grant::all(crate::SYSTEM), Grant::all(cap), Grant::all(cap)];
                if let Some(h) = net_cap {
                    grants[n] = Grant::all(h);
                    n += 1;
                    args[0] |= 1 << 16;
                }
                if let Some(h) = storage_cap {
                    grants[n] = Grant::only(h, rights::SEND);
                    n += 1;
                    args[0] |= 1 << 17;
                }
                monitor_grants = grants;
                &monitor_grants[..n]
            }
            Service::Storage => &[Grant::all(cap), Grant::only(crate::STORAGE, rights::SEND)],
            Service::NetFiles => {
                self.net_badge += 1;
                match ipc::cap_mint(crate::NET, rights::SEND | rights::GRANT, self.net_badge) {
                    Ok(h) => {
                        net_cap = Some(h);
                        net_files_grants =
                            [Grant::all(cap), Grant::all(h), Grant::only(crate::VFS, rights::SEND)];
                        &net_files_grants[..]
                    }
                    Err(e) => {
                        println!("shell: no network capability for {}: error {e}", app.program);
                        &[Grant::all(cap)][..]
                    }
                }
            }
            Service::Accounts | Service::Mail => {
                self.net_badge += 1;
                let all = rights::SEND | rights::GRANT;
                let auth = ipc::cap_mint(crate::AUTHD, all, libfoddi::auth::app_badge(app.program));
                match (ipc::cap_mint(crate::NET, all, self.net_badge), auth) {
                    (Ok(h), Ok(a)) => {
                        net_cap = Some(h);
                        storage_cap = Some(a);
                        // `authd` last.
                        let authd = Grant::only(a, rights::SEND);
                        let mail = matches!(app.service, Service::Mail);
                        accounts_grants = [
                            Grant::all(cap),
                            Grant::all(h),
                            Grant::only(crate::VFS, rights::SEND),
                            if mail {
                                Grant::only(crate::CLAUDE_MAIL, rights::SEND)
                            } else {
                                authd
                            },
                            Grant::only(crate::SHELL_MAIL, rights::SEND),
                            authd,
                        ];
                        &accounts_grants[..if mail { 6 } else { 4 }]
                    }
                    (h, a) => {
                        println!("shell: not every capability for {}", app.program);
                        net_cap = h.ok();
                        storage_cap = a.ok();
                        &[Grant::all(cap)][..]
                    }
                }
            }
            Service::Terminal => {
                self.net_badge += 1;
                match ipc::cap_mint(crate::NET, rights::SEND | rights::GRANT, self.net_badge) {
                    Ok(h) => {
                        net_cap = Some(h);
                        // containersd keeps one shared buffer per badge.
                        containers_cap = ipc::cap_mint(
                            crate::CONTAINERS,
                            rights::SEND | rights::GRANT,
                            self.net_badge,
                        )
                        .ok();
                        terminal_grants = [
                            Grant::all(cap),
                            Grant::only(crate::VFS, rights::SEND),
                            Grant::all(crate::SYSTEM),
                            Grant::only(crate::CLAUDE, rights::SEND),
                            Grant::only(h, rights::SEND),
                            Grant::only(containers_cap.unwrap_or(h), rights::SEND),
                        ];
                        // Without a containers badge the Terminal gets
                        // only the first five.
                        &terminal_grants[..if containers_cap.is_some() { 6 } else { 5 }]
                    }
                    Err(e) => {
                        println!("shell: no network capability for {}: error {e}", app.program);
                        terminal_plain = [
                            Grant::all(cap),
                            Grant::only(crate::VFS, rights::SEND),
                            Grant::all(crate::SYSTEM),
                            Grant::only(crate::CLAUDE, rights::SEND),
                        ];
                        &terminal_plain[..]
                    }
                }
            }
            Service::Vms => &[Grant::all(cap), Grant::only(crate::VMS, rights::SEND)],
            Service::Models => &[Grant::all(cap), Grant::only(crate::LLMD, rights::SEND)],
            Service::Net => {
                // netd keeps one shared buffer per badge, so every start
                // gets a badge of its own.
                self.net_badge += 1;
                match ipc::cap_mint(crate::NET, rights::SEND | rights::GRANT, self.net_badge) {
                    Ok(h) => {
                        net_cap = Some(h);
                        net_grants = [Grant::all(cap), Grant::all(h)];
                        &net_grants[..]
                    }
                    Err(e) => {
                        println!("shell: no network capability for {}: error {e}", app.program);
                        &[Grant::all(cap)][..]
                    }
                }
            }
        };
        match spawn_app(app.program, grants, args) {
            Ok(p) => {
                let _ = process::watch(p, d.notification, 1 << (APP_EXIT_SHIFT + slot as u32));
                println!("shell: started {} (pid {})", app.program, process::pid(p));
                self.running[slot] = Some(Running { process: p, client, app: index, shown: None });
                if panel.is_some() {
                    self.chat = Some(client);
                }
            }
            Err(e) => {
                println!("shell: cannot start {}: error {e}", app.program);
                let _ = d.client_gone(client);
            }
        }
        let _ = ipc::cap_close(cap);
        if let Some(h) = net_cap {
            let _ = ipc::cap_close(h);
        }
        for h in [storage_cap, audio_cap, containers_cap].into_iter().flatten() {
            let _ = ipc::cap_close(h);
        }
    }

    /// Runs a Windows program in its own console window: winrun gets the
    /// vfs, the launch block (`len` bytes of `block`) and a display
    /// capability. The block is copied first: whoever sent it still holds
    /// the original, and the program that runs must be the one audiod
    /// knows by this path (ADR-0090).
    fn run_windows(&mut self, d: &Display, block: Handle, len: u64) -> Result<(), i64> {
        let copy = LaunchCopy::new(block, len)?;
        let slot = self.running.iter().position(|r| r.is_none()).ok_or(syscall::ENOMEM)?;
        let (cap, client) = d.new_client(false)?;
        // GRANT: winrun passes the filesystem, the shell, the network and
        // sound on to the programs it starts. Capability 3 lets
        // ShellExecute open documents (`SHELL_OPEN_PATH`); then netd, with
        // a badge of its own, for Windows Sockets, and audiod, with a badge
        // of its own, for winmm and WASAPI.
        self.net_badge += 1;
        let net = ipc::cap_mint(crate::NET, rights::SEND | rights::GRANT, self.net_badge)
            .inspect_err(|e| println!("shell: no network capability for winrun: {e}"))
            .ok();
        // Recording needs the user's permission, which belongs to the
        // program's path.
        let audio_badge =
            self.net_badge & !(libfoddi::audio::MAY_CAPTURE | libfoddi::audio::MAY_CONTROL);
        if let Some(s) = &mut self.sound {
            s.register(audio_badge, copy.program());
        }
        let audio = ipc::cap_mint(crate::AUDIO, rights::SEND | rights::GRANT, audio_badge).ok();
        let mut grants = [Grant::only(crate::VFS, rights::SEND); 6];
        grants[0] = Grant::only(crate::VFS, rights::SEND | rights::GRANT);
        grants[1] = Grant::only(copy.mem, rights::READ);
        grants[2] = Grant::all(cap);
        grants[3] = Grant::only(crate::SHELL_APPS, rights::SEND | rights::GRANT);
        // Bit 63 of argument 3: the shell capability is there; bit 62:
        // netd; bit 61: audiod.
        let mut flags = 1u64 << 63;
        let mut count = 4;
        for (h, bit) in [(net, 62), (audio, 61)] {
            if let Some(h) = h {
                grants[count] = Grant::only(h, rights::SEND | rights::GRANT);
                count += 1;
                flags |= 1 << bit;
            }
        }
        let result = process::spawn("winrun", &grants[..count], [len, self.lang.index(), 1, flags]);
        let _ = ipc::cap_close(cap);
        for h in [net, audio].into_iter().flatten() {
            let _ = ipc::cap_close(h);
        }
        match result {
            Ok(p) => {
                let _ = process::watch(p, d.notification, 1 << (APP_EXIT_SHIFT + slot as u32));
                println!("shell: started winrun (pid {})", process::pid(p));
                self.running[slot] =
                    Some(Running { process: p, client, app: WINDOWS_PROGRAM, shown: None });
                Ok(())
            }
            Err(e) => {
                println!("shell: cannot start winrun: error {e}");
                let _ = d.client_gone(client);
                Err(e)
            }
        }
    }

    /// Starts the installer (only when running live): it gets the vfs (for
    /// the system files in /boot), the block endpoint and the power
    /// capability (to restart at the end).
    fn start_installer(&mut self, d: &Display) -> Result<(), i64> {
        if !crate::live() {
            return Err(syscall::EPERM);
        }
        if self.running.iter().flatten().any(|r| r.app == INSTALLER) {
            return Ok(());
        }
        let slot = self.running.iter().position(|r| r.is_none()).ok_or(syscall::ENOMEM)?;
        let (cap, client) = d.new_client(false)?;
        let grants = [
            Grant::all(cap),
            Grant::only(crate::VFS, rights::SEND),
            Grant::only(crate::BLOCK, rights::SEND | rights::GRANT),
            Grant::all(crate::SYSTEM),
        ];
        let result = process::spawn("installer", &grants, [self.lang.index(), 0, 0, 0]);
        let _ = ipc::cap_close(cap);
        match result {
            Ok(p) => {
                let _ = process::watch(p, d.notification, 1 << (APP_EXIT_SHIFT + slot as u32));
                println!("shell: started installer (pid {})", process::pid(p));
                self.running[slot] =
                    Some(Running { process: p, client, app: INSTALLER, shown: None });
                Ok(())
            }
            Err(e) => {
                println!("shell: cannot start the installer: error {e}");
                let _ = d.client_gone(client);
                Err(e)
            }
        }
    }

    fn app_exited(&mut self, d: &Display, slot: usize) {
        let Some(r) = self.running[slot].take() else { return };
        if self.chat == Some(r.client) {
            self.chat = None;
            if let Some(q) = self.quick.as_mut() {
                q.handing_over = false;
            }
        }
        let code = process::exit_code(r.process).unwrap_or(0);
        let _ = ipc::cap_close(r.process);
        let _ = d.client_gone(r.client);
        let program = match r.app {
            INSTALLER => "installer",
            _ => APPS.get(r.app).map_or("winrun", |a| a.program),
        };
        println!("shell: {program} exited with code {code}");
    }

    // ---- input ----------------------------------------------------------

    fn set_menu(&mut self, d: &Display, open: bool) {
        if open == self.menu_open {
            return;
        }
        self.menu_open = open;
        self.query_len = 0;
        if open {
            self.draw_menu(d);
        }
        let _ = d.show(&self.menu, open);
        if open {
            println!("shell: start menu open");
        } else {
            println!("shell: start menu closed");
        }
        self.draw_bar(d);
    }

    fn target(&self, e: &Event) -> Option<Target> {
        if e.surface == self.bar.id {
            if self.start_rect().contains(e.x, e.y) {
                Some(Target::Start)
            } else if self.quick_rect().contains(e.x, e.y) {
                Some(Target::TrayQuick)
            } else if self.volume_rect().is_some_and(|r| r.contains(e.x, e.y)) {
                Some(Target::TrayVolume)
            } else if self.music_rect().is_some_and(|r| r.contains(e.x, e.y)) {
                Some(Target::TrayMusic)
            } else if self.microphone_rect().is_some_and(|r| r.contains(e.x, e.y)) {
                Some(Target::TrayMicrophone)
            } else if self.bell_rect().contains(e.x, e.y) {
                Some(Target::TrayBell)
            } else if self.claude_rect().contains(e.x, e.y) {
                Some(Target::TrayClaude)
            } else if self.lang_rect().contains(e.x, e.y) {
                Some(Target::TrayLayout)
            } else if self.clock_rect().contains(e.x, e.y) {
                Some(Target::TrayClock)
            } else {
                (0..PINNED).find(|&i| self.icon_rect(i).contains(e.x, e.y)).map(Target::App)
            }
        } else if e.surface == self.menu.id {
            let power = self.power_rects();
            if power[0].contains(e.x, e.y) {
                Some(Target::Restart)
            } else if power[1].contains(e.x, e.y) {
                Some(Target::ShutDown)
            } else if self.lock_rect().contains(e.x, e.y) {
                Some(Target::Lock)
            } else {
                self.menu_rows().iter().position(|r| r.contains(e.x, e.y)).map(Target::MenuItem)
            }
        } else {
            None
        }
    }

    /// Opens app `i`, or brings its window to the front (hides it if it is
    /// already in front).
    /// Opens Start menu entry `i`: an app, or a Windows program.
    fn open_entry(&mut self, d: &Display, i: usize) {
        let Some(w) = self.win_app(i).copied() else {
            // The Start menu brings a running program to the front. If its
            // window has the keyboard already there is nothing to do:
            // asking the display server for it again would minimize it,
            // as a click on its taskbar button does.
            if self.windows_of(i).next().is_some_and(|t| t.focused && t.visible) {
                return;
            }
            return self.open_app(d, i);
        };
        println!("shell: opening the Windows program '{}' ({})", w.name(), w.path());
        let result = (|| {
            let mem = ipc::mem_create(4096)?;
            let r = (|| {
                ipc::mem_map(mem, LAUNCH_BUF)?;
                // SAFETY: the page was just mapped writable at LAUNCH_BUF and
                // is the shell's alone until it is unmapped below.
                let page = unsafe { core::slice::from_raw_parts_mut(LAUNCH_BUF as *mut u8, 4096) };
                let len = w.launch_block(page);
                let _ = ipc::mem_unmap(LAUNCH_BUF);
                if len == 0 {
                    return Err(syscall::EINVAL);
                }
                self.run_windows(d, mem, len as u64)
            })();
            let _ = ipc::cap_close(mem);
            r
        })();
        if let Err(e) = result {
            println!("shell: cannot open '{}': error {e}", w.name());
        }
    }

    /// Reads the Start menu folder again; when the number of Windows
    /// programs changed, the menu gets a surface of the new height.
    fn rescan_windows_programs(&mut self, d: &mut Display) {
        let before = self.win_count;
        self.win_count = winmenu::scan(&mut self.disk, &mut self.win);
        if self.win_count != before {
            println!("shell: start menu has {} Windows program(s)", self.win_count);
        }
        let m = MENU_MARGIN;
        let rows = APPS.len() + self.win_count;
        let (w, h) = (MENU_W + 2 * m, menu_height(&self.geom, rows, self.height) + 2 * m);
        // The screen or the taskbar may have changed too.
        if h == self.menu.height {
            return;
        }
        let (mx, my) = self.geom.flyout(self.width, self.height, w, h, m, false);
        let (ox, oy) = self.origin;
        match d.create(w, h, ox + mx, oy + my, LAYER_TOP | FLAG_POPUP | FLAG_ALPHA, "") {
            Ok(new) => {
                let old = core::mem::replace(&mut self.menu, new);
                let _ = d.destroy(old);
            }
            Err(e) => println!("shell: cannot resize the Start menu: error {e}"),
        }
    }

    fn open_app(&mut self, d: &Display, i: usize) {
        if APPS[i].program.is_empty() {
            return;
        }
        if let Some(w) = self.windows_of(i).next() {
            let _ = d.activate(w.id);
            return;
        }
        println!("shell: opening {}", APPS[i].program);
        self.start_app(d, i);
    }

    /// Brings the app's window to the front, or opens the app.
    fn show_app(&mut self, d: &Display, i: usize) -> Result<(), i64> {
        let open = self.windows_of(i).next().map(|w| w.id);
        match open {
            Some(id) => self.bring_to_front(d, id),
            None => {
                self.open_app(d, i);
                Ok(())
            }
        }
    }

    /// Starts Mail without a window every few minutes to look for new
    /// messages, if the user asked for it in Mail (ADR-0093) and Mail, which
    /// looks by itself, is not open.
    fn look_for_mail(&mut self, d: &Display) {
        let now = syscall::uptime_ms();
        let Some(i) = APPS.iter().position(|a| a.program == "mail") else { return };
        if now < self.mail_next_ms || self.running.iter().flatten().any(|r| r.app == i) {
            return;
        }
        // Not in the last free place: the user may want to open an app.
        if self.running.iter().filter(|r| r.is_none()).count() < 2 {
            return;
        }
        let Some(m) = self.disk.as_mut() else { return };
        let mut buf = [0u8; 16];
        let n = m.read_file(MAIL_NOTICES, &mut buf).unwrap_or(0);
        if !buf[..n].starts_with(b"notices=on\n") {
            return;
        }
        self.mail_next_ms = now + MAIL_EVERY_MS;
        self.mail_check = true;
        self.start_app(d, i);
        self.mail_check = false;
    }

    /// Shows what Mail tells about new messages (`SHELL_NEW_MAIL`).
    fn new_mail(&mut self, d: &Display, text: Handle, data: &[u64; 6]) -> Result<(), i64> {
        let len = data[0] as usize;
        let mut buf = [0u8; libfoddi::shell::MAX_NOTICE];
        if len == 0 || len > buf.len() {
            return Err(syscall::EINVAL);
        }
        ipc::mem_map_with(text, LAUNCH_FROM, ipc::MAP_READ_ONLY)?;
        // SAFETY: the object was just mapped, one page at least, and `len` is
        // less. Mail may still write to it: the bytes are copied without
        // ever making a reference to them.
        unsafe { core::ptr::copy_nonoverlapping(LAUNCH_FROM as *const u8, buf.as_mut_ptr(), len) };
        let _ = ipc::mem_unmap(LAUNCH_FROM);
        let text = core::str::from_utf8(&buf[..len]).map_err(|_| syscall::EINVAL)?;
        let (from, subject) = text.split_once('\n').unwrap_or((text, ""));
        let mail = NewMail::new(from, subject, data[1], data[2]);
        let n = self.notices.as_mut().ok_or(syscall::ENODEV)?;
        n.new_mail(d, self.fonts, self.lang, mail);
        self.draw_bar(d);
        Ok(())
    }

    /// Brings window `id` to the front for the AI. The display server hides a
    /// window that is activated while in front (a click on the icon of the
    /// app in front), so that one is left alone.
    fn bring_to_front(&self, d: &Display, id: u32) -> Result<(), i64> {
        let mut at = 0;
        while let Some(w) = d.window(at)? {
            if w.id == id && w.focused {
                return Ok(());
            }
            at += 1;
        }
        d.activate(id)
    }

    fn activate(&mut self, d: &mut Display, t: Target) {
        match t {
            Target::Start => {
                let open = !self.menu_open;
                self.set_calendar(d, false);
                if open {
                    self.rescan_windows_programs(d);
                }
                self.set_menu(d, open);
            }
            Target::TrayClock => {
                self.set_menu(d, false);
                let open = !self.calendar.as_ref().is_some_and(|c| c.open);
                self.set_calendar(d, open);
            }
            Target::App(i) => self.open_app(d, i),
            Target::TrayBell => {
                self.set_menu(d, false);
                let open =
                    self.notices.as_ref().is_some_and(|n| !n.list_open() && !n.just_dismissed());
                self.set_notice_list(d, open);
            }
            Target::TrayQuick => {
                self.set_menu(d, false);
                let open = self.quick.as_ref().is_some_and(|q| !q.open && !q.just_dismissed());
                self.set_volume_open(d, false);
                self.no_tip = open;
                self.set_quick(d, open);
            }
            Target::TrayVolume => {
                self.set_menu(d, false);
                self.set_quick(d, false);
                self.set_calendar(d, false);
                let open = self.sound.as_ref().is_some_and(|s| !s.open && !s.just_dismissed());
                self.set_volume_open(d, open);
            }
            Target::TrayMusic => self.toggle_music(d),
            Target::TrayMicrophone => {
                self.set_menu(d, false);
                self.open_sound_settings(d);
            }
            Target::TrayClaude => {
                self.set_menu(d, false);
                self.open_chat(d, 0);
                self.no_tip = true;
                self.draw_bar(d);
            }
            Target::TrayLayout => {
                self.set_menu(d, false);
                let next = self.layout.next();
                match d.set_keyboard_layout(next) {
                    Ok(()) => {
                        self.layout = next;
                        println!("shell: keyboard layout {}", next.code());
                        crate::profile::save_layout(&mut self.disk, next);
                    }
                    Err(e) => println!("shell: cannot set the keyboard layout: error {e}"),
                }
                self.draw_bar(d);
            }
            Target::MenuItem(row) => {
                if let Some(i) = self.menu_app(row).filter(|&i| self.can_open(i)) {
                    self.set_menu(d, false);
                    self.open_entry(d, i);
                }
            }
            Target::Lock => self.lock_wanted = true,
            Target::Restart => {
                self.set_menu(d, false);
                self.save_sound();
                println!("shell: restarting the computer");
                let e = libfoddi::system::restart(crate::SYSTEM);
                println!("shell: cannot restart: error {e}");
            }
            Target::ShutDown => self.shut_down(d),
        }
    }

    /// Start > Shut down and the power button.
    fn shut_down(&mut self, d: &Display) {
        self.set_menu(d, false);
        self.save_sound();
        println!("shell: shutting down the computer");
        let e = libfoddi::system::power_off(crate::SYSTEM);
        println!("shell: cannot shut down: error {e}");
    }

    /// Saves a change of the sound settings that is not on the disk yet.
    fn save_sound(&mut self) {
        if let Some(s) = &mut self.sound {
            s.save(&mut self.disk);
        }
    }

    fn event(&mut self, d: &mut Display, e: Event) {
        if e.is(EventKind::WindowsChanged) {
            // The assistant's panel took the focus: it covers the quick
            // panel, which can go.
            if self.quick.as_ref().is_some_and(|q| q.handing_over) {
                self.set_quick(d, false);
            }
            return self.refresh_tasks(d);
        }
        if e.is(EventKind::OutputsChanged) {
            self.outputs_changed(d);
            return self.session_changed(d);
        }
        if e.is(EventKind::AppearanceChanged) {
            return self.restyle(d, e.code);
        }
        if e.is(EventKind::Key) && e.code == key::OPEN_START {
            println!("shell: Ctrl+Escape, start menu");
            let open = !self.menu_open;
            if open {
                self.rescan_windows_programs(d);
            }
            return self.set_menu(d, open);
        }
        if e.is(EventKind::Key) && self.menu_open && e.surface == self.menu.id {
            return self.menu_key(d, e.code);
        }
        if e.is(EventKind::Key) && e.code == key::TALK {
            println!("shell: Ctrl+Shift+Space, talking to the assistant");
            self.set_menu(d, false);
            return self.open_chat(d, libfoddi::voice::SUMMON_LISTEN);
        }
        if e.is(EventKind::Key) && e.code == key::ASK_CLAUDE {
            println!("shell: Ctrl+Space, opening Claude");
            self.set_menu(d, false);
            return self.open_app(d, CLAUDE_APP);
        }
        if e.is(EventKind::Dismissed) && e.surface == self.menu.id {
            println!("shell: start menu closed by a click outside it");
            self.menu_open = false;
            self.draw_bar(d);
            return;
        }
        if self.quick_event(d, &e) {
            return;
        }
        if self.calendar_event(d, &e) {
            return;
        }
        if self.sound_event(d, &e) {
            return;
        }
        if self.music_event(d, &e) {
            return;
        }
        if let Some(c) = self.consent.as_mut().filter(|c| c.surface_id() == e.surface) {
            return c.event(d, self.fonts, self.lang, &e);
        }
        if self.health_click(d, &e) {
            return;
        }
        if self.notice_event(d, &e) {
            return;
        }
        let target = self.target(&e);
        if e.is(EventKind::Scroll) {
            if let (Some(Target::TrayVolume), Some(s)) = (target, &mut self.sound) {
                s.wheel(e.code as i32);
            }
            return;
        }
        if e.is(EventKind::MouseMove) || e.is(EventKind::Leave) {
            let target = if e.is(EventKind::Leave) { None } else { target };
            if target != self.hover {
                self.no_tip = false;
                let old = core::mem::replace(&mut self.hover, target);
                self.redraw_target(d, old);
                let on_bar = |t: Option<Target>| {
                    matches!(
                        t,
                        Some(
                            Target::Start
                                | Target::App(_)
                                | Target::TrayQuick
                                | Target::TrayBell
                                | Target::TrayVolume
                                | Target::TrayMusic
                                | Target::TrayMicrophone
                                | Target::TrayClaude
                                | Target::TrayLayout
                                | Target::TrayClock
                        )
                    )
                };
                if !(on_bar(old) && on_bar(target)) {
                    self.redraw_target(d, target);
                }
            }
        } else if e.is(EventKind::ButtonDown) && e.code == 0 {
            if let Some(t) = target {
                println!("shell: click at {},{} on {:?}", e.x, e.y, t);
            } else if e.surface == self.menu.id {
                println!("shell: click at {},{} in the start menu, on nothing", e.x, e.y);
            }
            self.pressed = target;
            self.redraw_target(d, target);
        } else if e.is(EventKind::ButtonUp) && e.code == 0 {
            let pressed = self.pressed.take();
            self.redraw_target(d, pressed);
            if let Some(t) = pressed.filter(|t| Some(*t) == target) {
                self.activate(d, t);
            }
        }
    }

    /// Binds the display notification to the shell's endpoint, so the
    /// desktop waits in one place for display events, timers and claude-d's
    /// requests.
    fn listen(d: &Display) -> Option<Handle> {
        match ipc::notify_bind(crate::SHELL_EP, d.notification) {
            Ok(()) => Some(crate::SHELL_EP),
            Err(e) => {
                println!("shell: no endpoint for Claude's requests: error {e}");
                None
            }
        }
    }

    /// Answers a request from claude-d.
    fn request(&mut self, d: &Display, msg: &ipc::Message, badge: u64) -> ipc::Message {
        use libfoddi::shell::*;
        let mut reply = ipc::Message::new(0);
        let result: Result<(), i64> = match msg.label {
            SHELL_RUN_WINDOWS if badge == BADGE_APPS && msg.cap != ipc::NO_CAP => {
                let path = msg.cap as Handle;
                let result = self.run_windows(d, path, msg.data[0]);
                let _ = ipc::cap_close(path);
                result
            }
            SHELL_INSTALL if badge == BADGE_APPS => self.start_installer(d),
            SHELL_OPEN_PATH if badge == BADGE_APPS && msg.cap != ipc::NO_CAP => {
                let path = msg.cap as Handle;
                let len = msg.data[0].min(4096);
                let result = match APPS.iter().position(|a| a.program == "files") {
                    Some(i) if len > 0 => {
                        println!("shell: opening a path with files");
                        self.set_menu(d, false);
                        self.start_app_for(d, i, Some((path, len)));
                        Ok(())
                    }
                    _ => Err(syscall::EINVAL),
                };
                let _ = ipc::cap_close(path);
                result
            }
            SHELL_OPEN_APP if badge == BADGE_MAIL => {
                let mut name = [0u8; 32];
                let n = unpack(&msg.data[0..2], &mut name);
                match APPS.iter().position(|a| a.program == "calendar") {
                    Some(i) if &name[..n] == b"calendar" => {
                        println!("shell: Mail opens Calendar");
                        self.set_menu(d, false);
                        self.open_app(d, i);
                        Ok(())
                    }
                    _ => Err(syscall::EPERM),
                }
            }
            SHELL_NEW_MAIL if badge == BADGE_MAIL && msg.cap != ipc::NO_CAP => {
                let text = msg.cap as Handle;
                // Mail tells it again once the user is back.
                let result = match self.lock {
                    Some(_) => Err(syscall::EACCES),
                    None => self.new_mail(d, text, &msg.data),
                };
                let _ = ipc::cap_close(text);
                result
            }
            SHELL_MAIL_WANTED if badge == BADGE_MAIL => {
                reply.data[0] = core::mem::take(&mut self.mail_wanted);
                if self.notices.as_mut().is_some_and(|n| n.mail_seen(d)) {
                    self.draw_bar(d);
                }
                Ok(())
            }
            _ if badge != 0 => Err(syscall::EPERM),
            // Claude opens nothing and sees no window titles while the
            // user is away.
            _ if self.lock.is_some() => Err(syscall::EACCES),
            SHELL_OPEN_APP => {
                let mut name = [0u8; 32];
                let n = unpack(&msg.data[0..2], &mut name);
                let name = core::str::from_utf8(&name[..n]).unwrap_or("");
                match APPS.iter().position(|a| !a.program.is_empty() && a.program == name) {
                    Some(i) => {
                        println!("shell: the assistant opens {name}");
                        self.set_menu(d, false);
                        self.show_app(d, i)
                    }
                    None => Err(syscall::ENOENT),
                }
            }
            SHELL_WINDOW => match d.window(msg.data[0] as usize) {
                Ok(Some(w)) => {
                    reply.data[0] = 1 | (w.focused as u64) << 1;
                    reply.data[1] = w.id as u64;
                    pack(w.title(), &mut reply.data[2..6]);
                    Ok(())
                }
                Ok(None) => Ok(()),
                Err(e) => Err(e),
            },
            SHELL_FOCUS => {
                println!("shell: the assistant brings window {} to the front", msg.data[0]);
                self.bring_to_front(d, msg.data[0] as u32)
            }
            _ => Err(syscall::EINVAL),
        };
        if let Err(e) = result {
            reply.label = e as u64;
        }
        reply
    }

    // ---- locking ----------------------------------------------------------

    /// Locks the screens (ADR-0096).
    fn lock(&mut self, d: &mut Display) {
        self.lock_wanted = false;
        if self.lock.is_some() {
            return;
        }
        self.set_menu(d, false);
        self.set_calendar(d, false);
        self.set_notice_list(d, false);
        self.set_quick(d, false);
        self.set_music(d, false);
        let motion = core::mem::replace(&mut self.motion, WallClock::new());
        self.lock = Lock::new(d, self.fonts, self.lang, self.name, motion);
        if self.lock.is_none() {
            println!("shell: cannot make the lock screen");
            self.motion.arm(d, aurora::FRAME_MS);
        } else if let Some(c) = self.consent.as_mut() {
            c.locked(d, self.fonts, self.lang, true);
        }
    }

    /// Locks after the time without input that Settings says, when there
    /// is a password.
    fn lock_when_idle(&mut self, d: &mut Display) {
        let idle = d.idle_ms().unwrap_or(0);
        if self.lock.is_some() || idle < 60_000 {
            return;
        }
        let after = profile::load_lock_after(&mut self.disk);
        if after > 0 && idle >= after * 60_000 && input::status().has_password {
            println!("shell: no input for {} s, locking", idle / 1000);
            self.lock(d);
        }
    }

    /// Handles the waiting display events. While the screens are locked
    /// only the lock screen's own and the news about windows, screens and
    /// the theme count.
    fn events(&mut self, d: &mut Display) {
        while let Some(e) = d.next_event() {
            if let Some(lock) = &mut self.lock {
                if e.is(EventKind::OutputsChanged) {
                    // Not when the lock is about to go because the account
                    // that left is back (`session_changed`, below): drawn
                    // again on its screens it would reach them first.
                    let back = self.left_by.is_some() && self.remote_account() == self.left_by;
                    if !back && let Some(lock) = &mut self.lock {
                        lock.outputs_changed(d);
                    }
                } else if lock.event(d, &e) {
                    self.unlock(d, true);
                    continue;
                }
                if !(e.is(EventKind::OutputsChanged)
                    || e.is(EventKind::WindowsChanged)
                    || e.is(EventKind::AppearanceChanged))
                {
                    continue;
                }
            }
            self.event(d, e);
            if self.lock_wanted {
                self.lock(d);
            }
        }
    }

    pub fn run(&mut self, d: &mut Display) -> i32 {
        let ep = Self::listen(d);
        loop {
            let bits = match ep {
                Some(ep) => {
                    let mut msg = ipc::Message::new(0);
                    let Ok((token, badge)) = ipc::recv_badged(ep, &mut msg) else { return 1 };
                    if msg.label != ipc::NOTIFICATION {
                        let reply = self.request(d, &msg, badge);
                        let _ = ipc::reply(token, &reply);
                        // Its effects (new windows) arrive as display events.
                        self.events(d);
                        continue;
                    }
                    msg.data[0]
                }
                None => {
                    let Ok(bits) = d.wait() else { return 1 };
                    bits
                }
            };
            self.events(d);
            if let Some(lock) = &mut self.lock {
                lock.tick(d, bits & (TIMER_CLOCK | TIMER_WALL | TIMER_CARET));
            }
            if bits & TIMER_CLOCK != 0 {
                if (syscall::time_now_ms() / 60_000) as i64 != self.shown_minute {
                    self.draw_bar(d);
                    if let Some(cal) = self.calendar.as_mut().filter(|c| c.open) {
                        cal.draw(d, self.fonts, self.lang);
                    }
                }
                self.arm_clock(d);
                self.lock_when_idle(d);
                // While locked reminders wait: the user would not see them.
                let locked = self.lock.is_some();
                if let Some(n) = &mut self.notices {
                    let backup = n.check_backup(&mut self.disk, d, self.fonts, self.lang);
                    let budget = n.check_budget(&mut self.disk, d, self.fonts, self.lang);
                    let events =
                        !locked && n.check_reminders(&mut self.disk, d, self.fonts, self.lang);
                    if backup || budget || events {
                        self.draw_bar(d);
                    }
                }
                if !locked {
                    self.look_for_mail(d);
                }
            }
            if bits & TIMER_QUICK != 0
                && let Some(q) = self.quick.as_mut()
            {
                q.tick(d, self.fonts, self.lang, self.name.as_str());
            }
            if bits & TIMER_WALL != 0 && self.lock.is_none() {
                self.wall_frame(d);
            }
            if bits & (TIMER_DISKS | TIMER_UPDATES) != 0 {
                self.check_notices(d, bits);
            }
            if bits & SOUND != 0 {
                self.check_sound(d);
            }
            if bits & MUSIC_CHANGED != 0 {
                self.check_music(d);
            }
            if bits & TIMER_MUSIC != 0
                && let Some(m) = &mut self.music
            {
                m.tick(d, self.fonts, self.lang);
            }
            if bits & TIMER_SOUND != 0
                && let Some(s) = &mut self.sound
            {
                s.save_later(&mut self.disk);
            }
            if bits & TIMER_HEALTH != 0 {
                self.check_health(d);
            }
            if bits & (CONSENT_CHANGED | CONSENT_READY) != 0
                && let Some(c) = self.consent.as_mut()
            {
                c.check(d, self.fonts, self.lang);
            }
            if bits & POWER_BUTTON != 0 {
                println!("shell: power button pressed");
                self.shut_down(d);
            }
            for slot in 0..MAX_RUNNING {
                if bits & (1 << (APP_EXIT_SHIFT + slot as u32)) != 0 {
                    self.app_exited(d, slot);
                }
            }
        }
    }
}

/// The character a key code types, if it does.
fn typed(code: u32) -> Option<u32> {
    char::from_u32(code).filter(|c| !c.is_control() && code < 0xe000).map(|c| c as u32)
}

/// Where the buffer shared with netd is mapped.
const NET_BUF: u64 = 0x1780_0000;

/// Settings' start page for Date & time (start argument 0, bits 24-31).
const SETTINGS_PAGE_TIME: u64 = 1;
/// Settings opens at System > Health > History (a notice of a fix, ADR-0061).
const SETTINGS_PAGE_HISTORY: u64 = 2;
/// The same for Sound.
const SETTINGS_PAGE_SOUND: u64 = 3;

/// How many tray buttons sound adds: the volume, and the sign that a
/// program records; and the music player's button, if it has one.
fn tray_extras(sound: &Option<SoundUi>, music: bool) -> i32 {
    sound.as_ref().map_or(0, |s| 1 + music as i32 + s.recording() as i32)
}

/// The shell's own copy of a launch block (see winrun's `Launch`), so
/// that nobody can change it any more; unmapped and closed when dropped.
struct LaunchCopy {
    mem: Handle,
    len: usize,
}

impl LaunchCopy {
    fn new(from: Handle, len: u64) -> Result<LaunchCopy, i64> {
        if len == 0 || len > MAX_LAUNCH {
            return Err(syscall::EINVAL);
        }
        let size = ipc::mem_map_with(from, LAUNCH_FROM, ipc::MAP_READ_ONLY)?;
        let result = (|| {
            if size < len {
                return Err(syscall::EINVAL);
            }
            let mem = ipc::mem_create(len)?;
            if let Err(e) = ipc::mem_map(mem, LAUNCH_COPY) {
                let _ = ipc::cap_close(mem);
                return Err(e);
            }
            // SAFETY: both objects were just mapped and are at least `len`
            // bytes long; the copy is new, so the ranges do not overlap.
            // The sender may still write to its object: the bytes are
            // copied without ever making a reference to them.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    LAUNCH_FROM as *const u8,
                    LAUNCH_COPY as *mut u8,
                    len as usize,
                )
            };
            Ok(LaunchCopy { mem, len: len as usize })
        })();
        let _ = ipc::mem_unmap(LAUNCH_FROM);
        result
    }

    /// The program's path: the block's text up to the first NUL.
    fn program(&self) -> &str {
        // SAFETY: mapped in `new` until `drop`, and only read from now on.
        let block = unsafe { core::slice::from_raw_parts(LAUNCH_COPY as *const u8, self.len) };
        let end = block.iter().position(|&b| b == 0).unwrap_or(block.len());
        core::str::from_utf8(&block[..end]).unwrap_or("")
    }
}

impl Drop for LaunchCopy {
    fn drop(&mut self) {
        let _ = ipc::mem_unmap(LAUNCH_COPY);
        let _ = ipc::cap_close(self.mem);
    }
}

/// A square of side `s` centred in `r`.
fn centred(r: Rect, s: i32) -> Rect {
    Rect::new(r.x + (r.w - s) / 2, r.y + (r.h - s) / 2, s, s)
}

/// The rounded highlight behind a taskbar button, with corners of
/// `radius`. `Disabled` stands for an app that runs but is not under the
/// pointer: a faint fill.
fn hover_pill(c: &mut Canvas, r: Rect, state: State, radius: i32) {
    // Weights relative to the overlay token's own alpha.
    let weight = match state {
        State::Normal => return,
        State::Disabled => 6,
        State::Hover => 12,
        State::Pressed => 8,
    };
    let alpha = color::overlay_alpha() * weight / 10;
    c.fill_round_rect_alpha(r, radius, color::overlay(), alpha);
}

/// True while the wallpaper should be animated: it is one that moves and
/// the user has not turned animations off (ADR-0062).
fn wallpaper_moves() -> bool {
    let look = foddi_gfx::theme::get();
    look.motion && look.wallpaper.moves()
}

/// A moving wallpaper may use one part in this many of a processor: an
/// eighth where a frame is quick, much less where it is slow (an old
/// computer, or an emulated one), since there the frames are few anyway
/// and each one holds up the display server for longer.
const WALL_SHARE: u64 = 8;
const WALL_SHARE_SLOW: u64 = 40;
/// A frame that takes longer than this many milliseconds is slow.
const SLOW_FRAME_MS: u64 = 50;
/// The longest wait between two frames, however slow they are.
const WALL_WAIT_MAX_MS: u64 = 10_000;

/// How long to wait for the next frame after one that took `took` ms to
/// draw and compose.
pub fn frame_wait(took: u64) -> u64 {
    let share = if took > SLOW_FRAME_MS { WALL_SHARE_SLOW } else { WALL_SHARE };
    (took * share).clamp(aurora::FRAME_MS, WALL_WAIT_MAX_MS)
}

/// The clock of the moving wallpapers: where in their motion they are,
/// and whether the timer for the next frame is running.
pub struct WallClock {
    /// Frames drawn since the wallpaper was chosen.
    pub frames: u32,
    armed: bool,
}

impl WallClock {
    pub const fn new() -> WallClock {
        WallClock { frames: 0, armed: false }
    }

    /// The moment to draw: the time since boot, so the lock screen and the
    /// desktop continue each other's motion.
    pub fn now(&self) -> u64 {
        syscall::uptime_ms()
    }

    /// Asks for the next frame in `ms`, when the wallpaper moves and no
    /// frame is on its way already.
    pub fn arm(&mut self, d: &Display, ms: u64) {
        if self.armed || !wallpaper_moves() {
            return;
        }
        self.armed = ipc::notify_after(d.notification, TIMER_WALL, ms).is_ok();
    }

    /// The timer fired.
    pub fn fired(&mut self) {
        self.armed = false;
    }
}

/// Draws the current wallpaper as it looks at time `t` (milliseconds).
fn draw_wallpaper(s: &mut Surface, t: u64) {
    let (w, h) = (s.width, s.height);
    let mut c = Canvas::new(s.pixels(), w, h, w as usize);
    paint_wallpaper(&mut c, w, h, t);
}

/// Paints the wallpaper on a `w` x `h` canvas (see `ui::wallpaper_at`).
pub fn paint_wallpaper(c: &mut Canvas, w: i32, h: i32, t: u64) {
    ui::wallpaper_at(c, Rect::new(0, 0, w, h), t);
}

/// The catalog keys of the taskbar's layout indicator and its tooltip.
fn layout_label(l: Layout) -> &'static str {
    match l {
        Layout::Us => "taskbar.layout.us",
        Layout::It => "taskbar.layout.it",
    }
}

fn layout_tip(l: Layout) -> &'static str {
    match l {
        Layout::Us => "taskbar.layout.us.tip",
        Layout::It => "taskbar.layout.it.tip",
    }
}

/// Buffers of the boot partition and initrd mounts, and where an app
/// image is mapped while it is read (16 MiB free).
const SYSTEM_BUF: u64 = 0x1400_0000;
const BOOT_BUF: u64 = 0x1500_0000;
const IMAGE_BUF: u64 = 0x1800_0000;

/// The boot partition (when FoddiOS is installed) and the running build.
struct Installed {
    system: libfoddi::fs::Mount,
    build: u64,
}

static mut INSTALLED: Option<Option<Installed>> = None;

/// Connects once to the boot partition and reads the running build.
fn installed() -> Option<&'static mut Installed> {
    // SAFETY: the shell runs one thread; this is the only user.
    let slot = unsafe { &mut *core::ptr::addr_of_mut!(INSTALLED) };
    if slot.is_none() {
        let build =
            libfoddi::fs::Mount::connect(crate::VFS, "boot", BOOT_BUF).ok().and_then(|mut b| {
                let f = b.open("version").ok()?;
                let mut text = [0u8; 128];
                let n = b.read(&f, 0, &mut text).unwrap_or(0);
                b.close(f);
                libfoddi::apps::build_of(core::str::from_utf8(&text[..n]).ok()?)
            });
        let system = if crate::live() {
            None // a live system runs only its own apps
        } else {
            libfoddi::fs::Mount::connect(crate::VFS, "system", SYSTEM_BUF).ok()
        };
        *slot = Some(match (system, build) {
            (Some(system), Some(build)) => Some(Installed { system, build }),
            _ => None,
        });
    }
    slot.as_mut().and_then(|s| s.as_mut())
}

/// Starts app `program` from the copy `updated` installed when it is newer
/// than the system's (a bundled app's own update, ADR-0052, or any app of
/// a system update applied without a restart, ADR-0053), otherwise (and if
/// that fails) from the system.
fn spawn_app(program: &str, grants: &[Grant], args: [u64; 4]) -> Result<ipc::Handle, i64> {
    if let Some(i) = installed() {
        match libfoddi::apps::image(&mut i.system, program, i.build, IMAGE_BUF) {
            Ok((image, len, build)) => {
                let started = process::spawn_image(program, image, len, grants, args);
                let _ = ipc::cap_close(image);
                match started {
                    Ok(p) => {
                        println!("shell: {program} runs its update (build {build})");
                        return Ok(p);
                    }
                    Err(e) => println!("shell: the update of {program} did not start: error {e}"),
                }
            }
            Err(syscall::ENOENT) => {}
            Err(e) => println!("shell: cannot read the update of {program}: error {e}"),
        }
    }
    process::spawn(program, grants, args)
}
