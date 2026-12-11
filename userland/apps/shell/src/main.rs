//! Desktop shell.
//!
//! Capabilities: 0 = display server endpoint (SEND, shell badge), 1 = vfs
//! endpoint (SEND and GRANT, passed on to apps that use files), 2 = claude-d
//! endpoint (SEND and GRANT, passed on to the Claude app), 3 = claude-d
//! endpoint with the Settings badge (passed on to Settings), 4 = the
//! shell's own endpoint (RECV): claude-d calls it to open apps and bring
//! windows to the front for Claude, 5 = a capability to call the shell's
//! endpoint with the apps badge (SEND and GRANT, passed on to Files, which
//! asks the shell to run Windows programs).
//!
//! At first boot it shows the welcome screen (language and name). Then it
//! draws the desktop: wallpaper, taskbar at the bottom with the start menu,
//! the open windows and a clock, and starts apps (each a separate process
//! with its own display capability) from the start menu.

#![no_std]
#![no_main]

mod desktop;
mod setup;

use foddi_gfx::fonts::Fonts;
use libfoddi::display::Display;
use libfoddi::ipc;
use libfoddi::println;

libfoddi::entry!(main);

const DISPLAY: ipc::Handle = 0;
/// The vfs endpoint, passed on to apps that use files.
pub const VFS: ipc::Handle = 1;
/// The claude-d endpoint, passed on to the Claude app.
pub const CLAUDE: ipc::Handle = 2;
/// The claude-d endpoint for Settings (it may turn on full control).
pub const CLAUDE_SETTINGS: ipc::Handle = 3;
/// The shell's endpoint for claude-d's requests.
pub const SHELL_EP: ipc::Handle = 4;
/// The shell's endpoint with the apps badge, passed on to Files.
pub const SHELL_APPS: ipc::Handle = 5;

/// Notification bits (bit 0 is display events).
pub const TIMER_CARET: u64 = 1 << 1;
pub const TIMER_CLOCK: u64 = 1 << 2;
/// One bit per running app, from here up.
pub const APP_EXIT_SHIFT: u32 = 8;

fn main() -> i32 {
    let mut display = match Display::connect(DISPLAY) {
        Ok(d) => d,
        Err(e) => {
            println!("shell: cannot reach the display server: error {e}");
            return 1;
        }
    };
    let fonts = Fonts::load();
    let Some((lang, name)) = setup::run(&mut display, &fonts) else { return 1 };
    let mut desk = match desktop::Desktop::new(&mut display, &fonts, lang, &name) {
        Ok(d) => d,
        Err(e) => {
            println!("shell: cannot create the desktop: error {e}");
            return 1;
        }
    };
    desk.start_app(&display, 0);
    desk.run(&mut display)
}
