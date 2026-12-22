//! Keyboard layouts and keys for programs (user32): the layout in use,
//! translating virtual keys to characters and back, scan codes, the key
//! state and keys a program types itself (`SendInput`, `keybd_event`),
//! written from Microsoft's public documentation of these functions
//! (day 39 of the Windows plan, ADR-0096).
//!
//! FoddiOS has two layouts, US and Italian (`foddi_keymap`). Each virtual
//! key is a key position (a HID usage), and the layout's own table gives
//! its characters, so `ToUnicode` answers what the keyboard would type.
//! The virtual keys of the punctuation and accented keys are those of
//! Windows' layouts of the same names: on the Italian layout the key of
//! "è" is `VK_OEM_1`, as on Windows.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::exports;
use crate::user;
use foddi_keymap::{Layout, mods, set1_usage, translate};

type BOOL = i32;
const TRUE: BOOL = 1;
const FALSE: BOOL = 0;

exports! {
    ActivateKeyboardLayout, GetKeyboardLayout, GetKeyboardLayoutList, GetKeyboardLayoutNameA,
    GetKeyboardLayoutNameW, GetKeyboardState, LoadKeyboardLayoutA, LoadKeyboardLayoutW,
    MapVirtualKeyA, MapVirtualKeyExA, MapVirtualKeyExW, MapVirtualKeyW, SendInput, SetKeyboardState,
    ToAscii, ToAsciiEx, ToUnicode, ToUnicodeEx, VkKeyScanA, VkKeyScanExA, VkKeyScanExW, VkKeyScanW,
    keybd_event,
}

const HKL_US: u64 = 0x0409_0409;
const HKL_IT: u64 = 0x0410_0410;

const VK_BACK: u32 = 0x08;
const VK_TAB: u32 = 0x09;
const VK_RETURN: u32 = 0x0d;
const VK_SHIFT: u32 = 0x10;
const VK_CONTROL: u32 = 0x11;
const VK_MENU: u32 = 0x12;
const VK_CAPITAL: u32 = 0x14;
const VK_ESCAPE: u32 = 0x1b;
const VK_SPACE: u32 = 0x20;
const VK_PACKET: u32 = 0xe7;
const VK_RMENU: u32 = 0xa5;

fn hkl(l: Layout) -> u64 {
    match l {
        Layout::It => HKL_IT,
        Layout::Us => HKL_US,
    }
}

fn layout_of(h: u64) -> Layout {
    match h & 0xffff {
        0 => user::keyboard_layout(),
        0x0410 => Layout::It,
        _ => Layout::Us,
    }
}

/// The punctuation keys: (virtual key, key position) for each layout.
/// The positions are HID usages of the US key caps: - = [ ] \ ; ' ` , . /
/// and the key between left Shift and Z.
const US_KEYS: [(u32, u8); 12] = [
    (0xbd, 45),
    (0xbb, 46),
    (0xdb, 47),
    (0xdd, 48),
    (0xdc, 49),
    (0xba, 51),
    (0xde, 52),
    (0xc0, 53),
    (0xbc, 54),
    (0xbe, 55),
    (0xbf, 56),
    (0xe2, 100),
];

/// The Italian layout: ' ì è + ù ò à \ , . - <.
const IT_KEYS: [(u32, u8); 12] = [
    (0xdb, 45),
    (0xdd, 46),
    (0xba, 47),
    (0xbb, 48),
    (0xbf, 49),
    (0xc0, 51),
    (0xde, 52),
    (0xdc, 53),
    (0xbc, 54),
    (0xbe, 55),
    (0xbd, 56),
    (0xe2, 100),
];

/// The key position of virtual key `vk` in layout `l`.
fn usage(l: Layout, vk: u32) -> Option<u8> {
    match vk {
        0x41..=0x5a => Some((vk - 0x41) as u8 + 4),
        0x31..=0x39 => Some((vk - 0x31) as u8 + 30),
        0x30 => Some(39),
        VK_RETURN => Some(40),
        VK_ESCAPE => Some(41),
        VK_BACK => Some(42),
        VK_TAB => Some(43),
        VK_SPACE => Some(44),
        _ => {
            let table = if l == Layout::It { &IT_KEYS } else { &US_KEYS };
            table.iter().find(|(v, _)| *v == vk).map(|&(_, u)| u)
        }
    }
}

/// The virtual key at key position `u`.
fn vk_of(l: Layout, u: u8) -> Option<u32> {
    (0x08..=0xfe).find(|&vk| usage(l, vk) == Some(u))
}

/// The scan code (set 1) of key position `u`.
fn scan_of(u: u8) -> Option<u32> {
    (1..0x80u8).find(|&sc| set1_usage(sc, false) == Some(u)).map(|sc| sc as u32)
}

/// The character `vk` types with the modifiers of `keys` (a key state).
fn character(l: Layout, vk: u32, keys: &[u8; 256]) -> Option<char> {
    let down = |k: u32| keys[k as usize] & 0x80 != 0;
    let ctrl = down(VK_CONTROL);
    let alt = down(VK_MENU);
    let altgr = down(VK_RMENU) || (ctrl && alt);
    let mut m = 0;
    if down(VK_SHIFT) {
        m |= mods::SHIFT;
    }
    if keys[VK_CAPITAL as usize] & 1 != 0 {
        m |= mods::CAPS;
    }
    if altgr {
        m |= mods::ALTGR;
    }
    match vk {
        VK_RETURN => return Some('\r'),
        VK_BACK => return Some('\u{8}'),
        VK_TAB => return Some('\t'),
        VK_ESCAPE => return Some('\u{1b}'),
        _ => {}
    }
    if ctrl && !altgr {
        // Ctrl with a letter types its control character.
        return (0x41..=0x5a).contains(&vk).then(|| char::from((vk - 0x40) as u8));
    }
    let code = translate(l, usage(l, vk)?, m)?;
    char::from_u32(code).filter(|c| !c.is_control() || *c == ' ')
}

fn keys_at(p: *const u8) -> Option<[u8; 256]> {
    // SAFETY: a key state of 256 bytes, as documented.
    (!p.is_null()).then(|| unsafe { p.cast::<[u8; 256]>().read_unaligned() })
}

extern "win64" fn GetKeyboardLayout(_thread: u32) -> u64 {
    hkl(user::keyboard_layout())
}

extern "win64" fn GetKeyboardLayoutList(n: i32, list: *mut u64) -> i32 {
    let all = [
        hkl(user::keyboard_layout()),
        if user::keyboard_layout() == Layout::It { HKL_US } else { HKL_IT },
    ];
    if n == 0 || list.is_null() {
        return all.len() as i32;
    }
    let k = (n as usize).min(all.len());
    for (i, h) in all.iter().take(k).enumerate() {
        // SAFETY: room for `n` handles.
        unsafe { list.add(i).write_unaligned(*h) };
    }
    k as i32
}

fn layout_name(l: Layout) -> &'static str {
    match l {
        Layout::It => "00000410",
        Layout::Us => "00000409",
    }
}

extern "win64" fn GetKeyboardLayoutNameW(out: *mut u16) -> BOOL {
    if out.is_null() {
        return FALSE;
    }
    for (i, u) in layout_name(user::keyboard_layout()).encode_utf16().chain(Some(0)).enumerate() {
        // SAFETY: KL_NAMELENGTH (9) characters, as documented.
        unsafe { out.add(i).write_unaligned(u) };
    }
    TRUE
}

extern "win64" fn GetKeyboardLayoutNameA(out: *mut u8) -> BOOL {
    if out.is_null() {
        return FALSE;
    }
    for (i, b) in layout_name(user::keyboard_layout()).bytes().chain(Some(0)).enumerate() {
        // SAFETY: as above.
        unsafe { out.add(i).write(b) };
    }
    TRUE
}

fn load(name: &str) -> u64 {
    match u32::from_str_radix(name, 16).map(|v| v & 0xffff) {
        Ok(0x0410) => HKL_IT,
        Ok(0x0409) => HKL_US,
        _ => 0,
    }
}

extern "win64" fn LoadKeyboardLayoutW(name: *const u16, _flags: u32) -> u64 {
    super::com::wide_arg(name).map_or(0, |n| load(&n))
}

extern "win64" fn LoadKeyboardLayoutA(name: *const u8, _flags: u32) -> u64 {
    if name.is_null() {
        return 0;
    }
    // SAFETY: a NUL-terminated name.
    let s = unsafe { core::ffi::CStr::from_ptr(name.cast()) };
    s.to_str().map_or(0, load)
}

/// The layout is the user's choice (the taskbar's switch): a program
/// cannot change it. Activating the layout in use succeeds.
extern "win64" fn ActivateKeyboardLayout(h: u64, _flags: u32) -> u64 {
    let now = hkl(user::keyboard_layout());
    if h == 1 || h == 0 || h == now { now } else { 0 }
}

extern "win64" fn GetKeyboardState(out: *mut u8) -> BOOL {
    if out.is_null() {
        return FALSE;
    }
    // SAFETY: room for 256 bytes, as documented.
    unsafe { out.cast::<[u8; 256]>().write_unaligned(user::keyboard_state()) };
    TRUE
}

extern "win64" fn SetKeyboardState(keys: *const u8) -> BOOL {
    match keys_at(keys) {
        Some(k) => {
            user::set_keyboard_state(&k);
            TRUE
        }
        None => FALSE,
    }
}

extern "win64" fn ToUnicodeEx(
    vk: u32,
    scan: u32,
    keys: *const u8,
    out: *mut u16,
    n: i32,
    _flags: u32,
    h: u64,
) -> i32 {
    let Some(keys) = keys_at(keys) else { return 0 };
    if scan & 0x8000 != 0 || out.is_null() || n <= 0 {
        return 0;
    }
    match character(layout_of(h), vk, &keys) {
        Some(c) => {
            let mut buf = [0u16; 2];
            let units = c.encode_utf16(&mut buf);
            let k = units.len().min(n as usize);
            for (i, u) in units.iter().take(k).enumerate() {
                // SAFETY: room for `n` units.
                unsafe { out.add(i).write_unaligned(*u) };
            }
            if (k as i32) < n {
                // SAFETY: as above.
                unsafe { out.add(k).write_unaligned(0) };
            }
            k as i32
        }
        None => 0,
    }
}

extern "win64" fn ToUnicode(
    vk: u32,
    scan: u32,
    keys: *const u8,
    out: *mut u16,
    n: i32,
    flags: u32,
) -> i32 {
    ToUnicodeEx(vk, scan, keys, out, n, flags, 0)
}

extern "win64" fn ToAsciiEx(
    vk: u32,
    scan: u32,
    keys: *const u8,
    out: *mut u16,
    _flags: u32,
    h: u64,
) -> i32 {
    let Some(k) = keys_at(keys) else { return 0 };
    if scan & 0x8000 != 0 || out.is_null() {
        return 0;
    }
    // The ANSI code page is 1252: Latin-1 characters keep their values.
    match character(layout_of(h), vk, &k).filter(|c| (*c as u32) < 0x100) {
        Some(c) => {
            // SAFETY: the WORD the program passed.
            unsafe { out.write_unaligned(c as u16) };
            1
        }
        None => 0,
    }
}

extern "win64" fn ToAscii(vk: u32, scan: u32, keys: *const u8, out: *mut u16, flags: u32) -> i32 {
    ToAsciiEx(vk, scan, keys, out, flags, 0)
}

/// `VkKeyScanEx`: the virtual key in the low byte, the shift state
/// (1 Shift, 2 Ctrl, 4 Alt) in the high byte, or -1.
fn key_scan(c: char, l: Layout) -> i16 {
    let none = [0u8; 256];
    let mut shift = none;
    shift[VK_SHIFT as usize] = 0x80;
    let mut altgr = none;
    altgr[VK_CONTROL as usize] = 0x80;
    altgr[VK_MENU as usize] = 0x80;
    let mut shift_altgr = altgr;
    shift_altgr[VK_SHIFT as usize] = 0x80;
    for (state, keys) in [(0, &none), (1, &shift), (6, &altgr), (7, &shift_altgr)] {
        for vk in 0x08..=0xfe {
            if usage(l, vk).is_some() && character(l, vk, keys) == Some(c) {
                return (vk | state << 8) as i16;
            }
        }
    }
    -1
}

extern "win64" fn VkKeyScanExW(c: u16, h: u64) -> i16 {
    char::from_u32(c as u32).map_or(-1, |c| key_scan(c, layout_of(h)))
}

extern "win64" fn VkKeyScanW(c: u16) -> i16 {
    VkKeyScanExW(c, 0)
}

extern "win64" fn VkKeyScanExA(c: u8, h: u64) -> i16 {
    VkKeyScanExW(c as u16, h)
}

extern "win64" fn VkKeyScanA(c: u8) -> i16 {
    VkKeyScanExW(c as u16, 0)
}

/// `MapVirtualKeyEx`: virtual key to scan code (0), scan code to
/// virtual key (1 and 3), virtual key to its unshifted character (2).
extern "win64" fn MapVirtualKeyExW(code: u32, kind: u32, h: u64) -> u32 {
    let l = layout_of(h);
    match kind {
        0 => usage(l, code).and_then(scan_of).unwrap_or(0),
        1 | 3 => set1_usage((code & 0x7f) as u8, false).and_then(|u| vk_of(l, u)).unwrap_or(0),
        2 => {
            let c = character(l, code, &[0u8; 256]);
            c.map_or(0, |c| c.to_uppercase().next().unwrap_or(c) as u32)
        }
        _ => 0,
    }
}

extern "win64" fn MapVirtualKeyW(code: u32, kind: u32) -> u32 {
    MapVirtualKeyExW(code, kind, 0)
}

extern "win64" fn MapVirtualKeyExA(code: u32, kind: u32, h: u64) -> u32 {
    MapVirtualKeyExW(code, kind, h)
}

extern "win64" fn MapVirtualKeyA(code: u32, kind: u32) -> u32 {
    MapVirtualKeyExW(code, kind, 0)
}

const INPUT_KEYBOARD: u32 = 1;
const KEYEVENTF_KEYUP: u32 = 2;
const KEYEVENTF_UNICODE: u32 = 4;
const KEYEVENTF_SCANCODE: u32 = 8;

/// One key a program types: the key's messages, with the character the
/// layout gives it (or the character itself, with `KEYEVENTF_UNICODE`).
fn type_key(vk: u32, scan: u32, flags: u32) -> bool {
    let up = flags & KEYEVENTF_KEYUP != 0;
    let l = user::keyboard_layout();
    let (vk, ch) = if flags & KEYEVENTF_UNICODE != 0 {
        (VK_PACKET, char::from_u32(scan & 0xffff))
    } else {
        let vk = if flags & KEYEVENTF_SCANCODE != 0 {
            set1_usage((scan & 0x7f) as u8, false).and_then(|u| vk_of(l, u)).unwrap_or(0)
        } else {
            vk
        };
        (vk, character(l, vk, &user::keyboard_state()))
    };
    if vk == 0 {
        return false;
    }
    user::synthesize_key(vk, if up { None } else { ch }, up)
}

/// `SendInput(count, inputs, size)`: the keyboard inputs (`INPUT` of 40
/// bytes, `KEYBDINPUT` at offset 8); mouse and hardware inputs are not
/// synthesized and end the call.
extern "win64" fn SendInput(n: u32, inputs: *const u8, size: i32) -> u32 {
    if inputs.is_null() || size != 40 {
        return 0;
    }
    let mut done = 0;
    for i in 0..n as usize {
        // SAFETY: the program passed `n` INPUT structures of `size` bytes.
        let at = unsafe { inputs.add(i * 40) };
        // SAFETY: as above.
        let rd = |o: usize| unsafe { at.add(o).cast::<u32>().read_unaligned() };
        if rd(0) != INPUT_KEYBOARD {
            break;
        }
        let (vk, scan, flags) = (rd(8) & 0xffff, rd(8) >> 16, rd(12));
        if !type_key(vk, scan, flags) {
            break;
        }
        done += 1;
    }
    done
}

extern "win64" fn keybd_event(vk: u8, scan: u8, flags: u32, _extra: u64) {
    type_key(vk as u32, scan as u32, flags & !KEYEVENTF_UNICODE);
}
