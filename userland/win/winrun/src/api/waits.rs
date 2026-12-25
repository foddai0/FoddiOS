//! KERNEL32.dll: registered waits (`RegisterWaitForSingleObject`) and
//! waitable timers, from Microsoft's public documentation of each
//! (ADR-0133).
//!
//! Each registered wait gets a thread of its own that waits for the
//! object (or the end of the registration) and calls the program's
//! callback; Windows runs such callbacks on its thread pool, which winrun
//! does not have. A waitable timer is an event that a timer thread sets
//! when the time comes; arming the timer again or cancelling it ends the
//! previous thread. Completion routines (APCs) of timers are not called.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::exports;
use super::kernel32::fail;
use crate::files::{self, Object};
use crate::sync::{self, Kind, Waitable};
use crate::threads;
use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use libfoddi::syscall;

type BOOL = i32;
const TRUE: BOOL = 1;
const FALSE: BOOL = 0;

const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_IO_PENDING: u32 = 997;
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
const INVALID_HANDLE_VALUE: u64 = u64::MAX;

exports! {
    CancelWaitableTimer, CreateWaitableTimerA, CreateWaitableTimerExW, CreateWaitableTimerW,
    RegisterWaitForSingleObject, SetWaitableTimer, SetWaitableTimerEx, UnregisterWait,
    UnregisterWaitEx,
}

const STACK: u64 = 64 << 10;

// ---- Registered waits -------------------------------------------------------

const WT_EXECUTEONLYONCE: u32 = 0x8;

struct Registration {
    object: Arc<Waitable>,
    callback: u64,
    context: u64,
    timeout: u32,
    once: bool,
    /// Set to end the registration.
    cancel: Arc<Waitable>,
    /// Set by the wait's thread when it has ended.
    done: Arc<Waitable>,
    /// An event to set when the thread has ended (UnregisterWaitEx).
    completion: AtomicU64,
    thread: AtomicU32,
}

type WaitCallback = extern "win64" fn(u64, u8);

/// The body of a registered wait's thread. It starts without the winrun
/// lock, takes it to wait (the wait releases it while it sleeps) and
/// calls the program's callback without it.
extern "win64" fn wait_thread(p: u64) -> u32 {
    // SAFETY: `RegisterWaitForSingleObject` handed this thread one
    // reference of the registration.
    let reg = unsafe { Arc::from_raw(p as *const Registration) };
    loop {
        threads::ensure_locked();
        let woken = sync::wait(&[reg.object.clone(), reg.cancel.clone()], false, reg.timeout);
        threads::unlock();
        if woken.as_ref().is_some_and(|w| w.index == 1) {
            break;
        }
        // SAFETY: the program's WAITORTIMERCALLBACK.
        let callback: WaitCallback = unsafe { core::mem::transmute(reg.callback) };
        callback(reg.context, u8::from(woken.is_none()));
        if reg.once {
            break;
        }
    }
    threads::ensure_locked();
    reg.done.set_event(true);
    let completion = reg.completion.load(Ordering::Relaxed);
    if completion != 0 {
        super::synch::SetEvent(completion);
    }
    threads::unlock();
    0
}

fn event(manual: bool) -> Arc<Waitable> {
    Arc::new(Waitable::new(Kind::Event { manual, set: false }))
}

extern "win64" fn RegisterWaitForSingleObject(
    out: *mut u64,
    handle: u64,
    callback: u64,
    context: u64,
    timeout: u32,
    flags: u32,
) -> BOOL {
    if out.is_null() || callback == 0 {
        return fail(ERROR_INVALID_PARAMETER, FALSE);
    }
    let Some(object) = super::synch::object(handle) else {
        return fail(ERROR_INVALID_HANDLE, FALSE);
    };
    let reg = Arc::new(Registration {
        object,
        callback,
        context,
        timeout,
        once: flags & WT_EXECUTEONLYONCE != 0,
        cancel: event(true),
        done: event(true),
        completion: AtomicU64::new(0),
        thread: AtomicU32::new(0),
    });
    let for_thread = Arc::into_raw(reg.clone()) as u64;
    let Some((id, _)) =
        threads::create(wait_thread as *const () as u64, for_thread, STACK, false, false)
    else {
        // SAFETY: the thread did not start: take its reference back.
        drop(unsafe { Arc::from_raw(for_thread as *const Registration) });
        return fail(ERROR_NOT_ENOUGH_MEMORY, FALSE);
    };
    reg.thread.store(id, Ordering::Relaxed);
    // SAFETY: checked non-null above.
    unsafe { out.write_unaligned(Arc::into_raw(reg) as u64) };
    TRUE
}

extern "win64" fn UnregisterWaitEx(handle: u64, completion: u64) -> BOOL {
    if handle == 0 {
        return fail(ERROR_INVALID_PARAMETER, FALSE);
    }
    // SAFETY: a handle from RegisterWaitForSingleObject, given back once.
    let reg = unsafe { Arc::from_raw(handle as *const Registration) };
    reg.cancel.set_event(true);
    match completion {
        INVALID_HANDLE_VALUE => {
            if reg.thread.load(Ordering::Relaxed) == threads::current_id() {
                // From its own callback: it cannot wait for itself.
                return fail(ERROR_IO_PENDING, FALSE);
            }
            sync::wait(core::slice::from_ref(&reg.done), false, sync::INFINITE);
        }
        0 => {}
        event => {
            reg.completion.store(event, Ordering::Relaxed);
            // If the thread ended before it could see the event, set it here.
            if sync::wait(core::slice::from_ref(&reg.done), false, 0).is_some() {
                super::synch::SetEvent(event);
            }
        }
    }
    TRUE
}

extern "win64" fn UnregisterWait(handle: u64) -> BOOL {
    UnregisterWaitEx(handle, 0)
}

// ---- Waitable timers ------------------------------------------------------------

const CREATE_WAITABLE_TIMER_MANUAL_RESET: u32 = 0x1;

/// The timers: event object (by its address) to the generation of its
/// current arming; a timer thread stops when the generation moves on.
struct Timers(core::cell::UnsafeCell<BTreeMap<usize, Arc<AtomicU64>>>);

// SAFETY: only used under the winrun lock.
unsafe impl Sync for Timers {}

static TIMERS: Timers = Timers(core::cell::UnsafeCell::new(BTreeMap::new()));

fn timers() -> &'static mut BTreeMap<usize, Arc<AtomicU64>> {
    // SAFETY: under the winrun lock; no reference is kept across calls.
    unsafe { &mut *TIMERS.0.get() }
}

fn create_timer(manual: bool) -> u64 {
    let object = event(manual);
    timers().insert(Arc::as_ptr(&object) as usize, Arc::new(AtomicU64::new(0)));
    files::insert(Object::Waitable(object))
}

extern "win64" fn CreateWaitableTimerExW(_sa: u64, name: u64, flags: u32, _access: u32) -> u64 {
    if name != 0 {
        // Named timers (shared between processes) are not provided.
        return fail(ERROR_NOT_SUPPORTED, 0);
    }
    create_timer(flags & CREATE_WAITABLE_TIMER_MANUAL_RESET != 0)
}

extern "win64" fn CreateWaitableTimerW(_sa: u64, manual: BOOL, name: u64) -> u64 {
    CreateWaitableTimerExW(0, name, u32::from(manual != 0), 0)
}

extern "win64" fn CreateWaitableTimerA(_sa: u64, manual: BOOL, name: u64) -> u64 {
    CreateWaitableTimerExW(0, name, u32::from(manual != 0), 0)
}

/// The timer behind a handle: its object and generation counter.
fn timer(handle: u64) -> Option<(Arc<Waitable>, Arc<AtomicU64>)> {
    let object = super::synch::object(handle)?;
    let generation = timers().get(&(Arc::as_ptr(&object) as usize))?.clone();
    Some((object, generation))
}

struct Arming {
    object: Arc<Waitable>,
    generation: Arc<AtomicU64>,
    mine: u64,
    due_ms: u64,
    period_ms: u64,
}

/// The body of a timer thread: sleeps until the time (a few milliseconds
/// at a time, to notice a new arming), sets the event, and goes on with
/// the period if there is one.
extern "win64" fn timer_thread(p: u64) -> u32 {
    // SAFETY: SetWaitableTimer handed this thread its arming.
    let a = unsafe { alloc::boxed::Box::from_raw(p as *mut Arming) };
    let mut due = a.due_ms;
    loop {
        loop {
            if a.generation.load(Ordering::Relaxed) != a.mine {
                return 0;
            }
            let now = syscall::uptime_ms();
            if now >= due {
                break;
            }
            syscall::sleep_ms((due - now).min(5));
        }
        threads::ensure_locked();
        let current = a.generation.load(Ordering::Relaxed) == a.mine;
        if current {
            a.object.set_event(true);
        }
        threads::unlock();
        if !current || a.period_ms == 0 {
            return 0;
        }
        due += a.period_ms;
    }
}

fn set_timer(handle: u64, due: *const i64, period: i32, apc: u64) -> BOOL {
    if due.is_null() || period < 0 {
        return fail(ERROR_INVALID_PARAMETER, FALSE);
    }
    if apc != 0 {
        return fail(ERROR_NOT_SUPPORTED, FALSE);
    }
    let Some((object, generation)) = timer(handle) else {
        return fail(ERROR_INVALID_HANDLE, FALSE);
    };
    // SAFETY: the program's LARGE_INTEGER.
    let due = unsafe { due.read_unaligned() };
    let now = syscall::uptime_ms();
    let wait_ms = if due < 0 {
        // Relative, in 100 ns units.
        due.unsigned_abs().div_ceil(10_000)
    } else {
        // Absolute, as a FILETIME.
        let mut ft = 0u64;
        super::kernel32::GetSystemTimeAsFileTime(&mut ft);
        (due as u64).saturating_sub(ft).div_ceil(10_000)
    };
    let mine = generation.fetch_add(1, Ordering::Relaxed) + 1;
    object.set_event(false);
    let arming = alloc::boxed::Box::new(Arming {
        object,
        generation,
        mine,
        due_ms: now + wait_ms,
        period_ms: period as u64,
    });
    let p = alloc::boxed::Box::into_raw(arming) as u64;
    if threads::create(timer_thread as *const () as u64, p, STACK, false, false).is_none() {
        // SAFETY: the thread did not start: free its arming.
        drop(unsafe { alloc::boxed::Box::from_raw(p as *mut Arming) });
        return fail(ERROR_NOT_ENOUGH_MEMORY, FALSE);
    }
    TRUE
}

extern "win64" fn SetWaitableTimer(
    handle: u64,
    due: *const i64,
    period: i32,
    apc: u64,
    _arg: u64,
    _resume: BOOL,
) -> BOOL {
    set_timer(handle, due, period, apc)
}

#[allow(clippy::too_many_arguments)]
extern "win64" fn SetWaitableTimerEx(
    handle: u64,
    due: *const i64,
    period: i32,
    apc: u64,
    _arg: u64,
    _reason: u64,
    _tolerable_delay: u32,
) -> BOOL {
    set_timer(handle, due, period, apc)
}

extern "win64" fn CancelWaitableTimer(handle: u64) -> BOOL {
    let Some((_, generation)) = timer(handle) else { return fail(ERROR_INVALID_HANDLE, FALSE) };
    generation.fetch_add(1, Ordering::Relaxed);
    TRUE
}
