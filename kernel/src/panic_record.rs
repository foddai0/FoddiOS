//! The panic record: what a kernel panic leaves for the next start
//! (ADR-0088).
//!
//! Nothing can write to the disk after a panic: the file system is a user
//! program. The panic handler instead copies its message and the end of the
//! log into a page of memory that ordinary programs never get. A restart with
//! the reset button usually keeps the contents of memory, so the next kernel
//! finds the page, prints it into its own log, where `eventd` records it as a
//! critical event, and erases it. After a power cut there is no record.

use crate::boot::{MemoryKind, MemoryMapEntry};
use crate::mm::{PAGE_SIZE, frame, phys_to_virt};
use crate::serial::SERIAL;
use core::fmt::{self, Write};
use core::sync::atomic::{AtomicU64, Ordering};

/// Where the record is written: every one of these pages that is free usable
/// memory. Fixed addresses, so both starts look in the same places; several,
/// because the firmware and the boot loader work in some of them (which ones
/// depends on the machine) before the next kernel can look.
const PLACES: [u64; 8] = [
    0x0100_0000,
    0x0180_0000,
    0x0200_0000,
    0x0300_0000,
    0x0400_0000,
    0x0600_0000,
    0x0800_0000,
    0x1000_0000,
];

const MAGIC: u64 = u64::from_le_bytes(*b"FoddiPnc");
const HEADER: usize = 16;
const TEXT_MAX: usize = PAGE_SIZE as usize - HEADER;
/// Lines of the log printed again at the next start.
const TAIL_LINES: usize = 12;

/// The places reserved by this start, a bit for each of [`PLACES`].
static RESERVED: AtomicU64 = AtomicU64::new(0);

struct Text {
    buf: [u8; TEXT_MAX],
    len: usize,
}

impl Write for Text {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for b in s.bytes() {
            if self.len < TEXT_MAX {
                self.buf[self.len] = b;
                self.len += 1;
            }
        }
        Ok(())
    }
}

/// FNV-1a, enough to tell a record from leftover memory.
fn checksum(text: &[u8]) -> u32 {
    text.iter().fold(0x811c_9dc5, |h, &b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193))
}

fn read_u64(at: u64) -> u64 {
    // SAFETY: `at` is 8-byte aligned inside a usable page of the direct map
    // (checked by the callers).
    unsafe { (at as *const u64).read_volatile() }
}

/// Takes the record pages out of the free memory and returns the record of
/// the last start, if there is one. Runs right after the frame allocator is
/// ready, before anything is allocated.
fn take(entries: impl Iterator<Item = &'static MemoryMapEntry> + Clone) -> Option<Text> {
    let mut found = None;
    for (i, phys) in PLACES.into_iter().enumerate() {
        let usable = entries.clone().any(|e| {
            e.kind == MemoryKind::Usable && e.base <= phys && phys + PAGE_SIZE <= e.base + e.length
        });
        // Every place is reserved, so no program's memory can ever pass for a
        // record.
        if !usable || !frame::reserve(phys) {
            continue;
        }
        let page = phys_to_virt(phys);
        if found.is_none() && read_u64(page) == MAGIC {
            let head = read_u64(page + 8);
            let (len, sum) = ((head as u32) as usize, (head >> 32) as u32);
            if (1..=TEXT_MAX).contains(&len) {
                let mut text = Text { buf: [0; TEXT_MAX], len };
                // SAFETY: the page is usable memory reserved above, mapped in
                // the direct map; `len` is within it.
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        (page + HEADER as u64) as *const u8,
                        text.buf.as_mut_ptr(),
                        len,
                    );
                }
                if checksum(&text.buf[..len]) == sum {
                    found = Some(text);
                }
            }
        }
        // SAFETY: as above; nothing else uses the page.
        unsafe { core::ptr::write_bytes(page as *mut u8, 0, PAGE_SIZE as usize) };
        RESERVED.fetch_or(1 << i, Ordering::Relaxed);
    }
    found
}

/// Reserves the record's pages and prints what the last start left there.
/// Returns whether there was a record.
pub fn init(entries: impl Iterator<Item = &'static MemoryMapEntry> + Clone) -> bool {
    let Some(mut text) = take(entries) else { return false };
    // The text was memory a moment ago: only plain characters go on.
    for b in text.buf[..text.len].iter_mut() {
        if *b != b'\n' && !(0x20..0x7f).contains(b) {
            *b = b'?';
        }
    }
    let text = core::str::from_utf8(&text.buf[..text.len]).unwrap_or("");
    let (what, log) = text.split_once('\n').unwrap_or((text, ""));
    crate::serial_println!("[kernel] critical: the last session ended in a kernel panic: {what}");
    let lines = log.lines().filter(|l| !l.is_empty());
    let skip = lines.clone().count().saturating_sub(TAIL_LINES);
    for line in lines.skip(skip) {
        crate::serial_println!("[kernel] before the panic: {line}");
    }
    true
}

/// Writes the record: `message` on one line, then the log up to position
/// `log_end`. Only for the panic handler.
pub fn save(message: fmt::Arguments, log_end: u64) {
    let reserved = RESERVED.load(Ordering::Relaxed);
    if reserved == 0 {
        return;
    }
    // Not on the stack: the panic may be a stack that ran out.
    static mut TEXT: Text = Text { buf: [0; TEXT_MAX], len: 0 };
    // SAFETY: only the panic handler calls this, once, and no other code runs
    // after a panic.
    let text = unsafe { &mut *core::ptr::addr_of_mut!(TEXT) };
    let _ = text.write_fmt(message);
    text.len = text.len.min(TEXT_MAX / 4);
    for b in text.buf[..text.len].iter_mut().filter(|b| **b == b'\n') {
        *b = b' ';
    }
    let _ = text.write_char('\n');
    let room = (TEXT_MAX - text.len) as u64;
    let start = log_end.saturating_sub(room);
    let (_, n) =
        SERIAL.lock().read_log(start, &mut text.buf[text.len..][..(log_end - start) as usize]);
    text.len += n;
    let head = text.len as u64 | u64::from(checksum(&text.buf[..text.len])) << 32;
    for (i, phys) in PLACES.into_iter().enumerate() {
        if reserved & 1 << i == 0 {
            continue;
        }
        let page = phys_to_virt(phys);
        // SAFETY: the page was reserved by `take` and is mapped in the direct
        // map. The magic is written last, so a record is whole or absent.
        unsafe {
            core::ptr::copy_nonoverlapping(
                text.buf.as_ptr(),
                (page + HEADER as u64) as *mut u8,
                text.len,
            );
            ((page + 8) as *mut u64).write_volatile(head);
            (page as *mut u64).write_volatile(MAGIC);
        }
    }
    // SAFETY: WBINVD only writes the caches back; a reset may drop them.
    unsafe { core::arch::asm!("wbinvd", options(nostack, preserves_flags)) };
}
