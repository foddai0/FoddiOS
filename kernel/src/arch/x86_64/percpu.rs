//! Data of each processor (ADR-0141, step 2).
//!
//! Every CPU has one [`PerCpu`] block, and its `IA32_KERNEL_GS_BASE` MSR
//! points at it. The kernel keeps the user's GS base loaded in kernel mode
//! (Windows programs keep their TEB there), so the block is reached in two
//! ways: the `syscall` entry stubs use `swapgs` around their first
//! instructions, with interrupts off, and Rust code reads the MSR
//! ([`this`]). Nothing leaves the two GS bases swapped.

use super::gdt::Tss;
use core::sync::atomic::{AtomicPtr, AtomicU64, Ordering};

const IA32_GS_BASE: u32 = 0xc000_0101;
const IA32_KERNEL_GS_BASE: u32 = 0xc000_0102;

/// Offsets used by the `syscall` entry stubs.
pub const USER_RSP: usize = 0;
pub const KERNEL_RSP: usize = 8;

#[repr(C)]
pub struct PerCpu {
    /// Scratch slot for the user stack pointer during `syscall` entry.
    user_rsp: AtomicU64,
    /// Kernel stack top of the thread running on this CPU.
    kernel_rsp: AtomicU64,
    /// 0 for the bootstrap processor, then 1, 2, ... in start order.
    pub index: u32,
    /// This CPU's TSS (its ring-0 stack and interrupt stacks).
    tss: AtomicPtr<Tss>,
}

/// The bootstrap processor's block: a static, since it is installed
/// before the heap exists.
static BSP: PerCpu = PerCpu {
    user_rsp: AtomicU64::new(0),
    kernel_rsp: AtomicU64::new(0),
    index: 0,
    tss: AtomicPtr::new(core::ptr::null_mut()),
};

const _: () = assert!(core::mem::offset_of!(PerCpu, user_rsp) == USER_RSP);
const _: () = assert!(core::mem::offset_of!(PerCpu, kernel_rsp) == KERNEL_RSP);

/// Gives the bootstrap processor its block. Called once, early, with
/// interrupts off.
pub fn install_bsp(tss: *mut Tss) {
    BSP.tss.store(tss, Ordering::Relaxed);
    super::syscall::write_msr(IA32_KERNEL_GS_BASE, &BSP as *const PerCpu as u64);
}

/// Gives an application processor its block (on the heap). Called once
/// per CPU, with interrupts off, before the CPU runs any thread.
pub fn install(index: u32, tss: *mut Tss) {
    use alloc::boxed::Box;
    let block = Box::leak(Box::new(PerCpu {
        user_rsp: AtomicU64::new(0),
        kernel_rsp: AtomicU64::new(0),
        index,
        tss: AtomicPtr::new(tss),
    }));
    super::syscall::write_msr(IA32_KERNEL_GS_BASE, block as *const PerCpu as u64);
}

/// The block of the CPU this code runs on. The caller must not move to
/// another CPU while it uses the result: true with interrupts off, and for
/// every field fixed at creation.
///
/// An NMI or a machine check can arrive between the two `swapgs` of a
/// `syscall` entry stub. The two bases are swapped there: the MSR holds
/// the user's GS base, and GS the block. Every block is in the kernel half
/// and every user base in the lower half, so the sign bit tells the two
/// cases apart.
pub fn this() -> &'static PerCpu {
    let mut at = super::syscall::read_msr(IA32_KERNEL_GS_BASE);
    if at >> 63 == 0 {
        at = super::syscall::read_msr(IA32_GS_BASE);
    }
    // SAFETY: `install_bsp` or `install` put a static or leaked block
    // (both in the kernel half) there before this CPU ran anything that
    // calls `this`; inside the `swapgs` window it is in IA32_GS_BASE.
    unsafe { &*(at as *const PerCpu) }
}

impl PerCpu {
    /// Records the kernel stack of the thread about to run here, for the
    /// `syscall` entry path and for interrupts from ring 3 (TSS.RSP0).
    pub fn set_kernel_stack(&self, top: u64) {
        self.kernel_rsp.store(top, Ordering::Relaxed);
        let tss = self.tss.load(Ordering::Relaxed);
        // SAFETY: the TSS was set up by `gdt` for this CPU alone and lives
        // as long as the kernel; only this CPU writes it, with interrupts
        // off (the scheduler's lock), and the CPU reads RSP0 only on a
        // privilege change.
        unsafe { (*tss).rsp[0] = top };
    }

    pub fn tss_base(&self) -> u64 {
        self.tss.load(Ordering::Relaxed) as u64
    }
}
