//! foddi-ctjob: the *job disk* of the container host (ADR-0056, step 3).
//!
//! To run a container, containersd writes one disk image and gives it to
//! the container host, the small Linux virtual machine, as its virtio
//! disk. The guest agent `ct-agent` reads it back. Both sides use this
//! crate, so the format lives in one place. All numbers are little-endian.
//!
//! ```text
//! offset 0   "FODDICT1"          magic
//!        8   u32 version (1)
//!       12   u32 number of layers
//!       16   u64 offset of the run spec
//!       24   u64 length of the run spec
//!       32   one 24-byte record per layer, lowest layer first:
//!            u64 offset, u64 length, u32 compression (0 none, 1 gzip), u32 0
//! ```
//!
//! The run spec is text, one `key=value` per line: `hostname`, `user`,
//! `workdir`, then `arg` and `env` repeated in order, then `volume` (a
//! path in the container) repeated and `volume_out` (the size of the
//! volume region, below). Values cannot hold a newline or a NUL. The
//! records are the image's layer blobs, unchanged, followed by one per
//! volume: the volume's files as an uncompressed tar archive (step 5c).
//! The image is padded to whole 512-byte sectors; with volumes, the
//! *volume region* of `volume_out` bytes comes next ("FODDIVOL", u32
//! count, u32 flags (1: the files did not fit, nothing was saved), a u64
//! length per volume, at byte 96 the SHA-256 of each archive, zeros up to
//! 512 bytes, then the archives one after the other), which the agent
//! writes when the container ends (the archives first, then the header).
//! It ends
//! with the *log*
//! ([`LOG_SIZE`] bytes: "FODDILOG", u32 length, u32 flags (1: the start
//! was cut off), then the last bytes the container printed) and the
//! *result* sector, both written by the agent before the guest stops:
//!
//! ```text
//!        0   "FODDIRES"
//!        8   u32 outcome (0 the command ran, 1 the container could not
//!            be prepared, 2 the command could not be started)
//!       12   i32 exit code (for outcome 0; for 2, the errno)
//! ```

#![no_std]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

pub const MAGIC: &[u8; 8] = b"FODDICT1";
pub const VERSION: u32 = 1;
pub const HEADER: usize = 32;
pub const RECORD: usize = 24;
pub const SECTOR: usize = 512;
/// Most layers a job may have, and the longest run spec.
pub const MAX_LAYERS: usize = 128;
pub const MAX_SPEC: usize = 64 * 1024;
/// The log region before the result sector.
pub const LOG_SIZE: usize = 1 << 20;
pub const LOG_MAGIC: &[u8; 8] = b"FODDILOG";
const LOG_HEAD: usize = 16;
/// Most bytes of output the log keeps.
pub const LOG_MAX: usize = LOG_SIZE - LOG_HEAD;
/// Most volumes one container may have.
pub const MAX_VOLUMES: usize = 8;
pub const VOLUME_MAGIC: &[u8; 8] = b"FODDIVOL";
/// The largest archive of one volume.
pub const MAX_VOLUME_ARCHIVE: u64 = 64 << 20;
/// The volume region's header; the archives follow it.
pub const VOLUME_HEAD: usize = SECTOR;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// Not a job disk, or a version we do not know.
    NotAJob,
    /// Offsets, lengths or counts that do not fit.
    Malformed,
    /// A value with a newline or a NUL, or a spec that is not UTF-8.
    BadValue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compression {
    None,
    Gzip,
}

/// Where one layer blob is on the disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layer {
    pub offset: u64,
    pub length: u64,
    pub compression: Compression,
}

/// How a job ended, from its result sector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The command ran and exited with this code (128 + n for signal n).
    Exited(i32),
    /// The image could not be unpacked.
    NotPrepared,
    /// The command could not be started (the error number).
    NotStarted(i32),
}

pub const RESULT_MAGIC: &[u8; 8] = b"FODDIRES";

impl Outcome {
    /// The result sector.
    pub fn encode(self) -> [u8; SECTOR] {
        let mut s = [0u8; SECTOR];
        s[..8].copy_from_slice(RESULT_MAGIC);
        let (kind, code) = match self {
            Outcome::Exited(c) => (0u32, c),
            Outcome::NotPrepared => (1, 0),
            Outcome::NotStarted(e) => (2, e),
        };
        s[8..12].copy_from_slice(&kind.to_le_bytes());
        s[12..16].copy_from_slice(&code.to_le_bytes());
        s
    }

    /// `None` if the agent wrote no result (the guest failed before).
    pub fn parse(sector: &[u8]) -> Option<Outcome> {
        if sector.len() < 16 || &sector[..8] != RESULT_MAGIC {
            return None;
        }
        let code = u32_at(sector, 12) as i32;
        match u32_at(sector, 8) {
            0 => Some(Outcome::Exited(code)),
            1 => Some(Outcome::NotPrepared),
            2 => Some(Outcome::NotStarted(code)),
            _ => None,
        }
    }
}

/// How to run the container.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Spec {
    pub hostname: String,
    /// `user`, `uid`, `user:group` or `uid:gid`, as in the image
    /// configuration; empty means root.
    pub user: String,
    /// Empty means `/`.
    pub workdir: String,
    pub args: Vec<String>,
    pub env: Vec<String>,
    /// Paths in the container where the volumes go, in record order.
    pub volumes: Vec<String>,
    /// Size of the volume region (a multiple of [`SECTOR`]; 0 without
    /// volumes).
    pub volume_out: u64,
}

fn clean(v: &str) -> Result<&str, Error> {
    if v.contains('\n') || v.contains('\0') { Err(Error::BadValue) } else { Ok(v) }
}

impl Spec {
    pub fn encode(&self) -> Result<String, Error> {
        let mut out = String::new();
        let mut line = |k: &str, v: &str| -> Result<(), Error> {
            out.push_str(k);
            out.push('=');
            out.push_str(clean(v)?);
            out.push('\n');
            Ok(())
        };
        line("hostname", &self.hostname)?;
        line("user", &self.user)?;
        line("workdir", &self.workdir)?;
        for a in &self.args {
            line("arg", a)?;
        }
        for e in &self.env {
            line("env", e)?;
        }
        if self.volumes.len() > MAX_VOLUMES || !self.volume_out.is_multiple_of(SECTOR as u64) {
            return Err(Error::Malformed);
        }
        for v in &self.volumes {
            line("volume", v)?;
        }
        if self.volume_out != 0 {
            line("volume_out", &alloc::format!("{}", self.volume_out))?;
        }
        if out.len() > MAX_SPEC {
            return Err(Error::Malformed);
        }
        Ok(out)
    }

    /// Unknown keys are ignored, so a newer containersd can add some.
    pub fn parse(data: &[u8]) -> Result<Spec, Error> {
        if data.len() > MAX_SPEC {
            return Err(Error::Malformed);
        }
        let text = core::str::from_utf8(data).map_err(|_| Error::BadValue)?;
        if text.contains('\0') {
            return Err(Error::BadValue);
        }
        let mut spec = Spec::default();
        for line in text.lines() {
            if line.is_empty() {
                continue;
            }
            let (k, v) = line.split_once('=').ok_or(Error::Malformed)?;
            let v = String::from(v);
            match k {
                "hostname" => spec.hostname = v,
                "user" => spec.user = v,
                "workdir" => spec.workdir = v,
                "arg" => spec.args.push(v),
                "env" => spec.env.push(v),
                "volume" => spec.volumes.push(v),
                "volume_out" => spec.volume_out = v.parse().map_err(|_| Error::Malformed)?,
                _ => {}
            }
        }
        if spec.volumes.len() > MAX_VOLUMES
            || !spec.volume_out.is_multiple_of(SECTOR as u64)
            || (spec.volume_out != 0 && spec.volume_out < VOLUME_HEAD as u64)
        {
            return Err(Error::Malformed);
        }
        Ok(spec)
    }
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    let mut v = [0u8; 8];
    v.copy_from_slice(&b[at..at + 8]);
    u64::from_le_bytes(v)
}

/// The fixed part of a job disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    pub spec_offset: u64,
    pub spec_length: u64,
    pub layers: Vec<Layer>,
}

impl Header {
    /// How many bytes from the start of the disk [`Header::parse`] needs
    /// for `head`, whose first 32 bytes give the number of layers.
    pub fn size(head: &[u8]) -> Result<usize, Error> {
        if head.len() < HEADER || &head[..8] != MAGIC || u32_at(head, 8) != VERSION {
            return Err(Error::NotAJob);
        }
        let n = u32_at(head, 12) as usize;
        if n > MAX_LAYERS {
            return Err(Error::Malformed);
        }
        Ok(HEADER + n * RECORD)
    }

    /// Parses the header; `disk_size` is the size of the disk, whose
    /// part before the result sector every region must fit in.
    pub fn parse(head: &[u8], disk_size: u64) -> Result<Header, Error> {
        let size = Header::size(head)?;
        if head.len() < size {
            return Err(Error::Malformed);
        }
        if disk_size < (SECTOR + LOG_SIZE) as u64 {
            return Err(Error::Malformed);
        }
        let disk_size = disk_size - (SECTOR + LOG_SIZE) as u64;
        let fits = |off: u64, len: u64| {
            off >= size as u64 && off.checked_add(len).is_some_and(|e| e <= disk_size)
        };
        let (spec_offset, spec_length) = (u64_at(head, 16), u64_at(head, 24));
        if spec_length > MAX_SPEC as u64 || !fits(spec_offset, spec_length) {
            return Err(Error::Malformed);
        }
        let mut layers = Vec::new();
        for i in 0..(size - HEADER) / RECORD {
            let r = HEADER + i * RECORD;
            let (offset, length) = (u64_at(head, r), u64_at(head, r + 8));
            let compression = match (u32_at(head, r + 16), u32_at(head, r + 20)) {
                (0, 0) => Compression::None,
                (1, 0) => Compression::Gzip,
                _ => return Err(Error::Malformed),
            };
            if !fits(offset, length) {
                return Err(Error::Malformed);
            }
            layers.push(Layer { offset, length, compression });
        }
        Ok(Header { spec_offset, spec_length, layers })
    }
}

/// Lays out a job disk for layers of the given lengths: returns its first
/// part (header and spec). The caller writes the layer blobs right after
/// it, one after the other in the same order, and then [`padding`] zero
/// bytes, which end with the (empty) result sector.
pub fn layout(spec: &Spec, layers: &[(u64, Compression)]) -> Result<Vec<u8>, Error> {
    if layers.len() > MAX_LAYERS {
        return Err(Error::Malformed);
    }
    let text = spec.encode()?;
    let spec_offset = HEADER + layers.len() * RECORD;
    let mut out = Vec::with_capacity(spec_offset + text.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.extend_from_slice(&(layers.len() as u32).to_le_bytes());
    out.extend_from_slice(&(spec_offset as u64).to_le_bytes());
    out.extend_from_slice(&(text.len() as u64).to_le_bytes());
    let mut at = (spec_offset + text.len()) as u64;
    for &(length, compression) in layers {
        out.extend_from_slice(&at.to_le_bytes());
        out.extend_from_slice(&length.to_le_bytes());
        let c: u32 = match compression {
            Compression::None => 0,
            Compression::Gzip => 1,
        };
        out.extend_from_slice(&c.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        at = at.checked_add(length).ok_or(Error::Malformed)?;
    }
    out.extend_from_slice(text.as_bytes());
    Ok(out)
}

/// Zero bytes to append to a disk of `size` bytes: up to the end of its
/// sector, then the log and the result sector.
pub fn padding(size: u64) -> usize {
    (SECTOR as u64 - size % SECTOR as u64) as usize % SECTOR + LOG_SIZE + SECTOR
}

/// [`padding`] for a job with a volume region of `volume_out` bytes,
/// which comes before the log.
pub fn padding_with_volumes(size: u64, volume_out: u64) -> usize {
    padding(size) + volume_out as usize
}

/// Where the volume region of a disk of `disk_size` bytes starts.
pub fn volume_offset(disk_size: u64, volume_out: u64) -> u64 {
    log_offset(disk_size).saturating_sub(volume_out)
}

const VOLUME_DIGESTS: usize = 96;

/// The volume region's header for archives of the given lengths and
/// SHA-256 digests (`cut`: they did not fit, and `archives` is empty).
pub fn volume_head(archives: &[(u64, [u8; 32])], cut: bool) -> [u8; VOLUME_HEAD] {
    let mut h = [0u8; VOLUME_HEAD];
    h[..8].copy_from_slice(VOLUME_MAGIC);
    let n = archives.len().min(MAX_VOLUMES);
    h[8..12].copy_from_slice(&(n as u32).to_le_bytes());
    h[12..16].copy_from_slice(&(cut as u32).to_le_bytes());
    for (i, (l, d)) in archives[..n].iter().enumerate() {
        h[16 + 8 * i..24 + 8 * i].copy_from_slice(&l.to_le_bytes());
        h[VOLUME_DIGESTS + 32 * i..VOLUME_DIGESTS + 32 * (i + 1)].copy_from_slice(d);
    }
    h
}

/// The archives' lengths from a volume region of `volume_out` bytes, or
/// `Err(true)` when the agent said they did not fit and `Err(false)` when
/// the region was never written or is malformed.
pub fn volume_header(head: &[u8], volume_out: u64) -> Result<Vec<(u64, [u8; 32])>, bool> {
    if head.len() < VOLUME_HEAD || &head[..8] != VOLUME_MAGIC {
        return Err(false);
    }
    if u32_at(head, 12) & 1 != 0 {
        return Err(true);
    }
    let n = u32_at(head, 8) as usize;
    if n > MAX_VOLUMES {
        return Err(false);
    }
    let archives: Vec<(u64, [u8; 32])> = (0..n)
        .map(|i| {
            let mut d = [0u8; 32];
            d.copy_from_slice(&head[VOLUME_DIGESTS + 32 * i..VOLUME_DIGESTS + 32 * (i + 1)]);
            (u64_at(head, 16 + 8 * i), d)
        })
        .collect();
    let room = volume_out.saturating_sub(VOLUME_HEAD as u64);
    let total = archives.iter().try_fold(0u64, |a, &(l, _)| a.checked_add(l));
    if total.is_none_or(|t| t > room) {
        return Err(false);
    }
    Ok(archives)
}

/// Where the log of a disk of `disk_size` bytes starts.
pub fn log_offset(disk_size: u64) -> u64 {
    disk_size.saturating_sub((SECTOR + LOG_SIZE) as u64)
}

/// The log region for `output` (its last [`LOG_MAX`] bytes): the header
/// and the bytes, to be written at [`log_offset`].
pub fn encode_log(output: &[u8]) -> alloc::vec::Vec<u8> {
    let cut = output.len() > LOG_MAX;
    let kept = &output[output.len().saturating_sub(LOG_MAX)..];
    let mut out = alloc::vec::Vec::with_capacity(LOG_HEAD + kept.len());
    out.extend_from_slice(LOG_MAGIC);
    out.extend_from_slice(&(kept.len() as u32).to_le_bytes());
    out.extend_from_slice(&(cut as u32).to_le_bytes());
    out.extend_from_slice(kept);
    out
}

/// The log region's header alone, for a log of `len` bytes written so
/// far (the agent writes it again after each piece while the container
/// runs, so that containersd can show the output live).
pub fn log_head(len: usize, cut: bool) -> [u8; LOG_HEAD] {
    let mut h = [0u8; LOG_HEAD];
    h[..8].copy_from_slice(LOG_MAGIC);
    h[8..12].copy_from_slice(&(len.min(LOG_MAX) as u32).to_le_bytes());
    h[12..16].copy_from_slice(&(cut as u32).to_le_bytes());
    h
}

/// The length of the log and whether its start was cut off, from the
/// first [`LOG_HEAD`] bytes of the region; the bytes follow them.
pub fn log_header(head: &[u8]) -> Option<(usize, bool)> {
    if head.len() < LOG_HEAD || &head[..8] != LOG_MAGIC {
        return None;
    }
    let len = u32_at(head, 8) as usize;
    (len <= LOG_MAX).then_some((len, u32_at(head, 12) & 1 != 0))
}

/// Where the log's bytes start, after its header.
pub const LOG_DATA: u64 = LOG_HEAD as u64;

/// Where the result sector of a disk of `disk_size` bytes starts.
pub fn result_offset(disk_size: u64) -> u64 {
    disk_size.saturating_sub(SECTOR as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn live_log_head() {
        assert_eq!(log_header(&log_head(5, false)), Some((5, false)));
        assert_eq!(log_header(&log_head(LOG_MAX + 9, true)), Some((LOG_MAX, true)));
        assert_eq!(&encode_log(b"abc")[..LOG_HEAD], &log_head(3, false));
        assert_eq!(log_header(&[0u8; LOG_HEAD]), None);
    }

    fn spec() -> Spec {
        Spec {
            hostname: "c1".into(),
            user: "1000:1000".into(),
            workdir: "/app".into(),
            args: vec!["/app/hello".into(), "a b".into(), "".into()],
            env: vec!["PATH=/bin".into(), "X=y=z".into()],
            volumes: vec!["/data".into()],
            volume_out: 4096,
        }
    }

    #[test]
    fn round_trip() {
        let s = spec();
        let layers = [(10, Compression::Gzip), (3, Compression::None)];
        let mut disk = layout(&s, &layers).unwrap();
        disk.extend_from_slice(&[7; 13]);
        let pad = padding(disk.len() as u64);
        disk.extend(core::iter::repeat_n(0, pad));
        assert_eq!(disk.len() % SECTOR, 0);
        let l = log_offset(disk.len() as u64) as usize;
        assert_eq!(log_header(&disk[l..]), None);
        let log = encode_log(b"hello\n");
        disk[l..l + log.len()].copy_from_slice(&log);
        assert_eq!(log_header(&disk[l..]), Some((6, false)));
        assert_eq!(&disk[l + LOG_DATA as usize..l + LOG_DATA as usize + 6], b"hello\n");
        let big = alloc::vec![b'x'; LOG_MAX + 10];
        let log = encode_log(&big);
        assert_eq!(log.len(), LOG_SIZE);
        assert_eq!(log_header(&log), Some((LOG_MAX, true)));
        let h = Header::parse(&disk[..Header::size(&disk).unwrap()], disk.len() as u64).unwrap();
        assert_eq!(h.layers.len(), 2);
        assert_eq!(h.layers[0].compression, Compression::Gzip);
        assert_eq!(h.layers[1].offset, h.layers[0].offset + 10);
        let at = h.spec_offset as usize;
        let got = Spec::parse(&disk[at..at + h.spec_length as usize]).unwrap();
        assert_eq!(got, s);
        let r = result_offset(disk.len() as u64) as usize;
        assert!(r >= h.layers[1].offset as usize + 3);
        assert_eq!(Outcome::parse(&disk[r..]), None);
        for o in
            [Outcome::Exited(7), Outcome::Exited(137), Outcome::NotPrepared, Outcome::NotStarted(2)]
        {
            disk[r..].copy_from_slice(&o.encode());
            assert_eq!(Outcome::parse(&disk[r..]), Some(o));
        }
    }

    #[test]
    fn refuses_bad_input() {
        let mut s = spec();
        s.args.push("two\nlines".into());
        assert_eq!(s.encode(), Err(Error::BadValue));
        let mut disk = layout(&spec(), &[(100, Compression::None)]).unwrap();
        // The layer runs past the end of the disk, then into the result.
        assert_eq!(Header::parse(&disk, disk.len() as u64), Err(Error::Malformed));
        let end = disk.len() + 100;
        disk.resize(end, 0);
        let tail = (SECTOR + LOG_SIZE) as u64;
        assert!(Header::parse(&disk, end as u64 + tail).is_ok());
        assert_eq!(Header::parse(&disk, end as u64 + tail - 1), Err(Error::Malformed));
        disk.truncate(end - 100);
        assert_eq!(
            Header::size(b"FODDICT2\x01\0\0\0\0\0\0\0................"),
            Err(Error::NotAJob)
        );
        let mut many = disk.clone();
        many[12..16].copy_from_slice(&1000u32.to_le_bytes());
        assert_eq!(Header::size(&many), Err(Error::Malformed));
        let mut odd = disk.clone();
        odd[HEADER + 16] = 2;
        assert_eq!(Header::parse(&odd, 1 << 20), Err(Error::Malformed));
        assert_eq!(Spec::parse(b"no equals sign"), Err(Error::Malformed));
    }

    #[test]
    fn volumes() {
        let s = spec();
        assert_eq!(Spec::parse(s.encode().unwrap().as_bytes()).unwrap(), s);
        let mut odd = spec();
        odd.volume_out = 100;
        assert_eq!(odd.encode(), Err(Error::Malformed));
        assert_eq!(Spec::parse(b"volume_out=256\n"), Err(Error::Malformed));
        let disk = 1 << 22;
        let at = volume_offset(disk, 4096);
        assert_eq!(at + 4096, log_offset(disk));
        assert_eq!(padding_with_volumes(0, 4096), LOG_SIZE + SECTOR + 4096);
        let h = volume_head(&[(100, [1; 32]), (200, [2; 32])], false);
        assert_eq!(volume_header(&h, 4096), Ok(vec![(100, [1; 32]), (200, [2; 32])]));
        assert_eq!(volume_header(&h, 512 + 299), Err(false));
        assert_eq!(volume_header(&volume_head(&[], true), 4096), Err(true));
        assert_eq!(volume_header(&[0u8; 512], 4096), Err(false));
    }
}
