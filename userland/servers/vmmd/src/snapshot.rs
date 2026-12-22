//! Snapshots of machines that are off (V6): a copy of the machine's disk
//! and settings, one per machine, kept in its folder as `snapshot.img` and
//! `snapshot.cfg`. A machine can go back to it as often as wanted.
//!
//! A disk may be many gigabytes, so it is copied one piece at a time
//! between `vmmd`'s other work. The copy grows in a temporary file, which
//! takes its place only when it is complete: if FoddiOS stops meanwhile,
//! the old file is still there, or the finished copy is (see [`repair`]).

use crate::{Buf, folder};
use core::fmt::Write;
use libfoddi::fs::{BUF_SIZE, FileInfo, Mount};
use libfoddi::syscall::{EIO, ENOENT, ENOSPC};

pub const SETTINGS: &str = "snapshot.cfg";
const DISK: &str = "disk.img";
const SAVED: &str = "snapshot.img";
/// The copies under way, of the disk and of the snapshot.
const NEW_DISK: &str = "disk.new";
const NEW_SAVED: &str = "snapshot.new";
/// How many buffers a step copies.
const PER_STEP: usize = 16;
/// Free space left on the volume after a copy, at most (a sixteenth of a
/// small volume).
const RESERVE: u64 = 64 << 20;

/// Which way a copy goes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Way {
    Take,
    GoBack,
}

impl Way {
    /// The file read, the one written, and the one it then replaces.
    fn files(self) -> [&'static str; 3] {
        match self {
            Way::Take => [DISK, NEW_SAVED, SAVED],
            Way::GoBack => [SAVED, NEW_DISK, DISK],
        }
    }
}

pub fn path(machine: &str, file: &str) -> Buf<112> {
    let mut p = Buf::new();
    let _ = write!(p, "{}/{file}", folder(machine).as_str());
    p
}

/// A copy under way.
pub struct Copy {
    from: FileInfo,
    to: FileInfo,
    done: u64,
}

fn remove(disk: &mut Mount, machine: &str, file: &str) -> Result<(), i64> {
    match disk.remove(path(machine, file).as_str()) {
        Err(ENOENT) => Ok(()),
        r => r,
    }
}

fn size(disk: &mut Mount, machine: &str, file: &str) -> Option<u64> {
    let f = disk.open(path(machine, file).as_str()).ok()?;
    let n = f.size;
    disk.close(f);
    Some(n)
}

pub fn exists(disk: &mut Mount, machine: &str) -> bool {
    size(disk, machine, SETTINGS).is_some()
}

/// Starts copying `machine`'s disk; `None` when there is none to copy.
pub fn start(disk: &mut Mount, machine: &str, way: Way) -> Result<Option<Copy>, i64> {
    // A finished copy that could not be put in place may be the machine's
    // only disk: without this, it would look like a machine without one.
    repair(disk, machine);
    if size(disk, machine, NEW_DISK).is_some() || size(disk, machine, NEW_SAVED).is_some() {
        return Err(EIO);
    }
    let [from, to, _] = way.files();
    let from = match disk.open(path(machine, from).as_str()) {
        Ok(f) => f,
        Err(ENOENT) if way == Way::Take => {
            // An older snapshot's disk does not belong to the new one.
            return remove(disk, machine, SAVED).map(|_| None);
        }
        Err(ENOENT) => return Ok(None),
        Err(e) => return Err(e),
    };
    let result = match disk.statfs() {
        Ok((total, free)) if free < from.size + RESERVE.min(total / 16) => Err(ENOSPC),
        Ok(_) => {
            remove(disk, machine, to).and_then(|_| disk.create(path(machine, to).as_str(), false))
        }
        Err(e) => Err(e),
    };
    match result {
        Ok(to) => Ok(Some(Copy { from, to, done: 0 })),
        Err(e) => {
            disk.close(from);
            Err(e)
        }
    }
}

impl Copy {
    /// Copies the next piece. True when all is copied.
    pub fn step(&mut self, disk: &mut Mount, buf: &mut [u8; BUF_SIZE]) -> Result<bool, i64> {
        for _ in 0..PER_STEP {
            let left = self.from.size - self.done;
            if left == 0 {
                return Ok(true);
            }
            let want = left.min(BUF_SIZE as u64) as usize;
            let n = disk.read(&self.from, self.done, &mut buf[..want])?;
            if n == 0 {
                return Err(EIO);
            }
            disk.write_all(&mut self.to, self.done, &buf[..n])?;
            self.done += n as u64;
        }
        Ok(self.done == self.from.size)
    }

    pub fn percent(&self) -> u64 {
        self.done * 100 / self.from.size.max(1)
    }

    /// Ends the copy: puts it in place, or drops it (`keep` false).
    pub fn end(self, disk: &mut Mount, machine: &str, way: Way, keep: bool) -> Result<(), i64> {
        disk.close(self.from);
        disk.close(self.to);
        let [_, new, old] = way.files();
        if !keep {
            return remove(disk, machine, new);
        }
        remove(disk, machine, old)?;
        disk.rename(path(machine, new).as_str(), path(machine, old).as_str())
    }
}

/// When FoddiOS starts, and before a copy: ends what was interrupted. A finished copy is
/// as large as its source and its target is missing (`end` removes the
/// target only then). Any other is dropped, and so is a first snapshot
/// that has no settings yet.
pub fn repair(disk: &mut Mount, machine: &str) {
    for way in [Way::GoBack, Way::Take] {
        let [from, new, old] = way.files();
        let Some(copied) = size(disk, machine, new) else { continue };
        let complete = exists(disk, machine)
            && size(disk, machine, old).is_none()
            && size(disk, machine, from) == Some(copied);
        let result = if complete {
            disk.rename(path(machine, new).as_str(), path(machine, old).as_str())
        } else {
            remove(disk, machine, new)
        };
        libfoddi::println!(
            "vmmd: '{machine}': an interrupted copy was {} ({})",
            if complete { "finished" } else { "dropped" },
            if result.is_ok() { "done" } else { "failed" }
        );
    }
    if !exists(disk, machine) {
        let _ = remove(disk, machine, SAVED);
    }
}

/// Deletes the snapshot: its settings first, which say that there is one.
pub fn delete(disk: &mut Mount, machine: &str) -> Result<(), i64> {
    remove(disk, machine, SETTINGS)?;
    remove(disk, machine, SAVED)
}
