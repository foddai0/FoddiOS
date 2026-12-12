//! Several threads in one process: `thread_create`, futexes, `mem_unmap`
//! and `mem_protect`. Ends while a thread is still waiting: the kernel must
//! end that thread too.

#![no_std]
#![no_main]

use core::sync::atomic::{AtomicU32, Ordering};
use libfoddi::{ipc, syscall};

libfoddi::entry!(main);

const STACK_SIZE: u64 = 64 * 1024;
const STACKS: u64 = 0x6000_0000;
const ROUNDS: u32 = 20_000;

/// A futex mutex: 0 free, 1 held, 2 held with threads waiting.
static LOCK: AtomicU32 = AtomicU32::new(0);
/// Protected by `LOCK`; incremented without atomic operations.
static mut COUNTER: u32 = 0;
/// Number of workers that finished.
static DONE: AtomicU32 = AtomicU32::new(0);
/// Never changes: a worker waits here for ever.
static NEVER: AtomicU32 = AtomicU32::new(0);

fn lock() {
    if LOCK.compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed).is_ok() {
        return;
    }
    while LOCK.swap(2, Ordering::Acquire) != 0 {
        syscall::futex_wait(LOCK.as_ptr(), 2, syscall::FOREVER);
    }
}

fn unlock() {
    if LOCK.swap(0, Ordering::Release) == 2 {
        syscall::futex_wake(LOCK.as_ptr(), 1);
    }
}

fn count() {
    for _ in 0..ROUNDS {
        lock();
        // SAFETY: only the holder of `LOCK` touches the counter.
        unsafe { COUNTER += 1 };
        unlock();
    }
}

/// Counts, reports and ends, unmapping its own stack (`arg` is its base).
extern "C" fn worker(arg: u64) -> ! {
    count();
    DONE.fetch_add(1, Ordering::Release);
    syscall::futex_wake(DONE.as_ptr(), u64::MAX);
    syscall::thread_exit(arg)
}

/// Waits for something that never happens.
extern "C" fn sleeper(_arg: u64) -> ! {
    loop {
        syscall::futex_wait(NEVER.as_ptr(), 0, syscall::FOREVER);
    }
}

/// Maps a new stack at `base` and starts a thread on it.
fn start(entry: extern "C" fn(u64) -> !, base: u64) -> bool {
    let Ok(mem) = ipc::mem_create(STACK_SIZE) else { return false };
    if ipc::mem_map(mem, base).is_err() {
        return false;
    }
    let _ = ipc::cap_close(mem);
    // As after a call: the stack pointer is 8 below a multiple of 16.
    syscall::thread_create(entry as *const () as u64, base + STACK_SIZE - 8, base) > 0
}

fn main() -> i32 {
    let mut ok = true;
    let mut check = |cond: bool, what: &str| {
        if !cond {
            libfoddi::println!("threads: FAILED: {what}");
            ok = false;
        }
    };

    // Three workers and this thread count under one lock.
    for i in 0..3 {
        check(start(worker, STACKS + i * 2 * STACK_SIZE), "thread_create");
    }
    count();
    loop {
        let done = DONE.load(Ordering::Acquire);
        if done == 3 {
            break;
        }
        syscall::futex_wait(DONE.as_ptr(), done, syscall::FOREVER);
    }
    // SAFETY: the workers are done.
    let total = unsafe { COUNTER };
    check(total == 4 * ROUNDS, "the lock lost increments");

    // The workers unmapped their stacks on the way out: the addresses can
    // be mapped again (give the last one a moment to get there).
    let mem = ipc::mem_create(STACK_SIZE).unwrap_or(0);
    let mut mapped = false;
    for _ in 0..50 {
        if ipc::mem_map(mem, STACKS).is_ok() {
            mapped = true;
            break;
        }
        syscall::sleep_ms(10);
    }
    check(mapped, "stack still mapped after thread_exit");

    // Futex results: a changed word, and a timeout.
    let word = AtomicU32::new(5);
    check(syscall::futex_wait(word.as_ptr(), 4, 1000) == syscall::EAGAIN, "futex_wait EAGAIN");
    let before = syscall::uptime_ms();
    check(syscall::futex_wait(word.as_ptr(), 5, 50) == syscall::ETIMEDOUT, "futex_wait timeout");
    let waited = syscall::uptime_ms() - before;
    check((40..1000).contains(&waited), "futex_wait timeout length");
    check(syscall::futex_wait(0x7000_0000 as *const u32, 0, 0) == syscall::EFAULT, "futex EFAULT");
    check(syscall::futex_wake(word.as_ptr(), 1) == 0, "futex_wake without waiters");

    // Protection changes and unmapping.
    let page = 4096;
    check(syscall::mem_protect(STACKS, page, syscall::PROTECT_READ_ONLY) == 0, "mem_protect");
    // A read-only page is refused as a system call output buffer.
    check(
        syscall::syscall2(syscall::RANDOM, STACKS, 8) == syscall::EFAULT,
        "read-only page written",
    );
    check(syscall::mem_protect(STACKS, page, 0) == 0, "mem_protect back");
    check(syscall::syscall2(syscall::RANDOM, STACKS, 8) == 8, "writable page refused");
    check(syscall::mem_protect(STACKS, page, 7 << 3) == syscall::EINVAL, "mem_protect flags");
    check(
        syscall::mem_protect(STACKS + STACK_SIZE - page, 2 * page, 0) == syscall::EINVAL,
        "mem_protect past the mapping",
    );
    check(syscall::mem_protect(0x40_0000, page, 0) == syscall::EINVAL, "mem_protect on the image");
    check(syscall::mem_unmap(STACKS + page) == syscall::EINVAL, "mem_unmap inside a mapping");
    check(syscall::mem_unmap(STACKS) == 0, "mem_unmap");
    check(syscall::mem_unmap(STACKS) == syscall::EINVAL, "mem_unmap twice");
    check(syscall::syscall2(syscall::RANDOM, STACKS, 8) == syscall::EFAULT, "unmapped page used");
    check(syscall::thread_create(0xffff_8000_0000_0000, 0, 0) == syscall::EINVAL, "kernel entry");

    // Leave a thread waiting: the process still ends.
    check(start(sleeper, STACKS + 8 * STACK_SIZE), "thread_create (sleeper)");
    syscall::sleep_ms(20);
    libfoddi::println!("threads: {}", if ok { "all checks passed" } else { "FAILED" });
    0
}
