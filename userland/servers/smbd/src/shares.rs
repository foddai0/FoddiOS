//! The shares smbd offers: `Disk` (the `disk` mount of vfs) and one share
//! for each volume storaged mounted on another disk (`/volN`), named
//! after the volume's label (or `volN` when it has none, when the label
//! is not a usable share name, or when an earlier share has that name).
//! Clients may also connect to a volume as `volN`.
//!
//! The volume list follows vfs: [`Shares::refresh`] runs every couple of
//! seconds.

use libfoddi::fs::Mount;
use libfoddi::ipc::Handle;
use libfoddi::println;
use libfoddi::volumes::{Change, Volumes};

/// Index 0 is `Disk`; index `i + 1` is volume `i`.
pub const MAX_VOLUMES: usize = 7;
/// The tree index of `IPC$`.
pub const IPC: u8 = 0xff;

pub struct Shares {
    disk: Option<Mount>,
    vols: Volumes<MAX_VOLUMES>,
}

impl Shares {
    /// `disk` is the `Disk` share's mount, if there is one; volume mounts
    /// get buffers from `vol_base` on.
    pub fn new(disk: Option<Mount>, vol_base: u64) -> Shares {
        Shares { disk, vols: Volumes::new(vol_base) }
    }

    /// The mount behind share `index`.
    pub fn mount(&mut self, index: u8) -> Option<&mut Mount> {
        match index {
            0 => self.disk.as_mut(),
            i => self.vols.get(i as usize - 1).map(|v| &mut v.mount),
        }
    }

    /// The name of share `index`.
    fn name(&self, index: usize) -> Option<&str> {
        if index == 0 {
            return self.disk.as_ref().map(|_| "Disk");
        }
        let v = self.vols.peek(index - 1)?;
        let name = v.share_name();
        let taken = (0..index).any(|i| self.name(i).is_some_and(|n| n.eq_ignore_ascii_case(name)));
        Some(if taken { v.vol() } else { name })
    }

    /// The share a client asks for by name (or a volume by its vfs name).
    pub fn find(&self, name: &str) -> Option<u8> {
        (0..=MAX_VOLUMES)
            .find(|&i| {
                self.name(i).is_some_and(|n| n.eq_ignore_ascii_case(name))
                    || (i > 0
                        && self
                            .vols
                            .peek(i - 1)
                            .is_some_and(|v| v.vol().eq_ignore_ascii_case(name)))
            })
            .map(|i| i as u8)
    }

    /// Calls `f` with each share's name and comment, `Disk` first.
    pub fn each(&self, mut f: impl FnMut(&str, &str)) {
        for i in 0..=MAX_VOLUMES {
            if let Some(name) = self.name(i) {
                f(name, if i == 0 { "FoddiOS disk" } else { "FoddiOS volume" });
            }
        }
    }

    pub fn count(&self) -> usize {
        (0..=MAX_VOLUMES).filter(|&i| self.name(i).is_some()).count()
    }

    /// Brings the volume shares in line with vfs. Calls `gone` with the
    /// index of each share that was dropped, so connections can forget
    /// their trees and files on it.
    pub fn refresh(&mut self, vfs: Handle, mut gone: impl FnMut(u8)) {
        let mut added = 0u32;
        self.vols.refresh(vfs, |change| match change {
            Change::Added(i, _) => added |= 1 << i,
            Change::Removed(i) => {
                println!("smbd: volume share {} removed", i + 1);
                gone(i as u8 + 1);
            }
        });
        for i in 0..MAX_VOLUMES {
            if added & 1 << i != 0
                && let (Some(v), Some(name)) = (self.vols.peek(i), self.name(i + 1))
            {
                println!("smbd: sharing /{} as '{}'", v.vol(), name);
            }
        }
    }
}
