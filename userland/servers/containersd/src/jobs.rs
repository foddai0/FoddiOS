//! Jobs: pulls and runs, done one at a time by a worker thread so that
//! containersd keeps answering requests (the job's state, `stop`) while
//! a pull downloads or a container runs.
//!
//! The thread that answers requests puts a job in the slot and wakes the
//! worker; the worker does it with its own disk connection and writes the
//! outcome back. The slot and the outcome are behind a spin lock, held
//! only to copy them.

use alloc::string::String;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use libfoddi::containers::*;
use libfoddi::fs::Mount;
use libfoddi::ipc;
use libfoddi::println;
use libfoddi::syscall::{self, EBUSY};

use crate::{pull, run};

const WORKER_STACK: u64 = 0x7000_0000;
const WORKER_STACK_SIZE: u64 = 512 * 1024;
const WORKER_DISK_BUF: u64 = 0x1400_0000;

pub enum Request {
    Pull(String),
    /// Image, arguments, published ports (outer, inner).
    /// Image, arguments, published ports, volumes (`name`, path).
    Run(String, Vec<String>, Vec<(u16, u16)>, Vec<(String, String)>),
}

/// What clients see of the last job.
pub struct Outcome {
    pub state: u64,
    pub kind: u64,
    pub code: i64,
    pub ran: u64,
    pub message: String,
    pub output: Vec<u8>,
}

struct Shared {
    request: Option<Request>,
    last: Outcome,
}

struct Lock {
    held: AtomicBool,
    shared: UnsafeCell<Shared>,
}

// SAFETY: `shared` is only reached through `with`, which holds `held`.
unsafe impl Sync for Lock {}

static LOCK: Lock = Lock {
    held: AtomicBool::new(false),
    shared: UnsafeCell::new(Shared {
        request: None,
        last: Outcome {
            state: JOB_NONE,
            kind: 0,
            code: 0,
            ran: 0,
            message: String::new(),
            output: Vec::new(),
        },
    }),
};
static WAKE: AtomicU32 = AtomicU32::new(0);

fn with<T>(f: impl FnOnce(&mut Shared) -> T) -> T {
    while LOCK
        .held
        .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        core::hint::spin_loop();
    }
    // SAFETY: the lock is held, so no other thread reaches the state.
    let r = f(unsafe { &mut *LOCK.shared.get() });
    LOCK.held.store(false, Ordering::Release);
    r
}

/// Reads the last job's outcome.
pub fn last<T>(f: impl FnOnce(&Outcome) -> T) -> T {
    with(|s| f(&s.last))
}

pub fn busy() -> bool {
    with(|s| s.last.state == JOB_RUNNING)
}

/// Starts `request` unless a job is running.
pub fn start(request: Request) -> Result<(), i64> {
    with(|s| {
        if s.last.state == JOB_RUNNING {
            return Err(EBUSY);
        }
        // While it runs, the message is the image's name (`containers ps`).
        let (kind, name) = match &request {
            Request::Pull(n) => (KIND_PULL, n.clone()),
            Request::Run(n, ..) => (KIND_RUN, n.clone()),
        };
        s.last = Outcome {
            state: JOB_RUNNING,
            kind,
            code: 0,
            ran: 0,
            message: name,
            output: Vec::new(),
        };
        s.request = Some(request);
        Ok(())
    })?;
    WAKE.fetch_add(1, Ordering::Release);
    syscall::futex_wake(WAKE.as_ptr(), 1);
    Ok(())
}

fn finish(outcome: Outcome) {
    with(|s| s.last = outcome);
}

fn do_pull(disk: &mut Mount, name: &str) -> Outcome {
    let kind = KIND_PULL;
    match pull::pull(disk, name) {
        Ok(p) => Outcome {
            state: JOB_DONE,
            kind,
            code: 0,
            ran: 0,
            message: alloc::format!(
                "{} ({} layers, {} bytes downloaded)",
                p.name,
                p.layers,
                p.downloaded
            ),
            output: Vec::new(),
        },
        Err(f) => {
            println!("containersd: refused {name}: {} ({})", f.why, f.code);
            Outcome {
                state: JOB_FAILED,
                kind,
                code: f.code,
                ran: 0,
                message: f.why,
                output: Vec::new(),
            }
        }
    }
}

fn do_run(
    disk: &mut Mount,
    name: &str,
    args: &[String],
    ports: &[(u16, u16)],
    volumes: &[(String, String)],
) -> Outcome {
    let kind = KIND_RUN;
    match run::run(disk, name, args, ports, volumes) {
        Ok(r) => {
            let (ran, code) = match r.outcome {
                Some(foddi_ctjob::Outcome::Exited(c)) => (RAN_EXITED, c as i64),
                Some(foddi_ctjob::Outcome::NotPrepared) => (RAN_NOT_PREPARED, 0),
                Some(foddi_ctjob::Outcome::NotStarted(e)) => (RAN_NOT_STARTED, e as i64),
                None => (RAN_STOPPED, r.monitor),
            };
            match ran {
                RAN_EXITED => println!("containersd: {name} exited with code {code}"),
                RAN_NOT_STARTED => {
                    println!("containersd: {name}: the command could not be started (error {code})")
                }
                RAN_NOT_PREPARED => {
                    println!("containersd: {name}: the container could not be prepared")
                }
                _ => println!(
                    "containersd: {name}: the container host stopped without a result (monitor exit {code})"
                ),
            }
            let ran = if r.volumes_saved == Some(false) { ran | RAN_VOLUMES_UNSAVED } else { ran };
            Outcome { state: JOB_DONE, kind, code, ran, message: String::new(), output: r.output }
        }
        Err(f) => {
            println!("containersd: cannot run {name}: {} ({})", f.why, f.code);
            Outcome {
                state: JOB_FAILED,
                kind,
                code: f.code,
                ran: 0,
                message: f.why,
                output: Vec::new(),
            }
        }
    }
}

/// Runs a job now, on the calling thread (the boot test list).
pub fn run_now(disk: &mut Mount, request: Request) {
    let outcome = match &request {
        Request::Pull(n) => do_pull(disk, n),
        Request::Run(n, a, p, v) => do_run(disk, n, a, p, v),
    };
    finish(outcome);
}

extern "C" fn worker(_arg: u64) -> ! {
    let mut disk = Mount::connect(crate::VFS, "disk", WORKER_DISK_BUF).ok();
    loop {
        let seen = WAKE.load(Ordering::Acquire);
        if let Some(request) = with(|s| s.request.take()) {
            let outcome = match (&request, disk.as_mut()) {
                (_, None) => Outcome {
                    state: JOB_FAILED,
                    kind: 0,
                    code: syscall::EIO,
                    ran: 0,
                    message: String::from("no disk"),
                    output: Vec::new(),
                },
                (Request::Pull(n), Some(d)) => do_pull(d, n),
                (Request::Run(n, a, p, v), Some(d)) => do_run(d, n, a, p, v),
            };
            finish(outcome);
            continue;
        }
        syscall::futex_wait(WAKE.as_ptr(), seen, 60_000);
    }
}

/// Starts the worker thread.
pub fn start_worker() -> bool {
    let Ok(mem) = ipc::mem_create(WORKER_STACK_SIZE) else { return false };
    let mapped = ipc::mem_map(mem, WORKER_STACK).is_ok();
    let _ = ipc::cap_close(mem);
    // As after a call: the stack pointer is 8 below a multiple of 16.
    mapped
        && syscall::thread_create(
            worker as *const () as u64,
            WORKER_STACK + WORKER_STACK_SIZE - 8,
            0,
        ) > 0
}
