//! COMDLG32's colour, font and printing dialogs, from Microsoft's public
//! documentation of `ChooseColor`, `ChooseFont`, `PrintDlg(Ex)` and
//! `PageSetupDlg` and their structures.
//!
//! As with the file dialogs (`comdlg32`), the dialogs are made in code
//! from the standard controls, labelled in the user's language; without
//! a display they are answered at once with what the program proposed,
//! and the answer is written to the log. FoddiOS has no printers yet, so
//! the printing dialogs fail with `PDERR_NODEFAULTPRN`, as Windows does
//! on a computer without a printer.
#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::exports;
use crate::controls::{self, IDCANCEL, IDOK};
use crate::gdi::{self, LogFont, Object};
use crate::process;
use crate::user::{self, wm};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};
use foddi_gfx::Rect;
use foddi_locale::{Lang, tr};
use libfoddi::println;

exports! {
    ChooseColorA, ChooseColorW, ChooseFontA, ChooseFontW, PageSetupDlgA, PageSetupDlgW,
    PrintDlgA, PrintDlgExA, PrintDlgExW, PrintDlgW,
}

type BOOL = i32;
const TRUE: BOOL = 1;
const FALSE: BOOL = 0;

const CC_RGBINIT: u32 = 0x1;
const CF_INITTOLOGFONTSTRUCT: u32 = 0x40;
const CF_LIMITSIZE: u32 = 0x2000;
const CF_FIXEDPITCHONLY: u32 = 0x4000;
const PDERR_NODEFAULTPRN: u32 = 0x1008;

fn rd32(p: u64, off: u64) -> u32 {
    // SAFETY: a structure of the program, large enough for the field.
    unsafe { ((p + off) as *const u32).read_unaligned() }
}

fn rd64(p: u64, off: u64) -> u64 {
    // SAFETY: as for `rd32`.
    unsafe { ((p + off) as *const u64).read_unaligned() }
}

fn wr16(p: u64, off: u64, v: u16) {
    // SAFETY: a structure of the program, large enough for the field.
    unsafe { ((p + off) as *mut u16).write_unaligned(v) }
}

fn wr32(p: u64, off: u64, v: u32) {
    // SAFETY: as for `wr16`.
    unsafe { ((p + off) as *mut u32).write_unaligned(v) }
}

fn lang() -> Lang {
    Lang::from_index(libfoddi::start_args()[1] & 0xff)
}

fn program() -> String {
    process::get().name.clone()
}

fn colour_text(c: u32) -> String {
    format!("#{:02x}{:02x}{:02x}", c & 0xff, (c >> 8) & 0xff, (c >> 16) & 0xff)
}

// ---- Colour swatches -----------------------------------------------------------

static SWATCH: AtomicBool = AtomicBool::new(false);

/// A small box of one colour (its `COLORREF` in the window's user data)
/// that tells its parent when it is clicked, like a button.
extern "win64" fn swatch_proc(h: u64, msg: u32, wparam: u64, lparam: u64) -> i64 {
    match msg {
        wm::PAINT => {
            let dc = controls::begin_paint(h);
            let r = controls::client(h);
            let colour = user::window(h).map_or(0, |w| w.user_data as u32);
            controls::fill(dc, r, gdi::pixel(colour));
            let focused = user::focus() == h;
            controls::frame(dc, r, if focused { 0x000000 } else { 0x808080 });
            gdi::delete(dc);
            0
        }
        wm::LBUTTONDOWN => {
            user::set_focus(h);
            user::invalidate(h, None, true);
            controls::notify(h, 0);
            0
        }
        _ => super::user32::def_window_proc(h, msg, wparam, lparam, true),
    }
}

fn swatch(h: u64, id: u64, colour: u32, r: Rect) -> u64 {
    if !SWATCH.swap(true, Ordering::Relaxed) {
        controls::register_builtin("WinrunSwatch", swatch_proc as *const () as u64, 0, 0);
    }
    let s = controls::add_control(h, "WinrunSwatch", "", controls::WS_TABSTOP, id, r);
    if let Some(w) = user::window(s) {
        w.user_data = colour as u64;
    }
    s
}

fn set_swatch(s: u64, colour: u32) {
    if let Some(w) = user::window(s) {
        w.user_data = colour as u64;
    }
    user::invalidate(s, None, true);
}

// ---- ChooseColor -------------------------------------------------------------------

/// The 48 basic colours (`COLORREF`s), eight columns by six rows,
/// made by a rule of FoddiOS's own: five rows of eight hues 45 degrees
/// apart (red first) at full saturation, from light to dark, then a row
/// of greys from white to black.
fn basic(i: usize) -> u32 {
    let (col, row) = ((i % 8) as i32, (i / 8) as i32);
    if row == 5 {
        let v = (255 - col * 255 / 7) as u32;
        return v | v << 8 | v << 16;
    }
    // HSL to RGB with S = 1, in thousandths.
    let l: i32 = [850, 700, 500, 350, 200][row as usize];
    let c = 1000 - (2 * l - 1000).abs();
    let h = col * 45; // degrees
    let x = c * (60 - ((h % 120) - 60).abs()) / 60;
    let m = l - c / 2;
    let (r, g, b) = match h / 60 {
        0 => (c, x, 0),
        1 => (x, c, 0),
        2 => (0, c, x),
        3 => (0, x, c),
        4 => (x, 0, c),
        _ => (c, 0, x),
    };
    let to = |v: i32| (((v + m) * 255 + 500) / 1000).clamp(0, 255) as u32;
    to(r) | to(g) << 8 | to(b) << 16
}

const ID_BASIC: u64 = 0x2c0;
const ID_CUSTOM: u64 = 0x2f0;
const ID_RED: u64 = 0x2c20;
const ID_GREEN: u64 = 0x2c21;
const ID_BLUE: u64 = 0x2c22;
const ID_CURRENT: u64 = 0x2c30;
const ID_ADD: u64 = 0x2c31;

struct ColourDlg {
    colour: u32,
    custom: [u32; 16],
    /// The custom box the next "Add" fills.
    next: usize,
    /// Set while the edits are filled from a click, so their change
    /// notifications do not read them back half done.
    updating: bool,
}

static COLOUR: crate::comctl::Global<Option<ColourDlg>> = crate::comctl::Global::new(None);

fn show_colour(h: u64) {
    let Some(d) = COLOUR.get().as_mut() else { return };
    let c = d.colour;
    d.updating = true;
    for (id, v) in [(ID_RED, c & 0xff), (ID_GREEN, (c >> 8) & 0xff), (ID_BLUE, (c >> 16) & 0xff)] {
        let e = super::comdlg32::item(h, id);
        super::comdlg32::set_text(e, &format!("{v}"));
        user::invalidate(e, None, true);
    }
    if let Some(d) = COLOUR.get().as_mut() {
        d.updating = false;
    }
    set_swatch(super::comdlg32::item(h, ID_CURRENT), c);
}

extern "win64" fn colour_proc(h: u64, msg: u32, wparam: u64, _lparam: u64) -> i64 {
    if msg != wm::COMMAND {
        return 0;
    }
    let (id, code) = (wparam & 0xffff, (wparam >> 16) as u32);
    match id {
        IDOK => {
            controls::end_dialog(h, 1);
        }
        IDCANCEL => {
            controls::end_dialog(h, 0);
        }
        _ if (ID_BASIC..ID_BASIC + 48).contains(&id) => {
            if let Some(d) = COLOUR.get().as_mut() {
                d.colour = basic((id - ID_BASIC) as usize);
            }
            show_colour(h);
        }
        _ if (ID_CUSTOM..ID_CUSTOM + 16).contains(&id) => {
            if let Some(d) = COLOUR.get().as_mut() {
                d.colour = d.custom[(id - ID_CUSTOM) as usize];
                d.next = (id - ID_CUSTOM) as usize;
            }
            show_colour(h);
        }
        ID_RED | ID_GREEN | ID_BLUE if code == 0x300 => {
            // EN_CHANGE: the colour follows the three numbers.
            let Some(d) = COLOUR.get().as_mut() else { return 1 };
            if d.updating {
                return 1;
            }
            let v = |id| {
                let t = user::window(super::comdlg32::item(h, id))
                    .map_or(String::new(), |w| w.text.clone());
                t.trim().parse::<u32>().unwrap_or(0).min(255)
            };
            d.colour = v(ID_RED) | v(ID_GREEN) << 8 | v(ID_BLUE) << 16;
            let c = d.colour;
            set_swatch(super::comdlg32::item(h, ID_CURRENT), c);
        }
        ID_ADD => {
            let Some(d) = COLOUR.get().as_mut() else { return 1 };
            let (i, c) = (d.next, d.colour);
            d.custom[i] = c;
            d.next = (i + 1) % 16;
            set_swatch(super::comdlg32::item(h, ID_CUSTOM + i as u64), c);
        }
        _ => return 0,
    }
    1
}

fn run_colour(owner: u64, colour: u32, custom: [u32; 16]) -> Option<(u32, [u32; 16])> {
    let lang = lang();
    let (cw, ch) = (452, 330);
    let h = controls::code_dialog_centred(
        owner,
        tr(lang, "winrun.colour"),
        cw,
        ch,
        colour_proc as *const () as u64,
    );
    if h == 0 {
        return None;
    }
    *COLOUR.get() = Some(ColourDlg { colour, custom, next: 0, updating: false });
    let label = |text: &str, r: Rect| controls::add_control(h, "Static", text, 0, 0xffff, r);
    label(tr(lang, "winrun.basic_colours"), Rect::new(12, 10, 220, 20));
    for i in 0..48 {
        let (col, row) = ((i % 8) as i32, (i / 8) as i32);
        swatch(h, ID_BASIC + i as u64, basic(i), Rect::new(12 + col * 26, 34 + row * 24, 22, 20));
    }
    label(tr(lang, "winrun.custom_colours"), Rect::new(12, 186, 220, 20));
    for (i, &c) in custom.iter().enumerate() {
        let (col, row) = ((i % 8) as i32, (i / 8) as i32);
        swatch(h, ID_CUSTOM + i as u64, c, Rect::new(12 + col * 26, 210 + row * 24, 22, 20));
    }
    swatch(h, ID_CURRENT, colour, Rect::new(240, 34, 200, 90));
    let tab = controls::WS_TABSTOP;
    for (k, (id, key)) in
        [(ID_RED, "winrun.red"), (ID_GREEN, "winrun.green"), (ID_BLUE, "winrun.blue")]
            .into_iter()
            .enumerate()
    {
        let y = 136 + k as i32 * 32;
        label(tr(lang, key), Rect::new(240, y + 4, 80, 20));
        controls::add_control(
            h,
            "Edit",
            "",
            tab | 0x0080_0000 | 0x2000,
            id,
            Rect::new(326, y, 70, 26),
        );
    }
    controls::add_control(
        h,
        "Button",
        tr(lang, "winrun.add_custom"),
        tab,
        ID_ADD,
        Rect::new(240, 236, 200, 28),
    );
    controls::add_control(
        h,
        "Button",
        tr(lang, "winrun.ok"),
        tab | 0x1,
        IDOK,
        Rect::new(256, 292, 88, 28),
    );
    controls::add_control(
        h,
        "Button",
        tr(lang, "winrun.cancel"),
        tab,
        IDCANCEL,
        Rect::new(352, 292, 88, 28),
    );
    show_colour(h);
    let ok = controls::run_modal(h) == 1;
    let result = COLOUR.get().take().map(|d| (d.colour, d.custom));
    user::destroy(h);
    result.filter(|_| ok)
}

/// `CHOOSECOLOR`: lStructSize, hwndOwner (8), hInstance (16), rgbResult
/// (24), lpCustColors (32), Flags (40); the same for A and W.
extern "win64" fn ChooseColorW(p: u64) -> BOOL {
    if p == 0 {
        return FALSE;
    }
    let (owner, flags, custom_at) = (rd64(p, 8), rd32(p, 40), rd64(p, 32));
    let initial = if flags & CC_RGBINIT != 0 { rd32(p, 24) & 0xff_ffff } else { 0 };
    let mut custom = [0xffffffu32; 16];
    if custom_at != 0 {
        for (i, c) in custom.iter_mut().enumerate() {
            *c = rd32(custom_at, i as u64 * 4) & 0xff_ffff;
        }
    }
    let chosen = if user::has_display() {
        run_colour(owner, initial, custom)
    } else {
        Some((initial, custom))
    };
    super::comdlg32::set_error(0);
    match chosen {
        Some((c, custom)) => {
            wr32(p, 24, c);
            if custom_at != 0 {
                for (i, v) in custom.iter().enumerate() {
                    wr32(custom_at, i as u64 * 4, *v);
                }
            }
            println!("winrun: {} colour dialog: {}", program(), colour_text(c));
            TRUE
        }
        None => {
            println!("winrun: {} colour dialog: cancelled", program());
            FALSE
        }
    }
}

extern "win64" fn ChooseColorA(p: u64) -> BOOL {
    ChooseColorW(p)
}

// ---- ChooseFont ------------------------------------------------------------------------

/// The families, their styles (weight, label key) and the sizes offered.
const FAMILIES: [(&str, bool); 2] = [("Geist", false), ("Geist Mono", true)];
const STYLES: [(u32, &str); 3] =
    [(400, "winrun.style_regular"), (500, "winrun.style_medium"), (600, "winrun.style_semibold")];
const SIZES: [i32; 16] = [8, 9, 10, 11, 12, 14, 16, 18, 20, 22, 24, 26, 28, 36, 48, 72];

const ID_FAMILY: u64 = 0x470;
const ID_STYLE: u64 = 0x471;
const ID_SIZE: u64 = 0x472;
const ID_SAMPLE: u64 = 0x444;

/// What the font dialog has chosen so far.
#[derive(Clone)]
struct FontChoice {
    family: usize,
    weight: u32,
    italic: bool,
    underline: bool,
    strike: bool,
    /// In points.
    points: i32,
    colour: u32,
}

struct FontDlg {
    choice: FontChoice,
    sample_font: u64,
    min: i32,
    max: i32,
    fixed_only: bool,
}

static FONT: crate::comctl::Global<Option<FontDlg>> = crate::comctl::Global::new(None);

/// Pixels per point at 96 DPI: a font of `p` points is `p * 96 / 72`
/// pixels high.
fn height_of(points: i32) -> i32 {
    -(points * 96 + 36) / 72
}

fn points_of(height: i32) -> i32 {
    match height {
        0 => 10,
        h => (h.abs() * 72 + 48) / 96,
    }
}

fn logfont_of(c: &FontChoice) -> LogFont {
    let (name, fixed) = FAMILIES[c.family];
    let mut face_name = [0u16; 32];
    for (d, s) in face_name.iter_mut().zip(name.encode_utf16()) {
        *d = s;
    }
    LogFont {
        height: height_of(c.points),
        weight: c.weight,
        italic: c.italic,
        underline: c.underline,
        strike: c.strike,
        fixed,
        face_name,
    }
}

fn update_sample(h: u64) {
    let Some(d) = FONT.get().as_mut() else { return };
    let log = logfont_of(&d.choice);
    let face = gdi::match_face(log.height, log.weight, log.fixed);
    let font = gdi::add(Object::Font { face, log });
    let old = core::mem::replace(&mut d.sample_font, font);
    let sample = super::comdlg32::item(h, ID_SAMPLE);
    user::send(sample, wm::SETFONT, font, 1, true);
    user::invalidate(sample, None, true);
    if old != 0 {
        gdi::delete(old);
    }
}

fn fill_styles(h: u64, lang: Lang) {
    let list = super::comdlg32::item(h, ID_STYLE);
    user::send(list, crate::lists::LB_RESETCONTENT, 0, 0, true);
    let Some(d) = FONT.get().as_ref() else { return };
    let fixed = FAMILIES[d.choice.family].1;
    let weight = d.choice.weight;
    let styles: Vec<&(u32, &str)> = STYLES.iter().filter(|s| !fixed || s.0 == 400).collect();
    let mut sel = 0;
    for (i, (w, key)) in styles.iter().enumerate() {
        let buf = user::encode(tr(lang, key), true);
        user::send(list, crate::lists::LB_ADDSTRING, 0, buf.as_ptr() as u64, true);
        if *w <= weight {
            sel = i;
        }
    }
    user::send(list, crate::lists::LB_SETCURSEL, sel as u64, 0, true);
    let w = styles[sel].0;
    if let Some(d) = FONT.get().as_mut() {
        d.choice.weight = w;
    }
}

extern "win64" fn font_proc(h: u64, msg: u32, wparam: u64, _lparam: u64) -> i64 {
    if msg != wm::COMMAND {
        return 0;
    }
    let (id, code) = (wparam & 0xffff, (wparam >> 16) as u32);
    let sel = |id| user::send(super::comdlg32::item(h, id), crate::lists::LB_GETCURSEL, 0, 0, true);
    match (id, code) {
        (IDOK, _) => {
            controls::end_dialog(h, 1);
        }
        (IDCANCEL, _) => {
            controls::end_dialog(h, 0);
        }
        (ID_FAMILY, 1) => {
            let i = sel(ID_FAMILY);
            if let Some(d) = FONT.get().as_mut()
                && i >= 0
            {
                // With only fixed-pitch fonts the list holds Geist Mono alone.
                d.choice.family = if d.fixed_only { 1 } else { i as usize };
            }
            fill_styles(h, lang());
            update_sample(h);
        }
        (ID_STYLE, 1) => {
            let i = sel(ID_STYLE);
            if let Some(d) = FONT.get().as_mut()
                && i >= 0
            {
                let fixed = FAMILIES[d.choice.family].1;
                let styles: Vec<u32> =
                    STYLES.iter().filter(|s| !fixed || s.0 == 400).map(|s| s.0).collect();
                d.choice.weight = styles.get(i as usize).copied().unwrap_or(400);
            }
            update_sample(h);
        }
        (ID_SIZE, 1) => {
            let i = sel(ID_SIZE);
            if let Some(d) = FONT.get().as_mut()
                && i >= 0
            {
                let sizes: Vec<i32> =
                    SIZES.iter().copied().filter(|s| *s >= d.min && *s <= d.max).collect();
                d.choice.points = sizes.get(i as usize).copied().unwrap_or(10);
            }
            update_sample(h);
        }
        _ => return 0,
    }
    1
}

fn run_font(
    owner: u64,
    choice: FontChoice,
    min: i32,
    max: i32,
    fixed_only: bool,
) -> Option<FontChoice> {
    let lang = lang();
    let (cw, ch) = (480, 330);
    let h = controls::code_dialog_centred(
        owner,
        tr(lang, "winrun.font_dialog"),
        cw,
        ch,
        font_proc as *const () as u64,
    );
    if h == 0 {
        return None;
    }
    *FONT.get() = Some(FontDlg { choice: choice.clone(), sample_font: 0, min, max, fixed_only });
    let label = |text: &str, r: Rect| controls::add_control(h, "Static", text, 0, 0xffff, r);
    let tab = controls::WS_TABSTOP;
    let list_style = tab | 0x1 | 0x0080_0000 | crate::scroll::WS_VSCROLL;
    label(tr(lang, "winrun.font"), Rect::new(12, 10, 200, 20));
    let fam =
        controls::add_control(h, "ListBox", "", list_style, ID_FAMILY, Rect::new(12, 34, 200, 150));
    for (i, (name, fixed)) in FAMILIES.iter().enumerate() {
        if fixed_only && !fixed {
            continue;
        }
        let buf = user::encode(name, true);
        user::send(fam, crate::lists::LB_ADDSTRING, 0, buf.as_ptr() as u64, true);
        if i == choice.family {
            let n = user::send(fam, crate::lists::LB_GETCOUNT, 0, 0, true);
            user::send(fam, crate::lists::LB_SETCURSEL, (n - 1) as u64, 0, true);
        }
    }
    label(tr(lang, "winrun.font_style"), Rect::new(222, 10, 140, 20));
    controls::add_control(h, "ListBox", "", list_style, ID_STYLE, Rect::new(222, 34, 140, 150));
    fill_styles(h, lang);
    label(tr(lang, "winrun.font_size"), Rect::new(372, 10, 96, 20));
    let sizes =
        controls::add_control(h, "ListBox", "", list_style, ID_SIZE, Rect::new(372, 34, 96, 150));
    let mut best = 0;
    for (i, s) in SIZES.iter().filter(|s| **s >= min && **s <= max).enumerate() {
        let buf = user::encode(&format!("{s}"), true);
        user::send(sizes, crate::lists::LB_ADDSTRING, 0, buf.as_ptr() as u64, true);
        if *s <= choice.points {
            best = i;
        }
    }
    user::send(sizes, crate::lists::LB_SETCURSEL, best as u64, 0, true);
    label(tr(lang, "winrun.sample"), Rect::new(12, 196, 200, 20));
    controls::add_control(
        h,
        "Static",
        tr(lang, "winrun.sample_text"),
        0x1,
        ID_SAMPLE,
        Rect::new(12, 220, 456, 62),
    );
    controls::add_control(
        h,
        "Button",
        tr(lang, "winrun.ok"),
        tab | 0x1,
        IDOK,
        Rect::new(284, 292, 88, 28),
    );
    controls::add_control(
        h,
        "Button",
        tr(lang, "winrun.cancel"),
        tab,
        IDCANCEL,
        Rect::new(380, 292, 88, 28),
    );
    update_sample(h);
    let ok = controls::run_modal(h) == 1;
    let d = FONT.get().take();
    user::destroy(h);
    if let Some(d) = &d
        && d.sample_font != 0
    {
        gdi::delete(d.sample_font);
    }
    d.map(|d| d.choice).filter(|_| ok)
}

/// `CHOOSEFONT`: lStructSize, hwndOwner (8), hDC (16), lpLogFont (24),
/// iPointSize (32, tenths of a point), Flags (36), rgbColors (40), ...,
/// nFontType (88), nSizeMin (92), nSizeMax (96).
fn choose_font(p: u64, unicode: bool) -> BOOL {
    if p == 0 || rd64(p, 24) == 0 {
        super::comdlg32::set_error(0xffff); // CDERR_DIALOGFAILURE
        return FALSE;
    }
    let (owner, lf, flags) = (rd64(p, 8), rd64(p, 24), rd32(p, 36));
    let (min, max) = if flags & CF_LIMITSIZE != 0 {
        (rd32(p, 92) as i32, (rd32(p, 96) as i32).max(1))
    } else {
        (1, 1000)
    };
    let fixed_only = flags & CF_FIXEDPITCHONLY != 0;
    let mut choice = FontChoice {
        family: if fixed_only { 1 } else { 0 },
        weight: 400,
        italic: false,
        underline: false,
        strike: false,
        points: 10,
        colour: rd32(p, 40) & 0xff_ffff,
    };
    if flags & CF_INITTOLOGFONTSTRUCT != 0 {
        let name = user::read_text(lf + 28, unicode).to_ascii_lowercase();
        // SAFETY: the program's LOGFONT: lfPitchAndFamily.
        let pitch = unsafe { *((lf + 27) as *const u8) };
        let mono = fixed_only
            || pitch & 3 == 1
            || ["mono", "courier", "consolas", "lucida console"].iter().any(|n| name.contains(n));
        choice.family = mono as usize;
        let weight = rd32(lf, 16);
        choice.weight = match weight {
            0 => 400,
            w if w >= 600 => 600,
            w if w >= 500 => 500,
            _ => 400,
        };
        // SAFETY: inside the LOGFONT.
        unsafe {
            choice.italic = *((lf + 20) as *const u8) != 0;
            choice.underline = *((lf + 21) as *const u8) != 0;
            choice.strike = *((lf + 22) as *const u8) != 0;
        }
        choice.points = points_of(rd32(lf, 0) as i32).clamp(min, max);
    }
    if choice.family == 1 {
        choice.weight = 400;
    }
    let chosen = if user::has_display() {
        run_font(owner, choice, min, max, fixed_only)
    } else {
        Some(choice)
    };
    super::comdlg32::set_error(0);
    let Some(c) = chosen else {
        println!("winrun: {} font dialog: cancelled", program());
        return FALSE;
    };
    let log = logfont_of(&c);
    super::gdi32::put_logfont(lf, &log, unicode);
    // SAFETY: inside the LOGFONT: lfCharSet ANSI, lfOutPrecision
    // OUT_STROKE_PRECIS, lfClipPrecision, lfQuality.
    unsafe {
        *((lf + 23) as *mut u8) = 0;
        *((lf + 24) as *mut u8) = 3;
        *((lf + 25) as *mut u8) = 2;
        *((lf + 26) as *mut u8) = 1;
    }
    wr32(p, 32, (c.points * 10) as u32);
    wr32(p, 40, c.colour);
    // SCREEN_FONTTYPE, and BOLD_FONTTYPE or REGULAR_FONTTYPE.
    wr16(p, 88, 0x2000 | if c.weight >= 600 { 0x100 } else { 0x400 });
    println!(
        "winrun: {} font dialog: {} {} {}pt",
        program(),
        FAMILIES[c.family].0,
        STYLES.iter().find(|s| s.0 == c.weight).map_or("", |s| &s.1[13..]),
        c.points
    );
    TRUE
}

extern "win64" fn ChooseFontW(p: u64) -> BOOL {
    choose_font(p, true)
}

extern "win64" fn ChooseFontA(p: u64) -> BOOL {
    choose_font(p, false)
}

// ---- Printing ----------------------------------------------------------------------

fn no_printer(what: &str) {
    println!("winrun: {} {what}: no printer", program());
    super::comdlg32::set_error(PDERR_NODEFAULTPRN);
}

extern "win64" fn PrintDlgW(_p: u64) -> BOOL {
    no_printer("print dialog");
    FALSE
}

extern "win64" fn PrintDlgA(p: u64) -> BOOL {
    PrintDlgW(p)
}

/// `PrintDlgEx` reports failures as an HRESULT; E_FAIL with the error
/// in `CommDlgExtendedError`.
extern "win64" fn PrintDlgExW(_p: u64) -> u32 {
    no_printer("print dialog");
    0x8000_4005
}

extern "win64" fn PrintDlgExA(p: u64) -> u32 {
    PrintDlgExW(p)
}

extern "win64" fn PageSetupDlgW(_p: u64) -> BOOL {
    no_printer("page setup dialog");
    FALSE
}

extern "win64" fn PageSetupDlgA(p: u64) -> BOOL {
    PageSetupDlgW(p)
}
