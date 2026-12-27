//! 32-bit (x86) Windows programs (ADR-0081).
//!
//! winrun stays a 64-bit program. A 32-bit program's code runs in the
//! processor's compatibility mode, entered with a far return to the
//! kernel's 32-bit user code segment ([`CODE32`]). Its image, stack, heap
//! and everything it can address live below 4 GiB.
//!
//! The program reaches the system through **thunks**: each import address
//! table slot points at a small 32-bit stub that loads the function's
//! number and far-jumps to the **gate**, 64-bit code below 4 GiB. The gate
//! calls [`dispatch`] with the number and the address of the 32-bit
//! arguments. `dispatch` converts the arguments as the function's
//! signature says (`api::thunk32`) and calls winrun's 64-bit function, or
//! a 32-bit adapter for functions whose structures differ. Then the gate
//! pops the arguments of a `stdcall` function and far-returns to the
//! 32-bit caller with the result in EAX (and EDX). The program's callee-
//! saved registers (EBX, ESI, EDI, EBP) are callee-saved in the Windows
//! x64 convention too, so the 64-bit code keeps them.
//!
//! The other way, [`call32`] calls 32-bit code from winrun: start-up
//! functions, `atexit` handlers, `qsort` comparisons, TLS callbacks.
//!
//! The thread's 32-bit TEB is reached through FS, as on Windows; its
//! ExceptionList, stack bounds, `Self`, TLS array, PEB and last error are
//! filled in.

use crate::memory::{HEAP, map_fresh};
use crate::process;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};
use libfoddi::ipc::MAP_EXECUTE;
use libfoddi::{println, syscall};

/// The kernel's selectors (`docs/abi/syscalls.md`, "32-bit code").
pub const CODE32: u64 = 0x3b;
pub const CODE64: u64 = 0x23;
pub const DATA: u64 = 0x1b;

/// The gate, the code around it and the stubs, executable, below 4 GiB;
/// and the same memory writable, to fill it in.
const AREA: u64 = 0x0f00_0000;
const AREA_SIZE: u64 = 1 << 20;
const AREA_WRITABLE: u64 = 0x7b40_0000_0000;
/// 64-bit code that calls 32-bit code ([`call32`]).
const CALL32: u64 = AREA + 0x100;
/// Where the code that ends the program after its entry point returns
/// goes.
const RETURN_STUB: u64 = AREA + 0x280;
/// 32-bit functions written in machine code (`setjmp`, `longjmp`).
const NATIVE: u64 = AREA + 0x300;
/// The first stub, and the size of each.
const STUBS: u64 = AREA + 0x1000;
const STUB_SIZE: u64 = 16;
/// The main thread's stack ends here (below the TEB and the gate).
pub const STACK_TOP: u64 = 0x0e00_0000;
/// The main thread's 32-bit TEB, and the PEB after it.
const TEB32: u64 = 0x0e80_0000;
const PEB32: u64 = TEB32 + 0x1000;
/// The heap and `VirtualAlloc` regions of a 32-bit program.
const HEAP_LOW: u64 = 0x2400_0000;
const HEAP_LOW_LIMIT: u64 = 0x6000_0000;
const VIRTUAL_LOW: u64 = 0x6000_0000;
const VIRTUAL_LOW_LIMIT: u64 = 0xa000_0000;
/// Views of file mappings for a 32-bit program.
const VIEWS_LOW: u64 = 0xa000_0000;
const VIEWS_LOW_LIMIT: u64 = 0xe000_0000;
/// Module handles of the built-in DLLs, as 32-bit programs see them:
/// distinct, never-mapped addresses below 4 GiB.
const MODULES32: u64 = 0xf000_0000;

/// TEB fields (32-bit layout).
mod teb {
    pub const EXCEPTION_LIST: u64 = 0x00;
    pub const STACK_BASE: u64 = 0x04;
    pub const STACK_LIMIT: u64 = 0x08;
    pub const SELF: u64 = 0x18;
    pub const PROCESS_ID: u64 = 0x20;
    pub const THREAD_ID: u64 = 0x24;
    pub const TLS_POINTER: u64 = 0x2c;
    pub const PEB: u64 = 0x30;
    pub const LAST_ERROR: u64 = 0x34;
    /// winrun's own: the `Caller` record of the thread's latest call
    /// through the gate (in a part of the TEB Windows leaves unused).
    pub const CALLER: u64 = 0xff8;
    /// The exception record and context of the C++ exception being
    /// handled (`__current_exception`, `__current_exception_context`).
    pub const CURRENT_EXCEPTION: u64 = 0xff0;
    pub const CURRENT_CONTEXT: u64 = 0xff4;
}

/// PEB fields (32-bit layout).
mod peb {
    pub const IMAGE_BASE: u64 = 0x08;
    pub const PROCESS_HEAP: u64 = 0x18;
}

/// A 32-bit adapter: gets the address of the 32-bit arguments.
pub type Custom = fn(*const u32) -> u64;

/// What a stub leads to.
#[derive(Clone, Copy)]
pub enum Target {
    /// A 64-bit function, called with the arguments converted as `args`
    /// says; its result converted as `ret` says (see `api::thunk32`).
    Win64 { address: u64, args: &'static [u8], ret: u8, raw: bool },
    /// A function written for 32-bit callers.
    Custom(Custom),
    /// A function FoddiOS does not provide.
    Missing,
}

struct Entry {
    /// "KERNEL32.dll!ExitProcess", for messages.
    name: String,
    target: Target,
}

struct State {
    entries: Vec<Entry>,
    /// Static TLS of the program: the template, and the callbacks.
    tls: Option<Vec<u8>>,
    tls_callbacks: Vec<u32>,
    stack_size: u64,
    /// EAX shims written so far.
    eax_shims: u64,
    /// The 32-bit procedures behind the reverse thunks, in order: target
    /// and kind (see [`proc64`]).
    reverse: Vec<(u32, u32)>,
    /// Stubs made for 64-bit procedures handed to 32-bit code.
    forward: Vec<(u64, u32)>,
}

struct Shared(UnsafeCell<State>);
// SAFETY: changed while loading (one thread) and read under the winrun
// lock.
unsafe impl Sync for Shared {}
static STATE: Shared = Shared(UnsafeCell::new(State {
    entries: Vec::new(),
    tls: None,
    tls_callbacks: Vec::new(),
    stack_size: 0,
    eax_shims: 0,
    reverse: Vec::new(),
    forward: Vec::new(),
}));

fn state() -> &'static mut State {
    // SAFETY: see `Shared`.
    unsafe { &mut *STATE.0.get() }
}

/// Set once a 32-bit program is being loaded: `va_list`s then hold 4-byte
/// slots, among other things.
static ACTIVE: AtomicBool = AtomicBool::new(false);

/// Whether the program is a 32-bit one.
pub fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

/// Prepares the process for a 32-bit program, before its image is placed:
/// moves the heap, `VirtualAlloc` and file views below 4 GiB, maps the thunk area and
/// writes the code in it, and makes the 32-bit TEB and PEB, with FS
/// pointing at the TEB.
pub fn init() -> Result<(), i64> {
    ACTIVE.store(true, Ordering::Relaxed);
    HEAP.move_low(HEAP_LOW, HEAP_LOW_LIMIT);
    let p = process::get();
    p.virt.move_low(VIRTUAL_LOW, VIRTUAL_LOW_LIMIT);
    crate::mapping::move_low(VIEWS_LOW, VIEWS_LOW_LIMIT);
    // What the program reads in place must move below 4 GiB too.
    p.command_line = p.command_line.clone();
    p.command_line_w = p.command_line_w.clone();
    map_fresh(AREA, AREA_SIZE, MAP_EXECUTE, Some(AREA_WRITABLE))?;
    write(AREA, &gate_code());
    let call32 = call32_code();
    // It must end before the return stub.
    if CALL32 + call32.len() as u64 > RETURN_STUB {
        return Err(-12);
    }
    write(CALL32, &call32);
    write(NATIVE, NATIVE_CODE);
    map_fresh(TEB32, 0x2000, 0, None)?;
    write32(TEB32 + teb::EXCEPTION_LIST, u32::MAX);
    write32(TEB32 + teb::SELF, TEB32 as u32);
    write32(TEB32 + teb::PROCESS_ID, syscall::getpid() as u32);
    write32(TEB32 + teb::THREAD_ID, crate::threads::current_id());
    write32(TEB32 + teb::PEB, PEB32 as u32);
    write32(PEB32 + peb::PROCESS_HEAP, process::PROCESS_HEAP as u32);
    write64(crate::threads::current_teb() + process::teb::WINRUN32, TEB32);
    let r = syscall::set_fs_base(TEB32);
    if r < 0 { Err(r) } else { Ok(()) }
}

fn write64(at: u64, v: u64) {
    // SAFETY: callers pass addresses in a mapped 64-bit TEB.
    unsafe { (at as *mut u64).write(v) };
}

/// The running thread's 32-bit TEB.
/// The current thread's 32-bit stack: (`StackLimit`, `StackBase`).
pub fn stack_limits() -> (u32, u32) {
    let teb = teb32();
    (read32(teb + teb::STACK_LIMIT), read32(teb + teb::STACK_BASE))
}

/// The address of the 32-bit PEB.
pub fn peb32() -> u32 {
    PEB32 as u32
}

fn teb32() -> u64 {
    // SAFETY: GS points at the thread's 64-bit TEB, mapped while it runs.
    let v =
        unsafe { ((crate::threads::current_teb() + process::teb::WINRUN32) as *const u64).read() };
    if v == 0 { TEB32 } else { v }
}

/// Where a thread's 32-bit TEB goes: after its 64-bit one.
pub const TEB32_OFFSET: u64 = 0x2000;

/// Sets up the 32-bit side of a new thread, on its own stack: its TEB
/// (after the 64-bit one at `teb64`) with FS pointing at it, its copy of
/// the static TLS, then the TLS callbacks (DLL_THREAD_ATTACH).
pub fn thread_started(teb64: u64, id: u32, stack_top: u64, stack_size: u64) {
    let t = teb64 + TEB32_OFFSET;
    // SAFETY: `threads::create` mapped the page after the 64-bit TEB and
    // nothing else uses it.
    unsafe { core::ptr::write_bytes(t as *mut u8, 0, 0x1000) };
    write32(t + teb::EXCEPTION_LIST, u32::MAX);
    write32(t + teb::STACK_BASE, stack_top as u32);
    write32(t + teb::STACK_LIMIT, (stack_top - stack_size) as u32);
    write32(t + teb::SELF, t as u32);
    write32(t + teb::PROCESS_ID, syscall::getpid() as u32);
    write32(t + teb::THREAD_ID, id);
    write32(t + teb::PEB, PEB32 as u32);
    if let Some(template) = &state().tls {
        let block = template.clone().leak().as_ptr() as u32;
        let array = alloc::vec![block, 0].leak().as_ptr() as u32;
        write32(t + teb::TLS_POINTER, array);
    }
    write64(teb64 + process::teb::WINRUN32, t);
    syscall::set_fs_base(t);
    thread_callbacks(2);
}

/// Calls the program's TLS callbacks with `reason` (2: a thread starts,
/// 3: it ends).
pub fn thread_callbacks(reason: u32) {
    let base = process::get().image_base as u32;
    for f in state().tls_callbacks.clone() {
        call32(f, &[base, reason, 0]);
    }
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

fn write32(at: u64, v: u32) {
    // SAFETY: callers pass addresses in the mapped TEB and PEB.
    unsafe { (at as *mut u32).write(v) };
}

fn read32(at: u64) -> u32 {
    // SAFETY: as for `write32`.
    unsafe { (at as *const u32).read() }
}

/// The gate: 64-bit code entered from a stub with EAX holding the
/// function's number (low 16 bits) and the bytes of arguments it pops
/// (high 16 bits), and the 32-bit return address at [ESP].
fn gate_code() -> Vec<u8> {
    let mut c = Vec::new();
    c.extend_from_slice(&[0x89, 0xe4]); // mov esp, esp (clears the upper half)
    c.push(0x55); // push rbp
    c.extend_from_slice(&[0x48, 0x89, 0xe5]); // mov rbp, rsp
    c.push(0x50); // push rax: the number, at [rbp - 8]
    // The caller's EBX, ESI and EDI, for functions that capture its
    // registers (`RaiseException`): with EBP, a `Caller` record.
    c.extend_from_slice(&[0x53, 0x56, 0x57]); // push rbx, rsi, rdi
    c.extend_from_slice(&[0x89, 0xc1]); // mov ecx, eax
    c.extend_from_slice(&[0x48, 0x8d, 0x55, 0x0c]); // lea rdx, [rbp + 12]: the arguments
    c.extend_from_slice(&[0x49, 0x89, 0xe0]); // mov r8, rsp: the Caller record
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

/// What the gate saved of the 32-bit caller (in 64-bit slots, low halves
/// meaningful), and where its arguments are.
#[repr(C)]
pub struct Caller {
    pub edi: u64,
    pub esi: u64,
    pub ebx: u64,
    number: u64,
    pub ebp: u64,
}

/// `call32_code` as a Windows x64 function: `(function, arguments, count,
/// ebp) -> EDX:EAX`; a non-zero `ebp` is loaded into EBP for the call
/// (exception filters and handlers find their frame through it). It must
/// run on a stack below 4 GiB: EBX keeps the stack pointer while the
/// 32-bit function runs, which preserves it.
fn call32_code() -> Vec<u8> {
    let mut c = Vec::new();
    // Save the registers the Windows x64 convention preserves and the
    // 32-bit code may change: rbx, rbp, rsi, rdi, r12-r15, xmm6-xmm15.
    c.extend_from_slice(&[0x53, 0x55, 0x56, 0x57]); // push rbx, rbp, rsi, rdi
    c.extend_from_slice(&[0x41, 0x54, 0x41, 0x55, 0x41, 0x56, 0x41, 0x57]); // push r12-r15
    c.extend_from_slice(&[0x48, 0x81, 0xec, 0xa8, 0, 0, 0]); // sub rsp, 168
    for x in 6u8..16 {
        // movdqu [rsp + 16 * (x - 6)], xmmx
        c.extend_from_slice(&movdqu(0x7f, x));
    }
    c.extend_from_slice(&[0x48, 0x89, 0xe3]); // mov rbx, rsp
    c.extend_from_slice(&[0x4c, 0x89, 0xc0]); // mov rax, r8
    c.extend_from_slice(&[0x48, 0xc1, 0xe0, 0x02]); // shl rax, 2
    c.extend_from_slice(&[0x48, 0x29, 0xc4]); // sub rsp, rax
    c.extend_from_slice(&[0x48, 0x83, 0xe4, 0xf0]); // and rsp, -16
    c.extend_from_slice(&[0x49, 0x89, 0xca]); // mov r10, rcx
    c.extend_from_slice(&[0x44, 0x89, 0xc9]); // mov ecx, r9d: the EBP to load
    c.extend_from_slice(&[0x48, 0x89, 0xd6]); // mov rsi, rdx
    c.extend_from_slice(&[0x48, 0x89, 0xe7]); // mov rdi, rsp
    c.extend_from_slice(&[0x4d, 0x89, 0xc3]); // mov r11, r8
    c.extend_from_slice(&[0x87, 0xca]); // xchg edx, ecx: EBP to EDX
    c.extend_from_slice(&[0x4c, 0x89, 0xd9]); // mov rcx, r11
    c.push(0xfc); // cld
    c.extend_from_slice(&[0xf3, 0xa5]); // rep movsd: the arguments
    c.extend_from_slice(&[0x44, 0x89, 0xd0]); // mov eax, r10d
    let tramp = CALL32 + c.len() as u64 + 2 + 5 + 2;
    c.extend_from_slice(&[0x6a, CODE32 as u8]); // push CODE32
    c.push(0x68); // push tramp
    c.extend_from_slice(&(tramp as u32).to_le_bytes());
    c.extend_from_slice(&[0x48, 0xcb]); // retfq
    // tramp, 32-bit code:
    c.extend_from_slice(&[0x85, 0xd2]); // test edx, edx
    c.extend_from_slice(&[0x74, 0x02]); // jz +2
    c.extend_from_slice(&[0x89, 0xd5]); // mov ebp, edx
    c.extend_from_slice(&[0xff, 0xd0]); // call eax
    let back = CALL32 + c.len() as u64 + 7;
    c.push(0xea); // jmp far CODE64:back
    c.extend_from_slice(&(back as u32).to_le_bytes());
    c.extend_from_slice(&(CODE64 as u16).to_le_bytes());
    // back, 64-bit code:
    c.extend_from_slice(&[0x89, 0xdb]); // mov ebx, ebx
    c.extend_from_slice(&[0x48, 0x89, 0xdc]); // mov rsp, rbx
    c.extend_from_slice(&[0x48, 0xc1, 0xe2, 0x20]); // shl rdx, 32
    c.extend_from_slice(&[0x89, 0xc0]); // mov eax, eax
    c.extend_from_slice(&[0x48, 0x09, 0xd0]); // or rax, rdx
    for x in 6u8..16 {
        // movdqu xmmx, [rsp + 16 * (x - 6)]
        c.extend_from_slice(&movdqu(0x6f, x));
    }
    c.extend_from_slice(&[0x48, 0x81, 0xc4, 0xa8, 0, 0, 0]); // add rsp, 168
    c.extend_from_slice(&[0x41, 0x5f, 0x41, 0x5e, 0x41, 0x5d, 0x41, 0x5c]); // pop r15-r12
    c.extend_from_slice(&[0x5f, 0x5e, 0x5d, 0x5b]); // pop rdi, rsi, rbp, rbx
    c.push(0xc3); // ret
    c
}

/// `movdqu` between xmm`x` and [rsp + 16 * (x - 6)]; `op` 0x7f stores,
/// 0x6f loads.
fn movdqu(op: u8, x: u8) -> Vec<u8> {
    let mut c = alloc::vec![0xf3];
    if x >= 8 {
        c.push(0x44); // REX.R
    }
    c.extend_from_slice(&[0x0f, op]);
    let reg = (x & 7) << 3;
    let disp = 16 * (x as u32 - 6);
    match disp {
        0 => c.extend_from_slice(&[0x04 | reg, 0x24]),
        1..=0x7f => c.extend_from_slice(&[0x44 | reg, 0x24, disp as u8]),
        _ => {
            c.extend_from_slice(&[0x84 | reg, 0x24]);
            c.extend_from_slice(&disp.to_le_bytes());
        }
    }
    c
}

/// 32-bit machine code for the C runtime's `_setjmp3` and `longjmp`,
/// which must see and set the caller's registers. The `jmp_buf` layout is
/// Microsoft's: EBP, EBX, EDI, ESI, ESP, EIP, then the SEH registration.
const NATIVE_CODE: &[u8] = &[
    // _setjmp3 (offset 0):
    0x8b, 0x54, 0x24, 0x04, // mov edx, [esp + 4]: the jmp_buf
    0x89, 0x2a, // mov [edx], ebp
    0x89, 0x5a, 0x04, // mov [edx + 4], ebx
    0x89, 0x7a, 0x08, // mov [edx + 8], edi
    0x89, 0x72, 0x0c, // mov [edx + 12], esi
    0x8d, 0x4c, 0x24, 0x04, // lea ecx, [esp + 4]: ESP after the return
    0x89, 0x4a, 0x10, // mov [edx + 16], ecx
    0x8b, 0x0c, 0x24, // mov ecx, [esp]: the return address
    0x89, 0x4a, 0x14, // mov [edx + 20], ecx
    0x64, 0xa1, 0, 0, 0, 0, // mov eax, fs:[0]: the SEH chain
    0x89, 0x42, 0x18, // mov [edx + 24], eax
    0x31, 0xc0, // xor eax, eax
    0xc3, // ret
    // longjmp (offset 40):
    0x8b, 0x54, 0x24, 0x04, // mov edx, [esp + 4]: the jmp_buf
    0x8b, 0x44, 0x24, 0x08, // mov eax, [esp + 8]: the value
    0x85, 0xc0, // test eax, eax
    0x75, 0x01, // jnz +1
    0x40, // inc eax: 0 comes back as 1
    0x8b, 0x4a, 0x18, // mov ecx, [edx + 24]
    0x64, 0x89, 0x0d, 0, 0, 0, 0, // mov fs:[0], ecx
    0x8b, 0x2a, // mov ebp, [edx]
    0x8b, 0x5a, 0x04, // mov ebx, [edx + 4]
    0x8b, 0x7a, 0x08, // mov edi, [edx + 8]
    0x8b, 0x72, 0x0c, // mov esi, [edx + 12]
    0x8b, 0x62, 0x10, // mov esp, [edx + 16]
    0xff, 0x62, 0x14, // jmp [edx + 20]
    // frame call (offset 80), `(function, ebp)`: calls a funclet with EBP
    // set to its frame; funclets may change EBX, ESI and EDI, which this
    // keeps for the caller.
    0x53, 0x56, 0x57, 0x55, // push ebx, esi, edi, ebp
    0x8b, 0x44, 0x24, 0x14, // mov eax, [esp + 20]: the function
    0x8b, 0x6c, 0x24, 0x18, // mov ebp, [esp + 24]: its frame
    0xff, 0xd0, // call eax
    0x5d, 0x5f, 0x5e, 0x5b, // pop ebp, edi, esi, ebx
    0xc3, // ret
    // thiscall (offset 99), `(function, this, arguments...)`: calls a
    // member function with `this` in ECX and the arguments on the stack.
    0x58, // pop eax: the return address
    0x5a, // pop edx: the function
    0x59, // pop ecx: this
    0x50, // push eax
    0xff, 0xe2, // jmp edx
];

/// Offsets of the functions in [`NATIVE_CODE`].
pub const NATIVE_SETJMP: u32 = 0;
pub const NATIVE_LONGJMP: u32 = 40;
pub const NATIVE_FRAME_CALL: u32 = 80;
pub const NATIVE_THISCALL: u32 = 99;
const _: () = assert!(
    NATIVE_CODE[NATIVE_LONGJMP as usize - 1] == 0xc3
        && NATIVE_CODE[NATIVE_LONGJMP as usize] == 0x8b
        && NATIVE_CODE[NATIVE_FRAME_CALL as usize - 3] == 0xff
        && NATIVE_CODE[NATIVE_FRAME_CALL as usize] == 0x53
        && NATIVE_CODE[NATIVE_THISCALL as usize - 1] == 0xc3
        && NATIVE_CODE.len() == NATIVE_THISCALL as usize + 6
        && NATIVE + NATIVE_CODE.len() as u64 <= EAX_SHIMS
);

/// The 32-bit address of the native function at `offset`.
pub fn native(offset: u32) -> u32 {
    (NATIVE + offset as u64) as u32
}

/// Shims for functions that take an argument in EAX (`__CxxFrameHandler3`):
/// `pop ecx; push eax; push ecx; jmp stub`, so that the stub sees EAX as
/// its first argument.
const EAX_SHIMS: u64 = AREA + 0x800;
const EAX_SHIM_SIZE: u64 = 16;

fn eax_shim(stub: u32) -> Option<u32> {
    let s = state();
    let at = EAX_SHIMS + s.eax_shims * EAX_SHIM_SIZE;
    if at + EAX_SHIM_SIZE > STUBS {
        return None;
    }
    s.eax_shims += 1;
    let mut code = [0xccu8; EAX_SHIM_SIZE as usize];
    code[..3].copy_from_slice(&[0x59, 0x50, 0x51]);
    code[3] = 0xe9;
    let rel = (stub as i64 - (at as i64 + 8)) as i32;
    code[4..8].copy_from_slice(&rel.to_le_bytes());
    write(at, &code);
    Some(at as u32)
}

/// A stub for one import: `mov eax, number | pop << 16; jmp far CODE64:gate`.
fn stub(name: String, pop: u16, target: Target) -> Option<u32> {
    let list = &mut state().entries;
    let index = list.len() as u64;
    if STUBS + (index + 1) * STUB_SIZE > REVERSE {
        return None;
    }
    list.push(Entry { name, target });
    let mut code = [0xccu8; STUB_SIZE as usize];
    code[0] = 0xb8;
    code[1..5].copy_from_slice(&(index as u32 | (pop as u32) << 16).to_le_bytes());
    code[5] = 0xea;
    code[6..10].copy_from_slice(&(AREA as u32).to_le_bytes());
    code[10..12].copy_from_slice(&(CODE64 as u16).to_le_bytes());
    let at = STUBS + index * STUB_SIZE;
    write(at, &code);
    Some(at as u32)
}

/// The 32-bit address an import slot gets: a thunk, the address of a
/// variable or of native code, or a stub reporting a missing function
/// (`provided` tells which).
pub fn import(dll: &str, function: &str) -> Option<(u32, bool)> {
    use crate::api::thunk32::{Imp, find};
    let name = alloc::format!("{dll}!{function}");
    let Some((index, stdcall, f)) = find(dll, function) else {
        return Some((stub(name, 0, Target::Missing)?, false));
    };
    let raw = |n: &str| crate::api::raw_export(index, n.as_bytes());
    let (target, slots) = match f.imp {
        Imp::Same | Imp::Named(_) => {
            let n = if let Imp::Named(n) = f.imp { n } else { f.name };
            let Some(address) = raw(n) else {
                return Some((stub(name, 0, Target::Missing)?, false));
            };
            let raw = crate::api::is_raw(n);
            (Target::Win64 { address, args: f.args.as_bytes(), ret: f.ret, raw }, slots(f.args))
        }
        Imp::Custom(c) => (Target::Custom(c), slots(f.args)),
        Imp::CustomEax(c) => {
            let stub = stub(name, 0, Target::Custom(c))?;
            return Some((eax_shim(stub)?, true));
        }
        Imp::Data => return Some((raw(f.name)? as u32, true)),
        Imp::DataAt(at) => return Some((at(), true)),
        Imp::Native(offset) => return Some(((NATIVE + offset as u64) as u32, true)),
    };
    let variadic = f.args.contains('.');
    let pop = if stdcall && !variadic { slots * 4 } else { 0 };
    Some((stub(name, pop, target)?, true))
}

/// Argument slots (4 bytes each) a signature takes.
fn slots(args: &str) -> u16 {
    args.bytes().map(|c| if matches!(c, b'q' | b'd') { 2 } else { 1 }).sum::<u16>()
        - args.contains('.') as u16
}

// ---- Procedures passed between the two sides --------------------------------
//
// winrun keeps window procedures, timer procedures and the like as 64-bit
// function addresses and calls them as Windows x64 functions. A procedure
// of a 32-bit program gets a reverse thunk, 64-bit code in the thunk area
// that calls [`crate::gui32::proc_entry`] with the procedure and its kind
// (whether its arguments are those of a window procedure, whose message
// parameters may need converting); the program gets its own procedure
// back wherever Windows would return it. A 64-bit procedure of winrun's
// (the one of a built-in window class) gets a stub when the program asks
// for it, so that it can call it like its own.

const REVERSE: u64 = AREA + 0x8_0000;
const REVERSE_SIZE: u64 = 32;

/// Reverse thunks: `mov r10, target | kind << 32; mov rax, winrun_proc32;
/// jmp rax`.
fn reverse_thunk(at: u64, tag: u64) {
    let mut c = [0xccu8; REVERSE_SIZE as usize];
    c[0..2].copy_from_slice(&[0x49, 0xba]);
    c[2..10].copy_from_slice(&tag.to_le_bytes());
    c[10..12].copy_from_slice(&[0x48, 0xb8]);
    c[12..20].copy_from_slice(&(winrun_proc32 as *const () as u64).to_le_bytes());
    c[20..22].copy_from_slice(&[0xff, 0xe0]);
    write(at, &c);
}

// The common part of the reverse thunks: passes R10 as a fifth argument
// and the address of the caller's fifth argument (for procedures with
// more than four) as a sixth.
core::arch::global_asm!(
    ".global winrun_proc32",
    "winrun_proc32:",
    "sub rsp, 0x38",
    "mov [rsp + 0x20], r10",
    "lea rax, [rsp + 0x60]",
    "mov [rsp + 0x28], rax",
    "call {entry}",
    "add rsp, 0x38",
    "ret",
    entry = sym crate::gui32::proc_entry,
);

unsafe extern "win64" {
    fn winrun_proc32();
}

/// The 64-bit procedure for a procedure `p` of the 32-bit program (0 for
/// none): its reverse thunk, made the first time; a stub of winrun's own
/// function comes back as that function.
pub fn proc64(p: u32, kind: u32) -> u64 {
    let p64 = p as u64;
    if p == 0 || (REVERSE..AREA + AREA_SIZE).contains(&p64) {
        return p64;
    }
    if let Some(i) = p64.checked_sub(STUBS).map(|o| o / STUB_SIZE)
        && p64 < REVERSE
        && let Some(Entry { target: Target::Win64 { address, .. }, .. }) =
            state().entries.get(i as usize)
    {
        return *address;
    }
    let s = state();
    let i = match s.reverse.iter().position(|&e| e == (p, kind)) {
        Some(i) => i,
        None => {
            let i = s.reverse.len();
            let at = REVERSE + i as u64 * REVERSE_SIZE;
            if at + REVERSE_SIZE > AREA + AREA_SIZE {
                return 0;
            }
            s.reverse.push((p, kind));
            reverse_thunk(at, p64 | (kind as u64) << 32);
            i
        }
    };
    REVERSE + i as u64 * REVERSE_SIZE
}

/// The address the 32-bit program sees for the 64-bit procedure `p`: its
/// own procedure for a reverse thunk, else a stub that calls `p` as a
/// window procedure (`stdcall`, four arguments).
pub fn proc32(p: u64) -> u32 {
    if p == 0 {
        return 0;
    }
    if let Some(i) = p.checked_sub(REVERSE).map(|o| o / REVERSE_SIZE)
        && let Some(&(target, _)) = state().reverse.get(i as usize)
    {
        return target;
    }
    if let Some(&(_, stub32)) = state().forward.iter().find(|e| e.0 == p) {
        return stub32;
    }
    let target = Target::Win64 { address: p, args: b"huui", ret: b'i', raw: false };
    let Some(stub32) = stub(alloc::format!("winrun!{p:#x}"), 16, target) else {
        return 0;
    };
    state().forward.push((p, stub32));
    stub32
}

/// The 64-bit module handle of a 32-bit one.
pub fn module64(h: u32) -> u64 {
    let h = h as u64;
    match h.checked_sub(MODULES32) {
        Some(off) if off.is_multiple_of(0x1_0000) => {
            crate::api::module_handle((off >> 16) as usize)
        }
        _ => h,
    }
}

/// The 32-bit module handle of a 64-bit one (the program's own image is
/// below 4 GiB already).
pub fn module32(h: u64) -> u32 {
    match crate::api::module_index(h) {
        Some(i) => (MODULES32 + ((i as u64) << 16)) as u32,
        None => h as u32,
    }
}

/// Called by the gate (64-bit, on the program's 32-bit stack) for the
/// function `number`, with its arguments at `args`.
extern "win64" fn dispatch(number: u32, args: *const u32, caller: *const Caller) -> u64 {
    write32(teb32() + teb::CALLER, caller as u32);
    // SAFETY: entries are only added while loading, before any thread of
    // the program runs, so reading them needs no lock.
    let Some(e) = (unsafe { &*STATE.0.get() }).entries.get((number & 0xffff) as usize) else {
        process::exit(0xc000_0139)
    };
    // Functions that only touch the caller's memory, or wait, run without
    // the winrun lock, as for x64 programs.
    let raw = matches!(e.target, Target::Win64 { raw: true, .. });
    if !raw {
        crate::threads::ensure_locked();
    }
    process::set_last_error(read32(teb32() + teb::LAST_ERROR));
    let r = match e.target {
        Target::Win64 { address, args: sig, ret, .. } => {
            let mut v = [0u64; 16];
            // Out parameters of pointer size: winrun's function writes 8
            // bytes into `wide`, and the low 4 go to the program's slot.
            let mut wide = [0u64; 16];
            let mut out_at = [0u32; 16];
            let mut at = args;
            for (k, (slot, &c)) in v.iter_mut().zip(sig).enumerate() {
                let mut next = || {
                    // SAFETY: the 32-bit caller pushed the arguments its
                    // signature lists.
                    let x = unsafe { at.read_unaligned() };
                    // SAFETY: stays within (or one past) the arguments.
                    at = unsafe { at.add(1) };
                    x
                };
                *slot = match c {
                    b'i' | b'h' => next() as i32 as i64 as u64,
                    b'm' => module64(next()),
                    b'q' | b'd' => {
                        let lo = next() as u64;
                        lo | (next() as u64) << 32
                    }
                    // The variadic rest: a pointer to it (a va_list).
                    b'.' => at as u64,
                    b'H' | b'P' | b'M' | b'Z' => match next() {
                        0 => 0,
                        to => {
                            out_at[k] = to;
                            // `Z` is read too: an in-out size.
                            wide[k] = if c == b'Z' { read32(to as u64) as u64 } else { 0 };
                            &raw mut wide[k] as u64
                        }
                    },
                    _ => next() as u64,
                };
            }
            // SAFETY: `address` is winrun's function for this import,
            // whose parameters the signature describes.
            let r = unsafe { call64(address, &v) };
            for (k, &c) in sig.iter().enumerate() {
                let to = out_at.get(k).copied().unwrap_or(0);
                if to == 0 {
                    continue;
                }
                let x = wide[k];
                let narrow = match c {
                    b'M' => module32(x),
                    b'P' if x >> 32 != 0 => {
                        let p = process::get();
                        p.console.finish();
                        println!(
                            "winrun: {}: {} gave an address above 4 GiB ({x:#x})",
                            p.name, e.name
                        );
                        process::exit(0xc000_0005)
                    }
                    _ => x as u32,
                };
                write32(to as u64, narrow);
            }
            match ret {
                b'm' => module32(r) as u64,
                b'p' if r >> 32 != 0 => {
                    let p = process::get();
                    p.console.finish();
                    println!(
                        "winrun: {}: {} returned an address above 4 GiB ({r:#x})",
                        p.name, e.name
                    );
                    process::exit(0xc000_0005)
                }
                _ => r,
            }
        }
        Target::Custom(f) => f(args),
        Target::Missing => {
            let p = process::get();
            p.console.finish();
            println!("winrun: {} called {}, which FoddiOS does not provide yet", p.name, e.name);
            crate::missing::report(&e.name);
            // STATUS_ENTRYPOINT_NOT_FOUND
            process::exit(0xc000_0139)
        }
    };
    write32(teb32() + teb::LAST_ERROR, process::last_error());
    if !raw {
        crate::threads::unlock();
    }
    r
}

/// Calls a Windows x64 function with up to 16 arguments, the first four
/// also in XMM0-XMM3 (so that `double` arguments arrive too).
///
/// # Safety
/// `f` is a Windows x64 function taking at most the arguments given.
pub unsafe fn call64(f: u64, a: &[u64; 16]) -> u64 {
    let r: u64;
    // SAFETY: copies the arguments to an aligned area of the stack (the
    // shadow space is its first 32 bytes) and calls `f`; r12, which the
    // callee preserves, restores the stack pointer.
    unsafe {
        core::arch::asm!(
            "mov r12, rsp",
            "sub rsp, 128",
            "and rsp, -16",
            "mov rdi, rsp",
            "mov ecx, 16",
            "cld",
            "rep movsq",
            "mov rcx, [rsp]",
            "mov rdx, [rsp + 8]",
            "mov r8, [rsp + 16]",
            "mov r9, [rsp + 24]",
            "movq xmm0, rcx",
            "movq xmm1, rdx",
            "movq xmm2, r8",
            "movq xmm3, r9",
            "call rax",
            "mov rsp, r12",
            inout("rax") f => r,
            inout("rsi") a.as_ptr() => _,
            out("rdi") _,
            out("r12") _,
            clobber_abi("win64"),
        )
    };
    r
}

/// Calls the 32-bit function `f` with `args` (pushed right to left, as
/// both `cdecl` and `stdcall` want) and returns EDX:EAX. Runs without the
/// winrun lock, as all calls into the program do.
pub fn call32(f: u32, args: &[u32]) -> u64 {
    call32_frame(f, 0, args)
}

/// [`call32`] with EBP set to `ebp` (if not 0) during the call.
pub fn call32_frame(f: u32, ebp: u32, args: &[u32]) -> u64 {
    let rsp: u64;
    // SAFETY: reads the stack pointer.
    unsafe { core::arch::asm!("mov {}, rsp", out(reg) rsp, options(nomem, nostack)) };
    if rsp >> 32 != 0 {
        // Only reached on the program's stack; anything else is a bug.
        println!("winrun: a 32-bit call from a stack above 4 GiB");
        process::exit(0xc000_0005)
    }
    let call = || {
        // SAFETY: CALL32 holds `call32_code`, a Windows x64 function; the
        // stack is below 4 GiB (checked above).
        let entry: extern "win64" fn(u64, *const u32, u64, u64) -> u64 =
            unsafe { core::mem::transmute(CALL32 as usize) };
        entry(f as u64, args.as_ptr(), args.len() as u64, ebp as u64)
    };
    if crate::threads::locked_by_me() { crate::threads::call_out(call) } else { call() }
}

/// The head of the thread's SEH chain (`FS:[0]`), and setting it.
pub fn exception_list() -> u32 {
    read32(teb32() + teb::EXCEPTION_LIST)
}

pub fn set_exception_list(v: u32) {
    write32(teb32() + teb::EXCEPTION_LIST, v)
}

/// The record and context of the C++ exception the thread is handling.
pub fn current_exception() -> (u32, u32) {
    (read32(teb32() + teb::CURRENT_EXCEPTION), read32(teb32() + teb::CURRENT_CONTEXT))
}

pub fn set_current_exception(record: u32, context: u32) {
    write32(teb32() + teb::CURRENT_EXCEPTION, record);
    write32(teb32() + teb::CURRENT_CONTEXT, context);
}

/// Where [`current_exception`]'s record is (what `__current_exception`
/// returns).
pub fn current_exception_slot() -> u32 {
    (teb32() + teb::CURRENT_EXCEPTION) as u32
}

/// The thread's stack bounds (base, limit).
pub fn stack_bounds() -> (u32, u32) {
    (read32(teb32() + teb::STACK_BASE), read32(teb32() + teb::STACK_LIMIT))
}

/// The registers the gate saved for the thread's latest 32-bit call, and
/// the address of that call's arguments (`args`, from the adapter).
pub fn caller() -> &'static Caller {
    // SAFETY: `dispatch` stored the gate's record, on the 32-bit stack,
    // before calling the adapter that asks.
    unsafe { &*(read32(teb32() + teb::CALLER) as usize as *const Caller) }
}

/// `CONTEXT` for x86: 0x2cc bytes. Only the integer and control registers
/// are used.
#[repr(C)]
#[derive(Clone)]
pub struct Context32(pub [u32; 0x2cc / 4]);

impl Context32 {
    pub const FLAGS: usize = 0;
    pub const FS: usize = 0x90 / 4;
    pub const ES: usize = 0x94 / 4;
    pub const DS: usize = 0x98 / 4;
    pub const EDI: usize = 0x9c / 4;
    pub const ESI: usize = 0xa0 / 4;
    pub const EBX: usize = 0xa4 / 4;
    pub const EDX: usize = 0xa8 / 4;
    pub const ECX: usize = 0xac / 4;
    pub const EAX: usize = 0xb0 / 4;
    pub const EBP: usize = 0xb4 / 4;
    pub const EIP: usize = 0xb8 / 4;
    pub const CS: usize = 0xbc / 4;
    pub const EFLAGS: usize = 0xc0 / 4;
    pub const ESP: usize = 0xc4 / 4;
    pub const SS: usize = 0xc8 / 4;

    /// A context with the segment registers of 32-bit code and
    /// CONTEXT_i386 | CONTROL | INTEGER | SEGMENTS.
    pub fn new() -> Context32 {
        let mut c = Context32([0; 0x2cc / 4]);
        c.0[Self::FLAGS] = 0x1_0007;
        c.0[Self::CS] = CODE32 as u32;
        for r in [Self::DS, Self::ES, Self::FS, Self::SS] {
            c.0[r] = DATA as u32;
        }
        c.0[Self::EFLAGS] = 0x202;
        c
    }
}

/// Continues 32-bit code with the registers of `c` (the integer and
/// control ones). Releases the winrun lock: the frames of winrun below
/// are abandoned.
pub fn resume32(c: &Context32) -> ! {
    if crate::threads::locked_by_me() {
        crate::threads::unlock();
    }
    let r = &c.0;
    // Only the arithmetic flags and DF come from the context; IF stays set.
    let flags = (r[Context32::EFLAGS] & 0xcd5) as u64 | 0x202;
    // SAFETY: builds an interrupt return frame for 32-bit code at the
    // context's EIP and ESP (below 4 GiB, the program's), loads its
    // registers and returns to it; nothing of winrun's runs after.
    unsafe {
        core::arch::asm!(
            "push {ss}",
            "push {esp}",
            "push {flags}",
            "push {cs}",
            "push {eip}",
            "mov eax, [r15 + 0xb0]",
            "mov ecx, [r15 + 0xac]",
            "mov edx, [r15 + 0xa8]",
            "mov ebx, [r15 + 0xa4]",
            "mov esi, [r15 + 0xa0]",
            "mov edi, [r15 + 0x9c]",
            "mov ebp, [r15 + 0xb4]",
            "iretq",
            ss = in(reg) DATA,
            esp = in(reg) r[Context32::ESP] as u64,
            flags = in(reg) flags,
            cs = in(reg) CODE32,
            eip = in(reg) r[Context32::EIP] as u64,
            in("r15") r.as_ptr(),
            options(noreturn),
        )
    }
}

/// Registers the program's static TLS (the template already holds the
/// zero fill) and its callbacks; returns the TLS index.
pub fn set_tls(template: Vec<u8>, callbacks: Vec<u32>) -> u32 {
    let s = state();
    s.tls = Some(template);
    s.tls_callbacks = callbacks;
    0
}

/// Starts the program's 32-bit entry point on its stack, after its TLS
/// callbacks. If the entry point returns, its result ends the process
/// (through `ExitProcess`).
pub fn run(entry: u64, stack_size: u64) -> ! {
    state().stack_size = stack_size;
    let exit = import("kernel32.dll", "ExitProcess").map(|(a, _)| a).unwrap_or(0);
    // The return stub: push eax; call exit; (int3).
    let rel = (exit as i64 - (RETURN_STUB as i64 + 6)) as i32;
    let mut code = [0xccu8; 8];
    code[0] = 0x50;
    code[1] = 0xe8;
    code[2..6].copy_from_slice(&rel.to_le_bytes());
    write(RETURN_STUB, &code);
    write32(teb32() + teb::STACK_BASE, STACK_TOP as u32);
    write32(teb32() + teb::STACK_LIMIT, (STACK_TOP - stack_size) as u32);
    write32(PEB32 + peb::IMAGE_BASE, process::get().image_base as u32);
    if let Some(t) = &state().tls {
        let block = t.clone().leak().as_ptr() as u32;
        let array = alloc::vec![block, 0].leak().as_ptr() as u32;
        write32(teb32() + teb::TLS_POINTER, array);
    }
    // The rest runs on the program's stack, which 32-bit code can reach.
    // SAFETY: the stack below STACK_TOP is mapped (see `main`); `start32`
    // never returns.
    unsafe {
        core::arch::asm!(
            "mov rsp, {top}",
            "call {start}",
            top = in(reg) STACK_TOP - 64,
            start = in(reg) start32 as *const () as usize,
            in("rcx") entry,
            options(noreturn),
        )
    }
}

/// Runs the TLS callbacks (DLL_PROCESS_ATTACH) and enters the program.
extern "win64" fn start32(entry: u64) -> ! {
    let base = process::get().image_base as u32;
    for f in state().tls_callbacks.clone() {
        call32(f, &[base, 1, 0]);
    }
    println!("winrun: {}: starting 32-bit code", process::get().name);
    // The entry point is entered as if called: its return address on a
    // 16-byte aligned stack.
    let esp = STACK_TOP - 16 + 12;
    // SAFETY: the stack below STACK_TOP is mapped (see `main`).
    unsafe { (esp as *mut u32).write(RETURN_STUB as u32) };
    // SAFETY: `entry` is the 32-bit program's entry point, below 4 GiB,
    // and `esp` its stack; DS and ES get the flat user data segment, and
    // the far return switches to 32-bit code and never comes back here.
    unsafe {
        core::arch::asm!(
            "mov ds, {data:x}",
            "mov es, {data:x}",
            "mov rsp, {esp}",
            "push {cs}",
            "push {entry}",
            "retfq",
            data = in(reg) DATA,
            esp = in(reg) esp,
            cs = in(reg) CODE32,
            entry = in(reg) entry,
            options(noreturn),
        )
    }
}
