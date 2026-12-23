//! CREATE, CLOSE, READ, WRITE, QUERY_DIRECTORY, QUERY_INFO and SET_INFO
//! on the `Disk` share, backed by the `disk` mount of vfs.

use crate::shares::Root;
use crate::shares::{IPC, Shares};
use crate::{
    CLOSE, Conn, Header, MAX_IO, Open, QUERY_DIRECTORY, QUERY_INFO, READ, Reply, SET_INFO, Server,
    WRITE, fs_status, pipe, status,
};
use foddi_smb::{le, util};
use libfoddi::fs::{FileInfo, Mount, RIGHT_ENTER, RIGHT_READ, RIGHT_WRITE};
use libfoddi::println;
use libfoddi::syscall::ENOENT;

const ATTR_DIRECTORY: u32 = 0x10;
const ATTR_ARCHIVE: u32 = 0x20;
/// Every access right: the administrator may do anything on the share.
const FULL_ACCESS: u32 = 0x001f_01ff;

/// The access rights left on an open file by its permissions.
fn granted(f: &FileInfo) -> u32 {
    // FILE_GENERIC_READ, FILE_GENERIC_WRITE with DELETE, FILE_GENERIC_EXECUTE.
    [(RIGHT_READ, 0x0012_0089), (RIGHT_WRITE, 0x0013_0156), (RIGHT_ENTER, 0x0012_00a0)]
        .iter()
        .filter(|(right, _)| f.denied & right == 0)
        .fold(0, |all, (_, access)| all | access)
}
/// Files the client sees that are not on the disk ("." and "..").
const DOTS: u64 = 2;
/// Allocation unit reported to clients (4 KiB: 8 sectors).
const UNIT: u64 = 4096;
const UNIT_SECTORS: u32 = 8;
const SECTOR: u32 = 512;

// CREATE dispositions and options.
const SUPERSEDE: u32 = 0;
const OPEN: u32 = 1;
const CREATE: u32 = 2;
const OPEN_IF: u32 = 3;
const OVERWRITE: u32 = 4;
const DIRECTORY_FILE: u32 = 0x1;
const NON_DIRECTORY_FILE: u32 = 0x40;
const DELETE_ON_CLOSE: u32 = 0x1000;

/// Converts a share-relative UTF-16 name (`dir\file`) into a mount path
/// (`dir/file`). `None` if it is not valid.
fn mount_path<'o>(name: &[u8], out: &'o mut [u8; 512]) -> Option<&'o str> {
    let mut tmp = [0u8; 512];
    let s = util::utf16_decode(name, &mut tmp)?;
    let mut n = 0;
    for part in s.split(['\\', '/']).filter(|p| !p.is_empty()) {
        if part == "." || part == ".." || part.contains([':', '*', '?', '"', '<', '>', '|']) {
            return None;
        }
        if n > 0 {
            *out.get_mut(n)? = b'/';
            n += 1;
        }
        out.get_mut(n..n + part.len())?.copy_from_slice(part.as_bytes());
        n += part.len();
    }
    core::str::from_utf8(&out[..n]).ok()
}

/// The system folder is not shared.
fn hidden(path: &str) -> bool {
    path.split('/').next().is_some_and(|top| top.eq_ignore_ascii_case("FoddiOS"))
}

fn attributes(is_dir: bool) -> u32 {
    if is_dir { ATTR_DIRECTORY } else { ATTR_ARCHIVE }
}

fn allocation(size: u64) -> u64 {
    size.div_ceil(4096) * 4096
}

/// Four FILETIMEs (creation, access, write, change) at `b[at..]`.
fn put_times(b: &mut [u8], at: usize, modified: u32) {
    let t = util::fat_to_filetime(modified);
    for i in 0..4 {
        le::put64(b, at + i * 8, t);
    }
}

/// A stable number for a path (FileInternalInformation, FileId).
fn path_id(path: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in path.bytes() {
        h = (h ^ b.to_ascii_lowercase() as u64).wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Whether a directory has entries other than "." and "..".
fn dir_has_entries(disk: &mut Mount, dir: &FileInfo) -> bool {
    let mut i = 0;
    while let Ok(Some(e)) = disk.read_dir(dir, i) {
        if e.name() != "." && e.name() != ".." {
            return true;
        }
        i += 1;
    }
    false
}

/// Appends zeros to a file up to `size`.
fn extend(disk: &mut Mount, file: &mut FileInfo, size: u64) -> Result<(), i64> {
    let zeros = [0u8; 4096];
    while file.size < size {
        let n = ((size - file.size) as usize).min(zeros.len());
        let at = file.size;
        disk.write_all(file, at, &zeros[..n])?;
    }
    Ok(())
}

pub fn create(
    server: &mut Server,
    c: &mut Conn,
    h: &Header,
    msg: &[u8],
    body: &[u8],
    r: &mut Reply,
    last_file: &mut Option<u64>,
) {
    if body.len() < 56 {
        return r.error(status::INVALID_PARAMETER);
    }
    let disposition = le::u32(body, 36);
    let options = le::u32(body, 40);
    let off = le::u16(body, 44) as usize;
    let len = le::u16(body, 46) as usize;
    let name = if len == 0 { &[][..] } else { msg.get(off..off + len).unwrap_or(&[0xff]) };
    let mut pb = [0u8; 512];
    let Some(path) = mount_path(name, &mut pb) else {
        return r.error(status::OBJECT_NAME_INVALID);
    };
    let Some((share, writable)) =
        c.trees.iter().flatten().find(|t| t.id == h.tree_id).map(|t| (t.share, t.writable))
    else {
        return r.error(status::NETWORK_NAME_DELETED);
    };
    if share == IPC {
        return open_pipe(c, h, path, r, last_file);
    }
    let Some(mut disk) = server.shares.mount(share, &c.session.who) else {
        return r.error(status::NETWORK_NAME_DELETED);
    };
    // The system folder is on the Disk share only.
    if share == 0 && hidden(path) {
        return r.error(status::ACCESS_DENIED);
    }
    if disposition > 5 {
        return r.error(status::INVALID_PARAMETER);
    }
    // A read-only share opens existing files for reading only.
    const WRITE_ACCESS: u32 = 0x0000_0002 // FILE_WRITE_DATA
        | 0x0000_0004 // FILE_APPEND_DATA
        | 0x0000_0010 // FILE_WRITE_EA
        | 0x0000_0100 // FILE_WRITE_ATTRIBUTES
        | 0x0001_0000 // DELETE
        | 0x0004_0000 // WRITE_DAC
        | 0x0008_0000 // WRITE_OWNER
        | 0x1000_0000 // GENERIC_ALL
        | 0x4000_0000; // GENERIC_WRITE
    const READ_ACCESS: u32 = 0x0000_0001 // FILE_READ_DATA
        | 0x1000_0000 // GENERIC_ALL
        | 0x8000_0000; // GENERIC_READ
    let desired = le::u32(body, 24);
    if !writable
        && (desired & WRITE_ACCESS != 0
            || options & DELETE_ON_CLOSE != 0
            || !matches!(disposition, OPEN | OPEN_IF))
    {
        return r.error(status::ACCESS_DENIED);
    }
    let Some(slot) = c.opens.iter().position(|o| o.is_none()) else {
        return r.error(status::INSUFFICIENT_RESOURCES);
    };
    let (mut file, action) = match disk.open(path) {
        Ok(f) => {
            let refuse = if disposition == CREATE {
                Some(status::OBJECT_NAME_COLLISION)
            } else if options & DIRECTORY_FILE != 0 && !f.is_dir {
                Some(status::NOT_A_DIRECTORY)
            } else if options & NON_DIRECTORY_FILE != 0 && f.is_dir {
                Some(status::FILE_IS_A_DIRECTORY)
            } else {
                None
            };
            if let Some(st) = refuse {
                disk.close(f);
                return r.error(st);
            }
            let mut f = f;
            if !f.is_dir && !matches!(disposition, OPEN | CREATE | OPEN_IF) {
                if let Err(e) = disk.truncate(&mut f, 0) {
                    disk.close(f);
                    return r.error(fs_status(e));
                }
                (f, if disposition == SUPERSEDE { 0 } else { 3 })
            } else {
                (f, 1)
            }
        }
        Err(ENOENT) if !path.is_empty() => {
            if disposition == OPEN || disposition == OVERWRITE {
                return r.error(status::OBJECT_NAME_NOT_FOUND);
            }
            if !writable {
                return r.error(status::ACCESS_DENIED);
            }
            match disk.create(path, options & DIRECTORY_FILE != 0) {
                Ok(f) => (f, 2),
                Err(e) => return r.error(fs_status(e)),
            }
        }
        Err(e) => return r.error(fs_status(e)),
    };
    // What the permissions of the file refuse (on volumes that have them).
    let write = desired & WRITE_ACCESS != 0 || options & DELETE_ON_CLOSE != 0;
    let read = desired & READ_ACCESS != 0;
    if (write && file.denied & RIGHT_WRITE != 0) || (read && file.denied & RIGHT_READ != 0) {
        disk.close(file);
        return r.error(status::ACCESS_DENIED);
    }
    if file.is_dir {
        file.size = 0;
    }
    if options & DELETE_ON_CLOSE != 0
        && (path.is_empty() || (file.is_dir && dir_has_entries(&mut disk, &file)))
    {
        disk.close(file);
        return r.error(if path.is_empty() {
            status::ACCESS_DENIED
        } else {
            status::DIRECTORY_NOT_EMPTY
        });
    }
    let id = c.next_id;
    c.next_id += 1;
    let mut open = Open {
        id,
        tree: h.tree_id,
        share,
        file,
        path: [0; 512],
        path_len: path.len(),
        delete_on_close: options & DELETE_ON_CLOSE != 0,
        cursor: 0,
        pattern: [0; 256],
        pattern_len: 0,
        listed: false,
        pipe: false,
    };
    open.path[..path.len()].copy_from_slice(path.as_bytes());
    c.opens[slot] = Some(open);
    *last_file = Some(id);
    if action == 2 {
        println!("smbd: created '{path}'");
    }

    let b = r.body();
    b[..89].fill(0);
    le::put16(b, 0, 89);
    le::put32(b, 4, action);
    put_times(b, 8, file.modified);
    le::put64(b, 40, allocation(file.size));
    le::put64(b, 48, file.size);
    le::put32(b, 56, attributes(file.is_dir));
    le::put64(b, 64, id);
    le::put64(b, 72, id);
    r.len = 89;
}

/// The handlers that work on an open file.
pub fn with_file(
    server: &mut Server,
    c: &mut Conn,
    h: &Header,
    body: &[u8],
    r: &mut Reply,
    last_file: Option<u64>,
) {
    let at = match h.command {
        CLOSE | QUERY_DIRECTORY => 8,
        READ | WRITE | SET_INFO => 16,
        QUERY_INFO => 24,
        _ => return r.error(status::NOT_SUPPORTED),
    };
    if body.len() < at + 16 {
        return r.error(status::INVALID_PARAMETER);
    }
    let mut id = le::u64(body, at);
    if id == u64::MAX && le::u64(body, at + 8) == u64::MAX {
        id = last_file.unwrap_or(0);
    }
    let Some(slot) =
        c.opens.iter().position(|o| o.is_some_and(|o| o.id == id && o.tree == h.tree_id))
    else {
        return r.error(status::FILE_CLOSED);
    };
    if c.opens[slot].is_some_and(|o| o.pipe) {
        return pipe_op(&server.shares, c, slot, h, body, r);
    }
    let share = c.opens[slot].map_or(IPC, |o| o.share);
    let writable = c.trees.iter().flatten().any(|t| t.id == h.tree_id && t.writable);
    if !writable && matches!(h.command, WRITE | SET_INFO) {
        return r.error(status::ACCESS_DENIED);
    }
    let Some(mut disk) = server.shares.mount(share, &c.session.who) else {
        return r.error(status::NETWORK_NAME_DELETED);
    };
    if h.command == CLOSE {
        if let Some(open) = c.opens[slot].take() {
            close(&mut disk, open, body, r);
        }
        return;
    }
    let Some(open) = c.opens[slot].as_mut() else { return };
    match h.command {
        READ => read(&mut disk, open, body, r),
        WRITE => write(&mut disk, open, body, r),
        QUERY_DIRECTORY => query_directory(&mut disk, open, body, r),
        QUERY_INFO => query_info(&mut disk, open, body, r),
        _ => set_info(&mut disk, open, body, r),
    }
}

/// FSCTL_PIPE_TRANSCEIVE: a write and a read on a pipe in one request.
pub const FSCTL_PIPE_TRANSCEIVE: u32 = 0x0011_c017;

/// Opens a named pipe on IPC$.
fn open_pipe(c: &mut Conn, h: &Header, name: &str, r: &mut Reply, last_file: &mut Option<u64>) {
    if !pipe::known(name) {
        return r.error(status::OBJECT_NAME_NOT_FOUND);
    }
    let Some(slot) = c.opens.iter().position(|o| o.is_none()) else {
        return r.error(status::INSUFFICIENT_RESOURCES);
    };
    let id = c.next_id;
    c.next_id += 1;
    c.opens[slot] = Some(Open {
        id,
        tree: h.tree_id,
        share: IPC,
        file: FileInfo { id: 0, size: 0, is_dir: false, modified: 0, denied: 0 },
        path: [0; 512],
        path_len: 0,
        delete_on_close: false,
        cursor: 0,
        pattern: [0; 256],
        pattern_len: 0,
        listed: false,
        pipe: true,
    });
    c.pipe_len = 0;
    *last_file = Some(id);
    let b = r.body();
    b[..89].fill(0);
    le::put16(b, 0, 89);
    le::put32(b, 4, 1); // opened
    le::put32(b, 56, 0x80); // FILE_ATTRIBUTE_NORMAL
    le::put64(b, 64, id);
    le::put64(b, 72, id);
    r.len = 89;
}

/// READ, WRITE, CLOSE and QUERY_INFO on a named pipe.
fn pipe_op(shares: &Shares, c: &mut Conn, slot: usize, h: &Header, body: &[u8], r: &mut Reply) {
    match h.command {
        CLOSE => {
            c.opens[slot] = None;
            c.pipe_len = 0;
            r.len = 60;
            let b = r.body();
            b[..60].fill(0);
            le::put16(b, 0, 60);
        }
        WRITE => {
            let off = (le::u16(body, 2) as usize).saturating_sub(64);
            let len = le::u32(body, 4) as usize;
            let Some(data) = body.get(off..off + len) else {
                return r.error(status::INVALID_PARAMETER);
            };
            let who = c.session.who;
            c.pipe_len = pipe::transact(shares, &who, data, &mut c.pipe_out);
            let b = r.body();
            b[..17].fill(0);
            le::put16(b, 0, 17);
            le::put32(b, 4, len as u32);
            r.len = 17;
        }
        READ => {
            if c.pipe_len == 0 {
                return r.error(status::PIPE_EMPTY);
            }
            let want = (le::u32(body, 4) as usize).min(c.pipe_len);
            let n = c.pipe_len;
            let b = r.body();
            b[..16].fill(0);
            le::put16(b, 0, 17);
            b[2] = 64 + 16;
            le::put32(b, 4, want as u32);
            b[16..16 + want].copy_from_slice(&c.pipe_out[..want]);
            c.pipe_out.copy_within(want..n, 0);
            c.pipe_len = n - want;
            if c.pipe_len > 0 {
                r.status = status::BUFFER_OVERFLOW;
            }
            r.len = 16 + want.max(1);
        }
        QUERY_INFO if body[2] == 1 && body[3] == 5 => {
            // FileStandardInformation of a pipe.
            let b = r.body();
            b[..8 + 24].fill(0);
            le::put16(b, 0, 9);
            le::put16(b, 2, 64 + 8);
            le::put32(b, 4, 24);
            le::put32(b, 8 + 16, 1);
            b[8 + 20] = 1; // delete pending, as Windows reports for pipes
            r.len = 8 + 24;
        }
        _ => r.error(status::NOT_SUPPORTED),
    }
}

/// IOCTL FSCTL_PIPE_TRANSCEIVE.
pub fn transceive(
    shares: &Shares,
    c: &mut Conn,
    h: &Header,
    body: &[u8],
    r: &mut Reply,
    last_file: Option<u64>,
) {
    if body.len() < 56 {
        return r.error(status::INVALID_PARAMETER);
    }
    let mut id = le::u64(body, 8);
    if id == u64::MAX {
        id = last_file.unwrap_or(0);
    }
    if !c.opens.iter().flatten().any(|o| o.id == id && o.tree == h.tree_id && o.pipe) {
        return r.error(status::FILE_CLOSED);
    }
    let in_off = (le::u32(body, 24) as usize).saturating_sub(64);
    let in_len = le::u32(body, 28) as usize;
    let max_out = le::u32(body, 44) as usize;
    let Some(input) = body.get(in_off..in_off + in_len) else {
        return r.error(status::INVALID_PARAMETER);
    };
    let mut tmp = [0u8; 2048];
    let n = pipe::transact(shares, &c.session.who, input, &mut tmp).min(max_out);
    let b = r.body();
    b[..48].fill(0);
    le::put16(b, 0, 49);
    le::put32(b, 4, FSCTL_PIPE_TRANSCEIVE);
    le::put64(b, 8, id);
    le::put64(b, 16, id);
    le::put32(b, 24, 64 + 48);
    le::put32(b, 32, 64 + 48);
    le::put32(b, 36, n as u32);
    b[48..48 + n].copy_from_slice(&tmp[..n]);
    r.len = 48 + n.max(1);
}

fn close(disk: &mut Root, open: Open, body: &[u8], r: &mut Reply) {
    disk.close(open.file);
    r.len = 60;
    let b = r.body();
    b[..60].fill(0);
    le::put16(b, 0, 60);
    if open.delete_on_close {
        match disk.remove(open.path()) {
            Ok(()) => println!("smbd: deleted '{}'", open.path()),
            Err(e) => println!("smbd: cannot delete '{}': error {e}", open.path()),
        }
        return;
    }
    if le::u16(body, 2) & 1 != 0 {
        let f = &open.file;
        le::put16(b, 2, 1);
        put_times(b, 8, f.modified);
        le::put64(b, 40, allocation(f.size));
        le::put64(b, 48, f.size);
        le::put32(b, 56, attributes(f.is_dir));
    }
}

fn read(disk: &mut Mount, open: &mut Open, body: &[u8], r: &mut Reply) {
    if body.len() < 48 {
        return r.error(status::INVALID_PARAMETER);
    }
    if open.file.is_dir {
        return r.error(status::INVALID_DEVICE_REQUEST);
    }
    let len = (le::u32(body, 4) as usize).min(MAX_IO);
    let offset = le::u64(body, 8);
    if offset >= open.file.size && len > 0 {
        return r.error(status::END_OF_FILE);
    }
    let b = r.body();
    let mut n = 0;
    while n < len {
        match disk.read(&open.file, offset + n as u64, &mut b[16 + n..16 + len]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) => return r.error(fs_status(e)),
        }
    }
    b[..16].fill(0);
    le::put16(b, 0, 17);
    b[2] = 64 + 16;
    le::put32(b, 4, n as u32);
    r.len = 16 + n.max(1);
}

fn write(disk: &mut Mount, open: &mut Open, body: &[u8], r: &mut Reply) {
    if body.len() < 48 {
        return r.error(status::INVALID_PARAMETER);
    }
    let off = (le::u16(body, 2) as usize).saturating_sub(64);
    let len = le::u32(body, 4) as usize;
    let offset = le::u64(body, 8);
    let Some(data) = body.get(off..off + len) else {
        return r.error(status::INVALID_PARAMETER);
    };
    if open.file.is_dir {
        return r.error(status::FILE_IS_A_DIRECTORY);
    }
    if offset > open.file.size
        && let Err(e) = extend(disk, &mut open.file, offset)
    {
        return r.error(fs_status(e));
    }
    if let Err(e) = disk.write_all(&mut open.file, offset, data) {
        return r.error(fs_status(e));
    }
    let b = r.body();
    b[..17].fill(0);
    le::put16(b, 0, 17);
    le::put32(b, 4, len as u32);
    r.len = 17;
}

/// Writes one directory entry of `class` at `b[at..]`; returns its
/// length, or `None` if it does not fit before `end`.
#[allow(clippy::too_many_arguments)]
fn dir_entry(
    b: &mut [u8],
    at: usize,
    end: usize,
    class: u8,
    name: &str,
    size: u64,
    is_dir: bool,
    modified: u32,
    file_id: u64,
) -> Option<usize> {
    let fixed = match class {
        0x01 => 64,
        0x02 => 68,
        0x03 => 94,
        0x0c => 12,
        0x25 => 104,
        0x26 => 80,
        _ => return None,
    };
    let mut nb = [0u8; 512];
    let nl = util::utf16_encode(name, &mut nb)?;
    let total = fixed + nl;
    if at + total > end {
        return None;
    }
    let e = &mut b[at..at + total];
    e.fill(0);
    if class == 0x0c {
        le::put32(e, 8, nl as u32);
    } else {
        put_times(e, 8, modified);
        le::put64(e, 40, size);
        le::put64(e, 48, allocation(size));
        le::put32(e, 56, attributes(is_dir));
        le::put32(e, 60, nl as u32);
    }
    match class {
        0x25 => le::put64(e, 96, file_id),
        0x26 => le::put64(e, 72, file_id),
        _ => {}
    }
    e[fixed..].copy_from_slice(&nb[..nl]);
    Some(total)
}

fn query_directory(disk: &mut Mount, open: &mut Open, body: &[u8], r: &mut Reply) {
    if body.len() < 32 {
        return r.error(status::INVALID_PARAMETER);
    }
    if !open.file.is_dir {
        return r.error(status::INVALID_PARAMETER);
    }
    let class = body[2];
    let flags = body[3];
    if !matches!(class, 0x01 | 0x02 | 0x03 | 0x0c | 0x25 | 0x26) {
        return r.error(status::INVALID_INFO_CLASS);
    }
    let off = (le::u16(body, 24) as usize).saturating_sub(64);
    let len = le::u16(body, 26) as usize;
    let max = (le::u32(body, 28) as usize).min(MAX_IO);
    if flags & (0x01 | 0x10) != 0 || !open.listed {
        let mut pb = [0u8; 256];
        let pattern = body
            .get(off..off + len)
            .filter(|p| !p.is_empty())
            .and_then(|p| util::utf16_decode(p, &mut pb))
            .unwrap_or("*");
        let n = pattern.len().min(open.pattern.len());
        open.pattern[..n].copy_from_slice(&pattern.as_bytes()[..n]);
        open.pattern_len = n;
        open.cursor = 0;
    }
    let first = !open.listed || flags & (0x01 | 0x10) != 0;
    open.listed = true;
    let pattern_buf = open.pattern;
    let pattern = core::str::from_utf8(&pattern_buf[..open.pattern_len]).unwrap_or("*");
    let at_root = open.path_len == 0;
    let b = r.body();
    let end = 8 + max;
    let mut at = 8;
    let mut prev: Option<usize> = None;
    let mut count = 0;
    loop {
        let (name_buf, name_len, size, is_dir, modified);
        if open.cursor < DOTS {
            let dots = if open.cursor == 0 { "." } else { ".." };
            let mut nbuf = [0u8; 255];
            nbuf[..dots.len()].copy_from_slice(dots.as_bytes());
            (name_buf, name_len, size, is_dir, modified) =
                (nbuf, dots.len(), 0, true, open.file.modified);
        } else {
            match disk.read_dir(&open.file, open.cursor - DOTS) {
                Ok(Some(e)) => {
                    (name_buf, name_len, size, is_dir, modified) =
                        (e.name, e.name_len, e.size, e.is_dir, e.modified)
                }
                Ok(None) => break,
                Err(e) => return r.error(fs_status(e)),
            }
        }
        let name = core::str::from_utf8(&name_buf[..name_len]).unwrap_or("?");
        let skip = (open.cursor >= DOTS && (name == "." || name == ".."))
            || (at_root && name.eq_ignore_ascii_case("FoddiOS"))
            || !util::wildcard(pattern, name);
        if !skip {
            let start = (at + 7) & !7;
            let id = path_id(name) ^ path_id(open.path());
            let Some(n) = dir_entry(b, start, end, class, name, size, is_dir, modified, id) else {
                break;
            };
            b[at..start].fill(0);
            if let Some(p) = prev {
                le::put32(b, p, (start - p) as u32);
            }
            prev = Some(start);
            at = start + n;
            count += 1;
        }
        open.cursor += 1;
        if count > 0 && flags & 0x02 != 0 {
            break;
        }
    }
    if count == 0 {
        return r.error(if first { status::NO_SUCH_FILE } else { status::NO_MORE_FILES });
    }
    b[..8].fill(0);
    le::put16(b, 0, 9);
    le::put16(b, 2, 64 + 8);
    le::put32(b, 4, (at - 8) as u32);
    r.len = at;
}

/// Writes an info block: `data` of `n` bytes into the QUERY_INFO response.
fn info_reply(r: &mut Reply, max: usize, n: usize, fixed: bool) {
    let b = r.body();
    let (len, st) = if n <= max {
        (n, status::SUCCESS)
    } else if fixed {
        return r.error(status::INFO_LENGTH_MISMATCH);
    } else {
        (max, status::BUFFER_OVERFLOW)
    };
    b[..8].fill(0);
    le::put16(b, 0, 9);
    le::put16(b, 2, 64 + 8);
    le::put32(b, 4, len as u32);
    r.status = st;
    r.len = 8 + len.max(1);
}

fn query_info(disk: &mut Mount, open: &Open, body: &[u8], r: &mut Reply) {
    if body.len() < 40 {
        return r.error(status::INVALID_PARAMETER);
    }
    let kind = body[2];
    let class = body[3];
    let max = (le::u32(body, 4) as usize).min(4096);
    let f = open.file;
    let (total, free) = if kind == 2 {
        disk.statfs().map(|(t, f)| (t / UNIT, f / UNIT)).unwrap_or((0, 0))
    } else {
        (0, 0)
    };
    let d = &mut r.body()[8..8 + 4096];
    d[..512].fill(0);
    let (n, fixed) = match (kind, class) {
        // FileBasicInformation
        (1, 4) => {
            put_times(d, 0, f.modified);
            le::put32(d, 32, attributes(f.is_dir));
            (40, true)
        }
        // FileStandardInformation
        (1, 5) => {
            le::put64(d, 0, allocation(f.size));
            le::put64(d, 8, f.size);
            le::put32(d, 16, 1);
            d[20] = open.delete_on_close as u8;
            d[21] = f.is_dir as u8;
            (24, true)
        }
        (1, 6) => {
            le::put64(d, 0, path_id(open.path()));
            (8, true)
        }
        (1, 7) | (1, 16) | (1, 17) => (4, true),
        (1, 8) => {
            le::put32(d, 0, if f.denied == 0 { FULL_ACCESS } else { granted(&f) });
            (4, true)
        }
        (1, 14) => (8, true),
        // FileAllInformation
        (1, 18) => {
            put_times(d, 0, f.modified);
            le::put32(d, 32, attributes(f.is_dir));
            le::put64(d, 40, allocation(f.size));
            le::put64(d, 48, f.size);
            le::put32(d, 56, 1);
            d[60] = open.delete_on_close as u8;
            d[61] = f.is_dir as u8;
            le::put64(d, 64, path_id(open.path()));
            le::put32(d, 76, if f.denied == 0 { FULL_ACCESS } else { granted(&f) });
            let mut name = [0u8; 516];
            name[0] = b'\\';
            let p = open.path().as_bytes();
            name[1..1 + p.len()].copy_from_slice(p);
            for c in name[1..1 + p.len()].iter_mut().filter(|c| **c == b'/') {
                *c = b'\\';
            }
            let name = core::str::from_utf8(&name[..1 + p.len()]).unwrap_or("\\");
            let nl = util::utf16_encode(name, &mut d[100..]).unwrap_or(0);
            le::put32(d, 96, nl as u32);
            (100 + nl, false)
        }
        // FileStreamInformation: one unnamed data stream for files.
        (1, 22) => {
            if f.is_dir {
                (0, false)
            } else {
                let nl = util::utf16_encode("::$DATA", &mut d[24..]).unwrap_or(0);
                le::put32(d, 4, nl as u32);
                le::put64(d, 8, f.size);
                le::put64(d, 16, allocation(f.size));
                (24 + nl, false)
            }
        }
        // FileNetworkOpenInformation
        (1, 34) => {
            put_times(d, 0, f.modified);
            le::put64(d, 32, allocation(f.size));
            le::put64(d, 40, f.size);
            le::put32(d, 48, attributes(f.is_dir));
            (56, true)
        }
        (1, 35) => {
            le::put32(d, 0, attributes(f.is_dir));
            (8, true)
        }
        // FileFsVolumeInformation
        (2, 1) => {
            le::put32(d, 8, path_id("volume") as u32);
            let nl = util::utf16_encode("FODDIOS", &mut d[18..]).unwrap_or(0);
            le::put32(d, 12, nl as u32);
            (18 + nl, false)
        }
        // FileFsSizeInformation
        (2, 3) => {
            le::put64(d, 0, total);
            le::put64(d, 8, free);
            le::put32(d, 16, UNIT_SECTORS);
            le::put32(d, 20, SECTOR);
            (24, true)
        }
        // FileFsDeviceInformation: a disk.
        (2, 4) => {
            le::put32(d, 0, 7);
            (8, true)
        }
        // FileFsAttributeInformation
        (2, 5) => {
            le::put32(d, 0, 0x2 | 0x4);
            le::put32(d, 4, 255);
            let nl = util::utf16_encode("FAT32", &mut d[12..]).unwrap_or(0);
            le::put32(d, 8, nl as u32);
            (12 + nl, false)
        }
        // FileFsFullSizeInformation
        (2, 7) => {
            le::put64(d, 0, total);
            le::put64(d, 8, free);
            le::put64(d, 16, free);
            le::put32(d, 24, UNIT_SECTORS);
            le::put32(d, 28, SECTOR);
            (32, true)
        }
        // FileFsSectorSizeInformation
        (2, 11) => {
            for i in 0..4 {
                le::put32(d, i * 4, SECTOR);
            }
            (28, true)
        }
        // Security: a self-relative descriptor whose DACL gives Everyone
        // full access.
        (3, _) => {
            d[0] = 1;
            le::put16(d, 2, 0x8004);
            le::put32(d, 16, 20);
            let acl = &mut d[20..48];
            acl[0] = 2;
            le::put16(acl, 2, 28);
            le::put16(acl, 4, 1);
            acl[8] = 0; // ACCESS_ALLOWED_ACE_TYPE
            acl[9] = if f.is_dir { 0x3 } else { 0 };
            le::put16(acl, 10, 20);
            le::put32(acl, 12, FULL_ACCESS);
            acl[16..28].copy_from_slice(&[1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0]);
            (48, false)
        }
        (1 | 2, _) => return r.error(status::INVALID_INFO_CLASS),
        _ => return r.error(status::NOT_SUPPORTED),
    };
    info_reply(r, max, n, fixed);
}

fn set_info(disk: &mut Root, open: &mut Open, body: &[u8], r: &mut Reply) {
    if body.len() < 32 {
        return r.error(status::INVALID_PARAMETER);
    }
    let kind = body[2];
    let class = body[3];
    let len = le::u32(body, 4) as usize;
    let off = (le::u16(body, 8) as usize).saturating_sub(64);
    let Some(data) = body.get(off..off + len) else {
        return r.error(status::INVALID_PARAMETER);
    };
    if kind == 3 {
        // Permissions cannot be changed; accept and ignore.
        return r.empty(2);
    }
    if kind != 1 {
        return r.error(status::NOT_SUPPORTED);
    }
    match class {
        // Times and attributes are not stored separately; accepted.
        4 | 19 => r.empty(2),
        // FileDispositionInformation(Ex)
        13 | 64 => {
            let delete = data.first().is_some_and(|f| f & 1 != 0);
            if delete && open.file.is_dir && dir_has_entries(disk, &open.file) {
                return r.error(status::DIRECTORY_NOT_EMPTY);
            }
            if delete && (open.path_len == 0 || open.file.denied & RIGHT_WRITE != 0) {
                return r.error(status::ACCESS_DENIED);
            }
            open.delete_on_close = delete;
            r.empty(2)
        }
        // FileEndOfFileInformation
        20 => {
            if data.len() < 8 || open.file.is_dir {
                return r.error(status::INVALID_PARAMETER);
            }
            let size = le::u64(data, 0);
            let res = if size > open.file.size {
                extend(disk, &mut open.file, size)
            } else {
                disk.truncate(&mut open.file, size)
            };
            match res {
                Ok(()) => r.empty(2),
                Err(e) => r.error(fs_status(e)),
            }
        }
        // FileRenameInformation
        10 => rename(disk, open, data, r),
        _ => r.error(status::INVALID_INFO_CLASS),
    }
}

fn rename(disk: &mut Root, open: &mut Open, data: &[u8], r: &mut Reply) {
    if data.len() < 20 || open.path_len == 0 {
        return r.error(status::INVALID_PARAMETER);
    }
    let replace = data[0] != 0;
    let nl = le::u32(data, 16) as usize;
    let mut pb = [0u8; 512];
    let Some(new) = data.get(20..20 + nl).and_then(|n| mount_path(n, &mut pb)) else {
        return r.error(status::OBJECT_NAME_INVALID);
    };
    if new.is_empty() || hidden(new) {
        return r.error(status::ACCESS_DENIED);
    }
    let mut old_buf = [0u8; 512];
    let old_len = open.path_len;
    old_buf[..old_len].copy_from_slice(&open.path[..old_len]);
    let old = core::str::from_utf8(&old_buf[..old_len]).unwrap_or("");
    if new == old {
        return r.empty(2);
    }
    // A name that differs only in case is the same file on FAT.
    let same_file = new.eq_ignore_ascii_case(old);
    if !same_file && let Ok(existing) = disk.open(new) {
        let is_dir = existing.is_dir;
        disk.close(existing);
        if !replace || is_dir {
            return r.error(status::OBJECT_NAME_COLLISION);
        }
        if let Err(e) = disk.remove(new) {
            return r.error(fs_status(e));
        }
    }
    // The file is closed while it is renamed and opened again after.
    disk.close(open.file);
    let res = disk.rename(old, new);
    let path = if res.is_ok() { new } else { old };
    match disk.open(path) {
        Ok(f) => open.file = f,
        Err(e) => return r.error(fs_status(e)),
    }
    if open.file.is_dir {
        open.file.size = 0;
    }
    match res {
        Ok(()) => {
            open.path[..path.len()].copy_from_slice(path.as_bytes());
            open.path_len = path.len();
            println!("smbd: renamed '{old}' to '{new}'");
            r.empty(2)
        }
        Err(e) => r.error(fs_status(e)),
    }
}
