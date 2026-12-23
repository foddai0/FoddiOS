//! System information and control: memory and processor facts, the process
//! list, ending processes, priorities, power off and restart.
//!
//! [`info`] is open to every program. The rest needs the system control
//! capability, which init holds and hands to the shell and the Task
//! Manager. Layouts are documented in `docs/abi/syscalls.md`.

use crate::ipc::Handle;
use crate::syscall::*;

/// Facts about the machine and the running system.
#[derive(Clone, Copy)]
pub struct Info {
    pub total_ram: u64,
    pub free_ram: u64,
    pub kernel_heap: u64,
    /// Processors the firmware reports, and how many the kernel uses.
    pub cpus_detected: u64,
    pub cpus_online: u64,
    /// Time since boot and time the processor sat idle, in microseconds.
    pub uptime_us: u64,
    pub idle_us: u64,
    pub tsc_hz: u64,
    pub processes: u64,
    pub threads: u64,
    vendor: [u8; 16],
    brand: [u8; 48],
}

fn text(bytes: &[u8]) -> &str {
    let n = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    core::str::from_utf8(&bytes[..n]).unwrap_or("").trim()
}

impl Info {
    /// The processor vendor ("GenuineIntel", "AuthenticAMD"...).
    pub fn vendor(&self) -> &str {
        text(&self.vendor)
    }

    /// The processor name, or "" if it does not report one.
    pub fn cpu_name(&self) -> &str {
        text(&self.brand)
    }
}

/// Reads the system facts.
pub fn info() -> Info {
    let mut raw = [0u8; 144];
    syscall2(SYS_INFO, raw.as_mut_ptr() as u64, raw.len() as u64);
    let w = |i: usize| u64::from_le_bytes(raw[i * 8..i * 8 + 8].try_into().unwrap());
    let mut vendor = [0u8; 16];
    vendor.copy_from_slice(&raw[80..96]);
    let mut brand = [0u8; 48];
    brand.copy_from_slice(&raw[96..144]);
    Info {
        total_ram: w(0),
        free_ram: w(1),
        kernel_heap: w(2),
        cpus_detected: w(3),
        cpus_online: w(4),
        uptime_us: w(5),
        idle_us: w(6),
        tsc_hz: w(7),
        processes: w(8),
        threads: w(9),
        vendor,
        brand,
    }
}

/// What a process is doing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Running,
    Ready,
    Waiting,
    Sleeping,
    Ending,
}

/// One entry of the process list.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct Process {
    pub pid: u64,
    flags: u64,
    /// CPU time used since it started, in microseconds.
    pub cpu_us: u64,
    /// RAM it holds, in bytes (shared memory counts in full).
    pub memory: u64,
    name: [u8; 32],
}

impl Process {
    pub const EMPTY: Process = Process { pid: 0, flags: 0, cpu_us: 0, memory: 0, name: [0; 32] };

    pub fn name(&self) -> &str {
        text(&self.name)
    }

    pub fn state(&self) -> State {
        match self.flags & 0xff {
            0 => State::Running,
            1 => State::Ready,
            2 => State::Waiting,
            3 => State::Sleeping,
            _ => State::Ending,
        }
    }

    /// 1 = low, 2 = normal, 3 = high.
    pub fn priority(&self) -> u64 {
        (self.flags >> 8) & 0xff
    }
}

/// Fills `out` with the running processes; returns how many.
pub fn processes(control: Handle, out: &mut [Process]) -> Result<usize, i64> {
    let r = syscall3(PROC_LIST, control as u64, out.as_mut_ptr() as u64, out.len() as u64);
    if r < 0 { Err(r) } else { Ok(r as usize) }
}

/// Ends process `pid` (never init). It exits with code -1.
pub fn kill(control: Handle, pid: u64) -> Result<(), i64> {
    let r = syscall2(PROC_KILL, control as u64, pid);
    if r < 0 { Err(r) } else { Ok(()) }
}

pub const PRIORITY_LOW: u64 = 1;
pub const PRIORITY_NORMAL: u64 = 2;
pub const PRIORITY_HIGH: u64 = 3;

/// Sets the scheduling priority of process `pid`.
pub fn set_priority(control: Handle, pid: u64, priority: u64) -> Result<(), i64> {
    let r = syscall3(PROC_PRIORITY, control as u64, pid, priority);
    if r < 0 { Err(r) } else { Ok(()) }
}

/// Turns the computer off. Returns an error if the machine cannot do it.
pub fn power_off(control: Handle) -> i64 {
    syscall2(POWER, control as u64, 0)
}

/// Restarts the computer.
pub fn restart(control: Handle) -> i64 {
    syscall2(POWER, control as u64, 1)
}

/// Makes a press of the machine's power button set `bits` on
/// `notification` (system call 57). Only the last binding is kept. Returns
/// whether the machine has a power button the kernel can see (an ACPI
/// fixed power button); `Err` for a missing right.
pub fn power_button(control: Handle, notification: Handle, bits: u64) -> Result<bool, i64> {
    let r = syscall3(POWER_BUTTON, control as u64, notification as u64, bits);
    if r < 0 { Err(r) } else { Ok(r == 1) }
}

/// Ids of the firmware's boot variables besides `Boot####` (0 to 0xffff).
pub const FIRMWARE_BOOT_ORDER: u64 = 0x1_0000;
pub const FIRMWARE_BOOT_CURRENT: u64 = 0x1_0001;
/// Longest value of a boot variable.
pub const FIRMWARE_MAX: usize = 4096;

/// A boot variable's value, with room for its length in front, as the
/// system calls want it.
#[repr(C)]
pub struct FirmwareValue {
    len: u64,
    bytes: [u8; FIRMWARE_MAX],
}

impl FirmwareValue {
    pub const EMPTY: FirmwareValue = FirmwareValue { len: 0, bytes: [0; FIRMWARE_MAX] };

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len as usize]
    }

    /// Copies `value` in; false if it is too long.
    pub fn set(&mut self, value: &[u8]) -> bool {
        let fits = value.len() <= FIRMWARE_MAX;
        if fits {
            self.bytes[..value.len()].copy_from_slice(value);
            self.len = value.len() as u64;
        }
        fits
    }
}

/// Reads a boot variable of the UEFI firmware (ADR-0098). `ENODEV` on a
/// machine started by a BIOS, `ENOSYS` when the firmware's services cannot
/// be used, `ENOENT` when the variable does not exist.
pub fn firmware_get(control: Handle, id: u64, value: &mut FirmwareValue) -> Result<(), i64> {
    let r = syscall3(FIRMWARE_GET, control as u64, id, value as *mut FirmwareValue as u64);
    if r < 0 {
        value.len = 0;
        return Err(r);
    }
    Ok(())
}

/// Writes a boot variable; an empty value deletes a `Boot####` entry. The
/// kernel only lets FoddiOS's own entries change, and only takes a boot
/// order that keeps every other system's (`EPERM` otherwise).
pub fn firmware_set(control: Handle, id: u64, value: &FirmwareValue) -> Result<(), i64> {
    let r = syscall3(FIRMWARE_SET, control as u64, id, value as *const FirmwareValue as u64);
    if r < 0 { Err(r) } else { Ok(()) }
}

/// Size of the kernel's log ring: older bytes are gone.
pub const LOG_RING_SIZE: u64 = 64 * 1024;

/// Reads kernel log bytes (everything written to the serial port) from
/// position `from` into `buf` (at most 16 KiB minus 8 are filled). Returns
/// the position of the first byte copied, which is later than `from` when
/// bytes were lost, and the number of bytes. Needs the system control
/// capability (ADR-0032).
pub fn log_read(system: Handle, from: u64, buf: &mut [u8]) -> Result<(u64, usize), i64> {
    let mut raw = [0u8; 4096];
    let cap = buf.len().min(raw.len() - 8);
    raw[..8].copy_from_slice(&from.to_le_bytes());
    let r = syscall3(LOG_READ, system as u64, raw.as_mut_ptr() as u64, (cap + 8) as u64);
    if r < 0 {
        return Err(r);
    }
    let n = r as usize;
    let start = u64::from_le_bytes(raw[..8].try_into().unwrap());
    buf[..n].copy_from_slice(&raw[8..8 + n]);
    Ok((start, n))
}

/// Most processors [`perf`] reports times for.
pub const PERF_CPUS: usize = 16;

/// Counters and sensors for the Task Manager's performance view
/// ([`perf`], ADR-0072). Temperatures are in thousandths of a degree
/// Celsius and 0 when the machine does not report them.
#[derive(Clone, Copy, Default)]
pub struct Perf {
    flags: u64,
    /// Thread switches, hardware interrupts and system calls since boot.
    pub switches: u64,
    pub interrupts: u64,
    pub syscalls: u64,
    pub core_mc: u64,
    pub package_mc: u64,
    /// The temperature at which the processor slows down (Intel), or 0.
    pub critical_mc: u64,
    /// Cycles at the real and at the base frequency (APERF and MPERF).
    pub aperf: u64,
    pub mperf: u64,
    /// Base and highest frequency the processor reports, in MHz (0: not given).
    pub base_mhz: u64,
    pub max_mhz: u64,
    pub uptime_us: u64,
    /// Processors with times below.
    pub cpus: usize,
    /// Per processor: time idle and time in kernel threads, in microseconds.
    pub idle_us: [u64; PERF_CPUS],
    pub kernel_us: [u64; PERF_CPUS],
}

impl Perf {
    /// APERF and MPERF are there: the effective frequency can be measured.
    pub fn has_frequency(&self) -> bool {
        self.flags & 4 != 0
    }

    /// The processor is slowing itself down because it is too hot.
    pub fn throttling(&self) -> bool {
        self.flags & 8 != 0
    }

    /// FoddiOS runs in a virtual machine (no thermal sensors there).
    pub fn virtual_machine(&self) -> bool {
        self.flags & 16 != 0
    }

    /// The kernel gave the coarse record (no system control, SEC7): no
    /// APERF/MPERF, whole degrees, whole milliseconds.
    pub fn coarse(&self) -> bool {
        self.flags & 32 != 0
    }
}

/// Reads the performance counters and sensors. Every program gets them,
/// coarse (SEC7): no APERF/MPERF, temperatures in whole degrees and times
/// in whole milliseconds. [`perf_full`] gives the exact record.
pub fn perf() -> Perf {
    read_perf(crate::ipc::NO_CAP)
}

/// The exact performance record, for a program holding system control
/// (the Task Manager).
pub fn perf_full(control: Handle) -> Perf {
    read_perf(control as u64)
}

fn read_perf(control: u64) -> Perf {
    let mut raw = [0u8; (14 + 2 * PERF_CPUS) * 8];
    let r = syscall3(SYS_PERF, raw.as_mut_ptr() as u64, raw.len() as u64, control);
    if r < 0 {
        return Perf::default();
    }
    let w = |i: usize| u64::from_le_bytes(raw[i * 8..i * 8 + 8].try_into().unwrap());
    let cpus = (w(13) as usize).min(PERF_CPUS);
    let mut p = Perf {
        flags: w(1),
        switches: w(2),
        interrupts: w(3),
        syscalls: w(4),
        core_mc: w(5),
        package_mc: w(6),
        critical_mc: w(7),
        aperf: w(8),
        mperf: w(9),
        base_mhz: w(10),
        max_mhz: w(11),
        uptime_us: w(12),
        cpus,
        ..Perf::default()
    };
    for i in 0..cpus {
        p.idle_us[i] = w(14 + 2 * i);
        p.kernel_us[i] = w(15 + 2 * i);
    }
    p
}
