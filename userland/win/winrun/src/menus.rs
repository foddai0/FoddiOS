//! Menus: menu bars, drop-down and pop-up menus, and keyboard
//! accelerators, from Microsoft's public documentation of menus and
//! `MENUTEMPLATE`/`ACCELTABLEENTRY` resources.
//!
//! A window's menu bar is part of its non-client area: winrun draws it at
//! the top of the window's pixels, below the title bar the display server
//! draws. An open menu is drawn over the window's own pixels (FoddiOS
//! surfaces know nothing of each other's position, so a menu cannot yet
//! extend past its window) and takes the mouse and the keyboard until it
//! closes; what was under it is painted again by the program.

use crate::gdi::{self, Target};
use crate::user::{self, wm};
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use foddi_gfx::Rect;

pub const MF_GRAYED: u32 = 0x1;
pub const MF_DISABLED: u32 = 0x2;
pub const MF_CHECKED: u32 = 0x8;
pub const MF_POPUP: u32 = 0x10;
pub const MF_SEPARATOR: u32 = 0x800;
pub const MF_BYPOSITION: u32 = 0x400;
const WM_INITMENUPOPUP: u32 = 0x0117;

/// Height of a menu bar and of a menu item, in pixels.
pub const BAR_HEIGHT: i32 = 22;
const ITEM_HEIGHT: i32 = 24;
const SEPARATOR_HEIGHT: i32 = 9;

#[derive(Clone)]
pub struct Item {
    pub flags: u32,
    /// Command id, or the submenu for `MF_POPUP`.
    pub id: u64,
    pub text: String,
    /// `dwItemData` of `MENUITEMINFO`.
    pub data: u64,
}

pub struct Menu {
    pub items: Vec<Item>,
}

/// An open menu: the window, the menu shown, where, the item under the
/// pointer, and (for a menu of the bar) which bar item opened it.
struct Open {
    hwnd: u64,
    menu: u64,
    rect: Rect,
    hot: Option<usize>,
    bar_item: Option<usize>,
    /// Post the command to the window (else only return it).
    post: bool,
}

struct State {
    menus: Vec<Option<Menu>>,
    accels: Vec<Option<Vec<(u16, u16, u16)>>>,
    open: Option<Open>,
    /// What the last menu closed with: the command chosen, if any.
    closed_with: Option<u64>,
}

struct Global(UnsafeCell<State>);

// SAFETY: only touched while holding the winrun lock.
unsafe impl Sync for Global {}

static STATE: Global = Global(UnsafeCell::new(State {
    menus: Vec::new(),
    accels: Vec::new(),
    open: None,
    closed_with: None,
}));

fn state() -> &'static mut State {
    // SAFETY: see `Global`; no caller keeps the reference across a call
    // into the program.
    unsafe { &mut *STATE.0.get() }
}

const MENU_BASE: u64 = 0x0008_0000;
const ACCEL_BASE: u64 = 0x0009_0000;

pub fn create() -> u64 {
    let s = state();
    let i = s.menus.iter().position(Option::is_none).unwrap_or_else(|| {
        s.menus.push(None);
        s.menus.len() - 1
    });
    s.menus[i] = Some(Menu { items: Vec::new() });
    MENU_BASE + i as u64 * 4
}

pub fn get(h: u64) -> Option<&'static mut Menu> {
    let off = (h & 0xffff_ffff).checked_sub(MENU_BASE)?;
    if off % 4 != 0 {
        return None;
    }
    state().menus.get_mut((off / 4) as usize)?.as_mut()
}

pub fn is_menu(h: u64) -> bool {
    get(h).is_some()
}

/// `DestroyMenu`: with its submenus.
pub fn destroy(h: u64) -> bool {
    let Some(m) = get(h) else { return false };
    let subs: Vec<u64> = m.items.iter().filter(|i| i.flags & MF_POPUP != 0).map(|i| i.id).collect();
    for s in subs {
        destroy(s);
    }
    let i = ((h & 0xffff_ffff) - MENU_BASE) as usize / 4;
    state().menus[i] = None;
    true
}

/// The item `item` names: a position (`by_position`) or a command id,
/// searched in submenus too. Returns the menu holding it and its index.
pub fn find(menu: u64, item: u32, by_position: bool) -> Option<(u64, usize)> {
    let m = get(menu)?;
    if by_position {
        return ((item as usize) < m.items.len()).then_some((menu, item as usize));
    }
    if let Some(i) = m.items.iter().position(|x| x.flags & MF_POPUP == 0 && x.id == item as u64) {
        return Some((menu, i));
    }
    let subs: Vec<u64> = m.items.iter().filter(|x| x.flags & MF_POPUP != 0).map(|x| x.id).collect();
    subs.into_iter().find_map(|s| find(s, item, false))
}

// ---- Menu resources ----------------------------------------------------------

/// `LoadMenuIndirect`: a `MENUTEMPLATE` (version 0) or `MENUEX_TEMPLATE`
/// (version 1).
pub fn load(template: u64) -> u64 {
    let rd16 = |a: u64| {
        // SAFETY: inside the program's menu template.
        unsafe { (a as *const u16).read_unaligned() }
    };
    let rd32 = |a: u64| {
        // SAFETY: as above.
        unsafe { (a as *const u32).read_unaligned() }
    };
    let read_str = |at: &mut u64| {
        let mut units = Vec::new();
        loop {
            let c = rd16(*at);
            *at += 2;
            if c == 0 {
                break;
            }
            units.push(c);
        }
        crate::api::utf16_to_string(&units)
    };
    let version = rd16(template);
    let offset = rd16(template + 2) as u64;
    let mut at = template + 4 + offset;
    if version == 1 {
        // MENUEX: items of (type, state, id, flags WORD, text), DWORD
        // aligned; popups carry a help id before their items.
        fn parse_ex(
            at: &mut u64,
            rd16: &dyn Fn(u64) -> u16,
            rd32: &dyn Fn(u64) -> u32,
            read_str: &dyn Fn(&mut u64) -> String,
        ) -> u64 {
            let menu = create();
            loop {
                let kind = rd32(*at);
                let st = rd32(*at + 4);
                let id = rd32(*at + 8);
                let res = rd16(*at + 12);
                *at += 14;
                let text = read_str(at);
                *at = at.div_ceil(4) * 4;
                let mut flags = st & (MF_GRAYED | MF_DISABLED | MF_CHECKED);
                if kind & MF_SEPARATOR != 0 {
                    flags |= MF_SEPARATOR;
                }
                let mut item_id = id as u64;
                if res & 1 != 0 {
                    *at += 4; // dwHelpId
                    item_id = parse_ex(at, rd16, rd32, read_str);
                    flags |= MF_POPUP;
                }
                if let Some(m) = get(menu) {
                    m.items.push(Item { flags, id: item_id, text, data: 0 });
                }
                if res & 0x80 != 0 {
                    return menu;
                }
            }
        }
        at = template + 4 + offset;
        return parse_ex(&mut at, &rd16, &rd32, &read_str);
    }
    fn parse(
        at: &mut u64,
        rd16: &dyn Fn(u64) -> u16,
        read_str: &dyn Fn(&mut u64) -> String,
    ) -> u64 {
        let menu = create();
        loop {
            let option = rd16(*at) as u32;
            *at += 2;
            let mut id = 0;
            if option & MF_POPUP == 0 {
                id = rd16(*at) as u64;
                *at += 2;
            }
            let text = read_str(at);
            let mut flags = option & (MF_GRAYED | MF_DISABLED | MF_CHECKED | MF_POPUP);
            if option & MF_POPUP == 0 && id == 0 && text.is_empty() {
                flags |= MF_SEPARATOR;
            }
            if option & MF_POPUP != 0 {
                id = parse(at, rd16, read_str);
            }
            if let Some(m) = get(menu) {
                m.items.push(Item { flags, id, text, data: 0 });
            }
            // MF_END
            if option & 0x80 != 0 {
                return menu;
            }
        }
    }
    parse(&mut at, &rd16, &read_str)
}

// ---- Accelerators ------------------------------------------------------------

/// An accelerator table from `ACCELTABLEENTRY` records (8 bytes each; the
/// last has bit 0x80 in its flags) or from the program's `ACCEL` array.
pub fn load_accelerators(entries: &[(u16, u16, u16)]) -> u64 {
    let s = state();
    s.accels.push(Some(entries.to_vec()));
    ACCEL_BASE + (s.accels.len() as u64 - 1) * 4
}

pub fn accelerators(h: u64) -> Option<&'static Vec<(u16, u16, u16)>> {
    let i = ((h & 0xffff_ffff).checked_sub(ACCEL_BASE)? / 4) as usize;
    state().accels.get(i)?.as_ref()
}

pub fn destroy_accelerators(h: u64) -> bool {
    let Some(i) = (h & 0xffff_ffff).checked_sub(ACCEL_BASE).map(|o| (o / 4) as usize) else {
        return false;
    };
    state().accels.get_mut(i).and_then(Option::take).is_some()
}

const FVIRTKEY: u16 = 0x1;
const FSHIFT: u16 = 0x4;
const FCONTROL: u16 = 0x8;
const FALT: u16 = 0x10;

/// `TranslateAccelerator`: a key that matches an entry becomes
/// `WM_COMMAND` (high word 1) sent to `hwnd`.
pub fn translate(hwnd: u64, table: u64, m: &user::Msg) -> bool {
    let Some(entries) = accelerators(table) else { return false };
    let shift = user::key_down(user::vk::SHIFT);
    let ctrl = user::key_down(user::vk::CONTROL);
    let hit = entries.iter().find(|&&(flags, key, _)| {
        if flags & FVIRTKEY != 0 {
            m.message == wm::KEYDOWN
                && m.wparam as u16 == key
                && (flags & FSHIFT != 0) == shift
                && (flags & FCONTROL != 0) == ctrl
                && flags & FALT == 0
        } else {
            m.message == wm::CHAR && m.wparam as u16 == key
        }
    });
    let Some(&(_, _, cmd)) = hit else { return false };
    let unicode = user::window(hwnd).is_some_and(|w| w.unicode);
    user::send(hwnd, wm::COMMAND, 1 << 16 | cmd as u64, 0, unicode);
    true
}

// ---- Drawing -----------------------------------------------------------------

const BAR_BG: u32 = 0xffffff;
const MENU_BG: u32 = 0xf2f2f2;
const MENU_BORDER: u32 = 0xcccccc;
const HOT_BG: u32 = 0x91c9f7;
const BAR_HOT_BG: u32 = 0xcce8ff;
const TEXT: u32 = 0x000000;
const GRAY_TEXT: u32 = 0x6d6d6d;

/// A DC over the whole of a top-level window's pixels (menu bar
/// included), with the menu font.
fn whole_dc(hwnd: u64) -> u64 {
    let dc = gdi::new_dc(Target::Window { hwnd, whole: true });
    if let Some(d) = gdi::dc(dc) {
        d.font = gdi::stock(gdi::DEFAULT_GUI_FONT);
        d.bk_mode = 1;
    }
    dc
}

fn label(text: &str) -> (String, String) {
    let (main, shortcut) = text.split_once('\t').unwrap_or((text, ""));
    let mut out = String::new();
    let mut chars = main.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '&' {
            if chars.peek() == Some(&'&') {
                chars.next();
                out.push('&');
            }
            continue;
        }
        out.push(c);
    }
    (out, shortcut.into())
}

/// The bar items' rectangles (window pixels).
fn bar_items(hwnd: u64) -> Vec<Rect> {
    let Some(menu) = user::window(hwnd).map(|w| w.id) else { return Vec::new() };
    let Some(m) = get(menu) else { return Vec::new() };
    let face = gdi::DEFAULT_FACE;
    let mut x = 2;
    m.items
        .iter()
        .map(|it| {
            let w = gdi::text_width(face, &label(&it.text).0) + 16;
            let r = Rect::new(x, 0, w, BAR_HEIGHT);
            x += w;
            r
        })
        .collect()
}

/// Draws the menu bar of `hwnd`.
pub fn draw_bar(hwnd: u64) {
    let Some(w) = user::window(hwnd) else { return };
    if w.parent != 0 || !is_menu(w.id) {
        return;
    }
    let width = w.rect.w;
    let menu = w.id;
    let hot = state().open.as_ref().filter(|o| o.hwnd == hwnd).and_then(|o| o.bar_item);
    let dc = whole_dc(hwnd);
    let rects = bar_items(hwnd);
    if let (Some(d), Some(m)) = (gdi::dc(dc), get(menu)) {
        d.fill_rect(0, 0, width, BAR_HEIGHT, BAR_BG);
        d.fill_rect(0, BAR_HEIGHT - 1, width, BAR_HEIGHT, 0xf0f0f0);
        let lh = gdi::face(d.face()).line_height;
        for (i, (it, r)) in m.items.iter().zip(&rects).enumerate() {
            if hot == Some(i) {
                d.fill_rect(r.x, r.y, r.right(), r.bottom() - 1, BAR_HOT_BG);
            }
            let grayed = it.flags & (MF_GRAYED | MF_DISABLED) != 0;
            d.text_colour = gdi::colorref(if grayed { GRAY_TEXT } else { TEXT });
            d.text_out(r.x + 8, (BAR_HEIGHT - lh) / 2, &label(&it.text).0, None);
        }
    }
    gdi::delete(dc);
}

/// The items' rectangles of an open menu at `rect`.
fn item_rects(menu: u64, rect: Rect) -> Vec<Rect> {
    let Some(m) = get(menu) else { return Vec::new() };
    let mut y = rect.y + 3;
    m.items
        .iter()
        .map(|it| {
            let h = if it.flags & MF_SEPARATOR != 0 { SEPARATOR_HEIGHT } else { ITEM_HEIGHT };
            let r = Rect::new(rect.x + 3, y, rect.w - 6, h);
            y += h;
            r
        })
        .collect()
}

/// The size an open menu needs.
fn menu_size(menu: u64) -> (i32, i32) {
    let Some(m) = get(menu) else { return (0, 0) };
    let face = gdi::DEFAULT_FACE;
    let mut w = 120;
    let mut h = 6;
    for it in &m.items {
        let (text, shortcut) = label(&it.text);
        let need = 32
            + gdi::text_width(face, &text)
            + if shortcut.is_empty() { 0 } else { 32 + gdi::text_width(face, &shortcut) }
            + 16;
        w = w.max(need);
        h += if it.flags & MF_SEPARATOR != 0 { SEPARATOR_HEIGHT } else { ITEM_HEIGHT };
    }
    (w, h)
}

fn draw_open() {
    let Some(o) = state().open.as_ref() else { return };
    let (hwnd, menu, rect, hot) = (o.hwnd, o.menu, o.rect, o.hot);
    let dc = whole_dc(hwnd);
    let rects = item_rects(menu, rect);
    if let (Some(d), Some(m)) = (gdi::dc(dc), get(menu)) {
        d.fill_rect(rect.x, rect.y, rect.right(), rect.bottom(), MENU_BORDER);
        d.fill_rect(rect.x + 1, rect.y + 1, rect.right() - 1, rect.bottom() - 1, MENU_BG);
        let lh = gdi::face(d.face()).line_height;
        for (i, (it, r)) in m.items.iter().zip(&rects).enumerate() {
            if it.flags & MF_SEPARATOR != 0 {
                d.fill_rect(r.x + 28, r.y + 4, r.right() - 4, r.y + 5, 0xd7d7d7);
                continue;
            }
            let grayed = it.flags & (MF_GRAYED | MF_DISABLED) != 0;
            if hot == Some(i) && !grayed {
                d.fill_rect(r.x, r.y, r.right(), r.bottom(), HOT_BG);
            }
            let (text, shortcut) = label(&it.text);
            d.text_colour = gdi::colorref(if grayed { GRAY_TEXT } else { TEXT });
            let ty = r.y + (ITEM_HEIGHT - lh) / 2;
            d.text_out(r.x + 28, ty, &text, None);
            if !shortcut.is_empty() {
                let sw = gdi::text_width(d.face(), &shortcut);
                d.text_out(r.right() - 16 - sw, ty, &shortcut, None);
            }
            if it.flags & MF_CHECKED != 0 {
                // A check mark.
                let (cx, cy) = (r.x + 9, r.y + ITEM_HEIGHT / 2);
                for k in 0..3 {
                    d.fill_rect(cx + k, cy - 1 + k, cx + k + 1, cy + 1 + k, TEXT);
                }
                for k in 0..6 {
                    d.fill_rect(cx + 3 + k, cy + 1 - k, cx + 4 + k, cy + 3 - k, TEXT);
                }
            }
            if it.flags & MF_POPUP != 0 {
                d.text_out(r.right() - 14, ty, ">", None);
            }
        }
    }
    gdi::delete(dc);
}

/// Closes the open menu: the program repaints what it covered.
fn close() -> Option<Open> {
    let o = state().open.take()?;
    let hwnd = o.hwnd;
    let mh = menu_height(hwnd);
    let r = o.rect;
    // Client coordinates of the covered part.
    user::invalidate(hwnd, Some(Rect::new(r.x, r.y - mh, r.w, r.h)), true);
    draw_bar(hwnd);
    user::damage(hwnd, Rect::new(0, 0, r.right().max(400), BAR_HEIGHT));
    Some(o)
}

pub fn menu_height(hwnd: u64) -> i32 {
    user::window(hwnd).map_or(0, |w| if w.parent == 0 && is_menu(w.id) { BAR_HEIGHT } else { 0 })
}

/// Opens `menu` at (x, y) of `hwnd`'s window pixels, kept inside them.
fn open(hwnd: u64, menu: u64, x: i32, y: i32, bar_item: Option<usize>, post: bool) {
    close();
    let unicode = user::window(hwnd).is_some_and(|w| w.unicode);
    user::send(hwnd, WM_INITMENUPOPUP, menu, 0, unicode);
    let (w, h) = menu_size(menu);
    let (bw, bh) = user::window(hwnd)
        .and_then(|win| win.top.as_ref().map(|t| (t.width, t.height)))
        .unwrap_or((w, h));
    let x = x.min(bw - w).max(0);
    let y = if y + h > bh { (bh - h).max(0) } else { y };
    state().open =
        Some(Open { hwnd, menu, rect: Rect::new(x, y, w, h), hot: None, bar_item, post });
    draw_bar(hwnd);
    draw_open();
    user::damage(hwnd, Rect::new(0, 0, bw, bh));
}

/// Whether a menu of `hwnd` is open.
pub fn is_open(hwnd: u64) -> bool {
    state().open.as_ref().is_some_and(|o| o.hwnd == hwnd)
}

/// Chooses item `i` of the open menu: a submenu opens, a command closes
/// the menu and is posted as `WM_COMMAND`.
fn choose(i: usize) {
    let Some(o) = state().open.as_ref() else { return };
    let (hwnd, menu, rect, post) = (o.hwnd, o.menu, o.rect, o.post);
    let Some(it) = get(menu).and_then(|m| m.items.get(i).cloned()) else { return };
    if it.flags & (MF_SEPARATOR | MF_GRAYED | MF_DISABLED) != 0 {
        return;
    }
    if it.flags & MF_POPUP != 0 {
        let rects = item_rects(menu, rect);
        let r = rects[i];
        open(hwnd, it.id, r.right(), r.y - 3, None, post);
        return;
    }
    let o = close();
    state().closed_with = Some(it.id);
    if post && o.is_some() {
        user::post(hwnd, wm::COMMAND, it.id & 0xffff, 0);
    }
}

/// Mouse input for `hwnd` while a menu is open or on its menu bar, in
/// window pixels. Returns whether the menu took it.
pub fn mouse(hwnd: u64, kind: u32, x: i32, y: i32) -> bool {
    use libfoddi::display::EventKind;
    let on_bar = y < menu_height(hwnd) && y >= 0;
    let open_here = is_open(hwnd);
    if !open_here && !on_bar {
        return false;
    }
    let bar_hit = || bar_items(hwnd).iter().position(|r| r.contains(x, y));
    if kind == EventKind::ButtonDown as u32 {
        if on_bar {
            let current = state().open.as_ref().and_then(|o| o.bar_item);
            match bar_hit() {
                Some(i) if current == Some(i) => {
                    close();
                }
                Some(i) => open_bar_item(hwnd, i),
                None => {
                    close();
                }
            }
            return true;
        }
        let Some(o) = state().open.as_ref() else { return true };
        if !o.rect.contains(x, y) {
            close();
            return true;
        }
        return true;
    }
    if kind == EventKind::ButtonUp as u32 {
        let Some(o) = state().open.as_ref() else { return on_bar };
        if o.rect.contains(x, y)
            && let Some(i) = item_rects(o.menu, o.rect).iter().position(|r| r.contains(x, y))
        {
            choose(i);
        }
        return true;
    }
    if kind == EventKind::MouseMove as u32 {
        let Some(o) = state().open.as_ref() else { return on_bar };
        let hot = if o.rect.contains(x, y) {
            item_rects(o.menu, o.rect).iter().position(|r| r.contains(x, y))
        } else {
            None
        };
        let bar_item = o.bar_item;
        if on_bar && bar_item.is_some() {
            if let Some(i) = bar_hit()
                && Some(i) != bar_item
            {
                open_bar_item(hwnd, i);
            }
            return true;
        }
        if let Some(o) = state().open.as_mut()
            && o.hot != hot
        {
            o.hot = hot;
            draw_open();
            let r = o.rect;
            user::damage(hwnd, r);
        }
        return true;
    }
    true
}

fn open_bar_item(hwnd: u64, i: usize) {
    let Some(menu) = user::window(hwnd).map(|w| w.id) else { return };
    let Some(it) = get(menu).and_then(|m| m.items.get(i).cloned()) else { return };
    let r = bar_items(hwnd)[i];
    if it.flags & MF_POPUP != 0 && it.flags & (MF_GRAYED | MF_DISABLED) == 0 {
        open(hwnd, it.id, r.x, BAR_HEIGHT, Some(i), true);
    } else if it.flags & (MF_GRAYED | MF_DISABLED) == 0 {
        close();
        user::post(hwnd, wm::COMMAND, it.id & 0xffff, 0);
    }
}

/// Keys while a menu is open: arrows move, Enter chooses, Escape closes.
pub fn key(hwnd: u64, vk: u32) -> bool {
    use user::vk;
    let Some(o) = state().open.as_ref().filter(|o| o.hwnd == hwnd) else { return false };
    let (menu, hot, bar_item) = (o.menu, o.hot, o.bar_item);
    let count = get(menu).map_or(0, |m| m.items.len());
    let usable = |i: usize| {
        get(menu).is_some_and(|m| m.items[i].flags & (MF_SEPARATOR | MF_GRAYED | MF_DISABLED) == 0)
    };
    let step = |dir: isize| -> Option<usize> {
        let mut i = hot.map_or(if dir > 0 { count - 1 } else { 0 }, |h| h) as isize;
        for _ in 0..count {
            i = (i + dir).rem_euclid(count as isize);
            if usable(i as usize) {
                return Some(i as usize);
            }
        }
        None
    };
    match vk {
        vk::ESCAPE => {
            close();
        }
        vk::DOWN | vk::UP if count > 0 => {
            let n = step(if vk == vk::DOWN { 1 } else { -1 });
            if let Some(o) = state().open.as_mut() {
                o.hot = n;
            }
            draw_open();
            if let Some(o) = state().open.as_ref() {
                user::damage(hwnd, o.rect);
            }
        }
        vk::RETURN => {
            if let Some(i) = hot {
                choose(i);
            }
        }
        vk::LEFT | vk::RIGHT if bar_item.is_some() => {
            let n = bar_items(hwnd).len();
            if n > 0 {
                let i = bar_item.unwrap_or(0) as isize + if vk == vk::RIGHT { 1 } else { -1 };
                open_bar_item(hwnd, i.rem_euclid(n as isize) as usize);
            }
        }
        _ => {}
    }
    true
}

/// `TrackPopupMenu`: shows `menu` at client point (x, y) of `hwnd` and
/// waits until it closes. Returns the command chosen (0 for none); unless
/// `return_cmd`, the command is also posted as `WM_COMMAND`.
pub fn track(hwnd: u64, menu: u64, x: i32, y: i32, return_cmd: bool) -> u64 {
    if !is_menu(menu) || !user::is_window(hwnd) {
        return 0;
    }
    let top = user::top_of(hwnd).unwrap_or(hwnd);
    let (ox, oy) = user::client_origin(hwnd).unwrap_or((0, 0));
    state().closed_with = None;
    open(top, menu, x + ox, y + oy, None, !return_cmd);
    while state().open.is_some() {
        let filter = user::Filter { hwnd: 0, min: 0, max: 0 };
        let Some(m) = user::get_message(filter, true, true) else { continue };
        if m.message == wm::QUIT {
            user::post_quit(m.wparam);
            close();
            return 0;
        }
        user::translate(&m);
        user::dispatch(&m, true);
    }
    state().closed_with.take().unwrap_or(0)
}

/// Draws the open menu again, over what the program drew.
pub fn redraw() {
    draw_open();
}
