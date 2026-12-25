//! FoddiOS microkernel.
//!
//! Boot flow (M1): Limine loads the kernel in 64-bit long mode and jumps to
//! [`kmain`]. The kernel brings up its debug outputs (serial port and
//! framebuffer console), prints the boot banner and then either idles or,
//! when started with `selftest`, runs the in-kernel tests.

#![no_std]
#![no_main]

extern crate alloc;

mod acpi;
mod arch;
mod boot;
mod cap;
mod console;
mod diag;
mod efi;
mod futex;
mod hv;
mod initrd;
mod ipc;
mod irq;
mod log;
mod mm;
mod panic;
mod panic_record;
mod power;
mod proc;
mod qemu;
mod random;
mod rtc;
mod sched;
mod selftest;
mod serial;
mod smp;
mod stats;
mod sync;
mod syscall;
mod timer;

use console::Rgb;
use core::sync::atomic::{AtomicBool, Ordering};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

static TEST_MODE: AtomicBool = AtomicBool::new(false);
static CPU_COUNT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(1);

/// Processors the firmware reports (only the boot processor is used so far).
pub fn cpu_count() -> u32 {
    CPU_COUNT.load(Ordering::Relaxed)
}

/// True when the kernel runs under the automated test harness.
pub fn test_mode() -> bool {
    TEST_MODE.load(Ordering::Relaxed)
}

/// Kernel entry point, called by Limine.
#[unsafe(no_mangle)]
extern "C" fn kmain() -> ! {
    serial::init();

    if !boot::base_revision_supported() {
        serial_println!("FoddiOS: the bootloader does not support Limine base revision 6");
        arch::halt_forever();
    }

    let cmdline = boot::cmdline();
    let has_flag = |flag: &str| cmdline.split_whitespace().any(|w| w == flag);
    TEST_MODE.store(
        ["selftest", "panictest", "divtest", "pftest", "stacktest", "smaptest", "usertest"]
            .iter()
            .any(|f| has_flag(f)),
        Ordering::Relaxed,
    );

    let com2 = has_flag("com2") && serial::mirror_to_com2();
    let fb = console::init();
    print_banner();

    if let Some(info) = boot::BOOTLOADER_INFO.response() {
        log::ok(format_args!("Booted by {} {}", info.name(), info.version()));
    }
    if com2 {
        log::ok(format_args!("Log also on COM2 (serial console of the server's management card)"));
    } else if has_flag("com2") {
        log::ok(format_args!("No serial port at COM2: the log stays on COM1"));
    }
    match fb {
        Some((w, h)) => log::ok(format_args!("Framebuffer console {w}x{h}")),
        None => log::warn(format_args!("No usable framebuffer, serial output only")),
    }
    log::ok(format_args!("Command line: \"{cmdline}\""));

    arch::init_cpu();
    log::ok(format_args!("GDT, TSS and IDT loaded"));
    arch::interrupts::init();
    log::ok(format_args!("Exceptions handled, legacy PIC remapped and masked"));

    let mem = mm::init();
    log::ok(format_args!(
        "Memory: {} MiB usable, {} free frames, heap {} KiB",
        mem.usable_bytes / (1024 * 1024),
        mem.free_frames,
        mm::heap::mapped_bytes() / 1024
    ));
    let apic_hz = arch::interrupts::start_timer(has_flag("nopit"), has_flag("x2apic"));
    log::ok(format_args!(
        "Local APIC {}{} timer at {} Hz (bus {} MHz), calibrated from {}",
        arch::apic::id(),
        if arch::apic::x2apic() { " (x2APIC mode)" } else { "" },
        arch::interrupts::TICK_HZ,
        apic_hz / 1_000_000,
        arch::apic::calibration_source()
    ));
    let uptime = arch::interrupts::ticks() * 1000 / arch::interrupts::TICK_HZ as u64;
    let now = rtc::init(uptime);
    let days = now / 86_400;
    log::ok(format_args!(
        "Real-time clock: day {days} since 1970, {:02}:{:02} UTC",
        now % 86_400 / 3600,
        now % 3600 / 60
    ));
    let sources = random::init(now);
    log::ok(format_args!("Random numbers seeded from {sources}"));
    hv::init();
    sched::init();
    log::ok(format_args!(
        "Scheduler started ({} ms time slice)",
        sched::QUANTUM_TICKS * 1000 / arch::interrupts::TICK_HZ
    ));

    // Off by default until the vector-register check seen once on two
    // processors is explained (ADR-0141): `smp` turns it on, `nosmp` wins.
    let scheduling = has_flag("smp") && !has_flag("nosmp");
    let (online, all) = smp::start(scheduling);
    if all > 1 && scheduling {
        log::ok(format_args!("Processors: {online} of {all} started, all of them run threads"));
    } else if all > 1 {
        let why = if has_flag("nosmp") { "nosmp" } else { "smp turns them on" };
        log::ok(format_args!("Processors: {online} of {all} started; the others wait ({why})"));
    }

    if has_flag("panicrecord") {
        // The first start panics and halts; the test resets the machine, and
        // the second one must find the record (ADR-0088).
        if mem.panic_record {
            serial_println!("panic record test: found");
            qemu::exit(qemu::ExitCode::Success);
        }
        panic!("panic record test");
    }
    if has_flag("panictest") {
        panic!("panic test requested on the command line");
    }
    if has_flag("divtest") {
        // Divide by a value the compiler cannot see is zero.
        let zero = core::hint::black_box(0u64);
        let _ = core::hint::black_box(divide(1, zero));
    }
    if has_flag("pftest") {
        // Read from an address that is guaranteed to be unmapped.
        // SAFETY: deliberately invalid; the page-fault handler panics.
        let _ = unsafe { core::ptr::read_volatile(0xffff_e000_dead_0000 as *const u64) };
    }
    if has_flag("smaptest") {
        // Read a user page from the kernel: with SMAP on this must fault.
        const VIRT: u64 = 0x4000_0000;
        let phys = mm::frame::alloc_zeroed().expect("smaptest: no memory");
        let flags = mm::paging::Flags::PRESENT.union(mm::paging::Flags::USER);
        mm::paging::map(VIRT, phys, flags).expect("smaptest: cannot map");
        // SAFETY: deliberately touches user memory; the page-fault handler
        // panics when SMAP works.
        let _ = unsafe { core::ptr::read_volatile(VIRT as *const u64) };
        panic!("SMAP test: the kernel could read a user page");
    }
    if has_flag("stacktest") {
        // Unbounded recursion in a thread must hit the stack guard page.
        let t = sched::spawn("overflow", sched::Priority::Normal, || {
            recurse(0);
        });
        sched::join(t);
    }
    if has_flag("selftest") {
        selftest::run_all();
    }

    demo_threads();

    let madt = acpi::madt().expect("ACPI MADT not found");
    arch::ioapic::init(&madt.io_apics, &madt.overrides);
    log::ok(format_args!(
        "ACPI: {} I/O APIC(s), {} interrupt override(s)",
        madt.io_apics.len(),
        madt.overrides.len()
    ));
    CPU_COUNT.store(madt.cpus.max(1), Ordering::Relaxed);
    let brand = arch::cpu::brand();
    let brand_len = brand.iter().position(|&b| b == 0).unwrap_or(brand.len());
    log::ok(format_args!(
        "Processor: {} ({} detected{})",
        core::str::from_utf8(&brand[..brand_len]).unwrap_or("?"),
        madt.cpus.max(1),
        if arch::cpu::in_virtual_machine() { ", virtual machine" } else { "" }
    ));
    log::ok(format_args!("Registers for programs: {}", arch::fpu::describe()));
    let p = arch::cpu::protections();
    let on: alloc::vec::Vec<&str> = [(p.smep, "SMEP"), (p.smap, "SMAP"), (p.umip, "UMIP")]
        .iter()
        .filter(|x| x.0)
        .map(|x| x.1)
        .collect();
    log::ok(format_args!(
        "Kernel protections: {}",
        if on.is_empty() {
            alloc::string::String::from("none (not supported by this processor)")
        } else {
            on.join(", ")
        }
    ));
    match power::init() {
        Some(f) => log::ok(format_args!(
            "ACPI power: power off {}, restart {}",
            if f.s5.is_some() && f.pm1a_control != 0 { "through S5" } else { "not available" },
            if f.reset.is_some() {
                "through the reset register"
            } else {
                "through the keyboard controller"
            }
        )),
        None => log::warn(format_args!("ACPI power: no FADT, power off is not available")),
    }
    if power::init_button() {
        log::ok(format_args!("ACPI power button: ready"));
    } else {
        log::warn(format_args!("ACPI power button: none (no fixed power button in the FADT)"));
    }
    match efi::init() {
        efi::Firmware::Bios => log::ok(format_args!("Firmware: BIOS")),
        efi::Firmware::Uefi { regions } => {
            log::ok(format_args!("Firmware: UEFI, {regions} runtime region(s)"))
        }
        efi::Firmware::NoServices => {
            log::warn(format_args!("Firmware: UEFI without usable runtime services"))
        }
    }
    if has_flag("reboottest") {
        power::reboot();
    }

    let files = initrd::entries().count();
    if files == 0 {
        log::warn(format_args!("No initrd: no user programs to start"));
    } else {
        log::ok(format_args!("Initrd with {files} files"));
    }
    if has_flag("usertest") {
        run_user_tests();
    }
    if has_flag("ipctest") {
        run_ipc_test();
    }
    if has_flag("vmtest") {
        run_vm_test();
    }
    // Installed systems boot with "slot=a" or "slot=b" (the system copy
    // they run from); the ISO has neither.
    let slot = match cmdline.split_whitespace().find_map(|w| w.strip_prefix("slot=")) {
        Some("a") => 1,
        Some("b") => 2,
        _ => 0,
    };
    // "updatetest": the boot tests' update server and key. "textmode":
    // no desktop, the log stays on the screen (the hardware report for
    // machines where the desktop cannot be used yet). "readonlydisks": the
    // hardware test session, the internal disks are read only (ADR-0049).
    // "winappstest": real open-source Windows programs (ADR-0086).
    // "soundtest": the desktop's sound controls (ADR-0090).
    // "wifitest": Wi-Fi with a stand-in card (ADR-0097).
    // The thread dump on an NMI (QEMU monitor `nmi`), see `diag`.
    diag::start();
    start_init(
        has_flag("crashtest"),
        has_flag("nettest"),
        slot | (has_flag("updatetest") as u64) << 2
            | (has_flag("textmode") as u64) << 3
            | (has_flag("vmnettest") as u64) << 4
            | (has_flag("net6test") as u64) << 5
            | (has_flag("healthtest") as u64) << 6
            | (has_flag("server") as u64) << 7
            | (has_flag("vmlinuxtest") as u64) << 8
            | (has_flag("vmmdtest") as u64) << 9
            | (has_flag("readonlydisks") as u64) << 10
            | (has_flag("audiotest") as u64) << 11
            | (has_flag("winappstest") as u64) << 12
            | (has_flag("soundtest") as u64) << 13
            | (has_flag("wifitest") as u64) << 14,
    );

    kprintln!();
    kprintln!("FoddiOS M17: kernel boot complete.");
    // Nothing left for the boot thread: the idle thread takes over.
    sched::exit();
}

/// Starts `init` with the root capabilities: the devices it may hand out to
/// drivers and servers. From here on userspace runs the system.
///
/// Capabilities given to init (see `userland/init`):
/// 0 framebuffer memory, 1 keyboard I/O ports, 2 keyboard IRQ,
/// 3 PCI configuration ports, 4 all I/O ports (for `devmgr` to hand out
/// device ranges), 5 the initrd (read-only memory), 6 MSI allocation,
/// 7 device memory (MMIO) creation, 8 mouse IRQ, 9 system control (process
/// list, ending processes, priorities, power), 10 the right to create
/// virtual machines (ADR-0015). Start arguments: framebuffer width, height,
/// pitch and colour shifts, or zeros without a framebuffer. Bit 63 of the
/// last argument asks init to run the driver crash test, bit 62 the local
/// network test; bits 60-61 give the system slot (0 live from the ISO,
/// 1 slot A, 2 slot B of an installed system), bit 59 the update test,
/// bit 58 text mode, bit 57 the virtual machine network test, bit 56 the
/// IPv6-only network test, bit 55 the health test, bit 54 the server console, bit 53 the Linux VM test, bit 52 read-only disks,
/// bit 47 the Wi-Fi test.
fn start_init(crash_test: bool, net_test: bool, slot_flags: u64) {
    use alloc::sync::Arc;
    use cap::{Capability, Object, Rights};

    let fb = console::framebuffer_info();
    let framebuffer = match &fb {
        Some(fb) => {
            Object::Memory(Arc::new(mm::memobj::MemoryObject::framebuffer(fb.phys, fb.size)))
        }
        // A one-page placeholder keeps the handle numbers stable.
        None => Object::Memory(Arc::new(mm::memobj::MemoryObject::new(4096).unwrap())),
    };
    let (gsi, flags) = arch::ioapic::isa_to_gsi(1);
    arch::ioapic::route(gsi, flags, arch::apic::id());
    let (mouse_gsi, mouse_flags) = arch::ioapic::isa_to_gsi(12);
    arch::ioapic::route(mouse_gsi, mouse_flags, arch::apic::id());
    let caps = alloc::vec![
        Capability::new(framebuffer, Rights::ALL),
        Capability::new(Object::IoPorts { base: 0x60, count: 5 }, Rights::ALL),
        Capability::new(Object::Irq(gsi), Rights::ALL),
        Capability::new(Object::IoPorts { base: 0xcf8, count: 8 }, Rights::ALL),
        Capability::new(Object::IoPorts { base: 0, count: 0xffff }, Rights::ALL),
        Capability::new(initrd_memory(), Rights::READ.union(Rights::GRANT)),
        Capability::new(Object::IrqControl, Rights::ALL),
        Capability::new(Object::DeviceMemory, Rights::ALL),
        Capability::new(Object::Irq(mouse_gsi), Rights::ALL),
        Capability::new(Object::System, Rights::ALL),
        Capability::new(Object::Hypervisor, Rights::ALL),
    ];
    let text_mode = slot_flags >> 3 & 1 != 0;
    // In text mode init is told there is no screen: the kernel keeps it.
    let mut args = match fb {
        Some(fb) if !text_mode => [fb.width, fb.height, fb.pitch, fb.shifts],
        _ => [0; 4],
    };
    if crash_test {
        args[3] |= 1 << 63;
    }
    if net_test {
        args[3] |= 1 << 62;
    }
    // Slot in bits 60-61, the update test flag (bit 2 of slot_flags) in
    // 59, text mode (bit 3) in 58, the VM network test (bit 4) in 57, the
    // IPv6-only network test (bit 5) in 56, the health test (bit 6) in 55,
    // the server console (bit 7) in 54, the Linux VM test (bit 8) in 53,
    // the VM manager test (bit 9) in 52, read-only disks (bit 10) in 51,
    // the sound test (bit 11) in 50, the real Windows programs test
    // (bit 12) in 49, the sound controls test (bit 13) in 48, the Wi-Fi
    // test (bit 14) in 47.
    args[3] |= (slot_flags & 3) << 60
        | (slot_flags >> 2 & 1) << 59
        | (slot_flags >> 3 & 1) << 58
        | (slot_flags >> 4 & 1) << 57
        | (slot_flags >> 5 & 1) << 56
        | (slot_flags >> 6 & 1) << 55
        | (slot_flags >> 7 & 1) << 54
        | (slot_flags >> 8 & 1) << 53
        | (slot_flags >> 9 & 1) << 52
        | (slot_flags >> 10 & 1) << 51
        | (slot_flags >> 11 & 1) << 50
        | (slot_flags >> 12 & 1) << 49
        | (slot_flags >> 13 & 1) << 48
        | (slot_flags >> 14 & 1) << 47;
    match proc::spawn_from_initrd_with("init", caps, args) {
        Ok((pid, _)) if text_mode => {
            log::ok(format_args!("Started init (pid {pid}); text mode, the log stays on screen"));
        }
        Ok((pid, _)) => {
            log::ok(format_args!("Started init (pid {pid}); handing the screen over to userspace"));
            console::hand_off();
        }
        Err(e) => log::warn(format_args!("Cannot start init: {e}")),
    }
}

/// The initrd as a read-only memory object, for the `initfs` server. The
/// object size is rounded up to whole pages; the archive's own end-of-archive
/// blocks mark where the data stops.
fn initrd_memory() -> cap::Object {
    use alloc::sync::Arc;
    use mm::memobj::MemoryObject;
    let obj = match initrd::archive() {
        Some(data) => {
            MemoryObject::physical(mm::virt_to_phys(data.as_ptr() as u64), data.len() as u64)
        }
        None => MemoryObject::new(4096).unwrap(),
    };
    cap::Object::Memory(Arc::new(obj))
}

/// Runs user programs that try to break isolation; each must be stopped
/// without harming the kernel.
fn run_user_tests() {
    for name in ["fault", "peek-kernel", "bad-syscall", "hog", "threads"] {
        match proc::spawn_from_initrd(name) {
            Ok((_, tid)) => sched::join(tid),
            Err(e) => panic!("cannot start user test {name}: {e}"),
        }
    }
    // `threads` ends with a thread still waiting: it must be gone too.
    sched::sleep_ms(100);
    let left = sched::threads().iter().filter(|t| t.name == "user").count();
    assert!(left == 0, "{left} user thread(s) survived their process");
    kprintln!("user tests done, kernel still alive");
    qemu::exit(qemu::ExitCode::Success);
}

/// Starts an IPC server and client connected by one endpoint: the server
/// may only receive on it, the client may only call it.
fn run_ipc_test() {
    use alloc::sync::Arc;
    use cap::{Capability, Object, Rights};
    let ep = Arc::new(ipc::Endpoint::new());
    let server_cap = Capability::new(Object::Endpoint(ep.clone(), 0), Rights::RECV);
    let client_cap = Capability::new(Object::Endpoint(ep, 0), Rights::SEND);
    let server = proc::spawn_from_initrd_with("ipc-server", alloc::vec![server_cap], [0; 4])
        .expect("ipc-server");
    let client = proc::spawn_from_initrd_with("ipc-client", alloc::vec![client_cap], [0; 4])
        .expect("ipc-client");
    sched::join(client.1);
    sched::join(server.1);
    kprintln!("ipc test done");
    qemu::exit(qemu::ExitCode::Success);
}

/// Runs `vm-check`, a minimal virtual machine monitor, with the right to
/// create virtual machines.
fn run_vm_test() {
    use cap::{Capability, Object, Rights};
    let hv_cap = Capability::new(Object::Hypervisor, Rights::ALL);
    let (_, tid) =
        proc::spawn_from_initrd_with("vm-check", alloc::vec![hv_cap], [0; 4]).expect("vm-check");
    sched::join(tid);
    kprintln!("vm test done");
    qemu::exit(qemu::ExitCode::Success);
}

/// Two threads taking turns, to show the scheduler at work on screen.
fn demo_threads() {
    let a = sched::spawn("demo-a", sched::Priority::Normal, || {
        for i in 1..=3 {
            kprintln!("  [thread A] step {i}");
            sched::sleep_ms(100);
        }
    });
    sched::sleep_ms(50);
    let b = sched::spawn("demo-b", sched::Priority::Normal, || {
        for i in 1..=3 {
            kprintln!("  [thread B] step {i}");
            sched::sleep_ms(100);
        }
    });
    sched::join(a);
    sched::join(b);
}

/// Recursion that never ends, used by the stack-overflow test.
#[allow(unconditional_recursion)]
fn recurse(depth: u64) -> u64 {
    let buffer = core::hint::black_box([depth; 64]);
    recurse(depth + 1) + buffer[0]
}

/// Raw `div` instruction, so that a zero divisor raises the CPU exception
/// instead of a Rust panic.
fn divide(a: u64, b: u64) -> u64 {
    let quotient: u64;
    // SAFETY: `div` only touches the named registers; a zero divisor raises
    // #DE, which the kernel handles.
    unsafe {
        core::arch::asm!("div {b}", b = in(reg) b, inout("rax") a => quotient, inout("rdx") 0u64 => _,
            options(nomem, nostack));
    }
    quotient
}

fn print_banner() {
    console::with(|c| c.set_fg(Rgb::ACCENT));
    kprintln!();
    kprintln!("  FoddiOS {VERSION}");
    console::with(|c| c.set_fg(Rgb::GREY));
    kprintln!("  A microkernel operating system written from scratch");
    console::with(|c| c.set_fg(Rgb::WHITE));
    kprintln!();
}
