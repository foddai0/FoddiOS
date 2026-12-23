//! The RPC programs: portmapper 2 (RFC 1833), MOUNT 3 and NFS 3
//! (RFC 1813).

use crate::fs::{self, Fs};
use crate::handles::{self, HANDLE_LEN, PATH_MAX};
use crate::xdr::{Reader, Writer};
use crate::{MAX_IO, Server};
use libfoddi::fs::{FileInfo, RIGHT_ENTER, RIGHT_READ, RIGHT_WRITE};
use libfoddi::println;
use libfoddi::syscall::*;

pub const PORTMAP: u32 = 100_000;
pub const NFS: u32 = 100_003;
pub const MOUNT: u32 = 100_005;
pub const NFS_PORT: u32 = 2049;

/// The exported directory's name.
pub const EXPORT: &str = "/Disk";

// accept_stat
pub const SUCCESS: u32 = 0;
pub const PROG_UNAVAIL: u32 = 1;
pub const PROG_MISMATCH: u32 = 2;
pub const PROC_UNAVAIL: u32 = 3;
pub const GARBAGE_ARGS: u32 = 4;

// nfsstat3
const OK: u32 = 0;
const ERR_NOENT: u32 = 2;
const ERR_IO: u32 = 5;
const ERR_ACCES: u32 = 13;
const ERR_EXIST: u32 = 17;
const ERR_XDEV: u32 = 18;
const ERR_NOTDIR: u32 = 20;
const ERR_ISDIR: u32 = 21;
const ERR_INVAL: u32 = 22;
const ERR_FBIG: u32 = 27;
const ERR_NOSPC: u32 = 28;
const ERR_ROFS: u32 = 30;
const ERR_NAMETOOLONG: u32 = 63;
const ERR_NOTEMPTY: u32 = 66;
const ERR_STALE: u32 = 70;
const ERR_BADHANDLE: u32 = 10001;
const ERR_NOTSUPP: u32 = 10004;
const ERR_SERVERFAULT: u32 = 10006;

/// How long files stay open between requests at most.
const OPEN_MS: u64 = 3000;

/// FAT32 files end before 4 GiB.
const MAX_FILE: u64 = 0xffff_ffff;

/// An NFS error, carried to the procedure's failure reply.
type Res<T> = Result<T, u32>;

fn nfs_error(e: i64) -> u32 {
    match e {
        ENOENT => ERR_NOENT,
        fs::EXDEV => ERR_XDEV,
        EEXIST => ERR_EXIST,
        ENOTEMPTY => ERR_NOTEMPTY,
        ENOSPC => ERR_NOSPC,
        ENOTDIR => ERR_NOTDIR,
        EISDIR => ERR_ISDIR,
        EROFS => ERR_ROFS,
        EACCES => ERR_ACCES,
        ENAMETOOLONG => ERR_NAMETOOLONG,
        EINVAL => ERR_INVAL,
        _ => ERR_IO,
    }
}

/// The attributes NFS needs of a file.
#[derive(Clone, Copy)]
pub struct Attr {
    pub is_dir: bool,
    pub size: u64,
    pub modified: u32,
    pub fileid: u64,
    /// What NFS clients may not do ([`FileInfo::denied`]).
    pub denied: u8,
}

impl Attr {
    fn of(f: &FileInfo, path: &str) -> Attr {
        Attr {
            is_dir: f.is_dir,
            size: if f.is_dir { 0 } else { f.size },
            modified: f.modified,
            fileid: handles::hash(path),
            denied: f.denied,
        }
    }
}

/// fattr3.
fn put_attr(w: &mut Writer, a: &Attr) {
    w.u32(if a.is_dir { 2 } else { 1 });
    w.u32(if a.is_dir { 0o777 } else { 0o666 });
    w.u32(if a.is_dir { 2 } else { 1 });
    w.u32(0); // uid
    w.u32(0); // gid
    w.u64(a.size);
    w.u64(a.size.div_ceil(4096) * 4096);
    w.u64(0); // rdev
    w.u64(1); // fsid
    w.u64(a.fileid);
    let t = fat_to_unix(a.modified);
    for _ in 0..3 {
        w.u32(t as u32);
        w.u32(0);
    }
}

fn post_attr(w: &mut Writer, a: Option<&Attr>) {
    match a {
        Some(a) => {
            w.bool(true);
            put_attr(w, a);
        }
        None => w.bool(false),
    }
}

/// wcc_data with only the attributes after the change.
fn wcc(w: &mut Writer, after: Option<&Attr>) {
    w.bool(false);
    post_attr(w, after);
}

/// A FAT date and time (date in the high 16 bits) as Unix seconds.
pub fn fat_to_unix(fat: u32) -> u64 {
    if fat == 0 {
        return 0;
    }
    let (date, time) = (fat >> 16, fat & 0xffff);
    let days = foddi_locale::time::days_from_civil(
        1980 + (date >> 9) as i64,
        ((date >> 5) & 15).max(1),
        (date & 31).max(1),
    );
    let secs = days * 86_400
        + (time >> 11) as i64 * 3600
        + ((time >> 5) & 63) as i64 * 60
        + (time & 31) as i64 * 2;
    secs.max(0) as u64
}

/// The system folder is never exported.
fn hidden(path: &str) -> bool {
    path.split('/').next().is_some_and(|t| t.eq_ignore_ascii_case("FoddiOS"))
}

/// `dir/name` into `out`, refusing names NFS clients should not send.
fn join<'o>(dir: &str, name: &str, out: &'o mut [u8; PATH_MAX]) -> Res<&'o str> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', '\0']) {
        return Err(ERR_INVAL);
    }
    if name.len() > 255 {
        return Err(ERR_NAMETOOLONG);
    }
    // `:vol1` is how a volume is written inside the server, not a name.
    if dir.is_empty() && name.starts_with(':') {
        return Err(ERR_ACCES);
    }
    let mut n = 0;
    if !dir.is_empty() {
        out[..dir.len()].copy_from_slice(dir.as_bytes());
        out[dir.len()] = b'/';
        n = dir.len() + 1;
    }
    if n + name.len() > PATH_MAX {
        return Err(ERR_NAMETOOLONG);
    }
    out[n..n + name.len()].copy_from_slice(name.as_bytes());
    let path = core::str::from_utf8(&out[..n + name.len()]).map_err(|_| ERR_INVAL)?;
    if hidden(path) {
        return Err(ERR_ACCES);
    }
    Ok(path)
}

fn parent(path: &str) -> &str {
    match path.rsplit_once('/') {
        Some((p, _)) => p,
        // The parent of a volume's root is the root itself.
        None if path.starts_with(':') => path,
        None => "",
    }
}

impl Server {
    fn disk(&mut self) -> Res<&mut Fs> {
        Ok(&mut self.fs)
    }

    /// The path of a handle in the request.
    fn fh<'o>(&self, r: &mut Reader, out: &'o mut [u8; PATH_MAX]) -> Res<&'o str> {
        let h = r.opaque(64).ok_or(ERR_BADHANDLE)?;
        if h.len() != HANDLE_LEN {
            return Err(ERR_BADHANDLE);
        }
        self.handles.path(h, out).ok_or(ERR_STALE)
    }

    /// Opens `path` for a moment to read its attributes.
    fn stat(&mut self, path: &str) -> Res<Attr> {
        if let Some(f) = self.cached(path) {
            return Ok(Attr::of(&f, path));
        }
        let disk = self.disk()?;
        let f = disk.open(path).map_err(nfs_error)?;
        disk.close(f);
        Ok(Attr::of(&f, path))
    }

    fn cached(&mut self, path: &str) -> Option<FileInfo> {
        self.close_old();
        let h = handles::hash(path);
        self.open.iter().flatten().find(|o| o.0 == h).map(|o| o.1)
    }

    /// An open file for reads and writes, kept open between requests.
    fn file(&mut self, path: &str) -> Res<(usize, FileInfo)> {
        self.close_old();
        let h = handles::hash(path);
        if let Some(i) = self.open.iter().position(|o| o.is_some_and(|o| o.0 == h)) {
            return Ok((i, self.open[i].map(|o| o.1).unwrap_or_else(|| unreachable!())));
        }
        let f = self.disk()?.open(path).map_err(nfs_error)?;
        let i = self.next_open % self.open.len();
        self.next_open += 1;
        if let Some((_, old)) = self.open[i].take() {
            self.disk()?.close(old);
        }
        self.open[i] = Some((h, f));
        Ok((i, f))
    }

    /// Closes the cached files every [`OPEN_MS`]: an open file keeps the
    /// rights it was opened with, and a client that goes on reading must
    /// notice that its permissions changed.
    fn close_old(&mut self) {
        let now = uptime_ms();
        if now.saturating_sub(self.opened) > OPEN_MS {
            self.close_all();
            self.opened = now;
        }
    }

    /// Closes every cached open file (before names change).
    fn close_all(&mut self) {
        for i in 0..self.open.len() {
            if let Some((_, f)) = self.open[i].take() {
                self.fs.close(f);
            }
        }
    }

    /// The handle and attributes of `path` (post_op_fh3, post_op_attr).
    fn put_obj(&mut self, w: &mut Writer, path: &str, a: &Attr) {
        match self.handles.get(path) {
            Some(h) => {
                w.bool(true);
                w.opaque(&h);
            }
            None => w.bool(false),
        }
        post_attr(w, Some(a));
    }

    pub fn portmap(&mut self, vers: u32, proc_: u32, args: &mut Reader, w: &mut Writer) -> u32 {
        if vers != 2 {
            return PROG_MISMATCH;
        }
        match proc_ {
            0 => SUCCESS,
            // GETPORT
            3 => {
                let (Some(prog), Some(v), Some(prot)) = (args.u32(), args.u32(), args.u32()) else {
                    return GARBAGE_ARGS;
                };
                let ours = matches!(prog, NFS | MOUNT) && v == 3 && prot == 6;
                w.u32(if ours { NFS_PORT } else { 0 });
                SUCCESS
            }
            // DUMP
            4 => {
                for (prog, port) in [(PORTMAP, 111), (MOUNT, NFS_PORT), (NFS, NFS_PORT)] {
                    w.bool(true);
                    w.u32(prog);
                    w.u32(if prog == PORTMAP { 2 } else { 3 });
                    w.u32(6);
                    w.u32(port);
                }
                w.bool(false);
                SUCCESS
            }
            _ => PROC_UNAVAIL,
        }
    }

    pub fn mount(&mut self, vers: u32, proc_: u32, args: &mut Reader, w: &mut Writer) -> u32 {
        if vers != 3 {
            return PROG_MISMATCH;
        }
        match proc_ {
            // NULL, UMNT, UMNTALL
            0 | 3 | 4 => SUCCESS,
            // MNT
            1 => {
                let Some(dir) = args.string(1024) else { return GARBAGE_ARGS };
                // The export itself or a folder inside it.
                self.refresh();
                let trimmed = dir.trim_matches('/');
                let (top, rest) = trimmed.split_once('/').unwrap_or((trimmed, ""));
                let mut rb = [0u8; PATH_MAX];
                let mut sb = [0u8; PATH_MAX];
                let sub = match self.fs.export_root(top, &mut rb) {
                    Some("") if rest.starts_with(':') => "\0",
                    Some("") => rest,
                    Some(root) if root.len() + 1 + rest.len() <= PATH_MAX => {
                        let mut n = root.len();
                        sb[..n].copy_from_slice(root.as_bytes());
                        if !rest.is_empty() {
                            sb[n] = b'/';
                            sb[n + 1..n + 1 + rest.len()].copy_from_slice(rest.as_bytes());
                            n += 1 + rest.len();
                        }
                        core::str::from_utf8(&sb[..n]).unwrap_or("\0")
                    }
                    _ => "\0",
                };
                let ok = !hidden(sub)
                    && !sub.split('/').any(|p| p == "." || p == ".." || p.contains('\0'))
                    && self.stat(sub).is_ok_and(|a| a.is_dir);
                if !ok {
                    println!("nfsd: mount of '{dir}' refused");
                    w.u32(2); // MNT3ERR_NOENT
                    return SUCCESS;
                }
                let Some(h) = self.handles.get(sub) else {
                    w.u32(ERR_SERVERFAULT);
                    return SUCCESS;
                };
                println!("nfsd: '{dir}' mounted");
                w.u32(0);
                w.opaque(&h);
                w.u32(1); // auth flavors: AUTH_SYS
                w.u32(1);
                SUCCESS
            }
            // DUMP: no list of clients is kept.
            2 => {
                w.bool(false);
                SUCCESS
            }
            // EXPORT
            5 => {
                self.refresh();
                self.fs.exports(|name| {
                    let mut path = [0u8; 40];
                    let n = name.len().min(39);
                    path[0] = b'/';
                    path[1..1 + n].copy_from_slice(&name.as_bytes()[..n]);
                    w.bool(true);
                    w.opaque(&path[..1 + n]);
                    w.bool(false); // no groups: everyone allowed in
                });
                w.bool(false);
                SUCCESS
            }
            _ => PROC_UNAVAIL,
        }
    }

    pub fn nfs(&mut self, vers: u32, proc_: u32, args: &mut Reader, w: &mut Writer) -> u32 {
        if vers != 3 {
            return PROG_MISMATCH;
        }
        if proc_ == 0 {
            return SUCCESS;
        }
        if proc_ > 21 {
            return PROC_UNAVAIL;
        }
        let start = w.len;
        w.u32(OK);
        let res = match proc_ {
            1 => self.getattr(args, w),
            2 => self.setattr(args, w),
            3 => self.lookup(args, w),
            4 => self.access(args, w),
            6 => self.read(args, w),
            7 => self.write(args, w),
            8 => self.create(args, w, false),
            9 => self.create(args, w, true),
            12 | 13 => self.remove(args, w, proc_ == 13),
            14 => self.rename(args, w),
            16 => self.readdir(args, w, false),
            17 => self.readdir(args, w, true),
            18..=20 => self.fs_info(proc_, args, w),
            21 => self.commit(args, w),
            // READLINK, SYMLINK, MKNOD, LINK
            _ => Err(ERR_NOTSUPP),
        };
        if let Err(status) = res {
            if status == u32::MAX {
                return GARBAGE_ARGS;
            }
            w.len = start;
            w.ok = true;
            w.u32(status);
            // The failure part of each result.
            let zeros = match proc_ {
                1 => 0,
                2 | 7 | 8 | 9 | 10 | 11 | 12 | 13 | 21 => 2,
                14 => 4,
                15 => 3,
                _ => 1,
            };
            for _ in 0..zeros {
                w.u32(0);
            }
        } else if !w.ok {
            w.len = start;
            w.ok = true;
            w.u32(ERR_SERVERFAULT);
        }
        SUCCESS
    }

    fn getattr(&mut self, r: &mut Reader, w: &mut Writer) -> Res<()> {
        let mut pb = [0u8; PATH_MAX];
        let path = self.fh(r, &mut pb)?;
        let a = self.stat(path)?;
        put_attr(w, &a);
        Ok(())
    }

    fn setattr(&mut self, r: &mut Reader, w: &mut Writer) -> Res<()> {
        const BAD: u32 = u32::MAX;
        let mut pb = [0u8; PATH_MAX];
        let path = self.fh(r, &mut pb)?;
        // sattr3: mode, uid, gid (ignored), size, atime, mtime (ignored).
        for _ in 0..3 {
            if r.bool().ok_or(BAD)? {
                r.u32().ok_or(BAD)?;
            }
        }
        let size = if r.bool().ok_or(BAD)? { Some(r.u64().ok_or(BAD)?) } else { None };
        for _ in 0..2 {
            if r.u32().ok_or(BAD)? == 2 {
                r.u64().ok_or(BAD)?;
            }
        }
        if let Some(size) = size {
            if size > MAX_FILE {
                return Err(ERR_FBIG);
            }
            let (i, mut f) = self.file(path)?;
            if f.is_dir {
                return Err(ERR_ISDIR);
            }
            let disk = self.disk()?;
            if size < f.size {
                disk.truncate(&mut f, size).map_err(nfs_error)?;
            } else {
                extend(disk, &mut f, size).map_err(nfs_error)?;
            }
            self.open[i] = Some((handles::hash(path), f));
        }
        let a = self.stat(path)?;
        wcc(w, Some(&a));
        Ok(())
    }

    fn lookup(&mut self, r: &mut Reader, w: &mut Writer) -> Res<()> {
        let mut pb = [0u8; PATH_MAX];
        let dir = self.fh(r, &mut pb)?;
        let name = r.string(1024).ok_or(u32::MAX)?;
        let mut jb = [0u8; PATH_MAX];
        let path = match name {
            "." => dir,
            ".." => parent(dir),
            _ => {
                join(dir, name, &mut jb).map_err(|e| if e == ERR_ACCES { ERR_NOENT } else { e })?
            }
        };
        let a = self.stat(path)?;
        let h = self.handles.get(path).ok_or(ERR_SERVERFAULT)?;
        w.opaque(&h);
        post_attr(w, Some(&a));
        w.bool(false);
        Ok(())
    }

    fn access(&mut self, r: &mut Reader, w: &mut Writer) -> Res<()> {
        let mut pb = [0u8; PATH_MAX];
        let path = self.fh(r, &mut pb)?;
        let want = r.u32().ok_or(u32::MAX)?;
        let a = self.stat(path)?;
        post_attr(w, Some(&a));
        // READ; MODIFY, EXTEND and DELETE; LOOKUP and EXECUTE.
        let mut refused = 0;
        for (right, bits) in [(RIGHT_READ, 0x01), (RIGHT_WRITE, 0x1c), (RIGHT_ENTER, 0x22)] {
            if a.denied & right != 0 {
                refused |= bits;
            }
        }
        w.u32(want & 0x3f & !refused);
        Ok(())
    }

    fn read(&mut self, r: &mut Reader, w: &mut Writer) -> Res<()> {
        let mut pb = [0u8; PATH_MAX];
        let path = self.fh(r, &mut pb)?;
        let offset = r.u64().ok_or(u32::MAX)?;
        let count = (r.u32().ok_or(u32::MAX)? as usize).min(MAX_IO);
        let (_, f) = self.file(path)?;
        if f.is_dir {
            return Err(ERR_ISDIR);
        }
        let a = Attr::of(&f, path);
        post_attr(w, Some(&a));
        let count_at = w.len;
        w.u32(0);
        w.bool(false);
        let data_at = w.opaque_space(count).ok_or(ERR_SERVERFAULT)?;
        let disk = self.disk()?;
        let mut n = 0;
        while n < count {
            match disk.read(&f, offset + n as u64, &mut w.buf[data_at + n..data_at + count]) {
                Ok(0) => break,
                Ok(k) => n += k,
                Err(e) => return Err(nfs_error(e)),
            }
        }
        // Rewrite count, eof and the data's length now that they are known.
        let eof = offset + n as u64 >= f.size;
        w.buf[count_at..count_at + 4].copy_from_slice(&(n as u32).to_be_bytes());
        w.buf[count_at + 4..count_at + 8].copy_from_slice(&(eof as u32).to_be_bytes());
        w.buf[data_at - 4..data_at].copy_from_slice(&(n as u32).to_be_bytes());
        let padded = n.div_ceil(4) * 4;
        w.buf[data_at + n..data_at + padded].fill(0);
        w.len = data_at + padded;
        Ok(())
    }

    fn write(&mut self, r: &mut Reader, w: &mut Writer) -> Res<()> {
        let mut pb = [0u8; PATH_MAX];
        let path = self.fh(r, &mut pb)?;
        let offset = r.u64().ok_or(u32::MAX)?;
        let _count = r.u32().ok_or(u32::MAX)?;
        let _stable = r.u32().ok_or(u32::MAX)?;
        let data = r.opaque(MAX_IO).ok_or(u32::MAX)?;
        if offset + data.len() as u64 > MAX_FILE {
            return Err(ERR_FBIG);
        }
        let (i, mut f) = self.file(path)?;
        if f.is_dir {
            return Err(ERR_ISDIR);
        }
        let disk = self.disk()?;
        if offset > f.size {
            extend(disk, &mut f, offset).map_err(nfs_error)?;
        }
        let res = disk.write_all(&mut f, offset, data);
        self.open[i] = Some((handles::hash(path), f));
        res.map_err(nfs_error)?;
        wcc(w, Some(&Attr::of(&f, path)));
        w.u32(data.len() as u32);
        w.u32(2); // FILE_SYNC: the file server writes through
        w.fixed(&self.verifier);
        Ok(())
    }

    fn create(&mut self, r: &mut Reader, w: &mut Writer, dir: bool) -> Res<()> {
        let mut pb = [0u8; PATH_MAX];
        let parent_path = self.fh(r, &mut pb)?;
        let name = r.string(1024).ok_or(u32::MAX)?;
        // CREATE's mode: 0 UNCHECKED, 1 GUARDED, 2 EXCLUSIVE.
        let how = if dir { 1 } else { r.u32().ok_or(u32::MAX)? };
        let mut truncate = false;
        if how != 2 {
            for _ in 0..3 {
                if r.bool().ok_or(u32::MAX)? {
                    r.u32();
                }
            }
            if r.bool().ok_or(u32::MAX)? {
                truncate = r.u64().ok_or(u32::MAX)? == 0;
            }
        }
        let mut jb = [0u8; PATH_MAX];
        let path = join(parent_path, name, &mut jb)?;
        let disk = self.disk()?;
        let f = match disk.create(path, dir) {
            Ok(f) => f,
            Err(EEXIST) if how == 0 && !dir => {
                let mut f = disk.open(path).map_err(nfs_error)?;
                if f.is_dir {
                    disk.close(f);
                    return Err(ERR_ISDIR);
                }
                if truncate && f.size > 0 {
                    let res = disk.truncate(&mut f, 0);
                    if let Err(e) = res {
                        disk.close(f);
                        return Err(nfs_error(e));
                    }
                }
                f
            }
            Err(e) => return Err(nfs_error(e)),
        };
        disk.close(f);
        println!("nfsd: created '{path}'");
        let a = Attr::of(&f, path);
        self.put_obj(w, path, &a);
        wcc(w, None);
        Ok(())
    }

    fn remove(&mut self, r: &mut Reader, w: &mut Writer, rmdir: bool) -> Res<()> {
        let mut pb = [0u8; PATH_MAX];
        let dir = self.fh(r, &mut pb)?;
        let name = r.string(1024).ok_or(u32::MAX)?;
        let mut jb = [0u8; PATH_MAX];
        let path = join(dir, name, &mut jb)?;
        let a = self.stat(path)?;
        if a.is_dir != rmdir {
            return Err(if rmdir { ERR_NOTDIR } else { ERR_ISDIR });
        }
        self.close_all();
        self.disk()?.remove(path).map_err(nfs_error)?;
        self.handles.forget(path);
        println!("nfsd: deleted '{path}'");
        wcc(w, None);
        Ok(())
    }

    fn rename(&mut self, r: &mut Reader, w: &mut Writer) -> Res<()> {
        let (mut fb, mut tb) = ([0u8; PATH_MAX], [0u8; PATH_MAX]);
        let from_dir = self.fh(r, &mut fb)?;
        let from_name = r.string(1024).ok_or(u32::MAX)?;
        let to_dir = self.fh(r, &mut tb)?;
        let to_name = r.string(1024).ok_or(u32::MAX)?;
        let (mut jf, mut jt) = ([0u8; PATH_MAX], [0u8; PATH_MAX]);
        let from = join(from_dir, from_name, &mut jf)?;
        let to = join(to_dir, to_name, &mut jt)?;
        if from == to {
            wcc(w, None);
            wcc(w, None);
            return Ok(());
        }
        let src = self.stat(from)?;
        self.close_all();
        // POSIX rename replaces an existing target of the same kind.
        if !from.eq_ignore_ascii_case(to)
            && let Ok(dst) = self.stat(to)
        {
            if dst.is_dir != src.is_dir {
                return Err(if dst.is_dir { ERR_ISDIR } else { ERR_NOTDIR });
            }
            self.disk()?.remove(to).map_err(nfs_error)?;
            self.handles.forget(to);
        }
        self.disk()?.rename(from, to).map_err(nfs_error)?;
        self.handles.renamed(from, to);
        println!("nfsd: renamed '{from}' to '{to}'");
        wcc(w, None);
        wcc(w, None);
        Ok(())
    }

    fn readdir(&mut self, r: &mut Reader, w: &mut Writer, plus: bool) -> Res<()> {
        const BAD: u32 = u32::MAX;
        let mut pb = [0u8; PATH_MAX];
        let path = self.fh(r, &mut pb)?;
        let cookie = r.u64().ok_or(BAD)?;
        r.fixed(8).ok_or(BAD)?;
        if plus {
            r.u32().ok_or(BAD)?; // dircount
        }
        let max = (r.u32().ok_or(BAD)? as usize).min(MAX_IO);
        let disk = &mut self.fs;
        let dir = disk.open(path).map_err(nfs_error)?;
        if !dir.is_dir {
            disk.close(dir);
            return Err(ERR_NOTDIR);
        }
        let a = Attr::of(&dir, path);
        post_attr(w, Some(&a));
        w.fixed(&[0; 8]); // cookie verifier
        // The reply must end within `max` bytes, with 8 left for the
        // end of the list and eof.
        let limit = (w.len - 12 + max).min(w.buf.len()).saturating_sub(8);
        let mut index = cookie;
        let mut eof = false;
        let mut count = 0;
        loop {
            let entry = match self.fs.read_dir(&dir, index) {
                Ok(Some(e)) => e,
                Ok(None) => {
                    eof = true;
                    break;
                }
                _ => break,
            };
            let name = entry.name();
            let skip = name == "."
                || name == ".."
                || (path.is_empty() && name.eq_ignore_ascii_case("FoddiOS"));
            if !skip {
                let mut jb = [0u8; PATH_MAX];
                let Ok(full) = join(path, name, &mut jb) else {
                    index += 1;
                    continue;
                };
                let ea = Attr {
                    is_dir: entry.is_dir,
                    size: if entry.is_dir { 0 } else { entry.size },
                    modified: entry.modified,
                    fileid: handles::hash(full),
                    denied: 0,
                };
                let mark = w.len;
                w.bool(true);
                w.u64(ea.fileid);
                w.opaque(name.as_bytes());
                w.u64(index + 1);
                if plus {
                    // entryplus3: attributes, then the handle.
                    post_attr(w, Some(&ea));
                    match self.handles.get(full) {
                        Some(h) => {
                            w.bool(true);
                            w.opaque(&h);
                        }
                        None => w.bool(false),
                    }
                }
                if !w.ok || w.len > limit {
                    w.len = mark;
                    w.ok = true;
                    break;
                }
                count += 1;
            }
            index += 1;
        }
        self.fs.close(dir);
        if count == 0 && !eof {
            return Err(10008); // NFS3ERR_TOOSMALL
        }
        w.bool(false);
        w.bool(eof);
        Ok(())
    }

    fn fs_info(&mut self, proc_: u32, r: &mut Reader, w: &mut Writer) -> Res<()> {
        let mut pb = [0u8; PATH_MAX];
        let path = self.fh(r, &mut pb)?;
        let a = self.stat(path)?;
        post_attr(w, Some(&a));
        match proc_ {
            // FSSTAT
            18 => {
                let (total, free) = self.fs.statfs(path).map_err(nfs_error)?;
                w.u64(total);
                w.u64(free);
                w.u64(free);
                for _ in 0..3 {
                    w.u64(1 << 20);
                }
                w.u32(0);
            }
            // FSINFO
            19 => {
                for v in [MAX_IO, MAX_IO, 4096, MAX_IO, MAX_IO, 4096, 8192] {
                    w.u32(v as u32);
                }
                w.u64(MAX_FILE);
                w.u32(2); // FAT keeps times to 2 seconds
                w.u32(0);
                w.u32(0x8); // FSF3_HOMOGENEOUS
            }
            // PATHCONF
            _ => {
                w.u32(1);
                w.u32(255);
                w.bool(true); // no_trunc
                w.bool(true); // chown_restricted
                w.bool(true); // case_insensitive
                w.bool(true); // case_preserving
            }
        }
        Ok(())
    }

    fn commit(&mut self, r: &mut Reader, w: &mut Writer) -> Res<()> {
        let mut pb = [0u8; PATH_MAX];
        let path = self.fh(r, &mut pb)?;
        let a = self.stat(path)?;
        wcc(w, Some(&a));
        w.fixed(&self.verifier);
        Ok(())
    }
}

/// Appends zeros to a file up to `size`.
fn extend(disk: &mut Fs, file: &mut FileInfo, size: u64) -> Result<(), i64> {
    let zeros = [0u8; 4096];
    while file.size < size {
        let n = ((size - file.size) as usize).min(zeros.len());
        let at = file.size;
        disk.write_all(file, at, &zeros[..n])?;
    }
    Ok(())
}
