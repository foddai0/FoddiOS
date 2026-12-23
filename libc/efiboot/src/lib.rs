//! The boot entries of UEFI firmware, written from the UEFI specification
//! 2.10: `EFI_LOAD_OPTION` (section 3.1.3), hard drive and file path
//! device path nodes (sections 10.3.5.1 and 10.3.5.4), `BootOrder`
//! (section 3.3).
//!
//! No heap and no I/O: callers read and write the variables.

#![no_std]

/// The description of FoddiOS's own entry. The kernel lets only entries
/// with this name be written.
pub const OUR_NAME: &str = "FoddiOS";
/// The boot loader's place on FoddiOS's boot partition.
pub const LOADER: &str = "\\EFI\\BOOT\\BOOTX64.EFI";

/// `LOAD_OPTION_ACTIVE`.
const ACTIVE: u32 = 1;
const MEDIA: u8 = 4;
const HARD_DRIVE: u8 = 1;
const FILE_PATH: u8 = 4;
const END: u8 = 0x7f;

/// A partition as a boot entry names it (GUID partition table only).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Partition {
    /// Its entry in the table, from 1.
    pub number: u32,
    pub first_lba: u64,
    pub sectors: u64,
    /// The unique GUID, in its byte order on the disk.
    pub guid: [u8; 16],
}

/// A `Boot####` value.
#[derive(Clone, Copy, Debug)]
pub struct Entry<'a> {
    pub active: bool,
    /// UTF-16LE, without the final zero.
    description: &'a [u8],
    pub partition: Option<Partition>,
    /// UTF-16LE, without the final zero.
    path: &'a [u8],
}

fn le16(b: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?) as usize)
}

fn le64(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(at..at + 8)?.try_into().ok()?))
}

/// The UTF-16 text at the start of `b`, up to its zero.
fn text(b: &[u8]) -> Option<&[u8]> {
    let units = b.chunks_exact(2).position(|u| u == [0, 0])?;
    Some(&b[..units * 2])
}

/// Decodes UTF-16LE into `out`; `None` if it does not fit or is not text.
fn decode<'b>(units: &[u8], out: &'b mut [u8]) -> Option<&'b str> {
    let mut n = 0;
    let units = units.chunks_exact(2).map(|u| u16::from_le_bytes([u[0], u[1]]));
    for c in char::decode_utf16(units) {
        let c = c.ok()?;
        n += c.encode_utf8(out.get_mut(n..n + c.len_utf8())?).len();
    }
    core::str::from_utf8(&out[..n]).ok()
}

impl<'a> Entry<'a> {
    /// Reads a `Boot####` value; `None` if it is damaged. An entry that
    /// does not start a file on a GPT partition has no `partition`.
    pub fn parse(value: &'a [u8]) -> Option<Entry<'a>> {
        let attributes = u32::from_le_bytes(value.get(..4)?.try_into().ok()?);
        let path_len = le16(value, 4)?;
        let description = text(&value[6..])?;
        let start = 6 + description.len() + 2;
        let mut nodes = value.get(start..start.checked_add(path_len)?)?;
        let mut entry =
            Entry { active: attributes & ACTIVE != 0, description, partition: None, path: &[] };
        while let Some(length) = le16(nodes, 2) {
            let (kind, sub) = (nodes[0], nodes[1]);
            if kind == END || length < 4 {
                break;
            }
            let node = nodes.get(..length)?;
            if (kind, sub) == (MEDIA, HARD_DRIVE) && length >= 42 && node[40..42] == [2, 2] {
                entry.partition = Some(Partition {
                    number: u32::from_le_bytes(node[4..8].try_into().ok()?),
                    first_lba: le64(node, 8)?,
                    sectors: le64(node, 16)?,
                    guid: node[24..40].try_into().ok()?,
                });
            } else if (kind, sub) == (MEDIA, FILE_PATH) {
                entry.path = text(&node[4..]).unwrap_or(&node[4..]);
            }
            nodes = &nodes[length..];
        }
        Some(entry)
    }

    pub fn description<'b>(&self, out: &'b mut [u8]) -> Option<&'b str> {
        decode(self.description, out)
    }

    pub fn is_ours(&self) -> bool {
        self.description.iter().copied().eq(OUR_NAME.encode_utf16().flat_map(u16::to_le_bytes))
    }

    /// The file it starts, with slashes instead of backslashes.
    pub fn path<'b>(&self, out: &'b mut [u8]) -> Option<&'b str> {
        let n = decode(self.path, out)?.len();
        for b in &mut out[..n] {
            if *b == b'\\' {
                *b = b'/';
            }
        }
        core::str::from_utf8(&out[..n]).ok()
    }
}

/// Writes FoddiOS's entry for the boot partition `p` into `out`; returns
/// its length, or `None` if `out` is too small (200 bytes are enough).
pub fn our_entry(p: &Partition, out: &mut [u8]) -> Option<usize> {
    let mut n = 0;
    let mut put = |bytes: &[u8]| {
        out.get_mut(n..n + bytes.len())?.copy_from_slice(bytes);
        n += bytes.len();
        Some(())
    };
    let file = 4 + (LOADER.len() + 1) * 2;
    put(&ACTIVE.to_le_bytes())?;
    put(&((42 + file + 4) as u16).to_le_bytes())?;
    for unit in OUR_NAME.encode_utf16().chain([0]) {
        put(&unit.to_le_bytes())?;
    }
    put(&[MEDIA, HARD_DRIVE, 42, 0])?;
    put(&p.number.to_le_bytes())?;
    put(&p.first_lba.to_le_bytes())?;
    put(&p.sectors.to_le_bytes())?;
    put(&p.guid)?;
    put(&[2, 2])?; // a GUID partition table, a GUID signature
    put(&[MEDIA, FILE_PATH])?;
    put(&(file as u16).to_le_bytes())?;
    for unit in LOADER.encode_utf16().chain([0]) {
        put(&unit.to_le_bytes())?;
    }
    put(&[END, 0xff, 4, 0])?;
    Some(n)
}

/// The numbers in a `BootOrder` value.
pub fn order(value: &[u8]) -> impl Iterator<Item = u16> + Clone + '_ {
    value.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]]))
}

/// Writes the order `old` with `first` moved (or added) to its front;
/// returns the length, or `None` if `out` is too small.
pub fn order_with_first(old: &[u8], first: u16, out: &mut [u8]) -> Option<usize> {
    let mut n = 0;
    for id in core::iter::once(first).chain(order(old).filter(|&i| i != first)) {
        // A number that is in the order twice would be refused.
        if order(&out[..n]).any(|i| i == id) {
            continue;
        }
        out.get_mut(n..n + 2)?.copy_from_slice(&id.to_le_bytes());
        n += 2;
    }
    Some(n)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;

    const PART: Partition =
        Partition { number: 5, first_lba: 2048, sectors: 1_048_576, guid: [0x5a; 16] };

    #[test]
    fn our_entry_round_trip() {
        let mut out = [0; 200];
        let n = our_entry(&PART, &mut out).unwrap();
        let e = Entry::parse(&out[..n]).unwrap();
        assert!(e.active && e.is_ours());
        assert_eq!(e.partition, Some(PART));
        assert_eq!(e.path(&mut [0; 64]), Some("/EFI/BOOT/BOOTX64.EFI"));
        assert_eq!(e.description(&mut [0; 64]), Some("FoddiOS"));
        // The length field covers the whole device path.
        assert_eq!(u16::from_le_bytes([out[4], out[5]]) as usize, n - 6 - 16);
        assert!(our_entry(&PART, &mut [0; 100]).is_none());
    }

    /// An entry as another system's installer writes it: more nodes before
    /// the partition, optional data after the path.
    fn foreign(name: &str) -> Vec<u8> {
        let mut nodes = std::vec![2u8, 1, 12, 0, 0xd0, 0x41, 3, 0x0a, 0, 0, 0, 0];
        let mut ours = [0; 200];
        let n = our_entry(&PART, &mut ours).unwrap();
        nodes.extend_from_slice(&ours[6 + 16..n]);
        let mut v = std::vec![1, 0, 0, 0];
        v.extend_from_slice(&(nodes.len() as u16).to_le_bytes());
        v.extend(name.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
        v.extend_from_slice(&nodes);
        v.extend_from_slice(b"optional data");
        v
    }

    #[test]
    fn other_entries() {
        let v = foreign("Windows Boot Manager");
        let e = Entry::parse(&v).unwrap();
        assert!(!e.is_ours());
        assert_eq!(e.description(&mut [0; 64]), Some("Windows Boot Manager"));
        assert_eq!(e.partition, Some(PART));
        assert!(!Entry::parse(&foreign("FoddiOS 2")).unwrap().is_ours());
        // Cut anywhere, it is refused or read without a panic.
        for n in 0..v.len() {
            let _ = Entry::parse(&v[..n]);
        }
        // A network entry has no partition.
        let v = [1, 0, 0, 0, 4, 0, b'N', 0, 0, 0, END, 0xff, 4, 0];
        assert_eq!(Entry::parse(&v).unwrap().partition, None);
    }

    #[test]
    fn boot_order() {
        let old = [3, 0, 0, 0, 1, 0x10];
        let mut out = [0; 16];
        let n = order_with_first(&old, 7, &mut out).unwrap();
        assert_eq!(order(&out[..n]).collect::<Vec<_>>(), [7, 3, 0, 0x1001]);
        let n = order_with_first(&old, 0, &mut out).unwrap();
        assert_eq!(order(&out[..n]).collect::<Vec<_>>(), [0, 3, 0x1001]);
        assert_eq!(order_with_first(&[], 2, &mut out), Some(2));
        assert_eq!(order_with_first(&old, 7, &mut [0; 6]), None);
    }
}
