//! Filesystem check: lists `/boot`, then lists `/disk` and reads files from
//! it through vfs, the fat server and the virtio block driver, writes and
//! reads back files and times a large write and many small files. Last, if a
//! USB disk shows up within 15 seconds, it lists `/usb`, reads `usb.txt`
//! and writes `FoddiOS.txt` there.
//!
//! Capabilities: 0 = the vfs endpoint.

#![no_std]
#![no_main]

use libfoddi::fs::{FileInfo, Mount};
use libfoddi::ipc::Handle;
use libfoddi::println;

libfoddi::entry!(main);

const VFS: Handle = 0;

fn entries(mount: &mut Mount, dir: &FileInfo) -> usize {
    let mut n = 0;
    while let Ok(Some(_)) = mount.read_dir(dir, n as u64) {
        n += 1;
    }
    n
}

/// Lists a directory. Entries are read by index, so a program that adds
/// or removes entries meanwhile (the Windows demos work on `/disk` during
/// boot) can make one slip past: list again until the directory held still.
fn list(mount: &mut Mount, label: &str, dir: &FileInfo) -> usize {
    let mut n = 0;
    for _ in 0..5 {
        let before = entries(mount, dir);
        n = 0;
        while let Ok(Some(e)) = mount.read_dir(dir, n as u64) {
            let kind = if e.is_dir { "dir " } else { "file" };
            println!("fs-check: {label}{} ({kind}, {} bytes)", e.name(), e.size);
            n += 1;
        }
        if before == n && entries(mount, dir) == n {
            break;
        }
        libfoddi::syscall::sleep_ms(200);
    }
    n
}

/// Prints a text file of the mount, line by line.
fn cat(mount: &mut Mount, label: &str, path: &str) -> Result<(), i64> {
    let file = mount.open(path)?;
    let mut text = [0u8; 512];
    let n = mount.read(&file, 0, &mut text)?;
    mount.close(file);
    let text = core::str::from_utf8(&text[..n]).unwrap_or("(not UTF-8)");
    for line in text.lines() {
        println!("fs-check: {label}{path}: {line}");
    }
    Ok(())
}

fn main() -> i32 {
    let mut boot = match Mount::connect(VFS, "boot", 0x1000_0000) {
        Ok(m) => m,
        Err(e) => {
            println!("fs-check: cannot reach /boot: error {e}");
            return 1;
        }
    };
    let root = boot.open("/").expect("open /boot");
    let files = list(&mut boot, "/boot/", &root);
    println!("fs-check: /boot has {files} files");

    let mut disk = match Mount::connect(VFS, "disk", 0x2000_0000) {
        Ok(m) => m,
        Err(e) => {
            println!("fs-check: cannot reach /disk: error {e}");
            return 1;
        }
    };
    let root = disk.open("/").expect("open /disk");
    list(&mut disk, "/disk/", &root);
    for path in ["hello.txt", "docs/A long file name.txt"] {
        if let Err(e) = cat(&mut disk, "/disk/", path) {
            println!("fs-check: cannot read /disk/{path}: error {e}");
            return 1;
        }
    }
    // Large file: check that reads across clusters return the right bytes.
    match disk.open("big.bin") {
        Ok(big) => {
            let mut chunk = [0u8; 4096];
            let mut offset = 0u64;
            let mut ok = true;
            while let Ok(n) = disk.read(&big, offset, &mut chunk) {
                if n == 0 {
                    break;
                }
                for (i, &b) in chunk[..n].iter().enumerate() {
                    if b != ((offset + i as u64) % 251) as u8 {
                        ok = false;
                    }
                }
                offset += n as u64;
            }
            ok &= offset == big.size;
            println!(
                "fs-check: /disk/big.bin {} bytes, content {}",
                offset,
                if ok { "ok" } else { "WRONG" }
            );
        }
        Err(e) => println!("fs-check: cannot open /disk/big.bin: error {e}"),
    }
    match write_checks(&mut disk) {
        Ok(()) => println!("fs-check: write checks ok"),
        Err((step, e)) => println!("fs-check: write check '{step}' failed: error {e}"),
    }
    // Other services (the web panel's test upload) may write at the same
    // time; a few tries keep their writes from failing the check.
    let mut space = space_check(&mut disk);
    for _ in 0..4 {
        if space.is_ok() {
            break;
        }
        libfoddi::syscall::sleep_ms(500);
        space = space_check(&mut disk);
    }
    match space {
        Ok((total, free)) => println!("fs-check: space ok, {total} bytes, {free} free"),
        Err((step, e)) => println!("fs-check: space check '{step}' failed: error {e}"),
    }
    // The speed check fills the disk's top folder for several seconds;
    // only the desktop test asks for it, so the other tests' clicks on
    // the Files navigation pane find the folders where they expect them.
    let speed_asked = match disk.open(SPEED_FLAG) {
        Ok(f) => {
            disk.close(f);
            true
        }
        Err(_) => false,
    };
    match if speed_asked { speed_check(&mut disk) } else { Ok(None) } {
        Ok(Some((write, read, create))) => println!(
            "fs-check: speed ok, {SPEED_MIB} MiB written in {write} ms, read in {read} ms, \
             {SPEED_FILES} files created and removed in {create} ms"
        ),
        Ok(None) if speed_asked => println!("fs-check: speed check skipped, not enough free space"),
        Ok(None) => {}
        Err((step, e)) => println!("fs-check: speed check '{step}' failed: error {e}"),
    }
    println!("fs-check: done");
    usb_checks();
    0
}

/// The USB disk: wait for it (it is set up after boot), list it, read
/// `usb.txt`, write `FoddiOS.txt` and read it back.
fn usb_checks() {
    let Ok(mut usb) = Mount::connect(VFS, "usb", 0x3000_0000) else { return };
    let start = libfoddi::syscall::uptime_ms();
    let root = loop {
        match usb.open("/") {
            Ok(r) => break r,
            Err(_) if libfoddi::syscall::uptime_ms() - start < 15_000 => {
                libfoddi::syscall::sleep_ms(250)
            }
            Err(e) => {
                println!("fs-check: no USB disk (error {e})");
                return;
            }
        }
    };
    list(&mut usb, "/usb/", &root);
    if let Err(e) = cat(&mut usb, "/usb/", "usb.txt") {
        println!("fs-check: cannot read /usb/usb.txt: error {e}");
    }
    let text = b"Scritto da FoddiOS su una chiavetta USB.";
    let _ = usb.remove("FoddiOS.txt");
    let written = usb.create("FoddiOS.txt", false).and_then(|mut f| {
        let r = usb.write_all(&mut f, 0, text);
        usb.close(f);
        r
    });
    let mut back = [0u8; 64];
    let read = usb.open("FoddiOS.txt").and_then(|f| {
        let n = usb.read(&f, 0, &mut back);
        usb.close(f);
        n
    });
    match (written, read) {
        (Ok(()), Ok(n)) if back[..n] == text[..] => println!("fs-check: /usb write ok"),
        (w, r) => println!("fs-check: /usb write failed ({w:?}, {r:?})"),
    }
}

/// Byte `i` of the generated test file.
fn pattern(i: u64) -> u8 {
    (i * 7 % 253) as u8
}

/// Reads a whole small file into `out`; returns its length.
fn slurp(disk: &mut Mount, path: &str, out: &mut [u8]) -> Result<usize, i64> {
    let file = disk.open(path)?;
    let n = disk.read(&file, 0, out);
    disk.close(file);
    n
}

/// Checks that a file holds `pattern` for its first `size` bytes.
fn check_pattern(disk: &mut Mount, path: &str, size: u64) -> Result<bool, i64> {
    let file = disk.open(path)?;
    let mut chunk = [0u8; 4096];
    let mut offset = 0u64;
    let mut ok = file.size == size;
    loop {
        let n = disk.read(&file, offset, &mut chunk)?;
        if n == 0 {
            break;
        }
        ok &= chunk[..n].iter().enumerate().all(|(i, &b)| b == pattern(offset + i as u64));
        offset += n as u64;
    }
    disk.close(file);
    Ok(ok && offset == size)
}

/// Number of entries in a directory.
fn count(disk: &mut Mount, path: &str) -> Result<u64, i64> {
    let dir = disk.open(path)?;
    let mut n = 0;
    while disk.read_dir(&dir, n)?.is_some() {
        n += 1;
    }
    disk.close(dir);
    Ok(n)
}

/// Formats "fs-check/file NN.txt".
fn numbered(i: usize, out: &mut [u8; 32]) -> &str {
    let prefix = b"fs-check/file ";
    out[..prefix.len()].copy_from_slice(prefix);
    let at = prefix.len();
    out[at] = b'0' + (i / 10) as u8;
    out[at + 1] = b'0' + (i % 10) as u8;
    out[at + 2..at + 6].copy_from_slice(b".txt");
    core::str::from_utf8(&out[..at + 6]).unwrap()
}

/// Creates, writes, reads back, renames and removes files and folders
/// under /disk/fs-check. It leaves "fs-check/Renamed folder/nota con un
/// nome lungo.txt" and "fs-check/big copy.bin" (5000 bytes) behind.
/// The free space goes down when a file grows and back when it goes.
fn space_check(disk: &mut Mount) -> Result<(u64, u64), (&'static str, i64)> {
    const PATH: &str = "fs-check-space.bin";
    let _ = disk.remove(PATH);
    let (total, free) = disk.statfs().map_err(|e| ("statfs", e))?;
    if total == 0 || free > total {
        return Err(("sizes", 0));
    }
    let mut f = disk.create(PATH, false).map_err(|e| ("create", e))?;
    let data = [0x5au8; 4096];
    for i in 0..25 {
        disk.write_all(&mut f, i * 4096, &data).map_err(|e| ("write", e))?;
    }
    disk.close(f);
    let (_, during) = disk.statfs().map_err(|e| ("statfs", e))?;
    disk.remove(PATH).map_err(|e| ("remove", e))?;
    let (_, after) = disk.statfs().map_err(|e| ("statfs", e))?;
    // Other services may write at the same time, so only the direction
    // of each change is checked.
    if during + 100_000 > free || after < during + 100_000 {
        return Err(("free space follows the file", (free - during) as i64));
    }
    Ok((total, free))
}

/// A file that asks for the speed check (only the desktop test writes it).
const SPEED_FLAG: &str = "FoddiOS/fs-check-speed";
/// Size of the speed check's file, in MiB. Small enough that the disk
/// stays responsive for the rest of the desktop test: with 16 MiB and
/// 200 files, other programs waited about 20 s for the disk.
const SPEED_MIB: u64 = 4;
/// Files the speed check creates in one folder (enough for many `~N`
/// short aliases with the same start).
const SPEED_FILES: usize = 64;

/// The speed check's folder: inside FoddiOS/, so the disk's top folder
/// (and the Files navigation pane other steps click on) does not change.
const SPEED_DIR: &str = "FoddiOS/fs-check-speed.d";

/// Formats "FoddiOS/fs-check-speed.d/app_resources_NNN.pak": long names with the
/// same start, as an installer writes them, so every file gets a `~N`
/// short alias.
fn speed_name(i: usize, out: &mut [u8; 48]) -> &str {
    let prefix = b"FoddiOS/fs-check-speed.d/app_resources_";
    out[..prefix.len()].copy_from_slice(prefix);
    let at = prefix.len();
    out[at] = b'0' + (i / 100 % 10) as u8;
    out[at + 1] = b'0' + (i / 10 % 10) as u8;
    out[at + 2] = b'0' + (i % 10) as u8;
    out[at + 3..at + 7].copy_from_slice(b".pak");
    core::str::from_utf8(&out[..at + 7]).unwrap()
}

/// Milliseconds for the large write, its read and the many small files.
type Times = (u64, u64, u64);

/// Writes a large file in order and reads it back, then creates and
/// removes many files in one folder, and returns how long each part took
/// (ms). The times are printed so a slow FAT server shows in the log; the
/// test checks that everything worked. `None` when the disk is too full.
fn speed_check(disk: &mut Mount) -> Result<Option<Times>, (&'static str, i64)> {
    use libfoddi::syscall::uptime_ms;
    const PATH: &str = "FoddiOS/fs-check-speed.bin";
    let step = |s: &'static str| move |e: i64| (s, e);
    let mut name = [0u8; 48];
    // Leftovers of an interrupted earlier run.
    let _ = disk.remove(PATH);
    for i in 0..SPEED_FILES {
        let _ = disk.remove(speed_name(i, &mut name));
    }
    let _ = disk.remove(SPEED_DIR);
    let size = SPEED_MIB << 20;
    let (_, free) = disk.statfs().map_err(step("statfs"))?;
    if free < 2 * size {
        return Ok(None);
    }

    let start = uptime_ms();
    let mut file = disk.create(PATH, false).map_err(step("create"))?;
    let mut piece = [0u8; 16384];
    let mut offset = 0u64;
    while offset < size {
        for (i, b) in piece.iter_mut().enumerate() {
            *b = pattern(offset + i as u64);
        }
        disk.write_all(&mut file, offset, &piece).map_err(step("write"))?;
        offset += piece.len() as u64;
    }
    disk.close(file);
    let written = uptime_ms();
    let ok = check_pattern(disk, PATH, size).map_err(step("read"))?;
    let read = uptime_ms();
    disk.remove(PATH).map_err(step("remove"))?;
    if !ok {
        return Err(("contents", 0));
    }

    let begin = uptime_ms();
    let dir = disk.create(SPEED_DIR, true).map_err(step("create folder"))?;
    disk.close(dir);
    for i in 0..SPEED_FILES {
        let mut f = disk.create(speed_name(i, &mut name), false).map_err(step("create many"))?;
        disk.write_all(&mut f, 0, &piece[..100]).map_err(step("write many"))?;
        disk.close(f);
    }
    if count(disk, SPEED_DIR).map_err(step("list many"))? != SPEED_FILES as u64 {
        return Err(("folder entry count", 0));
    }
    for i in 0..SPEED_FILES {
        disk.remove(speed_name(i, &mut name)).map_err(step("remove many"))?;
    }
    disk.remove(SPEED_DIR).map_err(step("remove folder"))?;
    let end = uptime_ms();
    Ok(Some((written - start, read - written, end - begin)))
}

fn write_checks(disk: &mut Mount) -> Result<(), (&'static str, i64)> {
    use libfoddi::syscall::{EEXIST, ENOTEMPTY};
    // Leftovers of an interrupted earlier run.
    for path in [
        "fs-check/Renamed folder/nota con un nome lungo.txt",
        "fs-check/Renamed folder",
        "fs-check/Una cartella nuova/nota con un nome lungo.txt",
        "fs-check/Una cartella nuova",
        "fs-check/big copy.bin",
    ] {
        let _ = disk.remove(path);
    }
    let mut name = [0u8; 32];
    for i in 0..40 {
        let _ = disk.remove(numbered(i, &mut name));
    }
    let _ = disk.remove("fs-check");

    let step = |s: &'static str| move |e: i64| (s, e);
    let dir = disk.create("fs-check", true).map_err(step("create folder"))?;
    disk.close(dir);
    let sub = disk.create("fs-check/Una cartella nuova", true).map_err(step("create subfolder"))?;
    disk.close(sub);
    match disk.create("FS-CHECK", true) {
        Err(EEXIST) => {}
        _ => return Err(("refuse a taken name", 0)),
    }
    let note = "fs-check/Una cartella nuova/nota con un nome lungo.txt";
    let text = "Scritto da FoddiOS: è vero!".as_bytes();
    let mut file = disk.create(note, false).map_err(step("create file"))?;
    disk.write_all(&mut file, 0, text).map_err(step("write file"))?;
    disk.close(file);
    let mut back = [0u8; 64];
    let n = slurp(disk, note, &mut back).map_err(step("read file"))?;
    if &back[..n] != text {
        return Err(("file contents", 0));
    }

    // A large file written in odd-sized pieces, then shortened.
    let big = "fs-check/big copy.bin";
    let mut file = disk.create(big, false).map_err(step("create big file"))?;
    let mut piece = [0u8; 7000];
    let mut offset = 0u64;
    while offset < 200_000 {
        let n = (200_000 - offset).min(piece.len() as u64) as usize;
        for (i, b) in piece[..n].iter_mut().enumerate() {
            *b = pattern(offset + i as u64);
        }
        disk.write_all(&mut file, offset, &piece[..n]).map_err(step("write big file"))?;
        offset += n as u64;
    }
    disk.close(file);
    if !check_pattern(disk, big, 200_000).map_err(step("read big file"))? {
        return Err(("big file contents", 0));
    }
    let mut file = disk.open(big).map_err(step("reopen big file"))?;
    disk.truncate(&mut file, 5000).map_err(step("truncate"))?;
    disk.close(file);
    if !check_pattern(disk, big, 5000).map_err(step("read truncated file"))? {
        return Err(("truncated file contents", 0));
    }

    // Enough files to make the folder grow past one cluster.
    for i in 0..40 {
        let file = disk.create(numbered(i, &mut name), false).map_err(step("create many"))?;
        disk.close(file);
    }
    if count(disk, "fs-check").map_err(step("list many"))? != 42 {
        return Err(("folder entry count", 0));
    }
    // Removing an entry already listed, in the middle of a listing, makes
    // no later entry slip past.
    let dir = disk.open("fs-check").map_err(step("open folder"))?;
    let (mut listed, mut at) = (0u64, 0u64);
    while let Some(e) = disk.read_dir(&dir, at).map_err(step("list while removing"))? {
        if e.name().starts_with("file ") {
            listed += 1;
        }
        if at == 20 {
            disk.remove(numbered(0, &mut name)).map_err(step("remove while listing"))?;
        }
        at += 1;
    }
    disk.close(dir);
    if listed != 40 {
        println!("fs-check: {listed} of 40 files listed while one listed earlier was removed");
        return Err(("list while removing", 0));
    }
    for i in 1..40 {
        disk.remove(numbered(i, &mut name)).map_err(step("remove many"))?;
    }

    // Rename a folder and find its file at the new place.
    disk.rename("fs-check/Una cartella nuova", "fs-check/Renamed folder")
        .map_err(step("rename folder"))?;
    let moved = "fs-check/Renamed folder/nota con un nome lungo.txt";
    let n = slurp(disk, moved, &mut back).map_err(step("read moved file"))?;
    if &back[..n] != text {
        return Err(("moved file contents", 0));
    }
    match disk.remove("fs-check/Renamed folder") {
        Err(ENOTEMPTY) => {}
        _ => return Err(("refuse removing a full folder", 0)),
    }
    // The rest stays on the disk so the host can check it (fsck, mdir);
    // the next run starts by removing it.
    Ok(())
}
