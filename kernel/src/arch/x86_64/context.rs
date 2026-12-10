//! Thread context switching.

use core::arch::{asm, global_asm, naked_asm};

/// Saves the callee-saved registers and RFLAGS of the current thread on its
/// stack, stores its stack pointer in `*old_rsp`, then switches to the stack
/// `new_rsp` and restores the registers saved there.
///
/// # Safety
/// `new_rsp` must point to a stack prepared by [`init_stack`] or saved by a
/// previous call to this function, and `old_rsp` must be writable.
#[unsafe(naked)]
pub unsafe extern "C" fn switch_context(old_rsp: *mut u64, new_rsp: u64) {
    naked_asm!(
        "push rbp",
        "push rbx",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "pushfq",
        "mov [rdi], rsp",
        "mov rsp, rsi",
        "popfq",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbx",
        "pop rbp",
        "ret",
    );
}

// First code run by a new thread: `switch_context` "returns" here with the
// entry function in r12 and its argument in r13.
global_asm!(
    ".global thread_trampoline",
    "thread_trampoline:",
    "mov rdi, r12",
    "mov rsi, r13",
    "call {start}",
    "ud2",
    start = sym crate::sched::thread_start,
);

unsafe extern "C" {
    fn thread_trampoline();
}

/// Prepares a fresh stack so that switching to it calls
/// `entry(arg)` through [`crate::sched::thread_start`].
/// Returns the initial saved stack pointer.
///
/// # Safety
/// `stack_top` must be the 16-byte aligned top of a mapped, unused stack.
pub unsafe fn init_stack(stack_top: u64, entry: u64, arg: u64) -> u64 {
    let frame: [u64; 8] = [
        0x2,   // RFLAGS: interrupts disabled until `thread_start` enables them.
        0,     // r15
        0,     // r14
        arg,   // r13
        entry, // r12
        0,     // rbx
        0,     // rbp
        thread_trampoline as *const () as u64,
    ];
    // After `ret` pops the trampoline address, RSP is `stack_top - 16`:
    // 16-byte aligned, as the System V ABI requires before a `call`.
    let rsp = stack_top - 16 - (frame.len() as u64) * 8;
    // SAFETY: the caller guarantees the stack is mapped and unused.
    unsafe { core::ptr::copy_nonoverlapping(frame.as_ptr(), rsp as *mut u64, frame.len()) };
    rsp
}

/// Returns true if interrupts are enabled on this CPU.
pub fn interrupts_enabled() -> bool {
    let flags: u64;
    // SAFETY: reading RFLAGS has no side effects.
    unsafe { asm!("pushfq", "pop {}", out(reg) flags, options(nomem, preserves_flags)) };
    flags & (1 << 9) != 0
}

/// Disables interrupts and returns whether they were enabled before.
pub fn disable_interrupts() -> bool {
    let was_enabled = interrupts_enabled();
    if was_enabled {
        // SAFETY: disabling interrupts is always allowed in ring 0.
        unsafe { asm!("cli", options(nostack)) };
    }
    was_enabled
}

/// Re-enables interrupts if `was_enabled` (from [`disable_interrupts`]).
pub fn restore_interrupts(was_enabled: bool) {
    if was_enabled {
        // SAFETY: interrupts were enabled before the matching disable.
        unsafe { asm!("sti", options(nostack)) };
    }
}

/// Runs `f` with interrupts disabled, restoring the previous state afterwards.
pub fn without_interrupts<R>(f: impl FnOnce() -> R) -> R {
    let was_enabled = interrupts_enabled();
    if was_enabled {
        // SAFETY: disabling interrupts is always allowed in ring 0.
        unsafe { asm!("cli", options(nostack)) };
    }
    let result = f();
    if was_enabled {
        // SAFETY: interrupts were enabled before.
        unsafe { asm!("sti", options(nostack)) };
    }
    result
}
