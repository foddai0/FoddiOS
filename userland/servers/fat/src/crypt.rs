//! Encrypted files (ADR-0112). `authd` gives the server the files' key
//! after the sign-in ([`fs::FS_ENCRYPT`]). From then on what is made under
//! `Users/` is encrypted, and the files already there are changed in the
//! background, one at a time, a little between requests. When the user
//! turns encryption off, every encrypted file is changed back the same way.
//!
//! Whether a file is encrypted is a bit in its own directory entry
//! ([`dir::ENCRYPTED`]), so it follows the file when it is moved. A file is
//! changed by writing it anew to free clusters; then its entry gets the new
//! first cluster and the bit in one sector write; then the old clusters
//! are filled with zeros and freed. A power cut leaves the file as it was
//! or changed, never part of each; it can leave clusters that belong to no
//! file, in which the old contents can still be read.
//!
//! Only contents are encrypted: names, sizes, dates and folders are not.

use crate::cluster_buf;
use crate::dir::{self, Node, Slot};
use crate::maint;
use crate::volume::Volume;
use alloc::vec::Vec;
use foddi_crypto::hash::{Sha256, hkdf_expand, hkdf_extract};
use foddi_crypto::{wipe, xts};
use libfoddi::println;
use libfoddi::syscall::{EIO, ENOSPC};

/// The folder whose files are encrypted.
pub const FOLDER: &[u8] = b"Users";
/// Bytes copied or cleared in one step, between requests.
const STEP: usize = 256 * 1024;
/// Files taken from one walk through the folders.
const BATCH: usize = 256;

/// Whether `path` is inside the folder with the encrypted files.
pub fn inside(path: &[u8]) -> bool {
    let mut parts = path.split(|&c| c == b'/').filter(|p| !p.is_empty());
    parts.next().is_some_and(|p| p.eq_ignore_ascii_case(FOLDER)) && parts.next().is_some()
}

/// Whether any file on the volume is encrypted.
pub fn any(vol: &mut Volume) -> Result<bool, i64> {
    let (root, mut found) = (vol.root_cluster, false);
    maint::each_file(vol, root, &mut |node: &Node| {
        found = node.encrypted;
        !found
    })?;
    Ok(found)
}

/// The cipher for the key that `authd` sent.
pub fn cipher(key: &[u8; 32]) -> Option<xts::Xts> {
    let (mut prk, mut both) = ([0u8; 32], [0u8; xts::KEY]);
    hkdf_extract::<Sha256>(b"foddios files", key, &mut prk);
    hkdf_expand::<Sha256>(&prk, &[b"fat xts-aes-256"], &mut both);
    let x = xts::Xts::new(&both);
    wipe(&mut prk);
    wipe(&mut both);
    x
}

/// The file being changed.
struct Job {
    entry: Slot,
    /// Copying: the cluster to read next and the one to write next.
    from: Option<u32>,
    to: u32,
    old: u32,
    new: u32,
    /// The entry points at the new clusters: only clearing the old is left.
    switched: bool,
}

#[derive(Default)]
pub struct Converter {
    /// Encrypt (or change back).
    on: bool,
    /// There may be files left to change.
    pending: bool,
    queue: Vec<Slot>,
    job: Option<Job>,
    /// Files changed since the last choice, and those that did not work.
    pub done: u64,
    skipped: Vec<Slot>,
}

impl Converter {
    pub fn is_on(&self) -> bool {
        self.on
    }

    pub fn working(&self) -> bool {
        self.pending || self.job.is_some()
    }

    pub fn failed(&self) -> u64 {
        self.skipped.len() as u64
    }

    /// The user's choice, known once the key is.
    pub fn choose(&mut self, vol: &mut Volume, on: bool) {
        self.interrupt(vol, None);
        if on != self.on {
            self.done = 0;
        }
        self.on = on;
        self.look_again();
    }

    /// Something was moved, or room was made: files may be left to change.
    pub fn look_again(&mut self) {
        self.pending = true;
        self.queue.clear();
        self.skipped.clear();
    }

    /// Before a file changes (`None`: any file): gives up a copy that would
    /// miss the change. It starts again later.
    pub fn interrupt(&mut self, vol: &mut Volume, file: Option<Slot>) {
        if self.job.as_ref().is_some_and(|j| !j.switched && file.is_none_or(|f| f == j.entry))
            && let Some(job) = self.job.take()
        {
            self.pending = true;
            if let Err(e) = vol.free_chain(job.new) {
                println!("fat: the clusters of a file copied in part are lost: error {e}");
            }
        }
    }

    /// Before `file` is renamed or removed. The files found so far are
    /// forgotten: their entries may be used for something else afterwards.
    pub fn moving(&mut self, vol: &mut Volume, file: Option<Slot>) {
        if file.is_some() {
            self.interrupt(vol, file);
        }
        if self.pending || !self.skipped.is_empty() {
            self.look_again();
        }
    }

    /// Works a little. `changed` is called with a file's entry, its new
    /// first cluster and whether it is encrypted now.
    pub fn step(&mut self, vol: &mut Volume, mut changed: impl FnMut(Slot, u32, bool)) {
        if self.job.is_none() && !self.next(vol, &mut changed) {
            return;
        }
        let Some(mut job) = self.job.take() else { return };
        match self.advance(vol, &mut job, &mut changed) {
            Ok(true) => self.job = Some(job),
            Ok(false) => self.done += 1,
            Err(e) => {
                println!("fat: a file could not be changed: error {e}");
                self.skipped.push(job.entry);
                if !job.switched {
                    let _ = vol.free_chain(job.new);
                }
            }
        }
    }

    /// Copies or clears some clusters of the job; false when it is done.
    fn advance(
        &self,
        vol: &mut Volume,
        job: &mut Job,
        changed: &mut impl FnMut(Slot, u32, bool),
    ) -> Result<bool, i64> {
        let n = vol.cluster_bytes();
        let buf = cluster_buf();
        for _ in 0..(STEP / n).max(1) {
            let Some(cluster) = job.from else { break };
            if job.switched {
                buf[..n].fill(0);
                vol.write_cluster(cluster, &buf[..n])?;
                job.from = vol.next(cluster)?;
                continue;
            }
            vol.read_cluster(cluster, buf)?;
            // The cipher depends on where the encrypted copy is.
            let encrypted = if self.on { job.to } else { cluster };
            vol.crypt(encrypted, &mut buf[..n], self.on)?;
            vol.write_cluster(job.to, &buf[..n])?;
            job.from = vol.next(cluster)?;
            if job.from.is_some() {
                job.to = match vol.next(job.to)? {
                    Some(c) => c,
                    None => vol.alloc(Some(job.to))?,
                };
            }
        }
        if job.from.is_some() {
            return Ok(true);
        }
        if job.switched {
            vol.free_chain(job.old)?;
            return Ok(false);
        }
        dir::switch(vol, job.entry, job.new, self.on)?;
        changed(job.entry, job.new, self.on);
        job.switched = true;
        job.from = Some(job.old);
        Ok(true)
    }

    /// Takes the next file; false when there is nothing to copy now.
    fn next(&mut self, vol: &mut Volume, changed: &mut impl FnMut(Slot, u32, bool)) -> bool {
        if !self.pending {
            return false;
        }
        if self.queue.is_empty() {
            if let Err(e) = self.find(vol) {
                println!("fat: cannot look for files to change: error {e}");
                self.pending = false;
                return false;
            }
            if self.queue.is_empty() {
                self.pending = false;
                self.report();
                return false;
            }
        }
        let Some(entry) = self.queue.pop() else { return false };
        match self.start(vol, entry, changed) {
            Ok(job) => self.job = job,
            Err(e) => {
                if e != ENOSPC {
                    println!("fat: a file could not be changed: error {e}");
                }
                self.skipped.push(entry);
            }
        }
        self.job.is_some()
    }

    fn report(&self) {
        let what = if self.on { "encrypted" } else { "changed back" };
        if self.done > 0 || !self.skipped.is_empty() || self.on {
            println!(
                "fat: the user's files are {what}: {} file(s) changed, {} left out",
                self.done,
                self.skipped.len()
            );
        }
    }

    /// Fills the queue with files that are not as the user wants them:
    /// those in `Users/`, or to change back every encrypted one.
    fn find(&mut self, vol: &mut Volume) -> Result<(), i64> {
        let first = if self.on {
            match dir::lookup(vol, FOLDER) {
                Ok(n) if n.is_dir => n.cluster,
                _ => return Ok(()),
            }
        } else {
            vol.root_cluster
        };
        let (on, queue, skipped) = (self.on, &mut self.queue, &self.skipped);
        maint::each_file(vol, first, &mut |node: &Node| {
            if node.encrypted != on
                && let Some(entry) = node.entry
                && !skipped.contains(&entry)
            {
                queue.push(entry);
            }
            queue.len() < BATCH
        })
    }

    /// Looks at the file again (it may have changed since the walk) and
    /// finds room for its copy. `None`: nothing to copy.
    fn start(
        &mut self,
        vol: &mut Volume,
        entry: Slot,
        changed: &mut impl FnMut(Slot, u32, bool),
    ) -> Result<Option<Job>, i64> {
        let Some(node) = dir::node_at(vol, entry)? else { return Ok(None) };
        if node.is_dir || node.encrypted == self.on {
            return Ok(None);
        }
        if node.cluster == 0 {
            dir::switch(vol, entry, 0, self.on)?;
            changed(entry, 0, self.on);
            self.done += 1;
            return Ok(None);
        }
        let (count, _) = maint::runs(vol, node.cluster)?;
        // Some room stays free for the user while the copy is made.
        if vol.free_clusters()? < count.checked_add(count / 8 + 16).ok_or(EIO)? {
            return Err(ENOSPC);
        }
        let new = match vol.find_free_run(count)? {
            Some(run) => {
                vol.link_run(run, count)?;
                run
            }
            None => vol.alloc(None)?,
        };
        Ok(Some(Job {
            entry,
            from: Some(node.cluster),
            to: new,
            old: node.cluster,
            new,
            switched: false,
        }))
    }
}
