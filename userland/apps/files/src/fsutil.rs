//! Paths, directory listings and recursive removal on top of
//! `libfoddi::fs::Mount`.

use libfoddi::fs::{DirEntry, Mount, NAME_MAX};
use libfoddi::syscall::{EEXIST, EINVAL, ENAMETOOLONG, ENOENT};

pub const PATH_MAX: usize = 256;
/// Most entries a folder view shows.
pub const MAX_ENTRIES: usize = 256;
/// Deepest folder nesting that removal walks into.
const MAX_DEPTH: usize = 24;

/// A path inside a mount, without a leading slash ("" is the root).
#[derive(Clone, Copy)]
pub struct Path {
    buf: [u8; PATH_MAX],
    len: usize,
}

impl Path {
    pub const fn root() -> Path {
        Path { buf: [0; PATH_MAX], len: 0 }
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }

    pub fn is_root(&self) -> bool {
        self.len == 0
    }

    /// The path of `name` inside this folder.
    pub fn join(&self, name: &str) -> Result<Path, i64> {
        let mut p = *self;
        let extra = name.len() + usize::from(self.len > 0);
        if p.len + extra > PATH_MAX {
            return Err(ENAMETOOLONG);
        }
        if self.len > 0 {
            p.buf[p.len] = b'/';
            p.len += 1;
        }
        p.buf[p.len..p.len + name.len()].copy_from_slice(name.as_bytes());
        p.len += name.len();
        Ok(p)
    }

    /// The folder holding this path (the root for the root).
    pub fn parent(&self) -> Path {
        let mut p = *self;
        p.len = self.as_str().rfind('/').unwrap_or(0);
        p
    }

    /// The last component ("" for the root).
    pub fn name(&self) -> &str {
        let s = self.as_str();
        s.rfind('/').map_or(s, |i| &s[i + 1..])
    }

    /// The first `n` components.
    pub fn prefix(&self, n: usize) -> Path {
        let mut p = Path::root();
        for part in self.parts().take(n) {
            p = p.join(part).unwrap_or(p);
        }
        p
    }

    pub fn parts(&self) -> impl Iterator<Item = &str> {
        self.as_str().split('/').filter(|s| !s.is_empty())
    }

    pub fn depth(&self) -> usize {
        self.parts().count()
    }
}

/// One listed entry.
#[derive(Clone, Copy)]
pub struct Entry {
    pub name: [u8; NAME_MAX],
    pub name_len: usize,
    pub size: u64,
    pub is_dir: bool,
    pub modified: u32,
}

impl Entry {
    pub const EMPTY: Entry =
        Entry { name: [0; NAME_MAX], name_len: 0, size: 0, is_dir: false, modified: 0 };

    pub fn name(&self) -> &str {
        core::str::from_utf8(&self.name[..self.name_len]).unwrap_or("?")
    }

    /// The extension in lower case ASCII ("" without one), for the type
    /// column and to pick the viewer.
    pub fn extension(&self) -> &str {
        let n = self.name();
        match n.rfind('.') {
            Some(i) if i > 0 && !self.is_dir => &n[i + 1..],
            _ => "",
        }
    }

    fn from(e: &DirEntry) -> Entry {
        Entry {
            name: e.name,
            name_len: e.name_len,
            size: e.size,
            is_dir: e.is_dir,
            modified: e.modified,
        }
    }
}

/// Orders folders first, then names ignoring ASCII case.
fn before(a: &Entry, b: &Entry) -> bool {
    if a.is_dir != b.is_dir {
        return a.is_dir;
    }
    let (x, y) = (a.name().as_bytes(), b.name().as_bytes());
    for (p, q) in x.iter().zip(y) {
        let (p, q) = (p.to_ascii_lowercase(), q.to_ascii_lowercase());
        if p != q {
            return p < q;
        }
    }
    x.len() < y.len()
}

/// Lists folder `path` into `out`, sorted; returns the number of entries.
pub fn list(m: &mut Mount, path: &Path, out: &mut [Entry]) -> Result<usize, i64> {
    let dir = m.open(path.as_str())?;
    if !dir.is_dir {
        m.close(dir);
        return Err(EINVAL);
    }
    let mut n = 0;
    while n < out.len() {
        match m.read_dir(&dir, n as u64) {
            Ok(Some(e)) => {
                out[n] = Entry::from(&e);
                n += 1;
            }
            Ok(None) => break,
            Err(e) => {
                m.close(dir);
                return Err(e);
            }
        }
    }
    m.close(dir);
    // Insertion sort: folders are small.
    for i in 1..n {
        let mut j = i;
        while j > 0 && before(&out[j], &out[j - 1]) {
            out.swap(j, j - 1);
            j -= 1;
        }
    }
    Ok(n)
}

/// True if `path` exists.
pub fn exists(m: &mut Mount, path: &Path) -> bool {
    match m.open(path.as_str()) {
        Ok(f) => {
            m.close(f);
            true
        }
        Err(_) => false,
    }
}

/// A name for a new entry in `dir`: `base`, or "base (2)", "base (3)"...
/// with `ext` (such as ".txt") appended.
pub fn unique_name(
    m: &mut Mount,
    dir: &Path,
    base: &str,
    ext: &str,
    out: &mut [u8; 96],
) -> Result<Path, i64> {
    for n in 1..100u32 {
        let mut len = 0;
        let mut put = |s: &[u8]| {
            let k = s.len().min(out.len() - len);
            out[len..len + k].copy_from_slice(&s[..k]);
            len += k;
        };
        put(base.as_bytes());
        if n > 1 {
            put(b" (");
            if n >= 10 {
                put(&[b'0' + (n / 10) as u8]);
            }
            put(&[b'0' + (n % 10) as u8]);
            put(b")");
        }
        put(ext.as_bytes());
        let name = core::str::from_utf8(&out[..len]).map_err(|_| EINVAL)?;
        let path = dir.join(name)?;
        if !exists(m, &path) {
            return Ok(path);
        }
    }
    Err(EEXIST)
}

/// Removes a file, or a folder with everything in it.
pub fn remove_tree(m: &mut Mount, path: &Path) -> Result<(), i64> {
    remove_at(m, path, 0)
}

fn remove_at(m: &mut Mount, path: &Path, depth: usize) -> Result<(), i64> {
    let f = m.open(path.as_str())?;
    let is_dir = f.is_dir;
    if is_dir && depth < MAX_DEPTH {
        // Remove the first entry until there is none.
        loop {
            let first = m.read_dir(&f, 0);
            let Ok(Some(e)) = first else { break };
            let child = path.join(e.name())?;
            if let Err(err) = remove_at(m, &child, depth + 1) {
                m.close(f);
                return Err(err);
            }
        }
    }
    m.close(f);
    match m.remove(path.as_str()) {
        Err(ENOENT) => Ok(()),
        r => r,
    }
}
