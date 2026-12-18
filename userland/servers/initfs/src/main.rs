//! `initfs`: a read-only filesystem over the initrd (a ustar archive the
//! bootloader loaded). It serves the FS protocol of `libfoddi::fs`; vfs
//! mounts it as `/boot`. All files sit in one root directory.
//!
//! Capabilities: 0 = the initfs endpoint (receive), 1 = the initrd memory
//! object (read-only).

#![no_std]
#![no_main]

use libfoddi::fs::{self, Clients};
use libfoddi::ipc::{self, Handle, Message, NO_CAP};
use libfoddi::println;
use libfoddi::syscall::{EBADF, EINVAL, EISDIR, ENOENT, ENOMEM, ENOTDIR, EROFS};

libfoddi::entry!(main);

const ENDPOINT: Handle = 0;
const INITRD: Handle = 1;
const INITRD_ADDR: u64 = 0x1000_0000;
const CLIENTS_BASE: u64 = 0x4000_0000;
const BLOCK: usize = 512;

/// One file of the archive.
#[derive(Clone, Copy)]
struct Entry {
    name: &'static [u8],
    data: &'static [u8],
}

fn octal(field: &[u8]) -> Option<usize> {
    let mut v = 0usize;
    for &c in field {
        match c {
            b'0'..=b'7' => v = v.checked_mul(8)?.checked_add((c - b'0') as usize)?,
            b' ' | 0 => {}
            _ => return None,
        }
    }
    Some(v)
}

/// Regular file number `index` of the archive.
fn entry(archive: &'static [u8], index: usize) -> Option<Entry> {
    let mut data = archive;
    let mut n = 0;
    loop {
        if data.len() < BLOCK || data[..BLOCK].iter().all(|&b| b == 0) {
            return None;
        }
        let header = &data[..BLOCK];
        let size = octal(&header[124..136])?;
        let end = BLOCK.checked_add(size)?;
        if end > data.len() {
            return None;
        }
        let name_len = header[..100].iter().position(|&c| c == 0).unwrap_or(100);
        let mut name = &header[..name_len];
        if name.starts_with(b"./") {
            name = &name[2..];
        }
        let body = &data[BLOCK..end];
        let kind = header[156];
        data = &data[(BLOCK + size.div_ceil(BLOCK) * BLOCK).min(data.len())..];
        if kind == b'0' || kind == 0 {
            if n == index {
                return Some(Entry { name, data: body });
            }
            n += 1;
        }
    }
}

const ROOT: usize = usize::MAX;
/// The whole archive, readable as `/boot/.initrd.tar` (not listed): the
/// installer and the updater copy it to the disk.
const ARCHIVE: usize = usize::MAX - 1;
const ARCHIVE_NAME: &[u8] = b".initrd.tar";
const MAX_OPEN: usize = 64;

/// Open files: (owner badge, entry index or ROOT).
struct OpenFiles([Option<(u64, usize)>; MAX_OPEN]);

impl OpenFiles {
    fn insert(&mut self, badge: u64, what: usize) -> Option<usize> {
        let i = self.0.iter().position(Option::is_none)?;
        self.0[i] = Some((badge, what));
        Some(i)
    }

    fn get(&self, badge: u64, id: u64) -> Option<usize> {
        match self.0.get(id as usize)? {
            Some((b, what)) if *b == badge => Some(*what),
            _ => None,
        }
    }
}

fn main() -> i32 {
    let size = match ipc::mem_map(INITRD, INITRD_ADDR) {
        Ok(s) => s as usize,
        Err(e) => {
            println!("initfs: cannot map the initrd: error {e}");
            return 1;
        }
    };
    // SAFETY: the initrd object is mapped read-only at INITRD_ADDR for the
    // whole life of the process.
    let archive: &'static [u8] =
        unsafe { core::slice::from_raw_parts(INITRD_ADDR as *const u8, size) };
    let files = (0..).take_while(|&i| entry(archive, i).is_some()).count();
    println!("initfs: ready, {files} files");

    let mut clients = Clients::new(CLIENTS_BASE);
    let mut open = OpenFiles([None; MAX_OPEN]);
    let mut msg = Message::new(0);
    let Ok((mut token, mut badge)) = ipc::recv_badged(ENDPOINT, &mut msg) else { return 1 };
    loop {
        let mut reply = Message::new(0);
        let result: Result<(), i64> = (|| {
            if msg.label == fs::FS_ATTACH {
                if msg.cap == NO_CAP {
                    return Err(EINVAL);
                }
                return clients.attach(badge, msg.cap as Handle);
            }
            if msg.label == fs::FS_DETACH {
                for slot in open.0.iter_mut() {
                    if slot.is_some_and(|(b, _)| b == badge) {
                        *slot = None;
                    }
                }
                clients.detach(badge);
                return Ok(());
            }
            let buf = clients.buffer(badge).ok_or(EINVAL)?;
            match msg.label {
                fs::FS_OPEN => {
                    let len = msg.data[0] as usize;
                    let path = buf.get(..len).ok_or(EINVAL)?;
                    let path = path.strip_prefix(b"/").unwrap_or(path);
                    let (what, size, dir) = if path.is_empty() {
                        (ROOT, 0, true)
                    } else if path == ARCHIVE_NAME {
                        (ARCHIVE, archive.len() as u64, false)
                    } else {
                        let i = (0..files)
                            .find(|&i| entry(archive, i).is_some_and(|e| e.name == path))
                            .ok_or(ENOENT)?;
                        (i, entry(archive, i).unwrap().data.len() as u64, false)
                    };
                    let id = open.insert(badge, what).ok_or(ENOMEM)?;
                    reply.data[..3].copy_from_slice(&[id as u64, size, dir as u64]);
                    Ok(())
                }
                fs::FS_READ => {
                    let what = open.get(badge, msg.data[0]).ok_or(EBADF)?;
                    if what == ROOT {
                        return Err(EISDIR);
                    }
                    let data = if what == ARCHIVE {
                        archive
                    } else {
                        entry(archive, what).ok_or(EBADF)?.data
                    };
                    let start = (msg.data[1] as usize).min(data.len());
                    let n = (msg.data[2] as usize).min(buf.len()).min(data.len() - start);
                    buf[..n].copy_from_slice(&data[start..start + n]);
                    reply.data[0] = n as u64;
                    Ok(())
                }
                fs::FS_READDIR => {
                    if open.get(badge, msg.data[0]).ok_or(EBADF)? != ROOT {
                        return Err(ENOTDIR);
                    }
                    if let Some(e) = entry(archive, msg.data[1] as usize) {
                        let n = e.name.len().min(64).min(buf.len());
                        buf[..n].copy_from_slice(&e.name[..n]);
                        reply.data[..4].copy_from_slice(&[n as u64, e.data.len() as u64, 0, 1]);
                    }
                    Ok(())
                }
                fs::FS_CLOSE => {
                    open.get(badge, msg.data[0]).ok_or(EBADF)?;
                    open.0[msg.data[0] as usize] = None;
                    Ok(())
                }
                fs::FS_CREATE | fs::FS_WRITE | fs::FS_TRUNCATE | fs::FS_RENAME | fs::FS_REMOVE => {
                    Err(EROFS)
                }
                _ => Err(EINVAL),
            }
        })();
        if let Err(e) = result {
            reply = Message::new(e as u64);
        }
        let _ = ipc::reply(token, &reply);
        match ipc::recv_badged(ENDPOINT, &mut msg) {
            Ok((t, b)) => (token, badge) = (t, b),
            Err(_) => return 1,
        }
    }
}
