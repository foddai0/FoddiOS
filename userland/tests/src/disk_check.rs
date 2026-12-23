//! Disk management check (S1, ADR-0024). Only acts on a disk whose model
//! is "FoddiOS scratch" (set by the test with QEMU_DISK2_MODEL) and that
//! holds nothing: it writes a GPT, creates two partitions, formats both as
//! FAT32, writes and reads a file on each volume through vfs, then deletes
//! the second partition and checks that its volume is gone. It also
//! checks that the system disk is refused.
//!
//! FoddiFS volumes are checked on disks of their own (`foddifs_volume`).
//!
//! Capabilities: 0 = vfs, 1 = storaged.

#![no_std]
#![no_main]

extern crate alloc;

mod foddifs_volume;

use libfoddi::fs::{self, Mount};
use libfoddi::ipc::Handle;
use libfoddi::println;
use libfoddi::storage::{self as stg, Item, Storage};
use libfoddi::syscall::EPERM;

libfoddi::entry!(main);
libfoddi::heap!();

const VFS: Handle = 0;
const STORAGED: Handle = 1;
const SCRATCH_MODEL: &str = "FoddiOS scratch";
/// A third disk for the mirror test (ADR-0025).
const SECOND_MODEL: &str = "FoddiOS scratch 2";
/// A disk the test reports as failing, to check the alerts (and the
/// desktop's notification).
const FAILING_MODEL: &str = "FoddiOS failing";

fn vol_name(n: u32, out: &mut [u8; 8]) -> &str {
    out[..3].copy_from_slice(b"vol");
    let mut len = 3;
    if n >= 10 {
        out[len] = b'0' + (n / 10) as u8;
        len += 1;
    }
    out[len] = b'0' + (n % 10) as u8;
    len += 1;
    core::str::from_utf8(&out[..len]).unwrap_or("vol")
}

/// Writes `text` to `name.txt` on `/volN` and reads it back.
fn write_read(n: u32, file: &str, text: &str, buf: u64) -> Result<(), i64> {
    let mut name = [0u8; 8];
    let mut m = Mount::connect(VFS, vol_name(n, &mut name), buf)?;
    m.save(file, text.as_bytes())?;
    let f = m.open(file)?;
    let mut back = [0u8; 64];
    let got = m.read(&f, 0, &mut back)?;
    m.close(f);
    if &back[..got] != text.as_bytes() {
        return Err(-5);
    }
    let (total, free) = m.statfs()?;
    println!(
        "disk-check: /{} holds {file} ({} of {} KiB free)",
        vol_name(n, &mut name),
        free / 1024,
        total / 1024
    );
    Ok(())
}

fn layout(s: &Storage, disk: usize) {
    let mut i = 0;
    while let Ok(Some(item)) = s.item(disk, i) {
        let kind = match item.kind {
            stg::KIND_FREE => "free",
            stg::KIND_FAT32 => "FAT32",
            stg::KIND_FODDIFS => "FoddiFS",
            stg::KIND_EFI => "EFI",
            stg::KIND_MIRROR => "mirror",
            _ => "other",
        };
        println!(
            "disk-check: disk {} item {i}: {kind} '{}' at {} ({} sectors){}",
            disk + 1,
            item.name(),
            item.first,
            item.sectors,
            if item.volume > 0 { " mounted" } else { "" }
        );
        i += 1;
    }
}

/// Has storaged report disk `d` as failing and checks the alerts.
fn fail(s: &Storage, d: usize) -> Result<(), i64> {
    let before = s.alerts()?;
    s.test_health(d, stg::Verdict::Failing)?;
    let after = s.alerts()?;
    if after.failing & 1 << d == 0 || after.generation == before.generation || !s.health(d)?.failing
    {
        println!("disk-check: FAILED: disk {} not reported as failing", d + 1);
        return Err(-1);
    }
    println!("disk-check: disk {} reported as failing", d + 1);
    Ok(())
}

/// Fills a chunk of a test file: byte i of chunk k of file `which`.
fn pattern(which: u8, k: usize, out: &mut [u8]) {
    for (i, b) in out.iter_mut().enumerate() {
        *b = which.wrapping_mul(31).wrapping_add(k as u8).wrapping_add((i % 251) as u8);
    }
}

const CHUNKS: usize = 24;
const CHUNK: usize = 4096;

/// Maintenance (ADR-0048) on `/volN`: two files written in turns are
/// fragmented; the analysis must see it, defragmentation must make them
/// whole without changing a byte, and TRIM must run where the disk can.
fn maintenance(s: &Storage, n: u32, buf: u64) -> Result<(), i64> {
    let mut name = [0u8; 8];
    let mut m = Mount::connect(VFS, vol_name(n, &mut name), buf)?;
    let mut a = m.create("frag-a.bin", false)?;
    let mut b = m.create("frag-b.bin", false)?;
    let mut chunk = [0u8; CHUNK];
    for k in 0..CHUNKS {
        pattern(1, k, &mut chunk);
        m.write_all(&mut a, (k * CHUNK) as u64, &chunk)?;
        pattern(2, k, &mut chunk);
        m.write_all(&mut b, (k * CHUNK) as u64, &chunk)?;
    }
    m.close(a);
    m.close(b);
    let before = s.analyze(n)?;
    println!(
        "disk-check: /{} analysed: {} files, {} fragmented, {}%",
        vol_name(n, &mut name),
        before.files,
        before.fragmented,
        before.percent()
    );
    if before.fragmented < 2 {
        println!("disk-check: FAILED: the files written in turns are not fragmented");
        return Err(-4);
    }
    let mut moved = 0;
    for _ in 0..16 {
        let step = s.defrag(n, 1)?;
        moved += step.moved;
        if step.left == 0 || step.moved == 0 {
            break;
        }
    }
    let after = s.analyze(n)?;
    println!("disk-check: defragmented: {moved} moved, {} fragmented left", after.fragmented);
    if after.fragmented != 0 {
        return Err(-4);
    }
    // Every byte is still where it was.
    let mut back = [0u8; CHUNK];
    for (which, file) in [(1u8, "frag-a.bin"), (2, "frag-b.bin")] {
        let f = m.open(file)?;
        for k in 0..CHUNKS {
            pattern(which, k, &mut chunk);
            let mut got = 0;
            while got < CHUNK {
                let r = m.read(&f, (k * CHUNK + got) as u64, &mut back[got..])?;
                if r == 0 {
                    break;
                }
                got += r;
            }
            if got != CHUNK || back != chunk {
                println!("disk-check: FAILED: {file} changed by defragmentation");
                return Err(-4);
            }
        }
        m.close(f);
    }
    println!("disk-check: defragmented files intact");
    match s.trim(n) {
        Ok(sectors) => {
            println!("disk-check: /{} trimmed: {sectors} sectors", vol_name(n, &mut name))
        }
        Err(e) => println!("disk-check: /{} not trimmed: error {e}", vol_name(n, &mut name)),
    }
    Ok(())
}

fn run(s: &Storage) -> Result<bool, i64> {
    let count = s.disks()?;
    let mut scratch = None;
    let mut mirror_disk = None;
    for d in 0..count {
        let disk = s.disk(d)?;
        let id = s.identify(d).unwrap_or_default();
        println!(
            "disk-check: disk {}: '{}', {} MiB, {:?}{}{}",
            d + 1,
            disk.model(),
            disk.sectors / 2048,
            id.media,
            if id.trim() { ", TRIM" } else { "" },
            if disk.flags & stg::DISK_SYSTEM != 0 { ", system" } else { "" }
        );
        if disk.flags & stg::DISK_SYSTEM != 0 && s.new_table(d) != Err(EPERM) {
            println!("disk-check: FAILED: the system disk was not refused");
            return Err(-1);
        }
        if disk.model() == FAILING_MODEL {
            fail(s, d)?;
        }
        if disk.model() == SCRATCH_MODEL {
            scratch = Some((d, disk));
        }
        if disk.model() == SECOND_MODEL && disk.flags & (stg::DISK_GPT | stg::DISK_MBR) == 0 {
            mirror_disk = Some(d);
        }
    }
    let Some((d, disk)) = scratch else { return Ok(false) };
    if s.item(d, 0)?.is_some_and(|i| i.kind != stg::KIND_FREE)
        || disk.flags & (stg::DISK_GPT | stg::DISK_MBR) != 0
    {
        println!("disk-check: the scratch disk is not empty, left alone");
        return Ok(false);
    }
    s.new_table(d)?;
    let free = s.item(d, 0)?.ok_or(-2)?;
    let half = free.sectors / 2;
    let first = s.create(d, free.first, half, "Alpha")?;
    // The rest: the free area after the first partition.
    let mut rest = None;
    let mut i = 0;
    while let Some(item) = s.item(d, i)? {
        if item.kind == stg::KIND_FREE && item.first > free.first {
            rest = Some(item);
        }
        i += 1;
    }
    let rest = rest.ok_or(-2)?;
    let second = s.create(d, rest.first, 0, "Beta")?;
    let va = s.format(d, first, "ALPHA")?;
    let vb = s.format(d, second, "BETA")?;
    layout(s, d);
    write_read(va, "alpha.txt", "Prima partizione", 0x2000_0000)?;
    write_read(vb, "beta.txt", "Seconda partizione", 0x3000_0000)?;
    let mut mounts = 0;
    fs::list_mounts(VFS, |_| mounts += 1)?;
    println!("disk-check: {mounts} mounts");
    s.delete(d, second)?;
    let mut name = [0u8; 8];
    let gone = Mount::connect(VFS, vol_name(vb, &mut name), 0x4000_0000).is_err();
    println!(
        "disk-check: partition 2 deleted, /{} {}",
        vol_name(vb, &mut name),
        if gone { "gone" } else { "STILL THERE" }
    );
    layout(s, d);
    if let Some(d2) = mirror_disk {
        // A mirror from the free half of the scratch disk and the second
        // scratch disk.
        s.new_table(d2)?;
        let vm = s.mirror(d, d2, "MIRROR")?;
        write_read(vm, "mirror.txt", "Copia su due dischi", 0x5000_0000)?;
        println!("disk-check: mirror mounted as /{}", vol_name(vm, &mut name));
        // Take the second disk's member out, keep working, put it back.
        let member = |disk: usize| -> Result<Item, i64> {
            let mut i = 0;
            while let Some(item) = s.item(disk, i)? {
                if item.kind == stg::KIND_MIRROR {
                    return Ok(item);
                }
                i += 1;
            }
            Err(-2)
        };
        // Waits until neither member is out or being filled.
        let synced = || -> Result<bool, i64> {
            for _ in 0..1200 {
                s.disk(d)?;
                let flags = member(d)?.flags | member(d2)?.flags;
                if flags & (stg::ITEM_DEGRADED | stg::ITEM_SYNCING) == 0 {
                    return Ok(true);
                }
                libfoddi::syscall::sleep_ms(100);
            }
            Ok(false)
        };
        // The second member is filled in the background first.
        println!("disk-check: mirror {}", if synced()? { "in sync" } else { "NOT IN SYNC" });
        let e2 = member(d2)?.entry;
        s.mirror_detach(d2, e2)?;
        s.disk(d)?;
        let degraded = member(d)?.flags & stg::ITEM_DEGRADED != 0
            && member(d2)?.flags & stg::ITEM_OUT != 0
            && member(d)?.flags & stg::ITEM_OUT == 0;
        println!("disk-check: mirror {}", if degraded { "degraded" } else { "NOT DEGRADED" });
        write_read(vm, "degraded.txt", "Scritto con un disco solo", 0x6000_0000)?;
        s.mirror_repair(d2, e2)?;
        let repaired = synced()?;
        println!("disk-check: mirror {}", if repaired { "repaired" } else { "NOT REPAIRED" });
        layout(s, d);
        layout(s, d2);
        if !degraded || !repaired {
            return Err(-3);
        }
        // TRIM through the mirror (both members).
        match s.trim(vm) {
            Ok(n) => println!("disk-check: mirror trimmed: {n} sectors"),
            Err(e) => println!("disk-check: mirror not trimmed: error {e}"),
        }
    }
    maintenance(s, va, 0x7000_0000)?;
    let (total, free, vols) = s.usage(d)?;
    println!(
        "disk-check: disk {} usage: {vols} volume(s), {} of {} KiB free",
        d + 1,
        free / 1024,
        total / 1024
    );
    Ok(gone)
}

fn main() -> i32 {
    let s = Storage(STORAGED);
    match run(&s).and_then(|done| foddifs_volume::run(&s).map(|()| done)) {
        Ok(true) => {
            println!("disk-check: done");
            0
        }
        Ok(false) => {
            println!("disk-check: no scratch disk");
            0
        }
        Err(e) => {
            println!("disk-check: FAILED: error {e}");
            1
        }
    }
}
