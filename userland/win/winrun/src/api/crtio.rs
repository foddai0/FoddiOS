//! MSVCRT.dll, continued: the low-level I/O of the C runtime (file
//! descriptors: `_open`, `_read`, `_write`, `_lseeki64`, `_fileno`,
//! `_fdopen`, `_setmode`, `_isatty`), the stream functions that sit on
//! them (`ungetc`, `setvbuf`, `clearerr`, `freopen`), `_stat64`, and the
//! remaining character, string and math functions that real programs such
//! as Lua, zlib and bzip2 import (ADR-0086). Written from the C standard
//! and Microsoft's C runtime reference.
//!
//! Descriptors 0, 1 and 2 are the standard streams; the others name files
//! opened through `files.rs`. Text and binary mode differ only for
//! standard input: in text mode it is read a line at a time with "\r\n"
//! turned into "\n", in binary mode byte for byte (files and the standard
//! outputs are never translated, as elsewhere in winrun).

#![allow(non_snake_case, clippy::missing_safety_doc)]

use super::msvcrt::{
    _iob, EOF, FileStream, Global, IoBuf, STDIN_END, STREAM_MAGIC, STREAM_SIZE, ctype, file_stream,
    set_errno, stream,
};
use super::{cstr, exports, utf16_to_string, wstr};
use crate::files;
use crate::memory::HEAP;
use crate::process;
use alloc::string::String;
use alloc::vec::Vec;

exports! {
    _open, _wopen, _close, _write, _lseek, _lseeki64, _fileno, _fdopen, _setmode, _isatty,
    _unlink, _stat64, perror, setvbuf, ungetc, clearerr, freopen, tmpfile, tmpnam, _popen,
    _pclose, system, strcoll, iscntrl, isgraph, ispunct, wcstombs, acos, asin, tan, log10,
}

// errno values.
const ENOENT: i32 = 2;
const EBADF: i32 = 9;
const EACCES: i32 = 13;
const EEXIST: i32 = 17;
const EINVAL: i32 = 22;
const EMFILE: i32 = 24;

// `_open` flags.
const O_WRONLY: i32 = 1;
const O_RDWR: i32 = 2;
const O_APPEND: i32 = 8;
const O_CREAT: i32 = 0x100;
const O_TRUNC: i32 = 0x200;
const O_EXCL: i32 = 0x400;
const O_TEXT: i32 = 0x4000;
const O_BINARY: i32 = 0x8000;

/// The most descriptors a program may have open.
const MAX_FDS: usize = 512;

struct Descriptors {
    /// The files of descriptors 3 and up: their `files.rs` handles.
    files: Vec<Option<u64>>,
    /// Binary mode of descriptors 0, 1 and 2.
    binary: [bool; 3],
    /// A byte given back to standard input with `ungetc`.
    stdin_pushback: Option<u8>,
}

static FDS: Global<Descriptors> =
    Global::new(Descriptors { files: Vec::new(), binary: [false; 3], stdin_pushback: None });

fn fds() -> &'static mut Descriptors {
    // SAFETY: exports run one at a time under winrun's lock.
    unsafe { &mut *FDS.ptr() }
}

fn add_fd(handle: u64) -> i32 {
    let t = &mut fds().files;
    let slot = match t.iter().position(Option::is_none) {
        Some(i) => i,
        None if t.len() + 3 < MAX_FDS => {
            t.push(None);
            t.len() - 1
        }
        None => {
            set_errno(EMFILE);
            return -1;
        }
    };
    t[slot] = Some(handle);
    slot as i32 + 3
}

fn fd_file(fd: i32) -> Option<&'static mut files::OpenFile> {
    let i = usize::try_from(fd).ok()?.checked_sub(3)?;
    fds().files.get(i).copied().flatten().and_then(files::file)
}

/// Called when a stream closes its file: its descriptor (plus one, 0 for
/// none) is free again.
pub(super) fn forget(fd_plus_one: u64) {
    if let Some(i) = (fd_plus_one as usize).checked_sub(4)
        && let Some(slot) = fds().files.get_mut(i)
    {
        *slot = None;
    }
}

/// Whether a standard descriptor is in binary mode.
pub(super) fn binary(fd: usize) -> bool {
    fds().binary.get(fd).copied().unwrap_or(false)
}

/// The byte `ungetc` gave back to a stream, taken.
pub(super) fn take_pushback(file: *const IoBuf) -> Option<u8> {
    if stream(file) == Some(0) {
        return fds().stdin_pushback.take();
    }
    let s = file_stream(file)?;
    let c = s.pushback.checked_sub(1)? as u8;
    s.pushback = 0;
    Some(c)
}

/// Standard input in binary mode: fills `out` unless the input ends.
pub(super) fn read_binary_stdin(out: &mut [u8]) -> usize {
    let mut n = 0;
    while n < out.len() {
        let got = process::std_read(&mut out[n..]);
        if got == 0 {
            // SAFETY: under winrun's lock.
            unsafe { *STDIN_END.ptr() = true };
            break;
        }
        n += got;
    }
    n
}

fn errno_of(e: u32) -> i32 {
    match e {
        2 | 3 => ENOENT,
        5 | 19 | 32 | 33 => EACCES,
        80 | 183 => EEXIST,
        _ => EINVAL,
    }
}

fn open_path(path: &str, flags: i32) -> i32 {
    let (read, write) = match flags & 3 {
        O_WRONLY => (false, true),
        O_RDWR => (true, true),
        _ => (true, false),
    };
    let disposition = match (flags & O_CREAT != 0, flags & O_EXCL != 0, flags & O_TRUNC != 0) {
        (true, true, _) => files::CREATE_NEW,
        (true, false, true) => files::CREATE_ALWAYS,
        (true, false, false) => files::OPEN_ALWAYS,
        (false, _, true) => files::TRUNCATE_EXISTING,
        (false, _, false) => files::OPEN_EXISTING,
    };
    match files::open(path, read, write, disposition) {
        Ok((h, _)) => {
            if let Some(f) = files::file(h) {
                f.append = flags & O_APPEND != 0;
            }
            let fd = add_fd(h);
            if fd < 0 {
                files::close(h);
            }
            fd
        }
        Err(e) => {
            set_errno(errno_of(e));
            -1
        }
    }
}

// The permission argument (`pmode`) is ignored: FAT has no permissions.
extern "win64" fn _open(path: *const u8, flags: i32, _pmode: i32) -> i32 {
    if path.is_null() {
        set_errno(EINVAL);
        return -1;
    }
    // SAFETY: a NUL-terminated string.
    open_path(&String::from_utf8_lossy(unsafe { cstr(path) }), flags)
}

extern "win64" fn _wopen(path: *const u16, flags: i32, _pmode: i32) -> i32 {
    if path.is_null() {
        set_errno(EINVAL);
        return -1;
    }
    // SAFETY: a NUL-terminated string.
    open_path(&utf16_to_string(unsafe { wstr(path) }), flags)
}

extern "win64" fn _close(fd: i32) -> i32 {
    if (0..3).contains(&fd) {
        return 0;
    }
    let i = (fd as usize).wrapping_sub(3);
    match fds().files.get_mut(i).and_then(Option::take) {
        Some(h) => {
            files::close(h);
            0
        }
        None => {
            set_errno(EBADF);
            -1
        }
    }
}

/// Low-level read, for every descriptor (standard input as its mode says).
pub(super) fn read_fd(fd: i32, out: &mut [u8]) -> i32 {
    match fd {
        0 if binary(0) => read_binary_stdin(out) as i32,
        0 => process::std_read(out) as i32,
        _ => match fd_file(fd) {
            Some(f) => f.read(out).map_or(-1, |n| n as i32),
            None => {
                set_errno(EBADF);
                -1
            }
        },
    }
}

extern "win64" fn _write(fd: i32, buf: *const u8, n: u32) -> i32 {
    if buf.is_null() && n > 0 {
        set_errno(EINVAL);
        return -1;
    }
    // SAFETY: the program passed `n` bytes.
    let bytes = unsafe { core::slice::from_raw_parts(buf, n as usize) };
    match fd {
        1 | 2 => {
            if process::std_write(fd as usize, bytes) {
                n as i32
            } else {
                -1
            }
        }
        _ => match fd_file(fd).map(|f| f.write(bytes)) {
            Some(Ok(w)) => w as i32,
            Some(Err(e)) => {
                set_errno(errno_of(e));
                -1
            }
            None => {
                set_errno(EBADF);
                -1
            }
        },
    }
}

extern "win64" fn _lseeki64(fd: i32, offset: i64, origin: i32) -> i64 {
    match fd_file(fd) {
        Some(f) if (0..3).contains(&origin) => match f.seek(offset, origin as u32) {
            Ok(pos) => pos as i64,
            Err(_) => {
                set_errno(EINVAL);
                -1
            }
        },
        Some(_) => {
            set_errno(EINVAL);
            -1
        }
        None => {
            set_errno(EBADF);
            -1
        }
    }
}

extern "win64" fn _lseek(fd: i32, offset: i32, origin: i32) -> i32 {
    let pos = _lseeki64(fd, offset as i64, origin);
    if pos > i32::MAX as i64 {
        set_errno(EINVAL);
        return -1;
    }
    pos as i32
}

extern "win64" fn _fileno(file: *const IoBuf) -> i32 {
    if let Some(n) = stream(file) {
        return n as i32;
    }
    let Some(s) = file_stream(file) else {
        set_errno(EBADF);
        return -1;
    };
    if s.fd == 0 {
        // A descriptor for the stream's file, owned by the stream.
        let fd = add_fd(s.handle);
        if fd < 0 {
            return -1;
        }
        s.fd = fd as u64 + 1;
    }
    s.fd as i32 - 1
}

/// A stream for a descriptor; it takes the descriptor's file over.
extern "win64" fn _fdopen(fd: i32, _mode: *const u8) -> *mut IoBuf {
    if (0..3).contains(&fd) {
        // SAFETY: entry `fd` of the static array.
        return unsafe { (_iob.ptr() as *mut IoBuf).add(fd as usize) };
    }
    let Some(h) = usize::try_from(fd - 3).ok().and_then(|i| fds().files.get(i).copied().flatten())
    else {
        set_errno(EBADF);
        return core::ptr::null_mut();
    };
    let p = HEAP.alloc(STREAM_SIZE as u64) as *mut FileStream;
    if p.is_null() {
        set_errno(12);
        return core::ptr::null_mut();
    }
    // SAFETY: a fresh block of `STREAM_SIZE` bytes; zeroes are an unlocked
    // critical section.
    unsafe {
        core::ptr::write_bytes(p as *mut u8, 0, STREAM_SIZE);
        let s = &mut *p;
        s.magic = STREAM_MAGIC;
        s.handle = h;
        s.fd = fd as u64 + 1;
    }
    p as *mut IoBuf
}

/// Sets text or binary mode; returns the mode before.
extern "win64" fn _setmode(fd: i32, mode: i32) -> i32 {
    if mode != O_TEXT && mode != O_BINARY && mode != 0x2_0000 && mode != 0x4_0000 {
        set_errno(EINVAL);
        return -1;
    }
    let bin = mode == O_BINARY;
    match fd {
        0..=2 => {
            let old = core::mem::replace(&mut fds().binary[fd as usize], bin);
            if old { O_BINARY } else { O_TEXT }
        }
        _ if fd_file(fd).is_some() => O_BINARY,
        _ => {
            set_errno(EBADF);
            -1
        }
    }
}

/// A character device: a standard stream that leads to the console.
extern "win64" fn _isatty(fd: i32) -> i32 {
    match fd {
        0..=2 => process::get().std[fd as usize].is_none() as i32,
        _ => 0,
    }
}

extern "win64" fn _unlink(path: *const u8) -> i32 {
    // SAFETY: a NUL-terminated string.
    let path = String::from_utf8_lossy(unsafe { cstr(path) });
    match files::remove(&path, false) {
        Ok(()) => 0,
        Err(e) => {
            set_errno(errno_of(e));
            -1
        }
    }
}

/// `struct _stat64`: 56 bytes (st_dev, st_ino, st_mode, st_nlink, st_uid,
/// st_gid, st_rdev, st_size, st_atime, st_mtime, st_ctime).
extern "win64" fn _stat64(path: *const u8, out: *mut u8) -> i32 {
    if path.is_null() || out.is_null() {
        set_errno(EINVAL);
        return -1;
    }
    // SAFETY: a NUL-terminated string.
    let path = String::from_utf8_lossy(unsafe { cstr(path) });
    let (is_dir, size, modified, read_only) = match files::stat(&path) {
        Ok(s) => s,
        Err(e) => {
            set_errno(errno_of(e));
            return -1;
        }
    };
    // Seconds since 1970 from the FILETIME.
    let ft = files::filetime(modified);
    let secs = ft.saturating_sub(116_444_736_000_000_000) / 10_000_000;
    let mut mode: u16 = if is_dir { 0x4000 | 0o111 } else { 0x8000 };
    mode |= if read_only { 0o444 } else { 0o666 };
    let drive =
        path.as_bytes().first().map_or(2, |c| (c.to_ascii_uppercase().wrapping_sub(b'A')) as u32);
    let mut st = [0u8; 56];
    st[0..4].copy_from_slice(&drive.min(25).to_le_bytes());
    st[6..8].copy_from_slice(&mode.to_le_bytes());
    st[8..10].copy_from_slice(&1u16.to_le_bytes());
    st[16..20].copy_from_slice(&drive.min(25).to_le_bytes());
    st[24..32].copy_from_slice(&size.to_le_bytes());
    for at in [32, 40, 48] {
        st[at..at + 8].copy_from_slice(&secs.to_le_bytes());
    }
    // SAFETY: the program passed a `struct _stat64`.
    unsafe { core::ptr::copy_nonoverlapping(st.as_ptr(), out, st.len()) };
    0
}

extern "win64" fn perror(s: *const u8) {
    let mut line = Vec::new();
    if !s.is_null() {
        // SAFETY: a NUL-terminated string.
        let s = unsafe { cstr(s) };
        if !s.is_empty() {
            line.extend_from_slice(s);
            line.extend_from_slice(b": ");
        }
    }
    // SAFETY: errno, then a NUL-terminated message from the table.
    let text = unsafe { cstr(super::msvcrt::strerror_text(*super::msvcrt::errno_ptr())) };
    line.extend_from_slice(text);
    line.push(b'\n');
    process::std_write(2, &line);
}

/// Buffering is the runtime's own business here: every write goes out at
/// once, so any mode is accepted.
extern "win64" fn setvbuf(_file: *const IoBuf, _buf: *mut u8, mode: i32, _size: usize) -> i32 {
    if (0..=0x40).contains(&mode) { 0 } else { -1 }
}

extern "win64" fn ungetc(c: i32, file: *const IoBuf) -> i32 {
    if c == EOF {
        return EOF;
    }
    if stream(file) == Some(0) {
        fds().stdin_pushback = Some(c as u8);
        // SAFETY: under winrun's lock.
        unsafe { *STDIN_END.ptr() = false };
        return c & 0xff;
    }
    match file_stream(file) {
        Some(s) => {
            s.pushback = (c & 0xff) as u64 + 1;
            s.flags &= !1;
            c & 0xff
        }
        None => EOF,
    }
}

extern "win64" fn clearerr(file: *const IoBuf) {
    if stream(file) == Some(0) {
        // SAFETY: under winrun's lock.
        unsafe { *STDIN_END.ptr() = false };
    } else if let Some(s) = file_stream(file) {
        s.flags = 0;
    }
}

/// Reopens a stream on another file (only streams `fopen` made).
extern "win64" fn freopen(path: *const u8, mode: *const u8, file: *mut IoBuf) -> *mut IoBuf {
    let Some(s) = file_stream(file) else {
        set_errno(EINVAL);
        return core::ptr::null_mut();
    };
    if path.is_null() || mode.is_null() {
        set_errno(EINVAL);
        return core::ptr::null_mut();
    }
    let fresh = super::msvcrt::fopen_stream(path, mode);
    let Some(n) = file_stream(fresh) else { return core::ptr::null_mut() };
    // The old file closes; the stream keeps its address.
    files::close(s.handle);
    forget(s.fd);
    s.handle = n.handle;
    s.flags = 0;
    s.fd = 0;
    s.pushback = 0;
    n.magic = 0;
    HEAP.free(fresh as *mut u8);
    file
}

// No temporary-file directory and no command processor yet: these fail
// the way the C runtime reports it.
extern "win64" fn tmpfile() -> *mut IoBuf {
    set_errno(EACCES);
    core::ptr::null_mut()
}

extern "win64" fn tmpnam(_buf: *mut u8) -> *mut u8 {
    set_errno(EACCES);
    core::ptr::null_mut()
}

extern "win64" fn _popen(_cmd: *const u8, _mode: *const u8) -> *mut IoBuf {
    set_errno(ENOENT);
    core::ptr::null_mut()
}

extern "win64" fn _pclose(_file: *mut IoBuf) -> i32 {
    set_errno(EBADF);
    -1
}

/// `system(NULL)` asks whether there is a command processor: no.
extern "win64" fn system(cmd: *const u8) -> i32 {
    if cmd.is_null() {
        return 0;
    }
    set_errno(ENOENT);
    -1
}

/// The C locale's collation is byte order; so is every locale here.
extern "win64" fn strcoll(a: *const u8, b: *const u8) -> i32 {
    // SAFETY: NUL-terminated strings.
    let (a, b) = unsafe { (cstr(a), cstr(b)) };
    match a.cmp(b) {
        core::cmp::Ordering::Less => -1,
        core::cmp::Ordering::Equal => 0,
        core::cmp::Ordering::Greater => 1,
    }
}

extern "win64" fn iscntrl(c: i32) -> i32 {
    ctype(c, 0x20)
}

extern "win64" fn ispunct(c: i32) -> i32 {
    ctype(c, 0x10)
}

extern "win64" fn isgraph(c: i32) -> i32 {
    ctype(c, 0x10 | 0x100 | 4)
}

/// UTF-16 to the program's multibyte code page: UTF-8 when a UTF-8 locale
/// is set, else ASCII with '?' for the rest (`-1` like the runtime when a
/// character cannot be converted).
extern "win64" fn wcstombs(dst: *mut u8, src: *const u16, n: usize) -> usize {
    if src.is_null() {
        set_errno(EINVAL);
        return usize::MAX;
    }
    // SAFETY: a NUL-terminated string.
    let text = utf16_to_string(unsafe { wstr(src) });
    if !text.is_ascii() && super::msvcrt::codepage() != 65001 {
        set_errno(42); // EILSEQ
        return usize::MAX;
    }
    let bytes = text.as_bytes();
    if dst.is_null() {
        return bytes.len();
    }
    let k = bytes.len().min(n);
    // SAFETY: the program gave room for `n` bytes.
    unsafe {
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, k);
        if k < n {
            dst.add(k).write(0);
        }
    }
    k
}

// ---- Math -------------------------------------------------------------------
//
// winrun is built without SSE, so a function that takes and returns a
// `double` has an assembly entry: it moves xmm0 into rcx, calls the Rust
// function, which works on the bits, and moves the result from rax back
// into xmm0.

macro_rules! double_functions {
    ($($name:ident => $f:path;)*) => {
        $(
            core::arch::global_asm!(
                concat!(".global ", stringify!($name)),
                concat!(stringify!($name), ":"),
                "movq rcx, xmm0",
                "sub rsp, 40",
                "call {target}",
                "add rsp, 40",
                "movq xmm0, rax",
                "ret",
                target = sym double_entry::$name,
            );
        )*
        mod double_entry {
            $(
                pub(super) extern "win64" fn $name(x: u64) -> u64 {
                    $f(f64::from_bits(x)).to_bits()
                }
            )*
        }
        unsafe extern "win64" {
            $(fn $name();)*
        }
    };
}

double_functions! {
    acos => foddi_math::acos;
    asin => foddi_math::asin;
    tan => foddi_math::tan;
    log10 => foddi_math::log10;
}
