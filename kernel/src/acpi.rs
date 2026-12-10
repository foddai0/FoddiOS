//! Minimal ACPI table reader: finds the MADT to locate the I/O APICs and the
//! ISA interrupt overrides (ACPI specification 6.5, chapter 5).

use crate::mm::paging;
use alloc::vec::Vec;

/// Description of an I/O APIC from the MADT.
#[derive(Clone, Copy, Debug)]
pub struct IoApicInfo {
    pub address: u64,
    pub gsi_base: u32,
}

/// An ISA IRQ routed to a different Global System Interrupt.
#[derive(Clone, Copy, Debug)]
pub struct Override {
    pub irq: u8,
    pub gsi: u32,
    /// MPS INTI flags: polarity (bits 0-1), trigger mode (bits 2-3).
    pub flags: u16,
}

pub struct Madt {
    pub io_apics: Vec<IoApicInfo>,
    pub overrides: Vec<Override>,
}

/// Maps `len` bytes of firmware memory at physical `phys` (read-only use).
fn map(phys: u64, len: u64) -> &'static [u8] {
    let virt = paging::map_mmio(phys, len).expect("cannot map ACPI table");
    // SAFETY: the range was just mapped and ACPI tables are never freed.
    unsafe { core::slice::from_raw_parts(virt as *const u8, len as usize) }
}

fn u32_at(d: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(d[o..o + 4].try_into().unwrap())
}

fn u64_at(d: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(d[o..o + 8].try_into().unwrap())
}

/// Maps a whole System Description Table given its physical address.
fn table(phys: u64) -> &'static [u8] {
    let header = map(phys, 36);
    let len = u32_at(header, 4) as u64;
    map(phys, len)
}

fn checksum_ok(bytes: &[u8]) -> bool {
    bytes.iter().fold(0u8, |a, &b| a.wrapping_add(b)) == 0
}

/// Finds the table with the given signature through the RSDT or XSDT.
fn find(signature: &[u8; 4]) -> Option<&'static [u8]> {
    let addr = crate::boot::RSDP.response()?.address;
    let hhdm = crate::boot::HHDM.response()?.offset;
    let rsdp_phys = if addr >= hhdm { addr - hhdm } else { addr };
    let rsdp = map(rsdp_phys, 36);
    if &rsdp[0..8] != b"RSD PTR " || !checksum_ok(&rsdp[..20]) {
        return None;
    }
    let (root, entry_size) = if rsdp[15] >= 2 && u64_at(rsdp, 24) != 0 {
        (table(u64_at(rsdp, 24)), 8)
    } else {
        (table(u32_at(rsdp, 16) as u64), 4)
    };
    for entry in root[36..].chunks_exact(entry_size) {
        let phys = if entry_size == 8 { u64_at(entry, 0) } else { u32_at(entry, 0) as u64 };
        let t = table(phys);
        if &t[0..4] == signature && checksum_ok(t) {
            return Some(t);
        }
    }
    None
}

/// Reads the Multiple APIC Description Table.
pub fn madt() -> Option<Madt> {
    let t = find(b"APIC")?;
    let mut madt = Madt { io_apics: Vec::new(), overrides: Vec::new() };
    let mut off = 44;
    while off + 2 <= t.len() {
        let (kind, len) = (t[off], t[off + 1] as usize);
        if len < 2 || off + len > t.len() {
            break;
        }
        let e = &t[off..off + len];
        match kind {
            1 if len >= 12 => madt
                .io_apics
                .push(IoApicInfo { address: u32_at(e, 4) as u64, gsi_base: u32_at(e, 8) }),
            2 if len >= 10 => madt.overrides.push(Override {
                irq: e[3],
                gsi: u32_at(e, 4),
                flags: u16::from_le_bytes([e[8], e[9]]),
            }),
            _ => {}
        }
        off += len;
    }
    Some(madt)
}
