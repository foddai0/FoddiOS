//! Backup check (S7, ADR-0058). Runs only when a USB disk is mounted (the
//! USB boot test attaches one). Through backupd it sets up a plan that
//! backs up `/disk/BackupTest` to `/usb/FoddiOS-Backup` (primary) and
//! `/disk/FoddiOS-Replica` (replica), runs it, changes a file, runs it
//! again, restores the first snapshot and compares the bytes, then joins
//! the replica alone and restores the second snapshot from it. Then it
//! forgets the plan and removes its folders. The passphrase is random,
//! made at run time.
//!
//! Capabilities: 0 = vfs, 1 = backupd.

#![no_std]
#![no_main]

use core::fmt::Write;
use libfoddi::backup::{self as bk, TextBuf};
use libfoddi::fs::Mount;
use libfoddi::ipc::Handle;
use libfoddi::{println, syscall};

libfoddi::entry!(main);

const VFS: Handle = 0;
const BACKUPD: Handle = 1;
const BIG: usize = 300_000;

/// A small text buffer for `write!`.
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
        let end = self.n + s.len();
        if end > N {
            return Err(core::fmt::Error);
        }
        self.b[self.n..end].copy_from_slice(s.as_bytes());
        self.n = end;
        Ok(())
    }
}

/// Byte `i` of the big test file (a fixed pseudo-random pattern).
fn big_byte(i: usize) -> u8 {
    let x = (i as u32).wrapping_mul(2_654_435_761) ^ (i as u32 >> 7);
    (x >> 13) as u8
}

fn write_file(m: &mut Mount, path: &str, data: &[u8]) -> bool {
    m.save(path, data).is_ok()
}

fn write_big(m: &mut Mount, path: &str) -> bool {
    let _ = m.remove(path);
    let Ok(mut f) = m.create(path, false) else { return false };
    let mut chunk = [0u8; 4096];
    let mut at = 0;
    let mut ok = true;
    while at < BIG {
        let n = (BIG - at).min(chunk.len());
        for (j, b) in chunk[..n].iter_mut().enumerate() {
            *b = big_byte(at + j);
        }
        ok &= m.write_all(&mut f, at as u64, &chunk[..n]).is_ok();
        at += n;
    }
    m.close(f);
    ok
}

fn same_text(m: &mut Mount, path: &str, want: &[u8]) -> bool {
    let Ok(f) = m.open(path) else { return false };
    let mut buf = [0u8; 64];
    let n = m.read(&f, 0, &mut buf).unwrap_or(0);
    m.close(f);
    f.size == want.len() as u64 && &buf[..n] == want
}

fn same_big(m: &mut Mount, path: &str) -> bool {
    let Ok(f) = m.open(path) else { return false };
    let mut buf = [0u8; 4096];
    let mut at = 0;
    let mut ok = f.size == BIG as u64;
    while ok && at < BIG {
        match m.read(&f, at as u64, &mut buf) {
            Ok(0) | Err(_) => ok = false,
            Ok(n) => {
                ok = buf[..n].iter().enumerate().all(|(j, b)| *b == big_byte(at + j));
                at += n;
            }
        }
    }
    m.close(f);
    ok && at == BIG
}

fn fail(what: &str) -> i32 {
    println!("backup-check: FAILED: {what}");
    1
}

fn main() -> i32 {
    // The USB disk shows up a few seconds after boot.
    let mut usb = None;
    for _ in 0..40 {
        if let Ok(m) = Mount::connect(VFS, "usb", 0x3000_0000) {
            usb = Some(m);
            break;
        }
        syscall::sleep_ms(500);
    }
    // Only the stick of the USB test (it holds usb.txt) is used: other
    // tests plug in disks that are not FAT32 or must stay as they are.
    let Some(mut usb) = usb else {
        println!("backup-check: no USB disk, skipped");
        return 0;
    };
    let marked = match usb.open("usb.txt") {
        Ok(f) => {
            usb.close(f);
            true
        }
        Err(_) => false,
    };
    usb.detach();
    if !marked {
        println!("backup-check: not the test stick, skipped");
        return 0;
    }
    let Ok(mut disk) = Mount::connect(VFS, "disk", 0x1000_0000) else { return fail("no disk") };
    let code = run(&mut disk);
    // Leave the disk as it was, also after a failure: the desktop test that
    // follows counts its folders.
    let _ = bk::call(BACKUPD, bk::BK_FORGET);
    for dir in ["BackupTest", "BackupRestore", "BackupRestore2", "FoddiOS-Replica"] {
        if remove_all(&mut disk, dir).is_err() {
            return fail("cleaning up");
        }
    }
    if code == 0 {
        println!("backup-check: done");
    }
    code
}

fn run(disk: &mut Mount) -> i32 {
    for dir in ["BackupTest", "BackupTest/sub"] {
        if let Ok(f) = disk.create(dir, true) {
            disk.close(f);
        }
    }
    if !(write_file(disk, "BackupTest/a.txt", b"first version")
        && write_file(disk, "BackupTest/empty.txt", b"")
        && write_big(disk, "BackupTest/sub/big.bin"))
    {
        return fail("cannot write the test files");
    }
    let Ok(mut text) = TextBuf::new(0x2000_0000) else { return fail("no text buffer") };

    let mut raw = [0u8; 12];
    syscall::random(&mut raw);
    let mut req = Buf::<1024>::new();
    for b in raw {
        let _ = write!(req, "{b:02x}");
    }
    let pass_len = req.n;
    let _ = write!(
        req,
        "\nname Test\nsource /disk/BackupTest\nschedule manual\nkeep last=10\n\
         destination folder /usb/FoddiOS-Backup\ndestination folder /disk/FoddiOS-Replica\n"
    );
    let mut pass = [0u8; 24];
    pass.copy_from_slice(&req.b[..pass_len]);
    let pass = core::str::from_utf8(&pass).unwrap_or("");

    let reply = match text.call(BACKUPD, bk::BK_SETUP, req.as_str()) {
        Ok(r) => r,
        Err(e) => {
            println!("backup-check: setup refused: error {e}");
            return 1;
        }
    };
    let code_len = text.text(&reply).len();
    text.clear();
    println!("backup-check: set up, recovery code of {code_len} characters");
    if code_len != 30 {
        return fail("recovery code length");
    }

    let Ok(r1) = text.call(BACKUPD, bk::BK_RUN, "") else { return fail("first run") };
    println!(
        "backup-check: first run: {} files, {} bytes, primary {}, replica {}",
        r1.data[1],
        r1.data[2],
        bk::outcome(r1.data[5], 0),
        bk::outcome(r1.data[5], 1)
    );
    if r1.data[1] != 3
        || r1.data[2] != (13 + BIG) as u64
        || r1.data[5] != (bk::OUT_WRITTEN | bk::OUT_MIRRORED << 2)
    {
        return fail("first run results");
    }

    // A new size: the file is read again even if its time did not change.
    if !write_file(disk, "BackupTest/a.txt", b"second version") {
        return fail("cannot change a file");
    }
    let Ok(r2) = text.call(BACKUPD, bk::BK_RUN, "") else { return fail("second run") };
    println!("backup-check: second run: {} new bytes", r2.data[3]);
    if r2.data[3] == 0 || r2.data[3] > 1000 {
        return fail("second run should store only the changed file");
    }

    let Ok(s) = text.call(BACKUPD, bk::BK_SNAPSHOTS, "") else { return fail("snapshots") };
    let n = text.text(&s).lines().count();
    println!("backup-check: {n} snapshots");
    if n != 2 {
        return fail("snapshot count");
    }

    if text.call(BACKUPD, bk::BK_RESTORE, "0\nBackupTest\n/disk/BackupRestore\n").is_err() {
        return fail("restore of the first snapshot");
    }
    if !same_text(disk, "BackupRestore/BackupTest/a.txt", b"first version")
        || !same_text(disk, "BackupRestore/BackupTest/empty.txt", b"")
        || !same_big(disk, "BackupRestore/BackupTest/sub/big.bin")
    {
        return fail("restored files differ");
    }
    println!("backup-check: first snapshot restored, files match");

    // The replica alone is a complete backup.
    let mut req = Buf::<512>::new();
    let _ = write!(
        req,
        "{pass}\nname Replica\nsource /disk/BackupTest\nschedule manual\ndestination folder /disk/FoddiOS-Replica\n"
    );
    match text.call(BACKUPD, bk::BK_SETUP, req.as_str()) {
        Ok(r) if text.text(&r).is_empty() => {}
        _ => return fail("joining the replica"),
    }
    if text.call(BACKUPD, bk::BK_RESTORE, "1\nBackupTest/a.txt\n/disk/BackupRestore2\n").is_err() {
        return fail("restore from the replica");
    }
    if !same_text(disk, "BackupRestore2/a.txt", b"second version") {
        return fail("file restored from the replica differs");
    }
    println!("backup-check: restored from the replica alone");

    if bk::call(BACKUPD, bk::BK_FORGET).is_err() {
        return fail("forgetting the plan");
    }
    0
}

/// Removes a folder and everything in it.
/// A folder that is not there is fine.
fn remove_all(m: &mut Mount, path: &str) -> Result<(), i64> {
    let Ok(dir) = m.open(path) else { return Ok(()) };
    if dir.is_dir {
        loop {
            // Always the first entry: each one is removed before the next.
            let mut child = Buf::<320>::new();
            let mut found = false;
            let mut i = 0;
            while let Some(e) = m.read_dir(&dir, i)? {
                i += 1;
                if e.name() != "." && e.name() != ".." {
                    let _ = write!(child, "{}/{}", path, e.name());
                    found = true;
                    break;
                }
            }
            if !found {
                break;
            }
            remove_all(m, child.as_str())?;
        }
    }
    m.close(dir);
    m.remove(path)
}
