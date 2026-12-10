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
    use crate::sync::SpinLock;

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
