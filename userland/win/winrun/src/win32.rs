//! 32-bit (x86) Windows programs (ADR-0081).
//!
//! winrun stays a 64-bit program. A 32-bit program's code runs in the
//! processor's compatibility mode, entered with a far return to the
//! kernel's 32-bit user code segment ([`CODE32`]). Its image, stack and
//! everything it can address live below 4 GiB.
//!
//! The program reaches the system through **thunks**: each import address
//! table slot points at a small 32-bit stub that loads the function's
//! number and far-jumps to the **gate**, 64-bit code below 4 GiB. The gate
//! calls [`dispatch`] with the number and the address of the 32-bit
//! arguments, which converts them and calls winrun's 64-bit function; then
//! it pops the arguments of a `stdcall` function and far-returns to the
//! 32-bit caller with the result in EAX (and EDX). The program's callee-
//! saved registers (EBX, ESI, EDI, EBP) are callee-saved in the Windows
//! x64 convention too, so the 64-bit code keeps them.
//!
//! Today only `ExitProcess` has a thunk; every other import gets a stub
//! that reports the call and ends the program, as for 64-bit programs.

use crate::memory::map_fresh;
use crate::process;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use libfoddi::ipc::MAP_EXECUTE;
use libfoddi::println;

/// The kernel's selectors (`docs/abi/syscalls.md`, "32-bit code").
pub const CODE32: u64 = 0x3b;
pub const CODE64: u64 = 0x23;

/// The gate and the stubs, executable, below 4 GiB; and the same memory
/// writable, to fill it in.
const AREA: u64 = 0x0f00_0000;
const AREA_SIZE: u64 = 1 << 20;
const AREA_WRITABLE: u64 = 0x7b40_0000_0000;
/// Where the code that ends the program after its entry point returns
/// goes, after the gate.
const RETURN_STUB: u64 = AREA + 0x100;
/// The first stub, and the size of each.
const STUBS: u64 = AREA + 0x1000;
const STUB_SIZE: u64 = 16;
/// The main thread's stack ends here (below the gate).
pub const STACK_TOP: u64 = 0x0e00_0000;

/// What a stub leads to: a 64-bit function taking the 32-bit arguments,
/// or `None` for a function FoddiOS does not provide.
type Call = fn(&[u32]) -> u64;

struct Entry {
    /// "KERNEL32.dll!ExitProcess", for messages.
    name: String,
    /// Bytes of arguments (popped by the callee: `stdcall`).
    args: u16,
    call: Option<Call>,
}

struct Table(UnsafeCell<Vec<Entry>>);
// SAFETY: changed while loading (one thread) and read under the winrun
// lock.
unsafe impl Sync for Table {}
static ENTRIES: Table = Table(UnsafeCell::new(Vec::new()));

fn entries() -> &'static mut Vec<Entry> {
    // SAFETY: see `Table`.
    unsafe { &mut *ENTRIES.0.get() }
}

/// The 32-bit functions FoddiOS provides: DLL (lower case), name, bytes
/// of arguments and the conversion.
const PROVIDED: &[(&str, &str, u16, Call)] =
    &[("kernel32.dll", "ExitProcess", 4, |a| process::exit(a[0]))];

/// Maps the thunk area and writes the gate and the return stub. Called
/// once, before the imports of a 32-bit program are resolved.
pub fn init() -> Result<(), i64> {
    map_fresh(AREA, AREA_SIZE, MAP_EXECUTE, Some(AREA_WRITABLE))?;
    let gate = gate_code();
    write(AREA, &gate);
    Ok(())
}

fn write(at: u64, code: &[u8]) {
    // SAFETY: the writable alias of the area is mapped by `init`, and
    // callers stay inside it.
    unsafe {
        core::ptr::copy_nonoverlapping(
            code.as_ptr(),
            (AREA_WRITABLE + (at - AREA)) as *mut u8,
            code.len(),
        )
    };
}

/// The gate: 64-bit code entered from a stub with EAX holding the
/// function's number (low 16 bits) and its argument bytes (high 16 bits),
/// and the 32-bit return address at [ESP].
fn gate_code() -> Vec<u8> {
    let mut c = Vec::new();
    c.extend_from_slice(&[0x89, 0xe4]); // mov esp, esp (clears the upper half)
    c.push(0x55); // push rbp
    c.extend_from_slice(&[0x48, 0x89, 0xe5]); // mov rbp, rsp
    c.push(0x50); // push rax: the number, at [rbp - 8]
    c.extend_from_slice(&[0x89, 0xc1]); // mov ecx, eax
    c.extend_from_slice(&[0x48, 0x8d, 0x55, 0x0c]); // lea rdx, [rbp + 12]: the arguments
    c.extend_from_slice(&[0x48, 0x83, 0xe4, 0xf0]); // and rsp, -16
    c.extend_from_slice(&[0x48, 0x83, 0xec, 0x20]); // sub rsp, 32 (shadow space)
    c.extend_from_slice(&[0x48, 0xb8]); // mov rax, dispatch
    c.extend_from_slice(&(dispatch as *const () as u64).to_le_bytes());
    c.extend_from_slice(&[0xff, 0xd0]); // call rax
    c.extend_from_slice(&[0x8b, 0x4d, 0xf8]); // mov ecx, [rbp - 8]
    c.extend_from_slice(&[0xc1, 0xe9, 0x10]); // shr ecx, 16: argument bytes
    c.extend_from_slice(&[0x48, 0x89, 0xc2]); // mov rdx, rax
    c.extend_from_slice(&[0x48, 0xc1, 0xea, 0x20]); // shr rdx, 32: EDX:EAX
    c.extend_from_slice(&[0x48, 0x89, 0xec]); // mov rsp, rbp
    c.push(0x5d); // pop rbp
    c.extend_from_slice(&[0x44, 0x8b, 0x1c, 0x24]); // mov r11d, [rsp]: return address
    c.extend_from_slice(&[0x48, 0x8d, 0x64, 0x0c, 0x04]); // lea rsp, [rsp + rcx + 4]
    c.extend_from_slice(&[0x6a, CODE32 as u8]); // push CODE32
    c.extend_from_slice(&[0x41, 0x53]); // push r11
    c.extend_from_slice(&[0x48, 0xcb]); // retfq: back to 32-bit code
    c
}

/// A stub for one import: `mov eax, number | args << 16; jmp far CODE64:gate`.
fn stub(name: String, args: u16, call: Option<Call>) -> Option<u32> {
    let list = entries();
    let index = list.len() as u64;
    if STUBS + (index + 1) * STUB_SIZE > AREA + AREA_SIZE {
        return None;
    }
    list.push(Entry { name, args, call });
    let mut code = [0xccu8; STUB_SIZE as usize];
    code[0] = 0xb8;
    code[1..5].copy_from_slice(&(index as u32 | (args as u32) << 16).to_le_bytes());
    code[5] = 0xea;
    code[6..10].copy_from_slice(&(AREA as u32).to_le_bytes());
    code[10..12].copy_from_slice(&(CODE64 as u16).to_le_bytes());
    let at = STUBS + index * STUB_SIZE;
    write(at, &code);
    Some(at as u32)
}

/// The 32-bit address an import slot gets: a thunk, or a stub reporting a
/// missing function (`provided` tells which).
pub fn import(dll: &str, function: &str) -> Option<(u32, bool)> {
    let lower = dll.to_ascii_lowercase();
    let found = PROVIDED.iter().find(|(d, f, ..)| *d == lower && *f == function);
    let name = alloc::format!("{dll}!{function}");
    match found {
        Some(&(_, _, args, call)) => Some((stub(name, args, Some(call))?, true)),
        None => Some((stub(name, 0, None)?, false)),
    }
}

/// Called by the gate (64-bit, on the program's 32-bit stack) for the
/// function `number`, with its arguments at `args`.
extern "win64" fn dispatch(number: u32, args: *const u32) -> u64 {
    crate::threads::ensure_locked();
    let Some(e) = entries().get((number & 0xffff) as usize) else { process::exit(0xc000_0139) };
    let Some(call) = e.call else {
        let p = process::get();
        p.console.finish();
        println!("winrun: {} called {}, which FoddiOS does not provide yet", p.name, e.name);
        // STATUS_ENTRYPOINT_NOT_FOUND
        process::exit(0xc000_0139)
    };
    // SAFETY: the 32-bit caller pushed `args` bytes of arguments.
    let a = unsafe { core::slice::from_raw_parts(args, e.args as usize / 4) };
    let r = call(a);
    crate::threads::unlock();
    r
}

/// Starts the program's 32-bit entry point on its stack. If the entry
/// point returns, its result ends the process (through `ExitProcess`).
pub fn run(entry: u64) -> ! {
    let exit = import("kernel32.dll", "ExitProcess").map(|(a, _)| a).unwrap_or(0);
    // The return stub: push eax; call exit; (int3).
    let rel = (exit as i64 - (RETURN_STUB as i64 + 6)) as i32;
    let mut code = [0xccu8; 8];
    code[0] = 0x50;
    code[1] = 0xe8;
    code[2..6].copy_from_slice(&rel.to_le_bytes());
    write(RETURN_STUB, &code);
    // The entry point is entered as if called: its return address on a
    // 16-byte aligned stack.
    let esp = STACK_TOP - 16 + 12;
    // SAFETY: the stack below STACK_TOP is mapped (see `main`).
    unsafe { (esp as *mut u32).write(RETURN_STUB as u32) };
    println!("winrun: {}: starting 32-bit code", process::get().name);
    // SAFETY: `entry` is the 32-bit program's entry point, below 4 GiB,
    // and `esp` its stack; the far return switches to 32-bit code and
    // never comes back here.
    unsafe {
        core::arch::asm!(
            "mov rsp, {esp}",
            "push {cs}",
            "push {entry}",
            "retfq",
            esp = in(reg) esp,
            cs = in(reg) CODE32,
            entry = in(reg) entry,
            options(noreturn),
        )
    }
}
