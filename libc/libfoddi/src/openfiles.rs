//! The open files of a filesystem server: who has what open, the sharing
//! modes and byte-range locks of Windows programs ([`crate::fs::FS_SHARE`],
//! [`crate::fs::FS_LOCK`]). Without a heap.

use crate::syscall::{EAGAIN, EBADF, EBUSY, ENOENT, ENOMEM};

/// What a server keeps for an open file.
pub trait OpenNode: Copy {
    /// Tells files apart: two opens of one file have the same key.
    type Key: Copy + PartialEq;
    /// `None` for what cannot be renamed or removed (the root).
    fn key(&self) -> Option<Self::Key>;
}

/// Open files a server keeps at once, for all its clients: a browser's
/// processes each hold a few files open for as long as they run.
pub const MAX_OPEN: usize = 512;

const MAX_LOCKS: usize = 256;

/// A byte-range lock: the open file holding it, first byte, length,
/// exclusive (else shared).
#[derive(Clone, Copy)]
struct Lock {
    id: usize,
    start: u64,
    len: u64,
    exclusive: bool,
}

impl Lock {
    fn overlaps(&self, start: u64, len: u64) -> bool {
        len > 0
            && self.len > 0
            && start < self.start.saturating_add(self.len)
            && self.start < start.saturating_add(len)
    }
}

/// Open files: (client badge, node), with their sharing claims (what the
/// open does, what it lets others do; see `crate::fs::FS_SHARE`) and the
/// byte-range locks they hold.
pub struct OpenFiles<N: OpenNode>(
    [Option<(u64, N)>; MAX_OPEN],
    [Option<(u64, u64)>; MAX_OPEN],
    [Option<Lock>; MAX_LOCKS],
);

impl<N: OpenNode> OpenFiles<N> {
    pub const fn new() -> OpenFiles<N> {
        OpenFiles([None; MAX_OPEN], [None; MAX_OPEN], [None; MAX_LOCKS])
    }

    /// Forgets every open file (a removable disk went away).
    pub fn clear(&mut self) {
        self.0 = [None; MAX_OPEN];
        self.1 = [None; MAX_OPEN];
        self.2 = [None; MAX_LOCKS];
    }

    /// Forgets open file `id`: its claim and its locks go too.
    pub fn close(&mut self, id: usize) {
        self.0[id] = None;
        self.1[id] = None;
        for l in self.2.iter_mut() {
            if l.is_some_and(|l| l.id == id) {
                *l = None;
            }
        }
    }

    /// The other open files of the same file as `id`.
    fn same_file(&self, id: usize) -> impl Iterator<Item = usize> + '_ {
        let entry = self.0[id].and_then(|(_, n)| n.key());
        (0..MAX_OPEN).filter(move |&i| {
            i != id && entry.is_some() && self.0[i].is_some_and(|(_, n)| n.key() == entry)
        })
    }

    /// Claims `id` for sharing modes: refused when it does what another
    /// claiming open of the file does not allow, or the other way round.
    pub fn share(&mut self, id: usize, access: u64, share: u64) -> Result<(), i64> {
        for other in self.same_file(id) {
            let Some((a, s)) = self.1[other] else { continue };
            if access & !s & 7 != 0 || a & !share & 7 != 0 {
                return Err(EBUSY);
            }
        }
        self.1[id] = Some((access, share));
        Ok(())
    }

    /// Whether the file at `slot` may be removed or renamed: every claim
    /// on it allows deleting.
    pub fn deletable(&self, slot: N::Key) -> bool {
        (0..MAX_OPEN).all(|i| {
            !self.0[i].is_some_and(|(_, n)| n.key() == Some(slot))
                || self.1[i].is_none_or(|(_, share)| share & crate::fs::SHARE_DELETE != 0)
        })
    }

    pub fn lock(&mut self, id: usize, start: u64, len: u64, flags: u64) -> Result<(), i64> {
        if flags & crate::fs::LOCK_UNLOCK != 0 {
            let at = self
                .2
                .iter()
                .position(|l| l.is_some_and(|l| l.id == id && l.start == start && l.len == len));
            return match at {
                Some(i) => {
                    self.2[i] = None;
                    Ok(())
                }
                None => Err(ENOENT),
            };
        }
        let exclusive = flags & crate::fs::LOCK_EXCLUSIVE != 0;
        let others = alloc_free::Ids::of(self.same_file(id));
        for l in self.2.iter().flatten() {
            // An exclusive lock overlaps no other lock of the file; shared
            // locks may overlap each other.
            if (l.id == id || others.has(l.id))
                && l.overlaps(start, len)
                && (exclusive || l.exclusive)
            {
                return Err(EAGAIN);
            }
        }
        let slot = self.2.iter().position(Option::is_none).ok_or(ENOMEM)?;
        self.2[slot] = Some(Lock { id, start, len, exclusive });
        Ok(())
    }

    /// Whether open `id` may read (`write` false) or write the range: no
    /// other open holds an exclusive lock over it, and for writing nobody
    /// holds a shared one.
    pub fn may_access(&self, id: usize, start: u64, len: u64, write: bool) -> bool {
        let others = alloc_free::Ids::of(self.same_file(id));
        self.2.iter().flatten().all(|l| {
            !l.overlaps(start, len)
                || (l.id == id && (l.exclusive || !write))
                || (l.id != id && !others.has(l.id))
                || (!l.exclusive && !write)
        })
    }

    pub fn is_open(&self, id: usize) -> bool {
        self.0.get(id).is_some_and(Option::is_some)
    }

    /// The open file `id` of the client with `badge`.
    pub fn get(&self, badge: u64, id: u64) -> Result<N, i64> {
        match self.0.get(id as usize) {
            Some(Some((b, node))) if *b == badge => Ok(*node),
            _ => Err(EBADF),
        }
    }

    pub fn add(&mut self, badge: u64, node: N) -> Result<u64, i64> {
        let id = self.0.iter().position(Option::is_none).ok_or(ENOMEM)?;
        self.0[id] = Some((badge, node));
        self.1[id] = None;
        Ok(id as u64)
    }

    /// Replaces every open copy of the entry at `slot` with `node`, or
    /// closes them when `node` is `None` (the entry is gone).
    pub fn update(&mut self, slot: N::Key, node: Option<N>) {
        for item in self.0.iter_mut() {
            let Some((_, n)) = item else { continue };
            if n.key() != Some(slot) {
                continue;
            }
            match node {
                Some(new) => *n = new,
                None => *item = None,
            }
        }
        for id in 0..MAX_OPEN {
            if self.0[id].is_none() {
                self.close(id);
            }
        }
    }
}

/// Small sets of open-file ids without a heap.
mod alloc_free {
    use super::MAX_OPEN;

    pub struct Ids([bool; MAX_OPEN]);

    impl Ids {
        pub fn of(ids: impl Iterator<Item = usize>) -> Ids {
            let mut set = [false; MAX_OPEN];
            for i in ids {
                set[i] = true;
            }
            Ids(set)
        }

        pub fn has(&self, id: usize) -> bool {
            self.0[id]
        }
    }
}

impl<N: OpenNode> OpenFiles<N> {
    /// Changes every open copy of the file `slot`.
    pub fn edit(&mut self, slot: N::Key, mut f: impl FnMut(&mut N)) {
        for (_, n) in self.0.iter_mut().flatten() {
            if n.key() == Some(slot) {
                f(n);
            }
        }
    }

    /// Changes the open file `id`.
    pub fn edit_one(&mut self, id: u64, f: impl FnOnce(&mut N)) {
        if let Some(Some((_, n))) = self.0.get_mut(id as usize) {
            f(n);
        }
    }

    /// Closes everything the client with `badge` has open.
    pub fn detach(&mut self, badge: u64) {
        for id in 0..MAX_OPEN {
            if self.0[id].is_some_and(|(b, _)| b == badge) {
                self.close(id);
            }
        }
    }
}

impl<N: OpenNode> Default for OpenFiles<N> {
    fn default() -> OpenFiles<N> {
        OpenFiles::new()
    }
}
