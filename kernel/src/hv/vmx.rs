//! Intel VT-x (Virtual Machine Extensions) backend.
//!
//! Written from the Intel 64 and IA-32 Architectures Software Developer's
//! Manual, volume 3, part "Virtual machine extensions" (VMCS layout, VM
//! entries, VM exits, extended page tables) and its appendices A
//! (capability MSRs), B (VMCS field encodings) and C (exit reasons).
//!
//! It gives the monitor what the AMD-V backend (`svm.rs`) gives it: the
//! same system state record, run record and exit reasons. The differences
//! stay in here:
//! - the guest's state is reached with VMREAD and VMWRITE, on the one VMCS
//!   that is current: [`with_vmcs`] loads it and keeps interrupts off, so
//!   another virtual CPU's thread cannot change it in between;
//! - VMX needs some bits of CR0 and CR4 set, and shares CR0.CD and CR0.NW
//!   with the host: the guest sees its own values of those in the read
//!   shadows;
//! - CR2, the system call MSRs and the data segments are switched here.
//!
//! Needed from the processor: extended page tables (EPT) with write-back
//! tables of 4 levels, and "unrestricted guest", so that real mode runs
//! directly (first in Westmere, 2010; not in every later model).

use super::{Backend, Gprs, RUN_WORDS, VcpuInner, exit, run, state};
use crate::mm::{PAGE_SIZE, frame, phys_to_virt};
use crate::sync::SpinLock;
use core::arch::{asm, global_asm, x86_64::__cpuid, x86_64::__cpuid_count};
use core::sync::atomic::{AtomicBool, Ordering};

const FEATURE_CONTROL: u32 = 0x3a;
const FEATURE_LOCKED: u64 = 1 << 0;
const FEATURE_VMXON: u64 = 1 << 2;
const ARCH_CAPABILITIES: u32 = 0x10a;
const FLUSH_CMD: u32 = 0x10b;
const SYSENTER_CS: u32 = 0x174;
const SYSENTER_ESP: u32 = 0x175;
const SYSENTER_EIP: u32 = 0x176;
const PAT: u32 = 0x277;
const EFER: u32 = 0xc000_0080;
const FS_BASE: u32 = 0xc000_0100;
const GS_BASE: u32 = 0xc000_0101;

// Capability MSRs (appendix A).
const VMX_BASIC: u32 = 0x480;
const PIN_CTLS: u32 = 0x481;
const PRIMARY_CTLS: u32 = 0x482;
const EXIT_CTLS: u32 = 0x483;
const ENTRY_CTLS: u32 = 0x484;
const CR0_FIXED0: u32 = 0x486;
const CR0_FIXED1: u32 = 0x487;
const CR4_FIXED0: u32 = 0x488;
const CR4_FIXED1: u32 = 0x489;
const SECONDARY_CTLS: u32 = 0x48b;
const EPT_VPID_CAP: u32 = 0x48c;
/// From a control's MSR to the one that also tells which of the bits that
/// used to be always 1 may be 0.
const TRUE_CTLS: u32 = 0x48d - PIN_CTLS;

const CR0_PE: u64 = 1 << 0;
const CR0_NE: u64 = 1 << 5;
const CR0_NW: u64 = 1 << 29;
const CR0_CD: u64 = 1 << 30;
const CR0_PG: u64 = 1 << 31;
/// The CR0 bits the guest only sees its own copy of: NE is always 1 in
/// VMX operation, and NW and CD would change the host's caching.
const CR0_OWNED: u64 = CR0_NE | CR0_NW | CR0_CD;
const CR4_PAE: u64 = 1 << 5;
const CR4_VMXE: u64 = 1 << 13;
const EFER_LMA: u64 = 1 << 10;

// VMCS fields (appendix B).
const VPID: u32 = 0x0000;
const GUEST_SELECTORS: u32 = 0x0800;
const HOST_ES_SEL: u32 = 0x0c00;
const HOST_CS_SEL: u32 = 0x0c02;
const HOST_SS_SEL: u32 = 0x0c04;
const HOST_DS_SEL: u32 = 0x0c06;
const HOST_FS_SEL: u32 = 0x0c08;
const HOST_GS_SEL: u32 = 0x0c0a;
const HOST_TR_SEL: u32 = 0x0c0c;
const MSR_BITMAP: u32 = 0x2004;
const EXIT_MSR_STORE: u32 = 0x2006;
const EXIT_MSR_LOAD: u32 = 0x2008;
const ENTRY_MSR_LOAD: u32 = 0x200a;
const VIRTUAL_APIC: u32 = 0x2012;
const EPT_POINTER: u32 = 0x201a;
const GUEST_PHYSICAL: u32 = 0x2400;
const LINK_POINTER: u32 = 0x2800;
const GUEST_DEBUGCTL: u32 = 0x2802;
const GUEST_PAT: u32 = 0x2804;
const GUEST_EFER: u32 = 0x2806;
const HOST_PAT: u32 = 0x2c00;
const HOST_EFER: u32 = 0x2c02;
const PIN_BASED: u32 = 0x4000;
const PRIMARY: u32 = 0x4002;
const EXCEPTION_BITMAP: u32 = 0x4004;
const PF_ERROR_MASK: u32 = 0x4006;
const PF_ERROR_MATCH: u32 = 0x4008;
const CR3_TARGETS: u32 = 0x400a;
const EXIT_CONTROLS: u32 = 0x400c;
const EXIT_MSR_STORE_COUNT: u32 = 0x400e;
const EXIT_MSR_LOAD_COUNT: u32 = 0x4010;
const ENTRY_CONTROLS: u32 = 0x4012;
const ENTRY_MSR_LOAD_COUNT: u32 = 0x4014;
const ENTRY_EVENT: u32 = 0x4016;
const ENTRY_EVENT_ERROR: u32 = 0x4018;
const ENTRY_INSN_LEN: u32 = 0x401a;
const TPR_THRESHOLD: u32 = 0x401c;
const SECONDARY: u32 = 0x401e;
const INSTRUCTION_ERROR: u32 = 0x4400;
const EXIT_REASON: u32 = 0x4402;
const EXIT_EVENT: u32 = 0x4404;
const EXIT_EVENT_ERROR: u32 = 0x4406;
const VECTORING: u32 = 0x4408;
const VECTORING_ERROR: u32 = 0x440a;
const EXIT_INSN_LEN: u32 = 0x440c;
const GUEST_LIMITS: u32 = 0x4800;
const GUEST_GDTR_LIMIT: u32 = 0x4810;
const GUEST_IDTR_LIMIT: u32 = 0x4812;
const GUEST_RIGHTS: u32 = 0x4814;
const INTERRUPTIBILITY: u32 = 0x4824;
const ACTIVITY: u32 = 0x4826;
const GUEST_SYSENTER_CS: u32 = 0x482a;
const HOST_SYSENTER_CS: u32 = 0x4c00;
const CR0_MASK: u32 = 0x6000;
const CR4_MASK: u32 = 0x6002;
const CR0_SHADOW: u32 = 0x6004;
const CR4_SHADOW: u32 = 0x6006;
const QUALIFICATION: u32 = 0x6400;
const GUEST_CR0: u32 = 0x6800;
const GUEST_CR3: u32 = 0x6802;
const GUEST_CR4: u32 = 0x6804;
const GUEST_BASES: u32 = 0x6806;
const GUEST_GDTR_BASE: u32 = 0x6816;
const GUEST_IDTR_BASE: u32 = 0x6818;
const GUEST_DR7: u32 = 0x681a;
const GUEST_RSP: u32 = 0x681c;
const GUEST_RIP: u32 = 0x681e;
const GUEST_RFLAGS: u32 = 0x6820;
const PENDING_DEBUG: u32 = 0x6822;
const GUEST_SYSENTER_ESP: u32 = 0x6824;
const GUEST_SYSENTER_EIP: u32 = 0x6826;
const HOST_CR0: u32 = 0x6c00;
const HOST_CR3: u32 = 0x6c02;
const HOST_CR4: u32 = 0x6c04;
const HOST_FS_BASE: u32 = 0x6c06;
const HOST_GS_BASE: u32 = 0x6c08;
const HOST_TR_BASE: u32 = 0x6c0a;
const HOST_GDTR_BASE: u32 = 0x6c0c;
const HOST_IDTR_BASE: u32 = 0x6c0e;
const HOST_SYSENTER_ESP: u32 = 0x6c10;
const HOST_SYSENTER_EIP: u32 = 0x6c12;
const HOST_RIP: u32 = 0x6c16;

// Execution, exit and entry controls (SDM volume 3, "VM-execution control
// fields" and the two sections after it).
const PIN_INTERRUPTS: u32 = 1 << 0;
const PIN_NMI: u32 = 1 << 3;
const P_INTERRUPT_WINDOW: u32 = 1 << 2;
const P_HLT: u32 = 1 << 7;
const P_MWAIT: u32 = 1 << 10;
const P_CR3_LOAD: u32 = 1 << 15;
const P_CR3_STORE: u32 = 1 << 16;
const P_TPR_SHADOW: u32 = 1 << 21;
const P_ALL_IO: u32 = 1 << 24;
const P_MSR_BITMAP: u32 = 1 << 28;
const P_MONITOR: u32 = 1 << 29;
const P_PAUSE: u32 = 1 << 30;
const P_SECONDARY: u32 = 1 << 31;
const S_EPT: u32 = 1 << 1;
const S_VPID: u32 = 1 << 5;
const S_UNRESTRICTED: u32 = 1 << 7;
const X_SAVE_DEBUG: u32 = 1 << 2;
const X_HOST_64: u32 = 1 << 9;
const X_SAVE_PAT: u32 = 1 << 18;
const X_LOAD_PAT: u32 = 1 << 19;
const X_SAVE_EFER: u32 = 1 << 20;
const X_LOAD_EFER: u32 = 1 << 21;
const N_LOAD_DEBUG: u32 = 1 << 2;
const N_LONG_MODE: u32 = 1 << 9;
const N_LOAD_PAT: u32 = 1 << 14;
const N_LOAD_EFER: u32 = 1 << 15;

// Exit reasons (appendix C).
const R_EXCEPTION: u32 = 0;
const R_INTERRUPT: u32 = 1;
const R_TRIPLE_FAULT: u32 = 2;
const R_INTERRUPT_WINDOW: u32 = 7;
const R_CPUID: u32 = 10;
const R_GETSEC: u32 = 11;
const R_HLT: u32 = 12;
const R_VMCALL: u32 = 18;
const R_VMCLEAR: u32 = 19;
const R_VMXON: u32 = 27;
const R_CR_ACCESS: u32 = 28;
const R_IO: u32 = 30;
const R_RDMSR: u32 = 31;
const R_WRMSR: u32 = 32;
const R_MWAIT: u32 = 36;
const R_MONITOR: u32 = 39;
const R_PAUSE: u32 = 40;
const R_EPT_VIOLATION: u32 = 48;
const R_INVEPT: u32 = 50;
const R_INVVPID: u32 = 53;
const R_XSETBV: u32 = 55;
/// Bit 31 of the exit reason: the entry itself failed.
const ENTRY_FAILED: u32 = 1 << 31;

// Events, in the format of the entry, exit and vectoring fields. The run
// record uses the same one (it is also AMD's), with the error code above.
const EVENT_VALID: u64 = 1 << 31;
const EVENT_ERROR: u64 = 1 << 11;
const EVENT_BITS: u64 = EVENT_VALID | 0xfff;
const NMI_EVENT: u64 = 2 << 8 | 2;
const FAULT: u64 = 3 << 8;
const DB: u64 = 1;
const UD: u64 = 6;
const GP: u64 = 13;
const AC: u64 = 17;
const MC: u64 = 18;

/// A segment the guest cannot use (access rights bit 16).
const UNUSABLE: u32 = 1 << 16;

/// MSRs the VMCS has no field for: loaded from the vCPU's list on entry,
/// stored back into it on exit, and the host's loaded from another.
const SWITCHED_MSRS: [u32; 5] = [
    0xc000_0081, // STAR
    0xc000_0082, // LSTAR
    0xc000_0083, // CSTAR
    0xc000_0084, // SFMASK
    0xc000_0102, // kernel GS base
];
/// Where the host's list is in the frame that holds both.
const HOST_LIST: u64 = 0x800;

/// What was found and chosen in `detect` and `enable`.
#[derive(Clone, Copy)]
struct Setup {
    pin: u32,
    primary: u32,
    secondary: u32,
    exit: u32,
    entry: u32,
    /// Number of virtual processor IDs; 0 without them.
    vpids: u32,
    /// Flush the L1 data cache before entries: a guest could otherwise
    /// read what the host left there (L1 terminal fault, 2018).
    flush_l1: bool,
    /// Clear the processor's buffers before entries (microarchitectural
    /// data sampling, 2019).
    clear_buffers: bool,
    /// The VMXON region.
    region: u64,
}

static SETUP: SpinLock<Option<Setup>> = SpinLock::new(None);
/// VMX operation is on.
static ON: AtomicBool = AtomicBool::new(false);

fn rdmsr(msr: u32) -> u64 {
    let (lo, hi): (u32, u32);
    // SAFETY: only called for MSRs that the CPU reported.
    unsafe { asm!("rdmsr", in("ecx") msr, out("eax") lo, out("edx") hi, options(nomem, nostack)) };
    (hi as u64) << 32 | lo as u64
}

fn wrmsr(msr: u32, value: u64) {
    // SAFETY: only called for MSRs that the CPU reported, with values the
    // manual allows.
    unsafe {
        asm!("wrmsr", in("ecx") msr, in("eax") value as u32, in("edx") (value >> 32) as u32,
            options(nostack))
    };
}

fn cr0() -> u64 {
    let v;
    // SAFETY: reads a control register.
    unsafe { asm!("mov {}, cr0", out(reg) v, options(nomem, nostack, preserves_flags)) };
    v
}

fn cr4() -> u64 {
    let v;
    // SAFETY: reads a control register.
    unsafe { asm!("mov {}, cr4", out(reg) v, options(nomem, nostack, preserves_flags)) };
    v
}

/// The control value with the bits of `wanted`, and those the processor
/// insists on; `None` if it cannot have all of `wanted`.
fn controls(msr: u32, wanted: u32) -> Option<u32> {
    let msr = if msr != SECONDARY_CTLS && rdmsr(VMX_BASIC) >> 55 & 1 != 0 {
        msr + TRUE_CTLS
    } else {
        msr
    };
    let caps = rdmsr(msr);
    let (must, may) = (caps as u32, (caps >> 32) as u32);
    (wanted & !may == 0).then_some(wanted | must)
}

fn plan() -> Option<Setup> {
    let primary =
        P_HLT | P_MWAIT | P_TPR_SHADOW | P_ALL_IO | P_MSR_BITMAP | P_MONITOR | P_SECONDARY;
    let primary = controls(PRIMARY_CTLS, primary)?;
    // Moves to and from CR3 belong to the guest: it has its own tables.
    if primary & (P_CR3_LOAD | P_CR3_STORE) != 0 {
        return None;
    }
    let mut secondary = controls(SECONDARY_CTLS, S_EPT | S_UNRESTRICTED)?;
    // 4-level tables, write-back, INVEPT for all contexts.
    let caps = rdmsr(EPT_VPID_CAP);
    let need = 1 << 6 | 1 << 14 | 1 << 20 | 1 << 26;
    if caps & need != need {
        return None;
    }
    // INVVPID for all contexts.
    let vpid = 1 << 32 | 1 << 42;
    let mut vpids = 0;
    if caps & vpid == vpid
        && let Some(s) = controls(SECONDARY_CTLS, secondary | S_VPID)
    {
        secondary = s;
        vpids = 1 << 16;
    }
    let leaf7 = if __cpuid(0).eax >= 7 { __cpuid_count(7, 0).edx } else { 0 };
    let caps = if leaf7 & 1 << 29 != 0 { rdmsr(ARCH_CAPABILITIES) } else { 0 };
    Some(Setup {
        pin: controls(PIN_CTLS, PIN_INTERRUPTS | PIN_NMI)?,
        primary,
        secondary,
        exit: controls(
            EXIT_CTLS,
            X_SAVE_DEBUG | X_HOST_64 | X_SAVE_PAT | X_LOAD_PAT | X_SAVE_EFER | X_LOAD_EFER,
        )?,
        entry: controls(ENTRY_CTLS, N_LOAD_DEBUG | N_LOAD_PAT | N_LOAD_EFER)?,
        vpids,
        // Not needed with RDCL_NO (bit 0) or SKIP_L1DFL_VMENTRY (bit 3).
        flush_l1: leaf7 & 1 << 28 != 0 && caps & (1 << 0 | 1 << 3) == 0,
        // Not needed with MDS_NO (bit 5).
        clear_buffers: leaf7 & 1 << 10 != 0 && caps & 1 << 5 == 0,
        region: 0,
    })
}

/// Call only when CPUID reports VMX.
pub fn detect() -> Backend {
    let control = rdmsr(FEATURE_CONTROL);
    if control & FEATURE_LOCKED != 0 && control & FEATURE_VMXON == 0 {
        return Backend::VmxUnusable;
    }
    match plan() {
        Some(setup) => {
            *SETUP.lock() = Some(setup);
            Backend::Vmx
        }
        None => Backend::VmxUnusable,
    }
}

/// Virtual processor IDs, L1 cache flushes, buffer clearing.
pub fn features() -> (u32, bool, bool) {
    SETUP.lock().map_or((0, false, false), |s| (s.vpids, s.flush_l1, s.clear_buffers))
}

fn setup() -> Setup {
    SETUP.lock().expect("VMX is in use")
}

/// Enters VMX operation on this CPU. False if the processor refuses.
pub fn enable() -> bool {
    let mut s = setup();
    let control = rdmsr(FEATURE_CONTROL);
    if control & FEATURE_LOCKED == 0 {
        wrmsr(FEATURE_CONTROL, control | FEATURE_LOCKED | FEATURE_VMXON);
    }
    let c0 = (cr0() | rdmsr(CR0_FIXED0)) & rdmsr(CR0_FIXED1);
    let c4 = (cr4() | CR4_VMXE | rdmsr(CR4_FIXED0)) & rdmsr(CR4_FIXED1);
    s.region = new_region();
    let failed: u8;
    // SAFETY: the fixed bits are the ones VMX operation needs; the kernel
    // already runs with paging and protection on, so what they add (NE,
    // VMXE) changes nothing it relies on. The region is a zeroed frame
    // with the revision number, kept for as long as VMX is on.
    unsafe {
        asm!("mov cr0, {}", in(reg) c0, options(nostack, preserves_flags));
        asm!("mov cr4, {}", in(reg) c4, options(nostack, preserves_flags));
        asm!("vmxon [{}]", "setbe {}", in(reg) &s.region, out(reg_byte) failed, options(nostack));
    }
    if failed != 0 {
        // SAFETY: VMXON failed, so the processor does not use the region.
        unsafe { frame::free(s.region) };
        return false;
    }
    ON.store(true, Ordering::Relaxed);
    super::svm::set_ids(s.vpids.max(2));
    *SETUP.lock() = Some(s);
    true
}

/// Leaves VMX operation: inside it the processor ignores the INIT signal
/// that some ways to restart a PC use. No guest runs after it.
pub fn off() {
    if ON.swap(false, Ordering::Relaxed) {
        // SAFETY: VMX operation is on; interrupts are off (see `hv::off`).
        unsafe { asm!("vmxoff", options(nostack)) };
    }
}

/// A zeroed frame that starts with the VMCS revision number.
fn new_region() -> u64 {
    let region = frame::alloc_zeroed().expect("out of memory for VMX");
    set_revision(region);
    region
}

fn set_revision(region: u64) {
    // SAFETY: a frame just allocated by the caller.
    unsafe { (phys_to_virt(region) as *mut u32).write_volatile(rdmsr(VMX_BASIC) as u32 & !EV31) };
}
const EV31: u32 = 1 << 31;

/// Forgets the translations of guest-physical addresses of every machine:
/// the frame of a new root table may have been the root of an old one.
fn flush_ept() {
    let descriptor = [0u64; 2];
    // SAFETY: type 2 (all contexts), reported by EPT_VPID_CAP.
    unsafe {
        asm!("invept {}, [{}]", in(reg) 2u64, in(reg) &descriptor, options(nostack));
    }
}

fn flush_vpids() {
    let descriptor = [0u64; 2];
    // SAFETY: type 2 (all contexts), reported by EPT_VPID_CAP when VPIDs
    // are used.
    unsafe {
        asm!("invvpid {}, [{}]", in(reg) 2u64, in(reg) &descriptor, options(nostack));
    }
}

// Extended page tables: 4 levels of 512 entries, like the processor's own
// page tables but with other bits: read 0, write 1, execute 2, and in the
// last level the memory type in bits 3-5 (6: write-back).
const EPT_ALL: u64 = 0b111;
const EPT_WRITE: u64 = 0b010;
const EPT_WB: u64 = 6 << 3;
const EPT_FRAME: u64 = 0x000f_ffff_ffff_f000;

/// One lock for the tables of all machines: they change only when a
/// machine is made.
static EPT_LOCK: SpinLock<()> = SpinLock::new(());

/// # Safety
/// `phys` is a table of a hierarchy made by [`new_root`], and the caller
/// holds `EPT_LOCK` or is its last user.
unsafe fn ept_table(phys: u64) -> &'static mut [u64; 512] {
    // SAFETY: the direct map covers every frame; see above.
    unsafe { &mut *(phys_to_virt(phys) as *mut [u64; 512]) }
}

pub fn new_root() -> Option<u64> {
    let root = frame::alloc_zeroed()?;
    flush_ept();
    Some(root)
}

/// Maps the page of guest-physical `gpa`; false without memory or if there
/// is one already.
pub fn map(root: u64, gpa: u64, phys: u64, writable: bool) -> bool {
    let _guard = EPT_LOCK.lock();
    let mut table = root;
    for shift in [39, 30, 21] {
        // SAFETY: the lock is held; `table` is part of the hierarchy.
        let entry = &mut unsafe { ept_table(table) }[(gpa >> shift & 0x1ff) as usize];
        if *entry == 0 {
            let Some(new) = frame::alloc_zeroed() else { return false };
            *entry = new | EPT_ALL;
        }
        table = *entry & EPT_FRAME;
    }
    // SAFETY: as above.
    let entry = &mut unsafe { ept_table(table) }[(gpa >> 12 & 0x1ff) as usize];
    if *entry != 0 {
        return false;
    }
    *entry = phys | EPT_WB | if writable { EPT_ALL } else { EPT_ALL & !EPT_WRITE };
    true
}

/// Frees the tables, not the memory they map.
///
/// # Safety
/// No VMCS that points to `root` runs again.
pub unsafe fn free_root(root: u64) {
    /// # Safety
    /// As for `free_root`; `level` 1 tables map memory.
    unsafe fn free(table: u64, level: u32) {
        if level > 1 {
            // SAFETY: nobody else uses the hierarchy any more.
            for &entry in unsafe { ept_table(table) }.iter() {
                if entry != 0 {
                    // SAFETY: an entry at this level points to a table.
                    unsafe { free(entry & EPT_FRAME, level - 1) };
                }
            }
        }
        // SAFETY: allocated by `new_root` or `map`.
        unsafe { frame::free(table) };
    }
    flush_ept();
    // SAFETY: promised by the caller.
    unsafe { free(root, 4) };
}

/// Lets the guest read and write `msr` without an exit. The bitmap has a
/// bit per MSR: reads of 0-0x1fff and of 0xc0000000-0xc0001fff, then writes
/// of the same.
pub fn pass_msr(bitmap: u64, msr: u32) {
    let (range, index) = match msr {
        0..=0x1fff => (0, msr as u64),
        0xc000_0000..=0xc000_1fff => (0x400, (msr - 0xc000_0000) as u64),
        _ => return,
    };
    for half in [0, 0x800] {
        // SAFETY: the VM's 4 KiB bitmap, reached through the direct map;
        // the byte is inside it.
        unsafe {
            let byte = (phys_to_virt(bitmap) + half + range + index / 8) as *mut u8;
            byte.write_volatile(byte.read_volatile() & !(1 << (index % 8)));
        }
    }
}

/// What a virtual CPU needs besides its VMCS.
#[derive(Default)]
pub struct Extra {
    /// The two lists of [`SWITCHED_MSRS`].
    msrs: u64,
    /// The virtual APIC page: only its task priority (CR8) is used.
    vapic: u64,
    /// The VMCS was entered since it was last cleared (VMRESUME, not
    /// VMLAUNCH).
    launched: bool,
    cr2: u64,
    /// The event to deliver with the next entry: the monitor's, or one that
    /// an exit interrupted.
    event: u64,
    /// The length of the instruction that caused it (software interrupts).
    event_len: u32,
    /// The state asked for cannot exist (see `set_state`).
    impossible: bool,
}

fn vmread(field: u32) -> u64 {
    let v;
    // SAFETY: only called inside `with_vmcs`, with fields of a VMCS that
    // supports the controls chosen in `plan`.
    unsafe { asm!("vmread {}, {}", out(reg) v, in(reg) field as u64, options(nomem, nostack)) };
    v
}

fn vmwrite(field: u32, value: u64) {
    // SAFETY: as for `vmread`; what a field does to the host is checked by
    // the processor on entry.
    unsafe { asm!("vmwrite {}, {}", in(reg) field as u64, in(reg) value, options(nostack)) };
}

/// Runs `f` with the VMCS at `vmcs` loaded and interrupts off.
fn with_vmcs<R>(vmcs: u64, f: impl FnOnce() -> R) -> R {
    crate::arch::context::without_interrupts(|| {
        // SAFETY: the frame of a VMCS cleared by `init`, owned by a vCPU.
        unsafe { asm!("vmptrld [{}]", in(reg) &vmcs, options(nostack)) };
        f()
    })
}

/// VMCLEAR: writes the VMCS back to its frame and makes it not current.
fn clear(vmcs: u64) {
    // SAFETY: the frame of a VMCS owned by a vCPU.
    unsafe { asm!("vmclear [{}]", in(reg) &vmcs, options(nostack)) };
}

/// Fills a new VMCS: controls, nested paging, and the processor state
/// after reset (real mode, CS:IP = F000:FFF0 with base FFFF0000).
pub fn init(vmcs: u64, root: u64, bitmap: u64) -> Option<Extra> {
    let msrs = frame::alloc_zeroed()?;
    let Some(vapic) = frame::alloc_zeroed() else {
        // SAFETY: just allocated.
        unsafe { frame::free(msrs) };
        return None;
    };
    for (i, &msr) in SWITCHED_MSRS.iter().enumerate() {
        for list in [msrs, msrs + HOST_LIST] {
            // SAFETY: a frame just allocated; 5 entries of 16 bytes fit.
            unsafe { ((phys_to_virt(list) + 16 * i as u64) as *mut u64).write(msr as u64) };
        }
    }
    set_revision(vmcs);
    clear(vmcs);
    let s = setup();
    with_vmcs(vmcs, || {
        for (field, value) in [
            (PIN_BASED, s.pin as u64),
            (PRIMARY, s.primary as u64),
            (SECONDARY, s.secondary as u64),
            (EXIT_CONTROLS, s.exit as u64),
            (ENTRY_CONTROLS, s.entry as u64),
            // Machine checks end the guest's turn. So do the two exceptions
            // whose delivery can raise them again without end, which would
            // keep the host's interrupts out (CVE-2015-5307, CVE-2015-8104).
            (EXCEPTION_BITMAP, 1 << MC | 1 << DB | 1 << AC),
            (PF_ERROR_MASK, 0),
            (PF_ERROR_MATCH, 0),
            (CR3_TARGETS, 0),
            (TPR_THRESHOLD, 0),
            (ENTRY_EVENT, 0),
            (MSR_BITMAP, bitmap),
            (VIRTUAL_APIC, vapic),
            // 4 levels (3 = 4 - 1), write-back.
            (EPT_POINTER, root | 3 << 3 | 6),
            (LINK_POINTER, u64::MAX),
            (EXIT_MSR_STORE, msrs),
            (ENTRY_MSR_LOAD, msrs),
            (EXIT_MSR_LOAD, msrs + HOST_LIST),
            (EXIT_MSR_STORE_COUNT, SWITCHED_MSRS.len() as u64),
            (ENTRY_MSR_LOAD_COUNT, SWITCHED_MSRS.len() as u64),
            (EXIT_MSR_LOAD_COUNT, SWITCHED_MSRS.len() as u64),
            (CR0_MASK, CR0_OWNED),
            (CR4_MASK, CR4_VMXE),
            (GUEST_DEBUGCTL, 0),
            (INTERRUPTIBILITY, 0),
            (ACTIVITY, 0),
            (PENDING_DEBUG, 0),
            (GUEST_SYSENTER_CS, 0),
            (GUEST_SYSENTER_ESP, 0),
            (GUEST_SYSENTER_EIP, 0),
            (GUEST_RSP, 0),
            (GUEST_RIP, 0xfff0),
            (GUEST_RFLAGS, 2),
            (HOST_RIP, foddi_vmx_exit as *const () as u64),
            // Selectors with a privilege level are not allowed here, so
            // `run` puts the data segments' back.
            (HOST_ES_SEL, 0),
            (HOST_DS_SEL, 0),
            (HOST_FS_SEL, 0),
            (HOST_GS_SEL, 0),
            (HOST_CS_SEL, crate::arch::gdt::KERNEL_CODE as u64),
            (HOST_SS_SEL, crate::arch::gdt::KERNEL_DATA as u64),
            (HOST_TR_SEL, crate::arch::gdt::TSS_SELECTOR as u64),
            (HOST_TR_BASE, crate::arch::percpu::this().tss_base()),
            (HOST_PAT, rdmsr(PAT)),
            (HOST_EFER, rdmsr(EFER)),
            (HOST_SYSENTER_CS, rdmsr(SYSENTER_CS)),
            (HOST_SYSENTER_ESP, rdmsr(SYSENTER_ESP)),
            (HOST_SYSENTER_EIP, rdmsr(SYSENTER_EIP)),
        ] {
            vmwrite(field, value);
        }
    });
    let mut extra = Extra { msrs, vapic, ..Extra::default() };
    let mut reset = [0; state::WORDS];
    reset[state::CR0] = 0x6000_0010;
    let segment = |sel: u64, attributes: u64| sel | attributes << 16 | 0xffff << 32;
    for i in 0..8 {
        reset[state::SEGMENTS + 2 * i] = match i {
            1 => segment(0xf000, 0x9b),
            6 => segment(0, 0x82),
            7 => segment(0, 0x8b),
            _ => segment(0, 0x93),
        };
    }
    reset[state::SEGMENTS + 3] = 0xffff_0000;
    reset[state::GDTR_LIMIT] = 0xffff;
    reset[state::IDTR_LIMIT] = 0xffff;
    reset[state::DR7] = 0x400;
    reset[state::PAT] = 0x0007_0406_0007_0406;
    set_state(vmcs, &mut extra, &reset);
    Some(extra)
}

/// Frees what `init` made; the caller frees the VMCS frame after it.
pub fn drop_vcpu(vmcs: u64, extra: &Extra) {
    clear(vmcs);
    // SAFETY: the VMCS that names the frames is never entered again.
    unsafe {
        frame::free(extra.msrs);
        frame::free(extra.vapic);
    }
}

pub fn get_state(vmcs: u64, extra: &Extra) -> [u64; state::WORDS] {
    let mut s = [0; state::WORDS];
    with_vmcs(vmcs, || {
        s[state::CR0] = vmread(GUEST_CR0) & !CR0_OWNED | vmread(CR0_SHADOW) & CR0_OWNED;
        s[state::CR2] = extra.cr2;
        s[state::CR3] = vmread(GUEST_CR3);
        s[state::CR4] = vmread(GUEST_CR4) & !CR4_VMXE;
        s[state::EFER] = vmread(GUEST_EFER);
        for i in 0..8 {
            let n = 2 * i as u32;
            let rights = vmread(GUEST_RIGHTS + n);
            // AMD's packed format: without the 4 reserved bits, and not
            // present when unusable.
            let mut attributes = rights & 0xff | rights >> 4 & 0xf00;
            if rights as u32 & UNUSABLE != 0 {
                attributes &= !0x80;
            }
            s[state::SEGMENTS + 2 * i] =
                vmread(GUEST_SELECTORS + n) | attributes << 16 | vmread(GUEST_LIMITS + n) << 32;
            s[state::SEGMENTS + 2 * i + 1] = vmread(GUEST_BASES + n);
        }
        s[state::GDTR_BASE] = vmread(GUEST_GDTR_BASE);
        s[state::GDTR_LIMIT] = vmread(GUEST_GDTR_LIMIT);
        s[state::IDTR_BASE] = vmread(GUEST_IDTR_BASE);
        s[state::IDTR_LIMIT] = vmread(GUEST_IDTR_LIMIT);
        s[state::DR7] = vmread(GUEST_DR7);
        s[state::PAT] = vmread(GUEST_PAT);
    });
    s
}

/// The access rights field for a segment of the state record. AMD-V does
/// not look at some bits that VT-x insists on, so they are put right.
fn rights(i: usize, attributes: u32, limit: u32) -> u32 {
    const CS: usize = 1;
    const TR: usize = 7;
    let mut a = attributes;
    if a & 0x80 == 0 && i == TR {
        a = 0x8b;
    } else if a & 0x80 == 0 && i != CS {
        return UNUSABLE;
    }
    if a & 0x10 != 0 {
        a |= 1; // accessed
    } else if i == TR {
        a |= 2; // busy
    }
    // The granularity bit has to fit the limit, which is in bytes.
    if limit & 0xfff != 0xfff {
        a &= !0x800;
    } else if limit >> 20 != 0 {
        a |= 0x800;
    }
    a & 0xff | (a & 0xf00) << 4
}

/// False for a state this backend cannot take: EFER bits that are not the
/// guest's, and 32-bit PAE paging already on (its four directory entries
/// would have to be loaded too).
pub fn set_state(vmcs: u64, extra: &mut Extra, s: &[u64; state::WORDS]) -> bool {
    let (cr0, cr4, efer) = (s[state::CR0], s[state::CR4], s[state::EFER]);
    let pae = cr0 & CR0_PG != 0 && cr4 & CR4_PAE != 0 && efer & EFER_LMA == 0;
    if efer & !super::EFER_GUEST_BITS != 0 || pae {
        return false;
    }
    // Anything else the processor checks itself: an inconsistent state ends
    // the run with an entry failure, never in the host. It cannot check the
    // bits it does not get to see.
    extra.impossible = cr0 & CR0_NW != 0 && cr0 & CR0_CD == 0 || cr4 & CR4_VMXE != 0;
    extra.cr2 = s[state::CR2];
    extra.event = 0;
    with_vmcs(vmcs, || {
        vmwrite(GUEST_CR0, cr0 & !CR0_OWNED | CR0_NE);
        vmwrite(CR0_SHADOW, cr0);
        vmwrite(GUEST_CR3, s[state::CR3]);
        vmwrite(GUEST_CR4, cr4 | CR4_VMXE);
        vmwrite(CR4_SHADOW, cr4);
        vmwrite(GUEST_EFER, efer);
        for i in 0..8 {
            let (word, base) = (s[state::SEGMENTS + 2 * i], s[state::SEGMENTS + 2 * i + 1]);
            let n = 2 * i as u32;
            let limit = (word >> 32) as u32;
            vmwrite(GUEST_SELECTORS + n, word & 0xffff);
            vmwrite(GUEST_LIMITS + n, limit as u64);
            vmwrite(GUEST_RIGHTS + n, rights(i, (word >> 16) as u32 & 0xffff, limit) as u64);
            vmwrite(GUEST_BASES + n, base);
        }
        vmwrite(GUEST_GDTR_BASE, s[state::GDTR_BASE]);
        vmwrite(GUEST_GDTR_LIMIT, s[state::GDTR_LIMIT] & 0xffff);
        vmwrite(GUEST_IDTR_BASE, s[state::IDTR_BASE]);
        vmwrite(GUEST_IDTR_LIMIT, s[state::IDTR_LIMIT] & 0xffff);
        vmwrite(GUEST_DR7, s[state::DR7] | 0x400);
        vmwrite(GUEST_PAT, s[state::PAT]);
        vmwrite(INTERRUPTIBILITY, 0);
        vmwrite(PENDING_DEBUG, 0);
    });
    true
}

unsafe extern "C" {
    /// Runs the guest once (see the assembly below); returns 0 after an
    /// exit, 1 if VMLAUNCH or VMRESUME did not even start.
    fn foddi_vmx_run(gprs: *mut Gprs, launched: u64) -> u64;
    /// Where the processor continues after an exit; not a function.
    fn foddi_vmx_exit();
}

// rdi = guest registers, rsi = the VMCS was launched. Called with
// interrupts off, the VMCS current. An exit leaves every register but RSP
// as the guest had it. The guest's RSP is in the VMCS.
global_asm!(
    ".global foddi_vmx_run",
    ".global foddi_vmx_exit",
    "foddi_vmx_run:",
    "push rbp",
    "push rbx",
    "push r12",
    "push r13",
    "push r14",
    "push r15",
    "push rdi",
    "mov eax, 0x6c14", // host RSP
    "vmwrite rax, rsp",
    "test esi, esi",
    // Moves keep the flags.
    "mov rax, [rdi]",
    "mov rcx, [rdi + 8]",
    "mov rdx, [rdi + 16]",
    "mov rbx, [rdi + 24]",
    "mov rbp, [rdi + 40]",
    "mov rsi, [rdi + 48]",
    "mov r8, [rdi + 64]",
    "mov r9, [rdi + 72]",
    "mov r10, [rdi + 80]",
    "mov r11, [rdi + 88]",
    "mov r12, [rdi + 96]",
    "mov r13, [rdi + 104]",
    "mov r14, [rdi + 112]",
    "mov r15, [rdi + 120]",
    "mov rdi, [rdi + 56]",
    "jnz 2f",
    "vmlaunch",
    "jmp 3f",
    "2:",
    "vmresume",
    "3:",
    "mov eax, 1",
    "jmp 4f",
    "foddi_vmx_exit:",
    "push rdi",
    "mov rdi, [rsp + 8]",
    "mov [rdi], rax",
    "mov [rdi + 8], rcx",
    "mov [rdi + 16], rdx",
    "mov [rdi + 24], rbx",
    "mov [rdi + 40], rbp",
    "mov [rdi + 48], rsi",
    "mov [rdi + 64], r8",
    "mov [rdi + 72], r9",
    "mov [rdi + 80], r10",
    "mov [rdi + 88], r11",
    "mov [rdi + 96], r12",
    "mov [rdi + 104], r13",
    "mov [rdi + 112], r14",
    "mov [rdi + 120], r15",
    "pop [rdi + 56]",
    "xor eax, eax",
    "4:",
    "add rsp, 8",
    "pop r15",
    "pop r14",
    "pop r13",
    "pop r12",
    "pop rbx",
    "pop rbp",
    "ret",
);

/// The host's data segment selectors and descriptor table registers, which
/// an exit does not restore as they were.
struct HostTables {
    selectors: [u16; 4],
    gdtr: [u8; 10],
    idtr: [u8; 10],
    fs_base: u64,
    gs_base: u64,
}

impl HostTables {
    fn save() -> HostTables {
        let (ds, es, fs, gs): (u16, u16, u16, u16);
        let (mut gdtr, mut idtr) = ([0u8; 10], [0u8; 10]);
        // SAFETY: stores registers into locals.
        unsafe {
            asm!("mov {:x}, ds", "mov {:x}, es", "mov {:x}, fs", "mov {:x}, gs",
                out(reg) ds, out(reg) es, out(reg) fs, out(reg) gs,
                options(nomem, nostack, preserves_flags));
            asm!("sgdt [{}]", "sidt [{}]", in(reg) &mut gdtr, in(reg) &mut idtr,
                options(nostack, preserves_flags));
        }
        HostTables {
            selectors: [ds, es, fs, gs],
            gdtr,
            idtr,
            fs_base: rdmsr(FS_BASE),
            gs_base: rdmsr(GS_BASE),
        }
    }

    fn load(&self) {
        let [ds, es, fs, gs] = self.selectors;
        // SAFETY: puts back what `save` found; an exit left the limits at
        // 64 KiB and the selectors at 0. Loading FS or GS also loads the
        // base from the descriptor, so the real one follows.
        unsafe {
            asm!("lgdt [{}]", "lidt [{}]", in(reg) &self.gdtr, in(reg) &self.idtr,
                options(readonly, nostack, preserves_flags));
            if ds | es != 0 {
                asm!("mov ds, {:x}", "mov es, {:x}", in(reg) ds, in(reg) es,
                    options(nostack, preserves_flags));
            }
            if fs != 0 {
                asm!("mov fs, {:x}", in(reg) fs, options(nostack, preserves_flags));
                wrmsr(FS_BASE, self.fs_base);
            }
            if gs != 0 {
                asm!("mov gs, {:x}", in(reg) gs, options(nostack, preserves_flags));
                wrmsr(GS_BASE, self.gs_base);
            }
        }
    }
}

/// What an exit left in the VMCS.
#[derive(Clone, Copy, Default)]
struct Exit {
    reason: u32,
    qualification: u64,
    /// The interruption information of an exception or NMI, with the error
    /// code in the upper half.
    event: u64,
    insn_len: u64,
    guest_physical: u64,
}

/// One entry and exit, with the VMCS current and interrupts off.
fn enter(s: &Setup, inner: &mut VcpuInner) -> Exit {
    let (vpid, flush) = inner.asid.take();
    if s.vpids != 0 {
        vmwrite(VPID, vpid as u64);
        if flush {
            flush_vpids();
        }
    }
    let x = &mut inner.vmx;
    vmwrite(ENTRY_EVENT, x.event & EVENT_BITS);
    vmwrite(ENTRY_EVENT_ERROR, x.event >> 32);
    vmwrite(ENTRY_INSN_LEN, x.event_len as u64);

    let host = HostTables::save();
    for (field, value) in [
        (HOST_CR0, cr0()),
        (HOST_CR3, crate::mm::paging::read_cr3()),
        (HOST_CR4, cr4()),
        (HOST_FS_BASE, host.fs_base),
        (HOST_GS_BASE, host.gs_base),
        (HOST_GDTR_BASE, u64::from_le_bytes(host.gdtr[2..].try_into().unwrap())),
        (HOST_IDTR_BASE, u64::from_le_bytes(host.idtr[2..].try_into().unwrap())),
    ] {
        vmwrite(field, value);
    }
    for (i, &msr) in SWITCHED_MSRS.iter().enumerate() {
        // SAFETY: the host's list in the vCPU's own frame.
        unsafe {
            let at = phys_to_virt(x.msrs + HOST_LIST) + 16 * i as u64 + 8;
            (at as *mut u64).write_volatile(rdmsr(msr));
        }
    }

    inner.host_fpu.save();
    inner.fpu.restore();
    if s.flush_l1 {
        wrmsr(FLUSH_CMD, 1);
    }
    let data = crate::arch::gdt::KERNEL_DATA;
    // SAFETY: the VMCS is current and was set up by `init`; every field of
    // the host's state names what the kernel uses right now. Interrupts are
    // off, so nothing runs between the switches. CR2 only matters inside
    // the page fault handler, which reads it before anything else.
    let refused = unsafe {
        if s.clear_buffers {
            asm!("verw [{}]", in(reg) &data, options(nostack));
        }
        asm!("mov cr2, {}", in(reg) x.cr2, options(nostack, preserves_flags));
        let refused = foddi_vmx_run(&mut inner.gprs, x.launched as u64) != 0;
        asm!("mov {}, cr2", out(reg) x.cr2, options(nomem, nostack, preserves_flags));
        refused
    };
    inner.fpu.save();
    inner.host_fpu.restore();
    if refused {
        // The host's state was never touched.
        return Exit {
            reason: ENTRY_FAILED,
            qualification: vmread(INSTRUCTION_ERROR),
            ..Exit::default()
        };
    }
    host.load();
    let mut e = Exit {
        reason: vmread(EXIT_REASON) as u32,
        qualification: vmread(QUALIFICATION),
        event: vmread(EXIT_EVENT) | vmread(EXIT_EVENT_ERROR) << 32,
        insn_len: vmread(EXIT_INSN_LEN),
        guest_physical: 0,
    };
    if e.reason & ENTRY_FAILED != 0 {
        x.event = 0;
        return e;
    }
    x.launched = true;
    // An event interrupted by the exit is delivered again next time.
    let vectoring = vmread(VECTORING);
    x.event = 0;
    if vectoring & EVENT_VALID != 0 {
        x.event = vectoring & EVENT_BITS | vmread(VECTORING_ERROR) << 32;
        x.event_len = e.insn_len as u32;
    }
    match e.reason {
        R_EPT_VIOLATION => e.guest_physical = vmread(GUEST_PHYSICAL),
        R_EXCEPTION if e.event & 0x7ff == NMI_EVENT => {
            // It was the host's, and the exit took it: raise it again.
            // SAFETY: the vector's gate is the NMI handler's.
            unsafe { asm!("int 2", options(nostack)) };
        }
        _ => {}
    }
    e
}

/// Queues an exception for the guest. In real mode there is no error code.
fn raise(x: &mut Extra, vector: u64, error: bool) {
    let error = error && vmread(GUEST_CR0) & CR0_PE != 0;
    x.event = EVENT_VALID | FAULT | vector | if error { EVENT_ERROR } else { 0 };
}

/// Handles an exit that the guest does not notice and the monitor does not
/// need to know about. False for the others.
fn handle(e: &Exit, inner: &mut VcpuInner) -> bool {
    let x = &mut inner.vmx;
    match e.reason {
        // The two exceptions intercepted against endless loops: the guest
        // gets them back. If one came up while another event was being
        // delivered, that one is dropped: only a guest that does this to
        // itself on purpose gets here.
        R_EXCEPTION if matches!(e.event & 0xff, DB | AC) => {
            if e.event & 0xff == DB {
                let mut dr6: u64;
                // SAFETY: DR6 is the guest's (the host uses no
                // breakpoints); bits 0-3, 13 and 14 say what happened and
                // the rest have fixed values.
                unsafe {
                    asm!("mov {}, dr6", out(reg) dr6, options(nomem, nostack));
                    dr6 = dr6 & !0xf | e.qualification & 0x600f | 0xffff_0ff0;
                    asm!("mov dr6, {}", in(reg) dr6, options(nomem, nostack));
                }
                // The handler can use the debug registers (GD).
                vmwrite(GUEST_DR7, vmread(GUEST_DR7) & !(1 << 13));
            }
            x.event = e.event & (EVENT_BITS | !0xffff_ffff);
            x.event_len = e.insn_len as u32;
            true
        }
        // A move that changes a bit the guest only has a copy of (no other
        // write of CR0 or CR4 exits): change the copy and let it run again,
        // now without an exit.
        R_CR_ACCESS => {
            let register = (e.qualification >> 8 & 0xf) as usize;
            let value = if register == 4 { vmread(GUEST_RSP) } else { inner.gprs.0[register] };
            match e.qualification & 0x3f {
                0 if value & CR0_NW == 0 || value & CR0_CD != 0 => {
                    let rest = vmread(CR0_SHADOW) & !CR0_OWNED;
                    vmwrite(CR0_SHADOW, rest | value & CR0_OWNED);
                }
                // CPUID says that there is no VMX to turn on.
                0 | 4 => raise(x, GP, true),
                _ => return false,
            }
            true
        }
        // Instructions of features that CPUID does not report.
        R_GETSEC | R_VMCLEAR..=R_VMXON | R_MWAIT | R_MONITOR | R_INVEPT | R_INVVPID | R_XSETBV => {
            raise(x, UD, false);
            true
        }
        _ => false,
    }
}

/// Runs the guest until an exit for the monitor (see `Vcpu::run`).
/// `shared`: its machine has other virtual CPUs.
pub fn run(
    vmcs: u64,
    inner: &mut VcpuInner,
    regs: &mut [u64; RUN_WORDS],
    stop: Option<&crate::ipc::Notification>,
    shared: bool,
    host_interrupts: &mut u64,
) -> Result<(), ()> {
    if inner.vmx.impossible {
        regs[run::REASON] = exit::FAILED;
        regs[run::HW_CODE] = 0;
        return Ok(());
    }
    let s = setup();
    if regs[run::INJECT] & EVENT_VALID != 0 && inner.vmx.event == 0 {
        inner.vmx.event = regs[run::INJECT] & (EVENT_BITS | !0xffff_ffff);
    }
    let mut primary = s.primary;
    if shared {
        // A processor that spins waits for another one, which may need this
        // CPU to get there.
        primary |= P_PAUSE;
    }
    if regs[run::REQUEST] & 1 != 0 {
        primary |= P_INTERRUPT_WINDOW;
    }
    with_vmcs(vmcs, || {
        vmwrite(PRIMARY, primary as u64);
        let long = vmread(GUEST_EFER) & EFER_LMA != 0;
        vmwrite(ENTRY_CONTROLS, (s.entry | if long { N_LONG_MODE } else { 0 }) as u64);
        if vmread(GUEST_RIP) != regs[run::RIP] {
            // The monitor carried out an instruction: the shadow of an STI
            // or a move to SS before it is over.
            vmwrite(INTERRUPTIBILITY, vmread(INTERRUPTIBILITY) & !0b11);
        }
        vmwrite(GUEST_RIP, regs[run::RIP]);
        vmwrite(GUEST_RSP, inner.gprs.0[4]);
        vmwrite(GUEST_RFLAGS, regs[run::RFLAGS] | 2);
    });

    enum Next {
        Host,
        Yield,
        Again,
        Monitor,
    }
    let e = loop {
        let (e, next) = with_vmcs(vmcs, || {
            let e = enter(&s, inner);
            let next = match e.reason {
                R_INTERRUPT => Next::Host,
                R_EXCEPTION if e.event & 0x7ff == NMI_EVENT => Next::Host,
                R_PAUSE => {
                    vmwrite(GUEST_RIP, vmread(GUEST_RIP) + e.insn_len);
                    vmwrite(INTERRUPTIBILITY, vmread(INTERRUPTIBILITY) & !0b11);
                    Next::Yield
                }
                _ if handle(&e, inner) => Next::Again,
                _ => Next::Monitor,
            };
            (e, next)
        });
        match next {
            // The host interrupt was taken when interrupts came back on.
            Next::Host => *host_interrupts += 1,
            Next::Yield => crate::sched::yield_now(),
            Next::Again => continue,
            Next::Monitor => break e,
        }
        if crate::sched::current_killed() {
            // The thread ends on its way out of the system call.
            regs[run::INFO0] = 0;
            break Exit { reason: R_INTERRUPT, ..e };
        }
        if let Some(n) = stop {
            let bits = n.take();
            if bits != 0 {
                regs[run::INFO0] = bits;
                break Exit { reason: R_INTERRUPT, ..e };
            }
        }
    };

    let (rip, rflags, blocking) = with_vmcs(vmcs, || {
        inner.gprs.0[4] = vmread(GUEST_RSP);
        (vmread(GUEST_RIP), vmread(GUEST_RFLAGS), vmread(INTERRUPTIBILITY) & 0b11 != 0)
    });
    regs[run::RIP] = rip;
    regs[run::RFLAGS] = rflags;
    regs[run::HW_CODE] = e.reason as u64;
    regs[run::NEXT_RIP] = 0;
    regs[run::INSN] = 0;
    regs[run::INSN + 1] = 0;
    regs[run::GUEST_INT_STATE] = (rflags >> 9) & 1
        | (blocking as u64) << 1
        | ((inner.vmx.event & EVENT_VALID != 0) as u64) << 2;
    let after = rip + e.insn_len;
    let q = e.qualification;
    let reason = match e.reason {
        R_INTERRUPT => exit::NOTIFIED,
        R_IO => {
            // Bits 0-2 size - 1, 3 IN, 4 string, 5 rep, 16-31 port.
            regs[run::INFO0] = q >> 16 & 0xffff
                | ((q & 7) + 1) << 16
                | (q >> 3 & 1) << 24
                | (q >> 4 & 1) << 25
                | (q >> 5 & 1) << 26;
            regs[run::NEXT_RIP] = after;
            exit::IO
        }
        R_EPT_VIOLATION => {
            // Bits 0-2 read, write, fetch; 3-5 what the page allows. Told
            // like a page fault's error code, as AMD-V does.
            regs[run::INFO0] = e.guest_physical;
            regs[run::INFO1] =
                (q >> 3 & 7 != 0) as u64 | (q >> 1 & 1) << 1 | 1 << 2 | (q >> 2 & 1) << 4;
            regs[run::INFO2] = 0;
            exit::MMIO
        }
        R_HLT => exit::HLT,
        R_TRIPLE_FAULT => exit::SHUTDOWN,
        R_INTERRUPT_WINDOW => exit::INTERRUPT_WINDOW,
        R_CPUID | R_RDMSR | R_WRMSR | R_VMCALL => {
            regs[run::NEXT_RIP] = after;
            match e.reason {
                R_CPUID => exit::CPUID,
                R_RDMSR => exit::MSR_READ,
                R_WRMSR => exit::MSR_WRITE,
                _ => exit::VMMCALL,
            }
        }
        r => {
            regs[run::INFO0] = q;
            regs[run::INFO1] = e.event;
            if r & ENTRY_FAILED != 0 { exit::FAILED } else { exit::UNKNOWN }
        }
    };
    regs[run::REASON] = reason;
    Ok(())
}

const _: () = assert!(PAGE_SIZE == 4096);
