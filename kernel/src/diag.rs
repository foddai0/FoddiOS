//! The thread dump: on request, the kernel prints every thread with what
//! it is doing, and for a blocked one what it waits for. A call names the
//! endpoint and the server thread that has the call (or, while the call
//! still waits in the endpoint's queue, the thread that received on that
//! endpoint last), so a program that hangs on a server that never answers
//! shows where it is stuck. User threads also show where they were in
//! their program: the instruction pointer, and the words on the stack
//! that look like return addresses into the program's code (to look up
//! with `addr2line` on the program's ELF file).
//!
//! The request is a non-maskable interrupt (NMI). QEMU sends one with the
//! monitor command `nmi`; `tools/qemu-keys.py` does that when a line it
//! waits for never appears. The NMI handler only sets a flag: the dump is
//! printed by a kernel thread, outside any interrupt, so it can take the
//! locks it needs.

use crate::arch::gdt::{USER_CODE, USER_CODE32, USER_DATA};
use crate::kprintln;
use crate::mm::paging::{self, Flags};
use crate::sched::{self, DumpEntry, State, ThreadId, Wait};
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;
use core::sync::atomic::{AtomicBool, Ordering};

static WANTED: AtomicBool = AtomicBool::new(false);

/// How often the dump thread looks for a request.
const POLL_MS: u64 = 200;

/// User programs start at 2 MiB (the linker's default) or 4 MiB
/// (`userland/user.ld`): a stack word in this range may be a return
/// address into the program.
const CODE_START: u64 = 0x20_0000;
const CODE_END: u64 = 0x800_0000;
/// How much of the user stack is searched, and how many addresses shown.
const STACK_BYTES: u64 = 4096;
const MAX_ADDRESSES: usize = 16;

/// Asks for a thread dump. Safe to call from any interrupt, the NMI
/// included: it only sets a flag.
pub fn request() {
    WANTED.store(true, Ordering::Relaxed);
}

/// Starts the thread that prints the dump when one is asked for. It has
/// the highest priority, so it runs even while a thread spins.
pub fn start() {
    sched::spawn("thread-dump", sched::Priority::High, || {
        loop {
            sched::sleep_ms(POLL_MS);
            if WANTED.swap(false, Ordering::Relaxed) {
                dump();
            }
        }
    });
}

fn dump() {
    let entries = sched::dump_entries();
    kprintln!("[kernel] thread dump: {} threads", entries.len());
    for e in &entries {
        if e.state == State::Dead {
            continue;
        }
        let mut line = String::new();
        describe(e, &entries, &mut line);
        kprintln!("[kernel] dump: {line}");
    }
    kprintln!("[kernel] thread dump end");
}

/// `tN name (pid P)` for thread `id`, from the dump's own list.
fn who(id: ThreadId, entries: &[DumpEntry], out: &mut String) {
    match entries.iter().find(|e| e.id == id && e.state != State::Dead) {
        Some(e) => {
            let _ = write!(out, "t{id} {}", e.process.as_deref().unwrap_or(e.name));
            if let Some(pid) = e.pid {
                let _ = write!(out, " (pid {pid})");
            }
        }
        None => {
            let _ = write!(out, "t{id} (ended)");
        }
    }
}

fn describe(e: &DumpEntry, entries: &[DumpEntry], out: &mut String) {
    who(e.id, entries, out);
    let _ = match e.state {
        State::Ready => write!(out, ": ready"),
        State::Running => write!(out, ": running (the dump)"),
        State::Sleeping { until_tick } => write!(out, ": sleeping until tick {until_tick}"),
        State::Dead => write!(out, ": ended"),
        State::Blocked => match e.wait {
            Wait::Unknown => write!(out, ": blocked"),
            Wait::Recv(ep) => write!(out, ": waits for calls on endpoint {ep}"),
            Wait::Notification(n) => write!(out, ": waits on notification {n}"),
            Wait::Futex(address) => write!(out, ": waits on the futex at {address:#x}"),
            Wait::Call(ep, last) => {
                let _ = write!(out, ": waits for a reply on endpoint {ep}, ");
                match crate::ipc::server_of(e.id) {
                    Some(server) => {
                        let _ = write!(out, "the call is with ");
                        who(server, entries, out);
                    }
                    None if last != 0 => {
                        let _ = write!(out, "the call is queued; the endpoint's server is ");
                        who(last, entries, out);
                    }
                    None => {
                        let _ = write!(out, "the call is queued; nobody received there yet");
                    }
                }
                Ok(())
            }
        },
    };
    if e.killed {
        let _ = write!(out, " [ending]");
    }
    if e.pid.is_some() {
        user_place(e, out);
    }
}

/// Reads the word at user address `va` of the address space `root`.
fn read_user(root: u64, va: u64) -> Option<u64> {
    if !va.is_multiple_of(8) {
        return None;
    }
    let (phys, flags) = paging::translate_in(root, va)?;
    if flags.bits() & Flags::USER.bits() == 0 {
        return None;
    }
    // SAFETY: `phys` is mapped user memory of a live address space (the
    // thread's process keeps it alive while the thread exists), reached
    // through the kernel's direct map; an aligned word never crosses a page.
    Some(unsafe { core::ptr::read_volatile(crate::mm::phys_to_virt(phys) as *const u64) })
}

/// The thread's user instruction pointer and the return addresses found on
/// its user stack, from the registers saved at the top of its kernel stack
/// when it last entered the kernel.
fn user_place(e: &DumpEntry, out: &mut String) {
    let Some(top) = e.stack_top else { return };
    // SAFETY: the top words of a live thread's kernel stack are mapped in
    // every address space (kernel half); they hold either the frame of the
    // last interrupt from user mode or that of the last system call.
    let word = |i: u64| unsafe { core::ptr::read_volatile((top - 8 * i) as *const u64) };
    // From user mode the CPU pushes SS, RSP, RFLAGS, CS, RIP; `syscall_entry`
    // pushes user RSP, RIP, RFLAGS, then RBP (see `arch::syscall`).
    let interrupt = word(1) == USER_DATA as u64
        && (word(4) == USER_CODE as u64 || word(4) == USER_CODE32 as u64);
    let (rip, rsp) = if interrupt { (word(5), word(2)) } else { (word(2), word(1)) };
    let _ = write!(
        out,
        "; {} at rip {rip:#x}, rsp {rsp:#x}",
        if interrupt { "interrupted" } else { "system call" }
    );
    let mut found = Vec::new();
    let mut va = rsp & !7;
    while va < rsp.saturating_add(STACK_BYTES) && found.len() < MAX_ADDRESSES {
        let Some(w) = read_user(e.root, va) else { break };
        if (CODE_START..CODE_END).contains(&w) {
            found.push(w);
        }
        va += 8;
    }
    if !found.is_empty() {
        let _ = write!(out, "; stack:");
        for w in found {
            let _ = write!(out, " {w:#x}");
        }
    }
}
