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
//! Settings only, ADR-0049), 19 = `audiod` (SEND and GRANT), 20 = `authd` (the password,
//! ADR-0096), 21 = the Wi-Fi service (passed on to Settings only, ADR-0097),
//! 22 = `claude-d` and 23 = the shell itself with the badges of Mail (passed on
//! to Mail), 24 = `consentd` (passed on to nobody, ADR-0101),
//! 25 = the music service (ADR-0110).
//! Start argument 0: the system slot (0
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
mod input;
mod lock;
mod music;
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
/// The user's password (`authd`, ADR-0096), unbadged: the shell signs the
/// user in and mints a badge for Settings and for apps that keep secrets.
pub const AUTHD: ipc::Handle = 20;
/// The Wi-Fi service (`wifid`), passed on to Settings and to nothing else:
/// it is told passwords.
pub const WIFI: ipc::Handle = 21;
/// claude-d and the shell itself with Mail's badges, passed on to Mail.
pub const CLAUDE_MAIL: ipc::Handle = 22;
pub const SHELL_MAIL: ipc::Handle = 23;
/// Questions about other AI programs (`consentd`): kept here, so that no
/// app can answer them.
pub const CONSENT: ipc::Handle = 24;
/// The container service (`containersd`), unbadged: the shell mints a
/// badge for each Terminal (ADR-0056).
pub const CONTAINERS: ipc::Handle = 25;
/// The music service (`musicd`): the player next to the taskbar.
pub const MUSIC: ipc::Handle = 26;
/// The voice service (`voiced`, ADR-0109), passed on to the assistant's
/// panel.
pub const VOICE: ipc::Handle = 27;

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
/// musicd signals it when another song plays, or the songs change.
pub const MUSIC_CHANGED: u64 = 1 << 19;
/// The next frame of the music player.
pub const TIMER_MUSIC: u64 = 1 << 20;

fn main() -> i32 {
    // Nobody is signed in yet, also when the shell starts again after a
    // fault: until the desktop is there no other AI program gets anything.
    let _ = libfoddi::consent::locked(CONSENT, true);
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
    // The keyboard layout first: a password is typed with it.
    let layout = profile::load_layout(&mut disk);
    match display.set_keyboard_layout(layout) {
        Ok(()) => println!("shell: keyboard layout {}", layout.code()),
        Err(e) => println!("shell: cannot set the keyboard layout: error {e}"),
    }
    profile::restore_screens(&mut disk, &mut display);
    let mut connect_claude = false;
    let (lang, name) = match profile::load(&mut disk) {
        Some((lang, name)) => {
            println!("shell: ready");
            if lock::run(&mut display, &fonts, lang, name).is_none() {
                return 1;
            }
            (lang, name)
        }
        None => {
            // The profile is gone or damaged but the password is there: ask
            // for it before anything else.
            if disk.is_some() && input::status().has_password {
                println!("shell: no profile, but a password");
                let user = setup::Name::new("FoddiOS");
                let lang = foddi_locale::Lang::English;
                if lock::run(&mut display, &fonts, lang, user).is_none() {
                    return 1;
                }
            }
            let Some(c) = setup::run(&mut display, &fonts, layout, &mut disk) else { return 1 };
            connect_claude = c.connect_claude;
            (c.lang, c.name)
        }
    };
    let mut desk = match desktop::Desktop::new(&mut display, &fonts, lang, &name, disk) {
        Ok(d) => d,
        Err(e) => {
            println!("shell: cannot create the desktop: error {e}");
            return 1;
        }
    };
    // The welcome window, or what the user asked for in the setup.
    if connect_claude {
        desk.open_claude(&display);
    } else {
        desk.start_app(&display, 0);
    }
    desk.run(&mut display)
}
