//! Checks the system information and control calls at every boot (like
//! `fs-check` and `net-check`): system facts, releasing memory with
//! `mem_unmap`, the process list with CPU time and memory, and ending
//! processes that compute or wait.
//!
//! Capabilities: 0 = system control.

#![no_std]
#![no_main]

use libfoddi::ipc;
use libfoddi::println;
use libfoddi::process;
use libfoddi::syscall;
use libfoddi::system::{self, Process, State};

libfoddi::entry!(main);

const CONTROL: ipc::Handle = 0;
const SCRATCH: u64 = 0x6000_0000;

fn fail(what: &str) -> i32 {
    println!("sys-check: FAILED: {what}");
    1
}

fn find(pid: u64) -> Option<Process> {
    let mut list = [Process::EMPTY; 128];
    let n = system::processes(CONTROL, &mut list).ok()?;
    list[..n].iter().copied().find(|p| p.pid == pid)
}

/// Starts `spin` (computing or waiting), checks it in the process list,
/// ends it and waits for its exit code.
fn start_and_end(waiting: bool) -> Result<u64, &'static str> {
    let child = process::spawn("spin", &[], [u64::from(waiting), 0, 0, 0])
        .map_err(|_| "cannot start spin")?;
    let pid = process::pid(child);
    syscall::sleep_ms(200);
    let before = find(pid).ok_or("spin is not in the process list")?;
    if before.name() != "spin" || before.memory == 0 {
        return Err("wrong name or memory for spin");
    }
    if waiting && before.state() != State::Waiting {
        return Err("the waiting spin is not shown as waiting");
    }
    let mut cpu_us = 0;
    if !waiting {
        // Its CPU time must grow (other programs compete for the
        // processor during boot, so allow it some time).
        for _ in 0..100 {
            syscall::sleep_ms(50);
            cpu_us = find(pid).ok_or("spin left the process list")?.cpu_us;
            if cpu_us >= before.cpu_us + 20_000 {
                break;
            }
        }
        if cpu_us < before.cpu_us + 20_000 {
            return Err("the CPU time of spin does not grow");
        }
    }
    system::kill(CONTROL, pid).map_err(|_| "proc_kill failed")?;
    for _ in 0..200 {
        if let Some(code) = process::exit_code(child) {
            let _ = ipc::cap_close(child);
            if code != -1 {
                return Err("an ended process must report exit code -1");
            }
            syscall::sleep_ms(50);
            return if find(pid).is_none() {
                Ok(cpu_us)
            } else {
                Err("the ended process is still listed")
            };
        }
        syscall::sleep_ms(10);
    }
    Err("the process did not end")
}

fn main() -> i32 {
    let info = system::info();
    println!(
        "sys-check: {} MiB of RAM, {} MiB free, {} processor(s) detected, {} in use",
        info.total_ram >> 20,
        info.free_ram >> 20,
        info.cpus_detected,
        info.cpus_online
    );
    println!("sys-check: processor '{}' ({})", info.cpu_name(), info.vendor());
    if info.total_ram == 0 || info.free_ram > info.total_ram || info.cpus_detected == 0 {
        return fail("implausible system facts");
    }
    if info.tsc_hz < 1_000_000 || info.uptime_us == 0 || info.idle_us > info.uptime_us {
        return fail("implausible time accounting");
    }

    // The performance record (ADR-0072): counters only grow, one entry
    // for each processor that runs threads (ADR-0141), and each
    // processor's times fit in the time since boot.
    let p1 = system::perf_full(CONTROL);
    syscall::sleep_ms(20);
    let p2 = system::perf_full(CONTROL);
    let online = (info.cpus_online as usize).min(system::PERF_CPUS);
    if p1.cpus != online
        || p2.uptime_us <= p1.uptime_us
        || p2.syscalls <= p1.syscalls
        || p2.switches < p1.switches
        || p2.interrupts <= p1.interrupts
        || (0..p2.cpus).any(|c| p2.idle_us[c] + p2.kernel_us[c] > p2.uptime_us)
    {
        return fail("implausible performance record");
    }
    println!(
        "sys-check: performance record ok ({} switches, {} interrupts, {} system calls, temperature {} thousandths of a degree C)",
        p2.switches,
        p2.interrupts,
        p2.syscalls,
        p2.core_mc.max(p2.package_mc)
    );

    // Without system control the record is coarse (SEC7): no APERF/MPERF,
    // whole degrees, whole milliseconds. A handle that is not system
    // control counts as none.
    for (record, how) in
        [(system::perf(), "without a handle"), (system::perf_full(1 << 20), "with a wrong handle")]
    {
        let whole = |v: u64, unit: u64| v.is_multiple_of(unit);
        if !record.coarse()
            || record.has_frequency()
            || record.aperf != 0
            || record.mperf != 0
            || !whole(record.core_mc, 1000)
            || !whole(record.package_mc, 1000)
            || !whole(record.uptime_us, 1000)
            || !whole(record.idle_us[0], 1000)
            || !whole(record.kernel_us[0], 1000)
        {
            println!("sys-check: performance record {how} is exact");
            return fail("fine-grained counters without system control");
        }
    }
    if p2.coarse() {
        return fail("coarse performance record with system control");
    }
    println!("sys-check: performance record coarse without system control");

    // Memory comes back after mem_unmap: 200 rounds of 1 MiB would use
    // 200 MiB if it did not.
    // Measured on this process's own memory: other programs (dozens of
    // Windows test programs at boot) allocate and free meanwhile, so the
    // free memory of the whole system says little.
    let me = syscall::getpid();
    let Some(mine_before) = find(me).map(|p| p.memory) else {
        return fail("sys-check missing from the process list");
    };
    for round in 0..200u64 {
        let Ok(mem) = ipc::mem_create(1 << 20) else { return fail("mem_create") };
        if ipc::mem_map(mem, SCRATCH) != Ok(1 << 20) {
            return fail("mem_map");
        }
        // SAFETY: 1 MiB was just mapped writable at SCRATCH.
        unsafe {
            (SCRATCH as *mut u64).write_volatile(round);
            ((SCRATCH + (1 << 20) - 8) as *mut u64).write_volatile(round);
        }
        if ipc::mem_unmap(SCRATCH).is_err() || ipc::cap_close(mem).is_err() {
            return fail("mem_unmap");
        }
    }
    if ipc::mem_unmap(SCRATCH).is_ok() {
        return fail("mem_unmap of nothing must fail");
    }
    let Some(mine_after) = find(me).map(|p| p.memory) else {
        return fail("sys-check missing from the process list");
    };
    let lost = mine_after.saturating_sub(mine_before);
    if lost > 16 << 20 {
        return fail("mem_unmap does not give the memory back");
    }
    println!("sys-check: 200 MiB mapped and unmapped, {} KiB lost", lost >> 10);

    let mut list = [Process::EMPTY; 128];
    let Ok(n) = system::processes(CONTROL, &mut list) else { return fail("proc_list") };
    if !list[..n].iter().any(|p| p.pid == 1 && p.name() == "init")
        || !list[..n].iter().any(|p| p.pid == me && p.name() == "sys-check")
    {
        return fail("init or sys-check missing from the process list");
    }
    println!("sys-check: {n} processes listed");
    if system::kill(CONTROL, 1).is_ok() {
        return fail("init must not be ended");
    }
    if system::kill(CONTROL, 1 << 40) != Err(syscall::ESRCH) {
        return fail("ending an unknown process must fail");
    }
    match start_and_end(false) {
        Ok(cpu_us) => {
            println!("sys-check: ended a computing process ({} ms of CPU)", cpu_us / 1000)
        }
        Err(e) => return fail(e),
    }
    match start_and_end(true) {
        Ok(_) => println!("sys-check: ended a waiting process"),
        Err(e) => return fail(e),
    }
    println!("sys-check: done");
    0
}
