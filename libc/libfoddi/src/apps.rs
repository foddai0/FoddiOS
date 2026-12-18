//! Bundled apps installed on their own (ADR-0052).
//!
//! `updated` installs a newer copy of a bundled app on the boot partition
//! (`/system`) as `foddios/apps/<id>/<build>.elf`, and
//! `foddios/apps/<id>/current` names it (`<version name> <build>`). The
//! shell starts that copy when it is newer than the running system, which
//! carries its own copy of every bundled app.

use crate::fs::Mount;
use crate::ipc::{self, Handle};
use crate::syscall::{EINVAL, EIO, ENOENT, ENOMEM};

/// Folder of the installed apps on the boot partition.
pub const DIR: &str = "/foddios/apps";
/// Largest app image (the kernel's largest memory object).
pub const MAX_IMAGE: u64 = 16 << 20;

/// A small path buffer.
struct Path {
    b: [u8; 96],
    n: usize,
}

impl Path {
    fn new(parts: &[&str]) -> Result<Path, i64> {
        let mut p = Path { b: [0; 96], n: 0 };
        for s in parts {
            let end = p.n + s.len();
            if end > p.b.len() {
                return Err(EINVAL);
            }
            p.b[p.n..end].copy_from_slice(s.as_bytes());
            p.n = end;
        }
        Ok(p)
    }

    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.b[..self.n]).unwrap_or("")
    }
}

/// The build of the installed copy of `id` (the second word of its
/// `current` file), if any.
pub fn installed_build(sys: &mut Mount, id: &str) -> Option<u64> {
    let path = Path::new(&[DIR, "/", id, "/current"]).ok()?;
    let f = sys.open(path.as_str()).ok()?;
    let mut text = [0u8; 64];
    let n = sys.read(&f, 0, &mut text).unwrap_or(0);
    sys.close(f);
    let text = core::str::from_utf8(&text[..n]).ok()?;
    text.split_whitespace().nth(1)?.parse().ok()
}

/// The build number of a version line (`0.2.1 1797100000 abc`).
pub fn build_of(version_line: &str) -> Option<u64> {
    version_line.split_whitespace().nth(1)?.parse().ok()
}

/// Reads the installed copy of `id` into a new memory object, when it is
/// newer than `system_build`: (memory object, length, build). The object
/// is mapped at `map_addr` while it is read (at most [`MAX_IMAGE`] bytes
/// there must be free). `ENOENT` when the system's copy is the one to run.
pub fn image(
    sys: &mut Mount,
    id: &str,
    system_build: u64,
    map_addr: u64,
) -> Result<(Handle, u64, u64), i64> {
    let build = installed_build(sys, id).filter(|&b| b > system_build).ok_or(ENOENT)?;
    let mut digits = [0u8; 20];
    let mut i = digits.len();
    let mut v = build;
    loop {
        i -= 1;
        digits[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    let number = core::str::from_utf8(&digits[i..]).map_err(|_| EINVAL)?;
    let path = Path::new(&[DIR, "/", id, "/", number, ".elf"])?;
    let f = sys.open(path.as_str())?;
    let len = f.size;
    if len == 0 || len > MAX_IMAGE {
        sys.close(f);
        return Err(EINVAL);
    }
    let mem = match ipc::mem_create(len) {
        Ok(m) => m,
        Err(_) => {
            sys.close(f);
            return Err(ENOMEM);
        }
    };
    let result = ipc::mem_map(mem, map_addr).and_then(|_| {
        // SAFETY: the object is mapped at `map_addr` for at least `len`
        // bytes, and nothing else uses that range until the unmap below.
        let dst = unsafe { core::slice::from_raw_parts_mut(map_addr as *mut u8, len as usize) };
        let mut done = 0usize;
        while done < dst.len() {
            let end = (done + 64 * 1024).min(dst.len());
            let n = sys.read(&f, done as u64, &mut dst[done..end])?;
            if n == 0 {
                return Err(EIO);
            }
            done += n;
        }
        Ok(())
    });
    let _ = ipc::mem_unmap(map_addr);
    sys.close(f);
    match result {
        Ok(()) => Ok((mem, len, build)),
        Err(e) => {
            let _ = ipc::cap_close(mem);
            Err(e)
        }
    }
}
