//! Filesystem check: lists `/boot`, then lists `/disk` and reads files from
//! it through vfs, the fat server and the virtio block driver.
//!
//! Capabilities: 0 = the vfs endpoint.

#![no_std]
#![no_main]

use libfoddi::fs::{FileInfo, Mount};
use libfoddi::ipc::Handle;
use libfoddi::println;

libfoddi::entry!(main);

const VFS: Handle = 0;

fn list(mount: &mut Mount, label: &str, dir: &FileInfo) -> usize {
    let mut n = 0;
    while let Ok(Some(e)) = mount.read_dir(dir, n as u64) {
        let kind = if e.is_dir { "dir " } else { "file" };
        println!("fs-check: {label}{} ({kind}, {} bytes)", e.name(), e.size);
        n += 1;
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
    println!("fs-check: done");
    0
}
