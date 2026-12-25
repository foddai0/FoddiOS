//! Linux system calls on x86-64 (numbers from the kernel's system call
//! table, arguments as in the man pages). Errors are the negated `errno`
//! values the kernel returns.

use alloc::ffi::CString;
use alloc::vec::Vec;
use core::arch::asm;

pub type Result<T> = core::result::Result<T, i32>;

pub const AT_FDCWD: i32 = -100;
pub const AT_SYMLINK_NOFOLLOW: i32 = 0x100;
pub const AT_REMOVEDIR: i32 = 0x200;
pub const O_RDONLY: i32 = 0;
pub const O_WRONLY: i32 = 1;
pub const O_RDWR: i32 = 2;
pub const O_CREAT: i32 = 0o100;
pub const O_EXCL: i32 = 0o200;
pub const O_NOCTTY: i32 = 0o400;
pub const O_NOFOLLOW: i32 = 0o400000;
pub const O_TRUNC: i32 = 0o1000;
pub const O_DIRECTORY: i32 = 0o200000;
pub const O_CLOEXEC: i32 = 0o2000000;
pub const S_IFMT: u32 = 0o170000;
pub const S_IFDIR: u32 = 0o040000;
pub const S_IFREG: u32 = 0o100000;
pub const S_IFLNK: u32 = 0o120000;
pub const S_IFCHR: u32 = 0o020000;
pub const S_IFBLK: u32 = 0o060000;
pub const S_IFIFO: u32 = 0o010000;
pub const MS_NOSUID: u64 = 2;
pub const MS_NODEV: u64 = 4;
pub const MS_NOEXEC: u64 = 8;
pub const MS_REC: u64 = 16384;
pub const MS_BIND: u64 = 4096;
pub const MS_REMOUNT: u64 = 32;
pub const MS_PRIVATE: u64 = 1 << 18;
pub const CLONE_NEWNS: u64 = 0x0002_0000;
pub const CLONE_NEWUTS: u64 = 0x0400_0000;
pub const CLONE_NEWIPC: u64 = 0x0800_0000;
pub const CLONE_NEWPID: u64 = 0x2000_0000;
pub const SIGCHLD: u64 = 17;
pub const ENOENT: i32 = 2;
pub const EEXIST: i32 = 17;
pub const EINTR: i32 = 4;

/// # Safety
/// The arguments must be valid for system call `n`.
unsafe fn syscall6(n: usize, a: [usize; 6]) -> isize {
    let r: isize;
    // SAFETY: the `syscall` instruction with the Linux x86-64 convention;
    // it clobbers rcx and r11, and the caller vouches for the arguments.
    unsafe {
        asm!(
            "syscall",
            inlateout("rax") n as isize => r,
            in("rdi") a[0], in("rsi") a[1], in("rdx") a[2],
            in("r10") a[3], in("r8") a[4], in("r9") a[5],
            lateout("rcx") _, lateout("r11") _,
            options(nostack),
        );
    }
    r
}

fn check(r: isize) -> Result<usize> {
    if (-4095..0).contains(&r) { Err(-r as i32) } else { Ok(r as usize) }
}

/// A system call whose pointer arguments point into live Rust values.
macro_rules! call {
    ($n:expr $(, $a:expr)*) => {{
        let mut args = [0usize; 6];
        let given = [$($a as usize),*];
        args[..given.len()].copy_from_slice(&given);
        // SAFETY: every pointer argument is taken from a reference or a
        // CString that lives across the call, with the length the kernel
        // expects next to it.
        check(unsafe { syscall6($n, args) })
    }};
}

fn c(s: &str) -> Result<CString> {
    CString::new(s).map_err(|_| 22)
}

pub fn read(fd: i32, buf: &mut [u8]) -> Result<usize> {
    call!(0, fd, buf.as_mut_ptr(), buf.len())
}

pub fn write(fd: i32, buf: &[u8]) -> Result<usize> {
    call!(1, fd, buf.as_ptr(), buf.len())
}

pub fn pread(fd: i32, buf: &mut [u8], at: u64) -> Result<usize> {
    call!(17, fd, buf.as_mut_ptr(), buf.len(), at)
}

/// The size of the file or device `fd` (`lseek` to its end).
pub fn seek_end(fd: i32) -> Result<u64> {
    call!(8, fd, 0usize, 2usize).map(|n| n as u64)
}

pub fn getpid() -> i32 {
    call!(39).map_or(-1, |p| p as i32)
}

pub fn getuid() -> u32 {
    call!(102).map_or(u32::MAX, |u| u as u32)
}

pub fn pwrite(fd: i32, buf: &[u8], at: u64) -> Result<usize> {
    call!(18, fd, buf.as_ptr(), buf.len(), at)
}

pub fn fsync(fd: i32) -> Result<()> {
    call!(74, fd).map(|_| ())
}

/// A pipe whose ends close on `execve`: (read end, write end).
pub fn pipe_cloexec() -> Result<(i32, i32)> {
    let mut fds = [0i32; 2];
    call!(293, fds.as_mut_ptr(), O_CLOEXEC)?;
    Ok((fds[0], fds[1]))
}

pub fn close(fd: i32) {
    let _ = call!(3, fd);
}

pub fn openat(dir: i32, path: &str, flags: i32, mode: u32) -> Result<i32> {
    let p = c(path)?;
    call!(257, dir, p.as_ptr(), flags | O_CLOEXEC, mode).map(|f| f as i32)
}

pub fn mkdirat(dir: i32, path: &str, mode: u32) -> Result<()> {
    let p = c(path)?;
    call!(258, dir, p.as_ptr(), mode).map(|_| ())
}

pub fn mknodat(dir: i32, path: &str, mode: u32, dev: u64) -> Result<()> {
    let p = c(path)?;
    call!(259, dir, p.as_ptr(), mode, dev).map(|_| ())
}

pub fn fchownat(dir: i32, path: &str, uid: u32, gid: u32, flags: i32) -> Result<()> {
    let p = c(path)?;
    call!(260, dir, p.as_ptr(), uid, gid, flags).map(|_| ())
}

/// The file type and permission bits of `path` (not following a final
/// symbolic link).
pub fn lmode(dir: i32, path: &str) -> Result<u32> {
    stat_mode(dir, path, AT_SYMLINK_NOFOLLOW)
}

/// The file type and permission bits of what `path` leads to.
pub fn mode(dir: i32, path: &str) -> Result<u32> {
    stat_mode(dir, path, 0)
}

/// What `lstat` says of a path (not following a final link).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stat {
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub size: u64,
    pub mtime: u64,
}

pub fn lstat(dir: i32, path: &str) -> Result<Stat> {
    let p = c(path)?;
    // struct stat on x86-64: st_mode u32 at 24, st_uid at 28, st_gid at
    // 32, st_size i64 at 48, st_mtime i64 at 88.
    let mut st = [0u8; 144];
    call!(262, dir, p.as_ptr(), st.as_mut_ptr(), AT_SYMLINK_NOFOLLOW)?;
    let u32_at = |i: usize| u32::from_ne_bytes([st[i], st[i + 1], st[i + 2], st[i + 3]]);
    let i64_at = |i: usize| {
        let mut b = [0u8; 8];
        b.copy_from_slice(&st[i..i + 8]);
        i64::from_ne_bytes(b)
    };
    Ok(Stat {
        mode: u32_at(24),
        uid: u32_at(28),
        gid: u32_at(32),
        size: i64_at(48).max(0) as u64,
        mtime: i64_at(88).max(0) as u64,
    })
}

/// The target of the symbolic link `path`.
pub fn readlinkat(dir: i32, path: &str) -> Result<Vec<u8>> {
    let p = c(path)?;
    let mut buf = alloc::vec![0u8; 4096];
    let n = call!(267, dir, p.as_ptr(), buf.as_mut_ptr(), buf.len())?;
    buf.truncate(n);
    Ok(buf)
}

fn stat_mode(dir: i32, path: &str, flags: i32) -> Result<u32> {
    let p = c(path)?;
    // struct stat on x86-64: st_mode is the u32 at offset 24.
    let mut st = [0u8; 144];
    call!(262, dir, p.as_ptr(), st.as_mut_ptr(), flags)?;
    Ok(u32::from_ne_bytes([st[24], st[25], st[26], st[27]]))
}

pub fn unlinkat(dir: i32, path: &str, flags: i32) -> Result<()> {
    let p = c(path)?;
    call!(263, dir, p.as_ptr(), flags).map(|_| ())
}

pub fn linkat(dir: i32, old: &str, new: &str) -> Result<()> {
    let (o, n) = (c(old)?, c(new)?);
    call!(265, dir, o.as_ptr(), dir, n.as_ptr(), 0).map(|_| ())
}

pub fn symlinkat(target: &str, dir: i32, path: &str) -> Result<()> {
    let (t, p) = (c(target)?, c(path)?);
    call!(266, t.as_ptr(), dir, p.as_ptr()).map(|_| ())
}

pub fn fchmodat(dir: i32, path: &str, mode: u32) -> Result<()> {
    let p = c(path)?;
    call!(268, dir, p.as_ptr(), mode).map(|_| ())
}

/// Sets the access and modification times of `path` to `secs` (not
/// following a final symbolic link).
pub fn set_mtime(dir: i32, path: &str, secs: u64) -> Result<()> {
    let p = c(path)?;
    let secs = secs.min(i64::MAX as u64);
    let times: [u64; 4] = [secs, 0, secs, 0];
    call!(280, dir, p.as_ptr(), times.as_ptr(), AT_SYMLINK_NOFOLLOW).map(|_| ())
}

/// Raw `getdents64` records of the directory `fd`.
pub fn getdents(fd: i32, buf: &mut [u8]) -> Result<usize> {
    call!(217, fd, buf.as_mut_ptr(), buf.len())
}

/// The names in a directory (without `.` and `..`).
pub fn list_dir(dir: i32, path: &str) -> Result<Vec<alloc::string::String>> {
    Ok(list_dir_bytes(dir, path)?
        .into_iter()
        .map(|n| alloc::string::String::from_utf8_lossy(&n).into_owned())
        .collect())
}

/// The names in a directory as stored (without `.` and `..`).
pub fn list_dir_bytes(dir: i32, path: &str) -> Result<Vec<Vec<u8>>> {
    let fd = openat(dir, path, O_RDONLY | O_DIRECTORY | O_NOFOLLOW, 0)?;
    let mut names = Vec::new();
    let mut buf = alloc::vec![0u8; 8192];
    loop {
        let n = match getdents(fd, &mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) => {
                close(fd);
                return Err(e);
            }
        };
        let mut at = 0;
        while at + 19 <= n {
            let reclen = u16::from_ne_bytes([buf[at + 16], buf[at + 17]]) as usize;
            if reclen == 0 {
                break;
            }
            let name = &buf[at + 19..at + reclen];
            let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
            let name = &name[..end];
            if name != b"." && name != b".." {
                names.push(name.to_vec());
            }
            at += reclen;
        }
    }
    close(fd);
    Ok(names)
}

pub fn mount(source: &str, target: &str, fstype: &str, flags: u64, data: &str) -> Result<()> {
    let (s, t, f, d) = (c(source)?, c(target)?, c(fstype)?, c(data)?);
    call!(165, s.as_ptr(), t.as_ptr(), f.as_ptr(), flags, d.as_ptr()).map(|_| ())
}

/// Changes the propagation of every mount below `target` (no source or
/// type).
pub fn mount_propagation(target: &str, flags: u64) -> Result<()> {
    let t = c(target)?;
    call!(165, 0usize, t.as_ptr(), 0usize, flags, 0usize).map(|_| ())
}

pub fn chdir(path: &str) -> Result<()> {
    let p = c(path)?;
    call!(80, p.as_ptr()).map(|_| ())
}

pub fn chroot(path: &str) -> Result<()> {
    let p = c(path)?;
    call!(161, p.as_ptr()).map(|_| ())
}

pub fn sethostname(name: &str) -> Result<()> {
    call!(170, name.as_ptr(), name.len()).map(|_| ())
}

pub fn setgroups_none() -> Result<()> {
    call!(116, 0usize, 0usize).map(|_| ())
}

pub fn setgid(gid: u32) -> Result<()> {
    call!(106, gid).map(|_| ())
}

pub fn setuid(uid: u32) -> Result<()> {
    call!(105, uid).map(|_| ())
}

pub fn umask(mask: u32) {
    let _ = call!(95, mask);
}

pub fn dup2(old: i32, new: i32) -> Result<()> {
    call!(33, old, new).map(|_| ())
}

pub fn sync() {
    let _ = call!(162);
}

/// `clone` used like `fork`, with extra flags (new namespaces): returns 0
/// in the child and the child's process id in the parent.
pub fn fork_with(flags: u64) -> Result<i32> {
    call!(56, flags | SIGCHLD, 0usize, 0usize, 0usize, 0usize).map(|p| p as i32)
}

/// Waits for any child; returns its process id and wait status.
pub fn wait_any() -> Result<(i32, i32)> {
    let mut status: i32 = 0;
    let pid = call!(61, -1isize, &mut status as *mut i32, 0usize, 0usize)?;
    Ok((pid as i32, status))
}

/// Replaces the program. Returns only on failure.
pub fn execve(path: &str, args: &[alloc::string::String], env: &[alloc::string::String]) -> i32 {
    let Ok(p) = c(path) else { return 22 };
    let mut keep = Vec::new();
    let mut ptrs = |list: &[alloc::string::String]| -> Option<Vec<usize>> {
        let mut v = Vec::new();
        for s in list {
            let cs = CString::new(s.as_str()).ok()?;
            v.push(cs.as_ptr() as usize);
            keep.push(cs);
        }
        v.push(0);
        Some(v)
    };
    let (Some(a), Some(e)) = (ptrs(args), ptrs(env)) else { return 22 };
    match call!(59, p.as_ptr(), a.as_ptr(), e.as_ptr()) {
        Ok(_) => 0,
        Err(e) => e,
    }
}

/// A TCP socket listening on `port` of every IPv4 address (socket, bind,
/// listen), with SO_REUSEADDR.
pub fn tcp_listen(port: u16) -> Result<i32> {
    // AF_INET, SOCK_STREAM | SOCK_CLOEXEC.
    let fd = call!(41, 2usize, 1usize | 0o2000000, 0usize)? as i32;
    let one: i32 = 1;
    // SOL_SOCKET, SO_REUSEADDR.
    let _ = call!(54, fd, 1usize, 2usize, &one as *const i32, 4usize);
    let mut addr = [0u8; 16];
    addr[0] = 2;
    addr[2..4].copy_from_slice(&port.to_be_bytes());
    let r = call!(49, fd, addr.as_ptr(), 16usize).and_then(|_| call!(50, fd, 8usize));
    if let Err(e) = r {
        close(fd);
        return Err(e);
    }
    Ok(fd)
}

/// Accepts a connection on a listening socket (accept4, close on exec).
pub fn accept(fd: i32) -> Result<i32> {
    Ok(call!(288, fd, 0usize, 0usize, 0o2000000usize)? as i32)
}

/// Sleeps `ms` milliseconds (nanosleep; an interrupted sleep ends early).
pub fn sleep_ms(ms: u64) {
    let t = [ms / 1000, (ms % 1000) * 1_000_000];
    let _ = call!(35, t.as_ptr(), 0usize);
}

pub fn exit(code: i32) -> ! {
    // exit_group: every thread.
    let _ = call!(231, code);
    loop {
        core::hint::spin_loop();
    }
}

/// Powers the machine off (needs CAP_SYS_BOOT; the agent is init).
pub fn power_off() -> ! {
    sync();
    let _ = call!(169, 0xfee1_deadusize, 672_274_793usize, 0x4321_fedcusize, 0usize);
    exit(0)
}

pub fn mmap_anon(len: usize) -> Result<*mut u8> {
    // PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS.
    call!(9, 0usize, len, 3usize, 0x22usize, -1isize, 0usize).map(|p| p as *mut u8)
}

pub fn munmap(p: *mut u8, len: usize) {
    let _ = call!(11, p, len);
}

pub fn mremap(p: *mut u8, old: usize, new: usize) -> Result<*mut u8> {
    // MREMAP_MAYMOVE.
    call!(25, p, old, new, 1usize).map(|p| p as *mut u8)
}

/// `makedev` for `mknod`.
pub fn dev(major: u32, minor: u32) -> u64 {
    let (ma, mi) = (u64::from(major), u64::from(minor));
    (mi & 0xff) | ((ma & 0xfff) << 8) | ((mi & !0xff) << 12) | ((ma & !0xfff) << 32)
}
