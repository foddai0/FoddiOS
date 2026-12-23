//! Checks `vmmd`, the virtual machine manager (V5), in the `vmmdtest`
//! boot image, which boots twice on the same disk.
//!
//! First boot (no machines yet): creates "Test VM" (FoddiOS's test guest,
//! NAT switch, 32 MiB, two processors, starts with FoddiOS), checks that bad names and a
//! second machine of the same name are refused, starts it and waits for
//! the guest to finish; then takes a snapshot of it, changes its disk and
//! settings and goes back. Second boot: the machine is still there with its
//! settings and `vmmd` started it by itself; once it has finished, its
//! memory is changed to 48 MiB.
//!
//! Capabilities: 0 = vmmd, 1 = the vfs (SEND).

#![no_std]
#![no_main]

use libfoddi::fs::Mount;
use libfoddi::ipc::Handle;
use libfoddi::println;
use libfoddi::syscall::{EBUSY, EEXIST, EINVAL, ENOENT, sleep_ms};
use libfoddi::vmsvc::*;

libfoddi::entry!(main);

const VMMD: Handle = 0;
const VFS: Handle = 1;
const FS_BUF: u64 = 0x2000_0000;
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
    if let Err(e) = snapshots(vms) {
        println!("vms-check: FAIL: {e}");
        return false;
    }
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

/// Waits for the copy of a snapshot, up to two minutes.
fn wait_copy(vms: &Vms) -> Option<Info> {
    for _ in 0..600 {
        match find(vms) {
            Some(i) if i.copying.is_none() => return Some(i),
            _ => sleep_ms(200),
        }
    }
    println!("vms-check: FAIL: the snapshot copy does not end");
    None
}

/// Gives "Test VM" a disk image (its guest does not use it), takes a
/// snapshot, changes the disk and the settings and goes back.
fn snapshots(vms: &Vms) -> Result<(), &'static str> {
    const DISK: &str = "FoddiOS/vms/Test VM/disk.img";
    const SAVED: &str = "FoddiOS/vms/Test VM/snapshot.img";
    const SIZE: u64 = 3 << 20;
    let mut files = Mount::connect(VFS, "disk", FS_BUF).map_err(|_| "no disk")?;
    // Each block holds its own offset, so a piece copied to the wrong place
    // shows.
    let mark = |files: &mut Mount, tag: u8| -> Result<(), i64> {
        let mut f = files.open(DISK).or_else(|_| files.create(DISK, false))?;
        let block = [tag; 4096];
        for at in (0..SIZE).step_by(4096) {
            let mut block = block;
            block[..8].copy_from_slice(&at.to_le_bytes());
            files.write_all(&mut f, at, &block)?;
        }
        files.close(f);
        Ok(())
    };
    let marked = |files: &mut Mount, tag: u8| -> Result<bool, i64> {
        let f = files.open(DISK)?;
        let mut same = f.size == SIZE;
        for at in (0..SIZE).step_by(65536) {
            let mut b = [0u8; 16];
            files.read(&f, at, &mut b)?;
            same &= b[..8] == at.to_le_bytes() && b[8..] == [tag; 8];
        }
        files.close(f);
        Ok(same)
    };
    let i = (0..vms.count().unwrap_or(0))
        .find(|&i| vms.info(i).is_ok_and(|i| i.name() == NAME))
        .ok_or("no machine")?;
    if vms.snapshot(i, SNAPSHOT_GO_BACK) != Err(ENOENT) {
        return Err("went back to a snapshot that does not exist");
    }
    mark(&mut files, b'a').map_err(|_| "cannot write the disk image")?;
    vms.snapshot(i, SNAPSHOT_TAKE).map_err(|_| "cannot take a snapshot")?;
    if vms.start(i) != Err(EBUSY) {
        return Err("the machine started while its disk was copied");
    }
    let taken = wait_copy(vms).ok_or("no copy")?;
    if !taken.snapshot {
        return Err("no snapshot after the copy");
    }
    let changed = Info { memory_mib: 256, cpus: 1, ..taken };
    vms.set(&changed).map_err(|_| "cannot change the settings")?;
    mark(&mut files, b'b').map_err(|_| "cannot write the disk image")?;
    vms.snapshot(i, SNAPSHOT_GO_BACK).map_err(|_| "cannot go back")?;
    let back = wait_copy(vms).ok_or("no copy")?;
    if (back.memory_mib, back.cpus, back.snapshot) != (taken.memory_mib, taken.cpus, true) {
        return Err("the settings are not as they were");
    }
    if marked(&mut files, b'a') != Ok(true) {
        return Err("the disk is not as it was");
    }
    vms.snapshot(i, SNAPSHOT_DELETE).map_err(|_| "cannot delete the snapshot")?;
    if find(vms).is_none_or(|i| i.snapshot) || files.open(SAVED).is_ok() {
        return Err("the snapshot is still there");
    }
    let _ = files.remove(DISK);
    println!("vms-check: '{NAME}' went back to its snapshot, disk and settings");
    Ok(())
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
