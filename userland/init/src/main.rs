//! `init`: the first user program and the system supervisor.
//!
//! The kernel gives init the root capabilities (see `start_init` in the
//! kernel): 0 framebuffer, 1 keyboard I/O ports, 2 keyboard IRQ, 3 PCI
//! configuration ports, 4 all I/O ports, 5 the initrd, 6 MSI allocation,
//! 7 device memory. Init creates the IPC endpoints that connect the
//! services, starts every service with only the capabilities it needs, and
//! restarts a service when it exits or crashes.

#![no_std]
#![no_main]

use libfoddi::ipc::{self, Handle, rights};
use libfoddi::println;
use libfoddi::process::{self, Grant};

libfoddi::entry!(main);

const FRAMEBUFFER: Handle = 0;
const KBD_PORTS: Handle = 1;
const KBD_IRQ: Handle = 2;
const PCI_PORTS: Handle = 3;
const ALL_PORTS: Handle = 4;
const INITRD: Handle = 5;
const IRQ_CONTROL: Handle = 6;
const DEVICE_MEMORY: Handle = 7;

/// Give up on a service after this many restarts.
const MAX_RESTARTS: u32 = 5;

struct Service {
    name: &'static str,
    grants: [Option<Grant>; 8],
    args: [u64; 4],
    /// Restart when it exits (false for one-shot tasks).
    keep_alive: bool,
    process: Option<Handle>,
    restarts: u32,
}

impl Service {
    fn new(name: &'static str, list: &[Grant], args: [u64; 4], keep_alive: bool) -> Service {
        let mut grants = [None; 8];
        for (slot, g) in grants.iter_mut().zip(list) {
            *slot = Some(*g);
        }
        Service { name, grants, args, keep_alive, process: None, restarts: 0 }
    }

    fn start(&mut self, events: Handle, bit: u64) -> bool {
        let mut grants = [Grant::all(0); 8];
        let mut n = 0;
        for g in self.grants.iter().flatten() {
            grants[n] = *g;
            n += 1;
        }
        match process::spawn(self.name, &grants[..n], self.args) {
            Ok(p) => {
                let _ = process::watch(p, events, bit);
                self.process = Some(p);
                true
            }
            Err(e) => {
                println!("init: cannot start {}: error {e}", self.name);
                false
            }
        }
    }
}

fn main() -> i32 {
    let [width, height, pitch, shifts] = libfoddi::start_args();
    let crash_test = shifts & (1 << 63) != 0;
    let net_test = shifts & (1 << 62) != 0;
    let shifts = shifts & !(3 << 62);
    println!("init: starting system services");

    let console_ep = ipc::endpoint_create().expect("init: endpoint");
    let events = ipc::notify_create().expect("init: notification");
    // Storage: devmgr -> block driver <- fat <- vfs <- clients.
    let block_ep = ipc::endpoint_create().expect("init: endpoint");
    let initfs_ep = ipc::endpoint_create().expect("init: endpoint");
    let fat_ep = ipc::endpoint_create().expect("init: endpoint");
    let vfs_ep = ipc::endpoint_create().expect("init: endpoint");

    // Network: devmgr -> NIC driver <- netd <- clients. The driver signals
    // netd's event notification when frames arrive.
    let nic_ep = ipc::endpoint_create().expect("init: endpoint");
    let netd_ep = ipc::endpoint_create().expect("init: endpoint");
    let net_events = ipc::notify_create().expect("init: notification");
    let net_client = ipc::cap_mint(netd_ep, rights::SEND | rights::GRANT, 1).expect("init: mint");

    let mut services = [
        Service::new(
            "console",
            &[
                Grant::only(console_ep, rights::RECV),
                Grant::only(FRAMEBUFFER, rights::READ | rights::WRITE),
            ],
            [width, height, pitch, shifts],
            true,
        ),
        Service::new(
            "kbd",
            &[
                Grant::only(KBD_PORTS, rights::READ | rights::WRITE),
                Grant::all(KBD_IRQ),
                Grant::only(console_ep, rights::SEND),
            ],
            // In the crash test the first keyboard driver crashes on purpose.
            [u64::from(crash_test), 0, 0, 0],
            true,
        ),
        Service::new(
            "devmgr",
            &[
                Grant::only(PCI_PORTS, rights::READ | rights::WRITE),
                Grant::all(ALL_PORTS),
                Grant::all(block_ep),
                Grant::all(IRQ_CONTROL),
                Grant::all(DEVICE_MEMORY),
                Grant::all(nic_ep),
                Grant::only(net_events, rights::SEND | rights::GRANT),
            ],
            [0; 4],
            false,
        ),
        Service::new(
            "initfs",
            &[Grant::only(initfs_ep, rights::RECV), Grant::only(INITRD, rights::READ)],
            [0; 4],
            true,
        ),
        // Exits when there is no FAT32 disk; nothing to restart then.
        Service::new(
            "fat",
            &[Grant::only(fat_ep, rights::RECV), Grant::only(block_ep, rights::SEND)],
            [0; 4],
            false,
        ),
        Service::new(
            "vfs",
            &[Grant::only(vfs_ep, rights::RECV), Grant::all(initfs_ep), Grant::all(fat_ep)],
            [0; 4],
            true,
        ),
        // Exits when there is no network card.
        Service::new(
            "netd",
            &[
                Grant::only(netd_ep, rights::RECV),
                Grant::only(nic_ep, rights::SEND),
                Grant::all(net_events),
            ],
            [0; 4],
            false,
        ),
        Service::new("fs-check", &[Grant::only(vfs_ep, rights::SEND)], [0; 4], false),
        Service::new("net-check", &[Grant::all(net_client)], [u64::from(net_test), 0, 0, 0], false),
    ];
    if width == 0 {
        // No framebuffer: no console server.
        services[0].keep_alive = false;
    }

    for (i, s) in services.iter_mut().enumerate() {
        if s.name == "console" && width == 0 {
            continue;
        }
        if s.start(events, 1 << i) {
            println!("init: started {} (pid {})", s.name, process::pid(s.process.unwrap()));
        }
    }
    // Later starts of the keyboard driver are normal ones.
    services[1].args[0] = 0;
    println!("init: all services running");

    loop {
        let Ok(bits) = ipc::notify_wait(events) else { return 1 };
        for (i, s) in services.iter_mut().enumerate() {
            if bits & (1 << i) == 0 {
                continue;
            }
            let Some(p) = s.process.take() else { continue };
            let code = process::exit_code(p).unwrap_or(0);
            let pid = process::pid(p);
            let _ = ipc::cap_close(p);
            if !s.keep_alive {
                println!("init: {} (pid {pid}) finished with code {code}", s.name);
                continue;
            }
            println!("init: {} (pid {pid}) exited with code {code}", s.name);
            if s.restarts >= MAX_RESTARTS {
                println!("init: {} failed too often, giving up", s.name);
                continue;
            }
            s.restarts += 1;
            if s.start(events, 1 << i) {
                println!("init: restarted {} (pid {})", s.name, process::pid(s.process.unwrap()));
            }
        }
    }
}
