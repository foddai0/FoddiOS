//! In-kernel self tests, run when the kernel command line contains `selftest`.
//!
//! Each test is a plain function that panics on failure. The test ISO boots
//! with `selftest` and `tools/qemu-test.sh` checks for "ALL TESTS PASSED".

use crate::qemu::{ExitCode, exit};

pub struct Test {
    pub name: &'static str,
    pub run: fn(),
}

/// All self tests, grouped by subsystem.
const TESTS: &[Test] = &[
    Test { name: "sync::spinlock_basic", run: tests::spinlock_basic },
    Test { name: "console::glyph_lookup", run: tests::glyph_lookup },
    Test { name: "console::write_and_scroll", run: tests::console_write_and_scroll },
    Test { name: "interrupts::breakpoint_resumes", run: tests::breakpoint_resumes },
    Test { name: "interrupts::timer_ticks", run: tests::timer_ticks },
    Test { name: "mm::frame_alloc_free", run: tests::frame_alloc_free },
    Test { name: "mm::map_translate_unmap", run: tests::map_translate_unmap },
    Test { name: "mm::heap_box_vec_string", run: tests::heap_box_vec_string },
    Test { name: "mm::heap_fragmentation", run: tests::heap_fragmentation },
    Test { name: "mm::heap_alignment", run: tests::heap_alignment },
    Test { name: "sched::preemption_interleaves", run: tests::preemption_interleaves },
    Test { name: "sched::sleep_duration", run: tests::sleep_duration },
    Test { name: "sched::yield_ping_pong", run: tests::yield_ping_pong },
    Test { name: "sched::priority_runs_first", run: tests::priority_runs_first },
    Test { name: "sched::many_threads_and_reaping", run: tests::many_threads_and_reaping },
    Test { name: "sched::sse_state_per_thread", run: tests::sse_state_per_thread },
    Test { name: "initrd::parse", run: tests::initrd_parse },
    Test { name: "proc::address_space_isolation", run: tests::address_space_isolation },
    Test { name: "proc::spawn_and_free", run: tests::process_spawn_and_free },
    Test { name: "proc::kill_computing_and_waiting", run: tests::process_kill },
    Test { name: "mm::user_memory_reserve", run: tests::user_memory_reserve },
    Test { name: "mm::memory_object_unmap", run: tests::memory_object_unmap },
    Test { name: "ipc::call_without_receiver_fails", run: tests::ipc_orphaned_callers },
    Test { name: "acpi::s5_package", run: tests::acpi_s5_package },
    Test { name: "cap::io_ports_narrow", run: tests::io_ports_narrow },
    Test { name: "cpu::identification_and_tsc", run: tests::cpu_identification },
    Test { name: "efi::fault_recovery", run: tests::efi_fault_recovery },
    Test { name: "serial::log_ring", run: tests::log_ring },
    Test { name: "smp::threads_on_several_processors", run: tests::threads_on_several_processors },
    Test { name: "smp::parallel_speed", run: tests::parallel_speed },
    Test {
        name: "smp::vector_registers_follow_threads",
        run: tests::vector_registers_follow_threads,
    },
];

pub fn run_all() -> ! {
    crate::kprintln!("Running {} self tests", TESTS.len());
    for test in TESTS {
        crate::kprint!("test {} ... ", test.name);
        (test.run)();
        crate::kprintln!("ok");
    }
    crate::kprintln!("ALL TESTS PASSED");
    exit(ExitCode::Success);
    crate::arch::halt_forever();
}

mod tests {
    /// What is printed is kept in the log ring, can be read back from any
    /// position, and the oldest bytes give way once it is full.
    pub fn log_ring() {
        use crate::serial::{RING_SIZE, SERIAL};
        let before = SERIAL.lock().read_log(u64::MAX, &mut []).0;
        crate::kprint!("[log ring check]");
        let mut out = [0u8; 16];
        let (start, n) = SERIAL.lock().read_log(before, &mut out);
        assert_eq!((start, n), (before, 16));
        assert_eq!(&out, b"[log ring check]");
        // Reading from 0 after more than a ring's worth starts at the oldest byte kept.
        for _ in 0..(RING_SIZE / 64 + 1) {
            crate::serial_println!("{:63}", "");
        }
        let end = SERIAL.lock().read_log(u64::MAX, &mut []).0;
        let (oldest, _) = SERIAL.lock().read_log(0, &mut out);
        assert_eq!(oldest, end - RING_SIZE as u64);
    }

    use crate::mm::{self, frame, heap, paging};
    use crate::sync::SpinLock;
    use alloc::boxed::Box;
    use alloc::string::String;
    use alloc::vec::Vec;

    use crate::sched::{self, Priority};
    use alloc::sync::Arc;
    use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    /// Two busy threads that never yield must both make progress: only
    /// timer preemption can make that happen.
    pub fn preemption_interleaves() {
        let stop = Arc::new(AtomicBool::new(false));
        let counters = Arc::new([AtomicU64::new(0), AtomicU64::new(0)]);
        let mut ids = Vec::new();
        for i in 0..2 {
            let (stop, counters) = (stop.clone(), counters.clone());
            ids.push(sched::spawn("spinner", Priority::Normal, move || {
                while !stop.load(Ordering::Relaxed) {
                    counters[i].fetch_add(1, Ordering::Relaxed);
                }
            }));
        }
        sched::sleep_ms(200);
        stop.store(true, Ordering::Relaxed);
        for id in ids {
            sched::join(id);
        }
        let (a, b) = (counters[0].load(Ordering::Relaxed), counters[1].load(Ordering::Relaxed));
        assert!(a > 0 && b > 0, "a thread starved: {a} / {b}");
        let names: Vec<_> = sched::threads().iter().map(|t| t.name).collect();
        assert!(!names.contains(&"spinner"), "exited threads still listed");
    }

    /// Two threads keep different values in XMM0 and MXCSR across many
    /// switches (the Windows subsystem runs SSE code in user programs).
    pub fn sse_state_per_thread() {
        fn set(value: u64, mxcsr: u32) {
            // SAFETY: SSE is enabled at boot; only XMM0 and MXCSR change, and
            // the kernel itself never uses them.
            unsafe {
                core::arch::asm!("movq xmm0, {v}", "ldmxcsr [{m}]", v = in(reg) value,
                    m = in(reg) &mxcsr, out("xmm0") _, options(nostack));
            }
        }
        fn get() -> (u64, u32) {
            let value: u64;
            let mut mxcsr = 0u32;
            // SAFETY: as in `set`; reads only.
            unsafe {
                core::arch::asm!("movq {v}, xmm0", "stmxcsr [{m}]", v = out(reg) value,
                    m = in(reg) &mut mxcsr, options(nostack));
            }
            (value, mxcsr)
        }
        let other = sched::spawn("sse", Priority::Normal, || {
            set(0x1111_2222_3333_4444, 0x1f80);
            for _ in 0..50 {
                sched::yield_now();
                assert_eq!(get(), (0x1111_2222_3333_4444, 0x1f80), "SSE state lost");
            }
        });
        // Round toward zero (RC = 11b) in this thread only.
        set(0x5555_6666_7777_8888, 0x7f80);
        for _ in 0..50 {
            sched::yield_now();
            assert_eq!(get(), (0x5555_6666_7777_8888, 0x7f80), "SSE state lost");
        }
        sched::join(other);
        set(0, 0x1f80);
    }

    /// A call waiting on an endpoint whose last RECV capability goes away
    /// fails with `PeerGone`, and so does any later call (ADR-0028).
    pub fn ipc_orphaned_callers() {
        use crate::cap::{Capability, Object, Rights};
        use crate::ipc::{Endpoint, IpcError, MESSAGE_WORDS, Message};
        let message = || Message { label: 1, data: [0; MESSAGE_WORDS], cap: None, badge: 0 };
        let ep = Arc::new(Endpoint::new());
        let server = Capability::new(Object::Endpoint(ep.clone(), 0), Rights::ALL);
        let copy = server.clone();
        let failed = Arc::new(AtomicBool::new(false));
        let caller = {
            let (ep, failed) = (ep.clone(), failed.clone());
            sched::spawn("caller", Priority::Normal, move || {
                let r = ep.call(message());
                failed.store(r.err() == Some(IpcError::PeerGone), Ordering::SeqCst);
            })
        };
        sched::sleep_ms(30);
        drop(server);
        sched::sleep_ms(30);
        assert!(!failed.load(Ordering::SeqCst), "a RECV capability is still held");
        drop(copy);
        sched::join(caller);
        assert!(failed.load(Ordering::SeqCst), "the waiting call did not fail");
        assert!(ep.call(message()).err() == Some(IpcError::PeerGone));
    }

    pub fn sleep_duration() {
        use crate::arch::interrupts::ticks;
        let start = ticks();
        sched::sleep_ms(100);
        let elapsed = ticks() - start;
        assert!((10..=25).contains(&elapsed), "slept {elapsed} ticks instead of ~10");
    }

    pub fn yield_ping_pong() {
        let turn = Arc::new(AtomicU64::new(0));
        let other = {
            let turn = turn.clone();
            sched::spawn("pong", Priority::Normal, move || {
                for i in 0..100 {
                    while turn.load(Ordering::Acquire) != i * 2 + 1 {
                        sched::yield_now();
                    }
                    turn.store(i * 2 + 2, Ordering::Release);
                }
            })
        };
        for i in 0..100 {
            while turn.load(Ordering::Acquire) != i * 2 {
                sched::yield_now();
            }
            turn.store(i * 2 + 1, Ordering::Release);
        }
        sched::join(other);
        assert_eq!(turn.load(Ordering::Relaxed), 200);
    }

    pub fn priority_runs_first() {
        let order = Arc::new(AtomicU64::new(0));
        let low_saw = Arc::new(AtomicU64::new(0));
        let me = sched::current();
        // All three on this processor: with several, an idle one would run
        // the low-priority thread at once.
        let here = sched::this_cpu();
        sched::pin_current(here);
        let low = {
            let (order, low_saw) = (order.clone(), low_saw.clone());
            sched::spawn_pinned("low", Priority::Low, here, move || {
                low_saw.store(order.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            })
        };
        // A high-priority thread preempts us immediately and runs first.
        let high = {
            let order = order.clone();
            sched::spawn_pinned("high", Priority::High, here, move || {
                order.fetch_add(1, Ordering::SeqCst);
            })
        };
        assert_eq!(order.load(Ordering::SeqCst), 1, "high-priority thread did not run first");
        assert_eq!(sched::current(), me);
        sched::join(high);
        sched::join(low); // Low only runs while we sleep in `join`.
        assert_eq!(low_saw.load(Ordering::SeqCst), 2);
        sched::unpin_current();
    }

    pub fn many_threads_and_reaping() {
        let free_before = frame::free_count();
        let done = Arc::new(AtomicU64::new(0));
        for _round in 0..3 {
            let ids: Vec<_> = (0..40)
                .map(|_| {
                    let done = done.clone();
                    sched::spawn("worker", Priority::Normal, move || {
                        done.fetch_add(1, Ordering::Relaxed);
                    })
                })
                .collect();
            for id in ids {
                sched::join(id);
            }
        }
        assert_eq!(done.load(Ordering::Relaxed), 120);
        // Stacks are reused, so memory use must not grow with every round.
        sched::spawn("reaper-trigger", Priority::Normal, || {});
        let used = free_before.saturating_sub(frame::free_count());
        assert!(used < 2 * 1024, "kernel stacks leaked: {used} frames in use");
    }

    pub fn initrd_parse() {
        let names: Vec<_> = crate::initrd::entries().map(|e| e.name).collect();
        assert!(names.contains(&"init"), "init missing from initrd: {names:?}");
        let init = crate::initrd::find("init").unwrap();
        assert_eq!(&init[..4], b"\x7fELF");
        assert!(crate::initrd::find("does-not-exist").is_none());
    }

    pub fn address_space_isolation() {
        const VIRT: u64 = 0x1000_0000;
        let a = paging::new_root().unwrap();
        let b = paging::new_root().unwrap();
        let frame_a = frame::alloc_zeroed().unwrap();
        let user = paging::Flags::PRESENT.union(paging::Flags::USER).union(paging::Flags::WRITABLE);
        paging::map_in(a, VIRT, frame_a, user).unwrap();
        assert_eq!(paging::translate_in(a, VIRT).map(|(p, _)| p), Some(frame_a));
        assert!(paging::translate_in(b, VIRT).is_none(), "user mapping leaked to another space");
        // The kernel half is shared, but never user-accessible.
        let (_, kflags) =
            paging::translate_in(b, 0xffff_ffff_8000_0000).expect("kernel not mapped");
        assert!(!kflags.contains(paging::Flags::USER), "kernel memory is user-accessible");
        let before = frame::free_count();
        // SAFETY: neither root is loaded in CR3.
        unsafe {
            paging::free_root(a);
            paging::free_root(b);
        }
        assert!(frame::free_count() > before, "address space memory not freed");
    }

    pub fn process_spawn_and_free() {
        // bad-syscall exits immediately; start it repeatedly and check that
        // processes give back their memory.
        let warmup = crate::proc::spawn_from_initrd("bad-syscall").expect("spawn failed");
        sched::join(warmup.1);
        sched::spawn("reaper-trigger", Priority::Normal, || {});
        let before = frame::free_count();
        for _ in 0..20 {
            let (_, tid) = crate::proc::spawn_from_initrd("bad-syscall").expect("spawn failed");
            sched::join(tid);
        }
        sched::spawn("reaper-trigger", Priority::Normal, || {});
        let leaked = before.saturating_sub(frame::free_count());
        assert!(leaked < 64, "processes leaked {leaked} frames");
    }

    /// `proc::kill` must end a process that computes without pause and one
    /// that waits in the kernel, and both must give their memory back.
    pub fn process_kill() {
        use crate::proc;
        sched::spawn("reaper-trigger", Priority::Normal, || {});
        let before = frame::free_count();
        for waiting in [0u64, 1] {
            let image = crate::initrd::find("spin").expect("spin is not in the initrd");
            let (pid, tid, status) =
                proc::spawn_with_status("spin", image, Vec::new(), [waiting, 0, 0, 0])
                    .expect("spawn failed");
            sched::sleep_ms(60);
            assert!(status.exit_code().is_none(), "spin ended by itself");
            let process = proc::find(pid).expect("spin is not in the process table");
            if waiting == 0 {
                assert!(process.cpu_tsc.load(Ordering::Relaxed) > 0, "no CPU time accounted");
            }
            assert!(process.memory_bytes() > 0);
            drop(process);
            assert!(proc::kill(pid));
            sched::join(tid);
            assert_eq!(status.exit_code(), Some(proc::KILLED));
            // The idle thread frees it once the processor is free.
            sched::sleep_ms(30);
            assert!(proc::find(pid).is_none(), "ended process still in the table");
        }
        assert!(!proc::kill(u64::MAX), "ending an unknown process must fail");
        sched::spawn("reaper-trigger", Priority::Normal, || {});
        let leaked = before.saturating_sub(frame::free_count());
        assert!(leaked < 64, "ended processes leaked {leaked} frames");
    }

    /// User requests stop before memory runs out: the last frames stay
    /// with the kernel.
    pub fn user_memory_reserve() {
        settle_frames();
        use crate::mm::memobj::MemoryObject;
        assert!(frame::user_may_take(1));
        assert!(!frame::user_may_take(frame::free_count()), "no reserve kept");
        assert!(!frame::user_may_take(usize::MAX));
        // Take 16 MiB objects until the allocator refuses: the kernel must
        // still have room afterwards, and everything must come back.
        let before = frame::free_count();
        let mut objects = Vec::new();
        while let Some(o) = MemoryObject::new(16 << 20) {
            objects.push(o);
            assert!(objects.len() < 4096, "memory objects never run out");
        }
        assert!(frame::free_count() >= 256, "the reserve was handed out");
        let stack = mm::stack::KernelStack::new().expect("no memory left for the kernel");
        drop(stack);
        drop(objects);
        assert_eq!(frame::free_count(), before);
    }

    /// A memory object mapped into an address space and unmapped again
    /// leaves no page behind.
    pub fn memory_object_unmap() {
        use crate::mm::memobj::MemoryObject;
        const VIRT: u64 = 0x5000_0000;
        let root = paging::new_root().expect("out of frames");
        let obj = MemoryObject::new(3 * mm::PAGE_SIZE).expect("out of frames");
        let flags = paging::Flags::PRESENT.union(paging::Flags::USER);
        obj.map_into(root, VIRT, flags).expect("map failed");
        assert!(paging::translate_in(root, VIRT + 2 * mm::PAGE_SIZE).is_some());
        obj.unmap_from(root, VIRT, obj.pages());
        for i in 0..3 {
            assert!(paging::translate_in(root, VIRT + i * mm::PAGE_SIZE).is_none());
        }
        // SAFETY: `root` was never loaded and is not used again.
        unsafe { paging::free_root(root) };
    }

    /// Narrowing an I/O port range keeps the result inside the original:
    /// sums that would wrap and values beyond the 16-bit port space fail.
    pub fn io_ports_narrow() {
        use crate::cap::narrow_io_ports;
        assert_eq!(narrow_io_ports(0x100, 0x20, 0x108, 8), Some((0x108, 8)));
        assert_eq!(narrow_io_ports(0x100, 0x20, 0x100, 0x20), Some((0x100, 0x20)));
        assert_eq!(narrow_io_ports(0x100, 0x20, 0x100, 0), None);
        assert_eq!(narrow_io_ports(0x100, 0x20, 0xff, 2), None);
        assert_eq!(narrow_io_ports(0x100, 0x20, 0x110, 0x11), None);
        assert_eq!(narrow_io_ports(0x100, 0x20, 0x108, u64::MAX), None);
        assert_eq!(narrow_io_ports(0x100, 0x20, u64::MAX, 2), None);
        assert_eq!(narrow_io_ports(0x100, 0x20, 0x1_0108, 8), None);
        assert_eq!(narrow_io_ports(0x100, 0x20, 0x108, 0x1_0008), None);
        assert_eq!(narrow_io_ports(0, 0xffff, 0x400, 8), Some((0x400, 8)));
        assert_eq!(narrow_io_ports(0, 0xffff, 0xfff8, 0x10), None);
    }

    /// The `_S5_` package is found in the forms firmware uses.
    pub fn acpi_s5_package() {
        use crate::acpi::find_s5;
        // Name(_S5_, Package(4){0x05, 0x05, Zero, Zero}) as VirtualBox has it.
        let vbox = [0x08, b'_', b'S', b'5', b'_', 0x12, 0x08, 0x04, 0x0a, 5, 0x0a, 5, 0, 0];
        assert_eq!(find_s5(&vbox), Some((5, 5)));
        // Name(\_S5_, Package(4){Zero, Zero, Zero, Zero}) as QEMU has it,
        // after an unrelated mention of the name.
        let qemu = [
            b'_', b'S', b'5', b'_', 0x00, 0x08, b'\\', b'_', b'S', b'5', b'_', 0x12, 0x06, 0x04,
            0x00, 0x00, 0x00, 0x00,
        ];
        assert_eq!(find_s5(&qemu), Some((0, 0)));
        // Package(2){One, 0x07}.
        let short = [0x08, b'_', b'S', b'5', b'_', 0x12, 0x05, 0x02, 0x01, 0x0a, 7];
        assert_eq!(find_s5(&short), Some((1, 7)));
        assert_eq!(find_s5(b"no sleep states here"), None);
        assert_eq!(find_s5(&[0x08, b'_', b'S', b'5', b'_', 0x12]), None);
    }

    /// An exception inside a firmware call ends the call, not the system.
    pub fn efi_fault_recovery() {
        for _ in 0..3 {
            assert!(crate::efi::fault_test());
        }
        // BootCurrent is never written.
        assert!(crate::efi::set(crate::efi::BOOT_CURRENT, &[1, 0]).is_err());
    }

    pub fn cpu_identification() {
        use crate::arch::cpu;
        assert!(cpu::vendor().iter().all(|b| b.is_ascii_graphic()), "bad CPUID vendor");
        assert!(cpu::tsc_hz() > 1_000_000, "the time-stamp counter was not calibrated");
        let a = cpu::rdtsc();
        sched::sleep_ms(20);
        let elapsed = cpu::tsc_to_us(cpu::rdtsc().wrapping_sub(a));
        assert!((10_000..2_000_000).contains(&elapsed), "20 ms measured as {elapsed} us");
        assert_eq!(cpu::tsc_to_us(cpu::tsc_hz()), 1_000_000);
        let (idle, _, _) = sched::cpu_times();
        assert!(idle > 0, "no idle time accounted");
    }

    pub fn timer_ticks() {
        use crate::arch::interrupts::{ticks, wait};
        let start = ticks();
        // Five ticks at 100 Hz take ~50 ms; `wait` sleeps until each interrupt.
        while ticks() < start + 5 {
            wait();
        }
    }

    /// With processors that take threads (`smp`), busy threads end up on
    /// more than one of them (ADR-0141). Without, nothing to check.
    pub fn threads_on_several_processors() {
        if crate::smp::scheduling_cpus() < 2 {
            return;
        }
        static SEEN: AtomicU64 = AtomicU64::new(0);
        let ticks = crate::arch::cpu::tsc_hz() / 5;
        let ids: Vec<_> = (0..4)
            .map(|_| {
                sched::spawn("busy", Priority::Normal, move || {
                    let end = crate::arch::cpu::rdtsc() + ticks;
                    while crate::arch::cpu::rdtsc() < end {
                        let c = crate::arch::context::without_interrupts(|| {
                            crate::arch::percpu::this().index
                        });
                        SEEN.fetch_or(1 << (c % 64), Ordering::Relaxed);
                        core::hint::spin_loop();
                    }
                })
            })
            .collect();
        for id in ids {
            sched::join(id);
        }
        let seen = SEEN.load(Ordering::Relaxed).count_ones();
        assert!(seen >= 2, "busy threads ran on {seen} processor(s) only");
    }

    /// The same work on four threads, first all on one processor, then
    /// spread over the processors: logs the speed-up (ADR-0141). Only
    /// that the work finishes is checked; timings under emulation vary.
    pub fn parallel_speed() {
        let cpus = crate::smp::scheduling_cpus();
        if cpus < 2 {
            return;
        }
        fn run(pinned: bool) -> u64 {
            static DONE: AtomicU64 = AtomicU64::new(0);
            DONE.store(0, Ordering::Relaxed);
            let work = || {
                // A fixed amount of integer work, the same on every run.
                let mut x = 0x9e37_79b9_7f4a_7c15u64;
                for _ in 0..4_000_000u32 {
                    x ^= x << 13;
                    x ^= x >> 7;
                    x ^= x << 17;
                }
                core::hint::black_box(x);
                DONE.fetch_add(1, Ordering::Relaxed);
            };
            let start = crate::arch::cpu::rdtsc();
            let ids: Vec<_> = (0..4)
                .map(|_| {
                    if pinned {
                        sched::spawn_pinned("work", Priority::Normal, 0, work)
                    } else {
                        sched::spawn("work", Priority::Normal, work)
                    }
                })
                .collect();
            for id in ids {
                sched::join(id);
            }
            assert_eq!(DONE.load(Ordering::Relaxed), 4, "a worker did not finish");
            (crate::arch::cpu::rdtsc() - start) / (crate::arch::cpu::tsc_hz() / 1000).max(1)
        }
        let one = run(true);
        let spread = run(false);
        crate::kprint!(
            "(4 workers: {one} ms on one processor, {spread} ms on {cpus}, {}.{}x) ",
            one * 10 / spread.max(1) / 10,
            one * 10 / spread.max(1) % 10
        );
    }

    /// Each thread's SSE registers survive switches and moves between
    /// processors: eight threads put their own value in xmm0 and xmm15,
    /// give up the processor many times and check the values each time.
    pub fn vector_registers_follow_threads() {
        static BAD: AtomicU64 = AtomicU64::new(0);
        let ids: Vec<_> = (1..=8u64)
            .map(|n| {
                sched::spawn("xmm", Priority::Normal, move || {
                    let value = n * 0x0101_0101_0101_0101;
                    for round in 0..120 {
                        let (a, b): (u64, u64);
                        // SAFETY: only xmm0 and xmm15 change; the kernel
                        // itself never uses the vector registers, so they
                        // hold this thread's values (saved and restored
                        // with the thread on every switch).
                        unsafe {
                            core::arch::asm!("movq xmm0, {}", "movq xmm15, {}", in(reg) value, in(reg) value ^ round);
                        }
                        if round % 3 == 0 {
                            sched::yield_now();
                        } else {
                            // Long enough for the timer to switch threads.
                            let end = crate::arch::cpu::rdtsc() + crate::arch::cpu::tsc_hz() / 200 * (round % 7);
                            while crate::arch::cpu::rdtsc() < end {
                                core::hint::spin_loop();
                            }
                        }
                        // SAFETY: as above; reads only.
                        unsafe {
                            core::arch::asm!("movq {}, xmm0", "movq {}, xmm15", out(reg) a, out(reg) b);
                        }
                        if a != value || b != value ^ round {
                            BAD.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                })
            })
            .collect();
        for id in ids {
            sched::join(id);
        }
        let bad = BAD.load(Ordering::Relaxed);
        assert_eq!(bad, 0, "vector registers changed under {bad} check(s)");
    }

    /// Frees what exited threads left before a test counts free frames:
    /// with several processors, their idle threads would free it during
    /// the test otherwise (ADR-0141).
    fn settle_frames() {
        sched::sleep_ms(20);
        sched::reap_now();
    }

    pub fn frame_alloc_free() {
        settle_frames();
        let before = frame::free_count();
        let mut frames = Vec::new();
        for _ in 0..256 {
            let f = frame::alloc().expect("out of frames");
            assert_eq!(f % mm::PAGE_SIZE, 0, "frame not page aligned");
            frames.push(f);
        }
        let mut sorted = frames.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), frames.len(), "frame handed out twice");
        assert_eq!(frame::free_count(), before - 256);
        for f in frames {
            // SAFETY: the frames were allocated above and never mapped.
            unsafe { frame::free(f) };
        }
        assert_eq!(frame::free_count(), before);
    }

    pub fn map_translate_unmap() {
        const VIRT: u64 = 0xffff_e000_0000_0000;
        let phys = frame::alloc_zeroed().expect("out of frames");
        paging::map(VIRT, phys, paging::Flags::KERNEL_DATA).expect("map failed");
        assert!(paging::Flags::KERNEL_DATA.contains(paging::Flags::PRESENT));
        assert_eq!(paging::translate(VIRT + 0x123), Some(phys + 0x123));
        assert_eq!(
            paging::map(VIRT, phys, paging::Flags::KERNEL_DATA),
            Err(paging::MapError::AlreadyMapped)
        );
        // Write through the new mapping, read back through the direct map.
        // SAFETY: VIRT was just mapped to a frame we own.
        unsafe { (VIRT as *mut u64).write_volatile(0xf0dd_f00d) };
        // SAFETY: the direct map covers the frame.
        let seen = unsafe { (mm::phys_to_virt(phys) as *const u64).read_volatile() };
        assert_eq!(seen, 0xf0dd_f00d);
        assert_eq!(paging::unmap(VIRT), Some(phys));
        assert_eq!(paging::translate(VIRT), None);
        // SAFETY: the frame is no longer mapped.
        unsafe { frame::free(phys) };
    }

    pub fn heap_box_vec_string() {
        let b = Box::new(42u64);
        assert_eq!(*b, 42);
        // 4 MiB of u64s: forces the heap to grow beyond its initial 1 MiB.
        let before = heap::mapped_bytes();
        let mut v: Vec<u64> = Vec::new();
        for i in 0..(512 * 1024) {
            v.push(i);
        }
        assert!(v.iter().enumerate().all(|(i, &x)| x == i as u64));
        assert!(heap::mapped_bytes() > before, "heap did not grow");
        let s = alloc::format!("FoddiOS {}", crate::VERSION);
        let mut owned = String::from(s.as_str());
        owned.push_str(" è pronto");
        assert!(owned.ends_with("è pronto"));
    }

    pub fn heap_fragmentation() {
        let free_before = heap::free_bytes();
        let mut boxes: Vec<Option<Box<[u8; 48]>>> =
            (0..2000).map(|i| Some(Box::new([i as u8; 48]))).collect();
        for (i, b) in boxes.iter_mut().enumerate() {
            if i % 2 == 0 {
                *b = None;
            }
        }
        let big: Vec<Box<[u8; 200]>> = (0..200).map(|_| Box::new([7; 200])).collect();
        for (i, b) in boxes.iter().enumerate() {
            if let Some(b) = b {
                assert_eq!(b[0], i as u8, "heap corruption");
            }
        }
        drop(big);
        drop(boxes);
        // Everything was returned and merged back (small tails may be lost).
        let free_after = heap::free_bytes();
        assert!(free_after + 64 * 1024 >= free_before, "heap leaked memory");
    }

    pub fn heap_alignment() {
        use core::alloc::Layout;
        for align in [8usize, 16, 64, 4096] {
            let layout = Layout::from_size_align(100, align).unwrap();
            // SAFETY: valid non-zero layout; freed below with the same layout.
            unsafe {
                let p = alloc::alloc::alloc(layout);
                assert!(!p.is_null());
                assert_eq!(p as usize % align, 0, "bad alignment {align}");
                alloc::alloc::dealloc(p, layout);
            }
        }
    }

    pub fn spinlock_basic() {
        let lock = SpinLock::new(1);
        {
            let mut guard = lock.lock();
            *guard += 1;
            assert!(lock.try_lock().is_none(), "lock must be held");
        }
        assert_eq!(*lock.lock(), 2);
        assert!(lock.try_lock().is_some(), "lock must be free");
    }

    pub fn glyph_lookup() {
        // Characters inside the font ranges must not fall back to the box.
        assert!(foddi_font::has_glyph('A'));
        assert!(foddi_font::has_glyph('è'));
        assert!(!foddi_font::has_glyph('€'));
    }

    pub fn breakpoint_resumes() {
        use crate::arch::interrupts::breakpoints;
        let before = breakpoints();
        // SAFETY: `int3` raises a breakpoint exception that the kernel handles
        // and returns from.
        unsafe { core::arch::asm!("int3") };
        assert_eq!(breakpoints(), before + 1);
    }

    pub fn console_write_and_scroll() {
        let Some((_, rows)) = crate::console::with(|c| c.grid()) else {
            return; // No framebuffer: nothing to test.
        };
        // Writing more lines than the screen holds exercises scrolling.
        for i in 0..rows + 2 {
            crate::console::with(|c| {
                use core::fmt::Write;
                let _ = write!(c, "\rscroll test line {i}   ");
                if i + 1 < rows + 2 {
                    c.put_char('\n');
                }
            });
        }
        crate::console::with(|c| c.put_char('\n'));
    }
}
