//! Minimal ACPI table reader (ACPI specification 6.5, chapter 5): the MADT
//! for the processors, the I/O APICs and the ISA interrupt overrides, and
//! the FADT for power off and reset (used by `power`).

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
    /// Processors the firmware reports as usable (enabled Local APICs).
    pub cpus: u32,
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
fn table(phys: u64) -> Option<&'static [u8]> {
    let header = map(phys, 36);
    let len = u32_at(header, 4) as u64;
    // A length below the header or absurdly large means a damaged table.
    if !(36..=16 << 20).contains(&len) {
        return None;
    }
    Some(map(phys, len))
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
        (table(u64_at(rsdp, 24))?, 8)
    } else {
        (table(u32_at(rsdp, 16) as u64)?, 4)
    };
    for entry in root[36..].chunks_exact(entry_size) {
        let phys = if entry_size == 8 { u64_at(entry, 0) } else { u32_at(entry, 0) as u64 };
        if phys == 0 {
            continue;
        }
        // Look at the signature before mapping the whole table.
        if &map(phys, 36)[0..4] != signature {
            continue;
        }
        if let Some(t) = table(phys)
            && checksum_ok(t)
        {
            return Some(t);
        }
    }
    None
}

/// A register described by an ACPI Generic Address Structure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Register {
    Io(u16),
    Memory(u64),
}

/// What the FADT says about power control.
#[derive(Clone, Copy, Debug, Default)]
pub struct Fadt {
    /// PM1a and PM1b control blocks (I/O ports; 0 = absent).
    pub pm1a_control: u16,
    pub pm1b_control: u16,
    /// Port and values that hand power management from the firmware (SMM)
    /// to the operating system; 0 = ACPI mode is always on.
    pub smi_command: u16,
    pub acpi_enable: u8,
    /// Reset register and the value to write to it, when supported.
    pub reset: Option<(Register, u8)>,
    /// SLP_TYP values of the S5 (soft off) state for PM1a and PM1b, from
    /// the `_S5_` package of the DSDT.
    pub s5: Option<(u8, u8)>,
    /// Hardware-reduced ACPI: there are no PM1 registers.
    pub hardware_reduced: bool,
    /// ISA interrupt of the System Control Interrupt (SCI).
    pub sci_int: u16,
    /// PM1a and PM1b event blocks (I/O ports; 0 = absent) and their
    /// length in bytes: the status register is the first half, the enable
    /// register the second (section 4.8.3.1).
    pub pm1a_event: u16,
    pub pm1b_event: u16,
    pub pm1_event_len: u8,
    /// The power button is a fixed feature (PWR_BUTTON flag clear): it sets
    /// PWRBTN_STS in PM1 status and raises the SCI when PWRBTN_EN is set.
    pub fixed_power_button: bool,
    /// Sleep control register of hardware-reduced ACPI (section 4.8.3.7).
    pub sleep_control: Option<Register>,
}

/// Decodes a Generic Address Structure (12 bytes) if it names an I/O port
/// or a memory address.
fn generic_address(d: &[u8]) -> Option<Register> {
    let address = u64_at(d, 4);
    match (d[0], address) {
        (_, 0) => None,
        (0, a) => Some(Register::Memory(a)),
        (1, a) if a <= 0xffff => Some(Register::Io(a as u16)),
        _ => None,
    }
}

/// Finds the `_S5_` package in AML and returns its first two values
/// (SLP_TYPa, SLP_TYPb). The package is a static list of small integers in
/// every DSDT we know of, so it is read without an AML interpreter:
/// NameOp? `_S5_` PackageOp PkgLength NumElements then the elements, each a
/// byte constant (BytePrefix value), Zero or One (ACPI 6.5, section 20.2).
pub fn find_s5(aml: &[u8]) -> Option<(u8, u8)> {
    let mut from = 0;
    while let Some(at) = aml[from..].windows(4).position(|w| w == b"_S5_") {
        let at = from + at;
        from = at + 4;
        // The name must be a definition: NameOp (0x08) before it, possibly
        // with a root prefix '\' between.
        let named = (at >= 1 && aml[at - 1] == 0x08)
            || (at >= 2 && aml[at - 1] == b'\\' && aml[at - 2] == 0x08);
        let rest = &aml[at + 4..];
        if !named || rest.first() != Some(&0x12) {
            continue;
        }
        // PkgLength: the top two bits of its first byte give the number of
        // extra length bytes.
        let Some(&lead) = rest.get(1) else { continue };
        let mut i = 2 + (lead >> 6) as usize;
        let Some(&count) = rest.get(i) else { continue };
        i += 1;
        let mut values = [0u8; 2];
        let mut ok = count >= 1;
        for v in values.iter_mut().take(count.min(2) as usize) {
            match (rest.get(i), rest.get(i + 1)) {
                (Some(&0x0a), Some(&b)) => {
                    *v = b;
                    i += 2;
                }
                (Some(&b @ (0x00 | 0x01)), _) => {
                    *v = b;
                    i += 1;
                }
                _ => {
                    ok = false;
                    break;
                }
            }
        }
        if ok {
            return Some((values[0] & 7, values[1] & 7));
        }
    }
    None
}

/// Reads the Fixed ACPI Description Table and the S5 values of the DSDT.
pub fn fadt() -> Option<Fadt> {
    let t = find(b"FACP")?;
    if t.len() < 116 {
        return None;
    }
    let mut fadt = Fadt {
        smi_command: u32_at(t, 48).min(0xffff) as u16,
        acpi_enable: t[52],
        pm1a_control: u32_at(t, 64).min(0xffff) as u16,
        pm1b_control: u32_at(t, 68).min(0xffff) as u16,
        sci_int: u16::from_le_bytes([t[46], t[47]]),
        pm1a_event: u32_at(t, 56).min(0xffff) as u16,
        pm1b_event: u32_at(t, 60).min(0xffff) as u16,
        pm1_event_len: t[88],
        ..Fadt::default()
    };
    let flags = u32_at(t, 112);
    fadt.hardware_reduced = flags & (1 << 20) != 0;
    fadt.fixed_power_button = flags & (1 << 4) == 0 && !fadt.hardware_reduced;
    // The reset register exists from FADT revision 2 (table length 129+)
    // when the RESET_REG_SUP flag (bit 10) is set.
    if t.len() >= 129 && flags & (1 << 10) != 0 {
        fadt.reset = generic_address(&t[116..128]).map(|r| (r, t[128]));
    }
    // The extended PM1 control blocks replace the 32-bit fields when set.
    if t.len() >= 196 {
        if let Some(Register::Io(p)) = generic_address(&t[148..160]) {
            fadt.pm1a_event = p;
        }
        if let Some(Register::Io(p)) = generic_address(&t[160..172]) {
            fadt.pm1b_event = p;
        }
        if let Some(Register::Io(p)) = generic_address(&t[172..184]) {
            fadt.pm1a_control = p;
        }
        if let Some(Register::Io(p)) = generic_address(&t[184..196]) {
            fadt.pm1b_control = p;
        }
    }
    if t.len() >= 256 {
        fadt.sleep_control = generic_address(&t[244..256]);
    }
    let dsdt_phys = match (t.len() >= 148).then(|| u64_at(t, 140)) {
        Some(x) if x != 0 => x,
        _ => u32_at(t, 40) as u64,
    };
    if dsdt_phys != 0
        && let Some(dsdt) = table(dsdt_phys)
        && &dsdt[0..4] == b"DSDT"
    {
        fadt.s5 = find_s5(&dsdt[36..]);
    }
    Some(fadt)
}

/// Reads the Multiple APIC Description Table.
pub fn madt() -> Option<Madt> {
    let t = find(b"APIC")?;
    let mut madt = Madt { io_apics: Vec::new(), overrides: Vec::new(), cpus: 0 };
    let mut off = 44;
    while off + 2 <= t.len() {
        let (kind, len) = (t[off], t[off + 1] as usize);
        if len < 2 || off + len > t.len() {
            break;
        }
        let e = &t[off..off + len];
        match kind {
            // Processor Local APIC and Local x2APIC: flags bit 0 = enabled.
            0 if len >= 8 && u32_at(e, 4) & 1 != 0 => madt.cpus += 1,
            9 if len >= 16 && u32_at(e, 8) & 1 != 0 => madt.cpus += 1,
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
