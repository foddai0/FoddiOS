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
    Test {
        name: "sync::spinlock_basic",
        run: tests::spinlock_basic,
    },
    Test {
        name: "console::glyph_lookup",
        run: tests::glyph_lookup,
    },
    Test {
        name: "console::write_and_scroll",
        run: tests::console_write_and_scroll,
    },
    Test {
        name: "interrupts::breakpoint_resumes",
        run: tests::breakpoint_resumes,
    },
    Test {
        name: "interrupts::timer_ticks",
        run: tests::timer_ticks,
    },
    Test {
        name: "mm::frame_alloc_free",
        run: tests::frame_alloc_free,
    },
    Test {
        name: "mm::map_translate_unmap",
        run: tests::map_translate_unmap,
    },
    Test {
        name: "mm::heap_box_vec_string",
        run: tests::heap_box_vec_string,
    },
    Test {
        name: "mm::heap_fragmentation",
        run: tests::heap_fragmentation,
    },
    Test {
        name: "mm::heap_alignment",
        run: tests::heap_alignment,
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
    use crate::mm::{self, frame, heap, paging};
    use crate::sync::SpinLock;
    use alloc::boxed::Box;
    use alloc::string::String;
    use alloc::vec::Vec;

    pub fn timer_ticks() {
        use crate::arch::interrupts::{ticks, wait};
        let start = ticks();
        // Five ticks at 100 Hz take ~50 ms; `wait` sleeps until each interrupt.
        while ticks() < start + 5 {
            wait();
        }
    }

    pub fn frame_alloc_free() {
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
        crate::console::tests::assert_has_glyph('A');
        crate::console::tests::assert_has_glyph('è');
        crate::console::tests::assert_missing_glyph('€');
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
