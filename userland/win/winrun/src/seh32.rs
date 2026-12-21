//! Structured exception handling for 32-bit programs (ADR-0081).
//!
//! x86 Windows keeps exception handlers in a chain of registration records
//! on the stack, `{ next, handler }`, whose head is `FS:[0]` (the TEB's
//! first field); the end is `0xffff_ffff`. To dispatch an exception the
//! system calls each handler, newest first, with the exception record,
//! the record's address (the establisher frame), the context and a
//! dispatcher context; a handler continues the program
//! (`ExceptionContinueExecution`), passes (`ExceptionContinueSearch`), or
//! does not return at all: it unwinds the chain with `RtlUnwind` and
//! jumps to its own code. This is the documented x86 SEH model; the
//! compilers' language handler for `__try` blocks is msvcrt's
//! `_except_handler3`, also here.

use crate::process;
use crate::win32::{self, Context32, call32, call32_frame};

const EXCEPTION_CONTINUE_EXECUTION: i32 = 0;
pub const EXCEPTION_NONCONTINUABLE: u32 = 1;
pub const EXCEPTION_UNWINDING: u32 = 2;
pub const EXCEPTION_EXIT_UNWIND: u32 = 4;
const STATUS_UNWIND: u32 = 0xc000_0027;
const STATUS_NONCONTINUABLE_EXCEPTION: u32 = 0xc000_0025;
const END_OF_CHAIN: u32 = 0xffff_ffff;

/// `EXCEPTION_RECORD` for x86: 0x50 bytes.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Record32 {
    pub code: u32,
    pub flags: u32,
    pub record: u32,
    pub address: u32,
    pub count: u32,
    pub info: [u32; 15],
}

impl Record32 {
    pub fn new(code: u32, flags: u32, address: u32) -> Record32 {
        Record32 { code, flags, record: 0, address, count: 0, info: [0; 15] }
    }
}

fn read(at: u32) -> u32 {
    // SAFETY: callers pass addresses of the program's SEH records and
    // scope tables, which it keeps valid while they are in the chain.
    unsafe { (at as usize as *const u32).read_unaligned() }
}

fn write(at: u32, v: u32) {
    // SAFETY: as for `read`, for the fields winrun updates.
    unsafe { (at as usize as *mut u32).write_unaligned(v) }
}

/// Whether a registration record lies on the thread's stack, as Windows
/// checks before calling its handler.
fn on_stack(reg: u32) -> bool {
    let (base, limit) = win32::stack_bounds();
    reg >= limit && reg.saturating_add(8) <= base && reg.is_multiple_of(4)
}

/// Dispatches an exception to the handlers of the SEH chain. Returns only
/// through `resume32` (a handler continued the program) or by ending the
/// process (no handler took it).
pub fn dispatch(record: &mut Record32, context: &mut Context32) -> ! {
    let mut reg = win32::exception_list();
    while reg != END_OF_CHAIN && on_stack(reg) {
        let handler = read(reg + 4);
        let mut dispatcher = [0u32; 4];
        let r = call32(
            handler,
            &[
                record as *mut Record32 as u32,
                reg,
                context as *mut Context32 as u32,
                dispatcher.as_mut_ptr() as u32,
            ],
        ) as i32;
        if r == EXCEPTION_CONTINUE_EXECUTION {
            if record.flags & EXCEPTION_NONCONTINUABLE != 0 {
                let mut again = Record32::new(STATUS_NONCONTINUABLE_EXCEPTION, 1, record.address);
                again.record = record as *mut Record32 as u32;
                unhandled(&again, context);
            }
            win32::resume32(context);
        }
        // ExceptionContinueSearch, and the nested and collided cases
        // (which only arise with handlers running during dispatch).
        reg = read(reg);
    }
    unhandled(record, context)
}

/// No handler took the exception: the program ends with its code, as an
/// unhandled exception does on Windows.
fn unhandled(record: &Record32, context: &Context32) -> ! {
    let p = process::get();
    p.console.finish();
    libfoddi::println!(
        "winrun: {}: exception {:#x} in 32-bit code at {:#x}, not handled",
        p.name,
        record.code,
        context.0[Context32::EIP]
    );
    process::exit(record.code)
}

/// The context of the 32-bit caller of the current API call, as it will
/// be once the call returns: `pop` bytes of arguments popped.
pub fn caller_context(args: *const u32, pop: u32) -> Context32 {
    let c = win32::caller();
    let mut ctx = Context32::new();
    ctx.0[Context32::EBX] = c.ebx as u32;
    ctx.0[Context32::ESI] = c.esi as u32;
    ctx.0[Context32::EDI] = c.edi as u32;
    ctx.0[Context32::EBP] = c.ebp as u32;
    // The return address is just below the arguments.
    ctx.0[Context32::EIP] = read(args as u32 - 4);
    ctx.0[Context32::ESP] = args as u32 + pop;
    ctx
}

/// `RaiseException(code, flags, count, arguments)`. Continuing returns to
/// the caller.
pub fn raise_exception(a: *const u32) -> u64 {
    let arg = |i: usize| read(a as u32 + 4 * i as u32);
    let mut context = caller_context(a, 16);
    let mut record =
        Record32::new(arg(0), arg(1) & EXCEPTION_NONCONTINUABLE, context.0[Context32::EIP]);
    let n = arg(2).min(15);
    record.count = n;
    if arg(3) != 0 {
        for i in 0..n {
            record.info[i as usize] = read(arg(3) + 4 * i);
        }
    }
    dispatch(&mut record, &mut context)
}

/// Calls the handlers of the chain, newest first, as unwinding, removing
/// each from the chain, up to (not including) `target`; 0 unwinds it all.
pub fn unwind_to(target: u32, record: &mut Record32, context: &mut Context32) {
    record.flags |= EXCEPTION_UNWINDING | if target == 0 { EXCEPTION_EXIT_UNWIND } else { 0 };
    let mut reg = win32::exception_list();
    while reg != END_OF_CHAIN && reg != target && on_stack(reg) {
        let mut dispatcher = [0u32; 4];
        call32(
            read(reg + 4),
            &[
                record as *mut Record32 as u32,
                reg,
                context as *mut Context32 as u32,
                dispatcher.as_mut_ptr() as u32,
            ],
        );
        reg = read(reg);
        win32::set_exception_list(reg);
    }
}

/// `RtlUnwind(target frame, target ip, record, return value)`: unwinds the
/// chain to `target` and returns to the caller (with the return value in
/// EAX, as the caller then resumes there).
pub fn rtl_unwind(a: *const u32) -> u64 {
    let arg = |i: usize| read(a as u32 + 4 * i as u32);
    let mut context = caller_context(a, 16);
    let mut own = Record32::new(STATUS_UNWIND, 0, context.0[Context32::EIP]);
    let record = if arg(2) != 0 {
        // SAFETY: the caller passes the exception record being handled.
        unsafe { &mut *(arg(2) as usize as *mut Record32) }
    } else {
        &mut own
    };
    unwind_to(arg(0), record, &mut context);
    arg(3) as u64
}

// ---- _except_handler3 -------------------------------------------------------
//
// The frame of a function with `__try` blocks, below its EBP: the stack
// pointer saved after the prologue (EBP - 0x18), a pointer to the
// exception's EXCEPTION_POINTERS (EBP - 0x14), the registration record
// { next, handler } (EBP - 0x10), the scope table (EBP - 8) and the
// current try level (EBP - 4), -1 outside every block. Each scope table
// entry is { enclosing level, filter, handler }; a null filter marks a
// `__finally` block. Filters and handlers run with EBP set to the
// frame's, registration + 0x10.

const TRY_LEVEL_NONE: u32 = 0xffff_ffff;

/// Runs the `__finally` blocks of the frame from its current try level
/// out to `stop` (exclusive), updating the try level as it goes.
fn local_unwind(reg: u32, stop: u32) {
    let ebp = reg + 0x10;
    let table = read(reg + 8);
    let mut level = read(reg + 12);
    while level != TRY_LEVEL_NONE && level != stop {
        let entry = table + 12 * level;
        let next = read(entry);
        write(reg + 12, next);
        if read(entry + 4) == 0 {
            call32_frame(read(entry + 8), ebp, &[]);
        }
        level = next;
    }
}

/// `_except_handler3(record, registration, context, dispatcher)`.
pub fn except_handler3(a: *const u32) -> u64 {
    let arg = |i: usize| read(a as u32 + 4 * i as u32);
    let (record_at, reg, context_at) = (arg(0), arg(1), arg(2));
    // SAFETY: called by the dispatcher (or the program, as Windows would)
    // with a live record and context.
    let record = unsafe { &mut *(record_at as usize as *mut Record32) };
    if record.flags & (EXCEPTION_UNWINDING | EXCEPTION_EXIT_UNWIND) != 0 {
        local_unwind(reg, TRY_LEVEL_NONE);
        return 1;
    }
    let ebp = reg + 0x10;
    // EXCEPTION_POINTERS, where the filter expressions read them; on this
    // stack, below the program's frames, for as long as the filters run.
    let pointers = [record_at, context_at];
    write(reg - 4, pointers.as_ptr() as u32);
    let table = read(reg + 8);
    let mut level = read(reg + 12);
    while level != TRY_LEVEL_NONE {
        let entry = table + 12 * level;
        let filter = read(entry + 4);
        if filter != 0 {
            let r = call32_frame(filter, ebp, &[]) as i32;
            if r < 0 {
                return EXCEPTION_CONTINUE_EXECUTION as u64;
            }
            if r > 0 {
                // This block handles it: unwind the newer frames, then the
                // blocks of this frame inside it, and jump to the handler.
                // SAFETY: the context the dispatcher passed.
                let context = unsafe { &mut *(context_at as usize as *mut Context32) };
                unwind_to(reg, record, context);
                record.flags &= !EXCEPTION_UNWINDING;
                local_unwind(reg, level);
                write(reg + 12, read(entry));
                let mut resume = Context32::new();
                resume.0[Context32::EBP] = ebp;
                resume.0[Context32::ESP] = read(reg - 8);
                resume.0[Context32::EIP] = read(entry + 8);
                win32::resume32(&resume);
            }
        }
        level = read(entry);
    }
    1
}

/// A CPU exception in 32-bit code, from the fault handler: the record and
/// the context are made from the kernel's fault record.
pub fn fault(code: u32, address: u32, info: &[u32], f: &[u64]) -> ! {
    let mut ctx = Context32::new();
    let r = &mut ctx.0;
    r[Context32::EIP] = address;
    r[Context32::EFLAGS] = f[4] as u32;
    r[Context32::ESP] = f[5] as u32;
    r[Context32::EAX] = f[6] as u32;
    r[Context32::EBX] = f[7] as u32;
    r[Context32::ECX] = f[8] as u32;
    r[Context32::EDX] = f[9] as u32;
    r[Context32::ESI] = f[10] as u32;
    r[Context32::EDI] = f[11] as u32;
    r[Context32::EBP] = f[12] as u32;
    let mut record = Record32::new(code, 0, address);
    record.count = info.len().min(15) as u32;
    record.info[..info.len().min(15)].copy_from_slice(&info[..info.len().min(15)]);
    dispatch(&mut record, &mut ctx)
}
