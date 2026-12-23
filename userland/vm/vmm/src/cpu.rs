//! What the guest's processor looks like: CPUID answers and the MSRs that
//! still exit to the monitor (the kernel lets the guest use the ones that
//! only hold guest state directly, see `kernel/src/hv`).
//!
//! The guest sees the host processor's name, family and instruction set
//! extensions that need no help from the monitor, as one core (each
//! processor is a package of its own) with no local APIC unless there are
//! several (interrupts then come from the emulated 8259 PICs), no XSAVE
//! (the guest's x87/SSE state is switched with FXSAVE), no MTRRs, no
//! machine-check architecture and no virtualization of its own. Bit 31 of
//! leaf 1 ECX tells it that it runs under a hypervisor, and leaf
//! 0x40000000 names it.

use core::arch::x86_64::__cpuid_count;

// Leaf 1 EDX: FPU, VME, DE, PSE, TSC, MSR, PAE, CX8, SEP, PGE, CMOV, PAT,
// PSE36, CLFSH, MMX, FXSR, SSE, SSE2.
const L1_EDX: u32 = 1
    | 1 << 1
    | 1 << 2
    | 1 << 3
    | 1 << 4
    | 1 << 5
    | 1 << 6
    | 1 << 8
    | 1 << 11
    | 1 << 13
    | 1 << 15
    | 1 << 16
    | 1 << 17
    | 1 << 19
    | 1 << 23
    | 1 << 24
    | 1 << 25
    | 1 << 26;
// Leaf 1 ECX: SSE3, PCLMULQDQ, SSSE3, CX16, SSE4.1, SSE4.2, MOVBE, POPCNT,
// AES, RDRAND.
const L1_ECX: u32 =
    1 | 1 << 1 | 1 << 9 | 1 << 13 | 1 << 19 | 1 << 20 | 1 << 22 | 1 << 23 | 1 << 25 | 1 << 30;
const HYPERVISOR_BIT: u32 = 1 << 31;
// Leaf 0x80000001 EDX: SYSCALL, NX, MMX extensions, FXSR optimizations,
// long mode. ECX: LAHF/SAHF, ABM, SSE4A, misaligned SSE, PREFETCHW.
const X1_EDX: u32 = 1 << 11 | 1 << 20 | 1 << 22 | 1 << 25 | 1 << 29;
const X1_ECX: u32 = 1 | 1 << 5 | 1 << 6 | 1 << 7 | 1 << 8;
/// "FoddiOS VMM " in EBX, ECX, EDX.
const SIGNATURE: &[u8; 12] = b"FoddiOS VMM ";

/// The answer to CPUID leaf `leaf`, subleaf `sub`: EAX, EBX, ECX, EDX.
/// `apic` is the local APIC's ID in a machine that has them.
pub fn cpuid(leaf: u32, sub: u32, apic: Option<u8>) -> [u32; 4] {
    let host = |l: u32| __cpuid_count(l, sub);
    let host_max = host(0).eax;
    let host_ext = host(0x8000_0000).eax;
    match leaf {
        0 => {
            let h = host(0);
            [h.eax.min(1), h.ebx, h.ecx, h.edx]
        }
        1 if host_max >= 1 => {
            let h = host(1);
            // One logical processor; keep the CLFLUSH line size.
            let ebx = h.ebx & 0xff00 | 1 << 16 | (apic.unwrap_or(0) as u32) << 24;
            let edx = h.edx & L1_EDX | (apic.is_some() as u32) << 9;
            [h.eax, ebx, h.ecx & L1_ECX | HYPERVISOR_BIT, edx]
        }
        0x4000_0000 => {
            let w = |i: usize| u32::from_le_bytes(SIGNATURE[i..i + 4].try_into().unwrap());
            [0x4000_0000, w(0), w(4), w(8)]
        }
        0x8000_0000 => [host_ext.min(0x8000_0008), 0, 0, 0],
        0x8000_0001 if host_ext >= leaf => {
            let h = host(leaf);
            [h.eax, 0, h.ecx & X1_ECX, h.edx & X1_EDX]
        }
        // The processor's name and its cache descriptions.
        0x8000_0002..=0x8000_0006 if host_ext >= leaf => {
            let h = host(leaf);
            [h.eax, h.ebx, h.ecx, h.edx]
        }
        // Only the invariant-TSC bit: the guest may trust its clock.
        0x8000_0007 if host_ext >= leaf => [0, 0, 0, host(leaf).edx & 1 << 8],
        // Address sizes; one core.
        0x8000_0008 if host_ext >= leaf => [host(leaf).eax & 0xffff, 0, 0, 0],
        _ => [0; 4],
    }
}

/// RDMSR of an MSR that exits: the TSC, everything else reads as 0.
pub fn read_msr(msr: u32) -> u64 {
    match msr {
        0x10 => rdtsc(),
        _ => 0,
    }
}

pub fn rdtsc() -> u64 {
    let (lo, hi): (u32, u32);
    // SAFETY: RDTSC is allowed in user mode on FoddiOS (CR4.TSD clear).
    unsafe {
        core::arch::asm!("rdtsc", out("eax") lo, out("edx") hi, options(nomem, nostack));
    }
    (hi as u64) << 32 | lo as u64
}
