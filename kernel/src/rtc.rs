//! Wall-clock time from the CMOS real-time clock.
//!
//! The RTC is read once at boot; afterwards the time is the boot time plus
//! the timer uptime. The RTC is assumed to hold UTC (QEMU's default and
//! the usual setting on PCs running Unix-like systems). The time service
//! (`timed`, ADR-0045) corrects the clock from the network with
//! [`set`], which also writes the RTC so the next boot starts close to the
//! right time. The system's time zone is kept here as a number for every
//! program to read; its rules live in user space (`foddi-locale`).

use core::sync::atomic::{AtomicU64, Ordering};

use crate::arch::port::{inb, outb};

const INDEX: u16 = 0x70;
const DATA: u16 = 0x71;

/// Unix time minus uptime, in milliseconds: one word, so a reader never
/// sees half of a change.
static OFFSET_MS: AtomicU64 = AtomicU64::new(0);
/// The time zone id (0: not set). Meaningful to user space only.
static ZONE: AtomicU64 = AtomicU64::new(0);
/// Serialises `set` (the CMOS index/data port pair).
static SET_LOCK: crate::sync::SpinLock<()> = crate::sync::SpinLock::new(());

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
    OFFSET_MS.store((t * 1000).saturating_sub(uptime_ms), Ordering::Relaxed);
    t
}

/// Current Unix time in milliseconds.
pub fn now_ms(uptime_ms: u64) -> u64 {
    OFFSET_MS.load(Ordering::Relaxed) + uptime_ms
}

/// Sets the clock to `unix_ms` at uptime `uptime_ms`, and the RTC to the
/// same second.
pub fn set(unix_ms: u64, uptime_ms: u64) {
    let _guard = SET_LOCK.lock();
    OFFSET_MS.store(unix_ms.saturating_sub(uptime_ms), Ordering::Relaxed);
    write_rtc(unix_ms / 1000);
}

fn write(reg: u8, value: u8) {
    // SAFETY: as in `read`; writing a time register of the CMOS clock has
    // no effect besides setting that field.
    unsafe {
        outb(INDEX, reg);
        outb(DATA, value);
    }
}

/// Writes Unix time `t` (seconds) into the RTC as UTC, in the format the
/// RTC already uses (BCD or binary, 12 or 24 hours).
fn write_rtc(t: u64) {
    let days = (t / 86_400) as i64;
    let secs = t % 86_400;
    let (y, mo, d) = civil_from_days(days);
    let (h, mi, s) = ((secs / 3600) as u8, (secs % 3600 / 60) as u8, (secs % 60) as u8);
    let status_b = read(0x0b);
    let binary = status_b & 0x04 != 0;
    let enc = |v: u8| if binary { v } else { (v / 10) << 4 | (v % 10) };
    let hour = if status_b & 0x02 != 0 {
        enc(h)
    } else {
        // 12-hour clock: 12, 1..11, with bit 7 for PM.
        let h12 = if h % 12 == 0 { 12 } else { h % 12 };
        enc(h12) | if h >= 12 { 0x80 } else { 0 }
    };
    // Stop updates while the fields change (status B bit 7, SET).
    write(0x0b, status_b | 0x80);
    write(0x00, enc(s));
    write(0x02, enc(mi));
    write(0x04, hour);
    write(0x07, enc(d as u8));
    write(0x08, enc(mo as u8));
    write(0x09, enc((y % 100) as u8));
    write(0x32, enc((y / 100) as u8));
    write(0x0b, status_b & !0x80);
}

/// Days since 1970-01-01 to (year, month, day), proleptic Gregorian.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// The system's time zone id (0: not set).
pub fn zone() -> u64 {
    ZONE.load(Ordering::Relaxed)
}

pub fn set_zone(id: u64) {
    ZONE.store(id, Ordering::Relaxed);
}
