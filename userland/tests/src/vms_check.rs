//! Checks `vmmd`, the virtual machine manager (V5), in the `vmmdtest`
//! boot image, which boots twice on the same disk.
//!
//! First boot (no machines yet): creates "Test VM" (FoddiOS's test guest,
//! NAT switch, 32 MiB, starts with FoddiOS), checks that bad names and a
//! second machine of the same name are refused, starts it and waits for
//! the guest to finish. Second boot: the machine is still there with its
//! settings and `vmmd` started it by itself; once it has finished, its
//! memory is changed to 48 MiB.
//!
//! Capabilities: 0 = vmmd.

#![no_std]
#![no_main]

use libfoddi::ipc::Handle;
use libfoddi::println;
use libfoddi::syscall::{EEXIST, EINVAL, sleep_ms};
use libfoddi::vmsvc::*;

libfoddi::entry!(main);

const VMMD: Handle = 0;
const NAME: &str = "Test VM";

fn describe(i: &Info) {
    println!(
        "vms-check: '{}': {} guest, {} switch, {} MiB, autostart {}, state {:?}",
        i.name(),
        i.guest.name(),
        i.switch.name(),
        i.memory_mib,
        i.autostart as u8,
        i.state
    );
}

/// Waits up to two minutes for machine `index` to stop running.
fn wait_off(vms: &Vms, index: usize) -> Option<Info> {
    for _ in 0..240 {
        match vms.info(index) {
            Ok(i) if i.state != State::Running => return Some(i),
            Ok(_) => sleep_ms(500),
            Err(e) => {
                println!("vms-check: FAIL: no info: error {e}");
                return None;
            }
        }
    }
    println!("vms-check: FAIL: the machine is still running");
    None
}

fn first_boot(vms: &Vms) -> bool {
    let mut info = Info::new(NAME, Guest::Test, Switch::Nat, 32);
    info.autostart = true;
    let Ok(index) = vms.create(&info) else {
        println!("vms-check: FAIL: cannot create '{NAME}'");
        return false;
    };
    println!("vms-check: created '{NAME}'");
    let bad = Info::new("../x", Guest::Test, Switch::Nat, 32);
    let small = Info::new("Tiny", Guest::Test, Switch::Nat, 1);
    if vms.create(&bad) != Err(EINVAL) || vms.create(&small) != Err(EINVAL) {
        println!("vms-check: FAIL: a bad machine was accepted");
        return false;
    }
    if vms.create(&info) != Err(EEXIST) {
        println!("vms-check: FAIL: a second '{NAME}' was accepted");
        return false;
    }
    println!("vms-check: bad names, sizes and duplicates refused as expected");
    if let Err(e) = vms.start(index) {
        println!("vms-check: FAIL: cannot start: error {e}");
        return false;
    }
    let Some(i) = wait_off(vms, index) else { return false };
    describe(&i);
    i.state == State::Off
}

fn second_boot(vms: &Vms) -> bool {
    let Ok(i) = vms.info(0) else { return false };
    describe(&i);
    if i.name() != NAME
        || i.guest != Guest::Test
        || i.switch != Switch::Nat
        || i.memory_mib != 32
        || !i.autostart
    {
        println!("vms-check: FAIL: the settings did not survive the restart");
        return false;
    }
    println!("vms-check: '{NAME}' survived the restart");
    let Some(i) = wait_off(vms, 0) else { return false };
    let mut changed = i;
    changed.memory_mib = 48;
    if let Err(e) = vms.set(&changed) {
        println!("vms-check: FAIL: cannot change the settings: error {e}");
        return false;
    }
    vms.info(0).is_ok_and(|i| i.memory_mib == 48)
}

fn main() -> i32 {
    let vms = Vms::new(VMMD);
    let ok = match vms.count() {
        Ok(0) => first_boot(&vms),
        Ok(_) => second_boot(&vms),
        Err(e) => {
            println!("vms-check: FAIL: vmmd does not answer: error {e}");
            false
        }
    };
    println!("vms-check: {}", if ok { "all checks passed" } else { "FAILED" });
    0
}
