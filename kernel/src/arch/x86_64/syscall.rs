//! `syscall` / `sysret` entry path and the jump to user mode.
//!
//! The `syscall` instruction does not switch stacks, so the entry stub swaps
//! to the current thread's kernel stack, whose top the scheduler keeps in
//! [`set_kernel_stack`]. Both the slot for the user stack pointer and that
//! top are in this CPU's [`super::percpu::PerCpu`] block, reached with
//! `swapgs` for the first instructions only (ADR-0141).

use super::gdt::{KERNEL_CODE, USER_CODE, USER_DATA};
use core::arch::{asm, global_asm};

const IA32_EFER: u32 = 0xc000_0080;
const IA32_STAR: u32 = 0xc000_0081;
const IA32_LSTAR: u32 = 0xc000_0082;
const IA32_CSTAR: u32 = 0xc000_0083;
const IA32_FMASK: u32 = 0xc000_0084;
const IA32_FS_BASE: u32 = 0xc000_0100;
const IA32_GS_BASE: u32 = 0xc000_0101;

/// Registers saved by `syscall_entry`, in stack order.
#[repr(C)]
pub struct SyscallFrame {
    pub rax: u64,
    pub r9: u64,
    pub r8: u64,
    pub r10: u64,
    pub rdx: u64,
    pub rsi: u64,
    pub rdi: u64,
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    pub rbx: u64,
    pub rbp: u64,
    pub user_rflags: u64,
    pub user_rip: u64,
    pub user_rsp: u64,
}

global_asm!(
    ".global syscall_entry",
    "syscall_entry:",
    // Interrupts are off here (FMASK clears IF), so nothing runs while
    // GS holds this CPU's block; the second `swapgs` gives the user's GS
    // back before anything else.
    "swapgs",
    "mov gs:[{user_rsp}], rsp",
    "mov rsp, gs:[{kernel_rsp}]",
    "push qword ptr gs:[{user_rsp}]",
    "swapgs",
    "push rcx", // User RIP.
    "push r11", // User RFLAGS.
    "push rbp",
    "push rbx",
    "push r12",
    "push r13",
    "push r14",
    "push r15",
    "push rdi",
    "push rsi",
    "push rdx",
    "push r10",
    "push r8",
    "push r9",
    "push rax",
    "mov rdi, rsp",
    "cld",
    "call {dispatch}",
    // Interrupts must stay off from here until `sysretq`: once RSP holds the
    // user stack, an interrupt would push its frame onto it.
    "cli",
    "pop rax",
    "pop r9",
    "pop r8",
    "pop r10",
    "pop rdx",
    "pop rsi",
    "pop rdi",
    "pop r15",
    "pop r14",
    "pop r13",
    "pop r12",
    "pop rbx",
    "pop rbp",
    "pop r11",
    "pop rcx",
    "pop rsp",
    "sysretq",
    dispatch = sym crate::syscall::dispatch,
    user_rsp = const super::percpu::USER_RSP,
    kernel_rsp = const super::percpu::KERNEL_RSP,
);

// `syscall` from 32-bit code (AMD processors only; Intel's raise #UD,
// which reaches the program as a fault). FoddiOS has no 32-bit system
// calls: 32-bit code calls the system through 64-bit thunks, so the
// process is ended. The stack is switched first, as above.
global_asm!(
    ".global syscall32_entry",
    "syscall32_entry:",
    "swapgs",
    "mov gs:[{user_rsp}], rsp",
    "mov rsp, gs:[{kernel_rsp}]",
    "swapgs",
    "and rsp, -16",
    "cld",
    "call {kill}",
    "ud2",
    kill = sym crate::syscall::compat_syscall,
    user_rsp = const super::percpu::USER_RSP,
    kernel_rsp = const super::percpu::KERNEL_RSP,
);

unsafe extern "C" {
    fn syscall_entry();
    fn syscall32_entry();
}

pub(super) fn write_msr(msr: u32, value: u64) {
    // SAFETY: only called with architectural MSRs that exist on x86_64.
    unsafe {
        asm!("wrmsr", in("ecx") msr, in("eax") value as u32, in("edx") (value >> 32) as u32,
            options(nomem, nostack))
    };
}

pub(super) fn read_msr(msr: u32) -> u64 {
    let (lo, hi): (u32, u32);
    // SAFETY: only called with architectural MSRs that exist on x86_64.
    unsafe { asm!("rdmsr", in("ecx") msr, out("eax") lo, out("edx") hi, options(nomem, nostack)) };
    ((hi as u64) << 32) | lo as u64
}

/// Enables the `syscall` instruction.
pub fn init() {
    // EFER.SCE (bit 0): enable syscall/sysret. EFER.NXE (bit 11) is already
    // set by Limine, which uses NX in its page tables.
    write_msr(IA32_EFER, read_msr(IA32_EFER) | 1);
    // STAR[47:32]: kernel CS (SS = CS + 8).
    // STAR[63:48]: base for sysret: CS = base + 16, SS = base + 8 (RPL 3).
    let sysret_base = (USER_DATA & !3) - 8;
    write_msr(IA32_STAR, ((sysret_base as u64 | 3) << 48) | ((KERNEL_CODE as u64) << 32));
    write_msr(IA32_LSTAR, syscall_entry as *const () as u64);
    write_msr(IA32_CSTAR, syscall32_entry as *const () as u64);
    // Clear IF, TF, DF and AC on entry.
    write_msr(IA32_FMASK, (1 << 9) | (1 << 8) | (1 << 10) | (1 << 18));
}

/// Records the kernel stack of the thread about to run, for both the
/// `syscall` entry path and interrupts from ring 3 (TSS.RSP0).
pub fn set_kernel_stack(top: u64) {
    super::percpu::this().set_kernel_stack(top);
}

/// Loads the GS base for the thread about to run. The kernel never uses
/// GS (no `swapgs`), so the user value can stay loaded in kernel mode.
/// `base` must be canonical; callers only pass user addresses.
pub fn set_user_gs_base(base: u64) {
    write_msr(IA32_GS_BASE, base);
}

/// Loads the FS selector and base for the thread about to run. 32-bit
/// code reaches memory through FS only with a usable selector, so FS gets
/// the user data selector (which also resets the base), then the base.
/// The kernel never uses FS. `base` must be canonical.
pub fn set_user_fs_base(base: u64) {
    // SAFETY: USER_DATA is a valid ring-3 data descriptor, which ring 0
    // may load; the kernel does not use FS.
    unsafe { asm!("mov fs, {0:x}", in(reg) USER_DATA as u64, options(nostack, preserves_flags)) };
    write_msr(IA32_FS_BASE, base);
}

/// Drops to ring 3 at `rip` with the stack pointer `rsp` and the four start
/// arguments in `rdi`, `rsi`, `rdx`, `rcx`. Never returns.
///
/// # Safety
/// The active address space must map `rip` and `rsp` as user pages, and the
/// kernel stack of this thread must be registered with [`set_kernel_stack`].
pub unsafe fn enter_user(rip: u64, rsp: u64, args: [u64; 4]) -> ! {
    // SAFETY: builds an interrupt-return frame for ring 3; every general
    // register other than the four arguments is cleared, so no kernel data
    // leaks to user space.
    unsafe {
        asm!(
            "push r8",
            "push r9",
            "push 0x202", // RFLAGS: IF set.
            "push r10",
            "push r11",
            "xor eax, eax",
            "xor ebx, ebx",
            "xor ebp, ebp",
            "xor r8d, r8d",
            "xor r9d, r9d",
            "xor r10d, r10d",
            "xor r11d, r11d",
            "xor r12d, r12d",
            "xor r13d, r13d",
            "xor r14d, r14d",
            "xor r15d, r15d",
            "iretq",
            // Fixed registers: the start arguments must not overlap the
            // registers holding the frame values.
            in("r8") USER_DATA as u64,
            in("r9") rsp,
            in("r10") USER_CODE as u64,
            in("r11") rip,
            in("rdi") args[0],
            in("rsi") args[1],
            in("rdx") args[2],
            in("rcx") args[3],
            options(noreturn),
        )
    }
}
