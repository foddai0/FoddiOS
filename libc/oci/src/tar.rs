//! Reading tar archives, the format of layers: POSIX ustar headers, pax
//! extended headers (POSIX.1-2001: `path`, `linkpath`, `size`, `uid`,
//! `gid`, `mtime`) and the GNU long-name records (`L` and `K`). Numbers
//! may be octal or GNU base-256.

use alloc::string::String;
use alloc::vec::Vec;

use crate::Error;

const BLOCK: usize = 512;
/// Largest pax header or GNU long name accepted.
const MAX_META: u64 = 64 * 1024;

/// The kind of an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    HardLink,
    SymLink,
    CharDevice,
    BlockDevice,
    Directory,
    Fifo,
    /// Any other type flag; layer application skips these.
    Other(u8),
}

/// One member of an archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry<'a> {
    /// The name as stored (not cleaned; see `layer::clean`).
    pub path: String,
    pub kind: Kind,
    pub mode: u32,
    pub uid: u64,
    pub gid: u64,
    pub mtime: u64,
    /// Target of a link.
    pub link: String,
    pub dev_major: u32,
    pub dev_minor: u32,
    /// Contents of a regular file (empty for other kinds).
    pub data: &'a [u8],
}

/// Walks the entries of an archive held in memory.
pub struct Archive<'a> {
    data: &'a [u8],
    pos: usize,
    done: bool,
}

/// What pax and GNU records set for the next entry.
#[derive(Default)]
struct Pending {
    path: Option<String>,
    link: Option<String>,
    size: Option<u64>,
    uid: Option<u64>,
    gid: Option<u64>,
    mtime: Option<u64>,
}

fn number(field: &[u8]) -> Result<u64, Error> {
    if let Some(&first) = field.first()
        && first & 0x80 != 0
    {
        // GNU base-256: the rest of the field, big-endian; negative
        // numbers are refused.
        if first & 0x40 != 0 {
            return Err(Error::BadArchive);
        }
        let mut n: u64 = u64::from(first & 0x3f);
        for &b in &field[1..] {
            n = n.checked_mul(256).ok_or(Error::BadArchive)? | u64::from(b);
        }
        return Ok(n);
    }
    let mut n: u64 = 0;
    let mut seen = false;
    for &b in field {
        match b {
            b'0'..=b'7' => {
                n = n.checked_mul(8).ok_or(Error::BadArchive)? + u64::from(b - b'0');
                seen = true;
            }
            b' ' if !seen => {}
            b' ' | 0 => break,
            _ => return Err(Error::BadArchive),
        }
    }
    Ok(n)
}

fn text(field: &[u8]) -> Result<String, Error> {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    String::from_utf8(field[..end].to_vec()).map_err(|_| Error::BadArchive)
}

fn checksum_ok(h: &[u8]) -> bool {
    let Ok(stored) = number(&h[148..156]) else { return false };
    let mut unsigned: u64 = 0;
    let mut signed: i64 = 0;
    for (i, &b) in h.iter().enumerate() {
        let b = if (148..156).contains(&i) { b' ' } else { b };
        unsigned += u64::from(b);
        signed += i64::from(b as i8);
    }
    stored == unsigned || i64::try_from(stored).is_ok_and(|s| s == signed)
}

/// Parses the records of a pax extended header into `p`.
fn pax(mut data: &[u8], p: &mut Pending) -> Result<(), Error> {
    while !data.is_empty() {
        let space = data.iter().position(|&b| b == b' ').ok_or(Error::BadArchive)?;
        let len = core::str::from_utf8(&data[..space])
            .ok()
            .and_then(|s| s.parse::<usize>().ok())
            .ok_or(Error::BadArchive)?;
        if len <= space + 1 || len > data.len() || data[len - 1] != b'\n' {
            return Err(Error::BadArchive);
        }
        let record = &data[space + 1..len - 1];
        let eq = record.iter().position(|&b| b == b'=').ok_or(Error::BadArchive)?;
        let (key, value) = (&record[..eq], &record[eq + 1..]);
        let as_text = || String::from_utf8(value.to_vec()).map_err(|_| Error::BadArchive);
        let as_number = || -> Result<u64, Error> {
            // mtime may have a fraction; the integer part is kept.
            let int = value.split(|&b| b == b'.').next().unwrap_or(b"");
            crate::text::number(Some(int)).ok_or(Error::BadArchive)
        };
        match key {
            b"path" => p.path = Some(as_text()?),
            b"linkpath" => p.link = Some(as_text()?),
            b"size" => p.size = Some(as_number()?),
            b"uid" => p.uid = Some(as_number()?),
            b"gid" => p.gid = Some(as_number()?),
            b"mtime" => p.mtime = Some(as_number()?),
            _ => {}
        }
        data = &data[len..];
    }
    Ok(())
}

impl<'a> Archive<'a> {
    pub fn new(data: &'a [u8]) -> Archive<'a> {
        Archive { data, pos: 0, done: false }
    }

    /// The body of a member of `size` bytes starting at `self.pos`; moves
    /// past it and its padding.
    fn body(&mut self, size: u64) -> Result<&'a [u8], Error> {
        let size = usize::try_from(size).map_err(|_| Error::BadArchive)?;
        let end = self.pos.checked_add(size).ok_or(Error::BadArchive)?;
        let body = self.data.get(self.pos..end).ok_or(Error::BadArchive)?;
        self.pos = end.div_ceil(BLOCK).saturating_mul(BLOCK).min(self.data.len());
        Ok(body)
    }

    fn read(&mut self) -> Result<Option<Entry<'a>>, Error> {
        let mut p = Pending::default();
        loop {
            let Some(h) = self.data.get(self.pos..self.pos + BLOCK) else {
                // No end-of-archive blocks: accepted when the archive
                // ends exactly at a member boundary.
                if self.pos == self.data.len() && p.path.is_none() && p.size.is_none() {
                    return Ok(None);
                }
                return Err(Error::BadArchive);
            };
            if h.iter().all(|&b| b == 0) {
                return Ok(None);
            }
            if !checksum_ok(h) {
                return Err(Error::BadArchive);
            }
            self.pos += BLOCK;
            let flag = h[156];
            let size = number(&h[124..136])?;
            match flag {
                b'x' | b'g' | b'L' | b'K' => {
                    if size > MAX_META {
                        return Err(Error::TooLarge);
                    }
                    let body = self.body(size)?;
                    match flag {
                        b'x' => pax(body, &mut p)?,
                        b'L' => p.path = Some(text(body)?),
                        b'K' => p.link = Some(text(body)?),
                        // Global pax headers carry nothing we use.
                        _ => {}
                    }
                    continue;
                }
                _ => {}
            }
            let ustar = &h[257..263] == b"ustar\0";
            let mut path = text(&h[0..100])?;
            if ustar && h[345] != 0 {
                let prefix = text(&h[345..500])?;
                path = alloc::format!("{prefix}/{path}");
            }
            let kind = match flag {
                b'0' | 0 | b'7' => Kind::File,
                b'1' => Kind::HardLink,
                b'2' => Kind::SymLink,
                b'3' => Kind::CharDevice,
                b'4' => Kind::BlockDevice,
                b'5' => Kind::Directory,
                b'6' => Kind::Fifo,
                // GNU sparse files would need their map; refused.
                b'S' => return Err(Error::BadArchive),
                other => Kind::Other(other),
            };
            let size = p.size.unwrap_or(size);
            // Only regular files (and unknown kinds, per POSIX) have a body.
            let has_body = matches!(kind, Kind::File | Kind::Other(_));
            let data = self.body(if has_body { size } else { 0 })?;
            let dev = |r: core::ops::Range<usize>| -> Result<u32, Error> {
                u32::try_from(number(&h[r])?).map_err(|_| Error::BadArchive)
            };
            return Ok(Some(Entry {
                path: p.path.take().unwrap_or(path),
                kind,
                mode: (number(&h[100..108])? & 0o7777) as u32,
                uid: p.uid.unwrap_or(number(&h[108..116])?),
                gid: p.gid.unwrap_or(number(&h[116..124])?),
                mtime: p.mtime.unwrap_or(number(&h[136..148])?),
                link: match p.link.take() {
                    Some(l) => l,
                    None => text(&h[157..257])?,
                },
                dev_major: if ustar { dev(329..337)? } else { 0 },
                dev_minor: if ustar { dev(337..345)? } else { 0 },
                data,
            }));
        }
    }
}

impl<'a> Iterator for Archive<'a> {
    type Item = Result<Entry<'a>, Error>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        let r = self.read().transpose();
        if !matches!(r, Some(Ok(_))) {
            self.done = true;
        }
        r
    }
}

/// All entries, or the first error.
pub fn entries(data: &[u8]) -> Result<Vec<Entry<'_>>, Error> {
    Archive::new(data).collect()
}
