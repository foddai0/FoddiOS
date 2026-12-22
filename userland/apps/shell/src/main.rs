//! Desktop shell.
//!
//! Capabilities: 0 = display server endpoint (SEND, shell badge), 1 = vfs
//! endpoint (SEND and GRANT, passed on to apps that use files), 2 = claude-d
//! endpoint (SEND and GRANT, passed on to the Claude app), 3 = claude-d
//! endpoint with the Settings badge (passed on to Settings), 4 = the
//! shell's own endpoint (RECV): claude-d calls it to open apps and bring
//! windows to the front for Claude, 5 = a capability to call the shell's
//! endpoint with the apps badge (SEND and GRANT, passed on to Files, which
//! asks the shell to run Windows programs), 6 = the block endpoint (SEND
//! and GRANT, passed on to the installer), 7 = system control (power off
//! and restart from the Start menu; passed on to the Task Manager and the
//! installer), 8 = the update service's endpoint (SEND and GRANT, passed on
//! to Settings and About; the notification centre watches it), 9 = netd's endpoint without a badge (SEND and
//! GRANT): the shell mints a new badge from it for each start of the
//! browser, 10 = `storaged` (SEND and GRANT): disk alerts for the
//! notification centre, passed on to Settings, 11 = the health monitor
//! (passed on to Settings), 12 = the optimization service (passed on to
//! Settings), 13 = the time service `timed` (SEND and GRANT, passed on to
//! Settings), 14 = the Security Center
//! (passed on to Settings), 15 = the backup service, 16 = `vmmd`, 17 = `llmd` (SEND and GRANT, passed on to the
//! Local models app), 18 = the NVIDIA driver (SEND and GRANT, passed on to
//! Settings only, ADR-0049), 19 = `audiod` (SEND and GRANT), 20 = `consentd`. Start argument 0: the system slot (0
//! when running live from the ISO, which offers the installer).
//!
//! At first boot it shows the welcome screen (language and name) and saves
//! them; later boots start on the lock screen (see `lock`). Then it
//! draws the desktop: wallpaper, taskbar at the bottom with the start menu,
//! the open windows and a clock, and starts apps (each a separate process
//! with its own display capability) from the start menu.

#![no_std]
#![no_main]

mod calendar;
mod consent_card;
mod desktop;
mod health_card;
mod lock;
mod notify;
mod profile;
mod quick;
mod setup;
mod sound;
mod winmenu;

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
/// The block endpoint, for the installer.
pub const BLOCK: ipc::Handle = 6;
/// System control: power off, restart, and the Task Manager's process list.
pub const SYSTEM: ipc::Handle = 7;
/// The update service's endpoint, passed on to Settings.
pub const UPDATES: ipc::Handle = 8;
/// netd's endpoint, unbadged: the shell mints a badge for each browser.
pub const NET: ipc::Handle = 9;
/// Disk management (`storaged`), passed on to Settings.
pub const STORAGE: ipc::Handle = 10;
/// The health monitor (A2/A3): repair proposals; passed on to Settings.
pub const HEALTH: ipc::Handle = 11;
/// The optimization service (`optimd`), passed on to Settings.
pub const OPTIMIZE: ipc::Handle = 12;
/// The time service (`timed`), passed on to Settings.
pub const TIME: ipc::Handle = 13;
/// The Security Center (`securityd`), passed on to Settings.
pub const SECURITY: ipc::Handle = 14;
/// The backup service, passed on to Settings.
pub const BACKUP: ipc::Handle = 15;
/// The virtual machine manager (`vmmd`), passed on to the Virtual
/// machines app.
pub const VMS: ipc::Handle = 16;
/// The local model service (`llmd`), passed on to the Local models app.
pub const LLMD: ipc::Handle = 17;
/// The NVIDIA driver (ADR-0049): passed on to Settings and to nothing else.
pub const NVGPU: ipc::Handle = 18;
/// The sound server (`audiod`), unbadged: the shell shows and saves its
/// settings (ADR-0090) and mints a badge for each Windows program and for
/// Settings.
pub const AUDIO: ipc::Handle = 19;
/// Questions about other AI programs (`consentd`): kept here, so that no
/// app can answer them.
pub const CONSENT: ipc::Handle = 20;

/// True when FoddiOS runs from the ISO (or USB stick) and can be installed.
pub fn live() -> bool {
    libfoddi::start_args()[0] == 0
}

/// Notification bits (bit 0 is display events).
pub const TIMER_CARET: u64 = 1 << 1;
pub const TIMER_CLOCK: u64 = 1 << 2;
/// storaged signals it when the disk alerts change.
pub const TIMER_DISKS: u64 = 1 << 3;
/// healthd signals it when its repair proposals change.
pub const TIMER_HEALTH: u64 = 1 << 4;
/// The next frame of a moving wallpaper.
pub const TIMER_WALL: u64 = 1 << 5;
/// updated signals it when the update state changes.
pub const TIMER_UPDATES: u64 = 1 << 7;
/// The kernel signals it when the power button is pressed.
pub const POWER_BUTTON: u64 = 1 << 6;
/// audiod signals it when the volume, the recording programs or a
/// question about the microphone change.
pub const SOUND: u64 = 1 << 16;
/// The sound settings are saved a moment after they changed.
pub const TIMER_SOUND: u64 = 1 << 17;
/// consentd signals it when the open question changes.
pub const CONSENT_CHANGED: u64 = 1 << 62;
/// The question card may be answered now.
pub const CONSENT_READY: u64 = 1 << 61;
/// One bit per running app (`desktop::MAX_RUNNING`, 8), from here up.
pub const APP_EXIT_SHIFT: u32 = 8;
/// The next frame of the quick panel's opening (above the running apps
/// and the two bits of the sound control).
pub const TIMER_QUICK: u64 = 1 << 18;

fn main() -> i32 {
    let mut display = match Display::connect(DISPLAY) {
        Ok(d) => d,
        Err(e) => {
            println!("shell: cannot reach the display server: error {e}");
            return 1;
        }
    };
    let fonts = Fonts::load();
    // With a saved profile, start on the lock screen; otherwise run the
    // first-boot setup and save what the user chose.
    let mut disk = profile::open();
    // The saved theme and mode, for every program from now on.
    let look = profile::load_appearance(&mut disk);
    foddi_gfx::theme::set(look);
    match display.set_appearance(look.code()) {
        Ok(()) => println!("shell: appearance {} {}", look.theme.id(), look.mode.id()),
        Err(e) => println!("shell: cannot set the appearance: error {e}"),
    }
    let (lang, name) = match profile::load(&mut disk) {
        Some((lang, name)) => {
            println!("shell: ready");
            if lock::run(&mut display, &fonts, lang, name).is_none() {
                return 1;
            }
            (lang, name)
        }
        None => {
            let Some((lang, name)) = setup::run(&mut display, &fonts) else { return 1 };
            profile::save(&mut disk, lang, &name);
            (lang, name)
        }
    };
    let mut desk = match desktop::Desktop::new(&mut display, &fonts, lang, &name, disk) {
        Ok(d) => d,
        Err(e) => {
            println!("shell: cannot create the desktop: error {e}");
            return 1;
        }
    };
    desk.start_app(&display, 0);
    desk.run(&mut display)
}
