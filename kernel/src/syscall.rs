//! System call dispatcher. The ABI is documented in `docs/abi/syscalls.md`.
//!
//! This is a temporary, minimal interface for M5. With IPC (M6) most
//! services move to messages and the system call set becomes the
//! microkernel's IPC and capability primitives.

use crate::arch::interrupts;
use crate::arch::syscall::SyscallFrame;
use crate::cap::{Capability, Handle, Object, Rights};
use crate::ipc::{Endpoint, IpcError, MESSAGE_WORDS, Message, Notification};
use crate::mm::memobj::MemoryObject;
use crate::mm::paging::{self, Flags};
use crate::proc::elf::USER_END;
use crate::sched;
use alloc::sync::Arc;
use alloc::vec::Vec;

pub const DEBUG_WRITE: u64 = 0;
pub const EXIT: u64 = 1;
pub const YIELD: u64 = 2;
pub const SLEEP_MS: u64 = 3;
pub const GETPID: u64 = 4;
pub const UPTIME_MS: u64 = 5;
pub const TIME_NOW: u64 = 6;
pub const RANDOM: u64 = 7;
pub const SET_GS_BASE: u64 = 8;
pub const SET_FAULT_HANDLER: u64 = 9;
pub const THREAD_CREATE: u64 = 10;
pub const THREAD_EXIT: u64 = 11;
pub const FUTEX_WAIT: u64 = 12;
pub const FUTEX_WAKE: u64 = 13;
pub const MEM_UNMAP: u64 = 14;
pub const MEM_PROTECT: u64 = 15;

pub const CAP_CLOSE: u64 = 16;
pub const CAP_DUP: u64 = 17;
pub const CAP_MINT: u64 = 18;
pub const ENDPOINT_CREATE: u64 = 20;
pub const IPC_CALL: u64 = 21;
pub const IPC_RECV: u64 = 22;
pub const IPC_REPLY: u64 = 23;
pub const NOTIFY_CREATE: u64 = 24;
pub const NOTIFY_SIGNAL: u64 = 25;
pub const NOTIFY_WAIT: u64 = 26;
pub const MEM_CREATE: u64 = 27;
pub const MEM_MAP: u64 = 28;
pub const MEM_PHYS: u64 = 29;
pub const IRQ_BIND: u64 = 30;
pub const IRQ_ACK: u64 = 31;
pub const PORT_IN: u64 = 32;
pub const PORT_OUT: u64 = 33;
pub const PORTS_NARROW: u64 = 34;
pub const MSI_ALLOC: u64 = 35;
pub const MSI_INFO: u64 = 36;
pub const MEM_DEVICE: u64 = 37;
pub const NOTIFY_TIMER: u64 = 38;
pub const NOTIFY_BIND: u64 = 39;

/// Largest device memory range one object can cover (256 MiB).
const MAX_DEVICE_MEMORY: u64 = 256 << 20;
pub const PROC_SPAWN: u64 = 40;
pub const PROC_WATCH: u64 = 41;
pub const PROC_STATUS: u64 = 42;
pub const PROC_PID: u64 = 43;
pub const SYS_INFO: u64 = 45;
pub const PROC_LIST: u64 = 46;
pub const PROC_KILL: u64 = 47;
pub const PROC_PRIORITY: u64 = 48;
pub const POWER: u64 = 49;
pub const PROC_TERMINATE: u64 = 50;
pub const IRQ_LINE: u64 = 51;
pub const LOG_READ: u64 = 52;
pub const TIME_SET: u64 = 53;
pub const TIME_ZONE: u64 = 54;
pub const TIME_ZONE_SET: u64 = 55;
pub const PROC_SPAWN_IMAGE: u64 = 56;
pub const POWER_BUTTON: u64 = 57;
/// How many references keep a memory object alive (ADR-0090).
pub const MEM_REFS: u64 = 58;
pub const SYS_PERF: u64 = 60;
pub const FIRMWARE_GET: u64 = 61;
pub const FIRMWARE_SET: u64 = 62;
/// Unix times `time_set` accepts: 2020-01-01 to 2200-01-01 (ms).
const TIME_MIN_MS: u64 = 1_577_836_800_000;
const TIME_MAX_MS: u64 = 7_258_118_400_000;

/// Size of the `sys_info` record and of one `proc_list` entry (bytes).
const SYS_INFO_SIZE: usize = 18 * 8;
const PROC_ENTRY_SIZE: usize = 64;
/// Size of the `sys_perf` record: 14 words, then 2 per processor (16 at most).
const PERF_CPUS: usize = 16;
const SYS_PERF_SIZE: usize = (14 + 2 * PERF_CPUS) * 8;
/// Most entries one `proc_list` call returns.
const MAX_PROC_LIST: u64 = 256;
pub const HV_INFO: u64 = 64;
pub const VM_CREATE: u64 = 65;
pub const VM_MAP: u64 = 66;
pub const VCPU_CREATE: u64 = 67;
pub const VCPU_RUN: u64 = 68;
pub const VCPU_STATE: u64 = 69;
pub const SET_FS_BASE: u64 = 70;

/// Error codes, returned as negative numbers in `rax`.
pub const EPERM: i64 = -1;
pub const EBADF: i64 = -9;
pub const EAGAIN: i64 = -11;
pub const ENOMEM: i64 = -12;
pub const EFAULT: i64 = -14;
pub const EEXIST: i64 = -17;
pub const EPIPE: i64 = -32;
pub const ESRCH: i64 = -3;
pub const EINVAL: i64 = -22;
pub const ENOSYS: i64 = -38;
pub const ENODEV: i64 = -19;
pub const EBUSY: i64 = -16;
pub const ENOENT: i64 = -2;
pub const EIO: i64 = -5;
pub const ENOSPC: i64 = -28;
pub const ETIMEDOUT: i64 = -110;

/// Most threads one process may have.
const MAX_THREADS: usize = 256;

/// Largest buffer accepted by `debug_write`.
const MAX_DEBUG_WRITE: u64 = 4096;
/// `mem_map` flags.
const MAP_EXECUTE: u64 = 1 << 0;
const MAP_READ_ONLY: u64 = 1 << 1;
/// `mem_protect` only: no access at all.
const MAP_NO_ACCESS: u64 = 1 << 2;

/// Copies `len` bytes from user memory at `ptr`, checking that every page is
/// mapped and user-accessible in the current address space.
fn copy_from_user(ptr: u64, len: u64) -> Result<Vec<u8>, i64> {
    let mut buffer = Vec::with_capacity(len as usize);
    // The check and the copy happen with interrupts disabled: another
    // thread of the process cannot run in between and unmap the pages.
    crate::arch::context::without_interrupts(|| {
        check_user(ptr, len, false)?;
        // SAFETY: every page of the range is mapped and user-accessible in
        // the active address space, and stays so until the copy is done.
        crate::arch::cpu::user_access(|| unsafe {
            core::ptr::copy_nonoverlapping(ptr as *const u8, buffer.as_mut_ptr(), len as usize);
            buffer.set_len(len as usize);
        });
        Ok::<(), i64>(())
    })?;
    Ok(buffer)
}

/// Checks that `[ptr, ptr + len)` is mapped user memory, writable if asked.
fn check_user(ptr: u64, len: u64, write: bool) -> Result<(), i64> {
    let end = ptr.checked_add(len).ok_or(EFAULT)?;
    if end > USER_END {
        return Err(EFAULT);
    }
    let root = sched::current_root();
    let mut page = crate::mm::align_down(ptr, crate::mm::PAGE_SIZE);
    let need = if write { Flags::USER.union(Flags::WRITABLE) } else { Flags::USER };
    while page < end {
        match paging::translate_in(root, page) {
            Some((_, flags)) if flags.contains(need) => {}
            _ => return Err(EFAULT),
        }
        page += crate::mm::PAGE_SIZE;
    }
    Ok(())
}

/// Copies `bytes` to user memory at `ptr`.
pub(crate) fn copy_to_user(ptr: u64, bytes: &[u8]) -> Result<(), i64> {
    // Interrupts disabled: see `copy_from_user`.
    crate::arch::context::without_interrupts(|| {
        check_user(ptr, bytes.len() as u64, true)?;
        // SAFETY: the range is mapped, user-accessible and writable in the
        // active address space, and stays so until the copy is done.
        crate::arch::cpu::user_access(|| unsafe {
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr as *mut u8, bytes.len())
        });
        Ok(())
    })
}

/// Layout of a message in user memory (64 bytes).
const NO_CAP: u64 = u64::MAX;
const USER_MESSAGE_SIZE: u64 = 8 * (2 + MESSAGE_WORDS as u64);

fn words(bytes: &[u8]) -> impl Iterator<Item = u64> + '_ {
    bytes.chunks_exact(8).map(|c| u64::from_le_bytes(c.try_into().unwrap()))
}

/// Reads a message from user memory, resolving a transferred capability.
fn read_message(ptr: u64) -> Result<Message, i64> {
    let bytes = copy_from_user(ptr, USER_MESSAGE_SIZE)?;
    let w: Vec<u64> = words(&bytes).collect();
    let mut data = [0; MESSAGE_WORDS];
    data.copy_from_slice(&w[1..1 + MESSAGE_WORDS]);
    let cap_handle = w[1 + MESSAGE_WORDS];
    let cap = if cap_handle == NO_CAP {
        None
    } else {
        let cap = get_cap(cap_handle)?;
        if !cap.rights.contains(Rights::GRANT) {
            return Err(EPERM);
        }
        Some(cap)
    };
    Ok(Message { label: w[0], data, cap, badge: 0 })
}

/// Writes a message to user memory, installing a transferred capability in
/// the current process.
fn write_message(ptr: u64, msg: Message) -> Result<(), i64> {
    let cap_handle = match msg.cap {
        Some(cap) => install_cap(cap)? as u64,
        None => NO_CAP,
    };
    let mut bytes = Vec::with_capacity(USER_MESSAGE_SIZE as usize);
    bytes.extend_from_slice(&msg.label.to_le_bytes());
    for w in msg.data {
        bytes.extend_from_slice(&w.to_le_bytes());
    }
    bytes.extend_from_slice(&cap_handle.to_le_bytes());
    copy_to_user(ptr, &bytes)
}

fn get_cap(handle: u64) -> Result<Capability, i64> {
    let process = sched::current_process().ok_or(EPERM)?;
    let handle = Handle::try_from(handle).map_err(|_| EBADF)?;
    process.caps.lock().get(handle).cloned().ok_or(EBADF)
}

fn install_cap(cap: Capability) -> Result<Handle, i64> {
    let process = sched::current_process().ok_or(EPERM)?;
    process.caps.lock().insert(cap).ok_or(ENOMEM)
}

/// Returns the endpoint behind `handle` and the badge of the capability.
fn endpoint(handle: u64, need: Rights) -> Result<(Arc<Endpoint>, u64), i64> {
    let cap = get_cap(handle)?;
    if !cap.rights.contains(need) {
        return Err(EPERM);
    }
    match cap.object {
        Object::Endpoint(ep, badge) => Ok((ep, badge)),
        _ => Err(EBADF),
    }
}

fn notification(handle: u64, need: Rights) -> Result<Arc<Notification>, i64> {
    let cap = get_cap(handle)?;
    if !cap.rights.contains(need) {
        return Err(EPERM);
    }
    match cap.object {
        Object::Notification(n) => Ok(n),
        _ => Err(EBADF),
    }
}

/// Removes the `mem_map` mapping that starts at `virt` from `process`.
fn unmap(process: &crate::proc::Process, virt: u64) -> Result<(), i64> {
    let mapping = {
        let mut mappings = process.mappings.lock();
        let i = mappings.iter().position(|m| m.virt == virt).ok_or(EINVAL)?;
        let m = mappings.swap_remove(i);
        let mut at = m.virt;
        while at < m.virt + m.object.size() {
            paging::unmap_in(process.root, at);
            at += crate::mm::PAGE_SIZE;
        }
        crate::smp::flush_others();
        m
    };
    // Outside the lock: may free the object's frames.
    drop(mapping);
    Ok(())
}

/// Entry point from `syscall32_entry`: a `syscall` instruction in 32-bit
/// code, which FoddiOS does not serve. Ends the process (interrupts are
/// disabled on entry, as for `dispatch`).
pub extern "C" fn compat_syscall() -> ! {
    {
        // In a block: `sched::exit` never returns.
        let pid = crate::sched::current_pid().unwrap_or(0);
        let name = crate::sched::current_name();
        crate::kprintln!("[kernel] process {pid} ({name}) killed: system call from 32-bit code");
    }
    crate::proc::record_exit(crate::proc::KILLED);
    crate::sched::kill_process_threads();
    crate::sched::exit();
}

/// Entry point from `syscall_entry` (interrupts disabled on entry).
pub extern "C" fn dispatch(frame: &mut SyscallFrame) {
    crate::stats::bump(&crate::stats::SYSCALLS);
    interrupts::enable();
    let result = match handle(frame.rax, frame.rdi, frame.rsi, frame.rdx) {
        Ok(v) => v,
        Err(e) => e,
    };
    frame.rax = result as u64;
    // A thread whose process ended while it was in the kernel (another
    // thread exited or faulted, or `proc_kill`) stops here, with nothing
    // of the system call left on its kernel stack.
    if sched::current_killed() {
        end_killed_process();
    }
}

/// Ends the running thread of a process that is ending. After `proc_kill`
/// the first thread to get here records the exit.
pub fn end_killed_process() -> ! {
    if crate::proc::record_exit(crate::proc::KILLED) {
        // In a block: `sched::exit` never returns, so anything still
        // alive after it would never be freed.
        let pid = sched::current_pid().unwrap_or(0);
        let name = sched::current_name();
        crate::serial_println!("[kernel] process {pid} ({name}) ended on request");
    }
    sched::exit();
}

/// The `sys_info` record: 18 little-endian words (see `docs/abi/syscalls.md`).
fn sys_info() -> [u8; SYS_INFO_SIZE] {
    use crate::arch::cpu;
    use crate::mm::{PAGE_SIZE, frame, heap};
    let (idle, _, _) = sched::cpu_times();
    // Processes that still have a thread (one entry per thread here).
    let mut pids: Vec<u64> = sched::process_states().iter().map(|(pid, _, _)| *pid).collect();
    pids.sort_unstable();
    pids.dedup();
    let words: [u64; 10] = [
        frame::usable_count() as u64 * PAGE_SIZE,
        frame::free_count() as u64 * PAGE_SIZE,
        heap::mapped_bytes(),
        crate::cpu_count() as u64,
        crate::smp::scheduling_cpus().max(1) as u64,
        cpu::tsc_to_us(cpu::tsc_since_boot()),
        cpu::tsc_to_us(idle),
        cpu::tsc_hz(),
        pids.len() as u64,
        sched::thread_count() as u64,
    ];
    let mut out = [0u8; SYS_INFO_SIZE];
    for (i, w) in words.iter().enumerate() {
        out[i * 8..i * 8 + 8].copy_from_slice(&w.to_le_bytes());
    }
    out[80..92].copy_from_slice(&cpu::vendor());
    out[96..144].copy_from_slice(&cpu::brand());
    out
}

/// Flag of a `sys_perf` record given without system control: APERF and
/// MPERF are left out, temperatures are whole degrees and times whole
/// milliseconds (SEC7).
const PERF_COARSE: u64 = 1 << 5;

/// The `sys_perf` record (see `docs/abi/syscalls.md`): event counters,
/// processor sensors and per-processor times. `full` is false for a caller
/// without system control: fine-grained frequency counters, temperatures
/// and times are known side channels, so it gets coarse values (SEC7).
fn sys_perf(full: bool) -> [u8; SYS_PERF_SIZE] {
    use crate::arch::{cpu, sensors};
    let s = crate::arch::context::without_interrupts(sensors::read);
    let (idle, kernel, _) = sched::cpu_times();
    let flags = (s.core_mc != 0) as u64
        | ((s.package_mc != 0) as u64) << 1
        | (s.has_perf as u64) << 2
        | (s.throttling as u64) << 3
        | (cpu::in_virtual_machine() as u64) << 4;
    let mut words = [0u64; SYS_PERF_SIZE / 8];
    words[..14].copy_from_slice(&[
        (SYS_PERF_SIZE / 8) as u64,
        flags,
        crate::stats::get(&crate::stats::SWITCHES),
        crate::stats::get(&crate::stats::INTERRUPTS),
        crate::stats::get(&crate::stats::SYSCALLS),
        s.core_mc,
        s.package_mc,
        s.critical_mc,
        s.aperf,
        s.mperf,
        s.base_mhz,
        s.max_mhz,
        cpu::tsc_to_us(cpu::tsc_since_boot()),
        0,
    ]);
    // Each processor that runs threads, with its own idle and kernel time;
    // without them, the one processor's.
    let cpus = (crate::smp::scheduling_cpus() as usize).clamp(1, PERF_CPUS);
    if cpus == 1 {
        words[14] = cpu::tsc_to_us(idle);
        words[15] = cpu::tsc_to_us(kernel);
    } else {
        for c in 0..cpus {
            let (idle, kernel) = sched::cpu_times_of(c);
            words[14 + 2 * c] = cpu::tsc_to_us(idle);
            words[15 + 2 * c] = cpu::tsc_to_us(kernel);
        }
    }
    words[13] = cpus as u64;
    if !full {
        words[1] = (flags & !(1 << 2)) | PERF_COARSE;
        // APERF and MPERF: nothing; temperatures: whole degrees.
        words[8] = 0;
        words[9] = 0;
        for w in &mut words[5..8] {
            *w -= *w % 1000;
        }
        // Time since boot and per-processor times: whole milliseconds.
        words[12] -= words[12] % 1000;
        for w in &mut words[14..] {
            *w -= *w % 1000;
        }
    }
    let mut out = [0u8; SYS_PERF_SIZE];
    for (i, w) in words.iter().enumerate() {
        out[i * 8..i * 8 + 8].copy_from_slice(&w.to_le_bytes());
    }
    out
}

/// `proc_list`: writes one 64-byte entry per process to user memory at
/// `ptr` (at most `max`): pid, state (byte 0) and priority (byte 1), CPU
/// time in microseconds, memory in bytes, name (32 bytes, zero padded).
/// Returns the number of processes written.
fn proc_list(ptr: u64, max: u64) -> Result<i64, i64> {
    use crate::arch::cpu;
    let max = max.min(MAX_PROC_LIST) as usize;
    let me = sched::current_pid();
    let (_, _, running) = sched::cpu_times();
    let states = sched::process_states();
    let mut bytes = Vec::new();
    let mut count = 0i64;
    for p in crate::proc::all().iter() {
        if count as usize >= max {
            break;
        }
        // A process without a thread has ended and only waits to be freed.
        let Some((_, state, priority)) = states.iter().find(|(pid, _, _)| *pid == p.pid) else {
            continue;
        };
        let state: u64 = match state {
            sched::State::Running => 0,
            sched::State::Ready => 1,
            sched::State::Blocked => 2,
            sched::State::Sleeping { .. } => 3,
            sched::State::Dead => 4,
        };
        let priority = *priority as u64;
        let mut cpu_tsc = p.cpu_tsc.load(core::sync::atomic::Ordering::Relaxed);
        if me == Some(p.pid) {
            // The caller's current time slice is not accounted yet.
            cpu_tsc += running;
        }
        let mut entry = [0u8; PROC_ENTRY_SIZE];
        entry[0..8].copy_from_slice(&p.pid.to_le_bytes());
        entry[8..16].copy_from_slice(&(state | priority << 8).to_le_bytes());
        entry[16..24].copy_from_slice(&cpu::tsc_to_us(cpu_tsc).to_le_bytes());
        entry[24..32].copy_from_slice(&p.memory_bytes().to_le_bytes());
        let name = p.name.as_bytes();
        let n = name.len().min(32);
        entry[32..32 + n].copy_from_slice(&name[..n]);
        bytes.extend_from_slice(&entry);
        count += 1;
    }
    copy_to_user(ptr, &bytes)?;
    Ok(count)
}

/// Checks an I/O port capability. `arg` holds the port in bits 0-15 and the
/// access width in bytes (1, 2 or 4; 0 means 1) in bits 16-23. The whole
/// access must lie inside the capability's range.
fn io_port(handle: u64, arg: u64, need: Rights) -> Result<(u16, u8), i64> {
    let cap = get_cap(handle)?;
    let Object::IoPorts { base, count } = cap.object else { return Err(EBADF) };
    if !cap.rights.contains(need) {
        return Err(EPERM);
    }
    let port = arg & 0xffff;
    let width = match (arg >> 16) & 0xff {
        0 | 1 => 1,
        2 => 2,
        4 => 4,
        _ => return Err(EINVAL),
    };
    if port < base as u64 || port + width > base as u64 + count as u64 {
        return Err(EPERM);
    }
    Ok((port as u16, width as u8))
}

/// An interrupt a driver may bind: an I/O APIC line or an MSI vector.
enum IrqSource {
    Line(u32),
    Msi(u8),
}

fn irq_source(handle: u64) -> Result<IrqSource, i64> {
    match get_cap(handle)?.object {
        Object::Irq(gsi) => Ok(IrqSource::Line(gsi)),
        Object::Msi(v) => Ok(IrqSource::Msi(v)),
        _ => Err(EBADF),
    }
}

/// True if `[phys, phys + size)` overlaps RAM or memory the kernel uses.
fn overlaps_ram(phys: u64, size: u64) -> bool {
    use crate::boot::MemoryKind;
    let Some(map) = crate::boot::MEMORY_MAP.response() else { return true };
    map.entries().any(|e| {
        let ram = matches!(
            e.kind,
            MemoryKind::Usable
                | MemoryKind::BootloaderReclaimable
                | MemoryKind::ExecutableAndModules
                | MemoryKind::AcpiReclaimable
                | MemoryKind::AcpiNvs
        );
        ram && phys < e.base + e.length && e.base < phys + size
    })
}

/// Largest buffer accepted by `log_read`.
const MAX_LOG_READ: u64 = 16 * 1024;

/// `log_read`: copies kernel log bytes into the user buffer at `buf`
/// (`len` bytes, at least 16). The first 8 bytes hold the position to read
/// from on entry and the position of the first byte returned on exit; the
/// bytes follow. Returns how many bytes were copied (ADR-0032).
fn log_read(buf: u64, len: u64) -> Result<i64, i64> {
    if !(16..=MAX_LOG_READ).contains(&len) {
        return Err(EINVAL);
    }
    let head = copy_from_user(buf, 8)?;
    let from = u64::from_le_bytes(head[..8].try_into().unwrap());
    let mut out = alloc::vec![0u8; len as usize];
    let (start, n) = crate::serial::SERIAL.lock().read_log(from, &mut out[8..]);
    out[..8].copy_from_slice(&start.to_le_bytes());
    copy_to_user(buf, &out[..8 + n])?;
    Ok(n as i64)
}

fn root_cap(handle: u64, want: fn(&Object) -> bool) -> Result<(), i64> {
    if want(&get_cap(handle)?.object) { Ok(()) } else { Err(EPERM) }
}

fn process_status(handle: u64) -> Result<Arc<crate::proc::ProcessStatus>, i64> {
    match get_cap(handle)?.object {
        Object::Process(p) => Ok(p),
        _ => Err(EBADF),
    }
}

/// `proc_terminate`: ends the process behind a process capability with
/// exit code `code` (needs `WRITE` on it). The code is recorded and the
/// watcher notified at once; the threads end as with `proc_kill`.
fn proc_terminate(handle: u64, code: u64) -> Result<i64, i64> {
    let cap = get_cap(handle)?;
    let Object::Process(status) = cap.object else { return Err(EBADF) };
    if !cap.rights.contains(Rights::WRITE) {
        return Err(EPERM);
    }
    if sched::current_pid() == Some(status.pid) {
        return Err(EINVAL);
    }
    if status.ended(code as i32 as i64) {
        crate::proc::kill(status.pid);
        let by = sched::current_pid().unwrap_or(0);
        crate::serial_println!(
            "[kernel] process {} ended by process {by} with code {}",
            status.pid,
            code as i32
        );
    }
    Ok(0)
}

/// `proc_spawn`: starts a program from the initrd. The request in user
/// memory is 8 words: name pointer, name length, pointer to an array of
/// capability entries, entry count, 4 start arguments. Each entry is a
/// handle in the low 32 bits and a rights mask in the high 32 bits (0 keeps
/// all rights); every capability passed must carry GRANT.
fn proc_spawn(request: u64) -> Result<i64, i64> {
    let req: Vec<u64> = words(&copy_from_user(request, 64)?).collect();
    let (name, caps) = spawn_request(&req)?;
    let image = crate::initrd::find(&name).ok_or(EINVAL)?;
    spawn_from(&name, image, caps, &req)
}

/// `proc_spawn_image`: starts a program whose ELF image is in a memory
/// object (an app installed outside the initrd, ADR-0052). The request is
/// `proc_spawn`'s 8 words, then the memory object's handle (READ) and the
/// image's length in bytes. The name is the new process's name. The caller
/// grants every capability, so this gives no more power than running its
/// own code.
fn proc_spawn_image(request: u64) -> Result<i64, i64> {
    let req: Vec<u64> = words(&copy_from_user(request, 80)?).collect();
    let (name, caps) = spawn_request(&req)?;
    let cap = get_cap(req[8])?;
    let Object::Memory(obj) = cap.object else { return Err(EBADF) };
    if !cap.rights.contains(Rights::READ) {
        return Err(EPERM);
    }
    let image = obj.read_all(req[9]).ok_or(EINVAL)?;
    spawn_from(&name, &image, caps, &req)
}

fn spawn_from(name: &str, image: &[u8], caps: Vec<Capability>, req: &[u64]) -> Result<i64, i64> {
    let args = [req[4], req[5], req[6], req[7]];
    let (_, _, status) =
        crate::proc::spawn_with_status(name, image, caps, args).map_err(|_| ENOMEM)?;
    install_cap(Capability::new(Object::Process(status), Rights::ALL)).map(|h| h as i64)
}

/// The name and the capabilities of a spawn request.
fn spawn_request(req: &[u64]) -> Result<(alloc::string::String, Vec<Capability>), i64> {
    let (name_ptr, name_len, caps_ptr, caps_len) = (req[0], req[1], req[2], req[3]);
    if name_len == 0 || name_len > 64 || caps_len > 32 {
        return Err(EINVAL);
    }
    let name_bytes = copy_from_user(name_ptr, name_len)?;
    let name = core::str::from_utf8(&name_bytes).map_err(|_| EINVAL)?;
    let mut caps = Vec::new();
    for entry in words(&copy_from_user(caps_ptr, caps_len * 8)?) {
        let cap = get_cap(entry & 0xffff_ffff)?;
        if !cap.rights.contains(Rights::GRANT) {
            return Err(EPERM);
        }
        let mask = (entry >> 32) as u32;
        let rights = if mask == 0 { cap.rights } else { cap.rights.intersect(Rights(mask)) };
        caps.push(Capability::new(cap.object, rights));
    }
    Ok((alloc::string::String::from(name), caps))
}

fn vm_cap(handle: u64) -> Result<Arc<crate::hv::Vm>, i64> {
    match get_cap(handle)?.object {
        Object::Vm(vm) => Ok(vm),
        _ => Err(EBADF),
    }
}

fn vcpu_cap(handle: u64) -> Result<Arc<crate::hv::Vcpu>, i64> {
    match get_cap(handle)?.object {
        Object::Vcpu(v) => Ok(v),
        _ => Err(EBADF),
    }
}

/// Virtualization system calls (64-69, ADR-0015).
fn hv_call(number: u64, a0: u64, a1: u64, a2: u64) -> Result<i64, i64> {
    use crate::hv;
    // VT-x and AMD-V are set up on the bootstrap processor only, and a
    // virtual processor's state lives in the processor that runs it: the
    // threads that drive virtual machines stay there (ADR-0141). A process
    // that is allowed to make a machine, or runs one, keeps all its threads
    // there, and while it exists the other processors run only their idle
    // threads and threads pinned to them: guests under emulated AMD-V
    // sometimes failed when other processors ran threads (cause unknown,
    // ADR-0141, open problems).
    crate::sched::pin_current(0);
    match number {
        HV_INFO => Ok(hv::info() as i64),
        VM_CREATE => {
            root_cap(a0, |o| matches!(o, Object::Hypervisor))?;
            if !hv::usable() {
                return Err(ENODEV);
            }
            crate::sched::pin_process_to_first();
            let vm = hv::Vm::new().ok_or(ENOMEM)?;
            install_cap(Capability::new(Object::Vm(Arc::new(vm)), Rights::ALL)).map(|h| h as i64)
        }
        VM_MAP => {
            let vm = vm_cap(a0)?;
            let cap = get_cap(a1)?;
            let Object::Memory(obj) = cap.object else { return Err(EBADF) };
            let flags = a2 & (crate::mm::PAGE_SIZE - 1);
            if flags & !hv::MAP_READ_ONLY != 0 {
                return Err(EINVAL);
            }
            let need = if flags & hv::MAP_READ_ONLY != 0 {
                Rights::READ
            } else {
                Rights::READ.union(Rights::WRITE)
            };
            if !cap.rights.contains(need) {
                return Err(EPERM);
            }
            if vm.map(obj, a2 & !(crate::mm::PAGE_SIZE - 1), flags) { Ok(0) } else { Err(EINVAL) }
        }
        VCPU_CREATE => {
            let vm = vm_cap(a0)?;
            let vcpu = hv::Vcpu::new(vm).ok_or(ENOMEM)?;
            install_cap(Capability::new(Object::Vcpu(Arc::new(vcpu)), Rights::ALL))
                .map(|h| h as i64)
        }
        VCPU_RUN => {
            let vcpu = vcpu_cap(a0)?;
            crate::sched::pin_process_to_first();
            let stop = if a2 == u64::MAX { None } else { Some(notification(a2, Rights::RECV)?) };
            let bytes = copy_from_user(a1, (hv::RUN_WORDS * 8) as u64)?;
            let mut regs = [0u64; hv::RUN_WORDS];
            for (r, w) in regs.iter_mut().zip(words(&bytes)) {
                *r = w;
            }
            vcpu.run(&mut regs, stop.as_deref()).map_err(|_| EBUSY)?;
            let out: Vec<u8> = regs.iter().flat_map(|w| w.to_le_bytes()).collect();
            copy_to_user(a1, &out)?;
            Ok(0)
        }
        VCPU_STATE => {
            let vcpu = vcpu_cap(a0)?;
            let len = (hv::state::WORDS * 8) as u64;
            match a2 {
                0 => {
                    let s = vcpu.get_state().ok_or(EBUSY)?;
                    let out: Vec<u8> = s.iter().flat_map(|w| w.to_le_bytes()).collect();
                    copy_to_user(a1, &out)?;
                    Ok(0)
                }
                1 => {
                    let mut s = [0u64; hv::state::WORDS];
                    for (r, w) in s.iter_mut().zip(words(&copy_from_user(a1, len)?)) {
                        *r = w;
                    }
                    if vcpu.set_state(&s) { Ok(0) } else { Err(EINVAL) }
                }
                _ => Err(EINVAL),
            }
        }
        _ => Err(ENOSYS),
    }
}

fn handle(number: u64, a0: u64, a1: u64, a2: u64) -> Result<i64, i64> {
    match number {
        SYS_INFO => {
            let info = sys_info();
            let n = (a1 as usize).min(info.len());
            copy_to_user(a0, &info[..n])?;
            Ok(info.len() as i64)
        }
        SYS_PERF => {
            // A system control capability in `a2` gives the full record;
            // anything else (no handle, another object) the coarse one.
            let full = root_cap(a2, |o| matches!(o, Object::System)).is_ok();
            let perf = sys_perf(full);
            let n = (a1 as usize).min(perf.len());
            copy_to_user(a0, &perf[..n])?;
            Ok(perf.len() as i64)
        }
        PROC_LIST => {
            root_cap(a0, |o| matches!(o, Object::System))?;
            proc_list(a1, a2)
        }
        PROC_KILL => {
            root_cap(a0, |o| matches!(o, Object::System))?;
            // Never init: nothing could restart the system services after it.
            if a1 <= 1 {
                return Err(EPERM);
            }
            if crate::proc::kill(a1) { Ok(0) } else { Err(ESRCH) }
        }
        PROC_PRIORITY => {
            root_cap(a0, |o| matches!(o, Object::System))?;
            let priority = match a2 {
                1 => sched::Priority::Low,
                2 => sched::Priority::Normal,
                3 => sched::Priority::High,
                _ => return Err(EINVAL),
            };
            if sched::set_process_priority(a1, priority) { Ok(0) } else { Err(ESRCH) }
        }
        TIME_SET => {
            root_cap(a0, |o| matches!(o, Object::System))?;
            if !(TIME_MIN_MS..TIME_MAX_MS).contains(&a1) {
                return Err(EINVAL);
            }
            crate::rtc::set(a1, interrupts::ticks() * 1000 / interrupts::TICK_HZ as u64);
            Ok(0)
        }
        TIME_ZONE => Ok(crate::rtc::zone() as i64),
        TIME_ZONE_SET => {
            root_cap(a0, |o| matches!(o, Object::System))?;
            if a1 > u16::MAX as u64 {
                return Err(EINVAL);
            }
            crate::rtc::set_zone(a1);
            Ok(0)
        }
        POWER => {
            root_cap(a0, |o| matches!(o, Object::System))?;
            match a1 {
                0 => {
                    crate::power::power_off();
                    // Still here: the machine cannot turn itself off.
                    interrupts::enable();
                    Err(ENOSYS)
                }
                1 => crate::power::reboot(),
                _ => Err(EINVAL),
            }
        }
        POWER_BUTTON => {
            root_cap(a0, |o| matches!(o, Object::System))?;
            let n = notification(a1, Rights::SEND)?;
            Ok(crate::power::bind_button(n, a2) as i64)
        }
        FIRMWARE_GET => {
            root_cap(a0, |o| matches!(o, Object::System))?;
            let value = crate::efi::get(a1)?;
            let mut out = Vec::with_capacity(8 + value.len());
            out.extend_from_slice(&(value.len() as u64).to_le_bytes());
            out.extend_from_slice(&value);
            copy_to_user(a2, &out)?;
            Ok(value.len() as i64)
        }
        FIRMWARE_SET => {
            root_cap(a0, |o| matches!(o, Object::System))?;
            let len = words(&copy_from_user(a2, 8)?).next().ok_or(EINVAL)?;
            if len > crate::efi::MAX_VALUE as u64 {
                return Err(EINVAL);
            }
            let value = copy_from_user(a2.checked_add(8).ok_or(EFAULT)?, len)?;
            crate::efi::set(a1, &value).map(|()| 0)
        }
        LOG_READ => {
            root_cap(a0, |o| matches!(o, Object::System))?;
            log_read(a1, a2)
        }
        HV_INFO..=VCPU_STATE => hv_call(number, a0, a1, a2),
        PROC_SPAWN => proc_spawn(a0),
        PROC_SPAWN_IMAGE => proc_spawn_image(a0),
        PROC_WATCH => {
            let status = process_status(a0)?;
            status.watch(notification(a1, Rights::SEND)?, a2);
            Ok(0)
        }
        PROC_STATUS => process_status(a0)?.exit_code().ok_or(EAGAIN),
        PROC_PID => Ok(process_status(a0)?.pid as i64),
        PROC_TERMINATE => proc_terminate(a0, a1),
        IRQ_BIND => {
            let source = irq_source(a0)?;
            let n = notification(a1, Rights::SEND)?;
            let ok = match source {
                IrqSource::Line(gsi) => crate::irq::bind(gsi, n, a2),
                IrqSource::Msi(v) => crate::irq::bind_msi(v, n, a2),
            };
            if ok { Ok(0) } else { Err(EINVAL) }
        }
        IRQ_ACK => {
            if let IrqSource::Line(gsi) = irq_source(a0)? {
                crate::irq::ack(gsi);
            }
            Ok(0)
        }
        MSI_ALLOC => {
            root_cap(a0, |o| matches!(o, Object::IrqControl))?;
            let vector = crate::irq::alloc_msi().ok_or(ENOMEM)?;
            install_cap(Capability::new(Object::Msi(vector), Rights::ALL)).map(|h| h as i64)
        }
        IRQ_LINE => {
            // A PCI device's legacy INTx line, by the ISA IRQ number the
            // firmware wrote in its Interrupt Line register.
            root_cap(a0, |o| matches!(o, Object::IrqControl))?;
            let gsi = crate::irq::claim_pci_line(a1).ok_or(EBUSY)?;
            install_cap(Capability::new(Object::Irq(gsi), Rights::ALL)).map(|h| h as i64)
        }
        MSI_INFO => {
            // What a device must write to raise this interrupt: the vector
            // (MSI data) and the target Local APIC id (MSI address bits 12-19).
            let IrqSource::Msi(v) = irq_source(a0)? else { return Err(EBADF) };
            Ok(((crate::arch::apic::id() as i64) << 32) | v as i64)
        }
        MEM_DEVICE => {
            root_cap(a0, |o| matches!(o, Object::DeviceMemory))?;
            let (phys, size) = (a1, a2);
            if size == 0 || size > MAX_DEVICE_MEMORY || phys.checked_add(size).is_none() {
                return Err(EINVAL);
            }
            if overlaps_ram(phys, size) {
                return Err(EPERM);
            }
            let obj = MemoryObject::device(phys, size);
            install_cap(Capability::new(Object::Memory(Arc::new(obj)), Rights::ALL))
                .map(|h| h as i64)
        }
        NOTIFY_TIMER => {
            let n = notification(a0, Rights::SEND)?;
            if a2 > 3_600_000 {
                return Err(EINVAL);
            }
            if crate::timer::set(n, a1, a2) { Ok(0) } else { Err(ENOMEM) }
        }
        NOTIFY_BIND => {
            let (ep, _) = endpoint(a0, Rights::RECV)?;
            let n = notification(a1, Rights::RECV)?;
            ep.bind_notification(n);
            Ok(0)
        }
        PORT_IN => {
            use crate::arch::port::{inb, inl, inw};
            let (port, width) = io_port(a0, a1, Rights::READ)?;
            // SAFETY: the process holds a capability for these ports.
            Ok(unsafe {
                match width {
                    1 => inb(port) as i64,
                    2 => inw(port) as i64,
                    _ => inl(port) as i64,
                }
            })
        }
        PORT_OUT => {
            use crate::arch::port::{outb, outl, outw};
            let (port, width) = io_port(a0, a1, Rights::WRITE)?;
            // SAFETY: the process holds a capability for these ports.
            unsafe {
                match width {
                    1 => outb(port, a2 as u8),
                    2 => outw(port, a2 as u16),
                    _ => outl(port, a2 as u32),
                }
            }
            Ok(0)
        }
        CAP_CLOSE => {
            let process = sched::current_process().ok_or(EPERM)?;
            let handle = Handle::try_from(a0).map_err(|_| EBADF)?;
            let removed = process.caps.lock().remove(handle);
            removed.map(|_| 0).ok_or(EBADF)
        }
        CAP_DUP => {
            let cap = get_cap(a0)?;
            if !cap.rights.contains(Rights::GRANT) {
                return Err(EPERM);
            }
            let rights = cap.rights.intersect(Rights(a1 as u32));
            install_cap(Capability::new(cap.object, rights)).map(|h| h as i64)
        }
        CAP_MINT => {
            // Copy an unbadged endpoint capability with a badge.
            let cap = get_cap(a0)?;
            if !cap.rights.contains(Rights::GRANT) {
                return Err(EPERM);
            }
            let Object::Endpoint(ep, 0) = cap.object else {
                return Err(EINVAL);
            };
            if a2 == 0 {
                return Err(EINVAL);
            }
            let rights = cap.rights.intersect(Rights(a1 as u32));
            install_cap(Capability::new(Object::Endpoint(ep, a2), rights)).map(|h| h as i64)
        }
        PORTS_NARROW => {
            // Copy an I/O port capability restricted to a sub-range.
            let cap = get_cap(a0)?;
            if !cap.rights.contains(Rights::GRANT) {
                return Err(EPERM);
            }
            let Object::IoPorts { base, count } = cap.object else {
                return Err(EBADF);
            };
            let (new_base, new_count) =
                crate::cap::narrow_io_ports(base, count, a1, a2).ok_or(EINVAL)?;
            let object = Object::IoPorts { base: new_base, count: new_count };
            install_cap(Capability::new(object, cap.rights)).map(|h| h as i64)
        }
        ENDPOINT_CREATE => install_cap(Capability::new(
            Object::Endpoint(Arc::new(Endpoint::new()), 0),
            Rights::ALL,
        ))
        .map(|h| h as i64),
        IPC_CALL => {
            let (ep, badge) = endpoint(a0, Rights::SEND)?;
            let mut msg = read_message(a1)?;
            msg.badge = badge;
            check_user(a1, USER_MESSAGE_SIZE, true)?;
            match ep.call(msg) {
                Ok(reply) => write_message(a1, reply).map(|_| 0),
                Err(IpcError::PeerGone | IpcError::Interrupted) => Err(EPIPE),
                Err(IpcError::BadToken) => Err(EINVAL),
            }
        }
        IPC_RECV => {
            let (ep, _) = endpoint(a0, Rights::RECV)?;
            check_user(a1, USER_MESSAGE_SIZE, true)?;
            if a2 != 0 {
                check_user(a2, 8, true)?;
            }
            let (msg, token) = ep.recv().map_err(|_| EPIPE)?;
            let badge = msg.badge;
            write_message(a1, msg)?;
            if a2 != 0 {
                copy_to_user(a2, &badge.to_le_bytes())?;
            }
            Ok(token as i64)
        }
        IPC_REPLY => {
            let msg = read_message(a1)?;
            crate::ipc::reply(a0, msg).map(|_| 0).map_err(|_| EINVAL)
        }
        NOTIFY_CREATE => install_cap(Capability::new(
            Object::Notification(Arc::new(Notification::new())),
            Rights::ALL,
        ))
        .map(|h| h as i64),
        NOTIFY_SIGNAL => {
            notification(a0, Rights::SEND)?.signal(a1);
            Ok(0)
        }
        NOTIFY_WAIT => Ok(notification(a0, Rights::RECV)?.wait() as i64),
        MEM_CREATE => {
            // Flag bit 0: physically contiguous (for device DMA).
            let obj =
                if a1 & 1 != 0 { MemoryObject::new_contiguous(a0) } else { MemoryObject::new(a0) }
                    .ok_or(ENOMEM)?;
            install_cap(Capability::new(Object::Memory(Arc::new(obj)), Rights::ALL))
                .map(|h| h as i64)
        }
        MEM_PHYS => {
            let cap = get_cap(a0)?;
            let Object::Memory(obj) = cap.object else {
                return Err(EBADF);
            };
            if !cap.rights.contains(Rights::READ.union(Rights::WRITE)) {
                return Err(EPERM);
            }
            obj.phys_at(a1).map(|p| p as i64).ok_or(EINVAL)
        }
        MEM_REFS => {
            let cap = get_cap(a0)?;
            let Object::Memory(obj) = cap.object else {
                return Err(EBADF);
            };
            // Not counting the reference this call holds.
            Ok(alloc::sync::Arc::strong_count(&obj) as i64 - 1)
        }
        MEM_MAP => {
            let cap = get_cap(a0)?;
            let Object::Memory(obj) = cap.object else {
                return Err(EBADF);
            };
            if !cap.rights.contains(Rights::READ) {
                return Err(EPERM);
            }
            let virt = a1;
            if !virt.is_multiple_of(crate::mm::PAGE_SIZE)
                || virt.checked_add(obj.size()).is_none_or(|e| e > USER_END)
            {
                return Err(EINVAL);
            }
            if a2 & !(MAP_EXECUTE | MAP_READ_ONLY) != 0 {
                return Err(EINVAL);
            }
            let process = sched::current_process().ok_or(EPERM)?;
            // Executable mappings are never writable (W^X): a program that
            // generates code writes it through a second, writable mapping.
            let mut flags = Flags::PRESENT.union(Flags::USER);
            if a2 & MAP_EXECUTE == 0 {
                flags = flags.union(Flags::NO_EXECUTE);
            }
            if cap.rights.contains(Rights::WRITE) && a2 & (MAP_EXECUTE | MAP_READ_ONLY) == 0 {
                flags = flags.union(Flags::WRITABLE);
            }
            // Refuse to overlap existing mappings.
            let mut page = virt;
            while page < virt + obj.size() {
                if paging::translate_in(process.root, page).is_some() {
                    return Err(EEXIST);
                }
                page += crate::mm::PAGE_SIZE;
            }
            obj.map_into(process.root, virt, flags).map_err(|_| ENOMEM)?;
            let size = obj.size();
            process.mappings.lock().push(crate::proc::Mapping {
                virt,
                object: obj,
                may_write: cap.rights.contains(Rights::WRITE),
            });
            Ok(size as i64)
        }
        MEM_UNMAP => {
            let process = sched::current_process().ok_or(EPERM)?;
            unmap(&process, a0)?;
            Ok(0)
        }
        MEM_PROTECT => {
            let (start, size) = (a0, a1);
            let page = crate::mm::PAGE_SIZE;
            if !start.is_multiple_of(page) || !size.is_multiple_of(page) || size == 0 {
                return Err(EINVAL);
            }
            let end = start.checked_add(size).ok_or(EINVAL)?;
            if a2 & !(MAP_EXECUTE | MAP_READ_ONLY | MAP_NO_ACCESS) != 0 {
                return Err(EINVAL);
            }
            let process = sched::current_process().ok_or(EPERM)?;
            let mappings = process.mappings.lock();
            // Only inside one `mem_map` mapping, and never more than the
            // capability it was mapped through allowed.
            let m = mappings
                .iter()
                .find(|m| start >= m.virt && end <= m.virt + m.object.size())
                .ok_or(EINVAL)?;
            let mut flags = Flags::PRESENT;
            if a2 & MAP_NO_ACCESS == 0 {
                flags = flags.union(Flags::USER);
            }
            if a2 & MAP_EXECUTE == 0 {
                flags = flags.union(Flags::NO_EXECUTE);
            }
            if a2 & (MAP_EXECUTE | MAP_READ_ONLY | MAP_NO_ACCESS) == 0 {
                if !m.may_write {
                    return Err(EPERM);
                }
                flags = flags.union(Flags::WRITABLE);
            }
            let mut at = start;
            while at < end {
                paging::protect_in(process.root, at, flags);
                at += page;
            }
            crate::smp::flush_others();
            Ok(0)
        }
        THREAD_CREATE => {
            if a0 >= USER_END || a1 >= USER_END {
                return Err(EINVAL);
            }
            let process = sched::current_process().ok_or(EPERM)?;
            if sched::process_thread_count() >= MAX_THREADS {
                return Err(EAGAIN);
            }
            let tid = sched::spawn_user(
                process,
                a0,
                a1,
                [a2, 0, 0, 0],
                sched::Priority::Normal,
                sched::current_fault_handler(),
            )
            .ok_or(ENOMEM)?;
            Ok(tid as i64)
        }
        THREAD_EXIT => {
            if a0 != 0
                && let Some(process) = sched::current_process()
            {
                // Usually the thread's own stack: nothing in user mode
                // runs on it any more.
                let _ = unmap(&process, a0);
            }
            if sched::process_thread_count() <= 1 {
                let pid = sched::current_pid().unwrap_or(0);
                let name = sched::current_name();
                crate::serial_println!("[kernel] process {pid} ({name}) exited with code 0");
                crate::proc::record_exit(0);
            }
            sched::exit();
        }
        FUTEX_WAIT => {
            if !a0.is_multiple_of(4) {
                return Err(EINVAL);
            }
            let pid = sched::current_pid().ok_or(EPERM)?;
            let timeout = (a2 != u64::MAX).then_some(a2.min(24 * 3600 * 1000));
            let read = || {
                check_user(a0, 4, false).ok()?;
                // SAFETY: the word is mapped and user-readable, and
                // interrupts are disabled (see `futex::wait`).
                Some(crate::arch::cpu::user_access(|| unsafe {
                    (a0 as *const u32).read_volatile()
                }))
            };
            match crate::futex::wait(pid, a0, a1 as u32, timeout, read) {
                None => Err(EFAULT),
                Some(crate::futex::WaitResult::Woken) => Ok(0),
                Some(crate::futex::WaitResult::Changed) => Err(EAGAIN),
                Some(crate::futex::WaitResult::TimedOut) => Err(ETIMEDOUT),
            }
        }
        FUTEX_WAKE => {
            let pid = sched::current_pid().ok_or(EPERM)?;
            Ok(crate::futex::wake(pid, a0, a1) as i64)
        }
        DEBUG_WRITE => {
            if a1 > MAX_DEBUG_WRITE {
                return Err(EINVAL);
            }
            let bytes = copy_from_user(a0, a1)?;
            crate::kprint!("{}", alloc::string::String::from_utf8_lossy(&bytes));
            Ok(a1 as i64)
        }
        EXIT => {
            let pid = sched::current_pid().unwrap_or(0);
            {
                // In a block: `sched::exit` never returns, so anything
                // still alive here would never be freed.
                let name = sched::current_name();
                crate::serial_println!(
                    "[kernel] process {pid} ({name}) exited with code {}",
                    a0 as i32
                );
            }
            crate::proc::record_exit(a0 as i32 as i64);
            sched::kill_process_threads();
            sched::exit();
        }
        YIELD => {
            sched::yield_now();
            Ok(0)
        }
        SLEEP_MS => {
            sched::sleep_ms(a0.min(24 * 3600 * 1000));
            Ok(0)
        }
        SET_GS_BASE => {
            // Only user addresses: they are canonical, so `wrmsr` cannot fault.
            if a0 >= USER_END {
                return Err(EINVAL);
            }
            sched::set_current_gs_base(a0);
            Ok(0)
        }
        SET_FS_BASE => {
            // As for GS: only user addresses, so `wrmsr` cannot fault.
            if a0 >= USER_END {
                return Err(EINVAL);
            }
            sched::set_current_fs_base(a0);
            Ok(0)
        }
        SET_FAULT_HANDLER => {
            if a0 >= USER_END {
                return Err(EINVAL);
            }
            sched::set_current_fault_handler(a0);
            Ok(0)
        }
        GETPID => Ok(sched::current_pid().unwrap_or(0) as i64),
        UPTIME_MS => Ok((interrupts::ticks() * 1000 / interrupts::TICK_HZ as u64) as i64),
        TIME_NOW => {
            Ok(crate::rtc::now_ms(interrupts::ticks() * 1000 / interrupts::TICK_HZ as u64) as i64)
        }
        RANDOM => {
            if a1 as usize > crate::random::MAX_REQUEST {
                return Err(EINVAL);
            }
            let mut buf = [0u8; crate::random::MAX_REQUEST];
            let out = &mut buf[..a1 as usize];
            crate::random::fill(out);
            let result = copy_to_user(a0, out);
            foddi_crypto::wipe(&mut buf);
            result.map(|_| a1 as i64)
        }
        _ => Err(ENOSYS),
    }
}
