//! `vmmd`: the virtual machine manager (ADR-0015, V5).
//!
//! It keeps the list of virtual machines, each in its own folder on the
//! disk, `FoddiOS/vms/<name>/`, with its settings in `vm.cfg`:
//!
//! ```text
//! guest=test
//! switch=nat
//! memory=16
//! cpus=1
//! autostart=1
//! ```
//!
//! A machine that is off can have a snapshot in its folder, a copy of its
//! disk and settings to go back to (`snapshot.rs`).
//!
//! A Linux guest's files (`bzImage`, `initramfs.gz`, `disk.img`, ...) are
//! in the same folder. To run a machine, `vmmd` starts one `vmm`, with the
//! hypervisor, the vfs, its own port on netd's virtual switch and the
//! folder's path. A machine that should start with FoddiOS is started
//! when `vmmd` starts, so a server without a desktop runs its machines.
//! The Virtual machines app lists, creates, changes, starts and stops
//! machines through `libfoddi::vmsvc`.
//!
//! A running machine gets the first free number from 32 up: as `vm<N>`
//! it has MAC address `02:fd:00:00:00:<N>` and netd badge `0x100 + N`, so
//! it never meets the boot tests' machines (1 to 31).
//!
//! Each machine that has run has a screen (a memory object,
//! `vmsvc::VM_SCREEN`), which the app shows in a window. Each start gets a
//! new notification and key ring, through which `vmmd` passes on the keys typed in that window and the
//! power button. A guest that asks for a restart gets a new monitor.
//!
//! Capabilities: 0 = vfs (SEND and GRANT, passed on to the monitors),
//! 1 = hypervisor, 2 = netd's endpoint (SEND and GRANT, to mint a port
//! badge per machine), 3 = its endpoint (RECV).

#![no_std]
#![no_main]

use core::fmt::Write;

use libfoddi::fs::{BUF_SIZE, Mount};
use libfoddi::ipc::{self, Handle, Message, rights};
use libfoddi::println;
use libfoddi::process::{self, Grant};
use libfoddi::syscall::{EBUSY, EEXIST, EINVAL, ENOENT, ENOSPC};
use libfoddi::vmsvc::*;

mod snapshot;

libfoddi::entry!(main);

const VFS: Handle = 0;
const HYPERVISOR: Handle = 1;
const NETD: Handle = 2;
const ENDPOINT: Handle = 3;

const DISK_BUF: u64 = 0x1000_0000;
/// Where the folder object for a monitor is mapped while it is filled.
const FOLDER_PAGES: u64 = 0x2000_0000;

/// The key rings of running machines, one page each, by machine number.
const KEYS_AT: u64 = 0x3000_0000;

const TOP: &str = "FoddiOS";
const DIR: &str = "FoddiOS/vms";
const FIRST_VM: u64 = 32;
/// A guest that asks for a restart sooner than this after its start is
/// taken to be failing over and over, and stays off.
const MIN_RUN_MS: u64 = 3000;
/// On `exits`, whose bits below this one are the machines': a piece of a
/// snapshot's copy is due.
const COPY_STEP: u64 = 1 << 40;

struct Machine {
    info: Info,
    process: Option<Handle>,
    /// Its number while it runs.
    id: u64,
    /// Its screen, once it has run (kept after it ends, so the app can
    /// still show the last picture).
    screen: Option<Handle>,
    /// Its monitor's notification while it runs; its key ring is then
    /// mapped at `keys_at(id)`.
    control: Option<Handle>,
    /// When it last started, in ms since boot.
    started: u64,
}

impl Machine {
    fn new(info: Info) -> Machine {
        Machine { info, process: None, id: 0, screen: None, control: None, started: 0 }
    }

    /// Runs, or its disk is being copied: it can neither start nor change.
    fn busy(&self) -> bool {
        self.process.is_some() || self.info.copying.is_some()
    }

    /// Forgets a monitor that ended.
    fn ended(&mut self, state: State, exit_code: i32) {
        if let Some(p) = self.process.take() {
            let _ = ipc::cap_close(p);
        }
        if let Some(n) = self.control.take() {
            let _ = ipc::cap_close(n);
            let _ = ipc::mem_unmap(keys_at(self.id));
        }
        self.info.state = state;
        self.info.stopping = false;
        self.info.exit_code = exit_code;
    }
}

fn keys_at(id: u64) -> u64 {
    KEYS_AT + (id - FIRST_VM) * 4096
}

struct Vmmd {
    disk: Option<Mount>,
    machines: [Option<Machine>; MAX_MACHINES],
    exits: Handle,
    /// The disk copy under way and what it is for. The machine's `copying`
    /// is set meanwhile.
    copy: Option<(snapshot::Copy, snapshot::Way)>,
    /// The bytes on their way from one file to the other.
    piece: &'static mut [u8; BUF_SIZE],
}

/// A short text buffer (paths, settings files).
struct Buf<const N: usize> {
    b: [u8; N],
    n: usize,
}

impl<const N: usize> Buf<N> {
    fn new() -> Self {
        Buf { b: [0; N], n: 0 }
    }
    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.b[..self.n]).unwrap_or("")
    }
}

impl<const N: usize> Write for Buf<N> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let k = s.len().min(N - self.n);
        self.b[self.n..self.n + k].copy_from_slice(&s.as_bytes()[..k]);
        self.n += k;
        if k < s.len() { Err(core::fmt::Error) } else { Ok(()) }
    }
}

fn folder(name: &str) -> Buf<80> {
    let mut p = Buf::new();
    let _ = write!(p, "{DIR}/{name}");
    p
}

fn config_path(name: &str) -> Buf<96> {
    let mut p = Buf::new();
    let _ = write!(p, "{DIR}/{name}/vm.cfg");
    p
}

fn switch_label(s: Switch) -> &'static str {
    match s {
        Switch::External => "external switch",
        Switch::Internal => "internal switch",
        Switch::Nat => "NAT switch",
    }
}

/// Reads `vm.cfg`; unknown lines are ignored, missing ones keep the
/// defaults (test guest, NAT, 16 MiB, one processor, not started with FoddiOS).
fn parse(name: &str, text: &str) -> Info {
    let mut i = Info::new(name, Guest::Test, Switch::Nat, MIN_MEMORY_MIB);
    for line in text.lines() {
        match line.trim().split_once('=') {
            Some(("guest", v)) => i.guest = Guest::by_name(v.trim()).unwrap_or(i.guest),
            Some(("switch", v)) => i.switch = Switch::by_name(v.trim()).unwrap_or(i.switch),
            Some(("memory", v)) => {
                if let Ok(m) = v.trim().parse::<u32>() {
                    i.memory_mib = m.clamp(MIN_MEMORY_MIB, MAX_MEMORY_MIB);
                }
            }
            Some(("cpus", v)) => {
                if let Ok(n) = v.trim().parse::<u32>() {
                    i.cpus = n.clamp(1, MAX_CPUS);
                }
            }
            Some(("autostart", v)) => i.autostart = v.trim() == "1",
            _ => {}
        }
    }
    i
}

/// The contents of `vm.cfg` for `info`.
fn settings(info: &Info) -> Buf<128> {
    let mut text = Buf::new();
    let _ = write!(
        text,
        "guest={}\nswitch={}\nmemory={}\ncpus={}\nautostart={}\n",
        info.guest.name(),
        info.switch.name(),
        info.memory_mib,
        info.cpus,
        info.autostart as u8
    );
    text
}

fn valid(info: &Info) -> bool {
    valid_name(info.name())
        && (MIN_MEMORY_MIB..=MAX_MEMORY_MIB).contains(&info.memory_mib)
        && (1..=MAX_CPUS).contains(&info.cpus)
}

impl Vmmd {
    fn count(&self) -> usize {
        self.machines.iter().take_while(|m| m.is_some()).count()
    }

    fn get(&mut self, index: u64) -> Result<&mut Machine, i64> {
        self.machines.get_mut(index as usize).and_then(Option::as_mut).ok_or(EINVAL)
    }

    /// The machine called `name`; upper and lower case are the same, as in
    /// the names of the folders.
    fn find(&self, name: &str) -> Option<usize> {
        self.machines
            .iter()
            .position(|m| m.as_ref().is_some_and(|m| m.info.name().eq_ignore_ascii_case(name)))
    }

    /// Puts a machine into the list, keeping it sorted by name (ASCII,
    /// ignoring case). Returns its index.
    fn insert(&mut self, machine: Machine) -> Result<usize, i64> {
        let info = machine.info;
        let n = self.count();
        if n == MAX_MACHINES {
            return Err(ENOSPC);
        }
        let key = |s: &str| {
            let mut k = [0u8; NAME_MAX];
            for (o, b) in k.iter_mut().zip(s.bytes()) {
                *o = b.to_ascii_lowercase();
            }
            k
        };
        let at = (0..n)
            .find(|&i| {
                self.machines[i].as_ref().is_some_and(|m| key(m.info.name()) > key(info.name()))
            })
            .unwrap_or(n);
        // Machines move: running ones keep their monitor, whose exit bit
        // follows the slot, so they are watched again below.
        for i in (at..n).rev() {
            self.machines[i + 1] = self.machines[i].take();
        }
        self.machines[at] = Some(machine);
        self.rewatch();
        Ok(at)
    }

    fn rewatch(&mut self) {
        for (i, m) in self.machines.iter().enumerate() {
            if let Some(Machine { process: Some(p), .. }) = m {
                let _ = process::watch(*p, self.exits, 1 << i);
            }
        }
    }

    fn load(&mut self) {
        let Some(disk) = self.disk.as_mut() else {
            println!("vmmd: no disk, no machines");
            return;
        };
        let Ok(dir) = disk.open(DIR) else { return };
        let mut found = [const { None::<Info> }; MAX_MACHINES];
        let mut count = 0;
        let mut index = 0;
        while let Ok(Some(e)) = disk.read_dir(&dir, index) {
            index += 1;
            if !e.is_dir || !valid_name(e.name()) || count == MAX_MACHINES {
                continue;
            }
            let path = config_path(e.name());
            let Ok(f) = disk.open(path.as_str()) else { continue };
            let mut buf = [0u8; 256];
            let n = disk.read(&f, 0, &mut buf).unwrap_or(0);
            disk.close(f);
            found[count] = Some(parse(e.name(), core::str::from_utf8(&buf[..n]).unwrap_or("")));
            count += 1;
        }
        disk.close(dir);
        for info in found.iter_mut().flatten() {
            snapshot::repair(disk, info.name());
            info.snapshot = snapshot::exists(disk, info.name());
        }
        for info in found.into_iter().flatten() {
            let _ = self.insert(Machine::new(info));
        }
    }

    fn save(&mut self, info: &Info) -> Result<(), i64> {
        let disk = self.disk.as_mut().ok_or(EINVAL)?;
        for dir in [TOP, DIR, folder(info.name()).as_str()] {
            if disk.open(dir).map(|f| disk.close(f)).is_err() {
                let f = disk.create(dir, true)?;
                disk.close(f);
            }
        }
        disk.save(config_path(info.name()).as_str(), settings(info).as_str().as_bytes())
    }

    /// Takes, goes back to or deletes the snapshot of a machine that is off.
    fn snapshot(&mut self, index: u64, what: u64) -> Result<(), i64> {
        let copying = self.copy.is_some();
        let m = self.get(index)?;
        if m.process.is_some() || copying {
            return Err(EBUSY);
        }
        let info = m.info;
        if what != SNAPSHOT_TAKE && !info.snapshot {
            return Err(ENOENT);
        }
        let disk = self.disk.as_mut().ok_or(EINVAL)?;
        if what == SNAPSHOT_GO_BACK && !snapshot::exists(disk, info.name()) {
            // Half deleted: it must not replace the machine's disk.
            return Err(ENOENT);
        }
        let way = match what {
            SNAPSHOT_TAKE => snapshot::Way::Take,
            SNAPSHOT_GO_BACK => snapshot::Way::GoBack,
            SNAPSHOT_DELETE => {
                let result = snapshot::delete(disk, info.name());
                // After an error something may be left: Delete stays there.
                self.get(index)?.info.snapshot = result.is_err();
                match result {
                    Ok(()) => println!("vmmd: deleted the snapshot of '{}'", info.name()),
                    Err(e) => {
                        println!("vmmd: cannot delete the snapshot of '{}': error {e}", info.name())
                    }
                }
                return result;
            }
            _ => return Err(EINVAL),
        };
        match snapshot::start(disk, info.name(), way)? {
            // A machine without a disk: only the settings.
            None => self.copied(index as usize, way),
            Some(copy) => {
                self.copy = Some((copy, way));
                let info = &mut self.get(index)?.info;
                info.percent = 0;
                info.copy_failed = false;
                info.copying = Some(match way {
                    snapshot::Way::Take => Copying::Taking,
                    snapshot::Way::GoBack => Copying::GoingBack,
                });
                ipc::notify_signal(self.exits, COPY_STEP)
            }
        }
    }

    /// Copies the next piece. The step after it comes through a timer, so
    /// that clients are answered in between.
    fn copy_step(&mut self) {
        let Some(i) =
            self.machines.iter().position(|m| m.as_ref().is_some_and(|m| m.info.copying.is_some()))
        else {
            return;
        };
        let (Some((mut copy, way)), Some(disk), Some(m)) =
            (self.copy.take(), self.disk.as_mut(), self.machines[i].as_mut())
        else {
            return;
        };
        let step = copy.step(disk, self.piece);
        m.info.percent = copy.percent() as u8;
        if step == Ok(false) && ipc::notify_after(self.exits, COPY_STEP, 1).is_ok() {
            self.copy = Some((copy, way));
            return;
        }
        m.info.copying = None;
        let name = m.info;
        let result = copy
            .end(disk, name.name(), way, step == Ok(true))
            .and(step.map(|_| ()))
            .and_then(|_| self.copied(i, way));
        if let Err(e) = result {
            println!("vmmd: the snapshot copy of '{}' failed: error {e}", name.name());
            if let Some(m) = self.machines[i].as_mut() {
                m.info.copy_failed = true;
            }
        }
    }

    /// The disk is copied: the settings follow.
    fn copied(&mut self, index: usize, way: snapshot::Way) -> Result<(), i64> {
        let mut info = self.get(index as u64)?.info;
        let disk = self.disk.as_mut().ok_or(EINVAL)?;
        let path = snapshot::path(info.name(), snapshot::SETTINGS);
        match way {
            snapshot::Way::Take => {
                disk.save(path.as_str(), settings(&info).as_str().as_bytes())?;
                info.snapshot = true;
                println!("vmmd: took a snapshot of '{}'", info.name());
            }
            snapshot::Way::GoBack => {
                let mut buf = [0u8; 256];
                let n = disk.read_file(path.as_str(), &mut buf)?;
                let mut old = parse(info.name(), core::str::from_utf8(&buf[..n]).unwrap_or(""));
                old.snapshot = true;
                info = old;
                self.save(&info)?;
                println!("vmmd: '{}' is back at its snapshot", info.name());
            }
        }
        self.get(index as u64)?.info = info;
        Ok(())
    }

    fn start(&mut self, index: usize) -> Result<(), i64> {
        let exits = self.exits;
        let used = |id: u64, ms: &[Option<Machine>]| {
            ms.iter().flatten().any(|m| m.process.is_some() && m.id == id)
        };
        let id = (FIRST_VM..FIRST_VM + MAX_MACHINES as u64)
            .find(|&id| !used(id, &self.machines))
            .ok_or(ENOSPC)?;
        let m = self.get(index as u64)?;
        if m.busy() {
            return Err(EBUSY);
        }
        let info = m.info;
        // The folder's path, for the monitor (NUL-terminated), on a page
        // of its own while vmmd fills it.
        let page = FOLDER_PAGES;
        let obj = ipc::mem_create(4096)?;
        ipc::mem_map(obj, page)?;
        let path = folder(info.name());
        // SAFETY: the page was just mapped writable at `page`; the path is
        // shorter than a page and the page is zeroed, so it ends with NUL.
        unsafe {
            core::ptr::copy_nonoverlapping(path.as_str().as_ptr(), page as *mut u8, path.n);
        }
        let _ = ipc::mem_unmap(page);
        let port = ipc::cap_mint(NETD, rights::SEND | rights::GRANT, 0x100 + id)?;
        // The same screen each time (the monitor clears it), so a window
        // that shows it goes on across a restart.
        let screen = match m.screen {
            Some(s) => s,
            None => *m.screen.insert(ipc::mem_create(SCREEN_BYTES)?),
        };
        let control = ipc::notify_create()?;
        let keys = ipc::mem_create(4096)?;
        ipc::mem_map(keys, keys_at(id))?;
        let grants = [
            Grant::all(HYPERVISOR),
            Grant::only(VFS, rights::SEND),
            Grant::only(port, rights::SEND),
            Grant::all(obj),
            Grant::all(screen),
            Grant::all(control),
            Grant::all(keys),
        ];
        let mode = info.guest.code() | (info.memory_mib as u64) << 8 | (info.cpus as u64) << 24;
        let r = process::spawn("vmm", &grants, [id, mode, info.switch.code(), 0]);
        let _ = ipc::cap_close(port);
        let _ = ipc::cap_close(obj);
        let _ = ipc::cap_close(keys);
        let p = match r {
            Ok(p) => p,
            Err(e) => {
                let _ = ipc::cap_close(control);
                let _ = ipc::mem_unmap(keys_at(id));
                return Err(e);
            }
        };
        let _ = process::watch(p, exits, 1 << index);
        m.process = Some(p);
        m.id = id;
        m.control = Some(control);
        m.started = libfoddi::syscall::uptime_ms();
        m.info.state = State::Running;
        m.info.copy_failed = false;
        m.info.exit_code = 0;
        println!(
            "vmmd: started '{}' as vm{id} ({} guest, {}, {} MiB, {} processor(s), pid {})",
            info.name(),
            info.guest.name(),
            switch_label(info.switch),
            info.memory_mib,
            info.cpus,
            process::pid(p)
        );
        Ok(())
    }

    fn stop(&mut self, index: usize) -> Result<(), i64> {
        let m = self.get(index as u64)?;
        let Some(p) = m.process else { return Ok(()) };
        let _ = process::terminate(p, 0);
        m.ended(State::Off, 0);
        println!("vmmd: stopped '{}'", m.info.name());
        Ok(())
    }

    /// Presses the machine's power button.
    fn shut_down(&mut self, index: u64) -> Result<(), i64> {
        let m = self.get(index)?;
        let control = m.control.ok_or(EINVAL)?;
        if m.info.guest == Guest::Test {
            return Err(EINVAL);
        }
        ipc::notify_signal(control, WAKE_POWER)?;
        m.info.stopping = true;
        println!("vmmd: asked '{}' to shut down", m.info.name());
        Ok(())
    }

    fn key(&mut self, index: u64, key: u32) -> Result<(), i64> {
        let m = self.get(index)?;
        let control = m.control.ok_or(EINVAL)?;
        // SAFETY: with `control` the machine's key ring is mapped at
        // `keys_at(id)`; KeyRing is made of atomics, valid for any bytes.
        let ring = unsafe { &*(keys_at(m.id) as *const KeyRing) };
        if !ring.push(key) {
            return Err(EBUSY);
        }
        ipc::notify_signal(control, WAKE_KEYS)
    }

    /// Renames a machine that is off, and its folder. Returns its new
    /// index (the list is kept in name order).
    fn rename(&mut self, index: u64, name: &str) -> Result<usize, i64> {
        if !valid_name(name) {
            return Err(EINVAL);
        }
        let m = self.get(index)?;
        if m.busy() {
            return Err(EBUSY);
        }
        let old = m.info;
        if old.name() == name {
            return Ok(index as usize);
        }
        if self.find(name).is_some_and(|i| i != index as usize) {
            return Err(EEXIST);
        }
        let disk = self.disk.as_mut().ok_or(EINVAL)?;
        disk.rename(folder(old.name()).as_str(), folder(name).as_str())?;
        let mut machine = self.machines[index as usize].take().ok_or(EINVAL)?;
        self.machines[index as usize..].rotate_left(1);
        machine.info.set_name(name);
        println!("vmmd: '{}' is now '{name}'", old.name());
        self.insert(machine)
    }

    /// Notes the monitors that ended, and starts again the machines whose
    /// guest asked for a restart.
    fn reap(&mut self) {
        for i in 0..MAX_MACHINES {
            let Some(m) = self.machines[i].as_mut() else { continue };
            let Some(code) = m.process.and_then(process::exit_code) else { continue };
            let code = code as i32;
            let ran = libfoddi::syscall::uptime_ms().saturating_sub(m.started);
            let restart = code == EXIT_RESTART && ran >= MIN_RUN_MS;
            m.ended(if code == 0 || restart { State::Off } else { State::Failed }, code);
            println!("vmmd: '{}' ended (exit code {code})", m.info.name());
            if restart && let Err(e) = self.start(i) {
                println!("vmmd: cannot restart machine {i}: error {e}");
            }
        }
    }

    fn request(&mut self, msg: &Message, reply: &mut Message) -> Result<(), i64> {
        match msg.label {
            VM_COUNT => {
                reply.data[0] = self.count() as u64;
                Ok(())
            }
            VM_INFO => {
                self.get(msg.data[0])?.info.encode(reply);
                Ok(())
            }
            VM_CREATE => {
                let mut info = Info::decode(msg).ok_or(EINVAL)?;
                if !valid(&info) {
                    return Err(EINVAL);
                }
                if self.find(info.name()).is_some() {
                    return Err(EEXIST);
                }
                if self.count() == MAX_MACHINES {
                    return Err(ENOSPC);
                }
                info.state = State::Off;
                info.stopping = false;
                info.exit_code = 0;
                info.snapshot = false;
                info.copying = None;
                info.copy_failed = false;
                self.save(&info)?;
                let at = self.insert(Machine::new(info))?;
                println!(
                    "vmmd: created '{}' ({} guest, {}, {} MiB, {} processor(s){})",
                    info.name(),
                    info.guest.name(),
                    switch_label(info.switch),
                    info.memory_mib,
                    info.cpus,
                    if info.autostart { ", starts with FoddiOS" } else { "" }
                );
                reply.data[0] = at as u64;
                Ok(())
            }
            VM_SET => {
                let mut info = Info::decode(msg).ok_or(EINVAL)?;
                if !valid(&info) {
                    return Err(EINVAL);
                }
                let at = self.find(info.name()).ok_or(EINVAL)?;
                info.stopping = false;
                if self.get(at as u64)?.busy() {
                    return Err(EBUSY);
                }
                self.save(&info)?;
                let m = self.get(at as u64)?;
                info.state = m.info.state;
                info.exit_code = m.info.exit_code;
                info.snapshot = m.info.snapshot;
                info.copying = None;
                info.copy_failed = false;
                m.info = info;
                println!("vmmd: settings of '{}' saved", info.name());
                Ok(())
            }
            VM_START => self.start(msg.data[0] as usize),
            VM_STOP => self.stop(msg.data[0] as usize),
            VM_SNAPSHOT => self.snapshot(msg.data[0], msg.data[1]),
            VM_SHUTDOWN => self.shut_down(msg.data[0]),
            VM_KEY => self.key(msg.data[0], msg.data[1] as u32),
            VM_RENAME => {
                let (name, n) = decode_name(msg);
                let name = core::str::from_utf8(&name[..n]).map_err(|_| EINVAL)?;
                reply.data[0] = self.rename(msg.data[0], name)? as u64;
                Ok(())
            }
            VM_SCREEN => {
                let screen = self.get(msg.data[0])?.screen.ok_or(ENOENT)?;
                // A copy the client can only read; the reply hands it over
                // and `main` closes vmmd's handle of it.
                reply.cap = ipc::cap_dup(screen, rights::READ | rights::GRANT)? as u64;
                Ok(())
            }
            _ => Err(EINVAL),
        }
    }
}

static mut PIECE: [u8; BUF_SIZE] = [0; BUF_SIZE];

fn main() -> i32 {
    let Ok(exits) = ipc::notify_create() else { return 1 };
    if ipc::notify_bind(ENDPOINT, exits).is_err() {
        return 1;
    }
    let mut d = Vmmd {
        disk: Mount::connect(VFS, "disk", DISK_BUF).ok(),
        machines: [const { None }; MAX_MACHINES],
        exits,
        copy: None,
        // SAFETY: `main` runs once and only takes this one reference.
        piece: unsafe { &mut *core::ptr::addr_of_mut!(PIECE) },
    };
    d.load();
    let n = d.count();
    println!("vmmd: ready, {n} machine(s)");
    for i in 0..n {
        if let Some(m) = &d.machines[i] {
            println!(
                "vmmd: machine '{}': {} guest, {}, {} MiB, {} processor(s){}",
                m.info.name(),
                m.info.guest.name(),
                switch_label(m.info.switch),
                m.info.memory_mib,
                m.info.cpus,
                if m.info.autostart { ", starts with FoddiOS" } else { "" }
            );
        }
    }
    for i in 0..n {
        if d.machines[i].as_ref().is_some_and(|m| m.info.autostart)
            && let Err(e) = d.start(i)
        {
            println!("vmmd: cannot start machine {i}: error {e}");
        }
    }
    let mut msg = Message::new(0);
    loop {
        let Ok(token) = ipc::recv(ENDPOINT, &mut msg) else { return 1 };
        if msg.label == ipc::NOTIFICATION {
            d.reap();
            if msg.data[0] & COPY_STEP != 0 {
                d.copy_step();
            }
            continue;
        }
        let mut reply = Message::new(0);
        if let Err(e) = d.request(&msg, &mut reply) {
            reply = Message::new(e as u64);
        }
        let _ = ipc::reply(token, &reply);
        if reply.cap != ipc::NO_CAP {
            let _ = ipc::cap_close(reply.cap as Handle);
        }
        // A capability a client sent along is not used.
        if msg.cap != ipc::NO_CAP {
            let _ = ipc::cap_close(msg.cap as Handle);
        }
    }
}
