//! A mounted volume: finding files and reading them.

use crate::cache::Cached;
use crate::index::{self, Cursor, Entry, Node};
use crate::record::{self, Attribute, Form, Record, Stream, segment, sequence};
use crate::{Boot, Device, Error, le16, le32, lznt1, runs};
use alloc::string::String;
use alloc::vec::Vec;
use core::cmp::Ordering;

/// Records of the volume's own files.
const MFT: u64 = 0;
const VOLUME: u64 = 3;
const ROOT: u64 = 5;
const BITMAP: u64 = 6;
const UPCASE: u64 = 10;
/// Records below this are the filesystem's own: never shown or opened.
const FIRST_USER: u64 = 16;

/// Largest value read into memory whole: attribute lists (Windows stops
/// at 256 KiB) and the bitmaps of directories.
const MAX_VALUE: u64 = 4 << 20;
/// Nodes between a directory's root and a name at most.
const MAX_DEPTH: usize = 32;

/// Reparse tags.
const TAG_CLOUD: u32 = 0x9000_001a;
const TAG_CLOUD_MASK: u32 = 0xffff_0fff;

/// `$VOLUME_INFORMATION` flag: Windows did not close the volume.
const DIRTY: u16 = 1;

/// An open file or directory.
pub struct File {
    /// The file's number in the MFT: the same for every open of it.
    pub number: u64,
    pub is_dir: bool,
    pub size: u64,
    /// Milliseconds since 1970.
    pub modified: i64,
    data: Data,
    /// The compression unit read last, by its first cluster.
    unit: Option<(u64, Vec<u8>)>,
}

enum Data {
    Resident(Vec<u8>),
    Clusters(Stream),
    Directory(Directory),
}

struct Directory {
    root: Vec<u8>,
    /// Bytes per index block.
    block: usize,
    blocks: Stream,
    /// The blocks in use, a bit for each.
    used: Vec<u8>,
    /// The node read last, by its number in a [`Cursor`].
    node: Option<(u64, Node)>,
}

pub struct Volume<D> {
    disk: Cached<D>,
    boot: Boot,
    mft: Stream,
    upcase: Vec<u16>,
    label: String,
    dirty: bool,
    free: Option<u64>,
}

/// Reads a small attribute's value, wherever it is.
fn value<D: Device>(disk: &mut Cached<D>, boot: &Boot, form: &Form) -> Result<Vec<u8>, Error> {
    match form {
        Form::Resident(v) => Ok(v.clone()),
        Form::Clusters(s) if s.size <= MAX_VALUE && s.unit == 0 => {
            let mut v = alloc::vec![0; s.size as usize];
            read_stream(disk, boot, s, 0, &mut v)?;
            Ok(v)
        }
        _ => Err(Error::Corrupt),
    }
}

/// Fills `out` from byte `at` of an attribute that is not compressed.
fn read_stream<D: Device>(
    disk: &mut Cached<D>,
    boot: &Boot,
    s: &Stream,
    mut at: u64,
    mut out: &mut [u8],
) -> Result<(), Error> {
    // Never written: zeros, whatever the clusters hold.
    let written = s.valid.saturating_sub(at).min(out.len() as u64) as usize;
    out[written..].fill(0);
    out = &mut out[..written];
    while !out.is_empty() {
        let run = runs::find(&s.runs, at / boot.cluster).ok_or(Error::Corrupt)?;
        let skip = at - run.vcn * boot.cluster;
        let n = (run.len * boot.cluster - skip).min(out.len() as u64) as usize;
        match run.lcn {
            Some(lcn) => disk.read(lcn * boot.cluster + skip, &mut out[..n])?,
            None => out[..n].fill(0),
        }
        at += n as u64;
        out = &mut out[n..];
    }
    Ok(())
}

/// Decompresses the unit whose first cluster is `first`.
fn read_unit<D: Device>(
    disk: &mut Cached<D>,
    boot: &Boot,
    s: &Stream,
    first: u64,
) -> Result<Vec<u8>, Error> {
    // How much of the unit has clusters says how it is stored: none of it
    // (zeros), all (not compressed) or the first part (compressed).
    let mut stored = Vec::new();
    let mut vcn = first;
    while vcn < first + s.unit {
        // The last unit may be described only as far as it goes.
        let Some(run) = runs::find(&s.runs, vcn) else { break };
        let n = (run.vcn + run.len).min(first + s.unit) - vcn;
        let Some(lcn) = run.lcn else { break };
        let at = stored.len();
        stored.resize(at + (n * boot.cluster) as usize, 0);
        disk.read((lcn + vcn - run.vcn) * boot.cluster, &mut stored[at..])?;
        vcn += n;
    }
    // Clusters after a hole in the same unit mean nothing NTFS writes.
    let mut rest = vcn;
    while rest < first + s.unit {
        match runs::find(&s.runs, rest) {
            Some(run) if run.lcn.is_none() => rest = run.vcn + run.len,
            Some(_) => return Err(Error::Corrupt),
            None if vcn == first || rest < s.end => return Err(Error::Corrupt),
            None => break,
        }
    }
    let size = (s.unit * boot.cluster) as usize;
    if stored.is_empty() || stored.len() == size {
        stored.resize(size, 0);
        return Ok(stored);
    }
    let mut out = alloc::vec![0; size];
    lznt1::decompress(&stored, &mut out)?;
    Ok(out)
}

fn first(attributes: &[Attribute], kind: u32) -> Option<&Attribute> {
    attributes.iter().find(|a| a.kind == kind)
}

impl<D: Device> Volume<D> {
    /// Mounts the volume `dev` holds in its `bytes` bytes.
    pub fn mount(mut dev: D, bytes: u64) -> Result<Volume<D>, Error> {
        let mut sector = [0u8; 512];
        dev.read(0, &mut sector)?;
        let boot = Boot::parse(&sector).ok_or(Error::NotNtfs)?;
        if boot.bytes() > bytes {
            // The rest of the volume is missing.
            return Err(Error::Corrupt);
        }
        let mut v = Volume {
            disk: Cached::new(dev, boot.bytes()),
            boot,
            mft: Stream::default(),
            upcase: Vec::new(),
            label: String::new(),
            dirty: false,
            free: None,
        };
        v.find_mft()?;
        let (_, info) = v.attributes(VOLUME, None)?;
        match first(&info, record::VOLUME_INFORMATION).map(|a| &a.form) {
            Some(Form::Resident(b)) => {
                if b.get(8) != Some(&3) {
                    return Err(Error::NotNtfs);
                }
                v.dirty = le16(b, 10)? & DIRTY != 0;
            }
            _ => return Err(Error::Corrupt),
        }
        if let Some(Form::Resident(b)) = first(&info, record::VOLUME_NAME).map(|a| &a.form) {
            v.label = label(b);
        }
        let (_, upcase) = v.attributes(UPCASE, None)?;
        let table = first(&upcase, record::DATA).ok_or(Error::Corrupt)?;
        let table = value(&mut v.disk, &v.boot, &table.form)?;
        if table.len() != 2 * 65536 {
            return Err(Error::Corrupt);
        }
        v.upcase = table.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        Ok(v)
    }

    /// Finds all of the MFT, which is a file described by its own first
    /// record.
    fn find_mft(&mut self) -> Result<(), Error> {
        let boot = self.boot;
        let mut read = |cluster: u64| {
            let mut b = alloc::vec![0; boot.record];
            let at = cluster.checked_mul(boot.cluster).ok_or(Error::Corrupt)?;
            self.disk.read(at, &mut b)?;
            Record::parse(b)
        };
        // A damaged first record has a copy.
        let base = read(boot.mft).or_else(|_| read(boot.mirror))?;
        let mut attributes = Vec::new();
        base.attributes(boot.clusters, &mut attributes)?;
        let list = first(&attributes, record::ATTRIBUTE_LIST).map(|a| a.form.clone());
        let add = |mft: &mut Stream, attributes: Vec<Attribute>| {
            let data = attributes.into_iter().filter(|a| a.kind == record::DATA);
            for a in data {
                match a.form {
                    Form::Clusters(s) if mft.end == 0 => *mft = s,
                    Form::Clusters(s) if s.runs.first().is_some_and(|r| r.vcn == mft.end) => {
                        mft.runs.extend_from_slice(&s.runs);
                        mft.end = s.end;
                    }
                    _ => return Err(Error::Corrupt),
                }
            }
            Ok(())
        };
        add(&mut self.mft, attributes)?;
        if let Some(form) = list {
            // Each further part is in a record the earlier parts find.
            let mut parts = record::list(&value(&mut self.disk, &boot, &form)?)?;
            parts.retain(|p| p.kind == record::DATA && segment(p.reference) != MFT);
            parts.sort_by_key(|p| p.lowest);
            for p in parts {
                let mut more = Vec::new();
                self.record(segment(p.reference))?.attributes(boot.clusters, &mut more)?;
                add(&mut self.mft, more)?;
            }
        }
        if self.mft.unit != 0 || self.mft.runs.iter().any(|r| r.lcn.is_none()) {
            return Err(Error::Corrupt);
        }
        Ok(())
    }

    fn record(&mut self, number: u64) -> Result<Record, Error> {
        let size = self.boot.record as u64;
        let at = number.checked_mul(size).ok_or(Error::Corrupt)?;
        if at.checked_add(size).is_none_or(|end| end > self.mft.size.min(self.mft.valid)) {
            return Err(Error::Corrupt);
        }
        let mut b = alloc::vec![0; self.boot.record];
        read_stream(&mut self.disk, &self.boot, &self.mft, at, &mut b)?;
        Record::parse(b)
    }

    /// The attributes of the file whose first record is `number`, from all
    /// its records. `expected`: the sequence number of the reference
    /// followed, which a file that took the record since does not have.
    fn attributes(
        &mut self,
        number: u64,
        expected: Option<u16>,
    ) -> Result<(u16, Vec<Attribute>), Error> {
        let base = self.record(number)?;
        let found = base.sequence()?;
        if !base.in_use()? || base.base()? != 0 || expected.is_some_and(|e| e != 0 && e != found) {
            return Err(Error::Corrupt);
        }
        let mut parts = Vec::new();
        base.attributes(self.boot.clusters, &mut parts)?;
        if let Some(a) = first(&parts, record::ATTRIBUTE_LIST) {
            let list = value(&mut self.disk, &self.boot, &a.form)?;
            let mut others: Vec<u64> =
                record::list(&list)?.iter().map(|p| segment(p.reference)).collect();
            others.sort_unstable();
            others.dedup();
            for other in others.into_iter().filter(|&n| n != number) {
                let r = self.record(other)?;
                if !r.in_use()? || segment(r.base()?) != number {
                    return Err(Error::Corrupt);
                }
                r.attributes(self.boot.clusters, &mut parts)?;
            }
        }
        Ok((found, record::join(parts)?))
    }

    pub fn device(&self) -> &D {
        self.disk.device()
    }

    /// The volume's name.
    pub fn label(&self) -> &str {
        &self.label
    }

    /// The volume's own flag says that Windows did not close it: the latest
    /// changes may be missing. Without the flag they may be too, after
    /// hibernation (Windows' fast startup): that is not detected.
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// (bytes, free bytes).
    pub fn space(&mut self) -> Result<(u64, u64), Error> {
        let free = match self.free {
            Some(n) => n,
            None => self.count_free()?,
        };
        // Nothing here changes it.
        self.free = Some(free);
        Ok((self.boot.bytes(), free * self.boot.cluster))
    }

    fn count_free(&mut self) -> Result<u64, Error> {
        let (_, attributes) = self.attributes(BITMAP, None)?;
        let Some(Form::Clusters(map)) = first(&attributes, record::DATA).map(|a| &a.form) else {
            return Err(Error::Corrupt);
        };
        let clusters = self.boot.clusters;
        if map.unit != 0 || map.size < clusters.div_ceil(8) {
            return Err(Error::Corrupt);
        }
        let mut used = 0;
        let mut buf = alloc::vec![0; 65536];
        for start in (0..clusters).step_by(8 * buf.len()) {
            let bits = (clusters - start).min(8 * buf.len() as u64) as usize;
            let part = &mut buf[..bits.div_ceil(8)];
            read_stream(&mut self.disk, &self.boot, map, start / 8, part)?;
            if !bits.is_multiple_of(8) {
                // Past the end of the volume.
                part[bits / 8] &= (1 << (bits % 8)) - 1;
            }
            used += part.iter().map(|b| b.count_ones() as u64).sum::<u64>();
        }
        Ok(clusters - used)
    }

    /// Opens the file or directory at `path` ("" is the root).
    pub fn open(&mut self, path: &str) -> Result<File, Error> {
        let mut file = self.open_record(ROOT, None)?;
        for name in path.split('/').filter(|n| !n.is_empty() && *n != ".") {
            let reference = self.find(&mut file, name)?;
            file = self.open_record(segment(reference), Some(sequence(reference)))?;
        }
        Ok(file)
    }

    fn open_record(&mut self, number: u64, expected: Option<u16>) -> Result<File, Error> {
        let (_, attributes) = self.attributes(number, expected)?;
        let Some(Form::Resident(info)) =
            first(&attributes, record::STANDARD_INFORMATION).map(|a| &a.form)
        else {
            return Err(Error::Corrupt);
        };
        let modified = crate::unix_ms(crate::le64(info, 8)?);
        let tag = match first(&attributes, record::REPARSE_POINT) {
            Some(a) => Some(le32(&value(&mut self.disk, &self.boot, &a.form)?, 0)?),
            None => None,
        };
        let cloud = tag.is_some_and(|t| t & TAG_CLOUD_MASK == TAG_CLOUD);
        // Links, and files another Windows component keeps elsewhere.
        if tag.is_some() && !cloud {
            return Err(Error::Unsupported);
        }
        let mut file = File {
            number,
            is_dir: false,
            size: 0,
            modified,
            data: Data::Resident(Vec::new()),
            unit: None,
        };
        if let Some(root) = first(&attributes, record::INDEX_ROOT).filter(|a| a.indexed) {
            let root = value(&mut self.disk, &self.boot, &root.form)?;
            let (_, block) = Node::root(&root)?;
            let blocks = match first(&attributes, record::INDEX_ALLOCATION).map(|a| &a.form) {
                Some(Form::Clusters(s)) if s.unit == 0 => s.clone(),
                None => Stream::default(),
                _ => return Err(Error::Corrupt),
            };
            let used = match first(&attributes, record::BITMAP) {
                Some(a) => value(&mut self.disk, &self.boot, &a.form)?,
                None => Vec::new(),
            };
            file.is_dir = true;
            file.data = Data::Directory(Directory { root, block, blocks, used, node: None });
            return Ok(file);
        }
        let Some(data) = first(&attributes, record::DATA) else { return Err(Error::Unsupported) };
        if data.flags & record::ENCRYPTED != 0 {
            return Err(Error::Encrypted);
        }
        match &data.form {
            Form::Resident(v) => {
                file.size = v.len() as u64;
                file.data = Data::Resident(v.clone());
            }
            Form::Clusters(s) => {
                // A cloud file whose bytes are not all on this disk.
                if cloud && (s.valid < s.size || s.runs.iter().any(|r| r.lcn.is_none())) {
                    return Err(Error::Unsupported);
                }
                file.size = s.size;
                file.data = Data::Clusters(s.clone());
            }
        }
        Ok(file)
    }

    /// Reads from byte `at` of `file` into `out`: how many bytes there
    /// were.
    pub fn read(&mut self, file: &mut File, at: u64, out: &mut [u8]) -> Result<usize, Error> {
        let len = file.size.saturating_sub(at).min(out.len() as u64) as usize;
        let out = &mut out[..len];
        if out.is_empty() && !file.is_dir {
            return Ok(0);
        }
        match &file.data {
            Data::Directory(_) => return Err(Error::IsDirectory),
            Data::Resident(v) => out.copy_from_slice(&v[at as usize..][..len]),
            Data::Clusters(s) if s.unit == 0 => {
                read_stream(&mut self.disk, &self.boot, s, at, out)?
            }
            Data::Clusters(s) => {
                let bytes = s.unit * self.boot.cluster;
                let mut done = 0;
                while done < len {
                    let at = at + done as u64;
                    let first = at / bytes * s.unit;
                    if file.unit.as_ref().is_none_or(|u| u.0 != first) {
                        let unit = read_unit(&mut self.disk, &self.boot, s, first)?;
                        file.unit = Some((first, unit));
                    }
                    let Some((_, unit)) = &file.unit else { return Err(Error::Corrupt) };
                    let part = &unit[(at % bytes) as usize..];
                    let n = part.len().min(len - done);
                    out[done..done + n].copy_from_slice(&part[..n]);
                    done += n;
                }
                let written = s.valid.saturating_sub(at).min(len as u64) as usize;
                out[written..].fill(0);
            }
        }
        Ok(len)
    }

    /// Reads node `number` of a directory (0 the root, then the blocks).
    fn node<'a>(&mut self, dir: &'a mut Directory, number: u64) -> Result<&'a Node, Error> {
        if dir.node.as_ref().is_none_or(|n| n.0 != number) {
            let node = if number == 0 {
                Node::root(&dir.root)?.0
            } else {
                let at = (number - 1).checked_mul(dir.block as u64).ok_or(Error::Corrupt)?;
                let end = at.checked_add(dir.block as u64).ok_or(Error::Corrupt)?;
                if end > dir.blocks.size.min(dir.blocks.valid) {
                    return Err(Error::Corrupt);
                }
                let mut b = alloc::vec![0; dir.block];
                read_stream(&mut self.disk, &self.boot, &dir.blocks, at, &mut b)?;
                Node::block(b, at / self.vcn_bytes(dir.block))?
            };
            dir.node = Some((number, node));
        }
        match &dir.node {
            Some((_, node)) => Ok(node),
            None => Err(Error::Corrupt),
        }
    }

    /// What index blocks are numbered in: clusters, or sectors when a
    /// block is smaller than a cluster.
    fn vcn_bytes(&self, block: usize) -> u64 {
        if self.boot.cluster <= block as u64 { self.boot.cluster } else { 512 }
    }

    /// The entry of an open directory at `cursor` or the next one there
    /// is, and where the one after it is. In the order of the disk.
    pub fn next_entry(
        &mut self,
        file: &mut File,
        mut cursor: Cursor,
    ) -> Result<Option<(Entry, Cursor)>, Error> {
        let Data::Directory(dir) = &mut file.data else { return Err(Error::NotDirectory) };
        // Blocks the bitmap does not reach are not in use.
        let blocks = (dir.blocks.size / dir.block as u64).min(8 * dir.used.len() as u64);
        while cursor.node <= blocks {
            let bit = cursor.node.wrapping_sub(1);
            let used = cursor.node == 0
                || dir.used.get((bit / 8) as usize).is_some_and(|b| b >> (bit % 8) & 1 != 0);
            if used {
                let raw = self.node(dir, cursor.node)?.entry(cursor.at)?;
                if !raw.is_last() {
                    cursor.at = raw.next;
                    if segment(raw.reference()?) >= FIRST_USER
                        && let Some(entry) = raw.show()?
                    {
                        return Ok(Some((entry, cursor)));
                    }
                    continue;
                }
            }
            cursor = Cursor { node: cursor.node + 1, at: 0 };
        }
        Ok(None)
    }

    /// The reference of `name` in the directory `file`.
    fn find(&mut self, file: &mut File, name: &str) -> Result<u64, Error> {
        let Data::Directory(dir) = &mut file.data else { return Err(Error::NotDirectory) };
        let units: Vec<u16> = name.encode_utf16().collect();
        let mut close = None;
        let mut number = 0;
        for _ in 0..MAX_DEPTH {
            let block = dir.block as u64;
            let node = self.node(dir, number)?;
            let mut at = 0;
            let child = loop {
                let raw = node.entry(at)?;
                if raw.is_last() {
                    break raw.child()?;
                }
                let (order, same) = index::compare(&units, &raw.units()?, &self.upcase);
                if same {
                    // Not in the same capitals: kept in case no other is.
                    close = Some(raw.reference()?);
                }
                match order {
                    Ordering::Equal => break None,
                    Ordering::Less => break raw.child()?,
                    Ordering::Greater => at = raw.next,
                }
            };
            let Some(vcn) = child else { break };
            let bytes = vcn.checked_mul(self.vcn_bytes(dir.block)).ok_or(Error::Corrupt)?;
            if bytes % block != 0 {
                return Err(Error::Corrupt);
            }
            number = bytes / block + 1;
        }
        match close {
            Some(r) if segment(r) >= FIRST_USER => Ok(r),
            None if name.contains(index::STAND_IN) => self.find_stand_in(file, name),
            _ => Err(Error::NotFound),
        }
    }

    /// A file listed under a stand-in for its name.
    fn find_stand_in(&mut self, file: &mut File, name: &str) -> Result<u64, Error> {
        let mut cursor = Cursor::default();
        while let Some((e, next)) = self.next_entry(file, cursor)? {
            if e.name == name {
                return Ok(e.reference);
            }
            cursor = next;
        }
        Err(Error::NotFound)
    }
}

fn label(b: &[u8]) -> String {
    let units = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]]));
    char::decode_utf16(units).map(|c| c.unwrap_or('_')).filter(|c| !c.is_control()).collect()
}

/// The file record that holds the label.
pub const LABEL_RECORD: u64 = 3;

/// The label of the volume whose boot sector is `boot`, from its record 3
/// (see [`Boot::record_at`]) without mounting it.
pub fn label_of(boot: &Boot, record: Vec<u8>) -> Option<String> {
    let mut attributes = Vec::new();
    Record::parse(record).ok()?.attributes(boot.clusters, &mut attributes).ok()?;
    match &first(&attributes, record::VOLUME_NAME)?.form {
        Form::Resident(b) => Some(label(b)),
        _ => None,
    }
}
