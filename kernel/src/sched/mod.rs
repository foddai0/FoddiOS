//! Kernel threads and the preemptive scheduler.
//!
//! - Every thread has its own kernel stack (with a guard page).
//! - Four priority levels; the highest non-empty level always runs, and
//!   threads of equal priority share the CPU round-robin.
//! - The APIC timer drives preemption: a thread runs for at most
//!   [`QUANTUM_TICKS`] ticks before the next ready thread of the same
//!   priority gets the CPU.
//! - A dedicated idle thread halts the CPU when nothing else is ready.
//!
//! A user process can have several threads (`thread_create`); they share
//! its address space and capabilities. Ending the process marks its other
//! threads as killed: each one exits the next time it would return to user
//! mode, so kernel code is never abandoned half-way.
//!
//! Single CPU for now: the scheduler state is protected by a spin lock that
//! is only taken with interrupts disabled.

use crate::arch::context::{init_stack, switch_context, without_interrupts};
use crate::arch::fpu::FpuState;
use crate::arch::interrupts;
use crate::mm::paging;
use crate::mm::stack::KernelStack;
use crate::proc::{Pid, Process};
use crate::sync::SpinLock;
use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Timer ticks a thread may run before being preempted (20 ms at 100 Hz).
pub const QUANTUM_TICKS: u32 = 2;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Priority {
    Idle = 0,
    Low = 1,
    Normal = 2,
    High = 3,
}

const LEVELS: usize = 4;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Ready,
    Running,
    Sleeping {
        until_tick: u64,
    },
    /// Waiting for an event (IPC, notification, futex); woken by [`wake`],
    /// or by the timer when the thread set a deadline.
    Blocked,
    Dead,
}

/// What a blocked thread waits for, kept for the thread dump of
/// [`crate::diag`]. Set just before the thread blocks; only meaningful
/// while its state is [`State::Blocked`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Wait {
    /// Not recorded (a kernel thread's own wait).
    Unknown,
    /// A reply to a call on the endpoint with this id; then the last
    /// thread that received on that endpoint (0: none yet), the server
    /// the call is for.
    Call(u64, ThreadId),
    /// The next call on the endpoint with this id (or its bound
    /// notification).
    Recv(u64),
    /// A signal on the notification with this id.
    Notification(u64),
    /// A futex at this user address.
    Futex(u64),
}

pub type ThreadId = u64;

struct Thread {
    id: ThreadId,
    name: &'static str,
    priority: Priority,
    state: State,
    /// Saved stack pointer while the thread is not running.
    rsp: u64,
    /// `None` for the boot thread, which runs on the bootloader's stack.
    stack: Option<KernelStack>,
    /// The user process this thread belongs to (`None` for kernel threads).
    process: Option<Arc<Process>>,
    /// x87/SSE registers while the thread is not running.
    fpu: Box<FpuState>,
    /// User GS base (the Windows subsystem points it at the thread's TEB).
    /// The kernel itself never uses GS.
    gs_base: u64,
    /// User FS base (the TEB of 32-bit Windows programs).
    fs_base: u64,
    /// User function that receives this thread's CPU exceptions instead of
    /// the process being killed (0: none). See `set_fault_handler`.
    fault_handler: u64,
    /// Timer tick at which a blocked thread wakes without an event.
    deadline: Option<u64>,
    /// The process is ending: the thread exits instead of returning to
    /// user mode.
    killed: bool,
    /// What the thread waits for while blocked (diagnostics only).
    wait: Wait,
}

/// CPU time of the idle thread and of the other kernel threads, in
/// time-stamp counter ticks (processes keep their own count).
static IDLE_TSC: AtomicU64 = AtomicU64::new(0);
static KERNEL_TSC: AtomicU64 = AtomicU64::new(0);

impl Thread {
    /// Page-table root to load when this thread runs.
    fn root(&self) -> u64 {
        self.process.as_ref().map_or_else(paging::kernel_root, |p| p.root)
    }
}

// Threads are boxed on purpose: `schedule` keeps a raw pointer to a
// thread's saved stack pointer across the switch, so its address must not
// move when the vector grows.
#[allow(clippy::vec_box)]
struct Scheduler {
    threads: Vec<Box<Thread>>,
    ready: [VecDeque<ThreadId>; LEVELS],
    current: ThreadId,
    next_id: ThreadId,
    quantum_left: u32,
    /// Stacks of exited threads, freed later from another thread's context.
    graveyard: Vec<Box<Thread>>,
    /// The idle thread (0 until it exists).
    idle: ThreadId,
    /// Time-stamp counter value when the running thread got the CPU.
    slice_start: u64,
}

impl Scheduler {
    fn thread_mut(&mut self, id: ThreadId) -> &mut Thread {
        self.threads.iter_mut().find(|t| t.id == id).expect("unknown thread")
    }

    fn make_ready(&mut self, id: ThreadId) {
        let t = self.thread_mut(id);
        t.state = State::Ready;
        t.deadline = None;
        let level = t.priority as usize;
        // Capacity was reserved at spawn time: this never allocates, which
        // matters because it can run inside the timer interrupt.
        self.ready[level].push_back(id);
    }

    /// Charges the CPU time since the last switch to the running thread.
    fn account(&mut self) {
        let now = crate::arch::cpu::rdtsc();
        let used = now.wrapping_sub(self.slice_start);
        self.slice_start = now;
        let (current, idle) = (self.current, self.idle);
        match &self.thread_mut(current).process {
            Some(p) => p.cpu_tsc.fetch_add(used, Ordering::Relaxed),
            None if current == idle => IDLE_TSC.fetch_add(used, Ordering::Relaxed),
            None => KERNEL_TSC.fetch_add(used, Ordering::Relaxed),
        };
    }

    fn pick_next(&mut self) -> Option<ThreadId> {
        self.ready.iter_mut().rev().find_map(|q| q.pop_front())
    }

    fn highest_ready(&self) -> Option<Priority> {
        const P: [Priority; LEVELS] =
            [Priority::Idle, Priority::Low, Priority::Normal, Priority::High];
        (0..LEVELS).rev().find(|&l| !self.ready[l].is_empty()).map(|l| P[l])
    }

    fn reserve_queues(&mut self) {
        let n = self.threads.len();
        for q in &mut self.ready {
            if q.capacity() < n {
                q.reserve(n - q.len());
            }
        }
    }
}

static SCHED: SpinLock<Option<Scheduler>> = SpinLock::new(None);
static NEED_RESCHEDULE: AtomicBool = AtomicBool::new(false);

/// Turns the current (boot) context into thread 0.
pub fn init() {
    let boot = Box::new(Thread {
        id: 0,
        name: "kmain",
        priority: Priority::Normal,
        state: State::Running,
        rsp: 0,
        stack: None,
        process: None,
        fpu: FpuState::new(),
        gs_base: 0,
        fs_base: 0,
        fault_handler: 0,
        deadline: None,
        killed: false,
        wait: Wait::Unknown,
    });
    without_interrupts(|| {
        let mut threads = Vec::with_capacity(16);
        threads.push(boot);
        let mut sched = Scheduler {
            threads,
            ready: Default::default(),
            current: 0,
            next_id: 1,
            quantum_left: QUANTUM_TICKS,
            graveyard: Vec::new(),
            idle: 0,
            slice_start: crate::arch::cpu::rdtsc(),
        };
        sched.reserve_queues();
        *SCHED.lock() = Some(sched);
    });
    // The idle thread runs only when nothing else can, and halts the CPU
    // until the next interrupt.
    let idle = spawn("idle", Priority::Idle, || {
        loop {
            // Free what exited threads and processes held, so their
            // memory comes back as soon as the processor has a free moment.
            reap();
            interrupts::wait();
        }
    });
    without_interrupts(|| SCHED.lock().as_mut().unwrap().idle = idle);
}

/// Creates a new kernel thread running `f`.
pub fn spawn<F>(name: &'static str, priority: Priority, f: F) -> ThreadId
where
    F: FnOnce() + Send + 'static,
{
    spawn_in(name, priority, None, 0, f).expect("out of memory for a kernel thread")
}

/// Creates a thread of a user process. It starts in the kernel and drops to
/// ring 3 at `entry` with the user stack pointer `user_rsp`.
pub fn spawn_user(
    process: Arc<Process>,
    entry: u64,
    user_rsp: u64,
    args: [u64; 4],
    priority: Priority,
    fault_handler: u64,
) -> Option<ThreadId> {
    spawn_in("user", priority, Some(process), fault_handler, move || {
        // SAFETY: the scheduler loaded this process's address space and
        // registered our kernel stack before switching to this thread.
        unsafe { crate::arch::syscall::enter_user(entry, user_rsp, args) }
    })
}

fn spawn_in<F>(
    name: &'static str,
    priority: Priority,
    process: Option<Arc<Process>>,
    fault_handler: u64,
    f: F,
) -> Option<ThreadId>
where
    F: FnOnce() + Send + 'static,
{
    reap();
    let stack = KernelStack::new()?;
    // Double box: a thin pointer to a fat `dyn FnOnce` fits in one register.
    let closure: Box<Box<dyn FnOnce() + Send>> = Box::new(Box::new(f));
    let arg = Box::into_raw(closure) as u64;
    // SAFETY: the stack is freshly mapped and unused.
    let rsp = unsafe { init_stack(stack.top(), run_closure as *const () as u64, arg) };

    let id = without_interrupts(|| {
        let mut guard = SCHED.lock();
        let sched = guard.as_mut().expect("scheduler not initialized");
        let id = sched.next_id;
        sched.next_id += 1;
        // A thread created while its process is being ended (`proc_kill`)
        // must not outlive it.
        let killed = process.as_ref().is_some_and(|p| p.killed.load(Ordering::Relaxed));
        sched.threads.push(Box::new(Thread {
            id,
            name,
            priority,
            state: State::Ready,
            rsp,
            stack: Some(stack),
            process,
            fpu: FpuState::new(),
            gs_base: 0,
            fs_base: 0,
            fault_handler,
            deadline: None,
            killed,
            wait: Wait::Unknown,
        }));
        sched.reserve_queues();
        sched.make_ready(id);
        if priority > sched.thread_mut(sched.current).priority {
            NEED_RESCHEDULE.store(true, Ordering::Relaxed);
        }
        id
    });
    preempt_if_needed();
    Some(id)
}

/// Entry point of every new thread, called by the context-switch trampoline.
pub extern "C" fn thread_start(entry: u64, arg: u64) -> ! {
    // A new thread starts right after a context switch with interrupts off.
    interrupts::enable();
    // SAFETY: `entry` is the address of a function with this signature, set by `spawn`.
    let entry: extern "C" fn(u64) = unsafe { core::mem::transmute(entry as usize) };
    entry(arg);
    exit();
}

extern "C" fn run_closure(arg: u64) {
    // SAFETY: `arg` was produced by `Box::into_raw` in `spawn` and is used once.
    let closure = unsafe { Box::from_raw(arg as *mut Box<dyn FnOnce() + Send>) };
    closure();
}

/// Terminates the current thread.
pub fn exit() -> ! {
    crate::ipc::thread_exiting(current());
    without_interrupts(|| {
        let mut guard = SCHED.lock();
        let sched = guard.as_mut().unwrap();
        let current = sched.current;
        sched.thread_mut(current).state = State::Dead;
    });
    schedule();
    unreachable!("a dead thread was scheduled again");
}

/// Frees the stacks of threads that have exited.
fn reap() {
    let dead: Vec<Box<Thread>> = without_interrupts(|| {
        let mut guard = SCHED.lock();
        let Some(sched) = guard.as_mut() else {
            return Vec::new();
        };
        core::mem::take(&mut sched.graveyard)
    });
    drop(dead); // Unmaps the stacks, outside the scheduler lock.
}

/// Gives up the CPU to another ready thread of the same or higher priority.
pub fn yield_now() {
    schedule();
}

/// Sleeps for at least `ms` milliseconds.
pub fn sleep_ms(ms: u64) {
    let ticks = ms.div_ceil(1000 / interrupts::TICK_HZ as u64).max(1);
    let until_tick = interrupts::ticks() + ticks;
    without_interrupts(|| {
        let mut guard = SCHED.lock();
        let sched = guard.as_mut().unwrap();
        let current = sched.current;
        let t = sched.thread_mut(current);
        // A process asked to end does not go to sleep any more.
        if !t.killed {
            t.state = State::Sleeping { until_tick };
        }
    });
    schedule();
}

/// Waits until thread `id` has exited.
pub fn join(id: ThreadId) {
    loop {
        let alive = without_interrupts(|| {
            SCHED
                .lock()
                .as_ref()
                .unwrap()
                .threads
                .iter()
                .any(|t| t.id == id && t.state != State::Dead)
        });
        if !alive {
            // Free what the thread held now (its stack and, with its
            // process's last thread, the address space), so the caller
            // finds the memory back instead of waiting for the idle thread.
            reap();
            return;
        }
        sleep_ms(10);
    }
}

/// Records what the running thread is about to wait for (see [`Wait`]).
/// Call it right before [`prepare_block`] or [`prepare_block_until`].
pub fn note_wait(wait: Wait) {
    without_interrupts(|| {
        let mut guard = SCHED.lock();
        let Some(sched) = guard.as_mut() else { return };
        let current = sched.current;
        sched.thread_mut(current).wait = wait;
    })
}

/// Marks the current thread as blocked. The caller must then release its
/// locks and call [`schedule`] with interrupts still disabled, so that no
/// wake-up can be lost in between (single CPU).
///
/// A thread whose process was asked to end ([`crate::proc::kill`]) is not
/// blocked: `schedule` then returns at once and the caller must give up
/// (see [`current_killed`]).
pub fn prepare_block() {
    let mut guard = SCHED.lock();
    let sched = guard.as_mut().unwrap();
    let current = sched.current;
    let t = sched.thread_mut(current);
    if !t.killed {
        t.state = State::Blocked;
    }
}

/// Marks every thread of process `pid` as killed, after its `killed`
/// flag was set ([`crate::proc::kill`]), and makes the waiting ones
/// runnable so that they notice it.
pub fn interrupt_process(pid: Pid) {
    without_interrupts(|| {
        let mut guard = SCHED.lock();
        let Some(sched) = guard.as_mut() else { return };
        let mut wake = Vec::new();
        for t in sched.threads.iter_mut() {
            if !t.process.as_ref().is_some_and(|p| p.pid == pid) {
                continue;
            }
            t.killed = true;
            if matches!(t.state, State::Blocked | State::Sleeping { .. }) {
                wake.push(t.id);
            }
        }
        for id in wake {
            sched.make_ready(id);
        }
    })
}

/// Changes the priority of the threads of process `pid`. Returns false if
/// the process has no thread.
pub fn set_process_priority(pid: Pid, priority: Priority) -> bool {
    without_interrupts(|| {
        let mut guard = SCHED.lock();
        let Some(sched) = guard.as_mut() else { return false };
        let mut found = false;
        for i in 0..sched.threads.len() {
            let t = &mut sched.threads[i];
            if !t.process.as_ref().is_some_and(|p| p.pid == pid) || t.priority == priority {
                found |= t.process.as_ref().is_some_and(|p| p.pid == pid);
                continue;
            }
            found = true;
            let (id, old, ready) = (t.id, t.priority as usize, t.state == State::Ready);
            t.priority = priority;
            if ready {
                // Move it to the queue of its new level (capacity for every
                // thread is reserved in each queue).
                sched.ready[old].retain(|&q| q != id);
                sched.ready[priority as usize].push_back(id);
            }
        }
        let current = sched.current;
        if sched.highest_ready().is_some_and(|p| p > sched.thread_mut(current).priority) {
            NEED_RESCHEDULE.store(true, Ordering::Relaxed);
        }
        found
    })
}

/// State and priority of the first thread of each process: (pid, state,
/// priority).
pub fn process_states() -> Vec<(Pid, State, Priority)> {
    without_interrupts(|| {
        let guard = SCHED.lock();
        let Some(sched) = guard.as_ref() else { return Vec::new() };
        sched
            .threads
            .iter()
            .filter_map(|t| t.process.as_ref().map(|p| (p.pid, t.state, t.priority)))
            .collect()
    })
}

/// CPU time accounting so far, in time-stamp counter ticks: (idle thread,
/// other kernel threads, ticks the running thread used since it got the CPU).
pub fn cpu_times() -> (u64, u64, u64) {
    without_interrupts(|| {
        let guard = SCHED.lock();
        let running =
            guard.as_ref().map_or(0, |s| crate::arch::cpu::rdtsc().wrapping_sub(s.slice_start));
        (IDLE_TSC.load(Ordering::Relaxed), KERNEL_TSC.load(Ordering::Relaxed), running)
    })
}

/// Number of threads (kernel threads included).
pub fn thread_count() -> usize {
    without_interrupts(|| SCHED.lock().as_ref().map_or(0, |s| s.threads.len()))
}

/// Like [`prepare_block`], but the timer wakes the thread at tick
/// `deadline` if nothing else has by then.
pub fn prepare_block_until(deadline: Option<u64>) {
    let mut guard = SCHED.lock();
    let sched = guard.as_mut().unwrap();
    let current = sched.current;
    let t = sched.thread_mut(current);
    // A thread of an ending process does not block any more.
    if !t.killed {
        t.state = State::Blocked;
        t.deadline = deadline;
    }
}

/// Marks every other thread of the running thread's process as killed and
/// makes the waiting ones runnable, so that they reach their exit.
pub fn kill_process_threads() {
    without_interrupts(|| {
        let mut guard = SCHED.lock();
        let Some(sched) = guard.as_mut() else { return };
        let current = sched.current;
        let Some(process) = sched.thread_mut(current).process.clone() else { return };
        let mut wake = Vec::new();
        for t in sched.threads.iter_mut() {
            if t.id == current || !t.process.as_ref().is_some_and(|p| Arc::ptr_eq(p, &process)) {
                continue;
            }
            t.killed = true;
            if matches!(t.state, State::Blocked | State::Sleeping { .. }) {
                wake.push(t.id);
            }
        }
        for id in wake {
            sched.make_ready(id);
        }
    })
}

/// True if the running thread's process is ending (see
/// [`kill_process_threads`] and [`interrupt_process`]): the thread must
/// exit, not return to user mode, and blocking operations give up.
pub fn current_killed() -> bool {
    without_interrupts(|| {
        let guard = SCHED.lock();
        guard.as_ref().is_some_and(|s| s.threads.iter().any(|t| t.id == s.current && t.killed))
    })
}

/// Number of live threads of the running thread's process.
pub fn process_thread_count() -> usize {
    without_interrupts(|| {
        let mut guard = SCHED.lock();
        let Some(sched) = guard.as_mut() else { return 0 };
        let current = sched.current;
        let Some(process) = sched.thread_mut(current).process.clone() else { return 0 };
        sched
            .threads
            .iter()
            .filter(|t| {
                t.state != State::Dead
                    && t.process.as_ref().is_some_and(|p| Arc::ptr_eq(p, &process))
            })
            .count()
    })
}

/// Makes a blocked thread runnable again. Does nothing for other states.
pub fn wake(id: ThreadId) {
    {
        let mut guard = SCHED.lock();
        let Some(sched) = guard.as_mut() else { return };
        let Some(t) = sched.threads.iter().find(|t| t.id == id) else {
            return;
        };
        if t.state != State::Blocked {
            return;
        }
        sched.make_ready(id);
        let current = sched.current;
        let woken_priority = sched.thread_mut(id).priority;
        if woken_priority > sched.thread_mut(current).priority {
            NEED_RESCHEDULE.store(true, Ordering::Relaxed);
        }
    }
}

/// True if the thread exists and has not exited.
pub fn is_alive(id: ThreadId) -> bool {
    let guard = SCHED.lock();
    guard.as_ref().is_some_and(|s| s.threads.iter().any(|t| t.id == id && t.state != State::Dead))
}

/// The process of the running thread, if any.
pub fn current_process() -> Option<Arc<Process>> {
    let mut guard = SCHED.lock();
    let sched = guard.as_mut()?;
    let current = sched.current;
    sched.thread_mut(current).process.clone()
}

/// Sets the user GS base of the running thread (kept across switches).
pub fn set_current_gs_base(base: u64) {
    without_interrupts(|| {
        let mut guard = SCHED.lock();
        let Some(sched) = guard.as_mut() else { return };
        let current = sched.current;
        sched.thread_mut(current).gs_base = base;
        crate::arch::syscall::set_user_gs_base(base);
    })
}

/// Sets the user FS base of the running thread (kept across switches).
pub fn set_current_fs_base(base: u64) {
    without_interrupts(|| {
        let mut guard = SCHED.lock();
        let Some(sched) = guard.as_mut() else { return };
        let current = sched.current;
        sched.thread_mut(current).fs_base = base;
        crate::arch::syscall::set_user_fs_base(base);
    })
}

/// Sets the running thread's user fault handler (0 removes it).
pub fn set_current_fault_handler(handler: u64) {
    without_interrupts(|| {
        let mut guard = SCHED.lock();
        let Some(sched) = guard.as_mut() else { return };
        let current = sched.current;
        sched.thread_mut(current).fault_handler = handler;
    })
}

/// The running thread's user fault handler, or 0.
pub fn current_fault_handler() -> u64 {
    without_interrupts(|| {
        let guard = SCHED.lock();
        guard.as_ref().map_or(0, |s| {
            s.threads.iter().find(|t| t.id == s.current).map_or(0, |t| t.fault_handler)
        })
    })
}

/// Process id of the running thread, if it belongs to a user process.
pub fn current_pid() -> Option<Pid> {
    without_interrupts(|| {
        let mut guard = SCHED.lock();
        let sched = guard.as_mut()?;
        let current = sched.current;
        sched.thread_mut(current).process.as_ref().map(|p| p.pid)
    })
}

/// Page-table root of the running thread.
pub fn current_root() -> u64 {
    without_interrupts(|| {
        let mut guard = SCHED.lock();
        let sched = guard.as_mut().unwrap();
        let current = sched.current;
        sched.thread_mut(current).root()
    })
}

/// Name of the running thread's process, or of the thread itself.
pub fn current_name() -> alloc::string::String {
    without_interrupts(|| {
        let mut guard = SCHED.lock();
        let sched = guard.as_mut().unwrap();
        let current = sched.current;
        let t = sched.thread_mut(current);
        t.process.as_ref().map_or_else(|| alloc::string::String::from(t.name), |p| p.name.clone())
    })
}

/// Id of the running thread.
pub fn current() -> ThreadId {
    without_interrupts(|| SCHED.lock().as_ref().map_or(0, |s| s.current))
}

/// Called from the timer interrupt on every tick.
pub fn tick(now: u64) {
    let mut guard = SCHED.lock();
    let Some(sched) = guard.as_mut() else { return };

    // Wake sleepers whose time has come.
    let mut woken = [0; 64];
    let mut count = 0;
    for t in sched.threads.iter() {
        let due = match t.state {
            State::Sleeping { until_tick } => until_tick <= now,
            State::Blocked => t.deadline.is_some_and(|d| d <= now),
            _ => false,
        };
        if due && count < woken.len() {
            woken[count] = t.id;
            count += 1;
        }
    }
    for &id in &woken[..count] {
        sched.make_ready(id);
    }

    let current_priority = sched.thread_mut(sched.current).priority;
    sched.quantum_left = sched.quantum_left.saturating_sub(1);
    let higher_ready = sched.highest_ready().is_some_and(|p| p > current_priority);
    let peer_ready = sched.highest_ready().is_some_and(|p| p == current_priority);
    if higher_ready || (sched.quantum_left == 0 && peer_ready) {
        NEED_RESCHEDULE.store(true, Ordering::Relaxed);
    }
}

/// Called at the end of an interrupt: switches threads if the timer asked for it.
pub fn preempt_if_needed() {
    if NEED_RESCHEDULE.swap(false, Ordering::Relaxed) {
        schedule();
    }
}

/// Picks the next thread and switches to it. If the current thread is still
/// running it goes to the back of its ready queue.
pub fn schedule() {
    without_interrupts(|| {
        let switch = {
            let mut guard = SCHED.lock();
            let Some(sched) = guard.as_mut() else { return };
            let current = sched.current;
            let cur_state = sched.thread_mut(current).state;
            let cur_priority = sched.thread_mut(current).priority;

            // A running thread keeps the CPU if nothing of equal or higher
            // priority is ready.
            if cur_state == State::Running
                && !sched.highest_ready().is_some_and(|p| p >= cur_priority)
            {
                sched.quantum_left = QUANTUM_TICKS;
                return;
            }
            let Some(next) = sched.pick_next() else {
                // Nothing else to run (only possible if the current thread is
                // still runnable, which is handled above, or during shutdown).
                assert!(
                    cur_state == State::Running,
                    "no runnable thread: the idle thread is missing"
                );
                return;
            };
            sched.account();
            crate::stats::bump(&crate::stats::SWITCHES);
            if cur_state == State::Running {
                sched.make_ready(current);
            }
            if cur_state == State::Dead {
                let idx = sched.threads.iter().position(|t| t.id == current).unwrap();
                let dead = sched.threads.swap_remove(idx);
                sched.graveyard.push(dead);
            }

            sched.thread_mut(next).state = State::Running;
            sched.current = next;
            sched.quantum_left = QUANTUM_TICKS;

            let old_rsp: *mut u64 = match sched.threads.iter_mut().find(|t| t.id == current) {
                Some(t) => {
                    t.fpu.save();
                    &mut t.rsp
                }
                // Dead thread: its context is never resumed; save into the graveyard entry.
                None => &mut sched.graveyard.last_mut().unwrap().rsp,
            };
            let next_thread = sched.thread_mut(next);
            let new_rsp = next_thread.rsp;
            if let Some(stack) = &next_thread.stack {
                crate::arch::syscall::set_kernel_stack(stack.top());
            }
            crate::arch::syscall::set_user_gs_base(next_thread.gs_base);
            crate::arch::syscall::set_user_fs_base(next_thread.fs_base);
            next_thread.fpu.restore();
            // SAFETY: every root maps the shared kernel half.
            unsafe { paging::switch_root(next_thread.root()) };
            (old_rsp, new_rsp)
        };
        // SAFETY: `old_rsp` points into a boxed `Thread` that outlives the
        // switch (dead threads stay in the graveyard until reaped by another
        // thread); `new_rsp` was saved by a previous switch or `init_stack`.
        unsafe { switch_context(switch.0, switch.1) };
    });
}

/// One thread as the thread dump of [`crate::diag`] shows it.
pub struct DumpEntry {
    pub id: ThreadId,
    pub name: &'static str,
    pub pid: Option<Pid>,
    pub process: Option<alloc::string::String>,
    pub state: State,
    pub wait: Wait,
    pub killed: bool,
    /// Page-table root, to read the thread's user stack.
    pub root: u64,
    /// Top of the kernel stack (where the user registers were saved on
    /// entry to the kernel), if the thread has its own.
    pub stack_top: Option<u64>,
}

/// Every thread, for the thread dump. Allocates, so it must not run in an
/// interrupt handler.
pub fn dump_entries() -> Vec<DumpEntry> {
    // Only plain data is copied under the lock; the names are cloned after.
    let raw: Vec<(DumpEntry, Option<Arc<Process>>)> = without_interrupts(|| {
        let guard = SCHED.lock();
        let Some(sched) = guard.as_ref() else { return Vec::new() };
        sched
            .threads
            .iter()
            .map(|t| {
                (
                    DumpEntry {
                        id: t.id,
                        name: t.name,
                        pid: t.process.as_ref().map(|p| p.pid),
                        process: None,
                        state: t.state,
                        wait: t.wait,
                        killed: t.killed,
                        root: t.root(),
                        stack_top: t.stack.as_ref().map(|s| s.top()),
                    },
                    t.process.clone(),
                )
            })
            .collect()
    });
    raw.into_iter()
        .map(|(mut e, p)| {
            e.process = p.map(|p| p.name.clone());
            e
        })
        .collect()
}

/// Information about one thread, for diagnostics (the future `ps`).
#[allow(dead_code)]
pub struct ThreadInfo {
    pub id: ThreadId,
    pub name: &'static str,
    pub priority: Priority,
    pub state: State,
}

/// Snapshot of all threads.
pub fn threads() -> Vec<ThreadInfo> {
    let mut out = Vec::new();
    let snapshot: Vec<(ThreadId, &'static str, Priority, State)> = without_interrupts(|| {
        let guard = SCHED.lock();
        guard
            .as_ref()
            .unwrap()
            .threads
            .iter()
            .map(|t| (t.id, t.name, t.priority, t.state))
            .collect()
    });
    for (id, name, priority, state) in snapshot {
        out.push(ThreadInfo { id, name, priority, state });
    }
    out
}
