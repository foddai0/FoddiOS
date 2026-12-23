//! A client's view of the volumes storaged mounts on other disks
//! (`/vol1`, `/vol2`, ... in vfs), kept in line with vfs by
//! [`Volumes::refresh`].
//!
//! Each volume is connected once and kept: a vfs lookup costs the file
//! system server a client slot, so callers refresh the list instead of
//! connecting again for every request.

use crate::fs::{self, Mount};
use crate::ipc::Handle;

/// Buffer windows for the mounts, 16 MiB apart.
pub const WINDOW: u64 = 0x100_0000;

pub struct Volume {
    pub mount: Mount,
    /// Its server never changes it (a Windows disk).
    pub read_only: bool,
    vol: [u8; 8],
    vol_len: usize,
    label: [u8; 16],
    label_len: usize,
}

impl Volume {
    /// The vfs mount name (`volN`).
    pub fn vol(&self) -> &str {
        core::str::from_utf8(&self.vol[..self.vol_len]).unwrap_or("")
    }

    /// The file system label ("" when it has none).
    pub fn label(&self) -> &str {
        core::str::from_utf8(&self.label[..self.label_len]).unwrap_or("")
    }

    /// The label, or the vfs name when there is no label.
    pub fn title(&self) -> &str {
        if self.label_len > 0 { self.label() } else { self.vol() }
    }

    /// The name to share the volume under (SMB): the label when it can
    /// name a share, otherwise the vfs name.
    pub fn share_name(&self) -> &str {
        let label = self.label();
        let usable = !label.is_empty()
            && !label.eq_ignore_ascii_case("IPC$")
            && label.bytes().all(|b| b.is_ascii_graphic() || b == b' ')
            && !label.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|']);
        if usable { label } else { self.vol() }
    }
}

/// Up to `N` volumes; volume `i` uses the buffer window at
/// `base + i * WINDOW`.
pub struct Volumes<const N: usize> {
    list: [Option<Volume>; N],
    base: u64,
}

/// What [`Volumes::refresh`] changed.
pub enum Change<'a> {
    Added(usize, &'a Volume),
    /// The volume at this index is gone (its mount is already detached).
    Removed(usize),
}

impl<const N: usize> Volumes<N> {
    pub const fn new(base: u64) -> Volumes<N> {
        Volumes { list: [const { None }; N], base }
    }

    pub fn get(&mut self, index: usize) -> Option<&mut Volume> {
        self.list.get_mut(index)?.as_mut()
    }

    pub fn peek(&self, index: usize) -> Option<&Volume> {
        self.list.get(index)?.as_ref()
    }

    /// The volumes with their indexes, in index order.
    pub fn iter(&self) -> impl Iterator<Item = (usize, &Volume)> {
        self.list.iter().enumerate().filter_map(|(i, v)| v.as_ref().map(|v| (i, v)))
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = (usize, &mut Volume)> {
        self.list.iter_mut().enumerate().filter_map(|(i, v)| v.as_mut().map(|v| (i, v)))
    }

    /// Drops the volumes vfs no longer lists, or whose server no longer
    /// answers (a volume formatted again keeps its name but gets a new
    /// server), and connects the new ones. Calls `changed` for each.
    pub fn refresh(&mut self, vfs: Handle, mut changed: impl FnMut(Change)) {
        let mut names = [([0u8; 8], 0usize); 16];
        let mut count = 0;
        if fs::list_mounts(vfs, |name| {
            if name.starts_with("vol") && name.len() <= 8 && count < names.len() {
                names[count].0[..name.len()].copy_from_slice(name.as_bytes());
                names[count].1 = name.len();
                count += 1;
            }
        })
        .is_err()
        {
            return;
        }
        let names = &names[..count];
        let listed = |vol: &str| names.iter().any(|(n, l)| &n[..*l] == vol.as_bytes());
        for i in 0..N {
            let stale = match self.list[i].as_mut() {
                Some(v) => !listed(v.vol()) || v.mount.statfs().is_err(),
                None => false,
            };
            if stale && let Some(v) = self.list[i].take() {
                v.mount.detach();
                changed(Change::Removed(i));
            }
        }
        for (raw, len) in names {
            let vol = core::str::from_utf8(&raw[..*len]).unwrap_or("");
            if self.list.iter().flatten().any(|v| v.vol() == vol) {
                continue;
            }
            let Some(slot) = self.list.iter().position(|v| v.is_none()) else { break };
            let Ok(mut mount) = Mount::connect(vfs, vol, self.base + slot as u64 * WINDOW) else {
                continue;
            };
            let mut raw_label = [0u8; 16];
            let mut label = [0u8; 16];
            let text = mount.label(&mut raw_label).unwrap_or("");
            let label_len = text.len().min(16);
            label[..label_len].copy_from_slice(&text.as_bytes()[..label_len]);
            let read_only = mount.read_only();
            let vol_len = *len;
            self.list[slot] =
                Some(Volume { mount, read_only, vol: *raw, vol_len, label, label_len });
            if let Some(v) = self.list[slot].as_ref() {
                changed(Change::Added(slot, v));
            }
        }
    }
}
