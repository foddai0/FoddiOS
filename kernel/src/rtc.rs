//! Wall-clock time from the CMOS real-time clock.
//!
//! The RTC is read once at boot; afterwards the time is the boot time plus
//! the timer uptime. The RTC is assumed to hold UTC (QEMU's default and
//! the usual setting on PCs running Unix-like systems).

use core::sync::atomic::{AtomicU64, Ordering};

use crate::arch::port::{inb, outb};

const INDEX: u16 = 0x70;
const DATA: u16 = 0x71;

/// Unix time (seconds) at the moment uptime was `BOOT_UPTIME_MS`.
static BOOT_TIME: AtomicU64 = AtomicU64::new(0);
static BOOT_UPTIME_MS: AtomicU64 = AtomicU64::new(0);

fn read(reg: u8) -> u8 {
    // SAFETY: the CMOS index/data ports belong to the kernel; selecting a
    // register and reading it has no other effect (bit 7 keeps NMIs on).
    unsafe {
        outb(INDEX, reg);
        inb(DATA)
    }
}

fn updating() -> bool {
    read(0x0a) & 0x80 != 0
}

/// Reads all fields twice until two reads agree (an update may happen in
/// between).
fn snapshot() -> [u8; 7] {
    let take = || {
        while updating() {
            core::hint::spin_loop();
        }
        [read(0x00), read(0x02), read(0x04), read(0x07), read(0x08), read(0x09), read(0x32)]
    };
    let mut a = take();
    loop {
        let b = take();
        if a == b {
            return a;
        }
        a = b;
    }
}

/// Days from 1970-01-01 to the given date (proleptic Gregorian calendar).
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Reads the RTC and remembers the boot time. Returns it (Unix seconds).
pub fn init(uptime_ms: u64) -> u64 {
    let [mut s, mut mi, mut h, mut d, mut mo, mut y, mut c] = snapshot();
    let status_b = read(0x0b);
    if status_b & 0x04 == 0 {
        // Values are BCD.
        let bcd = |v: u8| (v & 0x0f) + (v >> 4) * 10;
        let pm = h & 0x80;
        (s, mi, h, d, mo, y, c) =
            (bcd(s), bcd(mi), bcd(h & 0x7f) | pm, bcd(d), bcd(mo), bcd(y), bcd(c));
    }
    if status_b & 0x02 == 0 && h & 0x80 != 0 {
        // 12-hour clock, PM.
        h = ((h & 0x7f) % 12) + 12;
    } else if status_b & 0x02 == 0 && h == 12 {
        h = 0;
    }
    let century = if (19..=21).contains(&c) { c as i64 } else { 20 };
    let year = century * 100 + y as i64;
    let days = days_from_civil(year, mo as i64, d as i64);
    let t = (days * 86_400 + h as i64 * 3600 + mi as i64 * 60 + s as i64).max(0) as u64;
    BOOT_TIME.store(t, Ordering::Relaxed);
    BOOT_UPTIME_MS.store(uptime_ms, Ordering::Relaxed);
    t
}

/// Current Unix time in milliseconds.
pub fn now_ms(uptime_ms: u64) -> u64 {
    BOOT_TIME.load(Ordering::Relaxed) * 1000 + uptime_ms - BOOT_UPTIME_MS.load(Ordering::Relaxed)
}
