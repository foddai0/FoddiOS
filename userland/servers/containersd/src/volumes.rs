//! Named volumes (ADR-0056, step 5c): folders of a container whose files
//! are kept from one run to the next.
//!
//! The container host has no file system shared with FoddiOS, so a volume
//! travels with the job: containersd keeps it as a tar archive in
//! `FoddiOS/containers/volumes/<name>.tar`, puts it on the job disk, and
//! when the container has ended takes back the archive the agent wrote
//! to the job disk's volume region (format in `foddi-ctjob`). A run that
//! ends without the agent saving the volumes (the container host stopped,
//! the files grew past the limit) leaves the kept archive as it was.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use libfoddi::fs::Mount;
use libfoddi::println;
use libfoddi::syscall::{EINVAL, EIO};

pub const ROOT: &str = "FoddiOS/containers/volumes";
/// The largest archive one volume may become.
pub const MAX_VOLUME: u64 = foddi_ctjob::MAX_VOLUME_ARCHIVE;
/// Most volumes a container may have.
pub const MAX: usize = 4;

/// Volume names: 1 to 64 lower-case letters, digits, `.`, `_` and `-`,
/// starting with a letter or digit.
pub fn valid(name: &str) -> bool {
    let b = name.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && b[0].is_ascii_alphanumeric()
        && b.iter().all(|&c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"._-".contains(&c))
}

fn path(name: &str) -> String {
    format!("{ROOT}/{name}.tar")
}

/// Makes the folder, and finishes a save that a power cut interrupted
/// between removing the old archive and renaming the new one.
pub fn prepare(disk: &mut Mount) {
    let _ = disk.create(ROOT, true);
    let Ok(dir) = disk.open(ROOT) else { return };
    let mut parts = Vec::new();
    let mut i = 0;
    while let Ok(Some(e)) = disk.read_dir(&dir, i) {
        i += 1;
        if let Some(name) = e.name().strip_suffix(".tar.part")
            && valid(name)
        {
            parts.push(String::from(name));
        }
    }
    disk.close(dir);
    for name in parts {
        let part = format!("{}.part", path(&name));
        if disk.open(&path(&name)).map(|f| disk.close(f)).is_ok() {
            let _ = disk.remove(&part);
        } else if disk.rename(&part, &path(&name)).is_ok() {
            println!("containersd: volume {name}: an interrupted save was finished");
        }
    }
}

/// The volumes and the size of their archives.
pub fn list(disk: &mut Mount) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    let Ok(dir) = disk.open(ROOT) else { return out };
    let mut i = 0;
    while let Ok(Some(e)) = disk.read_dir(&dir, i) {
        i += 1;
        if let Some(name) = e.name().strip_suffix(".tar")
            && !e.is_dir
            && valid(name)
        {
            out.push((String::from(name), e.size));
        }
    }
    disk.close(dir);
    out.sort();
    out
}

/// The kept archive of `name`, empty for a volume that does not exist yet.
pub fn read(disk: &mut Mount, name: &str) -> Result<Vec<u8>, i64> {
    let Ok(file) = disk.open(&path(name)) else { return Ok(Vec::new()) };
    if file.size > MAX_VOLUME {
        disk.close(file);
        return Err(EIO);
    }
    let mut out = alloc::vec![0u8; file.size as usize];
    let mut at = 0;
    while at < out.len() {
        match disk.read(&file, at as u64, &mut out[at..]) {
            Ok(0) => break,
            Ok(n) => at += n,
            Err(e) => {
                disk.close(file);
                return Err(e);
            }
        }
    }
    disk.close(file);
    if at != out.len() {
        return Err(EIO);
    }
    Ok(out)
}

/// Keeps `archive` as the volume `name`: written next to the old one,
/// then renamed over it.
pub fn write(disk: &mut Mount, name: &str, archive: &[u8]) -> Result<(), i64> {
    if !valid(name) || archive.len() as u64 > MAX_VOLUME {
        return Err(EINVAL);
    }
    let path = path(name);
    let part = format!("{path}.part");
    let _ = disk.remove(&part);
    let mut file = disk.create(&part, false)?;
    let r = disk.write_all(&mut file, 0, archive);
    disk.close(file);
    if let Err(e) = r {
        let _ = disk.remove(&part);
        return Err(e);
    }
    let _ = disk.remove(&path);
    disk.rename(&part, &path)
}

/// Deletes the volume `name` and its files.
pub fn remove(disk: &mut Mount, name: &str) -> Result<(), i64> {
    if !valid(name) {
        return Err(EINVAL);
    }
    disk.remove(&path(name))?;
    println!("containersd: volume {name} removed");
    Ok(())
}

/// `name:/path`, checked: a valid name and an absolute path that is not
/// `/` and not in `/proc` or `/dev` (the agent checks the same).
pub fn pair(text: &str) -> Option<(String, String)> {
    let (name, at) = text.split_once(':')?;
    let clean = foddi_oci::layer::clean(at).ok().flatten()?;
    let first = clean.split('/').next().unwrap_or("");
    let ok = valid(name)
        && at.starts_with('/')
        && at.len() <= 1024
        && !at.contains(['\n', '\0'])
        && first != "proc"
        && first != "dev";
    ok.then(|| (String::from(name), alloc::format!("/{clean}")))
}

/// Whether two volume paths (from [`pair`]) are the same or one is inside
/// the other.
pub fn overlap(a: &str, b: &str) -> bool {
    let inside = |x: &str, y: &str| x == y || x.starts_with(&alloc::format!("{y}/"));
    inside(a, b) || inside(b, a)
}

/// The volume region's size for archives of `sizes` bytes: room for each
/// to grow to twice its size, at least 4 MiB, at most the limit of each (the region is written
/// out as zeros for every run, so it is kept small).
pub fn region(sizes: &[u64]) -> u64 {
    let sector = foddi_ctjob::SECTOR as u64;
    let each = sizes.iter().map(|&s| (2 * s).clamp(4 << 20, MAX_VOLUME + sector * 4));
    let total: u64 = each.sum::<u64>() + foddi_ctjob::VOLUME_HEAD as u64;
    total.div_ceil(sector) * sector
}
