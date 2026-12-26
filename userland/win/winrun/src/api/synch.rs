//! KERNEL32.dll: threads and synchronization, from Microsoft's public
//! documentation of each function.
//!
//! Critical sections, slim reader/writer locks, condition variables and
//! one-time initialization live in memory the program owns and only wait
//! through futexes: they are exported raw (see `threads`) and must not
//! touch winrun's shared state. Events, mutexes, semaphores and threads
//! are objects behind handles (`crate::sync`), reached under the lock.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::error;
use super::exports;
use super::kernel32::{fail, store};
use crate::files::{self, Object};
use crate::process::{CURRENT_THREAD, STDIN, set_last_error};
use crate::sync::{self, Kind, Waitable};
use crate::{named, threads};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use libfoddi::syscall;
use libfoddi::winobj;

type BOOL = i32;
const TRUE: BOOL = 1;
const FALSE: BOOL = 0;

exports! {
    AcquireSRWLockExclusive, AcquireSRWLockShared, CreateEventA, CreateEventExW, CreateEventW,
    CreateEventExA, CreateMutexA, CreateMutexExA, CreateMutexExW, CreateMutexW, CreateSemaphoreA,
    CreateSemaphoreExA, CreateSemaphoreExW, CreateSemaphoreW, CreateThread, OpenEventA, OpenEventW,
    OpenMutexA, OpenMutexW, OpenSemaphoreA, OpenSemaphoreW,
    DeleteCriticalSection, DuplicateHandle, EnterCriticalSection, ExitThread,
    GetExitCodeThread, GetHandleInformation, GetThreadId, GetThreadPriority, InitOnceBeginInitialize, InitOnceComplete, InitOnceExecuteOnce,
    InitializeConditionVariable, InitializeCriticalSection,
    InitializeCriticalSectionAndSpinCount, InitializeCriticalSectionEx, InitializeSRWLock,
    LeaveCriticalSection, ReleaseMutex, ReleaseSRWLockExclusive, ReleaseSRWLockShared,
    ReleaseSemaphore, ResetEvent, ResumeThread, SetEvent, SetHandleInformation, SetThreadPriority,
    SleepConditionVariableCS, SleepConditionVariableSRW, SleepEx, SwitchToThread,
    TryAcquireSRWLockExclusive, TryAcquireSRWLockShared, TryEnterCriticalSection,
    WaitForMultipleObjects, WaitForMultipleObjectsEx, WaitForSingleObject,
    WaitForSingleObjectEx, WaitOnAddress, WakeAllConditionVariable, WakeByAddressAll,
    WakeByAddressSingle, WakeConditionVariable, InitializeSListHead, InterlockedPushEntrySList,
    InterlockedPopEntrySList, InterlockedFlushSList, QueryDepthSList, RtlFirstEntrySList,
    InterlockedPushListSListEx,
}

const WAIT_OBJECT_0: u32 = 0;
const WAIT_ABANDONED_0: u32 = 0x80;
const WAIT_TIMEOUT: u32 = 0x102;
const WAIT_FAILED: u32 = u32::MAX;
const ERROR_TIMEOUT: u32 = 1460;
const ERROR_NOT_OWNER: u32 = 288;
const ERROR_TOO_MANY_POSTS: u32 = 298;

/// The 32-bit word at `addr` in the program's memory, as an atomic.
fn word(addr: u64) -> &'static AtomicU32 {
    // SAFETY: the program passed the address of a live lock structure,
    // which is at least 4-byte aligned.
    unsafe { &*(addr as *const AtomicU32) }
}

/// Takes a futex lock: 0 free, 1 held, 2 held with waiters.
fn futex_lock(w: &AtomicU32) {
    if w.compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed).is_ok() {
        return;
    }
    while w.swap(2, Ordering::Acquire) != 0 {
        syscall::futex_wait(w.as_ptr(), 2, syscall::FOREVER);
    }
}

fn futex_unlock(w: &AtomicU32) {
    if w.swap(0, Ordering::Release) == 2 {
        syscall::futex_wake(w.as_ptr(), 1);
    }
}

fn timeout(ms: u32) -> u64 {
    if ms == sync::INFINITE { syscall::FOREVER } else { ms as u64 }
}

// ---- Critical sections (raw) -----------------------------------------------
//
// `RTL_CRITICAL_SECTION` is 40 bytes the program allocates. winrun uses
// three of its documented fields its own way: LockCount (offset 8) is the
// futex word, RecursionCount (12) the depth, OwningThread (16) the owner's
// thread id. All zero means free, so a zeroed structure works too.

const CS_LOCK: u64 = 8;
const CS_RECURSION: u64 = 12;
const CS_OWNER: u64 = 16;

fn cs_owner(cs: u64) -> &'static AtomicU32 {
    word(cs + CS_OWNER)
}

fn cs_recursion(cs: u64) -> *mut u32 {
    (cs + CS_RECURSION) as *mut u32
}

extern "win64" fn InitializeCriticalSection(cs: u64) {
    // SAFETY: the program passed room for a critical section.
    unsafe { core::ptr::write_bytes(cs as *mut u8, 0, 40) };
}

extern "win64" fn InitializeCriticalSectionAndSpinCount(cs: u64, _spin: u32) -> BOOL {
    InitializeCriticalSection(cs);
    TRUE
}

extern "win64" fn InitializeCriticalSectionEx(cs: u64, _spin: u32, _flags: u32) -> BOOL {
    InitializeCriticalSection(cs);
    TRUE
}

extern "win64" fn EnterCriticalSection(cs: u64) {
    let me = threads::current_id();
    // SAFETY: only the owner touches the recursion count.
    unsafe {
        if cs_owner(cs).load(Ordering::Relaxed) == me {
            *cs_recursion(cs) += 1;
            return;
        }
        futex_lock(word(cs + CS_LOCK));
        cs_owner(cs).store(me, Ordering::Relaxed);
        *cs_recursion(cs) = 1;
    }
}

extern "win64" fn TryEnterCriticalSection(cs: u64) -> BOOL {
    let me = threads::current_id();
    // SAFETY: as in `EnterCriticalSection`.
    unsafe {
        if cs_owner(cs).load(Ordering::Relaxed) == me {
            *cs_recursion(cs) += 1;
            return TRUE;
        }
        if word(cs + CS_LOCK).compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed).is_err()
        {
            return FALSE;
        }
        cs_owner(cs).store(me, Ordering::Relaxed);
        *cs_recursion(cs) = 1;
    }
    TRUE
}

extern "win64" fn LeaveCriticalSection(cs: u64) {
    // SAFETY: the caller owns the critical section.
    unsafe {
        let depth = cs_recursion(cs);
        *depth = (*depth).saturating_sub(1);
        if *depth == 0 {
            cs_owner(cs).store(0, Ordering::Relaxed);
            futex_unlock(word(cs + CS_LOCK));
        }
    }
}

extern "win64" fn DeleteCriticalSection(_cs: u64) {}

// ---- Slim reader/writer locks (raw) ----------------------------------------
//
// One pointer-sized word; winrun uses its low 32 bits: the number of
// readers, a bit for a writer, and a bit set when a thread sleeps on it.

const SRW_EXCLUSIVE: u32 = 1 << 31;
const SRW_WAITERS: u32 = 1 << 30;

extern "win64" fn InitializeSRWLock(lock: u64) {
    // SAFETY: the program passed room for an SRWLOCK.
    unsafe { (lock as *mut u64).write(0) };
}

/// Sleeps until the lock word changes from `seen` (with the waiters bit).
fn srw_wait(w: &AtomicU32, seen: u32) {
    let waiting = seen | SRW_WAITERS;
    if seen == waiting
        || w.compare_exchange(seen, waiting, Ordering::Relaxed, Ordering::Relaxed).is_ok()
    {
        syscall::futex_wait(w.as_ptr(), waiting, syscall::FOREVER);
    }
}

extern "win64" fn TryAcquireSRWLockExclusive(lock: u64) -> u8 {
    let w = word(lock);
    let s = w.load(Ordering::Relaxed);
    (s & !SRW_WAITERS == 0
        && w.compare_exchange(s, s | SRW_EXCLUSIVE, Ordering::Acquire, Ordering::Relaxed).is_ok())
        as u8
}

extern "win64" fn AcquireSRWLockExclusive(lock: u64) {
    let w = word(lock);
    loop {
        let s = w.load(Ordering::Relaxed);
        if s & !SRW_WAITERS == 0 {
            if w.compare_exchange(s, s | SRW_EXCLUSIVE, Ordering::Acquire, Ordering::Relaxed)
                .is_ok()
            {
                return;
            }
        } else {
            srw_wait(w, s);
        }
    }
}

extern "win64" fn ReleaseSRWLockExclusive(lock: u64) {
    let w = word(lock);
    if w.swap(0, Ordering::Release) & SRW_WAITERS != 0 {
        syscall::futex_wake(w.as_ptr(), u64::MAX);
    }
}

extern "win64" fn TryAcquireSRWLockShared(lock: u64) -> u8 {
    let w = word(lock);
    let s = w.load(Ordering::Relaxed);
    (s & SRW_EXCLUSIVE == 0
        && w.compare_exchange(s, s + 1, Ordering::Acquire, Ordering::Relaxed).is_ok()) as u8
}

extern "win64" fn AcquireSRWLockShared(lock: u64) {
    let w = word(lock);
    loop {
        let s = w.load(Ordering::Relaxed);
        if s & SRW_EXCLUSIVE == 0 {
            if w.compare_exchange(s, s + 1, Ordering::Acquire, Ordering::Relaxed).is_ok() {
                return;
            }
        } else {
            srw_wait(w, s);
        }
    }
}

extern "win64" fn ReleaseSRWLockShared(lock: u64) {
    let w = word(lock);
    let before = w.fetch_sub(1, Ordering::Release);
    if before & SRW_WAITERS != 0 && before & !(SRW_WAITERS | SRW_EXCLUSIVE) == 1 {
        w.fetch_and(!SRW_WAITERS, Ordering::Relaxed);
        syscall::futex_wake(w.as_ptr(), u64::MAX);
    }
}

// ---- Condition variables (raw) ---------------------------------------------
//
// One pointer-sized word; its low 32 bits count the wake-ups. A sleeper
// reads the count, releases the lock and sleeps unless the count changed.

extern "win64" fn InitializeConditionVariable(cv: u64) {
    // SAFETY: the program passed room for a CONDITION_VARIABLE.
    unsafe { (cv as *mut u64).write(0) };
}

fn cv_result(r: i64) -> BOOL {
    if r == syscall::ETIMEDOUT {
        set_last_error(ERROR_TIMEOUT);
        FALSE
    } else {
        TRUE
    }
}

extern "win64" fn SleepConditionVariableCS(cv: u64, cs: u64, ms: u32) -> BOOL {
    let w = word(cv);
    let seen = w.load(Ordering::Acquire);
    LeaveCriticalSection(cs);
    let r = syscall::futex_wait(w.as_ptr(), seen, timeout(ms));
    EnterCriticalSection(cs);
    cv_result(r)
}

/// `flags` bit 0: the lock is held shared.
extern "win64" fn SleepConditionVariableSRW(cv: u64, lock: u64, ms: u32, flags: u32) -> BOOL {
    let w = word(cv);
    let seen = w.load(Ordering::Acquire);
    let shared = flags & 1 != 0;
    if shared {
        ReleaseSRWLockShared(lock)
    } else {
        ReleaseSRWLockExclusive(lock)
    }
    let r = syscall::futex_wait(w.as_ptr(), seen, timeout(ms));
    if shared {
        AcquireSRWLockShared(lock)
    } else {
        AcquireSRWLockExclusive(lock)
    }
    cv_result(r)
}

extern "win64" fn WakeConditionVariable(cv: u64) {
    let w = word(cv);
    w.fetch_add(1, Ordering::Release);
    syscall::futex_wake(w.as_ptr(), 1);
}

extern "win64" fn WakeAllConditionVariable(cv: u64) {
    let w = word(cv);
    w.fetch_add(1, Ordering::Release);
    syscall::futex_wake(w.as_ptr(), u64::MAX);
}

// ---- One-time initialization (raw) -----------------------------------------
//
// `INIT_ONCE` is one pointer-sized word: the low two bits are the state (0
// not run, 1 running, 2 done) and the rest the context the callback gave.

extern "win64" fn InitOnceExecuteOnce(
    once: u64,
    callback: extern "win64" fn(u64, u64, *mut u64) -> BOOL,
    param: u64,
    context: *mut u64,
) -> BOOL {
    let w = word(once);
    // SAFETY: the INIT_ONCE is 8 bytes, 8-byte aligned.
    let whole = unsafe { &*(once as *const AtomicU64) };
    loop {
        match w.load(Ordering::Acquire) & 3 {
            2 => {
                if !context.is_null() {
                    // SAFETY: the program passed room for a pointer.
                    unsafe { context.write(whole.load(Ordering::Acquire) & !3) };
                }
                return TRUE;
            }
            0 if w.compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed).is_ok() => {
                let mut value = 0u64;
                let ok = callback(once, param, &mut value) != 0;
                whole.store(if ok { (value & !3) | 2 } else { 0 }, Ordering::Release);
                syscall::futex_wake(w.as_ptr(), u64::MAX);
                if ok && !context.is_null() {
                    // SAFETY: as above.
                    unsafe { context.write(value & !3) };
                }
                return ok as BOOL;
            }
            0 => {}
            _ => {
                syscall::futex_wait(w.as_ptr(), 1, syscall::FOREVER);
            }
        }
    }
}

const INIT_ONCE_CHECK_ONLY: u32 = 1;
const INIT_ONCE_INIT_FAILED: u32 = 4;

/// `InitOnceBeginInitialize`: the first caller gets `pending` TRUE and
/// runs the initialization itself, then calls `InitOnceComplete`; others
/// wait for it (or, with `INIT_ONCE_CHECK_ONLY`, only look).
extern "win64" fn InitOnceBeginInitialize(
    once: u64,
    flags: u32,
    pending: *mut BOOL,
    context: *mut u64,
) -> BOOL {
    let w = word(once);
    // SAFETY: the INIT_ONCE is 8 bytes, 8-byte aligned.
    let whole = unsafe { &*(once as *const AtomicU64) };
    let put_pending = |v: BOOL| {
        if !pending.is_null() {
            // SAFETY: the program passed room for a BOOL.
            unsafe { pending.write(v) };
        }
    };
    loop {
        match w.load(Ordering::Acquire) & 3 {
            2 => {
                put_pending(FALSE);
                if !context.is_null() {
                    // SAFETY: the program passed room for a pointer.
                    unsafe { context.write(whole.load(Ordering::Acquire) & !3) };
                }
                return TRUE;
            }
            _ if flags & INIT_ONCE_CHECK_ONLY != 0 => {
                put_pending(TRUE);
                return fail(error::INVALID_PARAMETER, FALSE);
            }
            0 if w.compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed).is_ok() => {
                put_pending(TRUE);
                return TRUE;
            }
            0 => {}
            _ => {
                syscall::futex_wait(w.as_ptr(), 1, syscall::FOREVER);
            }
        }
    }
}

/// `InitOnceComplete`: the initialization started with
/// `InitOnceBeginInitialize` ended (or failed, `INIT_ONCE_INIT_FAILED`).
extern "win64" fn InitOnceComplete(once: u64, flags: u32, context: u64) -> BOOL {
    let w = word(once);
    // SAFETY: as in InitOnceBeginInitialize.
    let whole = unsafe { &*(once as *const AtomicU64) };
    if w.load(Ordering::Acquire) & 3 != 1 {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    let failed = flags & INIT_ONCE_INIT_FAILED != 0;
    whole.store(if failed { 0 } else { (context & !3) | 2 }, Ordering::Release);
    syscall::futex_wake(w.as_ptr(), u64::MAX);
    TRUE
}

// ---- Sleeping (raw) --------------------------------------------------------

extern "win64" fn SleepEx(ms: u32, _alertable: BOOL) -> u32 {
    if ms == 0 {
        syscall::yield_now();
    } else {
        syscall::sleep_ms(ms as u64);
    }
    0
}

extern "win64" fn SwitchToThread() -> BOOL {
    syscall::yield_now();
    TRUE
}

// ---- Objects behind handles ------------------------------------------------

/// The waitable object behind a handle.
/// Whether the object behind `handle` is signalled now (taking it, as a
/// wait would).
pub(super) fn poll(handle: u64) -> bool {
    object(handle).is_some_and(|o| sync::wait(&[o], false, 0).is_some())
}

pub(super) fn object(handle: u64) -> Option<Arc<Waitable>> {
    if handle == CURRENT_THREAD {
        return threads::current().object.clone();
    }
    if handle == crate::process::CURRENT_PROCESS {
        return Some(sync::self_process());
    }
    match files::get(handle)? {
        Object::Waitable(w) => Some(w.clone()),
        _ => None,
    }
}

fn new_handle(kind: Kind) -> u64 {
    files::insert(Object::Waitable(Arc::new(Waitable::new(kind))))
}

const ERROR_ALREADY_EXISTS: u32 = 183;
const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_INVALID_NAME: u32 = 123;

/// The Windows error for a failed `winobj` request.
fn named_error(e: i64) -> u32 {
    match e {
        syscall::ENOENT => ERROR_FILE_NOT_FOUND,
        // The name belongs to an object of another kind.
        syscall::EBADF => error::INVALID_HANDLE,
        syscall::EINVAL => ERROR_INVALID_NAME,
        _ => error::NOT_ENOUGH_MEMORY,
    }
}

/// A handle to the named object `name` of `kind`, made (with `args`, see
/// `winobj::CREATE`) or found: `ERROR_ALREADY_EXISTS` tells which.
fn named_handle(kind: u64, name: &str, args: [u64; 3], create: bool) -> u64 {
    let r = if create { named::create(kind, name, args, None) } else { named::open(kind, name) };
    match r {
        Ok(found) => {
            set_last_error(if create && found.existed { ERROR_ALREADY_EXISTS } else { 0 });
            new_handle(Kind::Named { id: found.id, kind, public: None })
        }
        Err(e) => fail(named_error(e), 0),
    }
}

pub(super) fn create_event(manual: bool, initial: bool, name: Option<String>) -> u64 {
    match name {
        Some(n) => named_handle(winobj::KIND_EVENT, &n, [manual as u64, initial as u64, 0], true),
        None => {
            set_last_error(0);
            new_handle(Kind::Event { manual, set: initial })
        }
    }
}

pub(super) extern "win64" fn CreateEventW(sa: u64, manual: BOOL, initial: BOOL, name: u64) -> u64 {
    super::kernel32::inheriting(
        sa,
        create_event(manual != 0, initial != 0, named::name_arg(name, true)),
    )
}

extern "win64" fn CreateEventA(sa: u64, manual: BOOL, initial: BOOL, name: u64) -> u64 {
    super::kernel32::inheriting(
        sa,
        create_event(manual != 0, initial != 0, named::name_arg(name, false)),
    )
}

/// `flags`: 1 manual reset, 2 initially set.
extern "win64" fn CreateEventExW(sa: u64, name: u64, flags: u32, _access: u32) -> u64 {
    super::kernel32::inheriting(
        sa,
        create_event(flags & 1 != 0, flags & 2 != 0, named::name_arg(name, true)),
    )
}

extern "win64" fn CreateEventExA(sa: u64, name: u64, flags: u32, _access: u32) -> u64 {
    super::kernel32::inheriting(
        sa,
        create_event(flags & 1 != 0, flags & 2 != 0, named::name_arg(name, false)),
    )
}

fn open_named(kind: u64, name: Option<String>) -> u64 {
    match name {
        Some(n) => named_handle(kind, &n, [0; 3], false),
        None => fail(error::INVALID_PARAMETER, 0),
    }
}

extern "win64" fn OpenEventW(_access: u32, _inherit: BOOL, name: u64) -> u64 {
    open_named(winobj::KIND_EVENT, named::name_arg(name, true))
}

extern "win64" fn OpenEventA(_access: u32, _inherit: BOOL, name: u64) -> u64 {
    open_named(winobj::KIND_EVENT, named::name_arg(name, false))
}

pub(super) extern "win64" fn SetEvent(handle: u64) -> BOOL {
    match object(handle) {
        Some(o) if o.set_event(true) => TRUE,
        _ => fail(error::INVALID_HANDLE, FALSE),
    }
}

pub(super) extern "win64" fn ResetEvent(handle: u64) -> BOOL {
    match object(handle) {
        Some(o) if o.set_event(false) => TRUE,
        _ => fail(error::INVALID_HANDLE, FALSE),
    }
}

fn create_mutex(owned: bool, name: Option<String>) -> u64 {
    let me = threads::current_id();
    match name {
        Some(n) => {
            let owner = if owned { me as u64 } else { 0 };
            named_handle(winobj::KIND_MUTEX, &n, [owner, 0, 0], true)
        }
        None => {
            set_last_error(0);
            files::insert(Object::Waitable(sync::new_mutex(if owned { me } else { 0 })))
        }
    }
}

extern "win64" fn CreateMutexW(sa: u64, owned: BOOL, name: u64) -> u64 {
    super::kernel32::inheriting(sa, create_mutex(owned != 0, named::name_arg(name, true)))
}

extern "win64" fn CreateMutexA(sa: u64, owned: BOOL, name: u64) -> u64 {
    super::kernel32::inheriting(sa, create_mutex(owned != 0, named::name_arg(name, false)))
}

/// `flags`: 1 `CREATE_MUTEX_INITIAL_OWNER`.
extern "win64" fn CreateMutexExW(sa: u64, name: u64, flags: u32, _access: u32) -> u64 {
    super::kernel32::inheriting(sa, create_mutex(flags & 1 != 0, named::name_arg(name, true)))
}

extern "win64" fn CreateMutexExA(sa: u64, name: u64, flags: u32, _access: u32) -> u64 {
    super::kernel32::inheriting(sa, create_mutex(flags & 1 != 0, named::name_arg(name, false)))
}

extern "win64" fn OpenMutexW(_access: u32, _inherit: BOOL, name: u64) -> u64 {
    open_named(winobj::KIND_MUTEX, named::name_arg(name, true))
}

extern "win64" fn OpenMutexA(_access: u32, _inherit: BOOL, name: u64) -> u64 {
    open_named(winobj::KIND_MUTEX, named::name_arg(name, false))
}

fn is_mutex(o: &Waitable) -> bool {
    matches!(o.kind(), Kind::Mutex { .. }) || o.named(winobj::KIND_MUTEX).is_some()
}

extern "win64" fn ReleaseMutex(handle: u64) -> BOOL {
    match object(handle) {
        Some(o) if is_mutex(&o) => {
            if o.release_mutex(threads::current_id()) {
                TRUE
            } else {
                fail(ERROR_NOT_OWNER, FALSE)
            }
        }
        _ => fail(error::INVALID_HANDLE, FALSE),
    }
}

fn create_semaphore(initial: i32, max: i32, name: Option<String>) -> u64 {
    if max <= 0 || initial < 0 || initial > max {
        return fail(error::INVALID_PARAMETER, 0);
    }
    match name {
        Some(n) => named_handle(winobj::KIND_SEMAPHORE, &n, [initial as u64, max as u64, 0], true),
        None => {
            set_last_error(0);
            new_handle(Kind::Semaphore { count: initial as u32, max: max as u32 })
        }
    }
}

extern "win64" fn CreateSemaphoreW(sa: u64, initial: i32, max: i32, name: u64) -> u64 {
    super::kernel32::inheriting(sa, create_semaphore(initial, max, named::name_arg(name, true)))
}

extern "win64" fn CreateSemaphoreA(sa: u64, initial: i32, max: i32, name: u64) -> u64 {
    super::kernel32::inheriting(sa, create_semaphore(initial, max, named::name_arg(name, false)))
}

extern "win64" fn CreateSemaphoreExW(
    sa: u64,
    initial: i32,
    max: i32,
    name: u64,
    _flags: u32,
    _access: u32,
) -> u64 {
    super::kernel32::inheriting(sa, create_semaphore(initial, max, named::name_arg(name, true)))
}

extern "win64" fn CreateSemaphoreExA(
    sa: u64,
    initial: i32,
    max: i32,
    name: u64,
    _flags: u32,
    _access: u32,
) -> u64 {
    super::kernel32::inheriting(sa, create_semaphore(initial, max, named::name_arg(name, false)))
}

extern "win64" fn OpenSemaphoreW(_access: u32, _inherit: BOOL, name: u64) -> u64 {
    open_named(winobj::KIND_SEMAPHORE, named::name_arg(name, true))
}

extern "win64" fn OpenSemaphoreA(_access: u32, _inherit: BOOL, name: u64) -> u64 {
    open_named(winobj::KIND_SEMAPHORE, named::name_arg(name, false))
}

extern "win64" fn ReleaseSemaphore(handle: u64, count: i32, previous: *mut u32) -> BOOL {
    let Some(o) = object(handle).filter(|o| {
        matches!(o.kind(), Kind::Semaphore { .. }) || o.named(winobj::KIND_SEMAPHORE).is_some()
    }) else {
        return fail(error::INVALID_HANDLE, FALSE);
    };
    match o.release_semaphore(count.max(0) as u32) {
        Some(before) => {
            store(previous, before);
            TRUE
        }
        None => fail(ERROR_TOO_MANY_POSTS, FALSE),
    }
}

// ---- Waiting ---------------------------------------------------------------

extern "win64" fn WaitForSingleObject(handle: u64, ms: u32) -> u32 {
    // Waiting for console input: the console is always ready to be read.
    if handle == STDIN {
        return WAIT_OBJECT_0;
    }
    let Some(o) = object(handle) else { return fail(error::INVALID_HANDLE, WAIT_FAILED) };
    match sync::wait(&[o], false, ms) {
        Some(w) if w.abandoned => WAIT_ABANDONED_0,
        Some(_) => WAIT_OBJECT_0,
        None => WAIT_TIMEOUT,
    }
}

extern "win64" fn WaitForSingleObjectEx(handle: u64, ms: u32, _alertable: BOOL) -> u32 {
    WaitForSingleObject(handle, ms)
}

extern "win64" fn WaitForMultipleObjects(
    count: u32,
    handles: *const u64,
    all: BOOL,
    ms: u32,
) -> u32 {
    if count == 0 || count > 64 || handles.is_null() {
        return fail(error::INVALID_PARAMETER, WAIT_FAILED);
    }
    let mut objects = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        // SAFETY: the program passed `count` handles.
        let h = unsafe { handles.add(i).read_unaligned() };
        match object(h) {
            Some(o) => objects.push(o),
            None => return fail(error::INVALID_HANDLE, WAIT_FAILED),
        }
    }
    match sync::wait(&objects, all != 0, ms) {
        Some(w) if w.abandoned => WAIT_ABANDONED_0 + w.index as u32,
        Some(w) => WAIT_OBJECT_0 + w.index as u32,
        None => WAIT_TIMEOUT,
    }
}

pub(super) extern "win64" fn WaitForMultipleObjectsEx(
    count: u32,
    handles: *const u64,
    all: BOOL,
    ms: u32,
    _alertable: BOOL,
) -> u32 {
    WaitForMultipleObjects(count, handles, all, ms)
}

// ---- WaitOnAddress (raw) ---------------------------------------------------
//
// Waits on any address the program names, with 1, 2, 4 or 8 bytes. All
// waiters sleep on one process-wide sequence word that every wake bumps:
// no wake-up can be lost between the comparison and the sleep, whatever
// the size, and a wake for another address is a spurious return, which
// the documented interface allows (callers check the value again).

static ADDRESS_SEQ: AtomicU32 = AtomicU32::new(0);

/// Whether the `size` bytes at `addr` equal those at `compare`.
fn same(addr: u64, compare: u64, size: usize) -> bool {
    // SAFETY: the program passes readable addresses of `size` bytes; the
    // value at `addr` is read once per check, as by a volatile load.
    unsafe {
        let a = core::slice::from_raw_parts(addr as *const u8, size);
        let b = core::slice::from_raw_parts(compare as *const u8, size);
        core::sync::atomic::fence(Ordering::Acquire);
        a == b
    }
}

extern "win64" fn WaitOnAddress(addr: u64, compare: u64, size: usize, ms: u32) -> BOOL {
    if !matches!(size, 1 | 2 | 4 | 8) || addr == 0 || compare == 0 {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    let seen = ADDRESS_SEQ.load(Ordering::Acquire);
    if !same(addr, compare, size) {
        return TRUE;
    }
    cv_result(syscall::futex_wait(ADDRESS_SEQ.as_ptr(), seen, timeout(ms)))
}

extern "win64" fn WakeByAddressSingle(_addr: u64) {
    WakeByAddressAll(_addr)
}

extern "win64" fn WakeByAddressAll(_addr: u64) {
    ADDRESS_SEQ.fetch_add(1, Ordering::Release);
    syscall::futex_wake(ADDRESS_SEQ.as_ptr(), u64::MAX);
}

// ---- Threads ---------------------------------------------------------------

const CREATE_SUSPENDED: u32 = 4;

pub(super) extern "win64" fn CreateThread(
    _sa: u64,
    stack_size: u64,
    start: u64,
    param: u64,
    flags: u32,
    id_out: *mut u32,
) -> u64 {
    if start == 0 {
        return fail(error::INVALID_PARAMETER, 0);
    }
    let Some((id, object)) = threads::create(
        start,
        param,
        stack_size,
        flags & CREATE_SUSPENDED != 0,
        crate::win32::active(),
    ) else {
        return fail(error::NOT_ENOUGH_MEMORY, 0);
    };
    object.set_thread_id(id);
    store(id_out, id);
    files::insert(Object::Waitable(object))
}

/// Runs `start(param)` on a new thread of the program and waits for it:
/// the thread's exit code, which is the function's return value. Used for
/// callbacks Windows runs on threads of their own (console control
/// handlers).
pub(crate) fn run_on_thread(start: u64, param: u64) -> Option<u32> {
    let (id, object) = threads::create(start, param, 0, false, crate::win32::active())?;
    object.set_thread_id(id);
    sync::wait(core::slice::from_ref(&object), false, u32::MAX)?;
    match object.kind() {
        Kind::Thread { code, .. } => Some(*code),
        _ => None,
    }
}

pub(super) extern "win64" fn ExitThread(code: u32) -> ! {
    threads::exit_thread(code)
}

extern "win64" fn GetExitCodeThread(handle: u64, code_out: *mut u32) -> BOOL {
    match object(handle).as_deref().map(Waitable::kind) {
        Some(Kind::Thread { code, .. }) => {
            store(code_out, *code);
            TRUE
        }
        _ => fail(error::INVALID_HANDLE, FALSE),
    }
}

/// The count of suspensions before the call: 1 for a thread created
/// suspended that now starts, 0 for one already running.
pub(super) extern "win64" fn ResumeThread(handle: u64) -> u32 {
    match object(handle).as_deref().map(Waitable::kind) {
        Some(Kind::Thread { id, .. }) => threads::resume(*id) as u32,
        // The main thread of a child started suspended (ADR-0129): it was
        // suspended once.
        Some(Kind::Process { pid, .. }) if crate::control::waiting(*pid) => {
            if crate::control::resume(*pid) {
                1
            } else {
                fail(error::INVALID_HANDLE, u32::MAX)
            }
        }
        Some(Kind::Process { .. }) => 0,
        _ => fail(error::INVALID_HANDLE, u32::MAX),
    }
}

pub(super) extern "win64" fn GetThreadId(handle: u64) -> u32 {
    match object(handle).as_deref().map(Waitable::kind) {
        Some(Kind::Thread { id, .. }) => *id,
        _ => fail(error::INVALID_HANDLE, 0),
    }
}

/// Every thread runs at the same priority.
extern "win64" fn SetThreadPriority(_handle: u64, _priority: i32) -> BOOL {
    TRUE
}

extern "win64" fn GetThreadPriority(_handle: u64) -> i32 {
    0
}

const DUPLICATE_CLOSE_SOURCE: u32 = 1;
const DUPLICATE_SAME_ACCESS: u32 = 2;
const HANDLE_FLAG_INHERIT: u32 = 1;

/// The Windows process id behind a handle to a child process.
pub(super) fn child_pid(handle: u64) -> Option<u32> {
    match files::get(handle)? {
        Object::Waitable(w) => match *w.kind() {
            Kind::Process { pid, .. } => Some(pid),
            _ => None,
        },
        _ => None,
    }
}

/// Access rights that let a section be mapped for writing: SECTION_MAP_WRITE
/// (FILE_MAP_WRITE), GENERIC_WRITE, GENERIC_ALL and MAXIMUM_ALLOWED.
const SECTION_WRITE_RIGHTS: u32 = 0x2 | 0x4000_0000 | 0x1000_0000 | 0x0200_0000;

/// For a section `handle` duplicated with `access` (unless the same
/// access is asked for): a read-only copy when `access` leaves out
/// writing and the section allows it, and a refusal when `access` asks
/// to write a read-only section (Chromium tells read-only shared memory
/// apart that way). `None` when the duplicate keeps the section as it is.
fn narrowed(handle: u64, access: u32, options: u32) -> Option<Result<Object, u32>> {
    if options & DUPLICATE_SAME_ACCESS != 0 {
        return None;
    }
    let Some(Object::Mapping(m)) = files::get(handle) else { return None };
    let read_only = m.access == crate::mapping::Access::Read;
    // MAXIMUM_ALLOWED takes what there is.
    let wants_write = access & SECTION_WRITE_RIGHTS & !0x0200_0000 != 0;
    match (read_only, wants_write) {
        (true, true) => Some(Err(error::ACCESS_DENIED)),
        (false, false) if access & 0x0200_0000 == 0 => {
            Some(crate::mapping::read_only_copy(m).map(Object::Mapping))
        }
        _ => None,
    }
}

/// Whether the child behind process handle `handle` still runs; one that
/// ended is forgotten, so no request waits for it.
pub(super) fn child_alive(handle: u64, pid: u32) -> bool {
    let alive = match files::get(handle) {
        Some(Object::Waitable(w)) => w.process_code().is_none(),
        _ => false,
    };
    if !alive {
        crate::control::forget(pid);
    }
    alive
}

/// Another handle for the same object: in this process (events, mutexes,
/// semaphores, threads, processes, sections, files and pipe ends), in a
/// child it started (sections, files and pipe ends, ADR-0129), or here
/// from a handle such a child got from this process (ADR-0133).
pub(super) fn duplicate(
    source_process: u64,
    handle: u64,
    target_process: u64,
    access: u32,
    inherit: bool,
    options: u32,
) -> Result<u64, u32> {
    let here = crate::process::CURRENT_PROCESS;
    if source_process != here {
        return duplicate_from_child(
            source_process,
            handle,
            target_process,
            access,
            inherit,
            options,
        );
    }
    // The access the new handle grants.
    let granted =
        if options & DUPLICATE_SAME_ACCESS != 0 { files::access(handle) } else { Some(access) };
    // A section asked for without write access gets a read-only copy, as
    // Chromium's read-only shared memory checks (it maps it for writing
    // and expects a refusal).
    let narrowed = narrowed(handle, access, options);
    let new = if target_process == here {
        if let Some(o) = narrowed {
            files::insert(o?)
        } else if let Some(o) = object(handle) {
            files::insert(Object::Waitable(o))
        } else {
            files::insert(crate::control::local_copy(handle)?)
        }
    } else {
        let Some(pid) = child_pid(target_process) else { return Err(error::INVALID_HANDLE) };
        if !child_alive(target_process, pid) {
            return Err(error::ACCESS_DENIED);
        }
        if !crate::control::reachable(pid) {
            // Only children this process started take handles from it.
            return Err(error::ACCESS_DENIED);
        }
        let mask = granted.unwrap_or_else(|| super::ntdll::default_access(handle));
        match narrowed {
            Some(o) => crate::control::give(pid, &o?, None, mask)?,
            None => {
                let Some(o) = files::get(handle) else { return Err(error::INVALID_HANDLE) };
                crate::control::give(pid, o, None, mask)?
            }
        }
    };
    if target_process == here {
        if inherit {
            files::set_inheritable(new, true);
        }
        if let Some(m) = granted {
            files::set_access(new, m);
        }
    }
    if options & DUPLICATE_CLOSE_SOURCE != 0 {
        files::close(handle);
    }
    Ok(new)
}

/// `DuplicateHandle` from child `source_process` into this process: the
/// handle must be one this process gave the child.
fn duplicate_from_child(
    source_process: u64,
    handle: u64,
    target_process: u64,
    access: u32,
    inherit: bool,
    options: u32,
) -> Result<u64, u32> {
    let Some(pid) = child_pid(source_process) else { return Err(error::INVALID_HANDLE) };
    if target_process == 0 && options & DUPLICATE_CLOSE_SOURCE != 0 {
        // Only closing the handle in the child.
        if !child_alive(source_process, pid) {
            return Err(error::ACCESS_DENIED);
        }
        crate::control::close_in(pid, handle)?;
        return Ok(0);
    }
    if target_process != crate::process::CURRENT_PROCESS && child_pid(target_process) != Some(pid) {
        return Err(error::NOT_SUPPORTED);
    }
    if !child_alive(source_process, pid) {
        return Err(error::ACCESS_DENIED);
    }
    if target_process != crate::process::CURRENT_PROCESS {
        // Within the child: only closing is supported.
        if options & DUPLICATE_CLOSE_SOURCE != 0
            && options & DUPLICATE_SAME_ACCESS == 0
            && access == 0
        {
            crate::control::close_in(pid, handle)?;
            return Ok(0);
        }
        return Err(error::NOT_SUPPORTED);
    }
    let (o, given) = crate::control::take_back(pid, handle)?;
    let new = files::insert(o);
    files::set_access(new, if options & DUPLICATE_SAME_ACCESS != 0 { given } else { access });
    if inherit {
        files::set_inheritable(new, true);
    }
    if options & DUPLICATE_CLOSE_SOURCE != 0 {
        let _ = crate::control::close_in(pid, handle);
    }
    Ok(new)
}

extern "win64" fn DuplicateHandle(
    source_process: u64,
    handle: u64,
    target_process: u64,
    out: *mut u64,
    access: u32,
    inherit: BOOL,
    options: u32,
) -> BOOL {
    match duplicate(source_process, handle, target_process, access, inherit != 0, options) {
        Ok(new) => {
            if !out.is_null() {
                // SAFETY: the program passed room for a handle.
                unsafe { out.write_unaligned(new) };
            }
            TRUE
        }
        Err(e) => {
            if source_process != crate::process::CURRENT_PROCESS {
                let pid = child_pid(source_process);
                libfoddi::println!(
                    "winrun: DuplicateHandle of handle {handle:#x} from process {pid:?} failed (error {e})"
                );
            } else if target_process != crate::process::CURRENT_PROCESS {
                let kind = super::ntdll::kind_name(handle).unwrap_or("unknown");
                let pid = child_pid(target_process);
                libfoddi::println!(
                    "winrun: DuplicateHandle of a {kind} handle into process {pid:?} failed (error {e}, access {access:#x}, options {options:#x})"
                );
            }
            fail(e, FALSE)
        }
    }
}

extern "win64" fn GetHandleInformation(handle: u64, flags: *mut u32) -> BOOL {
    if files::get(handle).is_none() {
        return fail(error::INVALID_HANDLE, FALSE);
    }
    store(flags, if files::inheritable(handle) { HANDLE_FLAG_INHERIT } else { 0 });
    TRUE
}

/// Only the inherit flag is kept; "protect from close" is accepted.
extern "win64" fn SetHandleInformation(handle: u64, mask: u32, flags: u32) -> BOOL {
    if files::get(handle).is_none() {
        return fail(error::INVALID_HANDLE, FALSE);
    }
    if mask & HANDLE_FLAG_INHERIT != 0 {
        files::set_inheritable(handle, flags & HANDLE_FLAG_INHERIT != 0);
    }
    TRUE
}

// ---- Interlocked singly linked lists ----------------------------------------

// An `SLIST_HEADER` (16 bytes, 16-byte aligned) as x64 Windows lays it out:
// the depth in bits 0..16 and a sequence number in bits 16..64 of the first
// word, the first entry in the second word. Each entry starts with the
// pointer to the next one. These functions run under the winrun lock (they
// are reached through the thunk), which makes them atomic with respect to
// each other, the only way a program may touch a list.

/// The two words of the list header at `head`.
fn slist(head: u64) -> &'static mut [u64; 2] {
    // SAFETY: the program passed its SLIST_HEADER, which stays valid while
    // the list is used.
    unsafe { &mut *(head as *mut [u64; 2]) }
}

/// Counts a change: the depth becomes `depth`, the sequence moves on.
fn slist_set(h: &mut [u64; 2], first: u64, depth: u64) {
    let sequence = (h[0] >> 16).wrapping_add(1) & ((1 << 48) - 1);
    h[0] = sequence << 16 | (depth & 0xffff);
    h[1] = first;
}

extern "win64" fn InitializeSListHead(head: u64) {
    *slist(head) = [0, 0];
}

extern "win64" fn InterlockedPushEntrySList(head: u64, entry: u64) -> u64 {
    let h = slist(head);
    let old = h[1];
    // SAFETY: the entry is the program's, at least a pointer in size.
    unsafe { (entry as *mut u64).write(old) };
    slist_set(h, entry, (h[0] & 0xffff) + 1);
    old
}

/// Pushes the list `first`..`last` (`count` entries) at once.
extern "win64" fn InterlockedPushListSListEx(head: u64, first: u64, last: u64, count: u32) -> u64 {
    let h = slist(head);
    let old = h[1];
    // SAFETY: as in `InterlockedPushEntrySList`.
    unsafe { (last as *mut u64).write(old) };
    slist_set(h, first, (h[0] & 0xffff) + count as u64);
    old
}

extern "win64" fn InterlockedPopEntrySList(head: u64) -> u64 {
    let h = slist(head);
    let first = h[1];
    if first != 0 {
        // SAFETY: an entry the program pushed.
        let next = unsafe { (first as *const u64).read() };
        slist_set(h, next, (h[0] & 0xffff).saturating_sub(1));
    }
    first
}

extern "win64" fn InterlockedFlushSList(head: u64) -> u64 {
    let h = slist(head);
    let first = h[1];
    if first != 0 {
        slist_set(h, 0, 0);
    }
    first
}

extern "win64" fn QueryDepthSList(head: u64) -> u16 {
    slist(head)[0] as u16
}

extern "win64" fn RtlFirstEntrySList(head: u64) -> u64 {
    slist(head)[1]
}
