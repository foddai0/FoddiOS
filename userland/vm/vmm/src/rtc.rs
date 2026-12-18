//! The guest's real-time clock: the CMOS clock of the Motorola MC146818
//! (index port 0x70, data port 0x71) showing FoddiOS's UTC time, in BCD
//! and 24-hour mode. Alarms, periodic interrupts and setting the clock are
//! not emulated: the guest reads the time and keeps it itself.

pub struct Rtc {
    index: u8,
}

fn bcd(v: u64) -> u8 {
    (((v / 10 % 10) << 4) | (v % 10)) as u8
}

/// Year, month, day from days since 1970-01-01 (proleptic Gregorian).
fn civil(days: i64) -> (i64, u64, u64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u64;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u64;
    let year = yoe + era * 400 + (month <= 2) as i64;
    (year, month, day)
}

impl Rtc {
    pub fn new() -> Rtc {
        Rtc { index: 0 }
    }

    pub fn write(&mut self, port: u16, v: u8) {
        if port == 0x70 {
            self.index = v & 0x7f; // bit 7 masks NMIs on a PC
        }
    }

    pub fn read(&self, port: u16) -> u8 {
        if port != 0x71 {
            return 0xff;
        }
        let secs = libfoddi::syscall::time_now_ms() / 1000;
        let days = (secs / 86_400) as i64;
        let (year, month, day) = civil(days);
        let t = secs % 86_400;
        match self.index {
            0x00 => bcd(t % 60),
            0x02 => bcd(t / 60 % 60),
            0x04 => bcd(t / 3600),
            0x06 => ((days + 4).rem_euclid(7) + 1) as u8, // 1 = Sunday
            0x07 => bcd(day),
            0x08 => bcd(month),
            0x09 => bcd(year as u64 % 100),
            0x32 => bcd(year as u64 / 100),
            0x0a => 0x26, // 32.768 kHz base, no update in progress
            0x0b => 0x02, // 24-hour, BCD, no interrupts
            0x0c => 0,
            0x0d => 0x80, // battery good, time valid
            _ => 0,
        }
    }
}
