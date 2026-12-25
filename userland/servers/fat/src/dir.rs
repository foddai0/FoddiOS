//! Directories, names and the file operations built on them.
//!
//! A directory is a chain of clusters holding 32-byte entries. A file
//! with a name that does not fit the 8.3 form gets a run of long-name
//! (VFAT) entries just before its short entry; the short entry then holds
//! a generated alias such as `ALONGF~1.TXT`.

use crate::cluster_buf;
use crate::volume::{Volume, le16, le32};
use libfoddi::fs::SECTOR;
use libfoddi::syscall::{
    self, EACCES, EEXIST, EINVAL, EIO, EISDIR, ENAMETOOLONG, ENOENT, ENOSPC, ENOTDIR, ENOTEMPTY,
};

pub const ATTR_DIRECTORY: u8 = 0x10;
const ATTR_ARCHIVE: u8 = 0x20;
const ATTR_VOLUME_ID: u8 = 0x08;
const ATTR_LONG_NAME: u8 = 0x0f;
/// Name bytes 12 flags (Windows NT): base or extension shown in lower case.
const LOWER_BASE: u8 = 0x08;
const LOWER_EXT: u8 = 0x10;
/// FoddiOS's own flag in the same byte: the contents are encrypted
/// (ADR-0112). Windows leaves this bit alone; it uses the two lowest for
/// encryption of its own.
pub const ENCRYPTED: u8 = 0x40;
/// Where the 13 UTF-16 characters of a long-name entry are stored.
const LFN_OFFSETS: [usize; 13] = [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];
/// A directory holds at most this many entries (FAT specification).
const MAX_DIR_ENTRIES: u64 = 65_536;

/// The position of one 32-byte entry: cluster and index in the cluster.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Slot {
    pub cluster: u32,
    pub index: u32,
}

/// A file or directory.
#[derive(Clone, Copy)]
pub struct Node {
    /// First cluster (0 for an empty file).
    pub cluster: u32,
    pub size: u32,
    pub is_dir: bool,
    /// Its short entry; `None` for the root directory.
    pub entry: Option<Slot>,
    /// Last modification: FAT date in the high 16 bits, time in the low.
    pub modified: u32,
    /// Its contents are encrypted.
    pub encrypted: bool,
}

impl libfoddi::openfiles::OpenNode for Node {
    type Key = Slot;
    fn key(&self) -> Option<Slot> {
        self.entry
    }
}

/// A directory entry with its display name and position.
pub struct Found {
    pub node: Node,
    pub name: [u8; 255],
    pub name_len: usize,
    /// First entry of the run (the first long-name piece, or the short one).
    pub first: Slot,
    /// Number of entries in the run.
    pub slots: u32,
    /// The short entry as stored.
    pub raw: [u8; 32],
}

impl Found {
    pub fn name(&self) -> &[u8] {
        &self.name[..self.name_len]
    }
}

/// Appends a code point as UTF-8.
fn push_utf8(out: &mut [u8; 255], len: &mut usize, c: u32) {
    let ch = char::from_u32(c).unwrap_or('?');
    let mut tmp = [0u8; 4];
    let s = ch.encode_utf8(&mut tmp);
    if *len + s.len() <= out.len() {
        out[*len..*len + s.len()].copy_from_slice(s.as_bytes());
        *len += s.len();
    }
}

/// Builds the display name of a short (8.3) entry.
fn short_name(e: &[u8], out: &mut [u8; 255]) -> usize {
    let lower_base = e[12] & LOWER_BASE != 0;
    let lower_ext = e[12] & LOWER_EXT != 0;
    let mut len = 0;
    for (i, &c) in e[0..8].iter().enumerate() {
        if c == b' ' {
            break;
        }
        let c = if i == 0 && c == 0x05 { 0xe5 } else { c };
        out[len] = if lower_base { c.to_ascii_lowercase() } else { c };
        len += 1;
    }
    if e[8] != b' ' {
        out[len] = b'.';
        len += 1;
        for &c in e[8..11].iter().take_while(|&&c| c != b' ') {
            out[len] = if lower_ext { c.to_ascii_lowercase() } else { c };
            len += 1;
        }
    }
    len
}

/// Checksum of a short name, stored in its long-name entries.
fn checksum(raw: &[u8]) -> u8 {
    raw[..11].iter().fold(0u8, |sum, &b| ((sum & 1) << 7).wrapping_add(sum >> 1).wrapping_add(b))
}

/// The entry after `s` in its directory, or `None` at the end of the chain.
pub fn next_slot(vol: &mut Volume, s: Slot) -> Result<Option<Slot>, i64> {
    let per = (vol.cluster_bytes() / 32) as u32;
    if s.index + 1 < per {
        return Ok(Some(Slot { cluster: s.cluster, index: s.index + 1 }));
    }
    Ok(vol.next(s.cluster)?.map(|c| Slot { cluster: c, index: 0 }))
}

/// Changes one entry on the disk (read, modify, write its sector).
fn edit_slot(vol: &mut Volume, s: Slot, f: impl FnOnce(&mut [u8])) -> Result<(), i64> {
    let byte = s.index as usize * 32;
    let sector = vol.cluster_sector(s.cluster) + (byte / SECTOR) as u64;
    let at = byte % SECTOR;
    let mut data = [0u8; SECTOR];
    vol.read_sector(sector, &mut data)?;
    f(&mut data[at..at + 32]);
    vol.write_sector(sector, &data)
}

/// What a short entry says.
fn node(e: &[u8], slot: Slot) -> Node {
    let is_dir = e[11] & ATTR_DIRECTORY != 0;
    Node {
        cluster: le16(e, 20) << 16 | le16(e, 26),
        size: le32(e, 28),
        is_dir,
        entry: Some(slot),
        modified: le16(e, 24) << 16 | le16(e, 22),
        encrypted: !is_dir && e[12] & ENCRYPTED != 0,
    }
}

/// The file or directory whose short entry is at `slot`, if one still is.
pub fn node_at(vol: &mut Volume, slot: Slot) -> Result<Option<Node>, i64> {
    let byte = slot.index as usize * 32;
    let mut data = [0u8; SECTOR];
    vol.read_sector(vol.cluster_sector(slot.cluster) + (byte / SECTOR) as u64, &mut data)?;
    let e = &data[byte % SECTOR..][..32];
    let used = !matches!(e[0], 0x00 | 0xe5 | b'.') && e[11] & ATTR_VOLUME_ID == 0;
    Ok(used.then(|| node(e, slot)))
}

/// Calls `visit` for each entry of the directory starting at `first` until
/// it returns true. Returns the entry it stopped at.
pub fn scan_dir(
    vol: &mut Volume,
    first: u32,
    mut visit: impl FnMut(&Found) -> bool,
) -> Result<Option<Found>, i64> {
    let mut cluster = Some(first);
    let mut lfn = [0u16; 260];
    let mut lfn_len = 0usize;
    let mut lfn_start = Slot { cluster: 0, index: 0 };
    let mut lfn_slots = 0u32;
    let mut lfn_sum = 0u8;
    let mut guard = 0u32;
    while let Some(c) = cluster {
        guard += 1;
        if guard > vol.cluster_count {
            return Err(EIO); // a loop in the chain
        }
        let buf = cluster_buf();
        vol.read_cluster(c, buf)?;
        for (i, e) in buf[..vol.cluster_bytes()].chunks_exact(32).enumerate() {
            let slot = Slot { cluster: c, index: i as u32 };
            match e[0] {
                0x00 => return Ok(None),
                0xe5 => {
                    lfn_len = 0;
                    continue;
                }
                _ => {}
            }
            let attr = e[11];
            if attr & ATTR_LONG_NAME == ATTR_LONG_NAME {
                // Long-name pieces come last-first; piece n holds chars 13(n-1)..
                let seq = (e[0] & 0x1f) as usize;
                if seq == 0 || seq > 20 {
                    lfn_len = 0;
                    continue;
                }
                if e[0] & 0x40 != 0 {
                    lfn_len = seq * 13;
                    lfn_start = slot;
                    lfn_slots = 0;
                    lfn_sum = e[13];
                } else if lfn_len == 0 {
                    continue; // an orphan piece
                }
                lfn_slots += 1;
                let at = (seq - 1) * 13;
                for (k, &o) in LFN_OFFSETS.iter().enumerate() {
                    lfn[at + k] = u16::from_le_bytes([e[o], e[o + 1]]);
                }
                continue;
            }
            if attr & ATTR_VOLUME_ID != 0 || e[0] == b'.' {
                lfn_len = 0;
                continue;
            }
            let mut found = Found {
                node: node(e, slot),
                name: [0; 255],
                name_len: 0,
                first: slot,
                slots: 1,
                raw: [0; 32],
            };
            found.raw.copy_from_slice(e);
            if lfn_len > 0 && lfn_sum == checksum(e) {
                let mut len = 0;
                for &u in lfn[..lfn_len].iter().take_while(|&&u| u != 0 && u != 0xffff) {
                    push_utf8(&mut found.name, &mut len, u as u32);
                }
                found.name_len = len;
                found.first = lfn_start;
                found.slots = lfn_slots + 1;
            } else {
                found.name_len = short_name(e, &mut found.name);
            }
            lfn_len = 0;
            if visit(&found) {
                return Ok(Some(found));
            }
        }
        cluster = vol.next(c)?;
    }
    Ok(None)
}

/// The root directory as a node.
pub fn root(vol: &Volume) -> Node {
    Node {
        cluster: vol.root_cluster,
        size: 0,
        is_dir: true,
        entry: None,
        modified: 0,
        encrypted: false,
    }
}

/// Finds `name` (ignoring ASCII case) in the directory at `dir`.
fn find(vol: &mut Volume, dir: u32, name: &[u8]) -> Result<Option<Found>, i64> {
    scan_dir(vol, dir, |f| f.name().eq_ignore_ascii_case(name))
}

/// Resolves a path; `None` means the root directory.
pub fn resolve(vol: &mut Volume, path: &[u8]) -> Result<Option<Found>, i64> {
    let mut found: Option<Found> = None;
    let mut dir = root(vol);
    for part in path.split(|&c| c == b'/').filter(|p| !p.is_empty()) {
        if !dir.is_dir {
            return Err(ENOTDIR);
        }
        let f = find(vol, dir.cluster, part)?.ok_or(ENOENT)?;
        dir = f.node;
        found = Some(f);
    }
    Ok(found)
}

/// Resolves a path to a node.
pub fn lookup(vol: &mut Volume, path: &[u8]) -> Result<Node, i64> {
    Ok(match resolve(vol, path)? {
        Some(f) => f.node,
        None => root(vol),
    })
}

/// Splits a path into its parent directory and last component.
fn split(path: &[u8]) -> (&[u8], &[u8]) {
    let mut end = path.len();
    while end > 0 && path[end - 1] == b'/' {
        end -= 1;
    }
    let path = &path[..end];
    match path.iter().rposition(|&c| c == b'/') {
        Some(i) => (&path[..i], &path[i + 1..]),
        None => (&[], path),
    }
}

/// Checks a new file name and returns it as text.
fn valid_name(name: &[u8]) -> Result<&str, i64> {
    let name = core::str::from_utf8(name).map_err(|_| EINVAL)?;
    if name.is_empty() || name == "." || name == ".." {
        return Err(EINVAL);
    }
    if name.chars().any(|c| (c as u32) < 0x20 || "\\/:*?\"<>|".contains(c)) {
        return Err(EINVAL);
    }
    if name.ends_with('.') || name.ends_with(' ') || name.starts_with(' ') {
        return Err(EINVAL);
    }
    if name.encode_utf16().count() > 255 {
        return Err(ENAMETOOLONG);
    }
    Ok(name)
}

/// Characters allowed in a short name besides letters and digits.
fn short_char(c: u8) -> bool {
    c.is_ascii_alphanumeric() || b"!#$%&'()-@^_`{}~".contains(&c)
}

/// The 8.3 form of `name` and its case flags, if the name fits it exactly
/// (each part all in upper or all in lower case).
fn short_form(name: &str) -> Option<([u8; 11], u8)> {
    let b = name.as_bytes();
    let (base, ext) = match b.iter().position(|&c| c == b'.') {
        Some(i) => (&b[..i], &b[i + 1..]),
        None => (b, &b[..0]),
    };
    if base.is_empty() || base.len() > 8 || ext.len() > 3 || ext.contains(&b'.') {
        return None;
    }
    if !base.iter().chain(ext).all(|&c| short_char(c)) {
        return None;
    }
    let mut flags = 0;
    for (part, flag) in [(base, LOWER_BASE), (ext, LOWER_EXT)] {
        let lower = part.iter().any(u8::is_ascii_lowercase);
        let upper = part.iter().any(u8::is_ascii_uppercase);
        if lower && upper {
            return None;
        }
        if lower {
            flags |= flag;
        }
    }
    let mut raw = [b' '; 11];
    for (i, &c) in base.iter().enumerate() {
        raw[i] = c.to_ascii_uppercase();
    }
    for (i, &c) in ext.iter().enumerate() {
        raw[8 + i] = c.to_ascii_uppercase();
    }
    if raw[0] == 0xe5 {
        raw[0] = 0x05;
    }
    Some((raw, flags))
}

/// True if a short entry with this raw name is in the directory.
fn short_exists(vol: &mut Volume, dir: u32, raw: &[u8; 11]) -> Result<bool, i64> {
    Ok(scan_dir(vol, dir, |f| f.raw[..11] == raw[..])?.is_some())
}

/// Maps a character of a long name to the short-name set.
fn alias_char(c: char) -> Option<u8> {
    if c == ' ' || c == '.' {
        return None;
    }
    let b = if c.is_ascii() { (c as u8).to_ascii_uppercase() } else { b'_' };
    Some(if short_char(b) { b } else { b'_' })
}

/// A unique short alias for a long name: up to six characters of the
/// name, `~N`, and the first three characters of the extension.
fn alias(vol: &mut Volume, dir: u32, name: &str) -> Result<[u8; 11], i64> {
    let (base, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i + 1..]),
        _ => (name, ""),
    };
    let mut basis = [0u8; 8];
    let mut blen = 0;
    for c in base.chars().filter_map(alias_char).take(8) {
        basis[blen] = c;
        blen += 1;
    }
    if blen == 0 {
        basis[0] = b'_';
        blen = 1;
    }
    let mut raw = [b' '; 11];
    for (i, c) in ext.chars().filter_map(alias_char).take(3).enumerate() {
        raw[8 + i] = c;
    }
    // One pass over the directory notes which of the first numbers are
    // taken, instead of one pass for each number tried: a directory with
    // many long names of the same start (an installer's files) would
    // otherwise cost a pass per earlier file at each creation.
    const NOTED: u32 = 4096;
    let mut taken = [0u64; NOTED as usize / 64];
    scan_dir(vol, dir, |f| {
        if let Some(n) = alias_number(&f.raw)
            && n < NOTED
            && alias_raw(&basis[..blen], &raw, n) == f.raw[..11]
        {
            taken[n as usize / 64] |= 1 << (n % 64);
        }
        false
    })?;
    let free = (1..NOTED).find(|&n| taken[n as usize / 64] & (1 << (n % 64)) == 0);
    for n in free.into_iter().chain(NOTED..1_000_000) {
        let candidate = alias_raw(&basis[..blen], &raw, n);
        if !short_exists(vol, dir, &candidate)? {
            return Ok(candidate);
        }
    }
    Err(EEXIST)
}

/// The short name `basis~n.ext`, with as much of `basis` as fits; the
/// extension is taken from `ext[8..11]`.
fn alias_raw(basis: &[u8], ext: &[u8; 11], n: u32) -> [u8; 11] {
    let mut digits = [0u8; 7];
    let mut d = 0;
    let mut v = n;
    while v > 0 {
        digits[d] = b'0' + (v % 10) as u8;
        v /= 10;
        d += 1;
    }
    let mut raw = *ext;
    let keep = basis.len().min(8 - 1 - d);
    raw[..8].fill(b' ');
    raw[..keep].copy_from_slice(&basis[..keep]);
    raw[keep] = b'~';
    for k in 0..d {
        raw[keep + 1 + k] = digits[d - 1 - k];
    }
    raw
}

/// The number after the `~` of a short name, if it has one.
fn alias_number(raw: &[u8]) -> Option<u32> {
    let tilde = raw[..8].iter().position(|&c| c == b'~')?;
    let mut n = 0u32;
    let mut any = false;
    for &c in raw[tilde + 1..8].iter().take_while(|&&c| c != b' ') {
        if !c.is_ascii_digit() {
            return None;
        }
        n = n * 10 + (c - b'0') as u32;
        any = true;
    }
    any.then_some(n)
}

/// Finds `count` free consecutive entries in the directory, growing it
/// by a cleared cluster when needed. Returns the first.
fn find_free(vol: &mut Volume, dir: u32, count: u32) -> Result<Slot, i64> {
    let per = (vol.cluster_bytes() / 32) as u32;
    let mut cluster = dir;
    let mut run = 0;
    let mut start = Slot { cluster: dir, index: 0 };
    let mut seen = 0u64;
    loop {
        let buf = cluster_buf();
        vol.read_cluster(cluster, buf)?;
        for i in 0..per {
            let b = buf[i as usize * 32];
            if b == 0x00 || b == 0xe5 {
                if run == 0 {
                    start = Slot { cluster, index: i };
                }
                run += 1;
                if run == count {
                    return Ok(start);
                }
            } else {
                run = 0;
            }
        }
        seen += per as u64;
        if seen >= MAX_DIR_ENTRIES {
            return Err(ENOSPC);
        }
        cluster = match vol.next(cluster)? {
            Some(n) => n,
            None => vol.alloc_zeroed(Some(cluster))?,
        };
    }
}

/// Writes a new run of entries for `name` in the directory at `dir`.
/// `entry` holds the short entry's fields after the name (bytes 11..32);
/// the name and its case flags are filled in here. Returns the short
/// entry's position.
fn add_entry(vol: &mut Volume, dir: u32, name: &str, mut entry: [u8; 32]) -> Result<Slot, i64> {
    let (raw, flags, long) = match short_form(name) {
        Some((raw, flags)) if !short_exists(vol, dir, &raw)? => (raw, flags, false),
        _ => (alias(vol, dir, name)?, 0, true),
    };
    entry[..11].copy_from_slice(&raw);
    entry[12] = (entry[12] & !(LOWER_BASE | LOWER_EXT)) | flags;

    let mut units = [0u16; 255];
    let mut n = 0;
    for u in name.encode_utf16() {
        units[n] = u;
        n += 1;
    }
    let pieces = if long { n.div_ceil(13) } else { 0 };
    let sum = checksum(&raw);
    let mut slot = find_free(vol, dir, pieces as u32 + 1)?;
    for p in (1..=pieces).rev() {
        let mut e = [0u8; 32];
        e[0] = p as u8 | if p == pieces { 0x40 } else { 0 };
        e[11] = ATTR_LONG_NAME;
        e[13] = sum;
        for (k, &o) in LFN_OFFSETS.iter().enumerate() {
            let i = (p - 1) * 13 + k;
            let u = match i.cmp(&n) {
                core::cmp::Ordering::Less => units[i],
                core::cmp::Ordering::Equal => 0,
                core::cmp::Ordering::Greater => 0xffff,
            };
            e[o..o + 2].copy_from_slice(&u.to_le_bytes());
        }
        edit_slot(vol, slot, |d| d.copy_from_slice(&e))?;
        slot = next_slot(vol, slot)?.ok_or(EIO)?;
    }
    edit_slot(vol, slot, |d| d.copy_from_slice(&entry))?;
    Ok(slot)
}

/// Marks `count` entries starting at `first` as deleted.
fn mark_deleted(vol: &mut Volume, first: Slot, count: u32) -> Result<(), i64> {
    let mut slot = first;
    for i in 0..count {
        edit_slot(vol, slot, |d| d[0] = 0xe5)?;
        if i + 1 < count {
            slot = next_slot(vol, slot)?.ok_or(EIO)?;
        }
    }
    Ok(())
}

/// The current local time as a FAT (date, time) pair.
fn now() -> (u16, u16) {
    let t = foddi_locale::time::local(syscall::time_zone(), syscall::time_now_ms());
    let year = (t.year - 1980).clamp(0, 127) as u16;
    let date = year << 9 | (t.month as u16) << 5 | t.day as u16;
    let time = (t.hour as u16) << 11 | (t.minute as u16) << 5 | (t.second / 2) as u16;
    (date, time)
}

fn set_cluster(e: &mut [u8], cluster: u32) {
    e[20..22].copy_from_slice(&((cluster >> 16) as u16).to_le_bytes());
    e[26..28].copy_from_slice(&(cluster as u16).to_le_bytes());
}

/// Points the entry at `slot` to a new first cluster (defragmentation:
/// the file's data moved, nothing else changes).
pub fn set_first_cluster(vol: &mut Volume, slot: Slot, cluster: u32) -> Result<(), i64> {
    edit_slot(vol, slot, |e| set_cluster(e, cluster))
}

/// Points the entry at `slot` to its contents in another form: the first
/// cluster and the flag change together, in one sector write.
pub fn switch(vol: &mut Volume, slot: Slot, cluster: u32, encrypted: bool) -> Result<(), i64> {
    edit_slot(vol, slot, |e| {
        set_cluster(e, cluster);
        e[12] = (e[12] & !ENCRYPTED) | if encrypted { ENCRYPTED } else { 0 };
    })
}

/// Writes a node's first cluster, size and modification time to its entry.
fn update_entry(vol: &mut Volume, node: &Node) -> Result<(), i64> {
    let Some(slot) = node.entry else { return Ok(()) };
    edit_slot(vol, slot, |e| {
        set_cluster(e, node.cluster);
        if !node.is_dir {
            e[28..32].copy_from_slice(&node.size.to_le_bytes());
        }
        e[22..24].copy_from_slice(&(node.modified as u16).to_le_bytes());
        e[24..26].copy_from_slice(&((node.modified >> 16) as u16).to_le_bytes());
        e[18..20].copy_from_slice(&((node.modified >> 16) as u16).to_le_bytes());
    })
}

/// The directory `path` must name, as a node.
fn parent_dir(vol: &mut Volume, path: &[u8]) -> Result<Node, i64> {
    let dir = lookup(vol, path)?;
    if !dir.is_dir {
        return Err(ENOTDIR);
    }
    Ok(dir)
}

/// The value a ".." entry holds for a parent directory (0 for the root).
fn dotdot_value(vol: &Volume, parent: u32) -> u32 {
    if parent == vol.root_cluster { 0 } else { parent }
}

/// Creates a file or a directory at `path`; a file can be an encrypted one.
pub fn create(vol: &mut Volume, path: &[u8], is_dir: bool, encrypted: bool) -> Result<Node, i64> {
    let encrypted = encrypted && !is_dir;
    let (parent, name) = split(path);
    let name = valid_name(name)?;
    let dir = parent_dir(vol, parent)?;
    if find(vol, dir.cluster, name.as_bytes())?.is_some() {
        return Err(EEXIST);
    }
    let (date, time) = now();
    let mut e = [0u8; 32];
    e[11] = if is_dir { ATTR_DIRECTORY } else { ATTR_ARCHIVE };
    e[12] = if encrypted { ENCRYPTED } else { 0 };
    for at in [14, 22] {
        e[at..at + 2].copy_from_slice(&time.to_le_bytes());
    }
    for at in [16, 18, 24] {
        e[at..at + 2].copy_from_slice(&date.to_le_bytes());
    }
    let mut cluster = 0;
    if is_dir {
        cluster = vol.alloc(None)?;
        let n = vol.cluster_bytes();
        let buf = cluster_buf();
        buf[..n].fill(0);
        for (i, (dots, target)) in
            [(&b".          "[..], cluster), (b"..         ", dotdot_value(vol, dir.cluster))]
                .into_iter()
                .enumerate()
        {
            let d = &mut buf[i * 32..i * 32 + 32];
            d.copy_from_slice(&e);
            d[..11].copy_from_slice(dots);
            set_cluster(d, target);
        }
        if let Err(err) = vol.write_cluster(cluster, &buf[..n]) {
            let _ = vol.free_chain(cluster);
            return Err(err);
        }
        set_cluster(&mut e, cluster);
    }
    let slot = match add_entry(vol, dir.cluster, name, e) {
        Ok(s) => s,
        Err(err) => {
            if cluster != 0 {
                let _ = vol.free_chain(cluster);
            }
            return Err(err);
        }
    };
    Ok(Node {
        cluster,
        size: 0,
        is_dir,
        entry: Some(slot),
        modified: (date as u32) << 16 | time as u32,
        encrypted,
    })
}

/// Removes a file or an empty directory. Returns the removed entry.
pub fn remove(vol: &mut Volume, path: &[u8]) -> Result<Slot, i64> {
    let f = resolve(vol, path)?.ok_or(EINVAL)?;
    if f.node.is_dir && f.node.cluster != 0 && scan_dir(vol, f.node.cluster, |_| true)?.is_some() {
        return Err(ENOTEMPTY);
    }
    mark_deleted(vol, f.first, f.slots)?;
    if f.node.cluster != 0 {
        vol.free_chain(f.node.cluster)?;
    }
    Ok(f.node.entry.unwrap_or(f.first))
}

/// Renames or moves `old` to `new`. Returns the old entry and the node
/// at its new place.
pub fn rename(vol: &mut Volume, old: &[u8], new: &[u8]) -> Result<(Slot, Node), i64> {
    let f = resolve(vol, old)?.ok_or(EINVAL)?;
    let (parent, name) = split(new);
    let name = valid_name(name)?;
    let dir = parent_dir(vol, parent)?;
    if let Some(existing) = find(vol, dir.cluster, name.as_bytes())?
        && existing.node.entry != f.node.entry
    {
        return Err(EEXIST);
    }
    if f.node.is_dir {
        // A directory cannot move into itself or one of its subdirectories.
        let mut d = dir.cluster;
        for _ in 0..vol.cluster_count {
            if d == f.node.cluster {
                return Err(EINVAL);
            }
            if d == vol.root_cluster {
                break;
            }
            let buf = cluster_buf();
            vol.read_cluster(d, buf)?;
            let up = le16(&buf[32..], 20) << 16 | le16(&buf[32..], 26);
            d = if up == 0 { vol.root_cluster } else { up };
        }
    }
    let slot = add_entry(vol, dir.cluster, name, f.raw)?;
    mark_deleted(vol, f.first, f.slots)?;
    if f.node.is_dir && f.node.cluster != 0 {
        let target = dotdot_value(vol, dir.cluster);
        edit_slot(vol, Slot { cluster: f.node.cluster, index: 1 }, |e| set_cluster(e, target))?;
    }
    let old_slot = f.node.entry.ok_or(EIO)?;
    Ok((old_slot, Node { entry: Some(slot), ..f.node }))
}

/// Writes `data` at `offset` (at most the current size), growing the
/// file as needed. Returns the number of bytes written.
pub fn write(vol: &mut Volume, node: &mut Node, offset: u64, data: &[u8]) -> Result<usize, i64> {
    if node.is_dir {
        return Err(EISDIR);
    }
    if offset > node.size as u64 {
        return Err(EINVAL);
    }
    if offset + data.len() as u64 > u32::MAX as u64 {
        return Err(ENOSPC);
    }
    if data.is_empty() {
        return Ok(0);
    }
    if node.encrypted && vol.key.is_none() {
        return Err(EACCES);
    }
    let csize = vol.cluster_bytes();
    if node.cluster == 0 {
        node.cluster = vol.alloc(None)?;
        update_entry(vol, node)?;
    }
    // Clusters needed for the bytes still to write, from a cluster's start.
    let clusters = |bytes: usize| bytes.div_ceil(csize);
    // The cluster where the write starts. Offset is at most the size, so
    // only the last step can be past the end of the chain; the walk starts
    // from where the last request ended, so writing a large file in order
    // does not walk its chain again for every request.
    let mut index = offset / csize as u64;
    let mut c = match index {
        0 => node.cluster,
        _ => {
            let before = vol.cluster_at(node.cluster, index - 1)?.ok_or(EIO)?;
            match vol.next(before)? {
                Some(n) => n,
                None => vol.extend(before, clusters(data.len()))?,
            }
        }
    };
    let mut done = 0;
    let mut within = (offset % csize as u64) as usize;
    loop {
        let left = data.len() - done;
        // The cluster after `c`, when the run below already looked it up.
        let mut after = None;
        if within == 0 && left >= csize {
            // Whole clusters that follow each other on the disk are written
            // with one request.
            let most = (left / csize).min(vol.max_run());
            let (mut count, mut last) = (1, c);
            while clusters(left) > count {
                let next = match vol.next(last)? {
                    Some(next) => next,
                    None => vol.extend(last, clusters(left) - count)?,
                };
                if count == most || next != last + 1 {
                    after = Some(next);
                    break;
                }
                last = next;
                count += 1;
            }
            let n = count * csize;
            vol.write_run(c, &data[done..done + n], node.encrypted)?;
            done += n;
            // `c` moves on to the cluster after the run, if there is more.
            index += count as u64 - 1;
            if done == data.len() {
                c = last;
            }
        } else {
            let n = (csize - within).min(left);
            let buf = cluster_buf();
            if n < csize {
                vol.read_cluster(c, buf)?;
                if node.encrypted {
                    vol.crypt(c, &mut buf[..csize], false)?;
                }
            }
            buf[within..within + n].copy_from_slice(&data[done..done + n]);
            if node.encrypted {
                vol.crypt(c, &mut buf[..csize], true)?;
            }
            vol.write_cluster(c, &buf[..csize])?;
            done += n;
            within = 0;
        }
        if done == data.len() {
            break;
        }
        index += 1;
        c = match after {
            Some(next) => next,
            None => match vol.next(c)? {
                Some(next) => next,
                None => vol.extend(c, clusters(data.len() - done))?,
            },
        };
    }
    vol.remember_chain(node.cluster, index, c);
    node.size = node.size.max((offset + done as u64) as u32);
    let (date, time) = now();
    node.modified = (date as u32) << 16 | time as u32;
    update_entry(vol, node)?;
    Ok(done)
}

/// Shortens a file to `size` bytes (at most the current size).
pub fn truncate(vol: &mut Volume, node: &mut Node, size: u64) -> Result<(), i64> {
    if node.is_dir {
        return Err(EISDIR);
    }
    if size > node.size as u64 {
        return Err(EINVAL);
    }
    if size == node.size as u64 {
        return Ok(());
    }
    if size == 0 {
        if node.cluster != 0 {
            vol.free_chain(node.cluster)?;
        }
        node.cluster = 0;
    } else {
        let csize = vol.cluster_bytes() as u64;
        let c = vol.cluster_at(node.cluster, size.div_ceil(csize) - 1)?.ok_or(EIO)?;
        vol.cut_after(c)?;
    }
    node.size = size as u32;
    let (date, time) = now();
    node.modified = (date as u32) << 16 | time as u32;
    update_entry(vol, node)
}

/// Reads up to `out.len()` bytes of a file from `offset`.
pub fn read(vol: &mut Volume, node: Node, offset: u64, out: &mut [u8]) -> Result<usize, i64> {
    if offset >= node.size as u64 {
        return Ok(0);
    }
    let want = out.len().min((node.size as u64 - offset) as usize);
    let csize = vol.cluster_bytes() as u64;
    let mut cluster = vol.cluster_at(node.cluster, offset / csize)?;
    let mut done = 0;
    let mut skip = (offset % csize) as usize;
    let csize = csize as usize;
    while done < want {
        // Clusters that follow each other on the disk are read with one
        // request (files are mostly written in one run).
        let c = cluster.ok_or(EIO)?;
        let needed = (skip + want - done).div_ceil(csize).min(vol.max_run());
        let (mut count, mut last) = (1, c);
        let mut after = vol.next(c)?;
        while count < needed && after == Some(last + 1) {
            last += 1;
            count += 1;
            after = vol.next(last)?;
        }
        let n = (count * csize - skip).min(want - done);
        let data = if node.encrypted {
            vol.read_run_plain(c, count, skip, skip + n)?
        } else {
            &vol.read_run(c, count)?[skip..skip + n]
        };
        out[done..done + n].copy_from_slice(data);
        done += n;
        skip = 0;
        cluster = after;
    }
    Ok(done)
}
