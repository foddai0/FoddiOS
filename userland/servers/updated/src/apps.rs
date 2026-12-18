//! Bundled apps that update on their own (ADR-0052).
//!
//! The system image carries a copy of every bundled app (listed in
//! `/boot/bundled-apps.txt`, one `<id> <version name>` per line); its build is the
//! system's. A newer copy from a manifest's `app` line is installed on the
//! boot partition as `/system/foddios/apps/<id>/<build>.elf`, and
//! `/system/foddios/apps/<id>/current` names it (`<version name> <build>`).
//! The shell starts that copy (`libfoddi::apps::image`) and falls back to
//! the built-in one.

use core::fmt::Write;

use foddi_crypto::hash::{Hash, Sha256};
use foddi_slots::{Buf, Version};
use foddi_update::{App, Manifest};
use libfoddi::fs::Mount;
use libfoddi::println;
use libfoddi::syscall::{EINVAL, EIO, ENOENT};

use crate::{Server, fetch, open_empty, read_text};

use libfoddi::apps::{DIR as APPS_DIR, MAX_IMAGE};
/// Most bundled apps.
pub const MAX: usize = foddi_update::MAX_APPS;

/// A bundled app as this system has it.
pub struct Bundled {
    pub id: Buf<16>,
    /// The built-in copy's version name (its build is the system's).
    pub builtin: Buf<16>,
    /// The installed newer copy, if any.
    pub installed: Option<Version>,
}

/// Reads `/boot/bundled-apps.txt` and what is installed on the boot partition.
pub fn load(
    boot: Option<&mut Mount>,
    sys: Option<&mut Mount>,
    system_build: u64,
) -> [Option<Bundled>; MAX] {
    let mut out = [const { None }; MAX];
    let Some(text) = boot.and_then(|b| read_text::<512>(b, "bundled-apps.txt").ok()) else {
        return out;
    };
    let mut sys = sys;
    for (slot, line) in out.iter_mut().zip(text.as_str().lines().filter(|l| !l.trim().is_empty())) {
        let mut w = line.split_whitespace();
        let (Some(id), Some(name)) = (w.next(), w.next()) else { continue };
        let mut b = Bundled { id: Buf::default(), builtin: Buf::default(), installed: None };
        if b.id.write_str(id).is_err() || b.builtin.write_str(name).is_err() {
            continue;
        }
        if let Some(sys) = sys.as_deref_mut() {
            b.installed = installed(sys, id).filter(|v| v.build > system_build);
            if b.installed.is_none() {
                // Older than (or as old as) the system's own copy: not needed.
                remove_installed(sys, id);
            }
        }
        *slot = Some(b);
    }
    out
}

fn path<const N: usize>(id: &str, file: &str) -> Buf<N> {
    let mut p = Buf::<N>::default();
    let _ = write!(p, "{APPS_DIR}/{id}/{file}");
    p
}

/// The installed copy of `id`, from its `current` file.
fn installed(sys: &mut Mount, id: &str) -> Option<Version> {
    let text = read_text::<64>(sys, path::<64>(id, "current").as_str()).ok()?;
    Version::parse(text.as_str().trim())
}

/// Removes the installed copy of `id` (when there is one).
fn remove_installed(sys: &mut Mount, id: &str) {
    if let Some(v) = installed(sys, id) {
        let mut file = Buf::<32>::default();
        let _ = write!(file, "{}.elf", v.build);
        let _ = sys.remove(path::<64>(id, file.as_str()).as_str());
        println!("updated: app {id}: the system's copy is current again");
    }
    let _ = sys.remove(path::<64>(id, "current").as_str());
}

fn ensure_dir(sys: &mut Mount, dir: &str) -> Result<(), i64> {
    match sys.open(dir) {
        Ok(f) => {
            sys.close(f);
            Ok(())
        }
        Err(ENOENT) => sys.create(dir, true).map(|f| sys.close(f)),
        Err(e) => Err(e),
    }
}

/// Installs the apps of `m` that are newer than what the system has.
/// Returns how many were installed.
pub fn update(
    sys: &mut Mount,
    apps: &mut [Option<Bundled>; MAX],
    system_build: u64,
    server: &Server,
    m: &Manifest,
) -> Result<usize, i64> {
    let mut count = 0;
    for app in m.apps() {
        let Some(b) = apps.iter_mut().flatten().find(|b| b.id.as_str() == app.id()) else {
            continue; // not bundled with this system
        };
        let have = b.installed.map_or(system_build, |v| v.build);
        if app.version.build <= have {
            continue;
        }
        install(sys, server, app)?;
        b.installed = Some(app.version);
        count += 1;
    }
    Ok(count)
}

fn install(sys: &mut Mount, server: &Server, app: &App) -> Result<(), i64> {
    let id = app.id();
    if app.size == 0 || app.size > MAX_IMAGE {
        println!("updated: app {id}: size {} refused", app.size);
        return Err(EINVAL);
    }
    println!("updated: downloading app {id} {} {}", app.version.name(), app.version.build);
    ensure_dir(sys, APPS_DIR)?;
    ensure_dir(sys, path::<64>(id, "").as_str().trim_end_matches('/'))?;
    let mut name = Buf::<32>::default();
    let _ = write!(name, "{}.elf", app.version.build);
    let file = path::<64>(id, name.as_str());
    let mut out = open_empty(sys, file.as_str())?;
    let mut hash = Sha256::new();
    let mut offset = 0u64;
    let got = fetch(server, app.file(), |data| {
        if offset + data.len() as u64 > app.size {
            return Err(EIO);
        }
        hash.update(data);
        sys.write_all(&mut out, offset, data)?;
        offset += data.len() as u64;
        Ok(())
    });
    sys.close(out);
    let mut digest = [0u8; 32];
    hash.finish(&mut digest);
    if got != Ok(app.size) || digest != app.sha256 {
        println!("updated: app {id} refused: {got:?} bytes, checksum wrong or short");
        let _ = sys.remove(file.as_str());
        return Err(EIO);
    }
    // The old copy goes once `current` names the new one.
    let old = installed(sys, id);
    let mut current = Buf::<64>::default();
    let _ = writeln!(current, "{} {}", app.version.name(), app.version.build);
    sys.save(path::<64>(id, "current").as_str(), current.as_bytes())?;
    if let Some(old) = old.filter(|o| o.build != app.version.build) {
        let mut name = Buf::<32>::default();
        let _ = write!(name, "{}.elf", old.build);
        let _ = sys.remove(path::<64>(id, name.as_str()).as_str());
    }
    println!(
        "updated: installed app {id} {} {} ({} bytes, SHA-256 and signature ok)",
        app.version.name(),
        app.version.build,
        app.size
    );
    Ok(())
}
