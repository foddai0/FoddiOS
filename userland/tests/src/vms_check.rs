//! Checks `vmmd`, the virtual machine manager (V5), in the `vmmdtest`
//! boot image, which boots twice on the same disk.
//!
//! First boot (no machines yet): creates "Test VM" (FoddiOS's test guest,
//! NAT switch, 32 MiB, two processors, starts with FoddiOS), checks that bad names and a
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
        "vms-check: '{}': {} guest, {} switch, {} MiB, {} processor(s), autostart {}, state {:?}",
        i.name(),
        i.guest.name(),
        i.switch.name(),
        i.memory_mib,
        i.cpus,
        i.autostart as u8,
        i.state
    );
}

/// "Test VM", wherever it is in the list now: the app creates and renames
/// other machines meanwhile.
fn find(vms: &Vms) -> Option<Info> {
    (0..vms.count().ok()?).filter_map(|i| vms.info(i).ok()).find(|i| i.name() == NAME)
}

/// Waits up to two minutes for "Test VM" to stop running.
fn wait_off(vms: &Vms) -> Option<Info> {
    for _ in 0..240 {
        // Not found: the list changed while it was read.
        match find(vms) {
            Some(i) if i.state != State::Running => return Some(i),
            _ => sleep_ms(500),
        }
    }
    println!("vms-check: FAIL: the machine is still running");
    None
}

fn first_boot(vms: &Vms) -> bool {
    let mut info = Info::new(NAME, Guest::Test, Switch::Nat, 32);
    info.autostart = true;
    info.cpus = 2;
    let Ok(index) = vms.create(&info) else {
        println!("vms-check: FAIL: cannot create '{NAME}'");
        return false;
    };
    println!("vms-check: created '{NAME}'");
    let bad = Info::new("../x", Guest::Test, Switch::Nat, 32);
    let small = Info::new("Tiny", Guest::Test, Switch::Nat, 1);
    let mut wide = Info::new("Wide", Guest::Test, Switch::Nat, 32);
    wide.cpus = MAX_CPUS + 1;
    if [bad, small, wide].iter().any(|i| vms.create(i) != Err(EINVAL)) {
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
    let Some(i) = wait_off(vms) else { return false };
    describe(&i);
    i.state == State::Off
}

fn second_boot(vms: &Vms) -> bool {
    let Some(i) = find(vms) else { return false };
    describe(&i);
    if i.name() != NAME
        || i.guest != Guest::Test
        || i.switch != Switch::Nat
        || i.memory_mib != 32
        || i.cpus != 2
        || !i.autostart
    {
        println!("vms-check: FAIL: the settings did not survive the restart");
        return false;
    }
    println!("vms-check: '{NAME}' survived the restart");
    let Some(i) = wait_off(vms) else { return false };
    let mut changed = i;
    changed.memory_mib = 48;
    if let Err(e) = vms.set(&changed) {
        println!("vms-check: FAIL: cannot change the settings: error {e}");
        return false;
    }
    find(vms).is_some_and(|i| i.memory_mib == 48)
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
