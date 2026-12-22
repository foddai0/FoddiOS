//! The Apps page: the Windows programs installed on this computer
//! (ADR-0082), as the registry's Uninstall keys list them
//! (`foddi_winapps`). Each can be opened or uninstalled; both run in
//! winrun through the shell. Uninstall asks first: the row shows the
//! question with Cancel and a second Uninstall button. The list is read
//! again when the page opens and, after an uninstall, on the next events
//! until it changes.

use crate::{CONTENT_W, CONTENT_X, Settings, Target};
use core::fmt::Write;
use foddi_gfx::Rect;
use foddi_gfx::ui::{self, ButtonKind, State, color};
use foddi_locale::{Text, tr, tr_fmt};
use foddi_winapps::Program;
use libfoddi::ipc::Handle;
use libfoddi::println;

/// The shell's endpoint for apps (start capability 12), which runs
/// Windows programs.
pub const SHELL: Handle = 12;
/// A free page where the launch block is written.
const LAUNCH_BUF: u64 = 0x2300_0000;

/// Programs listed at once.
pub const SHOWN: usize = 6;
const ROW_H: i32 = 64;
const CARD: Rect = Rect::new(CONTENT_X, 80, CONTENT_W, 56 + SHOWN as i32 * ROW_H);

pub struct Page {
    pub list: [Option<Program>; SHOWN],
    pub total: usize,
    /// An uninstaller was started: read the list again on events.
    pub pending: bool,
    /// The row whose Uninstall was clicked once: it asks for confirmation.
    pub confirm: Option<usize>,
}

impl Page {
    pub const fn new() -> Page {
        Page { list: [None; SHOWN], total: 0, pending: false, confirm: None }
    }
}

/// The Open (0) and Uninstall (1) buttons of row `i`.
fn button_rect(i: usize, which: usize) -> Rect {
    let y = CARD.y + 48 + i as i32 * ROW_H + (ROW_H - 32) / 2;
    let right = CARD.right() - 20;
    if which == 1 { Rect::new(right - 120, y, 120, 32) } else { Rect::new(right - 224, y, 96, 32) }
}

/// The FoddiOS path and launch block of a command line such as
/// `"C:\a b\x.exe" /uninstall`: path, NUL, the command line, NUL, the
/// program's folder.
fn launch_block(cmd: &str, out: &mut [u8]) -> Option<usize> {
    let (exe, _) = foddi_winapps::split_command(cmd);
    let mut path = [0u8; 256];
    let n = foddi_winapps::foddi_path(exe, &mut path)?;
    let dir = &exe[..exe.rfind('\\').unwrap_or(exe.len())];
    let parts: [&[u8]; 5] = [&path[..n], b"\0", cmd.as_bytes(), b"\0", dir.as_bytes()];
    let mut len = 0;
    for p in parts {
        out.get_mut(len..len + p.len())?.copy_from_slice(p);
        len += p.len();
    }
    Some(len)
}

/// The registry hive while it is read: a quarter of the 128 KiB stack
/// would be too much beside the app's own state.
static mut HIVE: [u8; 32768] = [0; 32768];

impl Settings<'_> {
    pub fn reload_winapps(&mut self) {
        // SAFETY: Settings has one thread, and only this function uses HIVE.
        let hive = unsafe { &mut *core::ptr::addr_of_mut!(HIVE) };
        let mut n = 0;
        if let Ok(mut m) = crate::disk()
            && let Ok(f) = m.open(foddi_winapps::MACHINE_HIVE)
        {
            while n < hive.len() {
                match m.read(&f, n as u64, &mut hive[n..]) {
                    Ok(0) | Err(_) => break,
                    Ok(k) => n += k,
                }
            }
            m.close(f);
        }
        let mut page = Page::new();
        page.pending = self.winapps.pending;
        let total = foddi_winapps::programs(&hive[..n], |p| {
            if let Some(slot) = page.list.iter_mut().find(|s| s.is_none()) {
                *slot = Some(*p);
            }
        });
        page.total = total;
        if total != self.winapps.total || self.winapps.list.iter().all(Option::is_none) {
            let mut names = Text::<160>::new();
            for p in page.list.iter().flatten() {
                let _ = write!(names, " '{}'", p.name.as_str());
            }
            println!("settings: Windows programs: {total} installed{}", names.as_str());
            if total < self.winapps.total {
                page.pending = false;
            }
        }
        self.winapps = page;
    }

    pub fn draw_winapps(&self, c: &mut foddi_gfx::Canvas) {
        let f = self.f;
        let l = self.lang;
        self.title(c, tr(l, "settings.nav.apps"));
        let r = CARD;
        Self::card(c, r, State::Normal);
        let mut count = Text::<8>::new();
        let _ = write!(count, "{}", self.winapps.total);
        let mut buf = [0u8; 96];
        let title = tr_fmt(l, "settings.winapps.title", count.as_str(), &mut buf);
        f.medium14.draw(c, r.x + 20, r.y + 30, title, color::foreground());
        if self.winapps.total == 0 {
            let none = tr(l, "settings.winapps.none");
            f.regular14.draw_wrapped(c, r.x + 20, r.y + 60, r.w - 40, 20, none, color::muted());
            return;
        }
        for (i, p) in self.winapps.list.iter().enumerate() {
            let Some(p) = p else { continue };
            let y = r.y + 48 + i as i32 * ROW_H;
            if i > 0 {
                c.fill_rect(Rect::new(r.x + 20, y, r.w - 40, 1), color::separator());
            }
            if self.winapps.confirm == Some(i) {
                let mut q = [0u8; 160];
                let ask = tr_fmt(l, "settings.winapps.confirm", p.name.as_str(), &mut q);
                f.medium14.draw(c, r.x + 20, y + 28, ask, color::foreground());
                let note = tr(l, "settings.winapps.confirm_note");
                f.regular14.draw(c, r.x + 20, y + 48, note, color::warning());
                let cancel = tr(l, "settings.winapps.cancel");
                let state = self.state(Target::WinAppOpen(i));
                ui::button(c, &f.medium14, button_rect(i, 0), cancel, ButtonKind::Secondary, state);
                let yes = tr(l, "settings.winapps.uninstall");
                let state = self.state(Target::WinAppRemove(i));
                ui::button(c, &f.medium14, button_rect(i, 1), yes, ButtonKind::Primary, state);
                continue;
            }
            f.medium14.draw(c, r.x + 20, y + 28, p.name.as_str(), color::foreground());
            let mut detail = Text::<128>::new();
            let version = p.version.as_str();
            if !version.is_empty() {
                let mut vb = [0u8; 48];
                let _ = detail.write_str(tr_fmt(l, "settings.winapps.version", version, &mut vb));
            }
            let publisher = p.publisher.as_str();
            if !publisher.is_empty() {
                if !detail.as_str().is_empty() {
                    let _ = detail.write_str(" \u{2022} ");
                }
                let _ = detail.write_str(publisher);
            }
            f.regular14.draw(c, r.x + 20, y + 48, detail.as_str(), color::muted());
            let can_open = !p.icon.as_str().is_empty();
            if can_open {
                let open = tr(l, "settings.winapps.open");
                let state = self.state(Target::WinAppOpen(i));
                ui::button(c, &f.medium14, button_rect(i, 0), open, ButtonKind::Secondary, state);
            }
            if !p.uninstall.as_str().is_empty() {
                let remove = tr(l, "settings.winapps.uninstall");
                let state = self.state(Target::WinAppRemove(i));
                ui::button(c, &f.medium14, button_rect(i, 1), remove, ButtonKind::Secondary, state);
            }
        }
    }

    pub fn winapps_target(&self, x: i32, y: i32) -> Option<Target> {
        for (i, p) in self.winapps.list.iter().enumerate() {
            let Some(p) = p else { continue };
            let asking = self.winapps.confirm == Some(i);
            if (asking || !p.icon.as_str().is_empty()) && button_rect(i, 0).contains(x, y) {
                return Some(Target::WinAppOpen(i));
            }
            if !p.uninstall.as_str().is_empty() && button_rect(i, 1).contains(x, y) {
                return Some(Target::WinAppRemove(i));
            }
        }
        None
    }

    /// Opens program `i` (its `DisplayIcon` names its main program) or
    /// runs its uninstaller.
    pub fn winapp_click(&mut self, i: usize, uninstall: bool) {
        let Some(p) = self.winapps.list.get(i).copied().flatten() else { return };
        let asked = self.winapps.confirm.take() == Some(i);
        if asked && !uninstall {
            println!("settings: uninstall of '{}' cancelled", p.name.as_str());
            return;
        }
        if uninstall && !asked {
            println!("settings: asking before uninstalling '{}'", p.name.as_str());
            self.winapps.confirm = Some(i);
            return;
        }
        let mut cmd = Text::<200>::new();
        if uninstall {
            let _ = cmd.write_str(p.uninstall.as_str());
        } else {
            // "C:\x\a.exe,0": the program, then the icon's index.
            let icon = p.icon.as_str();
            let exe = icon.rsplit_once(',').map_or(icon, |(e, _)| e).trim_matches('"');
            let _ = write!(cmd, "\"{exe}\"");
        }
        let mut block = [0u8; 512];
        let Some(len) = launch_block(cmd.as_str(), &mut block) else {
            println!("settings: cannot run '{}'", cmd.as_str());
            return;
        };
        let what = if uninstall { "uninstalling" } else { "opening" };
        println!("settings: {what} '{}' with {}", p.name.as_str(), cmd.as_str());
        let block = core::str::from_utf8(&block[..len]).unwrap_or("");
        match libfoddi::shell::run_windows(SHELL, block, LAUNCH_BUF) {
            Ok(()) => self.winapps.pending |= uninstall,
            Err(e) => println!("settings: the shell did not run it: error {e}"),
        }
        let _ = libfoddi::ipc::mem_unmap(LAUNCH_BUF);
    }
}
