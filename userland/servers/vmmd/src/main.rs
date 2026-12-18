//! `vmmd`: the virtual machine manager (ADR-0015, V5).
//!
//! It keeps the list of virtual machines, each in its own folder on the
//! disk, `FoddiOS/vms/<name>/`, with its settings in `vm.cfg`:
//!
//! ```text
//! guest=test
//! switch=nat
//! memory=16
//! autostart=1
//! ```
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
//! Each start gets a new screen (a memory object, `vmsvc::VM_SCREEN`),
//! which the app shows in a window.
//!
//! Capabilities: 0 = vfs (SEND and GRANT, passed on to the monitors),
//! 1 = hypervisor, 2 = netd's endpoint (SEND and GRANT, to mint a port
//! badge per machine), 3 = its endpoint (RECV).

#![no_std]
#![no_main]

use core::fmt::Write;

use libfoddi::fs::Mount;
use libfoddi::ipc::{self, Handle, Message, rights};
use libfoddi::println;
use libfoddi::process::{self, Grant};
use libfoddi::syscall::{EBUSY, EEXIST, EINVAL, ENOENT, ENOSPC};
use libfoddi::vmsvc::*;

libfoddi::entry!(main);

const VFS: Handle = 0;
const HYPERVISOR: Handle = 1;
const NETD: Handle = 2;
const ENDPOINT: Handle = 3;

const DISK_BUF: u64 = 0x1000_0000;
/// Where the folder object for a monitor is mapped while it is filled.
const FOLDER_PAGES: u64 = 0x2000_0000;

const TOP: &str = "FoddiOS";
const DIR: &str = "FoddiOS/vms";
const FIRST_VM: u64 = 32;

struct Machine {
    info: Info,
    process: Option<Handle>,
    /// Its number while it runs.
    id: u64,
    /// Its screen since it last started (kept after it ends, so the app
    /// can still show the last picture).
    screen: Option<Handle>,
}

struct Vmmd {
    disk: Option<Mount>,
    machines: [Option<Machine>; MAX_MACHINES],
    exits: Handle,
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
/// defaults (test guest, NAT, 16 MiB, not started with FoddiOS).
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
            Some(("autostart", v)) => i.autostart = v.trim() == "1",
            _ => {}
        }
    }
    i
}

fn valid(info: &Info) -> bool {
    valid_name(info.name()) && (MIN_MEMORY_MIB..=MAX_MEMORY_MIB).contains(&info.memory_mib)
}

impl Vmmd {
    fn count(&self) -> usize {
        self.machines.iter().take_while(|m| m.is_some()).count()
    }

    fn get(&mut self, index: u64) -> Result<&mut Machine, i64> {
        self.machines.get_mut(index as usize).and_then(Option::as_mut).ok_or(EINVAL)
    }

    fn find(&self, name: &str) -> Option<usize> {
        self.machines.iter().position(|m| m.as_ref().is_some_and(|m| m.info.name() == name))
    }

    /// Puts a machine into the list, keeping it sorted by name (ASCII,
    /// ignoring case). Returns its index.
    fn insert(&mut self, info: Info) -> Result<usize, i64> {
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
        self.machines[at] = Some(Machine { info, process: None, id: 0, screen: None });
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
        for info in found.into_iter().flatten() {
            let _ = self.insert(info);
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
        let mut text = Buf::<128>::new();
        let _ = write!(
            text,
            "guest={}\nswitch={}\nmemory={}\nautostart={}\n",
            info.guest.name(),
            info.switch.name(),
            info.memory_mib,
            info.autostart as u8
        );
        disk.save(config_path(info.name()).as_str(), text.as_str().as_bytes())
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
        if m.process.is_some() {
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
        let screen = ipc::mem_create(SCREEN_BYTES)?;
        let grants = [
            Grant::all(HYPERVISOR),
            Grant::only(VFS, rights::SEND),
            Grant::only(port, rights::SEND),
            Grant::all(obj),
            Grant::all(screen),
        ];
        let mode = info.guest.code() | (info.memory_mib as u64) << 8;
        let r = process::spawn("vmm", &grants, [id, mode, info.switch.code(), 0]);
        let _ = ipc::cap_close(port);
        let _ = ipc::cap_close(obj);
        let p = match r {
            Ok(p) => p,
            Err(e) => {
                let _ = ipc::cap_close(screen);
                return Err(e);
            }
        };
        if let Some(old) = m.screen.replace(screen) {
            let _ = ipc::cap_close(old);
        }
        let _ = process::watch(p, exits, 1 << index);
        m.process = Some(p);
        m.id = id;
        m.info.state = State::Running;
        m.info.exit_code = 0;
        println!(
            "vmmd: started '{}' as vm{id} ({} guest, {}, {} MiB, pid {})",
            info.name(),
            info.guest.name(),
            switch_label(info.switch),
            info.memory_mib,
            process::pid(p)
        );
        Ok(())
    }

    fn stop(&mut self, index: usize) -> Result<(), i64> {
        let m = self.get(index as u64)?;
        let Some(p) = m.process.take() else { return Ok(()) };
        let _ = process::terminate(p, 0);
        let _ = ipc::cap_close(p);
        m.info.state = State::Off;
        println!("vmmd: stopped '{}'", m.info.name());
        Ok(())
    }

    /// Notes the monitors that ended.
    fn reap(&mut self) {
        for m in self.machines.iter_mut().flatten() {
            let Some(p) = m.process else { continue };
            let Some(code) = process::exit_code(p) else { continue };
            let _ = ipc::cap_close(p);
            m.process = None;
            m.info.exit_code = code as i32;
            m.info.state = if code == 0 { State::Off } else { State::Failed };
            println!("vmmd: '{}' ended (exit code {code})", m.info.name());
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
                info.exit_code = 0;
                self.save(&info)?;
                let at = self.insert(info)?;
                println!(
                    "vmmd: created '{}' ({} guest, {}, {} MiB{})",
                    info.name(),
                    info.guest.name(),
                    switch_label(info.switch),
                    info.memory_mib,
                    if info.autostart { ", starts with FoddiOS" } else { "" }
                );
                reply.data[0] = at as u64;
                Ok(())
            }
            VM_SET => {
                let info = Info::decode(msg).ok_or(EINVAL)?;
                if !valid(&info) {
                    return Err(EINVAL);
                }
                let at = self.find(info.name()).ok_or(EINVAL)?;
                if self.get(at as u64)?.process.is_some() {
                    return Err(EBUSY);
                }
                self.save(&info)?;
                let m = self.get(at as u64)?;
                let (state, code) = (m.info.state, m.info.exit_code);
                m.info = info;
                m.info.state = state;
                m.info.exit_code = code;
                println!("vmmd: settings of '{}' saved", info.name());
                Ok(())
            }
            VM_START => self.start(msg.data[0] as usize),
            VM_STOP => self.stop(msg.data[0] as usize),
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

fn main() -> i32 {
    let Ok(exits) = ipc::notify_create() else { return 1 };
    if ipc::notify_bind(ENDPOINT, exits).is_err() {
        return 1;
    }
    let mut d = Vmmd {
        disk: Mount::connect(VFS, "disk", DISK_BUF).ok(),
        machines: [const { None }; MAX_MACHINES],
        exits,
    };
    d.load();
    let n = d.count();
    println!("vmmd: ready, {n} machine(s)");
    for i in 0..n {
        if let Some(m) = &d.machines[i] {
            println!(
                "vmmd: machine '{}': {} guest, {}, {} MiB{}",
                m.info.name(),
                m.info.guest.name(),
                switch_label(m.info.switch),
                m.info.memory_mib,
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
