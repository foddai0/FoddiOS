//! FoddiOS Remote: the remote desktop client for Windows (ADR-0063).
//!
//! One resizable window: a form for the computer's address, the user
//! name and the password, then the FoddiOS desktop, as large as the
//! window, or in full screen one FoddiOS screen on each monitor. Everything about the protocol is in `foddi-frd-client`; this
//! program is the window, the keyboard and the mouse. It is built only
//! for Windows; on other systems it compiles to a note, so that the
//! parts without a window (key positions, the list of trusted servers,
//! the words) are tested on the build machine.

#![cfg_attr(windows, windows_subsystem = "windows")]
#![cfg_attr(not(windows), allow(dead_code))]

#[cfg(windows)]
mod app;
mod clip;
mod keys;
mod known;
mod screens;
mod text;
#[cfg(windows)]
mod win32;

#[cfg(windows)]
fn main() {
    app::run();
}

#[cfg(not(windows))]
fn main() {
    eprintln!("FoddiOS Remote runs on Windows. On this system use clients/headless.");
}
