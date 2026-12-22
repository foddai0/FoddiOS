//! Threads of the Windows program, and the lock around winrun itself.
//!
//! **The winrun lock.** winrun's own state (heap, handles, console, files)
//! is not written for concurrent use, so one lock protects all of it: a
//! thread holds it exactly while it runs winrun code, and never while it
//! runs the program's code or waits. Every function a program imports is
//! reached through a small thunk that takes the lock, calls the function
//! and releases the lock on return (`winrun_api_enter` / `winrun_api_leave`
//! below). The thunk replaces the return address on the stack with its own
//! exit and remembers the real one per thread, so the function still finds
//! its stack arguments where the Windows calling convention puts them.
//! Functions that touch nothing shared (critical sections, the last error,
//! TLS values...) are exported "raw", without a thunk; the exception entry
//! points are raw too, because they need the real return address, and take
//! the lock themselves ([`ensure_locked`]).
//!
//! When winrun calls back into the program (a thread's start function, an
//! exception filter, a `qsort` comparison...) it releases the lock around
//! the call with [`call_out`]; a wait does the same. When an exception
//! handler resumes the program in an outer frame, the abandoned calls never
//! return: [`resume_at`] drops their remembered return addresses and
//! releases the lock.
//!
//! **Threads.** Each thread has a record ([`Thread`]) reachable from its
//! TEB, with the state that is per thread: the thunk's return addresses and
//! the exception dispatch state. `CreateThread` gives a thread a slot of
//! address space with its stack and TEB; slots are reused.

use crate::api::{cxx, seh};
use crate::layout::*;
use crate::memory::map_fresh;
use crate::process::{self, teb};
use crate::sync::Waitable;
use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU32, Ordering};
use libfoddi::{ipc, syscall};

/// Deepest nesting of API calls on one thread (an API function calling
/// back into the program, which calls an API function...).
const MAX_DEPTH: usize = 64;

/// The per-thread record. The first fields are used by the thunk code
/// below at fixed offsets.
#[repr(C)]
pub struct Thread {
    /// Number of API calls in progress on this thread (offset 0).
    depth: u64,
    /// The function the thunk is about to call (offset 8).
    target: u64,
    /// The Windows thread id (offset 16).
    pub id: u32,
    _pad: u32,
    /// Per API call in progress: the real return address and the stack
    /// pointer of the caller after the return (offset 24).
    shadow: [[u64; 2]; MAX_DEPTH],
    pub teb: u64,
    /// Exception dispatches and unwinds in progress.
    pub seh: seh::State,
    /// C++ catch blocks being run.
    pub catches: cxx::Catches,
    /// C++ catch blocks of 32-bit code being run.
    pub catches32: crate::cxx32::Catches32,
    /// Message parameters converted for 32-bit window procedures.
    pub gui32: crate::gui32::State32,
    /// The object behind the thread's handles.
    pub object: Option<Arc<Waitable>>,
    /// The thread's slot ([`SLOT_NONE`] for the first thread).
    slot: usize,
    in_use: bool,
    start: u64,
    param: u64,
    /// The start function is 32-bit code (`win32`).
    start32: bool,
    /// 0 until the thread may run (it starts suspended or its creator is
    /// still setting it up).
    gate: AtomicU32,
    /// The thread's static TLS blocks (one per module with TLS) and the
    /// array pointing at them (`ThreadLocalStoragePointer`, never resized).
    tls_blocks: Vec<Vec<u8>>,
    tls_array: Vec<u64>,
}

const SLOT_NONE: usize = usize::MAX;

/// 0 free, 1 held, 2 held and another thread waits.
static LOCK: AtomicU32 = AtomicU32::new(0);
/// Id of the thread holding the lock, or 0.
static OWNER: AtomicU32 = AtomicU32::new(0);

struct Table {
    /// Records by slot (never freed, reused).
    slots: Vec<*mut Thread>,
    /// Threads that have not ended.
    live: usize,
    next_id: u32,
    /// The first thread's record.
    main: *mut Thread,
}

struct Global(UnsafeCell<Table>);

// SAFETY: only touched while holding the winrun lock (or before the
// program has a second thread).
unsafe impl Sync for Global {}

static TABLE: Global = Global(UnsafeCell::new(Table {
    slots: Vec::new(),
    live: 1,
    next_id: 0x1000,
    main: core::ptr::null_mut(),
}));

fn table() -> &'static mut Table {
    // SAFETY: see `Global`; no caller keeps the reference across a call out.
    unsafe { &mut *TABLE.0.get() }
}

// ---- The current thread ----------------------------------------------------

/// The TEB of the running thread.
pub fn current_teb() -> u64 {
    let v: u64;
    // SAFETY: GS points at the thread's TEB, whose self pointer is at 0x30.
    unsafe {
        core::arch::asm!("mov {}, gs:[0x30]", out(reg) v, options(nostack, readonly, preserves_flags))
    };
    v
}

/// The running thread's record.
pub fn current() -> &'static mut Thread {
    let v: u64;
    // SAFETY: every thread's TEB holds its record's address there.
    unsafe {
        core::arch::asm!("mov {}, gs:[0x1f00]", out(reg) v, options(nostack, readonly, preserves_flags));
        &mut *(v as *mut Thread)
    }
}

/// The running thread's Windows id.
pub fn current_id() -> u32 {
    let v: u32;
    // SAFETY: the thread id field of the TEB.
    unsafe {
        core::arch::asm!("mov {:e}, gs:[0x48]", out(reg) v, options(nostack, readonly, preserves_flags))
    };
    v
}

/// The TEB address and start function of the live thread `id`, and how
/// many threads the process has (`NtQueryInformationThread`,
/// `NtQuerySystemInformation`).
pub fn info(id: u32) -> Option<(u64, u64)> {
    let t = table();
    let mut records: Vec<*mut Thread> = t.slots.clone();
    records.push(t.main);
    records.into_iter().find_map(|r| {
        if r.is_null() {
            return None;
        }
        // SAFETY: records are never freed.
        let r = unsafe { &*r };
        (r.id == id && (r.in_use || r.slot == SLOT_NONE)).then_some((r.teb, r.start))
    })
}

/// The ids of the live threads, the first thread first.
pub fn ids() -> Vec<u32> {
    let t = table();
    let mut out = Vec::new();
    if !t.main.is_null() {
        // SAFETY: records are never freed.
        out.push(unsafe { &*t.main }.id);
    }
    for &r in &t.slots {
        // SAFETY: as above.
        let r = unsafe { &*r };
        if r.in_use {
            out.push(r.id);
        }
    }
    out
}

// ---- The winrun lock -------------------------------------------------------

/// Takes the winrun lock.
pub fn lock() {
    if LOCK.compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed).is_err() {
        lock_slow();
    }
    OWNER.store(current_id(), Ordering::Relaxed);
}

extern "win64" fn lock_slow() {
    while LOCK.swap(2, Ordering::Acquire) != 0 {
        syscall::futex_wait(LOCK.as_ptr(), 2, syscall::FOREVER);
    }
}

extern "win64" fn wake_one() {
    syscall::futex_wake(LOCK.as_ptr(), 1);
}

/// Releases the winrun lock.
pub fn unlock() {
    OWNER.store(0, Ordering::Relaxed);
    if LOCK.swap(0, Ordering::Release) == 2 {
        wake_one();
    }
}

/// Whether the running thread holds the winrun lock.
pub fn locked_by_me() -> bool {
    OWNER.load(Ordering::Relaxed) == current_id()
}

/// Takes the lock unless this thread already holds it: for entry points
/// reached both from the program and from winrun.
pub fn ensure_locked() {
    if OWNER.load(Ordering::Relaxed) != current_id() {
        lock();
    }
}

/// Runs `f`, which calls into the program or waits, without the lock.
pub fn call_out<R>(f: impl FnOnce() -> R) -> R {
    unlock();
    let r = f();
    lock();
    r
}

/// Execution resumes in the program frame whose stack pointer is `rsp`
/// (an exception was handled): the API calls made from deeper frames never
/// return, and the lock is released.
pub fn resume_at(rsp: u64) {
    let t = current();
    while t.depth > 0 && t.shadow[t.depth as usize - 1][1] <= rsp {
        t.depth -= 1;
    }
    if OWNER.load(Ordering::Relaxed) == t.id {
        unlock();
    }
}

// `winrun_api_enter`: reached from a thunk with the function in R10 and the
// program's registers and stack untouched. Takes the lock, remembers the
// return address and the caller's stack pointer, makes the function return
// to `winrun_api_leave` and jumps to it. RAX, R10 and R11 are free to use
// (volatile and not arguments).
//
// `winrun_api_leave`: the function returned here. Releases the lock and
// returns to the program. RAX and XMM0 hold the result; winrun's Rust code
// never uses SSE registers, so only RAX needs saving around a call.
core::arch::global_asm!(
    ".global winrun_api_enter",
    "winrun_api_enter:",
    "mov r11, gs:[0x1f00]",
    "mov [r11 + 8], r10",
    "xor eax, eax",
    "mov r10d, 1",
    "lock cmpxchg dword ptr [rip + {lock}], r10d",
    "jne 2f",
    "1:",
    "mov r10d, [r11 + 16]",
    "mov dword ptr [rip + {owner}], r10d",
    "mov rax, [r11]",
    "cmp rax, {max}",
    "jae 3f",
    "shl rax, 4",
    "mov r10, [rsp]",
    "mov [r11 + rax + 24], r10",
    "lea r10, [rsp + 8]",
    "mov [r11 + rax + 32], r10",
    "inc qword ptr [r11]",
    "lea r10, [rip + winrun_api_leave]",
    "mov [rsp], r10",
    "jmp qword ptr [r11 + 8]",
    "2:",
    "push rcx",
    "push rdx",
    "push r8",
    "push r9",
    "push r11",
    "sub rsp, 32",
    "call {lock_slow}",
    "add rsp, 32",
    "pop r11",
    "pop r9",
    "pop r8",
    "pop rdx",
    "pop rcx",
    "jmp 1b",
    "3:",
    "ud2",
    //
    ".global winrun_api_leave",
    "winrun_api_leave:",
    "mov r11, gs:[0x1f00]",
    "dec qword ptr [r11]",
    "mov rcx, [r11]",
    "shl rcx, 4",
    "mov r10, [r11 + rcx + 24]",
    "mov dword ptr [rip + {owner}], 0",
    "xor ecx, ecx",
    "xchg dword ptr [rip + {lock}], ecx",
    "cmp ecx, 2",
    "jne 4f",
    "push rax",
    "push r10",
    "sub rsp, 32",
    "call {wake}",
    "add rsp, 32",
    "pop r10",
    "pop rax",
    "4:",
    "jmp r10",
    lock = sym LOCK,
    owner = sym OWNER,
    max = const MAX_DEPTH,
    lock_slow = sym lock_slow,
    wake = sym wake_one,
);

unsafe extern "C" {
    fn winrun_api_enter();
}

// ---- Thunks ----------------------------------------------------------------

const THUNK_SIZE: u64 = 32;
const THUNK_AREA: u64 = 512 << 10;

struct Thunks {
    mapped: bool,
    /// (function, thunk), sorted by function.
    made: Vec<(u64, u64)>,
}

struct ThunkTable(UnsafeCell<Thunks>);

// SAFETY: as for `Global`.
unsafe impl Sync for ThunkTable {}

static THUNKS_MADE: ThunkTable =
    ThunkTable(UnsafeCell::new(Thunks { mapped: false, made: Vec::new() }));

/// The thunk for the winrun function at `target`: what a program calls
/// instead of the function itself. `mov r10, target; mov rax, enter;
/// jmp rax`.
pub fn thunk(target: u64) -> Option<u64> {
    // SAFETY: see `ThunkTable`.
    let t = unsafe { &mut *THUNKS_MADE.0.get() };
    let at = match t.made.binary_search_by_key(&target, |e| e.0) {
        Ok(i) => return Some(t.made[i].1),
        Err(i) => i,
    };
    if !t.mapped {
        map_fresh(THUNKS, THUNK_AREA, ipc::MAP_EXECUTE, Some(THUNKS_WRITABLE)).ok()?;
        t.mapped = true;
    }
    let index = t.made.len() as u64;
    if (index + 1) * THUNK_SIZE > THUNK_AREA {
        return None;
    }
    let mut code = [0xccu8; THUNK_SIZE as usize];
    code[0..2].copy_from_slice(&[0x49, 0xba]);
    code[2..10].copy_from_slice(&target.to_le_bytes());
    code[10..12].copy_from_slice(&[0x48, 0xb8]);
    code[12..20].copy_from_slice(&(winrun_api_enter as *const () as u64).to_le_bytes());
    code[20..22].copy_from_slice(&[0xff, 0xe0]);
    // SAFETY: the writable alias of the thunk area is mapped and the slot
    // is inside it.
    unsafe {
        core::ptr::copy_nonoverlapping(
            code.as_ptr(),
            (THUNKS_WRITABLE + index * THUNK_SIZE) as *mut u8,
            code.len(),
        )
    };
    let address = THUNKS + index * THUNK_SIZE;
    t.made.insert(at, (target, address));
    Some(address)
}

// ---- Creating and ending threads -------------------------------------------

fn new_record(id: u32, teb: u64, slot: usize) -> Thread {
    Thread {
        depth: 0,
        target: 0,
        id,
        _pad: 0,
        shadow: [[0; 2]; MAX_DEPTH],
        teb,
        seh: seh::State::NEW,
        catches: cxx::Catches::NEW,
        catches32: crate::cxx32::Catches32::NEW,
        gui32: crate::gui32::State32::NEW,
        object: None,
        slot,
        in_use: true,
        start: 0,
        param: 0,
        start32: false,
        gate: AtomicU32::new(0),
        tls_blocks: Vec::new(),
        tls_array: alloc::vec![0; TLS_MODULES],
    }
}

/// Most modules with static TLS (`ThreadLocalStoragePointer` entries).
pub const TLS_MODULES: usize = 64;

impl Thread {
    /// Gives the thread its own copy of every module's static TLS data.
    fn fill_tls(&mut self) {
        for (i, template) in process::get().tls_templates.iter().enumerate() {
            let block = template.clone();
            self.tls_array[i] = block.as_ptr() as u64;
            self.tls_blocks.push(block);
        }
        write64(self.teb + teb::TLS_POINTER, self.tls_array.as_ptr() as u64);
    }
}

/// Registers a module's static TLS data: every thread, the running ones
/// included, gets a copy. Returns the module's TLS index, or `None` when
/// there are too many. Called with the lock held (or with one thread).
pub fn add_tls_module(template: Vec<u8>) -> Option<u32> {
    let p = process::get();
    let index = p.tls_templates.len();
    if index >= TLS_MODULES {
        return None;
    }
    let t = table();
    let mut records: Vec<*mut Thread> = t.slots.clone();
    records.push(t.main);
    for r in records {
        // SAFETY: records are never freed; the ones in use belong to live
        // threads, whose TLS arrays winrun owns.
        let r = unsafe { &mut *r };
        if r.in_use {
            let block = template.clone();
            r.tls_array[index] = block.as_ptr() as u64;
            r.tls_blocks.push(block);
        }
    }
    p.tls_templates.push(template);
    Some(index as u32)
}

fn read64(at: u64) -> u64 {
    // SAFETY: callers pass addresses inside a mapped TEB.
    unsafe { (at as *const u64).read() }
}

fn write64(addr: u64, value: u64) {
    // SAFETY: only used on mapped TEB pages.
    unsafe { (addr as *mut u64).write(value) };
}

/// Fills a TEB (zeroed memory) for the thread `record`.
fn fill_teb(at: u64, record: *mut Thread, id: u32, stack_top: u64, stack_size: u64) {
    write64(at + teb::STACK_BASE, stack_top);
    write64(at + teb::STACK_LIMIT, stack_top - stack_size);
    write64(at + teb::SELF, at);
    write64(at + teb::PROCESS_ID, syscall::getpid());
    write64(at + teb::THREAD_ID, id as u64);
    write64(at + teb::PEB, PEB);
    write64(at + teb::WINRUN, record as u64);
}

/// Sets up the first thread: its record and TEB (already mapped), and GS.
pub fn init_main() -> Result<(), i64> {
    let t = table();
    let id = t.next_id;
    t.next_id += 4;
    let mut main = new_record(id, TEB, SLOT_NONE);
    let object = Arc::new(Waitable::thread());
    object.set_thread_id(id);
    main.object = Some(object);
    let record = Box::into_raw(Box::new(main));
    t.main = record;
    fill_teb(TEB, record, id, STACK_TOP, 0);
    // SAFETY: just made.
    unsafe { (*record).fill_tls() };
    let r = syscall::set_gs_base(TEB);
    if r < 0 { Err(r) } else { Ok(()) }
}

/// The first thread's stack and static TLS are known once the program is
/// loaded.
pub fn finish_main(stack_size: u64) {
    write64(TEB + teb::STACK_LIMIT, STACK_TOP - stack_size);
}

/// Largest stack: one memory object, so that one `mem_unmap` frees it.
const MAX_STACK: u64 = 16 << 20;

/// Starts a thread of the program at `start(param)`. Returns its record
/// (for the id) and the object for its handle. Called with the lock held.
/// Where thread slot `i` starts, the offset of its TEB in it, and the
/// largest stack it holds. A 32-bit program's threads live below 4 GiB,
/// in smaller slots, with a 32-bit TEB after the 64-bit one.
fn slot_layout(i: usize) -> (u64, u64, u64) {
    if crate::win32::active() {
        (THREADS32 + i as u64 * THREAD_SLOT32, THREAD_TEB32, THREAD_TEB32 - PAGE)
    } else {
        (THREADS + i as u64 * THREAD_SLOT, THREAD_TEB, MAX_STACK)
    }
}

/// The 32-bit layout: 256 slots of 4 MiB from 0xa000_0000.
const THREADS32: u64 = 0xa000_0000;
const THREAD_SLOT32: u64 = 0x40_0000;
const THREAD_TEB32: u64 = 0x3f_0000;

pub fn create(
    start: u64,
    param: u64,
    stack_size: u64,
    suspended: bool,
    start32: bool,
) -> Option<(u32, Arc<Waitable>)> {
    let t = table();
    let slot = match t.slots.iter().position(|&r| {
        // SAFETY: records are never freed.
        !unsafe { &*r }.in_use
    }) {
        Some(i) => i,
        None => {
            if t.slots.len() as u64 >= THREAD_SLOTS {
                return None;
            }
            let i = t.slots.len();
            let (base, teb_offset, _) = slot_layout(i);
            // A 32-bit program's threads also get a page for the 32-bit TEB.
            let extra = if crate::win32::active() { PAGE } else { 0 };
            map_fresh(base + teb_offset, TEB_SIZE + extra, 0, None).ok()?;
            let record = Box::into_raw(Box::new(new_record(0, base + teb_offset, i)));
            // SAFETY: just allocated.
            unsafe { (*record).in_use = false };
            t.slots.push(record);
            i
        }
    };
    let (base, teb_offset, max_stack) = slot_layout(slot);
    let teb_at = base + teb_offset;
    let default = process::get().stack_size;
    let size =
        page_up(if stack_size == 0 { default } else { stack_size }).clamp(GRANULE, max_stack);
    // The stack: one object. A thread that just ended in this slot may
    // not have unmapped its stack yet; give it a moment.
    let mem = ipc::mem_create(size).ok()?;
    let mut mapped = false;
    for _ in 0..200 {
        if ipc::mem_map(mem, base).is_ok() {
            mapped = true;
            break;
        }
        syscall::sleep_ms(1);
    }
    let _ = ipc::cap_close(mem);
    if !mapped {
        return None;
    }
    // The lowest page stays unusable: running off the stack faults.
    syscall::mem_protect(base, PAGE, syscall::PROTECT_NO_ACCESS);

    let id = t.next_id;
    t.next_id += 4;
    let record = t.slots[slot];
    let object = Arc::new(Waitable::thread());
    // SAFETY: the slot is free: no thread uses the record or the TEB.
    unsafe {
        core::ptr::write_bytes(teb_at as *mut u8, 0, TEB_SIZE as usize);
        *record = new_record(id, teb_at, slot);
        let r = &mut *record;
        r.object = Some(object.clone());
        r.start = start;
        r.param = param;
        r.start32 = start32;
        r.gate.store(if suspended { 0 } else { 1 }, Ordering::Relaxed);
        fill_teb(teb_at, record, id, base + size, size - PAGE);
        r.fill_tls();
    }
    t.live += 1;
    // As after a call: the stack pointer is 8 below a multiple of 16.
    let r =
        syscall::thread_create(thread_start as *const () as u64, base + size - 8, record as u64);
    if r < 0 {
        t.live -= 1;
        // SAFETY: the thread never started.
        unsafe { (*record).in_use = false };
        syscall::mem_unmap(base);
        return None;
    }
    Some((id, object))
}

/// Lets a thread created suspended run. Returns false if it already did.
pub fn resume(id: u32) -> bool {
    for &r in &table().slots {
        // SAFETY: records are never freed.
        let r = unsafe { &*r };
        if r.in_use && r.id == id {
            if r.gate.swap(1, Ordering::Release) == 0 {
                syscall::futex_wake(r.gate.as_ptr(), 1);
                return true;
            }
            return false;
        }
    }
    false
}

/// Calls the program's TLS callbacks with `reason` (2: a thread starts,
/// 3: a thread ends). Called with the lock held.
fn tls_callbacks(reason: u32) {
    let p = process::get();
    let (base, callbacks) = (p.image_base, p.tls_callbacks.clone());
    for f in callbacks {
        // SAFETY: a callback of the program, called as Windows does.
        let f: extern "win64" fn(u64, u32, u64) = unsafe { core::mem::transmute(f) };
        call_out(|| f(base, reason, 0));
    }
}

/// Where the kernel starts a new thread: on its own stack, with its record
/// as argument.
extern "C" fn thread_start(record: *mut Thread) -> ! {
    // SAFETY: `create` set up the record before starting the thread.
    let t = unsafe { &mut *record };
    syscall::set_gs_base(t.teb);
    while t.gate.load(Ordering::Acquire) == 0 {
        syscall::futex_wait(t.gate.as_ptr(), 0, syscall::FOREVER);
    }
    lock();
    crate::modules::thread_event(2);
    if t.start32 {
        let (top, limit) = (read64(t.teb + teb::STACK_BASE), read64(t.teb + teb::STACK_LIMIT));
        crate::win32::thread_started(t.teb, t.id, top, top - limit);
        // On its own stack, below 4 GiB.
        let code = crate::win32::call32(t.start as u32, &[t.param as u32]) as u32;
        exit_thread(code)
    }
    tls_callbacks(2);
    // SAFETY: the thread's start function, as the program gave it.
    let start: extern "win64" fn(u64) -> u32 = unsafe { core::mem::transmute(t.start) };
    let param = t.param;
    let code = call_out(|| start(param));
    exit_thread(code)
}

/// Ends the running thread (`ExitThread`, or its start function returned).
/// Called with the lock held. The last thread ends the program.
pub fn exit_thread(code: u32) -> ! {
    tls_callbacks(3);
    if current().start32 {
        crate::win32::thread_callbacks(3);
    }
    crate::modules::thread_event(3);
    let t = current();
    crate::sync::thread_exited(current_id());
    if let Some(o) = t.object.take() {
        o.thread_ended(code);
    }
    let table = table();
    table.live -= 1;
    if table.live == 0 {
        process::exit(code);
    }
    let unmap = if t.slot == SLOT_NONE { 0 } else { slot_layout(t.slot).0 };
    t.depth = 0;
    t.in_use = false;
    unlock();
    syscall::thread_exit(unmap)
}

/// Clears TLS slot `slot` in every thread (the slot was freed).
pub fn clear_tls_slot(slot: usize) {
    let offset = teb::TLS_SLOTS + slot as u64 * 8;
    write64(TEB + offset, 0);
    for &r in &table().slots {
        // SAFETY: records are never freed and their TEBs stay mapped.
        write64(unsafe { &*r }.teb + offset, 0);
    }
}
