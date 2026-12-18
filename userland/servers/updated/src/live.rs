//! Updates with as few restarts as possible (ADR-0053).
//!
//! Once a new system image is installed in the spare slot, its members are
//! compared with the running slot's image. Every changed member has a
//! class: an app of the registry (the next start of the app uses the new
//! copy), a restartable service (init starts it again from the new image)
//! or anything else (the kernel, init, drivers, servers with live state:
//! the change waits for a restart). When nothing needs a restart, the
//! update is applied at once and the machine keeps running; the spare slot
//! still becomes the default at the next restart, whenever that is.

use core::fmt::Write;

use foddi_crypto::hash::{Hash, Sha256};
use foddi_slots::{Buf, Slot, Version};
use foddi_update::TarMember;
use libfoddi::fs::{FileInfo, Mount};
use libfoddi::ipc::{self, Handle};
use libfoddi::println;
use libfoddi::supervisor::{self, RESTARTABLE};
use libfoddi::syscall::{EINVAL, EIO, ENOENT};

use crate::{CHUNK, open_empty, read_text};
use libfoddi::apps::{DIR as APPS_DIR, MAX_IMAGE};

include!(concat!(env!("OUT_DIR"), "/live_apps.rs"));

/// Where a service's new image is mapped while it is read.
const IMAGE_BUF: u64 = 0x1600_0000;
/// Apps of the registry installed by a live update, one id per line, so
/// that the next system that carries them removes the copies.
pub const LIVE_LIST: &str = "/foddios/apps/live.txt";

/// Most members of a system image.
const MAX_MEMBERS: usize = 256;
/// Most changes applied without a restart.
const MAX_CHANGES: usize = 16;

#[derive(Clone, Copy)]
struct Member {
    name: [u8; 48],
    name_len: usize,
    /// Offset of the member's data in the archive.
    data: u64,
    size: u64,
}

impl Member {
    const EMPTY: Member = Member { name: [0; 48], name_len: 0, data: 0, size: 0 };

    fn name(&self) -> &str {
        core::str::from_utf8(&self.name[..self.name_len]).unwrap_or("")
    }
}

/// What a member belongs to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Class {
    /// Information only (the version line).
    Info,
    App,
    Service,
    Restart,
}

fn class_of(name: &str, bundled: &[&str]) -> Class {
    if name == "version" {
        Class::Info
    } else if LIVE_APPS.contains(&name) || bundled.contains(&name) {
        Class::App
    } else if RESTARTABLE.contains(&name) {
        Class::Service
    } else {
        Class::Restart
    }
}

/// The changes between two system images.
pub struct Plan {
    changes: [Member; MAX_CHANGES],
    classes: [Class; MAX_CHANGES],
    count: usize,
    /// A member that needs a restart (for the log), if any.
    restart: Option<Member>,
    /// How many members need a restart.
    restart_count: usize,
}

impl Plan {
    /// True when every change can be applied without a restart.
    pub fn live(&self) -> bool {
        self.restart_count == 0
    }
}

static mut OLD: [Member; MAX_MEMBERS] = [Member::EMPTY; MAX_MEMBERS];

/// The members of the archive `path` into `out`; returns how many.
fn index(sys: &mut Mount, file: &FileInfo, out: &mut [Member]) -> Result<usize, i64> {
    let mut at = 0u64;
    let mut n = 0;
    loop {
        let mut header = [0u8; 512];
        if sys.read(file, at, &mut header)? != 512 {
            return Err(EIO);
        }
        let Some(m) = TarMember::parse(&header) else { break };
        let slot = out.get_mut(n).ok_or(EINVAL)?;
        if m.name_len > slot.name.len() {
            return Err(EINVAL);
        }
        slot.name[..m.name_len].copy_from_slice(m.name());
        slot.name_len = m.name_len;
        slot.data = at + 512;
        slot.size = m.size;
        n += 1;
        at += m.next;
    }
    Ok(n)
}

/// SHA-256 of `size` bytes at `offset` of `file`.
fn hash(sys: &mut Mount, file: &FileInfo, offset: u64, size: u64) -> Result<[u8; 32], i64> {
    // SAFETY: one thread; no download is running while images are compared.
    let chunk = unsafe { &mut *core::ptr::addr_of_mut!(CHUNK) };
    let mut h = Sha256::new();
    let mut done = 0u64;
    while done < size {
        let want = ((size - done) as usize).min(chunk.len());
        let n = sys.read(file, offset + done, &mut chunk[..want])?;
        if n == 0 {
            return Err(EIO);
        }
        h.update(&chunk[..n]);
        done += n as u64;
    }
    let mut out = [0u8; 32];
    h.finish(&mut out);
    Ok(out)
}

fn image_path(slot: Slot) -> Buf<64> {
    let mut p = Buf::<64>::default();
    let _ = write!(p, "{}/initrd.tar", slot.dir());
    p
}

/// Compares the image in `new` with the one in `old`; `bundled` lists the
/// bundled apps (ADR-0052), which update like the registry's apps.
pub fn compare(sys: &mut Mount, old: Slot, new: Slot, bundled: &[&str]) -> Result<Plan, i64> {
    // SAFETY: one thread; compare is not reentrant. Kept off the stack.
    let olds = unsafe { &mut *core::ptr::addr_of_mut!(OLD) };
    let old_file = sys.open(image_path(old).as_str())?;
    let new_file = match sys.open(image_path(new).as_str()) {
        Ok(f) => f,
        Err(e) => {
            sys.close(old_file);
            return Err(e);
        }
    };
    let result = compare_files(sys, &old_file, &new_file, olds, bundled);
    sys.close(old_file);
    sys.close(new_file);
    result
}

fn compare_files(
    sys: &mut Mount,
    old_file: &FileInfo,
    new_file: &FileInfo,
    olds: &mut [Member; MAX_MEMBERS],
    bundled: &[&str],
) -> Result<Plan, i64> {
    let old_count = index(sys, old_file, olds)?;
    let mut seen = [false; MAX_MEMBERS];
    let mut plan = Plan {
        changes: [Member::EMPTY; MAX_CHANGES],
        classes: [Class::Info; MAX_CHANGES],
        count: 0,
        restart: None,
        restart_count: 0,
    };
    let mut at = 0u64;
    loop {
        let mut header = [0u8; 512];
        if sys.read(new_file, at, &mut header)? != 512 {
            return Err(EIO);
        }
        let Some(m) = TarMember::parse(&header) else { break };
        let mut member = Member::EMPTY;
        let name_len = m.name_len.min(member.name.len());
        member.name[..name_len].copy_from_slice(&m.name()[..name_len]);
        member.name_len = name_len;
        member.data = at + 512;
        member.size = m.size;
        at += m.next;
        let name = member.name();
        let same = match olds[..old_count].iter().position(|o| o.name() == name) {
            Some(i) => {
                seen[i] = true;
                let o = olds[i];
                o.size == member.size
                    && m.name_len <= member.name.len()
                    && hash(sys, old_file, o.data, o.size)?
                        == hash(sys, new_file, member.data, member.size)?
            }
            None => false,
        };
        if same {
            continue;
        }
        let class = class_of(name, bundled);
        match class {
            Class::Info => {}
            Class::Restart => {
                plan.restart_count += 1;
                plan.restart.get_or_insert(member);
            }
            Class::App | Class::Service if plan.count < MAX_CHANGES => {
                plan.changes[plan.count] = member;
                plan.classes[plan.count] = class;
                plan.count += 1;
            }
            Class::App | Class::Service => plan.restart_count += 1,
        }
    }
    // A member the new image no longer has needs a restart to go away.
    for (i, o) in olds[..old_count].iter().enumerate() {
        if !seen[i] && class_of(o.name(), bundled) != Class::Info {
            plan.restart_count += 1;
            plan.restart.get_or_insert(*o);
        }
    }
    Ok(plan)
}

/// Logs what the update changes and whether it needs a restart.
pub fn report(plan: &Plan) {
    let apps = plan.classes[..plan.count].iter().filter(|&&c| c == Class::App).count();
    let services = plan.count - apps;
    match plan.restart {
        Some(m) => println!(
            "updated: restart needed: {} part(s) of the system changed, such as {} ({apps} app(s), {services} service(s) could change live)",
            plan.restart_count,
            m.name()
        ),
        None => {
            println!("updated: no restart needed: {apps} app(s) and {services} service(s) changed")
        }
    }
}

/// Applies a plan that needs no restart (`Plan::live`): installs the
/// changed apps for their next start and restarts the changed services
/// from the image in `new`. `version` is the new system's version.
pub fn apply(
    sys: &mut Mount,
    plan: &Plan,
    new: Slot,
    version: &Version,
    supervisor_ep: Handle,
) -> Result<(), i64> {
    let file = sys.open(image_path(new).as_str())?;
    let mut result = Ok(());
    // Apps first: a service may be restarted, an app only waits for its
    // next start.
    for want in [Class::App, Class::Service] {
        for (m, _) in plan.changes[..plan.count]
            .iter()
            .zip(&plan.classes[..plan.count])
            .filter(|(_, c)| **c == want)
        {
            let r = match want {
                Class::App => install_app(sys, &file, m, version),
                _ => restart_service(sys, &file, m, supervisor_ep),
            };
            if let Err(e) = r {
                println!("updated: {} could not change live: error {e}", m.name());
                result = Err(e);
            }
        }
    }
    sys.close(file);
    result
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

/// Copies app `m` to `/system/foddios/apps/<id>/<build>.elf` and names it
/// in `current`, as a bundled app's update is installed (ADR-0052).
fn install_app(sys: &mut Mount, file: &FileInfo, m: &Member, version: &Version) -> Result<(), i64> {
    let id = m.name();
    if m.size == 0 || m.size > MAX_IMAGE {
        return Err(EINVAL);
    }
    ensure_dir(sys, APPS_DIR)?;
    let mut dir = Buf::<64>::default();
    let _ = write!(dir, "{APPS_DIR}/{id}");
    ensure_dir(sys, dir.as_str())?;
    let old = read_text::<64>(sys, current_path(id).as_str())
        .ok()
        .and_then(|t| Version::parse(t.as_str().trim()));
    let mut path = Buf::<96>::default();
    let _ = write!(path, "{APPS_DIR}/{id}/{}.elf", version.build);
    let mut out = open_empty(sys, path.as_str())?;
    // SAFETY: one thread; nothing else uses CHUNK while an app is copied.
    let chunk = unsafe { &mut *core::ptr::addr_of_mut!(CHUNK) };
    let mut done = 0u64;
    while done < m.size {
        let want = ((m.size - done) as usize).min(chunk.len());
        let n = sys.read(file, m.data + done, &mut chunk[..want])?;
        if n == 0 {
            sys.close(out);
            return Err(EIO);
        }
        sys.write_all(&mut out, done, &chunk[..n])?;
        done += n as u64;
    }
    sys.close(out);
    let mut current = Buf::<64>::default();
    let _ = writeln!(current, "{} {}", version.name(), version.build);
    sys.save(current_path(id).as_str(), current.as_bytes())?;
    if let Some(old) = old.filter(|o| o.build != version.build) {
        let mut p = Buf::<96>::default();
        let _ = write!(p, "{APPS_DIR}/{id}/{}.elf", old.build);
        let _ = sys.remove(p.as_str());
    }
    remember(sys, id);
    println!("updated: {id} updated without a restart: its next start runs {}", version.name());
    Ok(())
}

fn current_path(id: &str) -> Buf<64> {
    let mut p = Buf::<64>::default();
    let _ = write!(p, "{APPS_DIR}/{id}/current");
    p
}

/// Adds `id` to [`LIVE_LIST`].
fn remember(sys: &mut Mount, id: &str) {
    let mut text = read_text::<512>(sys, LIVE_LIST).unwrap_or_default();
    if text.as_str().lines().any(|l| l.trim() == id) {
        return;
    }
    if writeln!(text, "{id}").is_ok() {
        let _ = sys.save(LIVE_LIST, text.as_bytes());
    }
}

/// At start: removes the apps of [`LIVE_LIST`] whose copy is not newer
/// than the running system, which carries them itself now.
pub fn tidy(sys: &mut Mount, system_build: u64) {
    let Ok(text) = read_text::<512>(sys, LIVE_LIST) else { return };
    let mut keep = Buf::<512>::default();
    for id in text.as_str().lines().map(str::trim).filter(|l| !l.is_empty()) {
        let installed = read_text::<64>(sys, current_path(id).as_str())
            .ok()
            .and_then(|t| Version::parse(t.as_str().trim()));
        match installed {
            Some(v) if v.build > system_build => {
                let _ = writeln!(keep, "{id}");
            }
            Some(v) => {
                let mut p = Buf::<96>::default();
                let _ = write!(p, "{APPS_DIR}/{id}/{}.elf", v.build);
                let _ = sys.remove(p.as_str());
                let _ = sys.remove(current_path(id).as_str());
                println!("updated: {id}: the system's copy is current again");
            }
            None => {}
        }
    }
    let _ =
        if keep.len == 0 { sys.remove(LIVE_LIST) } else { sys.save(LIVE_LIST, keep.as_bytes()) };
}

/// Reads service `m` into a memory object and asks init to restart the
/// service from it.
fn restart_service(sys: &mut Mount, file: &FileInfo, m: &Member, ep: Handle) -> Result<(), i64> {
    if m.size == 0 || m.size > MAX_IMAGE {
        return Err(EINVAL);
    }
    let mem = ipc::mem_create(m.size)?;
    let read = ipc::mem_map(mem, IMAGE_BUF).and_then(|_| {
        // SAFETY: the object is mapped at IMAGE_BUF for `m.size` bytes, and
        // nothing else uses that range until the unmap below.
        let dst = unsafe { core::slice::from_raw_parts_mut(IMAGE_BUF as *mut u8, m.size as usize) };
        let mut done = 0usize;
        while done < dst.len() {
            let end = (done + 32 * 1024).min(dst.len());
            let n = sys.read(file, m.data + done as u64, &mut dst[done..end])?;
            if n == 0 {
                return Err(EIO);
            }
            done += n;
        }
        Ok(())
    });
    let _ = ipc::mem_unmap(IMAGE_BUF);
    let result = read.and_then(|_| supervisor::restart_service(ep, m.name(), mem, m.size));
    let _ = ipc::cap_close(mem);
    let pid = result?;
    println!("updated: {} restarted from its update (pid {pid}), no restart needed", m.name());
    Ok(())
}
