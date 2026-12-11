//! The protocol between `claude-d` and the shell, for Claude's app and
//! window tools (ADR-0012). init gives the shell an endpoint to receive
//! on and `claude-d` a capability to call it. Each reply's label is 0 or
//! a negative error code.

use crate::ipc::{self, Handle, Message};

/// Opens an app, or brings its window to the front. `data[0..2]`: the
/// program name (16 bytes, zero padded).
pub const SHELL_OPEN_APP: u64 = 1;
/// The `data[0]`-th window. Reply: `data[0]` bit 0 = it exists, bit 1 =
/// it has the focus; `data[1]` = window id; `data[2..6]` = title (32
/// bytes, zero padded).
pub const SHELL_WINDOW: u64 = 2;
/// Brings window `data[0]` to the front.
pub const SHELL_FOCUS: u64 = 3;

/// Packs a short name into message words.
pub fn pack(name: &str, words: &mut [u64]) {
    let mut bytes = [0u8; 32];
    let n = name.len().min(words.len() * 8).min(32);
    bytes[..n].copy_from_slice(&name.as_bytes()[..n]);
    for (i, w) in words.iter_mut().enumerate().take(4) {
        *w = u64::from_le_bytes(bytes[i * 8..i * 8 + 8].try_into().unwrap());
    }
}

/// Unpacks a name packed by [`pack`] into `out`; returns its length.
pub fn unpack(words: &[u64], out: &mut [u8; 32]) -> usize {
    for (i, w) in words.iter().enumerate().take(4) {
        out[i * 8..i * 8 + 8].copy_from_slice(&w.to_le_bytes());
    }
    let mut n = (words.len().min(4)) * 8;
    while n > 0 && out[n - 1] == 0 {
        n -= 1;
    }
    n
}

/// A window as the shell reports it.
pub struct Window {
    pub id: u64,
    pub focused: bool,
    title: [u8; 32],
    title_len: usize,
}

impl Window {
    pub fn title(&self) -> &str {
        core::str::from_utf8(&self.title[..self.title_len]).unwrap_or("")
    }
}

fn call(shell: Handle, msg: &mut Message) -> Result<(), i64> {
    ipc::call(shell, msg)?;
    crate::fs::check(msg)
}

pub fn open_app(shell: Handle, program: &str) -> Result<(), i64> {
    let mut msg = Message::new(SHELL_OPEN_APP);
    pack(program, &mut msg.data[0..2]);
    call(shell, &mut msg)
}

/// Window `index`, or `None` past the last one. The title travels in
/// `data[2..6]` (32 bytes).
pub fn window(shell: Handle, index: usize) -> Result<Option<Window>, i64> {
    let mut msg = Message::new(SHELL_WINDOW);
    msg.data[0] = index as u64;
    call(shell, &mut msg)?;
    if msg.data[0] & 1 == 0 {
        return Ok(None);
    }
    let mut title = [0u8; 32];
    let title_len = unpack(&msg.data[2..6], &mut title);
    Ok(Some(Window { id: msg.data[1], focused: msg.data[0] & 2 != 0, title, title_len }))
}

pub fn focus(shell: Handle, id: u64) -> Result<(), i64> {
    let mut msg = Message::new(SHELL_FOCUS);
    msg.data[0] = id;
    call(shell, &mut msg)
}
