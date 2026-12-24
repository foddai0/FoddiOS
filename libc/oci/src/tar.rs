//! Reading tar archives, the format of layers: POSIX ustar headers, pax
//! extended headers (POSIX.1-2001: `path`, `linkpath`, `size`, `uid`,
//! `gid`, `mtime`) and the GNU long-name records (`L` and `K`). Numbers
//! may be octal or GNU base-256.
//!
//! [`Writer`] makes archives of the same format (ustar, with a pax header
//! for what ustar cannot hold): containers' volumes (ADR-0056).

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

/// Makes a tar archive in memory: ustar headers, with a pax extended
/// header before an entry whose name, link or numbers do not fit, and the
/// two zero blocks at the end ([`Writer::finish`]).
pub struct Writer {
    out: Vec<u8>,
}

impl Default for Writer {
    fn default() -> Writer {
        Writer::new()
    }
}

/// Puts `n` in octal into `field`, NUL-terminated; false if it does not fit.
fn put_octal(field: &mut [u8], n: u64) -> bool {
    let digits = field.len() - 1;
    if digits < 22 && n >> (3 * digits) != 0 {
        return false;
    }
    for (i, b) in field[..digits].iter_mut().enumerate() {
        *b = b'0' + ((n >> (3 * (digits - 1 - i))) & 7) as u8;
    }
    field[digits] = 0;
    true
}

/// One pax record, `"<len> key=value\n"`, whose length counts itself.
fn pax_record(out: &mut Vec<u8>, key: &str, value: &[u8]) {
    let body = key.len() + value.len() + 3;
    let mut len = body + 1;
    loop {
        let digits = decimal_len(len);
        if body + digits == len {
            break;
        }
        len = body + digits;
    }
    out.extend_from_slice(alloc::format!("{len} {key}=").as_bytes());
    out.extend_from_slice(value);
    out.push(b'\n');
}

fn decimal_len(mut n: usize) -> usize {
    let mut d = 1;
    while n >= 10 {
        n /= 10;
        d += 1;
    }
    d
}

impl Writer {
    pub fn new() -> Writer {
        Writer { out: Vec::new() }
    }

    /// Bytes written so far.
    pub fn len(&self) -> usize {
        self.out.len()
    }

    pub fn is_empty(&self) -> bool {
        self.out.is_empty()
    }

    #[allow(clippy::too_many_arguments)]
    fn header(
        &mut self,
        name: &[u8],
        kind: u8,
        mode: u32,
        uid: u64,
        gid: u64,
        size: u64,
        mtime: u64,
        link: &[u8],
    ) -> bool {
        let mut h = [0u8; BLOCK];
        let mut fits = name.len() <= 100 && link.len() <= 100;
        h[..name.len().min(100)].copy_from_slice(&name[..name.len().min(100)]);
        fits &= put_octal(&mut h[100..108], u64::from(mode & 0o7777));
        fits &= put_octal(&mut h[108..116], uid);
        fits &= put_octal(&mut h[116..124], gid);
        fits &= put_octal(&mut h[124..136], size);
        fits &= put_octal(&mut h[136..148], mtime);
        h[156] = kind;
        h[157..157 + link.len().min(100)].copy_from_slice(&link[..link.len().min(100)]);
        h[257..263].copy_from_slice(b"ustar\0");
        h[263..265].copy_from_slice(b"00");
        h[148..156].fill(b' ');
        let sum: u32 = h.iter().map(|&b| u32::from(b)).sum();
        put_octal(&mut h[148..155], u64::from(sum));
        h[155] = b' ';
        self.out.extend_from_slice(&h);
        fits
    }

    fn pad(&mut self) {
        let rest = self.out.len() % BLOCK;
        if rest != 0 {
            self.out.resize(self.out.len() + BLOCK - rest, 0);
        }
    }

    /// Adds one entry. `path` is relative, without a leading `/`; folders
    /// may end with `/`. `data` is a regular file's contents (empty for
    /// other kinds); `link` a link's target.
    #[allow(clippy::too_many_arguments)]
    pub fn add(
        &mut self,
        path: &str,
        kind: Kind,
        mode: u32,
        uid: u64,
        gid: u64,
        mtime: u64,
        link: &str,
        data: &[u8],
    ) {
        let flag = match kind {
            Kind::File => b'0',
            Kind::HardLink => b'1',
            Kind::SymLink => b'2',
            Kind::CharDevice => b'3',
            Kind::BlockDevice => b'4',
            Kind::Directory => b'5',
            Kind::Fifo => b'6',
            Kind::Other(f) => f,
        };
        let size = if kind == Kind::File { data.len() as u64 } else { 0 };
        // Try the plain header first; when something does not fit, a pax
        // header carries every value and the ustar one keeps what fits.
        let start = self.out.len();
        if self.header(path.as_bytes(), flag, mode, uid, gid, size, mtime, link.as_bytes()) {
            self.out.extend_from_slice(data);
            return self.pad();
        }
        self.out.truncate(start);
        let mut records = Vec::new();
        pax_record(&mut records, "path", path.as_bytes());
        if !link.is_empty() {
            pax_record(&mut records, "linkpath", link.as_bytes());
        }
        for (key, n) in [("size", size), ("uid", uid), ("gid", gid), ("mtime", mtime)] {
            pax_record(&mut records, key, alloc::format!("{n}").as_bytes());
        }
        let short = |n: u64| n.min(0o7777777);
        self.header(b"././@PaxHeader", b'x', 0o644, 0, 0, records.len() as u64, short(mtime), b"");
        self.out.extend_from_slice(&records);
        self.pad();
        let cut = |s: &str| {
            let mut end = s.len().min(100);
            while !s.is_char_boundary(end) {
                end -= 1;
            }
            s.as_bytes()[..end].to_vec()
        };
        // The values in the ustar header are ignored by readers that know
        // pax; they are kept in range so its checksum is valid.
        let size_field = if size <= 0o77777777777 { size } else { 0 };
        self.header(
            &cut(path),
            flag,
            mode,
            short(uid),
            short(gid),
            size_field,
            mtime.min(0o77777777777),
            &cut(link),
        );
        self.out.extend_from_slice(data);
        self.pad();
    }

    /// The archive, with its two zero blocks.
    pub fn finish(mut self) -> Vec<u8> {
        self.out.resize(self.out.len() + 2 * BLOCK, 0);
        self.out
    }
}
