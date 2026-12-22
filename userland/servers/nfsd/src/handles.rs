//! NFS file handles. The FoddiOS file protocol names files by path, so
//! each handle given to a client refers to a slot of a path table:
//! (server instance, slot, path hash). A handle whose slot was reused
//! for another path, or that comes from an earlier start of the server,
//! is stale; clients then look the name up again.

pub const HANDLE_LEN: usize = 16;
pub const PATH_MAX: usize = 384;
const SLOTS: usize = 1024;

#[derive(Clone, Copy)]
struct Slot {
    used: bool,
    /// Hash of the current path, to find it quickly.
    hash: u64,
    /// The value handles carry; it stays the same across renames.
    tag: u64,
    len: u16,
    /// Last use, for reuse of the oldest slot when the table is full.
    stamp: u32,
    path: [u8; PATH_MAX],
}

pub struct Handles {
    instance: u32,
    clock: u32,
    slots: [Slot; SLOTS],
}

/// FNV-1a of a path, case-insensitive (FAT names are).
pub fn hash(path: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in path.bytes() {
        h = (h ^ b.to_ascii_lowercase() as u64).wrapping_mul(0x0100_0000_01b3);
    }
    h
}

impl Handles {
    pub const fn new() -> Handles {
        const EMPTY: Slot =
            Slot { used: false, hash: 0, tag: 0, len: 0, stamp: 0, path: [0; PATH_MAX] };
        Handles { instance: 0, clock: 0, slots: [EMPTY; SLOTS] }
    }

    pub fn init(&mut self, instance: u32) {
        self.instance = instance;
        // Slot 0 is the root of the share.
        let h = hash("");
        self.slots[0] = Slot { used: true, hash: h, tag: h, len: 0, stamp: 0, path: [0; PATH_MAX] };
    }

    /// The handle of `path` (below the share's root), making one if
    /// needed.
    pub fn get(&mut self, path: &str) -> Option<[u8; HANDLE_LEN]> {
        if path.len() > PATH_MAX {
            return None;
        }
        let h = hash(path);
        self.clock = self.clock.wrapping_add(1);
        let found = self
            .slots
            .iter()
            .position(|s| s.used && s.hash == h && &s.path[..s.len as usize] == path.as_bytes());
        let i = match found {
            Some(i) => i,
            None => {
                let i = match self.slots[1..].iter().position(|s| !s.used) {
                    Some(free) => free + 1,
                    None => {
                        // The oldest slot (not the root) is reused.
                        let mut oldest = 1;
                        for (k, s) in self.slots.iter().enumerate().skip(1) {
                            if self.clock.wrapping_sub(s.stamp)
                                > self.clock.wrapping_sub(self.slots[oldest].stamp)
                            {
                                oldest = k;
                            }
                        }
                        oldest
                    }
                };
                let s = &mut self.slots[i];
                s.used = true;
                s.hash = h;
                s.tag = h ^ (self.clock as u64) << 32;
                s.len = path.len() as u16;
                s.path[..path.len()].copy_from_slice(path.as_bytes());
                i
            }
        };
        self.slots[i].stamp = self.clock;
        let mut out = [0u8; HANDLE_LEN];
        out[..4].copy_from_slice(&self.instance.to_be_bytes());
        out[4..8].copy_from_slice(&(i as u32).to_be_bytes());
        out[8..].copy_from_slice(&self.slots[i].tag.to_be_bytes());
        Some(out)
    }

    /// The path a handle refers to, copied into `out`.
    pub fn path<'o>(&self, handle: &[u8], out: &'o mut [u8; PATH_MAX]) -> Option<&'o str> {
        if handle.len() != HANDLE_LEN || handle[..4] != self.instance.to_be_bytes() {
            return None;
        }
        let i = u32::from_be_bytes([handle[4], handle[5], handle[6], handle[7]]) as usize;
        let s = self.slots.get(i).filter(|s| s.used)?;
        if handle[8..] != s.tag.to_be_bytes() {
            return None;
        }
        let n = s.len as usize;
        out[..n].copy_from_slice(&s.path[..n]);
        core::str::from_utf8(&out[..n]).ok()
    }

    /// Forgets a removed path and everything below it.
    pub fn forget(&mut self, path: &str) {
        for s in self.slots.iter_mut().skip(1).filter(|s| s.used) {
            if below(&s.path[..s.len as usize], path.as_bytes()) {
                s.used = false;
            }
        }
    }

    /// Follows a rename: paths at or below `old` move below `new`, so the
    /// client's handles stay valid.
    pub fn renamed(&mut self, old: &str, new: &str) {
        for s in self.slots.iter_mut().skip(1).filter(|s| s.used) {
            let len = s.len as usize;
            if !below(&s.path[..len], old.as_bytes()) {
                continue;
            }
            let rest_len = len - old.len();
            if new.len() + rest_len > PATH_MAX {
                s.used = false;
                continue;
            }
            let mut tmp = [0u8; PATH_MAX];
            tmp[..new.len()].copy_from_slice(new.as_bytes());
            tmp[new.len()..new.len() + rest_len].copy_from_slice(&s.path[old.len()..len]);
            s.path = tmp;
            s.len = (new.len() + rest_len) as u16;
            s.hash = hash(core::str::from_utf8(&s.path[..s.len as usize]).unwrap_or(""));
        }
    }
}

/// `path` is `base` or inside it.
pub fn below(path: &[u8], base: &[u8]) -> bool {
    path.len() >= base.len()
        && path[..base.len()].eq_ignore_ascii_case(base)
        && (path.len() == base.len() || path[base.len()] == b'/')
}
