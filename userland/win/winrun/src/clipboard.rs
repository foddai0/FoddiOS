//! The clipboard of a Windows program: formats and their bytes. For now it
//! is shared by the windows of one process only (FoddiOS has no system
//! clipboard service yet). Text is kept as `CF_UNICODETEXT` and offered as
//! `CF_TEXT` too, converted on demand, as Windows synthesizes it.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::UnsafeCell;

pub const CF_TEXT: u32 = 1;
pub const CF_UNICODETEXT: u32 = 13;

struct State {
    formats: BTreeMap<u32, Vec<u8>>,
    /// Blocks handed out by `GetClipboardData`, freed when the clipboard
    /// is emptied.
    handed_out: Vec<u64>,
    owner: u64,
    open: bool,
    names: Vec<String>,
}

struct Global(UnsafeCell<State>);

// SAFETY: only touched while holding the winrun lock.
unsafe impl Sync for Global {}

static STATE: Global = Global(UnsafeCell::new(State {
    formats: BTreeMap::new(),
    handed_out: Vec::new(),
    owner: 0,
    open: false,
    names: Vec::new(),
}));

fn state() -> &'static mut State {
    // SAFETY: see `Global`.
    unsafe { &mut *STATE.0.get() }
}

pub fn open(owner: u64) -> bool {
    let s = state();
    if s.open {
        return false;
    }
    s.open = true;
    s.owner = owner;
    true
}

pub fn close() -> bool {
    core::mem::replace(&mut state().open, false)
}

pub fn is_open() -> bool {
    state().open
}

pub fn owner() -> u64 {
    state().owner
}

/// Empties the clipboard; returns the blocks to free.
pub fn empty() -> Vec<u64> {
    let s = state();
    s.formats.clear();
    core::mem::take(&mut s.handed_out)
}

pub fn set(format: u32, data: Vec<u8>) {
    let s = state();
    if format == CF_TEXT {
        // Kept as UTF-16, like Windows does for text.
        let n = data.iter().position(|&b| b == 0).unwrap_or(data.len());
        let text = String::from_utf8_lossy(&data[..n]);
        s.formats.insert(CF_UNICODETEXT, encode_w(&text));
        return;
    }
    s.formats.insert(format, data);
}

fn encode_w(s: &str) -> Vec<u8> {
    s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
}

/// The bytes of `format`, converting text.
pub fn get(format: u32) -> Option<Vec<u8>> {
    let s = state();
    if format == CF_TEXT {
        let w = s.formats.get(&CF_UNICODETEXT)?;
        let units: Vec<u16> = w
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .take_while(|&u| u != 0)
            .collect();
        let mut text = crate::api::utf16_to_string(&units).into_bytes();
        text.push(0);
        return Some(text);
    }
    s.formats.get(&format).cloned()
}

pub fn remember(block: u64) {
    state().handed_out.push(block);
}

pub fn has(format: u32) -> bool {
    let s = state();
    s.formats.contains_key(&format)
        || (format == CF_TEXT && s.formats.contains_key(&CF_UNICODETEXT))
}

pub fn formats() -> Vec<u32> {
    let mut v: Vec<u32> = state().formats.keys().copied().collect();
    if v.contains(&CF_UNICODETEXT) {
        v.push(CF_TEXT);
    }
    v
}

pub fn register(name: &str) -> u32 {
    let s = state();
    if let Some(i) = s.names.iter().position(|n| n.eq_ignore_ascii_case(name)) {
        return 0xc000 + i as u32;
    }
    s.names.push(name.into());
    0xc000 + s.names.len() as u32 - 1
}

/// The clipboard's text, for the edit controls.
pub fn text() -> Option<String> {
    let w = state().formats.get(&CF_UNICODETEXT)?;
    let units: Vec<u16> = w
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .take_while(|&u| u != 0)
        .collect();
    Some(crate::api::utf16_to_string(&units))
}

pub fn set_text(s: &str) {
    let st = state();
    st.formats.clear();
    st.formats.insert(CF_UNICODETEXT, encode_w(s));
}
