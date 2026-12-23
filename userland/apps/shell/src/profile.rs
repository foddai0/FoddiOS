//! The user's profile on the disk (`FoddiOS/profile`): language and name,
//! saved at the end of the first-boot setup. With a profile the shell
//! starts on the lock screen instead of the setup. Without a disk nothing
//! is saved and every boot starts with the setup.
//!
//! Format: `lang=<code>` and `name=<name>` lines.
//!
//! The appearance (theme and light/dark mode, ADR-0031) is saved apart in
//! `FoddiOS/appearance` as `theme=<id>`, `mode=<id>`, `wallpaper=<id>` and
//! `animations=on|off` lines (see `Appearance::write`), whenever
//! Settings changes it.
//!
//! The keyboard layout chosen on the taskbar is kept apart too, in
//! `FoddiOS/keyboard` (the layout's code, such as `it`), and so is the
//! time without input after which the screens lock (`FoddiOS/lock`,
//! `after=<minutes>`, 0 for never), which Settings writes.

use foddi_gfx::theme::Appearance;
use foddi_keymap::Layout;
use foddi_locale::Lang;
use libfoddi::display::Display;
use libfoddi::fs::Mount;
use libfoddi::home::Home;
use libfoddi::println;

use crate::VFS;
use crate::setup::Name;

const DIR: &str = "FoddiOS";
const PATH: &str = "FoddiOS/profile";
const APPEARANCE: &str = "FoddiOS/appearance";
const KEYBOARD: &str = "FoddiOS/keyboard";
const LOCK: &str = "FoddiOS/lock";
/// Minutes without input before the screens lock, unless Settings says
/// otherwise.
const LOCK_DEFAULT: u64 = 10;
/// Where the buffer shared with the disk server is mapped.
const BUF: u64 = 0x1000_0000;

fn disk() -> Option<Mount> {
    Mount::connect(VFS, "disk", BUF).ok()
}

/// The saved profile, if there is one.
pub fn load(disk: &mut Option<Mount>) -> Option<(Lang, Name)> {
    let m = disk.as_mut()?;
    let f = m.open(PATH).ok()?;
    let mut buf = [0u8; 128];
    let n = m.read(&f, 0, &mut buf).unwrap_or(0);
    m.close(f);
    let text = core::str::from_utf8(&buf[..n]).ok()?;
    let mut lang = Lang::English;
    let mut name = Name::new("");
    for line in text.lines() {
        if let Some(code) = line.strip_prefix("lang=") {
            lang = *Lang::ALL.iter().find(|l| l.code() == code.trim()).unwrap_or(&Lang::English);
        } else if let Some(n) = line.strip_prefix("name=") {
            name = Name::new(n);
        }
    }
    (name.len > 0).then_some((lang, name))
}

/// Saves the profile; quietly does nothing without a disk.
pub fn save(disk: &mut Option<Mount>, lang: Lang, name: &Name) {
    let Some(m) = disk.as_mut() else { return };
    if let Ok(f) = m.create(DIR, true) {
        m.close(f);
    }
    let mut buf = [0u8; 64];
    let mut len = 0;
    for part in ["lang=", lang.code(), "\nname=", name.as_str(), "\n"] {
        buf[len..len + part.len()].copy_from_slice(part.as_bytes());
        len += part.len();
    }
    match m.save(PATH, &buf[..len]) {
        Ok(()) => println!("shell: profile saved"),
        Err(e) => println!("shell: profile not saved: error {e}"),
    }
}

/// Makes the user's folders, `Users/<name>/Desktop` and `Documents`: the
/// places Windows programs see as `C:\Users\<name>` too.
pub fn make_folders(disk: &mut Option<Mount>, name: &Name) {
    let Some(m) = disk.as_mut() else { return };
    let home = Home::of(name.as_str());
    match ["Desktop", "Documents"].iter().try_for_each(|sub| home.make(m, sub)) {
        Ok(()) => println!("shell: folders ready in {}", home.as_str()),
        Err(e) => println!("shell: cannot make the folders in {}: error {e}", home.as_str()),
    }
}

/// The saved appearance, or the default one.
pub fn load_appearance(disk: &mut Option<Mount>) -> Appearance {
    let Some(m) = disk.as_mut() else { return Appearance::DEFAULT };
    let Ok(f) = m.open(APPEARANCE) else { return Appearance::DEFAULT };
    let mut buf = [0u8; 192];
    let n = m.read(&f, 0, &mut buf).unwrap_or(0);
    m.close(f);
    core::str::from_utf8(&buf[..n]).map_or(Appearance::DEFAULT, Appearance::parse)
}

/// Saves the appearance; quietly does nothing without a disk.
pub fn save_appearance(disk: &mut Option<Mount>, a: Appearance) {
    let Some(m) = disk.as_mut() else { return };
    if let Ok(f) = m.create(DIR, true) {
        m.close(f);
    }
    let mut buf = [0u8; 192];
    let len = a.write(&mut buf);
    match m.save(APPEARANCE, &buf[..len]) {
        Ok(()) => println!("shell: appearance saved ({} {})", a.theme.id(), a.mode.id()),
        Err(e) => println!("shell: appearance not saved: error {e}"),
    }
}

/// Puts the saved arrangement of the screens back (`FoddiOS/screens`).
pub fn restore_screens(disk: &mut Option<Mount>, d: &mut Display) {
    if disk.as_mut().is_some_and(|m| libfoddi::screens::restore(d, m)) {
        println!("shell: screens arranged as saved");
    }
}

/// After how many minutes without input the screens lock (0: never).
pub fn load_lock_after(disk: &mut Option<Mount>) -> u64 {
    let mut buf = [0u8; 32];
    let n = disk.as_mut().and_then(|m| m.read_file(LOCK, &mut buf).ok()).unwrap_or(0);
    core::str::from_utf8(&buf[..n])
        .ok()
        .and_then(|t| t.trim().strip_prefix("after=")?.parse().ok())
        .unwrap_or(LOCK_DEFAULT)
}

/// Connects to the disk (None without one).
pub fn open() -> Option<Mount> {
    disk()
}

/// The saved keyboard layout (US English when none was saved).
pub fn load_layout(disk: &mut Option<Mount>) -> Layout {
    let Some(m) = disk.as_mut() else { return Layout::Us };
    let Ok(f) = m.open(KEYBOARD) else { return Layout::Us };
    let mut buf = [0u8; 16];
    let n = m.read(&f, 0, &mut buf).unwrap_or(0);
    m.close(f);
    core::str::from_utf8(&buf[..n])
        .ok()
        .and_then(|t| Layout::from_code(t.trim()))
        .unwrap_or_default()
}

/// Saves the keyboard layout; quietly does nothing without a disk.
pub fn save_layout(disk: &mut Option<Mount>, layout: Layout) {
    let Some(m) = disk.as_mut() else { return };
    if let Ok(f) = m.create(DIR, true) {
        m.close(f);
    }
    let mut buf = [0u8; 8];
    let code = layout.code().as_bytes();
    buf[..code.len()].copy_from_slice(code);
    buf[code.len()] = b'\n';
    if let Err(e) = m.save(KEYBOARD, &buf[..code.len() + 1]) {
        println!("shell: keyboard layout not saved: error {e}");
    }
}
