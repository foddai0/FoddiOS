//! Appearance: colour themes and light/dark mode (ADR-0031).
//!
//! Colours come in two layers:
//!
//! 1. **Primitives** ([`palette`]): raw colour ramps with no meaning, a
//!    neutral ramp per mode and one brand ramp per theme (steps 50 to 950,
//!    light to dark, like most design systems).
//! 2. **Semantic tokens** ([`Neutral`] and [`Brand`]): what a colour is
//!    for (window background, muted text, the default button...). Programs
//!    only use these, through `foddi_gfx::ui::color`.
//!
//! The **mode** (light or dark) picks the neutral tokens: surfaces, text,
//! borders, window frames, status colours. The **theme** (Orange,
//! Maestrale, Violet) picks the brand tokens: accent fills, selection,
//! focus rings, the wallpaper's glows. Every theme exists in both modes, so
//! the brand tokens are chosen per (theme, mode).
//!
//! The current appearance is a process-wide setting: a program reads it
//! from the display server when it connects and again on every
//! `AppearanceChanged` event, calls [`set`] and redraws.

use core::sync::atomic::{AtomicU32, Ordering};

use crate::Color;

/// A colour theme: the brand colours.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Theme {
    /// The original FoddiOS look: warm orange.
    Orange = 0,
    /// Maestrale Lab's blue, toned down.
    Maestrale = 1,
    /// A soft violet.
    Violet = 2,
}

impl Theme {
    pub const ALL: [Theme; 3] = [Theme::Orange, Theme::Maestrale, Theme::Violet];

    /// An unknown index gives Maestrale, the default theme (ADR-0062).
    pub const fn from_index(i: u32) -> Theme {
        match i {
            0 => Theme::Orange,
            2 => Theme::Violet,
            _ => Theme::Maestrale,
        }
    }

    /// The key of its name in the locale catalogs.
    pub const fn name_key(self) -> &'static str {
        match self {
            Theme::Orange => "appearance.theme.orange",
            Theme::Maestrale => "appearance.theme.maestrale",
            Theme::Violet => "appearance.theme.violet",
        }
    }

    /// The word used in the saved setting (`FoddiOS/appearance`).
    pub const fn id(self) -> &'static str {
        match self {
            Theme::Orange => "orange",
            Theme::Maestrale => "maestrale",
            Theme::Violet => "violet",
        }
    }

    pub fn from_id(s: &str) -> Option<Theme> {
        Theme::ALL.into_iter().find(|t| t.id() == s)
    }

    /// The theme's brand ramp.
    pub const fn ramp(self) -> &'static palette::Ramp {
        match self {
            Theme::Orange => &palette::ORANGE,
            Theme::Maestrale => &palette::MAESTRALE,
            Theme::Violet => &palette::VIOLET,
        }
    }
}

/// Light or dark surfaces.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Mode {
    Dark = 0,
    Light = 1,
}

impl Mode {
    pub const fn from_index(i: u32) -> Mode {
        if i == 1 { Mode::Light } else { Mode::Dark }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Mode::Dark => "dark",
            Mode::Light => "light",
        }
    }

    pub fn from_id(s: &str) -> Option<Mode> {
        [Mode::Dark, Mode::Light].into_iter().find(|m| m.id() == s)
    }
}

/// The desktop background (ADR-0068). Every one takes its colours from
/// the theme and the mode.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Wallpaper {
    /// Curtains of light over a night sky; it moves.
    Aurora = 0,
    /// Large soft lights drifting through each other; it moves.
    Currents = 1,
    /// A still gradient lit by soft glows (the wallpaper before 1.0).
    Glow = 2,
    /// A plain, still gradient.
    Plain = 3,
}

impl Wallpaper {
    pub const ALL: [Wallpaper; 4] =
        [Wallpaper::Aurora, Wallpaper::Currents, Wallpaper::Glow, Wallpaper::Plain];

    pub const fn from_index(i: u32) -> Wallpaper {
        match i {
            1 => Wallpaper::Currents,
            2 => Wallpaper::Glow,
            3 => Wallpaper::Plain,
            _ => Wallpaper::Aurora,
        }
    }

    /// The key of its name in the locale catalogs.
    pub const fn name_key(self) -> &'static str {
        match self {
            Wallpaper::Aurora => "appearance.wallpaper.aurora",
            Wallpaper::Currents => "appearance.wallpaper.currents",
            Wallpaper::Glow => "appearance.wallpaper.glow",
            Wallpaper::Plain => "appearance.wallpaper.plain",
        }
    }

    /// The word used in the saved setting (`FoddiOS/appearance`).
    pub const fn id(self) -> &'static str {
        match self {
            Wallpaper::Aurora => "aurora",
            Wallpaper::Currents => "currents",
            Wallpaper::Glow => "glow",
            Wallpaper::Plain => "plain",
        }
    }

    pub fn from_id(s: &str) -> Option<Wallpaper> {
        Wallpaper::ALL.into_iter().find(|w| w.id() == s)
    }

    /// True for the wallpapers that change over time.
    pub const fn moves(self) -> bool {
        matches!(self, Wallpaper::Aurora | Wallpaper::Currents)
    }
}

/// The screen edge the taskbar sits on (ADR-0069).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum BarEdge {
    Bottom = 0,
    /// A slimmer bar.
    Top = 1,
    Left = 2,
    Right = 3,
}

impl BarEdge {
    pub const ALL: [BarEdge; 4] = [BarEdge::Bottom, BarEdge::Top, BarEdge::Left, BarEdge::Right];

    pub const fn from_index(i: u32) -> BarEdge {
        match i {
            1 => BarEdge::Top,
            2 => BarEdge::Left,
            3 => BarEdge::Right,
            _ => BarEdge::Bottom,
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            BarEdge::Bottom => "bottom",
            BarEdge::Top => "top",
            BarEdge::Left => "left",
            BarEdge::Right => "right",
        }
    }

    pub const fn name_key(self) -> &'static str {
        match self {
            BarEdge::Bottom => "taskbar.edge.bottom",
            BarEdge::Top => "taskbar.edge.top",
            BarEdge::Left => "taskbar.edge.left",
            BarEdge::Right => "taskbar.edge.right",
        }
    }

    pub fn from_id(s: &str) -> Option<BarEdge> {
        BarEdge::ALL.into_iter().find(|e| e.id() == s)
    }

    /// True for the left and right edges: the buttons run top to bottom.
    pub const fn vertical(self) -> bool {
        matches!(self, BarEdge::Left | BarEdge::Right)
    }
}

/// Where the taskbar is and what it looks like (ADR-0069).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Taskbar {
    pub edge: BarEdge,
    /// A round-cornered bar that floats off the edge, as wide as its buttons, strongly
    /// translucent; otherwise a bar from corner to corner.
    pub floating: bool,
    /// App icons are plain one-colour glyphs instead of coloured tiles.
    pub minimal_icons: bool,
    /// App icons are soft tiles: a faint neutral pane with the glyph in
    /// a shade of the app's colour (ADR-0069). Never set with
    /// `minimal_icons`.
    pub soft_icons: bool,
    /// App icons are circles instead of rounded squares.
    pub round_icons: bool,
    /// The icon shape applies to every app icon in the system, not only
    /// to the taskbar's.
    pub shape_everywhere: bool,
}

impl Taskbar {
    /// A floating bar at the bottom with soft icons: the look Valerio
    /// chose on 2026-12-20 (ADR-0069).
    pub const DEFAULT: Taskbar = Taskbar {
        edge: BarEdge::Bottom,
        floating: true,
        minimal_icons: false,
        soft_icons: true,
        round_icons: false,
        shape_everywhere: false,
    };

    /// Corner radius of a floating taskbar: round, but not a pill.
    pub const FLOAT_RADIUS: i32 = 17;

    /// Gap between a floating taskbar and its screen edge.
    pub const FLOAT_MARGIN: i32 = 10;

    /// The bar's size across: its height at the bottom or the top, its
    /// width at the sides.
    pub const fn thickness(self) -> i32 {
        match (self.edge, self.floating) {
            (BarEdge::Bottom, false) => 48,
            (BarEdge::Bottom, true) => 52,
            (BarEdge::Top, false) => 36,
            (BarEdge::Top, true) => 40,
            (_, false) => 56,
            (_, true) => 52,
        }
    }

    /// How much of its edge of the main screen maximized windows leave
    /// free for the bar.
    pub const fn reserved(self) -> i32 {
        if self.floating { self.thickness() + 2 * Self::FLOAT_MARGIN } else { self.thickness() }
    }

    /// The space kept free on the (top, bottom, left, right) of the main
    /// screen.
    pub const fn insets(self) -> (i32, i32, i32, i32) {
        let r = self.reserved();
        match self.edge {
            BarEdge::Top => (r, 0, 0, 0),
            BarEdge::Bottom => (0, r, 0, 0),
            BarEdge::Left => (0, 0, r, 0),
            BarEdge::Right => (0, 0, 0, r),
        }
    }

    /// The corner radius of an app icon tile of side `size` on the taskbar.
    pub const fn tile_radius(self, size: i32) -> i32 {
        if self.round_icons { size / 2 } else { size * 2 / 7 }
    }

    const fn bits(self) -> u32 {
        self.edge as u32
            | (self.floating as u32) << 2
            | (self.round_icons as u32) << 3
            | (self.shape_everywhere as u32) << 4
            | (self.minimal_icons as u32) << 5
            | (self.soft_icons as u32) << 6
    }

    const fn from_bits(b: u32) -> Taskbar {
        Taskbar {
            edge: BarEdge::from_index(b & 3),
            floating: b & 4 != 0,
            round_icons: b & 8 != 0,
            shape_everywhere: b & 16 != 0,
            minimal_icons: b & 32 != 0,
            soft_icons: b & 64 != 0,
        }
    }
}

/// A theme in a mode, with a wallpaper, the taskbar's arrangement, and
/// whether the interface animates.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Appearance {
    pub theme: Theme,
    pub mode: Mode,
    pub wallpaper: Wallpaper,
    /// False when the user turned animations off (Settings > Appearance):
    /// every transition is then instant and the wallpaper stands still
    /// (ADR-0062).
    pub motion: bool,
    pub taskbar: Taskbar,
}

impl Appearance {
    /// What FoddiOS looks like until the user picks something else:
    /// Maestrale blue in dark mode (Valerio, ADR-0062) with the aurora.
    pub const DEFAULT: Appearance = Appearance {
        theme: Theme::Maestrale,
        mode: Mode::Dark,
        wallpaper: Wallpaper::Aurora,
        motion: true,
        taskbar: Taskbar::DEFAULT,
    };

    /// The form the display protocol carries: theme in bits 0-7, mode in
    /// bits 8-15, bit 16 set when animations are off, wallpaper in bits
    /// 20-23, taskbar in bits 24-30 (edge in 24-25, floating 26, round
    /// icons 27, round icons everywhere 28, one-colour icons 29, soft
    /// icons 30).
    pub const fn code(self) -> u32 {
        self.theme as u32
            | (self.mode as u32) << 8
            | (!self.motion as u32) << 16
            | (self.wallpaper as u32) << 20
            | self.taskbar.bits() << 24
    }

    pub const fn from_code(code: u32) -> Appearance {
        Appearance {
            theme: Theme::from_index(code & 0xff),
            mode: Mode::from_index(code >> 8 & 0xff),
            wallpaper: Wallpaper::from_index(code >> 20 & 0xf),
            motion: code >> 16 & 1 == 0,
            taskbar: Taskbar::from_bits(code >> 24 & 0x7f),
        }
    }

    /// The saved setting, as [`Appearance::parse`] reads it.
    pub fn write(self, out: &mut [u8]) -> usize {
        let t = self.taskbar;
        let icons = match (t.round_icons, t.shape_everywhere) {
            (false, _) => "square",
            (true, false) => "round",
            (true, true) => "round-everywhere",
        };
        let mut len = 0;
        for part in [
            "theme=",
            self.theme.id(),
            "\nmode=",
            self.mode.id(),
            "\nwallpaper=",
            self.wallpaper.id(),
            "\nanimations=",
            if self.motion { "on" } else { "off" },
            "\ntaskbar=",
            t.edge.id(),
            "\ntaskbar_style=",
            if t.floating { "floating" } else { "docked" },
            "\nicons=",
            icons,
            "\nicon_style=",
            if t.minimal_icons {
                "minimal"
            } else if t.soft_icons {
                "soft"
            } else {
                "colour"
            },
            "\n",
        ] {
            let n = part.len().min(out.len() - len);
            out[len..len + n].copy_from_slice(&part.as_bytes()[..n]);
            len += n;
        }
        len
    }

    /// Parses the saved setting: `theme=<id>`, `mode=<id>`,
    /// `wallpaper=<id>`, `animations=on|off`, `taskbar=<edge>`,
    /// `taskbar_style=docked|floating`,
    /// `icons=square|round|round-everywhere` and `icon_style=colour|soft|minimal`
    /// lines; missing or unknown values keep the default.
    pub fn parse(text: &str) -> Appearance {
        let mut a = Appearance::DEFAULT;
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            match k.trim() {
                "theme" => a.theme = Theme::from_id(v.trim()).unwrap_or(a.theme),
                "mode" => a.mode = Mode::from_id(v.trim()).unwrap_or(a.mode),
                "wallpaper" => {
                    a.wallpaper = Wallpaper::from_id(v.trim()).unwrap_or(a.wallpaper);
                }
                "animations" => a.motion = v.trim() != "off",
                "taskbar" => {
                    a.taskbar.edge = BarEdge::from_id(v.trim()).unwrap_or(a.taskbar.edge);
                }
                "taskbar_style" => a.taskbar.floating = v.trim() == "floating",
                "icon_style" => {
                    a.taskbar.minimal_icons = v.trim() == "minimal";
                    a.taskbar.soft_icons = v.trim() == "soft";
                }
                "icons" => {
                    a.taskbar.round_icons = v.trim().starts_with("round");
                    a.taskbar.shape_everywhere = v.trim() == "round-everywhere";
                }
                _ => {}
            }
        }
        a
    }

    /// The semantic tokens of this appearance.
    pub fn tokens(self) -> (&'static Neutral, &'static Brand) {
        let neutral = match self.mode {
            Mode::Dark => &NEUTRAL_DARK,
            Mode::Light => &NEUTRAL_LIGHT,
        };
        let brand = &BRANDS[self.theme as usize][self.mode as usize];
        (neutral, brand)
    }
}

static CURRENT: AtomicU32 = AtomicU32::new(Appearance::DEFAULT.code());

/// Sets this program's appearance. Redraw afterwards.
pub fn set(a: Appearance) {
    CURRENT.store(a.code(), Ordering::Relaxed);
}

/// Sets this program's appearance from a display protocol code
/// (`Display::appearance`, `AppearanceChanged` events).
pub fn apply(code: u32) {
    set(Appearance::from_code(code));
}

/// This program's appearance.
pub fn get() -> Appearance {
    Appearance::from_code(CURRENT.load(Ordering::Relaxed))
}

/// Primitive colours: ramps with no meaning attached.
pub mod palette {
    use crate::Color;

    /// A colour ramp from 50 (lightest) to 950 (darkest).
    pub struct Ramp {
        pub s50: Color,
        pub s100: Color,
        pub s200: Color,
        pub s300: Color,
        pub s400: Color,
        pub s500: Color,
        pub s600: Color,
        pub s700: Color,
        pub s800: Color,
        pub s900: Color,
        pub s950: Color,
    }

    const fn ramp(v: [u32; 11]) -> Ramp {
        Ramp {
            s50: Color::hex(v[0]),
            s100: Color::hex(v[1]),
            s200: Color::hex(v[2]),
            s300: Color::hex(v[3]),
            s400: Color::hex(v[4]),
            s500: Color::hex(v[5]),
            s600: Color::hex(v[6]),
            s700: Color::hex(v[7]),
            s800: Color::hex(v[8]),
            s900: Color::hex(v[9]),
            s950: Color::hex(v[10]),
        }
    }

    /// Warm orange around FoddiOS's original accent (#ec7a32, step 500).
    pub const ORANGE: Ramp = ramp([
        0xfdf1e8, 0xfbe2d0, 0xf7c4a0, 0xffb27c, 0xf38c4a, 0xec7a32, 0xbb5214, 0x99410e, 0x7a330c,
        0x5a3520, 0x3f2b20,
    ]);

    /// Maestrale blue: the hue of Maestrale Lab's #2453c4 with much less
    /// saturation, for a calmer accent (Valerio, 2026-12-17).
    pub const MAESTRALE: Ramp = ramp([
        0xeef2f9, 0xdde5f3, 0xbccbe6, 0xa9bde6, 0x86a1d6, 0x6383c6, 0x4565a6, 0x37528a, 0x2b416f,
        0x2b3754, 0x232a3b,
    ]);

    /// Soft violet.
    pub const VIOLET: Ramp = ramp([
        0xf4f1fb, 0xe8e1f7, 0xd1c3f0, 0xc2afef, 0xa891e2, 0x8d6fd7, 0x6c4fbd, 0x593fa0, 0x46317f,
        0x3d2e5e, 0x2d263c,
    ]);

    /// Graphite for dark mode, from the window background up.
    pub mod graphite {
        use crate::Color;
        pub const G0: Color = Color::hex(0x141316);
        pub const G1: Color = Color::hex(0x1c1b1f);
        pub const G2: Color = Color::hex(0x1e1d21);
        pub const G3: Color = Color::hex(0x242328);
        pub const G4: Color = Color::hex(0x27262b);
        pub const G5: Color = Color::hex(0x2c2b30);
        pub const G6: Color = Color::hex(0x323137);
        pub const G7: Color = Color::hex(0x34333a);
        pub const G8: Color = Color::hex(0x3a393f);
        pub const G9: Color = Color::hex(0x3d3c43);
        pub const G10: Color = Color::hex(0x46454c);
        pub const G11: Color = Color::hex(0x55545b);
        pub const G12: Color = Color::hex(0x8f8d96);
        pub const G13: Color = Color::hex(0x9d9ba3);
        pub const G14: Color = Color::hex(0xe8e7ea);
        pub const G15: Color = Color::hex(0xf2f1f4);
    }

    /// Cool greys for light mode, from white down.
    pub mod paper {
        use crate::Color;
        pub const P0: Color = Color::hex(0xffffff);
        pub const P1: Color = Color::hex(0xf8f8fa);
        pub const P2: Color = Color::hex(0xf3f3f6);
        pub const P3: Color = Color::hex(0xefeff2);
        pub const P4: Color = Color::hex(0xebebef);
        pub const P5: Color = Color::hex(0xe5e5ea);
        pub const P6: Color = Color::hex(0xe1e1e6);
        pub const P7: Color = Color::hex(0xdadae0);
        pub const P8: Color = Color::hex(0xd2d1d8);
        pub const P9: Color = Color::hex(0xc6c5cd);
        pub const P10: Color = Color::hex(0xb3b2ba);
        pub const P11: Color = Color::hex(0x6a6872);
        pub const P12: Color = Color::hex(0x5d5b65);
        pub const P13: Color = Color::hex(0x1b1a1f);
    }

    /// Status hues.
    pub const GREEN_400: Color = Color::hex(0x3fb950);
    pub const GREEN_700: Color = Color::hex(0x1a7f37);
    pub const AMBER_400: Color = Color::hex(0xf0a030);
    pub const AMBER_700: Color = Color::hex(0x9a5b00);
    pub const RED_400: Color = Color::hex(0xf0656a);
    pub const RED_500: Color = Color::hex(0xe5484d);
    pub const RED_600: Color = Color::hex(0xc9343a);
    pub const RED_700: Color = Color::hex(0xb02a30);
    pub const WHITE: Color = Color::hex(0xffffff);
    pub const BLACK: Color = Color::hex(0x000000);
}

/// Semantic tokens that follow the mode.
#[derive(Debug)]
pub struct Neutral {
    /// Window background.
    pub canvas: Color,
    /// Cards, fields and menus on the window background.
    pub surface: Color,
    /// Body text and icons.
    pub foreground: Color,
    /// Secondary text, placeholders, inactive icons.
    pub muted: Color,
    pub border: Color,
    /// Track of segmented controls, quiet fills.
    pub nav_fill: Color,
    /// Row under the pointer in lists, menus and sidebars.
    pub nav_hover: Color,
    /// Outline of buttons and fields.
    pub control_border: Color,
    pub control_hover: Color,
    pub control_pressed: Color,
    pub separator: Color,
    /// Icon tiles of features that do not exist yet.
    pub tile_disabled: Color,
    /// Status colours, readable as text on `surface` and `canvas`.
    pub success: Color,
    pub warning: Color,
    pub danger: Color,
    /// Text and icons on coloured app tiles.
    pub on_tile: Color,
    /// Desktop behind the wallpaper (seen only before it is drawn).
    pub desktop: Color,
    /// Window frames drawn by the display server.
    pub title_focused: Color,
    pub title_unfocused: Color,
    pub frame_border: Color,
    pub title_separator: Color,
    pub title_text: Color,
    pub title_muted: Color,
    pub caption_hover: Color,
    pub caption_pressed: Color,
    pub caption_disabled: Color,
    pub close_hover: Color,
    pub close_pressed: Color,
    /// Shadow under windows and menus, and how strong it is (0-255) on a
    /// focused window.
    pub shadow: Color,
    pub shadow_alpha: u32,
    /// The translucent taskbar: fill and its alpha, the hairline on top.
    pub taskbar: Color,
    pub taskbar_alpha: u32,
    pub taskbar_edge: Color,
    pub taskbar_edge_alpha: u32,
    /// Hover highlight drawn over translucent surfaces, and its alpha.
    pub overlay: Color,
    pub overlay_alpha: u32,
    /// Tooltips.
    pub tooltip: Color,
    pub tooltip_border: Color,
    /// A hovered card or tile.
    pub card_hover: Color,
}

/// Semantic tokens that follow the theme (and the mode).
#[derive(Debug)]
pub struct Brand {
    /// Accent fill: default buttons, selection, switches.
    pub primary: Color,
    pub primary_hover: Color,
    pub primary_pressed: Color,
    pub primary_disabled: Color,
    /// Text and icons on `primary` (at least 4.5:1).
    pub on_primary: Color,
    /// Selected row in a list or sidebar.
    pub nav_active: Color,
    /// Text and icons on `nav_active`, and accent text on surfaces.
    pub nav_active_text: Color,
    /// Soft accent fill: focus halos, icon tiles, highlight rows.
    pub brand_soft: Color,
    /// Selected text in fields.
    pub selection: Color,
    /// Wallpaper: vertical gradient and three glows (big, bright, corner).
    pub wall_top: Color,
    pub wall_bottom: Color,
    pub wall_glows: [Color; 3],
    /// The moving wallpapers (ADR-0068): sky top and bottom, three lights.
    pub aurora_sky: [Color; 2],
    pub aurora_lights: [Color; 3],
}

use palette::graphite as g;
use palette::paper as p;

pub static NEUTRAL_DARK: Neutral = Neutral {
    canvas: g::G1,
    surface: g::G4,
    foreground: g::G15,
    muted: g::G13,
    border: g::G8,
    nav_fill: g::G5,
    nav_hover: g::G6,
    control_border: g::G10,
    control_hover: g::G7,
    control_pressed: g::G9,
    separator: Color::hex(0x333238),
    tile_disabled: Color::hex(0x4a4950),
    success: palette::GREEN_400,
    warning: palette::AMBER_400,
    danger: palette::RED_400,
    on_tile: palette::WHITE,
    desktop: g::G0,
    title_focused: g::G3,
    title_unfocused: g::G2,
    frame_border: Color::hex(0x3e3d44),
    title_separator: g::G5,
    title_text: g::G14,
    title_muted: g::G12,
    caption_hover: g::G7,
    caption_pressed: g::G9,
    caption_disabled: g::G11,
    close_hover: palette::RED_500,
    close_pressed: Color::hex(0xc23a3f),
    shadow: palette::BLACK,
    shadow_alpha: 150,
    taskbar: Color::hex(0x1a181c),
    taskbar_alpha: 228,
    taskbar_edge: palette::WHITE,
    taskbar_edge_alpha: 26,
    overlay: palette::WHITE,
    overlay_alpha: 22,
    tooltip: Color::hex(0x2a2829),
    tooltip_border: Color::hex(0x4d4b52),
    card_hover: Color::hex(0x2d2c32),
};

pub static NEUTRAL_LIGHT: Neutral = Neutral {
    canvas: p::P2,
    surface: p::P0,
    foreground: p::P13,
    muted: p::P12,
    border: p::P7,
    nav_fill: p::P4,
    nav_hover: p::P5,
    control_border: p::P9,
    control_hover: p::P3,
    control_pressed: p::P6,
    separator: p::P6,
    tile_disabled: p::P10,
    success: palette::GREEN_700,
    warning: palette::AMBER_700,
    danger: palette::RED_700,
    on_tile: palette::WHITE,
    desktop: p::P6,
    title_focused: p::P1,
    title_unfocused: p::P3,
    frame_border: p::P8,
    title_separator: p::P5,
    title_text: p::P13,
    title_muted: p::P11,
    caption_hover: p::P5,
    caption_pressed: p::P7,
    caption_disabled: p::P10,
    close_hover: palette::RED_600,
    close_pressed: palette::RED_700,
    shadow: Color::hex(0x1b1a2a),
    shadow_alpha: 70,
    taskbar: p::P1,
    taskbar_alpha: 222,
    taskbar_edge: palette::BLACK,
    taskbar_edge_alpha: 22,
    overlay: palette::BLACK,
    overlay_alpha: 14,
    tooltip: p::P0,
    tooltip_border: p::P8,
    card_hover: p::P3,
};

/// Brand tokens for dark mode: a light accent with dark text on it.
const fn brand_dark(
    r: &palette::Ramp,
    on: u32,
    glows: [u32; 3],
    wall: [u32; 2],
    aurora: [u32; 5],
) -> Brand {
    Brand {
        primary: r.s500,
        primary_hover: r.s400,
        primary_pressed: r.s300,
        primary_disabled: r.s900,
        on_primary: Color::hex(on),
        nav_active: r.s950,
        nav_active_text: r.s300,
        brand_soft: r.s900,
        selection: r.s800,
        wall_top: Color::hex(wall[0]),
        wall_bottom: Color::hex(wall[1]),
        wall_glows: [Color::hex(glows[0]), Color::hex(glows[1]), Color::hex(glows[2])],
        aurora_sky: [Color::hex(aurora[0]), Color::hex(aurora[1])],
        aurora_lights: [Color::hex(aurora[2]), Color::hex(aurora[3]), Color::hex(aurora[4])],
    }
}

/// Brand tokens for light mode: a deep accent with white text on it.
const fn brand_light(
    r: &palette::Ramp,
    glows: [u32; 3],
    wall: [u32; 2],
    aurora: [u32; 5],
) -> Brand {
    Brand {
        primary: r.s600,
        primary_hover: r.s700,
        primary_pressed: r.s800,
        primary_disabled: r.s200,
        on_primary: palette::WHITE,
        nav_active: r.s100,
        nav_active_text: r.s800,
        brand_soft: r.s50,
        selection: r.s200,
        wall_top: Color::hex(wall[0]),
        wall_bottom: Color::hex(wall[1]),
        wall_glows: [Color::hex(glows[0]), Color::hex(glows[1]), Color::hex(glows[2])],
        aurora_sky: [Color::hex(aurora[0]), Color::hex(aurora[1])],
        aurora_lights: [Color::hex(aurora[2]), Color::hex(aurora[3]), Color::hex(aurora[4])],
    }
}

/// `[theme][mode]`.
pub static BRANDS: [[Brand; 2]; 3] = [
    [
        brand_dark(
            &palette::ORANGE,
            0x22120a,
            [0xc45a22, 0xf4a25a, 0x4a2418],
            [0x161012, 0x2b1810],
            [0x0e0806, 0x1d100a, 0xff7a2e, 0xffb347, 0xd6345a],
        ),
        brand_light(
            &palette::ORANGE,
            [0xf2a673, 0xf8c9a4, 0xfbe2d0],
            [0xf7f3f1, 0xf6e4d8],
            [0xfbf6f2, 0xf4e2d5, 0xf6a46c, 0xf9cf8a, 0xee9fb0],
        ),
    ],
    [
        brand_dark(
            &palette::MAESTRALE,
            0x111a2c,
            [0x3a5a9a, 0x86a1d6, 0x1e2a44],
            [0x101217, 0x161d2b],
            [0x060a15, 0x0b1428, 0x2f6bff, 0x35c4e8, 0x5b3fd0],
        ),
        brand_light(
            &palette::MAESTRALE,
            [0xa9bde6, 0xc9d6ef, 0xdde5f3],
            [0xf3f5f9, 0xe4eaf5],
            [0xf3f6fb, 0xdde5f4, 0x8fb0f5, 0x9cdcef, 0xb5a7f0],
        ),
    ],
    [
        brand_dark(
            &palette::VIOLET,
            0x1a1230,
            [0x6a4cb8, 0xb39ae8, 0x30224f],
            [0x121016, 0x1f1729],
            [0x0a0713, 0x150e26, 0x8b5cf6, 0xd16ff0, 0x4a6cf0],
        ),
        brand_light(
            &palette::VIOLET,
            [0xc2afef, 0xdacdf5, 0xe8e1f7],
            [0xf6f4fa, 0xebe4f6],
            [0xf7f4fc, 0xe7dff6, 0xbfa7f5, 0xe5aff2, 0xa9b8f5],
        ),
    ],
];

#[cfg(test)]
mod tests {
    use super::*;

    /// WCAG 2.x relative luminance.
    fn luminance(c: Color) -> f64 {
        let lin = |v: u32| {
            let v = v as f64 / 255.0;
            if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
    }

    fn contrast(a: Color, b: Color) -> f64 {
        let (x, y) = (luminance(a), luminance(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    fn all() -> impl Iterator<Item = Appearance> {
        Theme::ALL
            .into_iter()
            .flat_map(|theme| [Mode::Dark, Mode::Light].map(|mode| (theme, mode)))
            .flat_map(|(theme, mode)| {
                [true, false].map(|motion| Appearance {
                    theme,
                    mode,
                    motion,
                    ..Appearance::DEFAULT
                })
            })
    }

    /// Every pair of colours the widgets put together meets WCAG 2.1 AA:
    /// 4.5:1 for text, 3:1 for the shapes that show a control's state.
    #[test]
    fn contrast_aa() {
        let mut failures = std::vec::Vec::new();
        for a in all() {
            let (n, b) = a.tokens();
            let text = [
                ("foreground/canvas", n.foreground, n.canvas),
                ("foreground/surface", n.foreground, n.surface),
                ("foreground/nav_hover", n.foreground, n.nav_hover),
                ("foreground/nav_fill", n.foreground, n.nav_fill),
                ("foreground/card_hover", n.foreground, n.card_hover),
                ("foreground/control_pressed", n.foreground, n.control_pressed),
                ("foreground/nav_active", n.foreground, b.nav_active),
                ("foreground/brand_soft", n.foreground, b.brand_soft),
                ("foreground/selection", n.foreground, b.selection),
                ("foreground/taskbar", n.foreground, n.taskbar),
                ("foreground/tooltip", n.foreground, n.tooltip),
                ("muted/canvas", n.muted, n.canvas),
                ("muted/surface", n.muted, n.surface),
                ("muted/nav_fill", n.muted, n.nav_fill),
                ("muted/nav_hover", n.muted, n.nav_hover),
                ("muted/taskbar", n.muted, n.taskbar),
                ("on_primary/primary", b.on_primary, b.primary),
                ("on_primary/primary_hover", b.on_primary, b.primary_hover),
                ("on_primary/primary_pressed", b.on_primary, b.primary_pressed),
                ("nav_active_text/nav_active", b.nav_active_text, b.nav_active),
                ("nav_active_text/surface", b.nav_active_text, n.surface),
                ("nav_active_text/canvas", b.nav_active_text, n.canvas),
                ("nav_active_text/brand_soft", b.nav_active_text, b.brand_soft),
                ("success/surface", n.success, n.surface),
                ("warning/surface", n.warning, n.surface),
                ("danger/surface", n.danger, n.surface),
                ("danger/canvas", n.danger, n.canvas),
                ("title_text/title_focused", n.title_text, n.title_focused),
                ("title_muted/title_unfocused", n.title_muted, n.title_unfocused),
            ];
            let shapes = [
                ("primary/canvas", b.primary, n.canvas),
                ("primary/surface", b.primary, n.surface),
                ("primary/brand_soft", b.primary, b.brand_soft),
                ("muted/surface (switch off)", n.muted, n.surface),
            ];
            for (name, fg, bg, min) in text
                .iter()
                .map(|&(k, f, g)| (k, f, g, 4.5))
                .chain(shapes.iter().map(|&(k, f, g)| (k, f, g, 3.0)))
            {
                let r = contrast(fg, bg);
                if r < min {
                    failures.push(std::format!("{a:?} {name}: {r:.2} < {min}"));
                }
            }
        }
        assert!(failures.is_empty(), "contrast failures:\n{}", failures.join("\n"));
    }

    /// Chart series are told apart from the window and card backgrounds.
    #[test]
    fn series_contrast() {
        for a in all() {
            set(a);
            let (n, _) = a.tokens();
            for i in 0..crate::ui::color::SERIES {
                let c = crate::ui::color::series(i);
                for bg in [n.canvas, n.surface] {
                    let r = contrast(c, bg);
                    assert!(r >= 3.0, "{a:?} series {i}: {r:.2}");
                }
            }
        }
        set(Appearance::DEFAULT);
    }

    #[test]
    fn codes_and_saved_text_round_trip() {
        for a in all() {
            assert_eq!(Appearance::from_code(a.code()), a);
            for wallpaper in Wallpaper::ALL {
                let a = Appearance { wallpaper, ..a };
                assert_eq!(Appearance::from_code(a.code()), a);
                let mut buf = [0u8; 192];
                let n = a.write(&mut buf);
                assert_eq!(Appearance::parse(core::str::from_utf8(&buf[..n]).unwrap()), a);
            }
        }
        // Every taskbar arrangement survives the code and the saved text.
        for bits in 0..128 {
            let a = Appearance { taskbar: Taskbar::from_bits(bits), ..Appearance::DEFAULT };
            if bits & 16 != 0 && bits & 8 == 0 {
                continue; // not a setting: "everywhere" only means something for round icons
            }
            if bits & 32 != 0 && bits & 64 != 0 {
                continue; // not a setting: one icon style at a time
            }
            assert_eq!(Appearance::from_code(a.code()), a);
            let mut buf = [0u8; 192];
            let n = a.write(&mut buf);
            assert_eq!(Appearance::parse(core::str::from_utf8(&buf[..n]).unwrap()), a);
        }
        // A setting saved before wallpapers existed keeps the default one.
        assert_eq!(Appearance::parse("theme=violet\nmode=light\n").wallpaper, Wallpaper::Aurora);
        assert_eq!(Appearance::parse("junk"), Appearance::DEFAULT);
        // Files saved before animations could be turned off.
        let old = Appearance::parse("theme=orange\nmode=light\n");
        assert_eq!((old.theme, old.mode, old.motion), (Theme::Orange, Mode::Light, true));
        assert_eq!(Appearance::DEFAULT.theme, Theme::Maestrale);
        assert_eq!(Appearance::DEFAULT.mode, Mode::Dark);
    }
}
