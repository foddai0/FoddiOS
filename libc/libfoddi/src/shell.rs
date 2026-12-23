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
/// Runs a Windows program in a console window. `cap`: a memory object
/// holding the program path (UTF-8, such as `/disk/Apps/x.exe`);
/// `data[0]`: the path length. Only apps may ask (badge [`BADGE_APPS`]).
pub const SHELL_RUN_WINDOWS: u64 = 4;

/// Opens the installer (only while FoddiOS runs live from the ISO). Only
/// apps may ask (badge [`BADGE_APPS`]).
pub const SHELL_INSTALL: u64 = 5;

/// Opens a document or a folder with the FoddiOS app for it (Files: a
/// folder in its window, a file in its viewer). `cap` and `data[0]` as
/// for [`SHELL_RUN_WINDOWS`]. Only apps may ask (badge [`BADGE_APPS`]).
pub const SHELL_OPEN_PATH: u64 = 6;

/// The badge of the capability apps (Files) use to call the shell;
/// claude-d's capability has none.
pub const BADGE_APPS: u64 = 1;

/// The badge of the capability Mail uses: it may only open Calendar.
pub const BADGE_MAIL: u64 = 2;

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

/// Asks the shell to run the Windows program at `path`. The path travels
/// in a fresh memory object mapped at `scratch` (a free page-aligned
/// address of the caller; it stays mapped).
pub fn run_windows(shell: Handle, path: &str, scratch: u64) -> Result<(), i64> {
    send_path(shell, SHELL_RUN_WINDOWS, path, scratch)
}

/// Asks the shell to open the document or folder at `path`
/// ([`SHELL_OPEN_PATH`]); `scratch` is a free page of address space.
pub fn open_path(shell: Handle, path: &str, scratch: u64) -> Result<(), i64> {
    send_path(shell, SHELL_OPEN_PATH, path, scratch)
}

/// Sends `path` in a memory object of one page mapped at `scratch`.
fn send_path(shell: Handle, label: u64, path: &str, scratch: u64) -> Result<(), i64> {
    if path.is_empty() || path.len() > 4096 {
        return Err(crate::syscall::EINVAL);
    }
    let mem = ipc::mem_create(4096)?;
    let result = (|| {
        ipc::mem_map(mem, scratch)?;
        // SAFETY: the page was just mapped writable at `scratch` and is
        // ours alone; the path fits in it.
        unsafe { core::ptr::copy_nonoverlapping(path.as_ptr(), scratch as *mut u8, path.len()) };
        let mut msg = Message::new(label);
        msg.data[0] = path.len() as u64;
        msg.cap = mem as u64;
        call(shell, &mut msg)
    })();
    let _ = ipc::cap_close(mem);
    result
}

pub fn focus(shell: Handle, id: u64) -> Result<(), i64> {
    let mut msg = Message::new(SHELL_FOCUS);
    msg.data[0] = id;
    call(shell, &mut msg)
}

/// Asks the shell to open the installer.
pub fn open_installer(shell: Handle) -> Result<(), i64> {
    call(shell, &mut Message::new(SHELL_INSTALL))
}
