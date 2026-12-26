//! Structured exception handling (SEH) for x64 programs, from Microsoft's
//! public documentation of the x64 exception handling model ("x64
//! exception handling", the `RUNTIME_FUNCTION` / `UNWIND_INFO` formats)
//! and of the `RtlVirtualUnwind`, `RtlUnwindEx`, `RaiseException` and
//! `__C_specific_handler` interfaces.
//!
//! How it works: every non-leaf function of a program has an entry in the
//! image's exception table (`.pdata`) pointing at its unwind information:
//! how its prolog changed the stack and registers, and optionally a
//! language handler. `RaiseException` captures the caller's registers and
//! walks the stack frame by frame with [`virtual_unwind`], calling each
//! frame's handler (dispatch phase). A handler that wants to catch the
//! exception calls `RtlUnwindEx`, which walks the same frames again calling
//! the handlers for cleanup (unwind phase) and then resumes execution in
//! the catching frame. This serves C `__try`/`__except`/`__finally`
//! (through [`__C_specific_handler`]) and C++ exceptions of GCC and MinGW
//! (libgcc's handler calls these functions).
//!
//! winrun's own functions have no unwind information. The walk therefore
//! starts from the program frame that raised the exception, and ends at
//! the first address outside the program image (the call from winrun into
//! the program's entry point). Processor exceptions (access violations,
//! division by zero, breakpoints...) come from the kernel's fault handler
//! interface (`fault_entry`) and are dispatched the same way.

#![allow(non_snake_case)]

use core::sync::atomic::Ordering;

use crate::process;
use crate::threads::{self, call_out};

crate::api::exports! {
    RaiseException, RtlCaptureContext, RtlLookupFunctionEntry, RtlVirtualUnwind, RtlUnwindEx,
    RtlUnwind, RtlRestoreContext, SetUnhandledExceptionFilter, UnhandledExceptionFilter,
    __C_specific_handler, RaiseFailFastException,
}

// ---- Structures ------------------------------------------------------------

/// `CONTEXT` (x64): 0x4d0 bytes, 16-byte aligned. Only the fields used
/// here have accessors; offsets are those of the documented layout.
#[repr(C, align(16))]
#[derive(Clone)]
pub struct Context([u64; 0x4d0 / 8]);

const CTX_RAX: usize = 0x78;
const CTX_RSP: usize = 0x98;
const CTX_RIP: usize = 0xf8;
const CTX_XMM0: usize = 0x1a0;

impl Context {
    /// General register `n` in the unwind-code numbering (RAX, RCX, RDX,
    /// RBX, RSP, RBP, RSI, RDI, R8..R15), which is also the CONTEXT order.
    fn gpr(&self, n: u8) -> u64 {
        self.0[(CTX_RAX + 8 * n as usize) / 8]
    }
    fn set_gpr(&mut self, n: u8, v: u64) {
        self.0[(CTX_RAX + 8 * n as usize) / 8] = v;
    }
    pub fn rsp(&self) -> u64 {
        self.0[CTX_RSP / 8]
    }
    fn set_rsp(&mut self, v: u64) {
        self.0[CTX_RSP / 8] = v;
    }
    pub fn rip(&self) -> u64 {
        self.0[CTX_RIP / 8]
    }
    fn set_rip(&mut self, v: u64) {
        self.0[CTX_RIP / 8] = v;
    }
    fn set_xmm(&mut self, n: u8, v: [u64; 2]) {
        let i = (CTX_XMM0 + 16 * n as usize) / 8;
        self.0[i] = v[0];
        self.0[i + 1] = v[1];
    }
}

/// `EXCEPTION_RECORD` (x64, 0x98 bytes).
#[repr(C)]
pub struct ExceptionRecord {
    pub code: u32,
    pub flags: u32,
    pub record: u64,
    pub address: u64,
    pub count: u32,
    _pad: u32,
    pub info: [u64; 15],
}

impl ExceptionRecord {
    pub(super) fn new(code: u32, flags: u32, count: u32, info: [u64; 15]) -> Self {
        ExceptionRecord { code, flags, record: 0, address: 0, count, _pad: 0, info }
    }
}

/// `DISPATCHER_CONTEXT` (x64).
#[repr(C)]
pub struct DispatcherContext {
    pub control_pc: u64,
    pub image_base: u64,
    pub function_entry: u64,
    establisher_frame: u64,
    pub target_ip: u64,
    context: *mut Context,
    language_handler: u64,
    pub handler_data: u64,
    history_table: u64,
    scope_index: u32,
    _fill: u32,
}

/// `EXCEPTION_POINTERS`.
#[repr(C)]
struct ExceptionPointers {
    record: *mut ExceptionRecord,
    context: *mut Context,
}

// Exception flags.
pub(super) const NONCONTINUABLE: u32 = 0x1;
pub(super) const UNWINDING: u32 = 0x2;
pub(super) const EXIT_UNWIND: u32 = 0x4;
pub(super) const TARGET_UNWIND: u32 = 0x20;

// Handler results (EXCEPTION_DISPOSITION) and filter results.
const CONTINUE_EXECUTION: u32 = 0;
pub(super) const CONTINUE_SEARCH: u32 = 1;
const FILTER_CONTINUE_EXECUTION: i32 = -1;

const STATUS_UNWIND: u32 = 0xc000_0027;
/// The unwind `longjmp` starts; its parameter is the jump buffer.
const STATUS_LONGJUMP: u32 = 0x8000_0026;
/// The exit code of `RaiseFailFastException` without a record.
const STATUS_FAIL_FAST_EXCEPTION: u32 = 0xc000_0602;
const STATUS_NONCONTINUABLE_EXCEPTION: u32 = 0xc000_0025;
const STATUS_INVALID_DISPOSITION: u32 = 0xc000_0026;
/// An unwind whose record carries a callback (`ExceptionInformation[0]`),
/// called on the target frame before execution resumes there; it returns
/// the address to resume at. Visual C++ runs its catch blocks this way.
pub(super) const STATUS_UNWIND_CONSOLIDATE: u32 = 0x8000_0029;

// Unwind information.
const UNW_FLAG_EHANDLER: u32 = 1;
const UNW_FLAG_UHANDLER: u32 = 2;
const UNW_FLAG_CHAININFO: u8 = 4;

type Handler =
    extern "win64" fn(*mut ExceptionRecord, u64, *mut Context, *mut DispatcherContext) -> u32;

// ---- State -----------------------------------------------------------------

/// A dispatch or unwind in progress. Handlers may raise exceptions or
/// unwind again while one runs ("nested" and "collided" in Windows terms).
/// Windows finds the outer operation by walking through its own
/// dispatcher frames, which have unwind information; winrun's do not, so
/// a walk that leaves the program's frames continues from the outer
/// operation recorded here.
#[derive(Clone, Copy)]
pub struct Op {
    dispatch: bool,
    /// The stack pointer of the program frame the operation started from:
    /// once execution resumes above it, the operation is abandoned.
    start_rsp: u64,
    /// For a dispatch: the context of the exception.
    exception: *mut Context,
    /// Where a nested walk continues: for a dispatch the frame after the
    /// one being searched, for an unwind the frame being unwound.
    resume: *const Context,
    /// The dispatcher context of the handler being called.
    dc: *const DispatcherContext,
}

const MAX_OPS: usize = 32;

/// The dispatches and unwinds in progress on one thread.
pub struct State {
    ops: [Op; MAX_OPS],
    count: usize,
}

impl State {
    pub const NEW: State = State { ops: [NO_OP; MAX_OPS], count: 0 };
}

/// The filter set by `SetUnhandledExceptionFilter`.
static FILTER: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

const NO_OP: Op = Op {
    dispatch: false,
    start_rsp: 0,
    exception: core::ptr::null_mut(),
    resume: core::ptr::null(),
    dc: core::ptr::null(),
};

fn state() -> &'static mut State {
    // Per thread; no caller keeps the reference across a call into the
    // program.
    &mut threads::current().seh
}

/// Starts an operation; returns its index.
fn push_op(op: Op) -> usize {
    let s = state();
    if s.count == MAX_OPS {
        fatal(STATUS_INVALID_DISPOSITION, 0);
    }
    s.ops[s.count] = op;
    s.count += 1;
    s.count - 1
}

fn op(i: usize) -> &'static mut Op {
    &mut state().ops[i]
}

/// Execution resumes in the program frame whose stack pointer is `rsp`:
/// the operations started from deeper frames are over.
fn resume_at(rsp: u64) {
    let s = state();
    let mut n = 0;
    for i in 0..s.count {
        if s.ops[i].start_rsp > rsp {
            s.ops[n] = s.ops[i];
            n += 1;
        }
    }
    s.count = n;
    super::cxx::resume_at(rsp);
    // The API calls made from the abandoned frames never return, and the
    // program runs again: without the winrun lock.
    threads::resume_at(rsp);
}

/// A walk left the program's frames: continues with the operation below
/// `level`, if any. Returns its resume context and, for an unwind, the
/// scope index its handler had reached.
fn outer(level: &mut usize) -> Option<(Context, Option<u32>)> {
    while *level > 0 {
        *level -= 1;
        let o = *op(*level);
        if o.resume.is_null() {
            continue;
        }
        // SAFETY: the outer operation's frames are below ours on the stack
        // and still live; it set these pointers before calling a handler.
        let ctx = unsafe { (*o.resume).clone() };
        let scope =
            if o.dispatch || o.dc.is_null() { None } else { Some(unsafe { (*o.dc).scope_index }) };
        return Some((ctx, scope));
    }
    None
}

// ---- Memory of the program -------------------------------------------------

/// Reads a value from the program's memory (its image or stack).
pub(super) fn read<T: Copy>(addr: u64) -> T {
    // SAFETY: the addresses come from the program's unwind data and stack,
    // which are mapped while it runs; a bad table faults like it would on
    // Windows.
    unsafe { (addr as *const T).read_unaligned() }
}

/// Whether `pc` is in the program or one of its DLLs.
pub(super) fn in_image(pc: u64) -> bool {
    crate::modules::image_at(pc).is_some()
}

/// A plausible establisher frame: aligned and inside the program stack.
fn on_stack(frame: u64) -> bool {
    let teb = crate::threads::current_teb();
    let base: u64 = read(teb + process::teb::STACK_BASE);
    let limit: u64 = read(teb + process::teb::STACK_LIMIT);
    frame.is_multiple_of(8) && frame < base && frame >= limit
}

// ---- Assembly: capturing and restoring registers ---------------------------

// `winrun_seh_capture`: stores the registers into the CONTEXT at RAX, with
// R11 as the stack pointer and R10 as the instruction pointer to record.
// Called (not jumped to) by the entry stubs below; clobbers R10.
//
// `winrun_RtlCaptureContext(ctx)`: the caller's registers as they are at
// the call; RIP is the return address, RSP the caller's after the return.
//
// `winrun_RaiseException(code, flags, count, args)`: captures the caller
// like RtlCaptureContext into a CONTEXT on its own stack, then calls
// `raise_exception` with that context as fifth argument.
//
// `winrun_RtlUnwindEx(frame, ip, record, value, context, history)` and
// `winrun_RtlUnwind(frame, ip, record, value)`: capture the caller too and
// call `unwind` with the captured context as last argument.
//
// `winrun_RtlRestoreContext(ctx, record)`: loads every register from the
// CONTEXT and continues at its RIP.
core::arch::global_asm!(
    ".global winrun_seh_capture",
    "winrun_seh_capture:",
    "mov qword ptr [rax + 0x78], 0",
    "mov [rax + 0x80], rcx",
    "mov [rax + 0x88], rdx",
    "mov [rax + 0x90], rbx",
    "mov [rax + 0x98], r11",
    "mov [rax + 0xa0], rbp",
    "mov [rax + 0xa8], rsi",
    "mov [rax + 0xb0], rdi",
    "mov [rax + 0xb8], r8",
    "mov [rax + 0xc0], r9",
    "mov [rax + 0xc8], r10",
    "mov [rax + 0xd0], r11",
    "mov [rax + 0xd8], r12",
    "mov [rax + 0xe0], r13",
    "mov [rax + 0xe8], r14",
    "mov [rax + 0xf0], r15",
    "mov [rax + 0xf8], r10",
    "fxsave64 [rax + 0x100]",
    "stmxcsr [rax + 0x34]",
    "mov word ptr [rax + 0x38], cs",
    "mov word ptr [rax + 0x3a], ds",
    "mov word ptr [rax + 0x3c], es",
    "mov word ptr [rax + 0x3e], fs",
    "mov word ptr [rax + 0x40], gs",
    "mov word ptr [rax + 0x42], ss",
    "pushfq",
    "pop r10",
    "mov [rax + 0x44], r10d",
    "mov dword ptr [rax + 0x30], 0x10000f",
    "ret",
    //
    ".global winrun_RtlCaptureContext",
    "winrun_RtlCaptureContext:",
    "mov rax, rcx",
    "lea r11, [rsp + 8]",
    "mov r10, [rsp]",
    "call winrun_seh_capture",
    "ret",
    //
    ".global winrun_RaiseException",
    "winrun_RaiseException:",
    "sub rsp, 0x518",
    "lea rax, [rsp + 0x40]",
    "lea r11, [rsp + 0x520]",
    "mov r10, [rsp + 0x518]",
    "call winrun_seh_capture",
    "lea rax, [rsp + 0x40]",
    "mov [rsp + 0x20], rax",
    "call {raise}",
    "ud2",
    //
    ".global winrun_RtlUnwindEx",
    "winrun_RtlUnwindEx:",
    "sub rsp, 0x518",
    "lea rax, [rsp + 0x40]",
    "lea r11, [rsp + 0x520]",
    "mov r10, [rsp + 0x518]",
    "call winrun_seh_capture",
    "mov rax, [rsp + 0x518 + 0x28]",
    "mov [rsp + 0x20], rax",
    "lea rax, [rsp + 0x40]",
    "mov [rsp + 0x28], rax",
    "call {unwind}",
    "ud2",
    //
    ".global winrun_RtlUnwind",
    "winrun_RtlUnwind:",
    "sub rsp, 0x518",
    "lea rax, [rsp + 0x40]",
    "lea r11, [rsp + 0x520]",
    "mov r10, [rsp + 0x518]",
    "call winrun_seh_capture",
    "mov qword ptr [rsp + 0x20], 0",
    "lea rax, [rsp + 0x40]",
    "mov [rsp + 0x28], rax",
    "call {unwind}",
    "ud2",
    //
    // `winrun_local_unwind(frame, ip)`: `_local_unwind`, an `RtlUnwind`
    // without record or value. A jump keeps the caller's return address.
    ".global winrun_local_unwind",
    "winrun_local_unwind:",
    "xor r8d, r8d",
    "xor r9d, r9d",
    "jmp winrun_RtlUnwind",
    //
    // `winrun_setjmp(buffer, frame)`: `_setjmp`, `_setjmpex` and Visual
    // C++'s `__intrinsic_setjmp(ex)`. Fills the documented `_JUMP_BUFFER`:
    // the frame, the non-volatile registers, the caller's RSP after the
    // return, the return address, MXCSR, the x87 control word and
    // XMM6..XMM15. Called directly (no thunk), so [RSP] is the program's
    // return address.
    ".global winrun_setjmp",
    "winrun_setjmp:",
    "mov [rcx], rdx",
    "mov [rcx + 0x08], rbx",
    "lea rax, [rsp + 8]",
    "mov [rcx + 0x10], rax",
    "mov [rcx + 0x18], rbp",
    "mov [rcx + 0x20], rsi",
    "mov [rcx + 0x28], rdi",
    "mov [rcx + 0x30], r12",
    "mov [rcx + 0x38], r13",
    "mov [rcx + 0x40], r14",
    "mov [rcx + 0x48], r15",
    "mov rax, [rsp]",
    "mov [rcx + 0x50], rax",
    "stmxcsr [rcx + 0x58]",
    "fnstcw [rcx + 0x5c]",
    "movdqu [rcx + 0x60], xmm6",
    "movdqu [rcx + 0x70], xmm7",
    "movdqu [rcx + 0x80], xmm8",
    "movdqu [rcx + 0x90], xmm9",
    "movdqu [rcx + 0xa0], xmm10",
    "movdqu [rcx + 0xb0], xmm11",
    "movdqu [rcx + 0xc0], xmm12",
    "movdqu [rcx + 0xd0], xmm13",
    "movdqu [rcx + 0xe0], xmm14",
    "movdqu [rcx + 0xf0], xmm15",
    "xor eax, eax",
    "ret",
    //
    // `winrun_longjmp(buffer, value)`: captures the caller and calls
    // `long_jump` with the context.
    ".global winrun_longjmp",
    "winrun_longjmp:",
    "sub rsp, 0x518",
    "lea rax, [rsp + 0x40]",
    "lea r11, [rsp + 0x520]",
    "mov r10, [rsp + 0x518]",
    "call winrun_seh_capture",
    "lea r8, [rsp + 0x40]",
    "call {long_jump}",
    "ud2",
    //
    // `winrun_fault_entry(record)`: the kernel resumes the thread here after
    // a CPU exception, with RCX pointing at its fault record and the x87/SSE
    // state untouched. Saves that state into a CONTEXT on the stack and calls
    // `fault_exception` (winrun's code uses no SSE registers before this).
    ".global winrun_fault_entry",
    "winrun_fault_entry:",
    "sub rsp, 0x518",
    "fxsave64 [rsp + 0x140]",
    "stmxcsr [rsp + 0x74]",
    "lea rdx, [rsp + 0x40]",
    "call {fault}",
    "ud2",
    //
    ".global winrun_RtlRestoreContext",
    "winrun_RtlRestoreContext:",
    "mov rax, rcx",
    "fxrstor64 [rax + 0x100]",
    "mov rcx, [rax + 0x80]",
    "mov rdx, [rax + 0x88]",
    "mov rbx, [rax + 0x90]",
    "mov rbp, [rax + 0xa0]",
    "mov rsi, [rax + 0xa8]",
    "mov rdi, [rax + 0xb0]",
    "mov r8, [rax + 0xb8]",
    "mov r9, [rax + 0xc0]",
    "mov r10, [rax + 0xc8]",
    "mov r11, [rax + 0xd0]",
    "mov r12, [rax + 0xd8]",
    "mov r13, [rax + 0xe0]",
    "mov r14, [rax + 0xe8]",
    "mov r15, [rax + 0xf0]",
    "mov rsp, [rax + 0x98]",
    "push qword ptr [rax + 0xf8]",
    "mov rax, [rax + 0x78]",
    "ret",
    raise = sym raise_exception,
    unwind = sym unwind,
    fault = sym fault_exception,
    long_jump = sym long_jump,
);

unsafe extern "win64" {
    #[link_name = "winrun_RtlCaptureContext"]
    fn RtlCaptureContext();
    #[link_name = "winrun_RaiseException"]
    fn RaiseException();
    #[link_name = "winrun_RtlUnwindEx"]
    fn RtlUnwindEx();
    #[link_name = "winrun_RtlUnwind"]
    fn RtlUnwind();
    #[link_name = "winrun_RtlRestoreContext"]
    fn restore_context(ctx: *const Context, record: u64) -> !;
    #[link_name = "winrun_local_unwind"]
    pub(super) fn _local_unwind();
    #[link_name = "winrun_setjmp"]
    pub(super) fn _setjmp();
    #[link_name = "winrun_setjmp"]
    pub(super) fn _setjmpex();
    #[link_name = "winrun_longjmp"]
    pub(super) fn longjmp();
    #[link_name = "winrun_fault_entry"]
    fn fault_entry();
}

/// Asks the kernel to pass the program's CPU exceptions to winrun.
pub fn catch_cpu_exceptions() {
    libfoddi::syscall::set_fault_handler(fault_entry as *const () as u64);
}

/// `RtlRestoreContext`: continues with the registers of `ctx`.
extern "win64" fn RtlRestoreContext(ctx: *const Context, _record: u64) -> ! {
    // SAFETY: the program passed a CONTEXT of one of its frames.
    unsafe { restore_context(ctx, 0) }
}

fn restore(ctx: &Context) -> ! {
    // SAFETY: the context describes a frame of the program that is still
    // on the stack (the raising frame or one of its callers): its stack
    // pointer is above every frame being abandoned.
    unsafe { restore_context(ctx, 0) }
}

// ---- Unwinding one frame ---------------------------------------------------

/// `RtlLookupFunctionEntry`: the `RUNTIME_FUNCTION` of the program or DLL
/// covering `pc`, or 0 (a leaf function, or an address outside them).
pub(super) extern "win64" fn RtlLookupFunctionEntry(
    pc: u64,
    base_out: *mut u64,
    _history: u64,
) -> u64 {
    let Some(image) = crate::modules::image_at(pc) else { return 0 };
    let base = image.base;
    if !base_out.is_null() {
        // SAFETY: the program passed room for the image base.
        unsafe { base_out.write(base) };
    }
    let (rva, size) = image.exceptions;
    let table = base + rva as u64;
    let rel = (pc - base) as u32;
    let (mut lo, mut hi) = (0u64, size as u64 / 12);
    while lo < hi {
        let mid = (lo + hi) / 2;
        let entry = table + mid * 12;
        let (begin, end) = (read::<u32>(entry), read::<u32>(entry + 4));
        if rel < begin {
            hi = mid;
        } else if rel >= end {
            lo = mid + 1;
        } else {
            return entry;
        }
    }
    0
}

/// Undoes the prolog of the function at `entry` (a `RUNTIME_FUNCTION`)
/// for the instruction pointer `pc`: `ctx` becomes the caller's context.
/// Returns the language handler of kind `kind` (`UNW_FLAG_EHANDLER` or
/// `UNW_FLAG_UHANDLER`) and its data, and the establisher frame. A zero
/// `entry` means a leaf function: only the return address is popped.
pub fn virtual_unwind(
    kind: u32,
    base: u64,
    pc: u64,
    entry: u64,
    ctx: &mut Context,
    data: &mut u64,
    frame: &mut u64,
) -> u64 {
    *data = 0;
    if entry == 0 {
        *frame = ctx.rsp();
        let rsp = ctx.rsp();
        ctx.set_rip(read(rsp));
        ctx.set_rsp(rsp + 8);
        return 0;
    }
    let offset = pc.wrapping_sub(base + read::<u32>(entry) as u64);
    let mut info = base + read::<u32>(entry + 8) as u64;
    let mut first = true;
    let mut machine_frame = false;
    let mut prolog_done = true;
    loop {
        // Chained entries describe the rest of the same prolog, which ran
        // in full.
        let at = if first { offset } else { u64::MAX };
        let (flags, done, mframe) = apply_unwind_codes(info, at, ctx, frame, first);
        machine_frame |= mframe;
        if first {
            prolog_done = done;
        }
        first = false;
        if flags & UNW_FLAG_CHAININFO == 0 {
            break;
        }
        let count = read::<u8>(info + 2) as u64;
        let chained = info + 4 + count.next_multiple_of(2) * 2;
        info = base + read::<u32>(chained + 8) as u64;
    }
    if !machine_frame {
        let rsp = ctx.rsp();
        ctx.set_rip(read(rsp));
        ctx.set_rsp(rsp + 8);
    }
    let flags = read::<u8>(info) >> 3;
    if !prolog_done || flags as u32 & kind == 0 {
        return 0;
    }
    let count = read::<u8>(info + 2) as u64;
    let handler_at = info + 4 + count.next_multiple_of(2) * 2;
    *data = handler_at + 4;
    base + read::<u32>(handler_at) as u64
}

/// Applies the unwind codes of one `UNWIND_INFO` for a code offset `at`
/// in the function. Returns the info flags, whether the prolog had run in
/// full, and whether a machine frame was popped (which restores RIP).
fn apply_unwind_codes(
    info: u64,
    at: u64,
    ctx: &mut Context,
    frame: &mut u64,
    primary: bool,
) -> (u8, bool, bool) {
    let b0 = read::<u8>(info);
    let (version, flags) = (b0 & 7, b0 >> 3);
    let prolog = read::<u8>(info + 1) as u64;
    let count = read::<u8>(info + 2) as usize;
    let fr = read::<u8>(info + 3);
    let (freg, foff) = (fr & 15, (fr >> 4) as u64 * 16);
    let in_prolog = at < prolog;
    let code = |i: usize| -> (u64, u8, u8) {
        let at = info + 4 + 2 * i as u64;
        let op = read::<u8>(at + 1);
        (read::<u8>(at) as u64, op & 15, op >> 4)
    };
    let slot16 = |i: usize| read::<u16>(info + 4 + 2 * i as u64) as u64;
    let slot32 = |i: usize| read::<u32>(info + 4 + 2 * i as u64) as u64;
    let slots = |op: u8, op_info: u8| match op {
        1 if op_info == 0 => 2,
        1 => 3,
        4 | 8 => 2,
        5 | 9 => 3,
        6 if version < 2 => 2,
        7 => 3,
        _ => 1,
    };
    // The establisher frame: the frame register minus its offset once the
    // prolog has set it, else the stack pointer.
    let mut uses_fp = freg != 0;
    if uses_fp && in_prolog {
        let mut i = 0;
        uses_fp = false;
        while i < count {
            let (off, op, op_info) = code(i);
            if op == 3 && off <= at {
                uses_fp = true;
            }
            i += slots(op, op_info);
        }
    }
    let establisher = if uses_fp { ctx.gpr(freg) - foff } else { ctx.rsp() };
    if primary {
        *frame = establisher;
    }
    let mut machine_frame = false;
    let mut i = 0;
    while i < count {
        let (off, op, op_info) = code(i);
        let n = slots(op, op_info);
        let executed = !in_prolog || off <= at;
        if executed && !(version >= 2 && op == 6) {
            let rsp = ctx.rsp();
            match op {
                // UWOP_PUSH_NONVOL
                0 => {
                    ctx.set_gpr(op_info, read(rsp));
                    ctx.set_rsp(rsp + 8);
                }
                // UWOP_ALLOC_LARGE
                1 => {
                    let size = if op_info == 0 { slot16(i + 1) * 8 } else { slot32(i + 1) };
                    ctx.set_rsp(rsp + size);
                }
                // UWOP_ALLOC_SMALL
                2 => ctx.set_rsp(rsp + op_info as u64 * 8 + 8),
                // UWOP_SET_FPREG
                3 => ctx.set_rsp(ctx.gpr(freg) - foff),
                // UWOP_SAVE_NONVOL(_FAR)
                4 => ctx.set_gpr(op_info, read(establisher + slot16(i + 1) * 8)),
                5 => ctx.set_gpr(op_info, read(establisher + slot32(i + 1))),
                // UWOP_SAVE_XMM128(_FAR)
                8 => ctx.set_xmm(op_info, read(establisher + slot16(i + 1) * 16)),
                9 => ctx.set_xmm(op_info, read(establisher + slot32(i + 1))),
                // UWOP_PUSH_MACHFRAME
                10 => {
                    let at = rsp + if op_info == 0 { 0 } else { 8 };
                    ctx.set_rip(read(at));
                    ctx.set_rsp(read(at + 24));
                    machine_frame = true;
                }
                _ => {}
            }
        }
        i += n;
    }
    (flags, !in_prolog, machine_frame)
}

extern "win64" fn RtlVirtualUnwind(
    kind: u32,
    base: u64,
    pc: u64,
    entry: u64,
    ctx: *mut Context,
    data: *mut u64,
    frame: *mut u64,
    _pointers: u64,
) -> u64 {
    let (mut d, mut f) = (0, 0);
    // SAFETY: the program passed a CONTEXT.
    let handler = virtual_unwind(kind, base, pc, entry, unsafe { &mut *ctx }, &mut d, &mut f);
    // SAFETY: the program passed room for both values.
    unsafe {
        if !data.is_null() {
            data.write(d);
        }
        if !frame.is_null() {
            frame.write(f);
        }
    }
    handler
}

// ---- Raising and dispatching -----------------------------------------------

/// The body of `RaiseException`: `ctx` holds the caller's registers.
pub(super) extern "win64" fn raise_exception(
    code: u32,
    flags: u32,
    count: u32,
    args: *const u64,
    ctx: *mut Context,
) -> ! {
    threads::ensure_locked();
    // SAFETY: the entry stub passes its CONTEXT, which lives until the
    // stub's frame is abandoned or resumed.
    let ctx = unsafe { &mut *ctx };
    let mut record = ExceptionRecord {
        code,
        flags: flags & NONCONTINUABLE,
        record: 0,
        address: ctx.rip(),
        count: count.min(15),
        _pad: 0,
        info: [0; 15],
    };
    if !args.is_null() {
        for (i, slot) in record.info.iter_mut().enumerate().take(record.count as usize) {
            // SAFETY: the program passed `count` arguments.
            *slot = unsafe { args.add(i).read() };
        }
    }
    dispatch(&mut record, ctx);
    // A handler or the unhandled-exception filter asked to continue.
    resume_at(ctx.rsp());
    restore(ctx)
}

// CPU exception vectors and the exception codes Windows reports for them.
const STATUS_ACCESS_VIOLATION: u32 = 0xc000_0005;
const STATUS_BREAKPOINT: u32 = 0x8000_0003;
const STATUS_SINGLE_STEP: u32 = 0x8000_0004;
const STATUS_DATATYPE_MISALIGNMENT: u32 = 0x8000_0002;
const STATUS_INTEGER_DIVIDE_BY_ZERO: u32 = 0xc000_0094;
const STATUS_INTEGER_OVERFLOW: u32 = 0xc000_0095;
const STATUS_ILLEGAL_INSTRUCTION: u32 = 0xc000_001d;
const STATUS_ARRAY_BOUNDS_EXCEEDED: u32 = 0xc000_008c;
const STATUS_FLOAT_DIVIDE_BY_ZERO: u32 = 0xc000_008e;
const STATUS_FLOAT_INEXACT_RESULT: u32 = 0xc000_008f;
const STATUS_FLOAT_INVALID_OPERATION: u32 = 0xc000_0090;
const STATUS_FLOAT_OVERFLOW: u32 = 0xc000_0091;
const STATUS_FLOAT_UNDERFLOW: u32 = 0xc000_0093;
/// The exit code of a program ended by `__fastfail` (named after its most
/// common cause, a /GS stack cookie check).
pub const STATUS_STACK_BUFFER_OVERRUN: u32 = 0xc000_0409;
/// `__fastfail` is `int 0x29`. The kernel's gate for vector 0x29 is not
/// open to user mode, so the instruction raises a general protection
/// fault whose error code names that IDT entry: (0x29 << 3) | 2.
const FAST_FAIL_ERROR: u64 = (0x29 << 3) | 2;

/// The kernel's fault record (see `docs/abi/syscalls.md`): vector, error
/// code, fault address, RIP, RFLAGS, RSP, then RAX, RBX, RCX, RDX, RSI,
/// RDI, RBP, R8..R15.
const FAULT_REGS: [u8; 15] = [0, 3, 1, 2, 6, 7, 5, 8, 9, 10, 11, 12, 13, 14, 15];

/// A CPU exception in the program: builds its context and exception
/// record as Windows does and dispatches it like `RaiseException`.
extern "win64" fn fault_exception(fault: *const u64, ctx: *mut Context) -> ! {
    // SAFETY: the kernel wrote 22 words there; the context is the entry
    // stub's, whose FPU part it filled.
    let (f, ctx) = unsafe { (core::slice::from_raw_parts(fault, 22), &mut *ctx) };
    // The fault may come from winrun's own code, holding the lock.
    let held = threads::locked_by_me();
    threads::ensure_locked();
    let (vector, error, address, rip) = (f[0], f[1], f[2], f[3]);
    if vector == 13 && error == FAST_FAIL_ERROR {
        // `__fastfail(code)`: the program found its own state corrupt. As
        // on Windows no handler runs; the process ends at once.
        let p = process::get();
        libfoddi::println!(
            "winrun: {}: fast fail (code {}) at {rip:#x}: the program ended itself",
            p.name,
            f[6 + 2]
        );
        process::exit(STATUS_STACK_BUFFER_OVERRUN)
    }
    ctx.0[CTX_RIP / 8] = rip;
    ctx.set_rsp(f[5]);
    for (i, &reg) in FAULT_REGS.iter().enumerate() {
        ctx.set_gpr(reg, f[6 + i]);
    }
    // EFlags (32 bits at 0x44) next to SegSs (0x42); ContextFlags at 0x30.
    let w = &mut ctx.0[0x40 / 8];
    *w = (*w & 0xffff_ffff) | (f[4] & 0xffff_ffff) << 32;
    let w = &mut ctx.0[0x30 / 8];
    *w = (*w & !0xffff_ffff) | 0x10_000f;
    let mut record = ExceptionRecord {
        code: 0,
        flags: 0,
        record: 0,
        address: rip,
        count: 0,
        _pad: 0,
        info: [0; 15],
    };
    record.code = match vector {
        0 => STATUS_INTEGER_DIVIDE_BY_ZERO,
        1 => STATUS_SINGLE_STEP,
        3 => {
            // RIP is past the int3; Windows reports the instruction itself.
            let at = rip.wrapping_sub(1);
            record.address = at;
            ctx.set_rip(at);
            STATUS_BREAKPOINT
        }
        4 => STATUS_INTEGER_OVERFLOW,
        5 => STATUS_ARRAY_BOUNDS_EXCEEDED,
        6 => STATUS_ILLEGAL_INSTRUCTION,
        14 => {
            // Read (0), write (1) or execute (8), and the address.
            record.count = 2;
            record.info[0] = if error & 0x10 != 0 { 8 } else { (error >> 1) & 1 };
            record.info[1] = address;
            STATUS_ACCESS_VIOLATION
        }
        12 | 13 => {
            // A general protection fault: a non-canonical address, as
            // Windows reports it.
            record.count = 2;
            record.info[1] = u64::MAX;
            STATUS_ACCESS_VIOLATION
        }
        17 => STATUS_DATATYPE_MISALIGNMENT,
        16 | 19 => {
            let mxcsr = ctx.0[0x30 / 8] >> 32;
            match mxcsr & 0x3f {
                m if m & 0x4 != 0 => STATUS_FLOAT_DIVIDE_BY_ZERO,
                m if m & 0x8 != 0 => STATUS_FLOAT_OVERFLOW,
                m if m & 0x10 != 0 => STATUS_FLOAT_UNDERFLOW,
                m if m & 0x20 != 0 => STATUS_FLOAT_INEXACT_RESULT,
                _ => STATUS_FLOAT_INVALID_OPERATION,
            }
        }
        _ => STATUS_ILLEGAL_INSTRUCTION,
    };
    // 32-bit code (the kernel's record ends with the code segment): the
    // x86 SEH chain gets it (`seh32`).
    if f[21] == crate::win32::CODE32 {
        let info: alloc::vec::Vec<u32> =
            record.info[..record.count as usize].iter().map(|&v| v as u32).collect();
        crate::seh32::fault(record.code, record.address as u32, &info, f)
    }
    // Code the program wrote and now runs, or runs and now rewrites: the
    // page changes side and the instruction runs again (`memory::fault`).
    if vector == 14 && error & 0x12 != 0 && crate::memory::fault(address, error & 0x10 != 0) {
        if !held {
            threads::unlock();
        }
        restore(ctx);
    }
    if !in_image(rip) {
        // A fault in winrun itself (for example a bad pointer passed to a
        // function it provides): its frames cannot be walked.
        let p = process::get();
        libfoddi::println!(
            "winrun: {}: exception {:#010x} inside winrun at {rip:#x} (address {address:#x})",
            p.name,
            record.code
        );
        // A jump to address 0 or another unmapped place usually came from
        // a call: name the caller, which the return address shows.
        let rsp = ctx.rsp();
        if rsp & 7 == 0 && (0x1_0000..0x7fff_ffff_0000).contains(&rsp) {
            // SAFETY: the faulting thread's stack pointer, which a call
            // just used; the process ends after this read anyway.
            let ret = unsafe { (rsp as *const u64).read() };
            let rva = ret.wrapping_sub(p.image_base);
            libfoddi::println!(
                "winrun: {}: return address {ret:#x} (image offset {rva:#x}{})",
                p.name,
                if in_image(ret) { "" } else { ", not in the program" }
            );
        }
        process::exit(record.code)
    }
    dispatch(&mut record, ctx);
    resume_at(ctx.rsp());
    restore(ctx)
}

/// Offers the exception to the handlers of the frames from `ctx` up the
/// stack. Returns when one asks to continue execution (with `ctx`
/// possibly changed); a handler that catches it unwinds and never returns
/// here. An exception nobody handles ends the program.
fn dispatch(record: &mut ExceptionRecord, ctx: &mut Context) {
    let me = push_op(Op { dispatch: true, start_rsp: ctx.rsp(), exception: ctx, ..NO_OP });
    let mut level = me;
    let mut cur = ctx.clone();
    for _ in 0..10_000 {
        let pc = cur.rip();
        let mut base = 0;
        let entry = RtlLookupFunctionEntry(pc, &mut base, 0);
        if entry == 0 && !in_image(pc) {
            match outer(&mut level) {
                Some((c, _)) => {
                    cur = c;
                    continue;
                }
                None => break,
            }
        }
        let (mut data, mut frame) = (0, 0);
        let handler =
            virtual_unwind(UNW_FLAG_EHANDLER, base, pc, entry, &mut cur, &mut data, &mut frame);
        if !on_stack(frame) {
            break;
        }
        if handler != 0 {
            let mut dc = DispatcherContext {
                control_pc: pc,
                image_base: base,
                function_entry: entry,
                establisher_frame: frame,
                target_ip: 0,
                context: &mut cur,
                language_handler: handler,
                handler_data: data,
                history_table: 0,
                scope_index: 0,
                _fill: 0,
            };
            let o = op(me);
            o.resume = dc.context;
            o.dc = &dc;
            // SAFETY: the language handler named by the program's unwind
            // information, called as Windows does.
            let handler: Handler = unsafe { core::mem::transmute(handler) };
            match call_out(|| handler(record, frame, ctx, &mut dc)) {
                CONTINUE_EXECUTION => {
                    if record.flags & NONCONTINUABLE != 0 {
                        fatal(STATUS_NONCONTINUABLE_EXCEPTION, record.address);
                    }
                    state().count = me;
                    return;
                }
                CONTINUE_SEARCH => {}
                _ => fatal(STATUS_INVALID_DISPOSITION, record.address),
            }
        }
    }
    state().count = me;
    unhandled(record, ctx);
}

/// No handler took the exception: the program's unhandled-exception
/// filter decides, else the program ends with the exception code.
fn unhandled(record: &mut ExceptionRecord, ctx: &mut Context) {
    let filter = FILTER.load(Ordering::Relaxed);
    if filter != 0 {
        // The program's filter often ends the process itself (crash
        // reporters do): say what happened first.
        libfoddi::println!(
            "winrun: {}: exception {:#x} at {:#x} ({}) went to the program's unhandled-exception filter",
            process::get().name,
            record.code,
            record.address,
            place(record.address)
        );
        if record.code == STATUS_ACCESS_VIOLATION && record.count >= 2 {
            let what = match record.info[0] {
                0 => "reading",
                1 => "writing",
                _ => "running code",
            };
            libfoddi::println!(
                "winrun: {}: the access was {what} at {:#x} ({})",
                process::get().name,
                record.info[1],
                describe_memory(record.info[1])
            );
        }
        call_chain(ctx);
        let mut pointers = ExceptionPointers { record, context: ctx };
        // SAFETY: the filter the program set with SetUnhandledExceptionFilter.
        let filter: extern "win64" fn(*mut ExceptionPointers) -> i32 =
            unsafe { core::mem::transmute(filter) };
        if call_out(|| filter(&mut pointers)) == FILTER_CONTINUE_EXECUTION
            && record.flags & NONCONTINUABLE == 0
        {
            return;
        }
    }
    delay_load_report(record);
    call_chain(ctx);
    fatal(record.code, record.address)
}

/// Prints the module and offset of the frames above an unhandled exception,
/// walked with the program's unwind information, for its bug report.
/// What a program's memory is at `addr`, for a report: reserved by
/// VirtualAlloc (and its state), an image, a file mapping, or nothing.
fn describe_memory(addr: u64) -> alloc::string::String {
    if crate::modules::image_at(addr).is_some() {
        return alloc::format!("in {}", place(addr));
    }
    if let Some((_, _, writable)) = crate::mapping::query(addr) {
        return alloc::string::String::from(if writable {
            "a writable file mapping"
        } else {
            "a read-only file mapping"
        });
    }
    match process::get().virt.query(addr) {
        Some((s, _)) if s.committed => alloc::format!("committed, protection {:#x}", s.protect),
        Some(_) => alloc::string::String::from("reserved, not committed"),
        None => alloc::string::String::from("not allocated"),
    }
}

fn call_chain(ctx: &Context) {
    let p = process::get();
    let mut cur = ctx.clone();
    let mut line = alloc::string::String::new();
    for _ in 0..16 {
        let pc = cur.rip();
        if !in_image(pc) {
            break;
        }
        let mut base = 0;
        let entry = RtlLookupFunctionEntry(pc, &mut base, 0);
        let (mut data, mut frame) = (0, 0);
        virtual_unwind(0, base, pc, entry, &mut cur, &mut data, &mut frame);
        if !on_stack(frame) || !in_image(cur.rip()) {
            break;
        }
        let _ = core::fmt::Write::write_fmt(&mut line, format_args!(" {}", place(cur.rip())));
    }
    if !line.is_empty() {
        libfoddi::println!("winrun: {}: called from{line}", p.name);
    }
}

/// `module+0xoffset` for a code address, so that a report names the DLL
/// it is in (the program's own image has its name too).
fn place(addr: u64) -> alloc::string::String {
    let p = process::get();
    if addr >= p.image_base && addr < p.image_base + p.image_size {
        return alloc::format!("{}+{:#x}", p.name, addr - p.image_base);
    }
    match p.dlls.iter().find(|m| addr >= m.base && addr < m.base + m.size) {
        Some(m) => alloc::format!("{}+{:#x}", m.name, addr - m.base),
        None => alloc::format!("{addr:#x}"),
    }
}

/// Exception codes of a delay-load helper (the C++ toolchain's
/// `VcppException(ERROR_SEVERITY_ERROR, ERROR_MOD_NOT_FOUND)` and
/// `(..., ERROR_PROC_NOT_FOUND)`); their first parameter points at a
/// `DelayLoadInfo`.
const DELAY_LOAD_NO_MODULE: u32 = 0xC06D_007E;
const DELAY_LOAD_NO_PROC: u32 = 0xC06D_007F;

/// Names the DLL and function a delay-loaded import failed on, so a
/// missing built-in function shows up as clearly as a missing import.
fn delay_load_report(record: &ExceptionRecord) {
    if !matches!(record.code, DELAY_LOAD_NO_MODULE | DELAY_LOAD_NO_PROC)
        || record.count < 1
        || record.info[0] == 0
    {
        return;
    }
    let info = record.info[0] as *const u64;
    // SAFETY: the helper raised the exception with its DelayLoadInfo
    // (x64 layout: szDll at 24, fImportByName at 32, the name or ordinal
    // at 40), which it keeps on its stack while the exception is handled.
    let (dll, by_name, what) = unsafe {
        (
            info.add(3).read_unaligned(),
            info.add(4).read_unaligned() as u32,
            info.add(5).read_unaligned(),
        )
    };
    if dll == 0 {
        return;
    }
    // SAFETY: NUL-terminated names in the program's delay-import table.
    let dll = unsafe { super::cstr(dll as *const u8) };
    let dll = core::str::from_utf8(dll).unwrap_or("?");
    if by_name != 0 && what != 0 {
        // SAFETY: as above.
        let name = core::str::from_utf8(unsafe { super::cstr(what as *const u8) }).unwrap_or("?");
        libfoddi::println!("winrun: {}: delay-loaded {dll}!{name} is missing", process::get().name);
    } else {
        libfoddi::println!(
            "winrun: {}: delay-loaded {dll} (ordinal {}) is missing",
            process::get().name,
            what as u32
        );
    }
}

fn fatal(code: u32, address: u64) -> ! {
    let p = process::get();
    libfoddi::println!(
        "winrun: {}: unhandled exception {code:#010x} at {address:#x} ({})",
        p.name,
        place(address)
    );
    process::exit(code)
}

// ---- Unwinding to a frame --------------------------------------------------

/// The body of `RtlUnwindEx` and `RtlUnwind`: calls the termination
/// handlers of the frames below `target_frame`, then resumes at
/// `target_ip` in that frame with `value` in RAX. `caller` holds the
/// registers of the function that called it.
pub(super) extern "win64" fn unwind(
    target_frame: u64,
    target_ip: u64,
    record: *mut ExceptionRecord,
    value: u64,
    _scratch: *mut Context,
    caller: *mut Context,
) -> ! {
    threads::ensure_locked();
    // During a dispatch (the last operation is one) the frames to unwind
    // start at the one that raised the exception: the frames above it are
    // winrun's and the handler's, which are abandoned. Otherwise they start
    // at the caller.
    let s = state();
    let (start, mut level) = match s.count {
        n if n > 0 && s.ops[n - 1].dispatch => (s.ops[n - 1].exception, n - 1),
        n => (caller, n),
    };
    // SAFETY: both point at live CONTEXT structures (see above).
    let mut cur = unsafe { (*start).clone() };
    let me = push_op(Op { start_rsp: cur.rsp(), ..NO_OP });
    let mut own = ExceptionRecord {
        code: STATUS_UNWIND,
        flags: 0,
        record: 0,
        // SAFETY: as above.
        address: unsafe { (*caller).rip() },
        count: 0,
        _pad: 0,
        info: [0; 15],
    };
    // SAFETY: the program passed an EXCEPTION_RECORD, or none.
    let record = if record.is_null() { &mut own } else { unsafe { &mut *record } };
    record.flags |= UNWINDING;
    // A `longjmp` ends in the frame that called `setjmp`: the first one
    // whose stack pointer reaches the one in the jump buffer. Compilers
    // disagree on what they pass as its frame (MinGW passes the frame
    // pointer), so the frame value only says that an unwind is wanted.
    let jump = (record.code == STATUS_LONGJUMP && record.count >= 1).then(|| record.info[0]);
    let jump_rsp = jump.map(|b| read::<u64>(b + 0x10));
    let mut target_frame = target_frame;
    if target_frame == 0 {
        record.flags |= EXIT_UNWIND;
    }
    let mut scope = 0;
    for _ in 0..10_000 {
        let pc = cur.rip();
        let mut base = 0;
        let entry = RtlLookupFunctionEntry(pc, &mut base, 0);
        if entry == 0 && !in_image(pc) {
            // Collided with an outer unwind: go on from the frame it was
            // unwinding, where its handler had got to.
            match outer(&mut level) {
                Some((c, sc)) => {
                    cur = c;
                    scope = sc.unwrap_or(0);
                    continue;
                }
                None => break,
            }
        }
        let mut next = cur.clone();
        let (mut data, mut frame) = (0, 0);
        let handler =
            virtual_unwind(UNW_FLAG_UHANDLER, base, pc, entry, &mut next, &mut data, &mut frame);
        if let Some(rsp) = jump_rsp {
            target_frame = if cur.rsp() >= rsp { frame } else { u64::MAX };
        }
        if !on_stack(frame) || (target_frame != 0 && frame > target_frame) {
            break;
        }
        if frame == target_frame {
            record.flags |= TARGET_UNWIND;
        }
        if handler != 0 {
            let mut dc = DispatcherContext {
                control_pc: pc,
                image_base: base,
                function_entry: entry,
                establisher_frame: frame,
                target_ip,
                context: &mut cur,
                language_handler: handler,
                handler_data: data,
                history_table: 0,
                scope_index: scope,
                _fill: 0,
            };
            let o = op(me);
            o.resume = dc.context;
            o.dc = &dc;
            // SAFETY: as in `dispatch`.
            let handler: Handler = unsafe { core::mem::transmute(handler) };
            let cur_ptr = dc.context;
            if call_out(|| handler(record, frame, cur_ptr, &mut dc)) != CONTINUE_SEARCH {
                fatal(STATUS_INVALID_DISPOSITION, pc);
            }
        }
        scope = 0;
        if frame == target_frame {
            cur.set_gpr(0, value);
            cur.set_rip(target_ip);
            if let Some(buffer) = jump {
                load_jump_buffer(&mut cur, buffer);
            }
            if record.code == STATUS_UNWIND_CONSOLIDATE && record.count > 0 {
                // The callback runs on this stack, above the abandoned frames
                // (they stay intact for it). A walk that leaves its code
                // continues at the target frame, not in the operations this
                // unwind ends.
                let o = op(me);
                o.resume = &cur;
                o.dc = core::ptr::null();
                for i in level..me {
                    op(i).resume = core::ptr::null();
                }
                // SAFETY: the program's (or winrun's) callback, as documented
                // for STATUS_UNWIND_CONSOLIDATE.
                let callback: extern "win64" fn(*mut ExceptionRecord) -> u64 =
                    unsafe { core::mem::transmute(record.info[0]) };
                // winrun's own callback runs with the lock; a program's
                // (a C++ runtime linked into it) like any of its code.
                let ip = if super::cxx::is_catch_callback(record.info[0]) {
                    callback(record)
                } else {
                    call_out(|| callback(record))
                };
                cur.set_rip(ip);
            }
            resume_at(cur.rsp());
            restore(&cur);
        }
        cur = next;
    }
    // The target frame is not on the stack: Windows raises an exception
    // here; the program cannot go on.
    fatal(STATUS_INVALID_DISPOSITION, record.address)
}

// ---- setjmp and longjmp ----------------------------------------------------

/// Puts the registers `setjmp` saved in `buffer` into `ctx`.
fn load_jump_buffer(ctx: &mut Context, buffer: u64) {
    // RBX, RSP, RBP, RSI, RDI, R12..R15 at 8, 0x10, ... 0x48.
    for (i, reg) in [3u8, 4, 5, 6, 7, 12, 13, 14, 15].into_iter().enumerate() {
        ctx.set_gpr(reg, read(buffer + 8 + 8 * i as u64));
    }
    ctx.set_rip(read(buffer + 0x50));
    let mxcsr = read::<u32>(buffer + 0x58) as u64;
    let w = &mut ctx.0[0x30 / 8];
    *w = (*w & 0xffff_ffff) | mxcsr << 32;
    // The FXSAVE area's MXCSR (0x118), which the restore loads.
    let w = &mut ctx.0[0x118 / 8];
    *w = (*w & !0xffff_ffff) | mxcsr;
    for n in 6..16u8 {
        let at = buffer + 0x60 + 16 * (n as u64 - 6);
        ctx.set_xmm(n, [read(at), read(at + 8)]);
    }
}

/// The body of `longjmp`: `ctx` holds the caller's registers. With a frame
/// in the buffer (Visual C++ and MinGW always store one) the frames in
/// between are unwound as Windows does, running their `__finally` blocks
/// and C++ destructors; without one it only loads the registers.
extern "win64" fn long_jump(buffer: u64, value: i32, ctx: *mut Context) -> ! {
    threads::ensure_locked();
    let value = if value == 0 { 1 } else { value as u32 as u64 };
    // SAFETY: the context captured by the entry stub, on this stack.
    let ctx = unsafe { &mut *ctx };
    let frame = read::<u64>(buffer);
    if frame == 0 {
        load_jump_buffer(ctx, buffer);
        ctx.set_gpr(0, value);
        resume_at(ctx.rsp());
        restore(ctx)
    }
    let mut info = [0; 15];
    info[0] = buffer;
    let mut record = ExceptionRecord::new(STATUS_LONGJUMP, 0, 1, info);
    record.address = ctx.rip();
    let target_ip = read::<u64>(buffer + 0x50);
    unwind(frame, target_ip, &mut record, value, ctx, ctx)
}

/// Ends the process at once, without exception handlers (the program
/// found its own state corrupt).
extern "win64" fn RaiseFailFastException(record: *const ExceptionRecord, _ctx: u64, _flags: u32) {
    let code = if record.is_null() {
        STATUS_FAIL_FAST_EXCEPTION
    } else {
        // SAFETY: the program passed an EXCEPTION_RECORD.
        unsafe { (*record).code }
    };
    let p = process::get();
    libfoddi::println!("winrun: {}: fail fast with exception {code:#010x}", p.name);
    process::exit(code)
}

// ---- Language handler for C (__try / __except / __finally) -----------------

/// The handler the C compiler names for functions with `__try` blocks.
/// Its data is a scope table: a count, then per scope the begin and end
/// of the guarded code, the filter (1 = always) or `__finally` block, and
/// the `__except` block (0 for `__finally`), all as image offsets.
pub extern "win64" fn __C_specific_handler(
    record: *mut ExceptionRecord,
    frame: u64,
    ctx: *mut Context,
    dc: *mut DispatcherContext,
) -> u32 {
    // SAFETY: called by `dispatch` or `unwind` (or by a program as
    // documented) with valid structures.
    let (rec, dc) = unsafe { (&mut *record, &mut *dc) };
    let base = dc.image_base;
    let pc = dc.control_pc.wrapping_sub(base);
    let table = dc.handler_data;
    let count = read::<u32>(table);
    let scope = |i: u32| {
        let at = table + 4 + i as u64 * 16;
        (
            read::<u32>(at) as u64,
            read::<u32>(at + 4) as u64,
            read::<u32>(at + 8) as u64,
            read::<u32>(at + 12) as u64,
        )
    };
    if rec.flags & (UNWINDING | EXIT_UNWIND) == 0 {
        for i in dc.scope_index..count {
            let (begin, end, filter, target) = scope(i);
            if pc < begin || pc >= end || target == 0 {
                continue;
            }
            let disposition = if filter == 1 {
                1
            } else {
                let mut pointers = ExceptionPointers { record, context: ctx };
                // SAFETY: the filter expression compiled into the program.
                let f: extern "win64" fn(*mut ExceptionPointers, u64) -> i32 =
                    unsafe { core::mem::transmute(base + filter) };
                call_out(|| f(&mut pointers, frame))
            };
            if disposition < 0 {
                return CONTINUE_EXECUTION;
            }
            if disposition > 0 {
                let code = rec.code as u64;
                // SAFETY: `ctx` is the dispatch context; `unwind` copies it.
                unwind(frame, base + target, record, code, ctx, ctx);
            }
        }
    } else {
        let target_ip = dc.target_ip.wrapping_sub(base);
        for i in dc.scope_index..count {
            let (begin, end, handler, target) = scope(i);
            if pc < begin || pc >= end {
                continue;
            }
            if rec.flags & TARGET_UNWIND != 0 && target != 0 && target == target_ip {
                break;
            }
            if target == 0 {
                // A __finally block, run because of the unwind.
                dc.scope_index = i + 1;
                // SAFETY: the termination handler compiled into the program.
                let f: extern "win64" fn(u8, u64) = unsafe { core::mem::transmute(base + handler) };
                call_out(|| f(1, frame));
            }
        }
    }
    CONTINUE_SEARCH
}

// ---- Unhandled-exception filter --------------------------------------------

extern "win64" fn SetUnhandledExceptionFilter(filter: u64) -> u64 {
    FILTER.swap(filter, Ordering::Relaxed)
}

/// The default filter: the exception ends the program.
extern "win64" fn UnhandledExceptionFilter(_pointers: u64) -> i32 {
    1
}
