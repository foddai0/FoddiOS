//! Virtual machines: wrappers for the hardware virtualization system calls
//! (64-69, `docs/abi/syscalls.md`, ADR-0015).
//!
//! A virtual machine monitor creates a VM, maps memory objects into its
//! guest-physical address space, creates virtual CPUs and runs them. Each
//! `vcpu_run` returns at an exit the monitor handles (port and MMIO
//! accesses, HLT, CPUID, MSRs...), with the guest registers in [`Run`].

use crate::ipc::Handle;
use crate::syscall::*;

pub const HV_INFO: u64 = 64;
pub const VM_CREATE: u64 = 65;
pub const VM_MAP: u64 = 66;
pub const VCPU_CREATE: u64 = 67;
pub const VCPU_RUN: u64 = 68;
pub const VCPU_STATE: u64 = 69;

/// `hv_info` bits.
pub const INFO_SVM: u64 = 1 << 0;
pub const INFO_VMX: u64 = 1 << 1;
pub const INFO_USABLE: u64 = 1 << 2;
pub const INFO_NRIP: u64 = 1 << 3;
pub const INFO_DECODE_ASSISTS: u64 = 1 << 4;

/// `vm_map` flag: the guest may only read the memory.
pub const MAP_READ_ONLY: u64 = 1 << 0;

/// Exit reasons.
pub mod exit {
    pub const IO: u64 = 1;
    pub const MMIO: u64 = 2;
    pub const HLT: u64 = 3;
    pub const SHUTDOWN: u64 = 4;
    pub const CPUID: u64 = 5;
    pub const MSR_READ: u64 = 6;
    pub const MSR_WRITE: u64 = 7;
    pub const NOTIFIED: u64 = 8;
    pub const VMMCALL: u64 = 9;
    pub const INTERRUPT_WINDOW: u64 = 10;
    pub const FAILED: u64 = 0xfe;
    pub const UNKNOWN: u64 = 0xff;
}

/// General-purpose register indices in [`Run::gprs`].
pub mod reg {
    pub const RAX: usize = 0;
    pub const RCX: usize = 1;
    pub const RDX: usize = 2;
    pub const RBX: usize = 3;
    pub const RSP: usize = 4;
    pub const RBP: usize = 5;
    pub const RSI: usize = 6;
    pub const RDI: usize = 7;
}

/// The run record exchanged with `vcpu_run` (32 words).
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct Run {
    pub gprs: [u64; 16],
    pub rip: u64,
    pub rflags: u64,
    pub reason: u64,
    /// Reason-specific details. IO: port | size << 16 | in << 24 |
    /// string << 25 | rep << 26. MMIO: guest-physical address in `info[0]`,
    /// fault code in `info[1]` (bit 1 write), instruction length in `info[2]`.
    /// NOTIFIED: the notification bits.
    pub info: [u64; 3],
    pub hw_code: u64,
    /// Address of the next instruction, when the hardware gives it (0 if not).
    pub next_rip: u64,
    /// Instruction bytes (MMIO, with decode assists).
    pub insn: [u8; 16],
    /// Event to inject on entry: bit 31 valid, bits 0-7 vector, 8-10 type
    /// (0 external interrupt, 3 exception), bit 11 error code valid,
    /// error code in bits 32-63. Cleared by the caller after use.
    pub inject: u64,
    /// Bit 0: exit with INTERRUPT_WINDOW once the guest can take an interrupt.
    pub request: u64,
    /// Host interrupts taken while the guest ran during this call.
    pub host_interrupts: u64,
    /// Bit 0 guest IF, bit 1 interrupt shadow, bit 2 an event is still pending.
    pub guest_int_state: u64,
    pub reserved: [u64; 2],
}

/// Guest system state for `vcpu_get_state`/`vcpu_set_state` (32 words).
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct SystemState {
    pub cr0: u64,
    pub cr2: u64,
    pub cr3: u64,
    pub cr4: u64,
    pub efer: u64,
    /// ES, CS, SS, DS, FS, GS, LDTR, TR.
    pub segments: [Segment; 8],
    pub gdtr_base: u64,
    pub gdtr_limit: u64,
    pub idtr_base: u64,
    pub idtr_limit: u64,
    pub dr7: u64,
    pub pat: u64,
    pub reserved: [u64; 5],
}

/// A segment register. `attrib` packs descriptor bits 40-47 (type, S, DPL,
/// P) in bits 0-7 and bits 52-55 (AVL, L, D/B, G) in bits 8-11.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct Segment {
    pub word: u64,
    pub base: u64,
}

impl Segment {
    pub const fn new(selector: u16, attrib: u16, limit: u32, base: u64) -> Segment {
        Segment { word: selector as u64 | (attrib as u64) << 16 | (limit as u64) << 32, base }
    }
}

pub mod seg {
    pub const ES: usize = 0;
    pub const CS: usize = 1;
    pub const SS: usize = 2;
    pub const DS: usize = 3;
    pub const FS: usize = 4;
    pub const GS: usize = 5;
    pub const LDTR: usize = 6;
    pub const TR: usize = 7;
}

fn result(r: i64) -> Result<u64, i64> {
    if r < 0 { Err(r) } else { Ok(r as u64) }
}

/// What the processor offers (`INFO_*` bits).
pub fn hv_info() -> u64 {
    syscall0(HV_INFO) as u64
}

/// Creates a VM (needs the hypervisor capability).
pub fn vm_create(hypervisor: Handle) -> Result<Handle, i64> {
    result(syscall1(VM_CREATE, hypervisor as u64)).map(|h| h as Handle)
}

/// Maps a whole memory object at guest-physical `gpa` (page-aligned).
pub fn vm_map(vm: Handle, mem: Handle, gpa: u64, flags: u64) -> Result<(), i64> {
    result(syscall3(VM_MAP, vm as u64, mem as u64, gpa | flags)).map(|_| ())
}

pub fn vcpu_create(vm: Handle) -> Result<Handle, i64> {
    result(syscall1(VCPU_CREATE, vm as u64)).map(|h| h as Handle)
}

/// Runs the vCPU until an exit. With `stop`, the call also returns
/// (reason NOTIFIED) once that notification is signalled.
pub fn vcpu_run(vcpu: Handle, run: &mut Run, stop: Option<Handle>) -> Result<(), i64> {
    let stop = stop.map_or(u64::MAX, |h| h as u64);
    result(syscall3(VCPU_RUN, vcpu as u64, run as *mut Run as u64, stop)).map(|_| ())
}

pub fn vcpu_get_state(vcpu: Handle) -> Result<SystemState, i64> {
    let mut s = SystemState::default();
    result(syscall3(VCPU_STATE, vcpu as u64, &mut s as *mut SystemState as u64, 0))?;
    Ok(s)
}

pub fn vcpu_set_state(vcpu: Handle, s: &SystemState) -> Result<(), i64> {
    result(syscall3(VCPU_STATE, vcpu as u64, s as *const SystemState as u64, 1)).map(|_| ())
}

const _: () = assert!(core::mem::size_of::<Run>() == 32 * 8);
const _: () = assert!(core::mem::size_of::<SystemState>() == 32 * 8);
