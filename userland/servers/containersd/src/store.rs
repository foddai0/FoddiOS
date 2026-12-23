//! The image store on the data disk (ADR-0056):
//!
//! ```text
//! FoddiOS/containers/blobs/sha256/<hex>   content, named by its digest
//! FoddiOS/containers/images               "<name> <manifest digest>" lines
//! FoddiOS/containers/registries           registry hosts the user accepted
//!                                          the notice for, one per line
//! ```
//!
//! A blob is written as `<hex>.part` and renamed only once its size and
//! digest match. Blobs are checked again whenever they are read or reused.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use foddi_oci::digest::{Algorithm, Digest, Verifier};
use libfoddi::fs::Mount;
use libfoddi::println;
use libfoddi::syscall::{EIO, ENOENT};

use crate::http::Reply;

pub const ROOT: &str = "FoddiOS/containers";
const IMAGES: &str = "FoddiOS/containers/images";

static mut CHUNK: [u8; 32 * 1024] = [0; 32 * 1024];

pub fn chunk() -> &'static mut [u8; 32 * 1024] {
    // SAFETY: containersd has one thread; each caller uses the buffer for
    // one loop and does not keep the reference.
    unsafe { &mut *core::ptr::addr_of_mut!(CHUNK) }
}

pub fn blob_path(d: &Digest) -> String {
    format!("{ROOT}/blobs/{}/{}", d.algorithm().name(), d.hex())
}

/// Creates the store's folders.
pub fn prepare(disk: &mut Mount) -> Result<(), i64> {
    for dir in ["FoddiOS", ROOT, "FoddiOS/containers/blobs"] {
        let _ = disk.create(dir, true);
    }
    for alg in [Algorithm::Sha256, Algorithm::Sha512] {
        let _ = disk.create(&format!("{ROOT}/blobs/{}", alg.name()), true);
    }
    disk.open(ROOT).map(|f| disk.close(f))
}

/// True if the store has `d` with `size` bytes and the right digest. A
/// blob that is there but damaged is deleted.
pub fn has(disk: &mut Mount, d: &Digest, size: u64) -> Result<bool, i64> {
    let path = blob_path(d);
    let Ok(file) = disk.open(&path) else { return Ok(false) };
    let mut v = Verifier::new(d.algorithm());
    let mut at = 0;
    let buf = chunk();
    let ok = file.size == size
        && loop {
            let n = match disk.read(&file, at, buf) {
                Ok(n) => n,
                Err(e) => {
                    disk.close(file);
                    return Err(e);
                }
            };
            if n == 0 {
                break at == size;
            }
            v.update(&buf[..n]);
            at += n as u64;
        };
    disk.close(file);
    if ok && v.finish() == *d {
        return Ok(true);
    }
    println!("containersd: blob {d} in the store was damaged, deleted");
    let _ = disk.remove(&path);
    Ok(false)
}

/// Reads a blob of at most `max` bytes, checking its digest.
pub fn read(disk: &mut Mount, d: &Digest, max: usize) -> Result<Vec<u8>, i64> {
    let file = disk.open(&blob_path(d))?;
    if file.size > max as u64 {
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
    if at != out.len() || !d.matches(&out) {
        println!("containersd: blob {d} in the store was damaged, deleted");
        let _ = disk.remove(&blob_path(d));
        return Err(EIO);
    }
    Ok(out)
}

/// Writes `data`, which the caller has already checked against `d`.
pub fn write(disk: &mut Mount, d: &Digest, data: &[u8]) -> Result<(), i64> {
    let path = blob_path(d);
    let part = format!("{path}.part");
    let _ = disk.remove(&part);
    let mut file = disk.create(&part, false)?;
    let r = disk.write_all(&mut file, 0, data);
    disk.close(file);
    r?;
    let _ = disk.remove(&path);
    disk.rename(&part, &path)
}

/// How a streamed blob ended.
pub enum Saved {
    Ok,
    /// The size or digest differ: nothing was kept.
    Mismatch,
}

/// Streams a reply's body into the store as `d`, expecting `size` bytes.
pub fn save(disk: &mut Mount, mut reply: Reply, d: &Digest, size: u64) -> Result<Saved, i64> {
    let path = blob_path(d);
    let part = format!("{path}.part");
    let _ = disk.remove(&part);
    let mut file = disk.create(&part, false)?;
    let mut v = Verifier::new(d.algorithm());
    let mut at: u64 = 0;
    let buf = chunk();
    // Err(Some(e)): network or disk trouble; Err(None): more bytes than
    // the descriptor says.
    let result: Result<(), Option<i64>> = loop {
        let n = match reply.read(buf) {
            Ok(n) => n,
            Err(e) => break Err(Some(e)),
        };
        if n == 0 {
            break Ok(());
        }
        if at + n as u64 > size {
            break Err(None);
        }
        v.update(&buf[..n]);
        if let Err(e) = disk.write_all(&mut file, at, &buf[..n]) {
            break Err(Some(e));
        }
        at += n as u64;
    };
    reply.close();
    disk.close(file);
    let complete = result.is_ok() && at == size && v.finish() == *d;
    if !complete {
        let _ = disk.remove(&part);
        return match result {
            Err(Some(e)) => Err(e),
            _ => Ok(Saved::Mismatch),
        };
    }
    let _ = disk.remove(&path);
    disk.rename(&part, &path)?;
    Ok(Saved::Ok)
}

fn read_images(disk: &mut Mount) -> String {
    let Ok(file) = disk.open(IMAGES) else { return String::new() };
    let mut out = alloc::vec![0u8; file.size.min(1 << 20) as usize];
    let n = disk.read(&file, 0, &mut out).unwrap_or(0);
    disk.close(file);
    out.truncate(n);
    String::from_utf8(out).unwrap_or_default()
}

fn replace_file(disk: &mut Mount, path: &str, text: &str) -> Result<(), i64> {
    let mut file = match disk.open(path) {
        Ok(f) => f,
        Err(ENOENT) => disk.create(path, false)?,
        Err(e) => return Err(e),
    };
    let r = disk.truncate(&mut file, 0).and_then(|_| disk.write_all(&mut file, 0, text.as_bytes()));
    disk.close(file);
    r
}

fn images_without(disk: &mut Mount, name: &str) -> (String, bool) {
    let mut text = String::new();
    let mut found = false;
    for line in read_images(disk).lines().filter(|l| !l.is_empty()) {
        if line.split(' ').next() == Some(name) {
            found = true;
        } else {
            text.push_str(line);
            text.push('\n');
        }
    }
    (text, found)
}

/// Records that `name` is the image with the manifest `manifest`.
pub fn set_image(disk: &mut Mount, name: &str, manifest: &Digest) -> Result<(), i64> {
    let (mut text, _) = images_without(disk, name);
    text.push_str(&format!("{name} {manifest}\n"));
    replace_file(disk, IMAGES, &text)
}

/// Takes `name` off the image list (`ENOENT` if it is not there).
pub fn remove_image(disk: &mut Mount, name: &str) -> Result<(), i64> {
    let (text, found) = images_without(disk, name);
    if !found {
        return Err(ENOENT);
    }
    replace_file(disk, IMAGES, &text)
}

/// Deletes the blobs that no listed image uses (`keep`: the digests of
/// every listed image's manifest, configuration and layers, as hex).
/// Returns how many were deleted.
pub fn collect(disk: &mut Mount, keep: &[String]) -> usize {
    let dir_path = format!("{ROOT}/blobs/sha256");
    let Ok(dir) = disk.open(&dir_path) else { return 0 };
    let mut names = Vec::new();
    let mut i = 0;
    while let Ok(Some(e)) = disk.read_dir(&dir, i) {
        names.push(String::from(e.name()));
        i += 1;
    }
    disk.close(dir);
    let mut removed = 0;
    for n in names {
        let hex = n.trim_end_matches(".part");
        if !keep.iter().any(|k| k == hex) && disk.remove(&format!("{dir_path}/{n}")).is_ok() {
            removed += 1;
        }
    }
    removed
}

const REGISTRIES: &str = "FoddiOS/containers/registries";

/// Whether the user accepted the notice for registry `host`.
pub fn accepted(disk: &mut Mount, host: &str) -> bool {
    let Ok(file) = disk.open(REGISTRIES) else { return false };
    let mut buf = alloc::vec![0u8; file.size.min(64 * 1024) as usize];
    let n = disk.read(&file, 0, &mut buf).unwrap_or(0);
    disk.close(file);
    core::str::from_utf8(&buf[..n]).is_ok_and(|t| t.lines().any(|l| l.trim() == host))
}

/// Remembers that the user accepted the notice for `host`.
pub fn accept(disk: &mut Mount, host: &str) -> Result<(), i64> {
    if accepted(disk, host) {
        return Ok(());
    }
    let mut text = String::new();
    if let Ok(file) = disk.open(REGISTRIES) {
        let mut buf = alloc::vec![0u8; file.size.min(64 * 1024) as usize];
        let n = disk.read(&file, 0, &mut buf).unwrap_or(0);
        disk.close(file);
        text.push_str(core::str::from_utf8(&buf[..n]).unwrap_or(""));
    }
    text.push_str(host);
    text.push('\n');
    replace_file(disk, REGISTRIES, &text)
}

/// The images in the store: (name, manifest digest).
pub fn images(disk: &mut Mount) -> Vec<(String, String)> {
    read_images(disk)
        .lines()
        .filter_map(|l| l.split_once(' '))
        .map(|(n, d)| (String::from(n), String::from(d)))
        .collect()
}
