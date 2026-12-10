//! Initial RAM disk: a ustar archive loaded by the bootloader as a module.
//!
//! It holds the first user programs. From M9 a real filesystem server takes
//! over; the initrd then only carries what is needed to start it.

use crate::boot;

const BLOCK: usize = 512;

/// One file in the archive.
pub struct Entry {
    pub name: &'static str,
    pub data: &'static [u8],
}

/// The whole archive as loaded by the bootloader.
pub fn archive() -> Option<&'static [u8]> {
    boot::MODULES.response()?.modules().find(|m| m.path().ends_with("initrd.tar")).map(|m| m.data())
}

/// Parses an octal number field of a tar header.
fn octal(field: &[u8]) -> Option<usize> {
    let mut value = 0usize;
    for &c in field {
        match c {
            b'0'..=b'7' => value = value.checked_mul(8)?.checked_add((c - b'0') as usize)?,
            b' ' | 0 => {}
            _ => return None,
        }
    }
    Some(value)
}

fn cstr(field: &'static [u8]) -> &'static str {
    let len = field.iter().position(|&c| c == 0).unwrap_or(field.len());
    core::str::from_utf8(&field[..len]).unwrap_or("")
}

/// Iterates over the regular files of a ustar archive.
pub fn entries_of(mut data: &'static [u8]) -> impl Iterator<Item = Entry> {
    core::iter::from_fn(move || {
        loop {
            if data.len() < BLOCK || data[..BLOCK].iter().all(|&b| b == 0) {
                return None;
            }
            let header = &data[..BLOCK];
            let size = octal(&header[124..136])?;
            let kind = header[156];
            let name = cstr(&header[0..100]).trim_start_matches("./");
            let body_start = BLOCK;
            let body_end = body_start.checked_add(size)?;
            if body_end > data.len() {
                return None;
            }
            let body = &data[body_start..body_end];
            let next = body_start + size.div_ceil(BLOCK) * BLOCK;
            data = &data[next.min(data.len())..];
            // '0' or NUL: regular file. Skip directories and others.
            if kind == b'0' || kind == 0 {
                return Some(Entry { name, data: body });
            }
        }
    })
}

/// Iterates over the files in the initrd (empty if there is none).
pub fn entries() -> impl Iterator<Item = Entry> {
    entries_of(archive().unwrap_or(&[]))
}

/// Finds a file by name (for example "init" or "bin/init").
pub fn find(name: &str) -> Option<&'static [u8]> {
    entries().find(|e| e.name == name).map(|e| e.data)
}
