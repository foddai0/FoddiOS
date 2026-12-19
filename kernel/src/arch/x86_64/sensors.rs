//! Processor sensors: temperature and effective frequency.
//!
//! - Intel: the digital thermal sensor (CPUID.06H:EAX bit 0) reports how
//!   many degrees the core is below its throttling point in
//!   `IA32_THERM_STATUS` (0x19C, bits 22:16, valid when bit 31 is set);
//!   the package sensor (CPUID.06H:EAX bit 6) does the same in
//!   `IA32_PACKAGE_THERM_STATUS` (0x1B1). The throttling point comes from
//!   `MSR_TEMPERATURE_TARGET` (0x1A2, bits 23:16) on processors from
//!   Nehalem on, 100 °C before them. (Intel SDM vol. 3B, 15.8 and 2.1.)
//! - AMD families 17h and later: the control temperature `Tctl` sits in
//!   the SMN register 0x0005_9800 (bits 31:21 in eighths of a degree;
//!   with bit 19 the range starts 49 °C lower), read through the index and
//!   data registers 0x60/0x64 of the root complex (PCI 00:00.0).
//!   Families 10h to 16h keep it in the function 3 register 0xA4 of the
//!   northbridge (PCI 00:18.3). (AMD BKDG for family 15h, D18F3xA4;
//!   PPR for family 17h, SMU::THM.)
//! - Both: `IA32_MPERF` (0xE7) counts at the base frequency and
//!   `IA32_APERF` (0xE8) at the real one while the core runs
//!   (CPUID.06H:ECX bit 0); their ratio gives the effective frequency.
//!
//! Model-specific registers that do not exist raise #GP, so each one is
//! read only when CPUID says it is there. Under a hypervisor the thermal
//! registers are left alone: virtual machines do not have them, whatever
//! CPUID claims.

use core::arch::asm;

use super::cpu::{cpuid, in_virtual_machine};
use super::port;

const IA32_MPERF: u32 = 0xE7;
const IA32_APERF: u32 = 0xE8;
const IA32_THERM_STATUS: u32 = 0x19C;
const MSR_TEMPERATURE_TARGET: u32 = 0x1A2;
const IA32_PACKAGE_THERM_STATUS: u32 = 0x1B1;

/// What [`read`] found. Temperatures are in thousandths of a degree
/// Celsius; 0 means "not available".
#[derive(Clone, Copy, Default)]
pub struct Sensors {
    pub core_mc: u64,
    pub package_mc: u64,
    /// The throttling point (Intel) or 0.
    pub critical_mc: u64,
    /// The processor is throttling because of heat right now.
    pub throttling: bool,
    pub aperf: u64,
    pub mperf: u64,
    /// APERF/MPERF are there.
    pub has_perf: bool,
    /// Base and highest frequency from CPUID leaf 16H, in MHz (0 if not given).
    pub base_mhz: u64,
    pub max_mhz: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Vendor {
    Intel,
    Amd,
    Other,
}

fn vendor() -> Vendor {
    match &super::cpu::vendor() {
        b"GenuineIntel" => Vendor::Intel,
        b"AuthenticAMD" | b"HygonGenuine" => Vendor::Amd,
        _ => Vendor::Other,
    }
}

/// (family, model) as CPUID leaf 1 encodes them with their extensions.
fn family_model() -> (u32, u32) {
    let a = cpuid(1, 0).0;
    let base_family = (a >> 8) & 0xf;
    let base_model = (a >> 4) & 0xf;
    let family = if base_family == 0xf { base_family + ((a >> 20) & 0xff) } else { base_family };
    let model = if base_family == 0x6 || base_family == 0xf {
        base_model | ((a >> 16) & 0xf) << 4
    } else {
        base_model
    };
    (family, model)
}

/// Reads a model-specific register.
///
/// # Safety
/// The register must exist on this processor, or `rdmsr` raises #GP.
unsafe fn rdmsr(msr: u32) -> u64 {
    let (lo, hi): (u32, u32);
    // SAFETY: the caller checked that the register exists.
    unsafe { asm!("rdmsr", in("ecx") msr, out("eax") lo, out("edx") hi, options(nomem, nostack)) };
    ((hi as u64) << 32) | lo as u64
}

/// Reads a 32-bit PCI configuration register of bus 0 through the
/// legacy 0xCF8/0xCFC ports. devmgr uses the same ports from user mode, so
/// the address register is saved and put back; the caller keeps
/// interrupts off, so nothing runs in between on this processor.
fn pci_read(device: u32, function: u32, offset: u32) -> u32 {
    let address = 0x8000_0000 | device << 11 | function << 8 | (offset & 0xfc);
    // SAFETY: 0xCF8/0xCFC are the PCI configuration mechanism #1 ports;
    // reading a register of bus 0 has no side effects, and the previous
    // address is restored.
    unsafe {
        let saved = port::inl(0xcf8);
        port::outl(0xcf8, address);
        let value = port::inl(0xcfc);
        port::outl(0xcf8, saved);
        value
    }
}

fn pci_write(device: u32, function: u32, offset: u32, value: u32) {
    let address = 0x8000_0000 | device << 11 | function << 8 | (offset & 0xfc);
    // SAFETY: as in `pci_read`; the only register written is the SMN
    // index of the root complex, which selects what the data register shows.
    unsafe {
        let saved = port::inl(0xcf8);
        port::outl(0xcf8, address);
        port::outl(0xcfc, value);
        port::outl(0xcf8, saved);
    }
}

/// AMD: the control temperature in thousandths of a degree, or 0.
fn amd_temperature(family: u32) -> u64 {
    let raw = if family >= 0x17 {
        // The root complex must be AMD's (vendor 1022h) before its SMN
        // index register is touched.
        if pci_read(0, 0, 0) & 0xffff != 0x1022 {
            return 0;
        }
        pci_write(0, 0, 0x60, 0x0005_9800);
        let v = pci_read(0, 0, 0x64);
        pci_write(0, 0, 0x60, 0);
        v
    } else if family >= 0x10 {
        if pci_read(0x18, 3, 0) & 0xffff != 0x1022 {
            return 0;
        }
        pci_read(0x18, 3, 0xa4)
    } else {
        return 0;
    };
    let eighths = (raw >> 21) as u64;
    let mut mc = eighths * 125;
    // "Range select": the reading starts at -49 °C.
    if family >= 0x17 && raw & (1 << 19) != 0 {
        mc = mc.saturating_sub(49_000);
    }
    // A register of all ones or zeros is not a reading.
    if raw == u32::MAX || mc == 0 || mc > 150_000 { 0 } else { mc }
}

/// Reads the sensors of the processor this runs on. Call with interrupts
/// disabled.
pub fn read() -> Sensors {
    let mut s = Sensors::default();
    let max_leaf = cpuid(0, 0).0;
    if max_leaf < 6 {
        return s;
    }
    let (a6, _, c6, _) = cpuid(6, 0);
    if max_leaf >= 0x16 {
        let (a, b, _, _) = cpuid(0x16, 0);
        s.base_mhz = (a & 0xffff) as u64;
        s.max_mhz = (b & 0xffff) as u64;
    }
    if c6 & 1 != 0 {
        // SAFETY: CPUID.06H:ECX bit 0 says APERF and MPERF exist.
        unsafe {
            s.mperf = rdmsr(IA32_MPERF);
            s.aperf = rdmsr(IA32_APERF);
        }
        s.has_perf = true;
    }
    if in_virtual_machine() {
        return s;
    }
    let (family, model) = family_model();
    match vendor() {
        Vendor::Intel if a6 & 1 != 0 => {
            // MSR_TEMPERATURE_TARGET exists from Nehalem (family 6,
            // model 1Ah) on; older processors throttle at 100 °C.
            let tjmax = if family == 6 && model >= 0x1a {
                // SAFETY: present on these models (SDM vol. 4, table 2-12).
                let t = (unsafe { rdmsr(MSR_TEMPERATURE_TARGET) } >> 16) & 0xff;
                if t == 0 { 100 } else { t }
            } else {
                100
            };
            s.critical_mc = tjmax * 1000;
            // SAFETY: CPUID.06H:EAX bit 0 says IA32_THERM_STATUS exists.
            let core = unsafe { rdmsr(IA32_THERM_STATUS) };
            if core & (1 << 31) != 0 {
                s.core_mc = tjmax.saturating_sub((core >> 16) & 0x7f) * 1000;
            }
            s.throttling = core & 1 != 0;
            if a6 & (1 << 6) != 0 {
                // SAFETY: CPUID.06H:EAX bit 6 says the package register exists.
                let pkg = unsafe { rdmsr(IA32_PACKAGE_THERM_STATUS) };
                s.package_mc = tjmax.saturating_sub((pkg >> 16) & 0x7f) * 1000;
            }
        }
        Vendor::Amd => s.package_mc = amd_temperature(family),
        _ => {}
    }
    s
}
