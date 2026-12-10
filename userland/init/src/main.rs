//! `init`: the first user program and the system supervisor.
//!
//! The kernel gives init the root capabilities (see `start_init` in the
//! kernel): 0 framebuffer, 1 keyboard I/O ports, 2 keyboard IRQ, 3 PCI
//! configuration ports, 4 all I/O ports, 5 the initrd. Init creates the IPC endpoints that connect the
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

/// Give up on a service after this many restarts.
const MAX_RESTARTS: u32 = 5;

struct Service {
    name: &'static str,
    grants: [Option<Grant>; 4],
    args: [u64; 4],
    /// Restart when it exits (false for one-shot tasks).
    keep_alive: bool,
    process: Option<Handle>,
    restarts: u32,
}

impl Service {
    fn start(&mut self, events: Handle, bit: u64) -> bool {
        let mut grants = [Grant::all(0); 4];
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
    let shifts = shifts & !(1 << 63);
    println!("init: starting system services");

    let console_ep = ipc::endpoint_create().expect("init: endpoint");
    let events = ipc::notify_create().expect("init: notification");
    // Storage: devmgr -> block driver <- fat <- vfs <- clients.
    let block_ep = ipc::endpoint_create().expect("init: endpoint");
    let initfs_ep = ipc::endpoint_create().expect("init: endpoint");
    let fat_ep = ipc::endpoint_create().expect("init: endpoint");
    let vfs_ep = ipc::endpoint_create().expect("init: endpoint");

    let mut services = [
        Service {
            name: "console",
            grants: [
                Some(Grant::only(console_ep, rights::RECV)),
                Some(Grant::only(FRAMEBUFFER, rights::READ | rights::WRITE)),
                None,
                None,
            ],
            args: [width, height, pitch, shifts],
            keep_alive: true,
            process: None,
            restarts: 0,
        },
        Service {
            name: "kbd",
            grants: [
                Some(Grant::only(KBD_PORTS, rights::READ | rights::WRITE)),
                Some(Grant::all(KBD_IRQ)),
                Some(Grant::only(console_ep, rights::SEND)),
                None,
            ],
            // In the crash test the first keyboard driver crashes on purpose.
            args: [u64::from(crash_test), 0, 0, 0],
            keep_alive: true,
            process: None,
            restarts: 0,
        },
        Service {
            name: "devmgr",
            grants: [
                Some(Grant::only(PCI_PORTS, rights::READ | rights::WRITE)),
                Some(Grant::all(ALL_PORTS)),
                Some(Grant::all(block_ep)),
                None,
            ],
            args: [0; 4],
            keep_alive: false,
            process: None,
            restarts: 0,
        },
        Service {
            name: "initfs",
            grants: [
                Some(Grant::only(initfs_ep, rights::RECV)),
                Some(Grant::only(INITRD, rights::READ)),
                None,
                None,
            ],
            args: [0; 4],
            keep_alive: true,
            process: None,
            restarts: 0,
        },
        Service {
            name: "fat",
            grants: [
                Some(Grant::only(fat_ep, rights::RECV)),
                Some(Grant::only(block_ep, rights::SEND)),
                None,
                None,
            ],
            args: [0; 4],
            // Exits when there is no FAT32 disk; nothing to restart then.
            keep_alive: false,
            process: None,
            restarts: 0,
        },
        Service {
            name: "vfs",
            grants: [
                Some(Grant::only(vfs_ep, rights::RECV)),
                Some(Grant::all(initfs_ep)),
                Some(Grant::all(fat_ep)),
                None,
            ],
            args: [0; 4],
            keep_alive: true,
            process: None,
            restarts: 0,
        },
        Service {
            name: "fs-check",
            grants: [Some(Grant::only(vfs_ep, rights::SEND)), None, None, None],
            args: [0; 4],
            keep_alive: false,
            process: None,
            restarts: 0,
        },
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
