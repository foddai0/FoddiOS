//! `vmm`: the virtual machine monitor. One process runs one virtual
//! machine (ADR-0015): it gives the guest its memory, loads its kernel,
//! runs its virtual CPU through the hypervisor system calls and emulates
//! its devices:
//! - a 16550 serial port at 0x3f8 on IRQ 4 (`serial.rs`; output goes to
//!   the FoddiOS log, one line at a time, prefixed with the VM's name);
//! - two cascaded 8259 interrupt controllers (`pic.rs`), an 8254 timer on
//!   IRQ 0 (`pit.rs`) and the CMOS real-time clock (`rtc.rs`);
//! - a PS/2 keyboard on IRQ 1 (`kbd.rs`), typed on in the machine's screen
//!   window;
//! - ACPI tables with a power button (IRQ 9) and soft off (`acpi.rs`);
//! - a PCI bus (`pci.rs`) with a host bridge, a virtio network card
//!   (`net.rs`, IRQ 11) connected to a port of netd's virtual switch, and
//!   a virtio disk (`blk.rs`, IRQ 10) backed by an image file;
//! - with more than one processor, a local APIC for each and an I/O APIC
//!   (`apic.rs`) besides the PICs;
//! - a linear framebuffer in guest memory (800x600, 32 bits per pixel).
//!
//! Each processor of the machine has its own thread here (`run_cpu`), which
//! runs it, handles its exits and sleeps while it is halted. The devices
//! are shared, behind one lock that is never held while the guest runs.
//!
//! Two kinds of guest:
//! - mode 0, the test guest: an ELF64 kernel from `/boot/vm-guest`,
//!   entered in 64-bit mode with the first GiB identity-mapped;
//! - mode 1, Linux: direct boot (`linux.rs`) of `bzImage` in the guest's
//!   folder (below),
//!   with `initramfs.gz`, the kernel command line from `cmdline` if there
//!   is one, the disk image `disk.img` if there is one, and `console.txt`
//!   (lines typed on the serial console, one each time the shell shows
//!   its prompt `linux# `). When the guest stops, a picture of its screen
//!   is saved as `screen.ppm` there.
//!
//! Capabilities: 0 = hypervisor, 1 = vfs (send), 2 = netd (send, its own
//! badge), 3 (optional) = a memory object holding the guest's folder on
//! `/disk`, NUL-terminated (default `vms/linux`; `vmmd` passes
//! `FoddiOS/vms/<name>`), 4 (optional) = the screen's memory object, 5 and 6
//! (optional, together) = the machine's notification and key ring
//! (`libfoddi::vmsvc::KeyRing`), through which `vmmd` passes on keys and
//! the power button. Start arguments: 0 = VM number (1-255, gives the
//! MAC address 02:fd:00:00:00:NN and the name "vmNN"), 1 = mode (low
//! byte), memory in MiB (bits 8-23, 0: 16 MiB for the test guest, 128
//! MiB for Linux) and processors (bits 24-31, 0: one), 2 = switch (0 external, 1 internal, 2 NAT), 3 = the
//! test guest's ping targets (two IPv4 addresses, low half first; 0: FoddiOS's own).
//! Exit code: 0 when the guest stopped or turned the machine off,
//! `vmsvc::EXIT_RESTART` when it asked for a restart, 1 after an error.

#![no_std]
#![no_main]

mod acpi;
mod apic;
mod blk;
mod cpu;
mod guest;
mod kbd;
mod linux;
mod lock;
mod mmio;
mod net;
mod pci;
mod pic;
mod pit;
mod rtc;
mod serial;
mod virtq;

use core::sync::atomic::{AtomicU32, Ordering};
use guest::Memory;
use libfoddi::fs::Mount;
use libfoddi::ipc::{self, Handle};
use libfoddi::println;
use libfoddi::syscall;
use libfoddi::vm::{self, Run, Segment, exit, reg, seg};
use libfoddi::vmsvc::{self, KeyRing, WAKE_KEYS, WAKE_POWER};
use lock::Lock;
use mmio::Access;

libfoddi::entry!(main);

const HYPERVISOR: Handle = 0;
const VFS: Handle = 1;
const NETD: Handle = 2;

const RAM_AT: u64 = 0x10_0000_0000;
const FS_BUF_AT: u64 = 0x2000_0000;
const DISK_BUF_AT: u64 = 0x2100_0000;
const NET_BUF_AT: u64 = 0x3000_0000;
const FB_AT: u64 = 0x4000_0000;
/// Where the kernel file is read to before its segments are copied.
const STAGING: u64 = 0xa0_0000;
const GUEST_PATH: &str = "vm-guest";
const LINUX_DIR: &str = "vms/linux";
const FOLDER: Handle = 3;
const FOLDER_AT: u64 = 0x5000_0000;
const FOLDER_MAX: usize = 128;
/// Memory a guest may ask for, in MiB: its RAM must end below the
/// screen at `FB_GPA`.
const MAX_MEMORY_MIB: u64 = 3072;
/// Optional: the screen's memory object, from `vmmd`, which shows it in
/// the Virtual machines app. Without it the monitor makes its own.
const SCREEN: Handle = 4;
/// Optional: the notification `vmmd` signals for keys and the power
/// button, which is then the machine's wake-up notification, and the page
/// with the keys.
const CONTROL: Handle = 5;
const KEYS: Handle = 6;
const KEYS_AT: u64 = 0x5100_0000;
/// The stacks of the threads of processors 1 and up, one every
/// `STACK_STEP` bytes, with unmapped memory in between.
const STACKS_AT: u64 = 0x5200_0000;
const STACK_STEP: u64 = 0x10_0000;
const STACK_SIZE: u64 = 0x1_0000;

/// What `vmmd` gives a machine besides its folder.
#[derive(Clone, Copy, Default)]
struct Given {
    /// The screen object, mapped at `FB_AT`.
    screen: Option<Handle>,
    /// The wake-up notification; the key ring is then mapped at `KEYS_AT`.
    control: Option<Handle>,
}

impl Given {
    fn wake(&self) -> Result<Handle, &'static str> {
        match self.control {
            Some(h) => Ok(h),
            None => ipc::notify_create().map_err(|_| "no notification"),
        }
    }

    fn keys(&self) -> Option<&'static KeyRing> {
        // SAFETY: with `control` the ring's page is mapped at KEYS_AT for
        // the life of this process; KeyRing is made of atomics, valid for
        // any bytes, and fits a page.
        self.control.map(|_| unsafe { &*(KEYS_AT as *const KeyRing) })
    }
}

/// How a guest ended.
#[derive(Clone, Copy, PartialEq, Eq)]
enum End {
    /// Stopped with interrupts off, or turned the machine off.
    Off,
    /// Asked for a restart.
    Restart,
}

/// The guest's folder on `/disk`: from capability 3, or `LINUX_DIR`.
fn folder() -> &'static str {
    static mut PATH: [u8; FOLDER_MAX] = [0; FOLDER_MAX];
    static mut LEN: usize = usize::MAX;
    // SAFETY: PATH and LEN are written once, by the call `main` starts
    // with, while vmm has one thread and before any reference to PATH is
    // handed out; later calls only read.
    unsafe {
        let path = &mut *core::ptr::addr_of_mut!(PATH);
        let len = &mut *core::ptr::addr_of_mut!(LEN);
        if *len == usize::MAX {
            *len = 0;
            if ipc::mem_map(FOLDER, FOLDER_AT).is_ok() {
                // SAFETY: mapped just above; a memory object is at least
                // one page, longer than FOLDER_MAX.
                let src = core::slice::from_raw_parts(FOLDER_AT as *const u8, FOLDER_MAX);
                let n = src.iter().position(|&b| b == 0).unwrap_or(0);
                if core::str::from_utf8(&src[..n]).is_ok() {
                    path[..n].copy_from_slice(&src[..n]);
                    *len = n;
                }
            }
        }
        match *len {
            0 => LINUX_DIR,
            n => core::str::from_utf8(&path[..n]).unwrap_or(LINUX_DIR),
        }
    }
}

/// The memory to give the guest: `asked` MiB, or `default` bytes.
fn memory_size(asked: u64, default: u64) -> u64 {
    match asked {
        0 => default,
        m => m.min(MAX_MEMORY_MIB) << 20,
    }
}

/// The guest's screen, mapped at `FB_AT` here: `vmmd`'s object (capability
/// 4, already mapped by `main`) or a new one.
fn make_screen(given: Option<Handle>) -> Result<Handle, &'static str> {
    if let Some(h) = given {
        // SAFETY: `main` mapped the object, FB_SIZE bytes (`vmsvc::
        // SCREEN_BYTES`), writable at FB_AT; the guest does not run yet. It
        // may show an earlier run's last picture.
        unsafe { core::ptr::write_bytes(FB_AT as *mut u8, 0, FB_SIZE as usize) };
        return Ok(h);
    }
    let fb_obj = ipc::mem_create(FB_SIZE).map_err(|_| "no memory for the screen")?;
    ipc::mem_map(fb_obj, FB_AT).map_err(|_| "cannot map the screen")?;
    Ok(fb_obj)
}

/// The guest's screen: in guest memory above RAM, where a PCI graphics
/// card's memory would be.
const FB_GPA: u64 = 0xe000_0000;
const FB_WIDTH: u16 = 800;
const FB_HEIGHT: u16 = 600;
const FB_SIZE: u64 = vmsvc::SCREEN_BYTES;

pub const NET_IO_BASE: u16 = 0xc000;
const BLK_IO_BASE: u16 = 0xc040;
const NET_IRQ: u8 = 11;
const BLK_IRQ: u8 = 10;
const NET_SLOT: usize = 1;
const BLK_SLOT: usize = 2;

/// Notification bits on the wake-up notification: the switch port (netd
/// signals bit 0) and the monitor's own timer.
const WAKE_TIMER: u64 = 1 << 40;
/// Another processor, or a device it touched, has something for this one.
const WAKE_KICK: u64 = 1 << 43;

const PROMPT: &[u8] = b"linux# ";

fn main() -> i32 {
    let args = libfoddi::start_args();
    let id = args[0].clamp(1, 255);
    // The optional capabilities first, while handles 3 to 6 can only be
    // what the parent passed: the objects made below take free handles.
    let _ = folder();
    let given = Given {
        screen: ipc::mem_map(SCREEN, FB_AT).is_ok().then_some(SCREEN),
        control: ipc::mem_map(KEYS, KEYS_AT).is_ok().then_some(CONTROL),
    };
    let (mode, memory) = (args[1] & 0xff, args[1] >> 8 & 0xffff);
    let cpus = (args[1] >> 24 & 0xff).clamp(1, vmsvc::MAX_CPUS as u64) as usize;
    let result = match mode {
        1 => run_linux(id, memory_size(memory, 128 << 20), cpus, args[2], given),
        _ => run_test_guest(id, memory_size(memory, 16 << 20), cpus, args[2], args[3], given),
    };
    match result {
        Ok(End::Off) => 0,
        Ok(End::Restart) => vmsvc::EXIT_RESTART,
        Err(e) => {
            println!("vm{id}: stopped: {e}");
            1
        }
    }
}

/// One of the machine's processors.
#[derive(Clone, Copy, Default)]
struct Cpu {
    handle: Handle,
    /// The notification that wakes its thread or ends its turn in the
    /// guest. The first processor's is the machine's wake-up notification.
    wake: Handle,
    /// TSC deadline of the wake-up timer already asked for.
    timer_armed: Option<u64>,
    /// Halted with interrupts off, or never started.
    stopped: bool,
}

/// The machine's devices and its memory.
struct Machine {
    id: u64,
    mem: Memory,
    serial: serial::Serial,
    pic: pic::Pic,
    apics: apic::Apics,
    cpus: [Cpu; apic::MAX],
    /// Processors start in 64-bit mode with the first one's page tables
    /// (the test guest) instead of in real mode.
    long_start: bool,
    /// How the machine ended; every processor's thread then leaves.
    end: Option<Result<End, &'static str>>,
    pit: pit::Pit,
    rtc: rtc::Rtc,
    keyboard: kbd::Keyboard,
    keys: Option<&'static KeyRing>,
    acpi: acpi::Acpi,
    /// The guest wrote the reset register.
    reset: bool,
    pci: pci::Pci,
    nic: net::Nic,
    disk: Option<blk::Disk>,
    /// Lines to type on the console, and where the next one starts.
    script: [u8; 1024],
    script_len: usize,
    script_at: usize,
    tsc_hz: u64,
}

impl Machine {
    fn io_in(&mut self, port: u16, size: u32) -> u32 {
        let now = cpu::rdtsc();
        match port {
            0x20 | 0x21 | 0xa0 | 0xa1 | 0x4d0 | 0x4d1 => self.pic.read(port) as u32,
            0x40..=0x43 | 0x61 => self.pit.read(port, now) as u32,
            0x70 | 0x71 => self.rtc.read(port) as u32,
            kbd::DATA | kbd::COMMAND => self.keyboard.read(port) as u32,
            p if (acpi::BASE..acpi::BASE + acpi::PORTS).contains(&p) => {
                self.acpi.read(p - acpi::BASE, size, now)
            }
            p if (serial::BASE..serial::BASE + 8).contains(&p) => {
                self.serial.read(p - serial::BASE) as u32
            }
            0xcf8 if size == 4 => self.pci.read_address(),
            0xcfc..=0xcff => self.pci.read_data(port - 0xcfc, size),
            p => match self.pci.decode(p) {
                Some((NET_SLOT, off)) => self.nic.read(&mut self.mem, off, size),
                Some((BLK_SLOT, off)) => self.disk.as_mut().map_or(u32::MAX, |d| d.read(off, size)),
                _ => u32::MAX,
            },
        }
    }

    fn io_out(&mut self, port: u16, size: u32, v: u32) {
        let now = cpu::rdtsc();
        match port {
            0x20 | 0x21 | 0xa0 | 0xa1 | 0x4d0 | 0x4d1 => self.pic.write(port, v as u8),
            0x40..=0x43 | 0x61 => self.pit.write(port, v as u8, now),
            0x70 | 0x71 => self.rtc.write(port, v as u8),
            kbd::DATA | kbd::COMMAND => self.keyboard.write(port, v as u8),
            p if (acpi::BASE..acpi::BASE + acpi::PORTS).contains(&p) => {
                self.acpi.write(p - acpi::BASE, size, v)
            }
            acpi::RESET_PORT if size == 1 => self.reset |= v & 4 != 0,
            p if (serial::BASE..serial::BASE + 8).contains(&p) => {
                self.serial.write(p - serial::BASE, v as u8)
            }
            0xcf8 if size == 4 => self.pci.write_address(v),
            0xcfc..=0xcff => self.pci.write_data(port - 0xcfc, size, v),
            p => match self.pci.decode(p) {
                Some((NET_SLOT, off)) => self.nic.write(&mut self.mem, off, size, v),
                Some((BLK_SLOT, off)) => {
                    if let Some(d) = self.disk.as_mut() {
                        d.write(&mut self.mem, off, v);
                    }
                }
                _ => {}
            },
        }
    }

    /// Brings the interrupt lines up to date: the timer's ticks and the
    /// level of every device's line. Both the PICs and the I/O APIC see
    /// them; the guest masks the one it does not use.
    fn update_interrupts(&mut self) {
        // ISA interrupt 0 is wired to input 2 of the I/O APIC (the MADT
        // says so), the others to the input with their number.
        if self.pit.poll(cpu::rdtsc()) {
            self.pic.pulse(0);
            self.apics.pulse(2);
        }
        if self.keyboard.take_interrupt() {
            self.pic.pulse(kbd::IRQ);
            self.apics.pulse(kbd::IRQ as usize);
        }
        for (irq, high) in [
            (serial::IRQ, self.serial.irq()),
            (acpi::IRQ, self.acpi.irq()),
            (NET_IRQ, self.nic.irq()),
            (BLK_IRQ, self.disk.as_ref().is_some_and(|d| d.irq())),
        ] {
            self.pic.set_irq(irq, high);
            self.apics.set_line(irq as usize, high);
        }
    }

    /// Tells the other processors' threads what this one, `from`, or its
    /// devices brought them.
    fn kick_others(&mut self, from: usize) {
        let mut kicks = self.apics.take_kicks();
        // The PICs interrupt the first processor.
        if from != 0 && self.apics.local[0].takes_pic() && self.pic.has_pending() {
            kicks |= 1;
        }
        for i in (0..self.apics.cpus).filter(|&i| i != from && kicks >> i & 1 != 0) {
            let _ = ipc::notify_signal(self.cpus[i].wake, WAKE_KICK);
        }
    }

    /// Whether processor `i` has an interrupt to take.
    fn has_interrupt(&self, i: usize) -> bool {
        let l = &self.apics.local[i];
        l.nmi || l.pending().is_some() || l.takes_pic() && self.pic.has_pending()
    }

    /// Gives processor `i` its next interrupt when it can take one, or asks
    /// to be told when it can.
    fn inject(&mut self, i: usize, run: &mut Run) {
        const EVENT: u64 = 1 << 31;
        const NMI: u64 = 2 << 8 | 2;
        if !self.has_interrupt(i) {
            return;
        }
        let clear = run.guest_int_state & 0b110 == 0;
        let l = &mut self.apics.local[i];
        if l.nmi && clear {
            l.nmi = false;
            run.inject = NMI | EVENT;
        } else if !clear || run.rflags & 0x200 == 0 {
            run.request = 1;
        } else if l.takes_pic() && self.pic.has_pending() {
            run.inject = self.pic.acknowledge() as u64 | EVENT;
        } else if let Some(v) = l.pending() {
            l.accept(v);
            run.inject = v as u64 | EVENT;
        }
    }

    /// Processor `i` touched unbacked memory: the registers of an APIC.
    fn mmio(&mut self, i: usize, run: &mut Run) -> Result<(), &'static str> {
        let (page, offset) = (run.info[0] & !0xfff, (run.info[0] & 0xfff) as u32);
        let io = match page {
            apic::LOCAL if self.apics.present() => false,
            apic::IO if self.apics.present() => true,
            _ => {
                println!(
                    "vm{}: access to unbacked guest memory at {:#x} (rip {:#x})",
                    self.id, run.info[0], run.rip
                );
                return Err("unhandled MMIO");
            }
        };
        let state = vm::vcpu_get_state(self.cpus[i].handle).map_err(|_| "no CPU state")?;
        let Some((access, length)) = mmio::access(&self.mem, &state, run) else {
            println!("vm{}: unknown instruction on an APIC at {:#x}", self.id, run.rip);
            return Err("unhandled MMIO");
        };
        let now = cpu::rdtsc();
        let read =
            if io { self.apics.read_io(offset) } else { self.apics.read_local(i, offset, now) };
        let written = match access {
            Access::Load { reg } => {
                run.gprs[reg as usize] = read as u64;
                None
            }
            Access::Exchange { reg } => {
                let old = run.gprs[reg as usize] as u32;
                run.gprs[reg as usize] = read as u64;
                Some(old)
            }
            Access::Store { value } => Some(value),
        };
        match written {
            Some(v) if io => self.apics.write_io(offset, v),
            Some(v) => self.apics.write_local(i, offset, v, now),
            None => {}
        }
        run.rip += length;
        run.guest_int_state &= !0b010;
        Ok(())
    }

    /// Processor `i` stopped for good, unless another one starts it again.
    /// The machine ends when none is left.
    fn stop(&mut self, i: usize) {
        self.cpus[i].stopped = true;
        if self.cpus[..self.apics.cpus].iter().all(|c| c.stopped) {
            println!("vm{}: guest halted", self.id);
            self.finish(Ok(End::Off));
        }
    }

    /// Ends the machine: every processor's thread leaves.
    fn finish(&mut self, end: Result<End, &'static str>) {
        if self.end.is_none() {
            self.end = Some(end);
        }
        for c in &self.cpus[..self.apics.cpus] {
            let _ = ipc::notify_signal(c.wake, WAKE_KICK);
        }
    }

    /// Starts processor `i` at page `page`, as a start-up interrupt does.
    fn start_cpu(&mut self, i: usize, page: u8, run: &mut Run) -> Result<(), &'static str> {
        let at = (page as u64) << 12;
        *run = Run { rflags: 2, ..Run::default() };
        let state = if self.long_start {
            run.rip = at;
            long_mode_state(0x08, 0x10, 0x18, 0, 0)
        } else {
            real_mode_state(at)
        };
        vm::vcpu_set_state(self.cpus[i].handle, &state).map_err(|_| "bad CPU state")?;
        self.apics.local[i].start = apic::Start::Running;
        self.cpus[i].stopped = false;
        println!("vm{}: processor {i} started at {at:#x}", self.id);
        Ok(())
    }

    /// Types the next script line once the shell shows its prompt.
    fn feed_console(&mut self) {
        if self.script_at >= self.script_len
            || !self.serial.input_empty()
            || !self.serial.partial_line().ends_with(PROMPT)
        {
            return;
        }
        let rest = &self.script[self.script_at..self.script_len];
        let end = rest.iter().position(|&b| b == b'\n').map_or(rest.len(), |i| i + 1);
        let mut line = [0u8; 256];
        let n = end.min(line.len());
        line[..n].copy_from_slice(&rest[..n]);
        if line[n - 1] != b'\n' && n < line.len() {
            line[n] = b'\n';
            self.serial.push_input(&line[..n + 1]);
        } else {
            self.serial.push_input(&line[..n]);
        }
        self.script_at += end;
    }

    /// Asks for a wake-up of processor `i` when its next timer is due,
    /// unless an earlier one is already on its way. The first processor
    /// also looks after the machine's timer.
    fn arm_timer(&mut self, i: usize) {
        let mine = self.apics.local[i].deadline(self.tsc_hz);
        let board = if i == 0 { self.pit.deadline() } else { None };
        let Some(deadline) = mine.into_iter().chain(board).min() else { return };
        if self.cpus[i].timer_armed.is_some_and(|t| t <= deadline) {
            return;
        }
        let now = cpu::rdtsc();
        let per_ms = (self.tsc_hz / 1000).max(1);
        let ms = deadline.saturating_sub(now).div_ceil(per_ms).max(1);
        if ipc::notify_after(self.cpus[i].wake, WAKE_TIMER, ms).is_ok() {
            self.cpus[i].timer_armed = Some(deadline);
        }
    }

    /// Processor `i`'s notification brought `bits`.
    fn woke(&mut self, i: usize, bits: u64) {
        if bits & WAKE_TIMER != 0 {
            self.cpus[i].timer_armed = None;
        }
        if bits & WAKE_KEYS != 0
            && let Some(ring) = self.keys
        {
            while let Some(k) = ring.pop() {
                self.keyboard.key(k as u8, (k >> 8) as u8, k >> 16 & 1 != 0);
            }
        }
        if bits & WAKE_POWER != 0 {
            println!("vm{}: power button", self.id);
            self.acpi.press_power_button();
        }
        self.nic.deliver(&mut self.mem);
    }
}

/// What the processors' threads share.
struct Shared {
    machine: Lock<Machine>,
    /// Threads of processors 1 and up that have not left yet.
    threads: AtomicU32,
}

/// The machine `cpu_thread` works on, set by `run_machine`.
static SHARED: core::sync::atomic::AtomicPtr<Shared> =
    core::sync::atomic::AtomicPtr::new(core::ptr::null_mut());

/// Runs the machine until its guest stops, its first processor with the
/// registers in `run`; returns how it ended and the machine.
fn run_machine(machine: Machine, run: &mut Run) -> (Result<End, &'static str>, Machine) {
    let cpus = machine.apics.cpus;
    let shared = Shared { machine: Lock::new(machine), threads: AtomicU32::new(0) };
    SHARED.store(&raw const shared as *mut Shared, Ordering::Release);
    for i in 1..cpus {
        shared.threads.fetch_add(1, Ordering::Relaxed);
        let stack = STACKS_AT + i as u64 * STACK_STEP;
        let started = ipc::mem_create(STACK_SIZE).and_then(|mem| {
            ipc::mem_map(mem, stack)?;
            ipc::cap_close(mem)
        });
        // As after a call: the stack pointer is 8 below a multiple of 16.
        let top = stack + STACK_SIZE - 8;
        if started.is_err()
            || syscall::thread_create(cpu_thread as *const () as u64, top, i as u64) <= 0
        {
            shared.threads.fetch_sub(1, Ordering::Relaxed);
            shared.machine.lock().finish(Err("no thread for a processor"));
            break;
        }
    }
    run_cpu(&shared.machine, 0, run);
    // The threads use `shared` until they leave.
    loop {
        let left = shared.threads.load(Ordering::Acquire);
        if left == 0 {
            break;
        }
        syscall::futex_wait(shared.threads.as_ptr(), left, syscall::FOREVER);
    }
    let mut machine = shared.machine.into_inner();
    (machine.end.take().unwrap_or(Ok(End::Off)), machine)
}

/// The thread of processor `i`, 1 or higher.
extern "C" fn cpu_thread(i: u64) -> ! {
    // SAFETY: `run_machine` set the pointer before it made this thread, and
    // keeps what it points to until `threads` is back to zero.
    let shared = unsafe { &*SHARED.load(Ordering::Acquire) };
    run_cpu(&shared.machine, i as usize, &mut Run::default());
    let word = shared.threads.as_ptr();
    shared.threads.fetch_sub(1, Ordering::Release);
    // Only the address is used from here on.
    syscall::futex_wake(word, 1);
    syscall::thread_exit(STACKS_AT + i * STACK_STEP)
}

/// Runs processor `i` until the machine ends.
fn run_cpu(machine: &Lock<Machine>, i: usize, run: &mut Run) {
    loop {
        let mut m = machine.lock();
        if i == 0 {
            m.feed_console();
        }
        m.update_interrupts();
        let (now, tsc_hz) = (cpu::rdtsc(), m.tsc_hz);
        m.apics.local[i].poll_timer(now, tsc_hz);
        m.kick_others(i);
        if m.end.is_some() {
            return;
        }
        // Started, stopped or restarted by another processor?
        let asleep = match m.apics.local[i].start {
            apic::Start::At(page) => {
                if let Err(e) = m.start_cpu(i, page, run) {
                    m.finish(Err(e));
                    return;
                }
                false
            }
            apic::Start::Waiting => {
                m.cpus[i].stopped = true;
                true
            }
            // Halted with interrupts off: only an NMI wakes it.
            apic::Start::Running if m.cpus[i].stopped => !m.apics.local[i].nmi,
            apic::Start::Running => false,
        };
        if asleep || run.reason == exit::HLT && !m.has_interrupt(i) {
            m.arm_timer(i);
            let wake = m.cpus[i].wake;
            drop(m);
            let bits = ipc::notify_wait(wake);
            let mut m = machine.lock();
            match bits {
                Ok(bits) => m.woke(i, bits),
                Err(_) => m.finish(Err("wait failed")),
            }
            continue;
        }
        m.cpus[i].stopped = false;
        m.inject(i, run);
        m.arm_timer(i);
        let (handle, wake) = (m.cpus[i].handle, m.cpus[i].wake);
        drop(m);
        let ran = vm::vcpu_run(handle, run, Some(wake));
        run.inject = 0;
        run.request = 0;
        let mut m = machine.lock();
        let handled = match ran {
            Ok(_) => m.exit(i, run),
            Err(_) => Err("vcpu_run failed"),
        };
        if let Err(e) = handled {
            m.finish(Err(e));
        }
    }
}

impl Machine {
    /// Handles the exit of processor `i` in `run`.
    fn exit(&mut self, i: usize, run: &mut Run) -> Result<(), &'static str> {
        let id = self.id;
        match run.reason {
            exit::IO => {
                let port = (run.info[0] & 0xffff) as u16;
                let size = (run.info[0] >> 16 & 0xff) as u32;
                let is_in = run.info[0] >> 24 & 1 != 0;
                if run.info[0] >> 25 & 1 != 0 {
                    println!("vm{id}: string port I/O on port {port:#x} at {:#x}", run.rip);
                    return Err("string port I/O is not supported");
                }
                let mask = if size == 4 { u32::MAX } else { (1u32 << (size * 8)) - 1 };
                if is_in {
                    let v = self.io_in(port, size) & mask;
                    let rax = &mut run.gprs[reg::RAX];
                    *rax = if size == 4 { v as u64 } else { (*rax & !(mask as u64)) | v as u64 };
                } else {
                    self.io_out(port, size, run.gprs[reg::RAX] as u32 & mask);
                    if self.acpi.off {
                        println!("vm{id}: guest powered off");
                        self.finish(Ok(End::Off));
                    } else if self.reset || self.keyboard.reset {
                        println!("vm{id}: guest asked for a restart");
                        self.finish(Ok(End::Restart));
                    }
                }
                run.rip = run.next_rip;
            }
            exit::NOTIFIED => self.woke(i, run.info[0]),
            exit::INTERRUPT_WINDOW => {}
            exit::HLT => {
                // The thread sleeps until the timer or a device has
                // something (`run_cpu`).
                run.rip += 1;
                // The shadow of an STI right before HLT ends with HLT.
                run.guest_int_state &= !0b010;
                if run.rflags & 0x200 == 0 {
                    // Halted with interrupts off: the processor has stopped.
                    self.stop(i);
                }
            }
            exit::CPUID => {
                let (leaf, sub) = (run.gprs[reg::RAX] as u32, run.gprs[reg::RCX] as u32);
                let apic = self.apics.present().then_some(i as u8);
                let [a, b, c, d] = cpu::cpuid(leaf, sub, apic);
                run.gprs[reg::RAX] = a as u64;
                run.gprs[reg::RBX] = b as u64;
                run.gprs[reg::RCX] = c as u64;
                run.gprs[reg::RDX] = d as u64;
                run.rip += 2;
            }
            exit::MSR_READ => {
                let v = match run.gprs[reg::RCX] as u32 {
                    // The local APIC's address: enabled; the first
                    // processor is the one that boots.
                    0x1b if self.apics.present() => {
                        apic::LOCAL | 1 << 11 | if i == 0 { 1 << 8 } else { 0 }
                    }
                    msr => cpu::read_msr(msr),
                };
                run.gprs[reg::RAX] = v & 0xffff_ffff;
                run.gprs[reg::RDX] = v >> 32;
                run.rip += 2;
            }
            exit::MSR_WRITE => run.rip += 2,
            exit::MMIO => self.mmio(i, run)?,
            exit::SHUTDOWN => return Err("the guest shut down (triple fault)"),
            exit::FAILED => return Err("the processor refused the guest state"),
            _ => {
                println!(
                    "vm{id}: exit {} (hardware {:#x}) at {:#x}",
                    run.reason, run.hw_code, run.rip
                );
                return Err("unhandled exit");
            }
        }
        Ok(())
    }
}

/// The machine's virtual processors; the first one wakes up on `wake`.
fn make_cpus(vm_h: Handle, cpus: usize, wake: Handle) -> Result<[Cpu; apic::MAX], &'static str> {
    let mut out = [Cpu::default(); apic::MAX];
    for (i, c) in out[..cpus].iter_mut().enumerate() {
        c.handle = vm::vcpu_create(vm_h).map_err(|_| "cannot create a virtual CPU")?;
        c.wake = match i {
            0 => wake,
            _ => ipc::notify_create().map_err(|_| "no notification")?,
        };
        c.stopped = i != 0;
    }
    Ok(out)
}

/// The largest memory object the kernel makes: guest RAM is built from
/// pieces of this size, mapped one after the other.
const RAM_PIECE: u64 = 16 << 20;

/// Guest RAM, mapped in this process at RAM_AT and given to the VM at
/// guest-physical 0.
fn make_ram(vm_h: Handle, size: u64) -> Result<Memory, &'static str> {
    let mut at = 0;
    while at < size {
        let piece = RAM_PIECE.min(size - at);
        let obj = ipc::mem_create(piece).map_err(|_| "no memory for the guest")?;
        ipc::mem_map(obj, RAM_AT + at).map_err(|_| "cannot map the guest memory")?;
        vm::vm_map(vm_h, obj, at, 0).map_err(|_| "cannot give the guest its memory")?;
        at += piece;
    }
    // SAFETY: the pieces were mapped back to back from RAM_AT, `size`
    // bytes, writable; only this program and the guest (while it runs)
    // touch them.
    Ok(unsafe { Memory::new(RAM_AT as *mut u8, size as usize) })
}

/// The switch port and the network card for VM `id`, on switch `switch`
/// (0 external, 1 internal, 2 NAT: docs/abi/net.md).
fn make_nic(id: u64, wake: Handle, queue_size: u16, switch: u64) -> net::Nic {
    let mac = [0x02, 0xfd, 0, 0, 0, id as u8];
    let port = net::Port::open(NETD, NET_BUF_AT, mac, switch, wake);
    if port.is_none() {
        println!("vm{id}: no virtual switch, the guest runs without network");
    }
    net::Nic::new(mac, port, queue_size)
}

fn nic_function() -> pci::Function {
    pci::Function {
        id: 0x1000_1af4, // transitional virtio-net
        class: 0x0200_0000,
        subsystem: 0x0001_1af4,
        command: 0,
        io_base: NET_IO_BASE,
        io_size: 0x20,
        irq: NET_IRQ,
    }
}

fn run_test_guest(
    id: u64,
    ram_size: u64,
    cpus: usize,
    switch: u64,
    targets: u64,
    given: Given,
) -> Result<End, &'static str> {
    let vm_h = vm::vm_create(HYPERVISOR).map_err(|_| "no hardware virtualization")?;
    let mut mem = make_ram(vm_h, ram_size)?;
    let entry = load_test_kernel(&mut mem)?;
    guest::identity_map(&mut mem);
    // The test guest draws its progress on the screen (rdx: its address).
    let fb_obj = make_screen(given.screen)?;
    vm::vm_map(vm_h, fb_obj, FB_GPA, 0).map_err(|_| "cannot give the guest its screen")?;
    guest::map_screen(&mut mem, FB_GPA);

    let wake = given.wake()?;
    let mut nic = make_nic(id, wake, 16, switch);
    // The addresses the test guest pings besides its gateway: given in
    // `targets` (two IPv4 addresses, low half first), or else FoddiOS's
    // own address on the network above.
    let (first, second) = match targets {
        0 => (nic.host_address() as u64, 0),
        t => (t & 0xffff_ffff, t >> 32),
    };
    let processors = make_cpus(vm_h, cpus, wake)?;
    vm::vcpu_set_state(processors[0].handle, &long_mode_state(0x08, 0x10, 0x18, 0, 0))
        .map_err(|_| "bad CPU state")?;
    println!("vm{id}: started, {} MiB, {cpus} processor(s), entry {entry:#x}", ram_size >> 20);

    let mut run = Run { rip: entry, rflags: 2, ..Run::default() };
    run.gprs[reg::RSP] = ram_size - 8;
    run.gprs[reg::RDI] = first;
    run.gprs[reg::RSI] = second;
    run.gprs[reg::RDX] = FB_GPA;
    let mut pci = pci::Pci::new();
    pci.slots[NET_SLOT] = Some(nic_function());
    nic.deliver(&mut mem);
    let m = Machine {
        id,
        mem,
        serial: serial::Serial::new(id),
        pic: pic::Pic::new(1 << NET_IRQ | 1 << BLK_IRQ | 1 << acpi::IRQ),
        apics: apic::Apics::new(cpus, libfoddi::system::info().tsc_hz),
        cpus: processors,
        long_start: true,
        end: None,
        pit: pit::Pit::new(libfoddi::system::info().tsc_hz),
        rtc: rtc::Rtc::new(),
        keyboard: kbd::Keyboard::new(),
        keys: given.keys(),
        acpi: acpi::Acpi::new(libfoddi::system::info().tsc_hz),
        reset: false,
        pci,
        nic,
        disk: None,
        script: [0; 1024],
        script_len: 0,
        script_at: 0,
        tsc_hz: libfoddi::system::info().tsc_hz,
    };
    run_machine(m, &mut run).0
}

/// Reads the test guest kernel (ELF64) from /boot and copies its segments
/// into guest memory. Returns the entry point.
fn load_test_kernel(mem: &mut Memory) -> Result<u64, &'static str> {
    let mut boot = Mount::connect(VFS, "boot", FS_BUF_AT).map_err(|_| "no /boot")?;
    let file = boot.open(GUEST_PATH).map_err(|_| "no guest kernel in /boot")?;
    let size = file.size as usize;
    let staging = STAGING as usize;
    if size < 64 || staging + size > mem.len() {
        return Err("guest kernel too small or too large");
    }
    linux::read_into(&mut boot, &file, 0, mem, STAGING, size)?;
    boot.close(file);
    let entry = guest::load_elf(mem, staging, size)?;
    // Segments end below the staging copy (`load_elf` checks): clear it.
    if let Some(s) = mem.slice_mut(staging, size) {
        s.fill(0);
    }
    Ok(entry)
}

/// `name` in the guest's folder, written into `buf`.
fn joined<'a>(buf: &'a mut [u8], name: &str) -> &'a str {
    let mut n = 0;
    for part in [folder().as_bytes(), b"/", name.as_bytes()] {
        let k = part.len().min(buf.len() - n);
        buf[n..n + k].copy_from_slice(&part[..k]);
        n += k;
    }
    core::str::from_utf8(&buf[..n]).unwrap_or("")
}

/// Opens `name` in the guest's folder.
fn open_in(disk: &mut Mount, name: &str) -> Option<libfoddi::fs::FileInfo> {
    let mut buf = [0u8; FOLDER_MAX + 32];
    disk.open(joined(&mut buf, name)).ok()
}

/// Reads a whole small file of the guest's folder into `out`.
fn read_small(disk: &mut Mount, name: &str, out: &mut [u8]) -> usize {
    let Some(f) = open_in(disk, name) else { return 0 };
    let n = (f.size as usize).min(out.len());
    let mut done = 0;
    while done < n {
        match disk.read(&f, done as u64, &mut out[done..n]) {
            Ok(k) if k > 0 => done += k,
            _ => break,
        }
    }
    disk.close(f);
    done
}

fn run_linux(
    id: u64,
    ram_size: u64,
    cpus: usize,
    switch: u64,
    given: Given,
) -> Result<End, &'static str> {
    let vm_h = vm::vm_create(HYPERVISOR).map_err(|_| "no hardware virtualization")?;
    let mut mem = make_ram(vm_h, ram_size)?;
    let mut files = Mount::connect(VFS, "disk", FS_BUF_AT).map_err(|_| "no /disk")?;
    let kernel = open_in(&mut files, "bzImage").ok_or("no bzImage in the guest's folder")?;
    let boot = linux::load_kernel(&mut files, &kernel, &mut mem)?;
    files.close(kernel);
    if let Some(initrd) = open_in(&mut files, "initramfs.gz") {
        linux::load_initrd(&mut files, &initrd, &mut mem, &boot)?;
        files.close(initrd);
    }
    let tsc_hz = libfoddi::system::info().tsc_hz;
    let mut cmdline = [0u8; 512];
    let mut n = read_small(&mut files, "cmdline", &mut cmdline);
    while n > 0 && cmdline[n - 1].is_ascii_whitespace() {
        n -= 1;
    }
    if n == 0 {
        let default = b"console=tty0 console=ttyS0 mitigations=off tsc=reliable";
        cmdline[..default.len()].copy_from_slice(default);
        n = default.len();
    }
    // The TSC frequency FoddiOS measured: Linux need not calibrate it
    // against the emulated timer.
    let mut extra = [0u8; 40];
    let prefix = b" tsc_early_khz=";
    extra[..prefix.len()].copy_from_slice(prefix);
    let extra_len = prefix.len() + decimal(tsc_hz / 1000, &mut extra[prefix.len()..]);
    let k = extra_len.min(cmdline.len() - n);
    cmdline[n..n + k].copy_from_slice(&extra[..k]);
    n += k;
    let screen = linux::Screen { base: FB_GPA, width: FB_WIDTH, height: FB_HEIGHT, size: FB_SIZE };
    linux::finish(&mut mem, &cmdline[..n], &screen);
    acpi::write_tables(&mut mem, &[(NET_SLOT as u8, NET_IRQ), (BLK_SLOT as u8, BLK_IRQ)], cpus);
    guest::identity_map(&mut mem);
    let mut script = [0u8; 1024];
    let script_len = read_small(&mut files, "console.txt", &mut script);

    // The disk image has its own connection to the volume.
    let disk = match Mount::connect(VFS, "disk", DISK_BUF_AT) {
        Ok(mut m) => open_in(&mut m, "disk.img").map(|f| blk::Disk::new(m, f)),
        Err(_) => None,
    };

    let fb_obj = make_screen(given.screen)?;

    let wake = given.wake()?;
    let nic = make_nic(id, wake, 256, switch);
    vm::vm_map(vm_h, fb_obj, FB_GPA, 0).map_err(|_| "cannot give the guest its screen")?;
    let processors = make_cpus(vm_h, cpus, wake)?;
    let state = long_mode_state(
        linux::CODE_SELECTOR,
        linux::DATA_SELECTOR,
        linux::TSS_SELECTOR,
        linux::GDT,
        6 * 8 - 1,
    );
    vm::vcpu_set_state(processors[0].handle, &state).map_err(|_| "bad CPU state")?;

    let mut pci = pci::Pci::new();
    pci.slots[NET_SLOT] = Some(nic_function());
    if let Some(d) = disk.as_ref() {
        println!("vm{id}: disk {}/disk.img, {} sectors", folder(), d.sectors());
        pci.slots[BLK_SLOT] = Some(pci::Function {
            id: 0x1001_1af4, // transitional virtio-blk
            class: 0x0100_0000,
            subsystem: 0x0002_1af4,
            command: 0,
            io_base: BLK_IO_BASE,
            io_size: blk::REGISTERS,
            irq: BLK_IRQ,
        });
    }
    println!(
        "vm{id}: Linux, {} MiB, {cpus} processor(s), command line \"{}\"",
        ram_size >> 20,
        core::str::from_utf8(&cmdline[..n]).unwrap_or("?")
    );

    let mut run = Run { rip: boot.entry, rflags: 2, ..Run::default() };
    run.gprs[reg::RSI] = linux::ZERO_PAGE;
    run.gprs[reg::RSP] = linux::ZERO_PAGE;
    let m = Machine {
        id,
        mem,
        serial: serial::Serial::new(id),
        pic: pic::Pic::new(1 << NET_IRQ | 1 << BLK_IRQ | 1 << acpi::IRQ),
        apics: apic::Apics::new(cpus, tsc_hz),
        cpus: processors,
        long_start: false,
        end: None,
        pit: pit::Pit::new(tsc_hz),
        rtc: rtc::Rtc::new(),
        keyboard: kbd::Keyboard::new(),
        keys: given.keys(),
        acpi: acpi::Acpi::new(libfoddi::system::info().tsc_hz),
        reset: false,
        pci,
        nic,
        disk,
        script,
        script_len,
        script_at: 0,
        tsc_hz,
    };
    let (result, m) = run_machine(m, &mut run);
    if let Some(d) = m.disk.as_ref() {
        println!("vm{id}: disk: {} reads, {} writes", d.reads, d.writes);
    }
    save_screen(id, &mut files);
    result
}

/// Writes `v` in decimal into `out`; returns the number of digits.
fn decimal(mut v: u64, out: &mut [u8]) -> usize {
    let mut digits = [0u8; 20];
    let mut n = 0;
    loop {
        digits[n] = b'0' + (v % 10) as u8;
        n += 1;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    let n = n.min(out.len());
    for i in 0..n {
        out[i] = digits[n - 1 - i];
    }
    n
}

/// Counts the lit pixels of the guest's screen and saves it as a PPM
/// picture next to its kernel.
fn save_screen(id: u64, files: &mut Mount) {
    let (w, h) = (FB_WIDTH as usize, FB_HEIGHT as usize);
    // SAFETY: the screen object is mapped at FB_AT (FB_SIZE bytes) and the
    // guest no longer runs.
    let fb = unsafe { core::slice::from_raw_parts(FB_AT as *const u8, w * h * 4) };
    let lit = fb.chunks_exact(4).filter(|p| p[0] | p[1] | p[2] != 0).count();
    let mut buf = [0u8; FOLDER_MAX + 16];
    let path = joined(&mut buf, "screen.ppm");
    let mut file = match files.open(path) {
        Ok(f) => f,
        Err(_) => match files.create(path, false) {
            Ok(f) => f,
            Err(_) => {
                println!("vm{id}: screen {w}x{h}: {lit} pixels lit, not saved");
                return;
            }
        },
    };
    let _ = files.truncate(&mut file, 0);
    let mut saved = true;
    let header = b"P6\n800 600\n255\n";
    let _ = files.write_all(&mut file, 0, header);
    let mut row = [0u8; 800 * 3];
    let mut at = header.len() as u64;
    for y in 0..h {
        for x in 0..w {
            let p = &fb[(y * w + x) * 4..];
            row[x * 3..x * 3 + 3].copy_from_slice(&[p[2], p[1], p[0]]);
        }
        if files.write_all(&mut file, at, &row).is_err() {
            saved = false;
            break;
        }
        at += row.len() as u64;
    }
    files.close(file);
    let note = if saved { "saved in" } else { "could not be saved in" };
    println!("vm{id}: screen {w}x{h}: {lit} pixels lit, {note} {path}");
}

/// 64-bit mode with paging (tables built by `guest::identity_map`) and
/// the given code, data and TSS selectors and GDT.
fn long_mode_state(cs: u16, ds: u16, tr: u16, gdt: u64, gdt_limit: u64) -> vm::SystemState {
    let mut s = vm::SystemState {
        cr0: 0x8001_0031, // PG, WP, NE, ET, PE
        cr3: guest::PML4,
        cr4: 0x20,   // PAE
        efer: 0x500, // LME, LMA
        pat: 0x0007_0406_0007_0406,
        dr7: 0x400,
        gdtr_base: gdt,
        gdtr_limit: gdt_limit,
        ..Default::default()
    };
    s.segments[seg::CS] = Segment::new(cs, 0xa9b, 0xffff_ffff, 0);
    for i in [seg::DS, seg::ES, seg::SS, seg::FS, seg::GS] {
        s.segments[i] = Segment::new(ds, 0xc93, 0xffff_ffff, 0);
    }
    s.segments[seg::TR] = Segment::new(tr, 0x8b, 0x67, 0);
    s.segments[seg::LDTR] = Segment::new(0, 0x82, 0, 0);
    s
}

/// Real mode at the start of the page at `at`, below 1 MiB: how a
/// start-up interrupt leaves a processor (AMD64 APM volume 2, 14.1.3).
fn real_mode_state(at: u64) -> vm::SystemState {
    let mut s = vm::SystemState {
        cr0: 0x6000_0010,
        pat: 0x0007_0406_0007_0406,
        dr7: 0x400,
        gdtr_limit: 0xffff,
        idtr_limit: 0xffff,
        ..Default::default()
    };
    s.segments = [Segment::new(0, 0x93, 0xffff, 0); 8];
    s.segments[seg::CS] = Segment::new((at >> 4) as u16, 0x9b, 0xffff, at);
    s.segments[seg::LDTR] = Segment::new(0, 0x82, 0xffff, 0);
    s.segments[seg::TR] = Segment::new(0, 0x8b, 0xffff, 0);
    s
}
