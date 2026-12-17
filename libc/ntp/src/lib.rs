//! foddi-ntp: the client side of the Simple Network Time Protocol
//! (SNTPv4, RFC 4330, with the packet format of NTPv4, RFC 5905).
//!
//! A client sends a 48-byte request in client mode whose transmit
//! timestamp is its own clock reading T1. The server answers in server
//! mode, copying T1 into the origin field, with the times it received
//! (T2) and sent (T3) the packet. With T4, the time the answer arrived,
//! the client's clock is off by `((T2 - T1) + (T3 - T4)) / 2` and the
//! round trip took `(T4 - T1) - (T3 - T2)`.
//!
//! Times here are Unix milliseconds; on the wire they are NTP timestamps
//! (seconds since 1900 and a 32-bit fraction). The 32-bit seconds wrap in
//! February 2036 (era 1); a reading is placed in the era that keeps it
//! within 68 years of the client's own clock.

#![no_std]

/// The NTP port (UDP).
pub const PORT: u16 = 123;
/// Size of a request and of the smallest answer.
pub const PACKET_LEN: usize = 48;
/// Seconds from 1900-01-01 (the NTP epoch) to 1970-01-01.
const UNIX_OFFSET: i64 = 2_208_988_800;
/// Seconds in one NTP era.
const ERA: i64 = 1 << 32;

const MODE_CLIENT: u8 = 3;
const MODE_SERVER: u8 = 4;
const MODE_BROADCAST: u8 = 5;
const VERSION: u8 = 4;
/// Leap indicator 3: the server's clock is not synchronised.
const LEAP_ALARM: u8 = 3;

/// An NTP timestamp: seconds since 1900 (mod 2^32) and a binary fraction.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Timestamp {
    pub seconds: u32,
    pub fraction: u32,
}

impl Timestamp {
    /// The timestamp of a Unix time in milliseconds.
    pub fn from_unix_ms(ms: i64) -> Timestamp {
        let secs = ms.div_euclid(1000) + UNIX_OFFSET;
        let rest = ms.rem_euclid(1000) as u64;
        Timestamp { seconds: secs.rem_euclid(ERA) as u32, fraction: ((rest << 32) / 1000) as u32 }
    }

    /// The Unix time in milliseconds, placing the 32-bit seconds in the
    /// era closest to `near` (Unix milliseconds).
    pub fn to_unix_ms(self, near: i64) -> i64 {
        let near_ntp = near.div_euclid(1000) + UNIX_OFFSET;
        let era = near_ntp.div_euclid(ERA);
        let mut best = 0;
        let mut best_gap = i64::MAX;
        for e in [era - 1, era, era + 1] {
            let s = e * ERA + self.seconds as i64;
            let gap = (s - near_ntp).abs();
            if gap < best_gap {
                best_gap = gap;
                best = s;
            }
        }
        let frac_ms = ((self.fraction as u64 * 1000 + (1 << 31)) >> 32) as i64;
        (best - UNIX_OFFSET) * 1000 + frac_ms
    }

    fn read(b: &[u8]) -> Timestamp {
        Timestamp {
            seconds: u32::from_be_bytes([b[0], b[1], b[2], b[3]]),
            fraction: u32::from_be_bytes([b[4], b[5], b[6], b[7]]),
        }
    }

    fn write(self, b: &mut [u8]) {
        b[..4].copy_from_slice(&self.seconds.to_be_bytes());
        b[4..8].copy_from_slice(&self.fraction.to_be_bytes());
    }

    fn is_zero(self) -> bool {
        self.seconds == 0 && self.fraction == 0
    }
}

/// A request sent at Unix time `t1_ms`. The low bits of the fraction are
/// replaced by `nonce`, so a forged answer must also guess them (RFC 5905
/// section 9.1 suggests random low-order bits of the transmit timestamp).
/// Returns the packet and the exact timestamp to match the answer with.
pub fn request(t1_ms: i64, nonce: u32) -> ([u8; PACKET_LEN], Timestamp) {
    let mut p = [0u8; PACKET_LEN];
    p[0] = VERSION << 3 | MODE_CLIENT;
    let mut t = Timestamp::from_unix_ms(t1_ms);
    // The low 20 bits are below a microsecond.
    t.fraction = (t.fraction & !0xf_ffff) | (nonce & 0xf_ffff);
    t.write(&mut p[40..48]);
    (p, t)
}

/// Why an answer was refused.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    /// Shorter than 48 bytes.
    Short,
    /// Not a server (or broadcast) mode packet.
    Mode,
    /// The origin timestamp is not the one we sent: a stray or forged packet.
    Origin,
    /// The server is not synchronised (leap indicator 3 or stratum 16 and above).
    Unsynchronised,
    /// Kiss-o'-Death (stratum 0): the server asks us to go away or slow
    /// down. The four ASCII letters of its code ("RATE", "DENY"...).
    Kiss([u8; 4]),
    /// The server's times are missing or go backwards.
    BadTimes,
}

/// A good answer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Sample {
    /// How far the client's clock is behind the server (add it to the clock).
    pub offset_ms: i64,
    /// Round trip through the network, without the server's own time.
    pub delay_ms: i64,
    /// The server's distance from a reference clock (1 = has one itself).
    pub stratum: u8,
    /// The server's time when the answer arrived (T4 corrected).
    pub server_now_ms: i64,
}

/// Checks the answer `p` to the request whose transmit timestamp was
/// `sent`, made at `t1_ms`, arriving at `t4_ms` (both client clock).
pub fn parse(p: &[u8], sent: Timestamp, t1_ms: i64, t4_ms: i64) -> Result<Sample, Error> {
    if p.len() < PACKET_LEN {
        return Err(Error::Short);
    }
    let (leap, mode) = (p[0] >> 6, p[0] & 7);
    if mode != MODE_SERVER && mode != MODE_BROADCAST {
        return Err(Error::Mode);
    }
    if Timestamp::read(&p[24..32]) != sent {
        return Err(Error::Origin);
    }
    let stratum = p[1];
    if stratum == 0 {
        return Err(Error::Kiss([p[12], p[13], p[14], p[15]]));
    }
    if leap == LEAP_ALARM || stratum >= 16 {
        return Err(Error::Unsynchronised);
    }
    let (rx, tx) = (Timestamp::read(&p[32..40]), Timestamp::read(&p[40..48]));
    if rx.is_zero() || tx.is_zero() {
        return Err(Error::BadTimes);
    }
    let t2 = rx.to_unix_ms(t1_ms);
    let t3 = tx.to_unix_ms(t1_ms);
    if t3 < t2 || t4_ms < t1_ms {
        return Err(Error::BadTimes);
    }
    let offset_ms = ((t2 - t1_ms) + (t3 - t4_ms)) / 2;
    let delay_ms = ((t4_ms - t1_ms) - (t3 - t2)).max(0);
    Ok(Sample { offset_ms, delay_ms, stratum, server_now_ms: t4_ms + offset_ms })
}

/// Builds a server's answer (for tests and stand-in servers): `rx_ms` and
/// `tx_ms` are the server's clock when the request came and went.
pub fn answer(request: &[u8], stratum: u8, rx_ms: i64, tx_ms: i64) -> [u8; PACKET_LEN] {
    let mut p = [0u8; PACKET_LEN];
    p[0] = VERSION << 3 | MODE_SERVER;
    p[1] = stratum;
    p[2] = 6; // poll: 64 s
    p[3] = 0xec; // precision: about a microsecond
    p[12..16].copy_from_slice(b"GPS\0");
    Timestamp::from_unix_ms(tx_ms).write(&mut p[16..24]);
    p[24..32].copy_from_slice(&request[40..48]);
    Timestamp::from_unix_ms(rx_ms).write(&mut p[32..40]);
    Timestamp::from_unix_ms(tx_ms).write(&mut p[40..48]);
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-12-17 14:00:00 UTC.
    const NOW: i64 = 1_797_516_000_000;

    #[test]
    fn timestamps_round_trip() {
        for ms in [0, 1, 999, NOW, NOW + 123, 4_102_444_800_000 /* 2100 */] {
            assert_eq!(Timestamp::from_unix_ms(ms).to_unix_ms(ms), ms);
        }
        // 1970 is 2,208,988,800 s after 1900.
        assert_eq!(Timestamp::from_unix_ms(0).seconds, 2_208_988_800);
    }

    #[test]
    fn era_1_after_2036() {
        // 2036-02-07 06:28:16 UTC is where the 32-bit seconds wrap.
        let wrap = (ERA - UNIX_OFFSET) * 1000;
        let after = wrap + 10_000;
        let t = Timestamp::from_unix_ms(after);
        assert_eq!(t.seconds, 10);
        assert_eq!(t.to_unix_ms(wrap - 5_000), after);
        assert_eq!(Timestamp::from_unix_ms(wrap - 5_000).to_unix_ms(after), wrap - 5_000);
    }

    #[test]
    fn offset_and_delay() {
        // Our clock is 5 s slow; 20 ms each way, 2 ms in the server.
        let t1 = NOW;
        let (req, sent) = request(t1, 0x12345);
        assert_eq!(req[0], 0x23);
        let rx = t1 + 5_000 + 20;
        let tx = rx + 2;
        let t4 = t1 + 42;
        let a = answer(&req, 2, rx, tx);
        let s = parse(&a, sent, t1, t4).unwrap();
        assert!((s.offset_ms - 5_000).abs() <= 1, "{s:?}");
        assert!((s.delay_ms - 40).abs() <= 1, "{s:?}");
        assert_eq!(s.stratum, 2);
        assert!((s.server_now_ms - (tx + 20)).abs() <= 1);
    }

    #[test]
    fn refusals() {
        let (req, sent) = request(NOW, 7);
        let good = answer(&req, 1, NOW + 10, NOW + 11);
        assert_eq!(parse(&good[..40], sent, NOW, NOW + 20), Err(Error::Short));
        let mut p = good;
        p[24] ^= 1;
        assert_eq!(parse(&p, sent, NOW, NOW + 20), Err(Error::Origin));
        let mut p = good;
        p[0] = 0x23;
        assert_eq!(parse(&p, sent, NOW, NOW + 20), Err(Error::Mode));
        let mut p = good;
        p[1] = 0;
        p[12..16].copy_from_slice(b"RATE");
        assert_eq!(parse(&p, sent, NOW, NOW + 20), Err(Error::Kiss(*b"RATE")));
        let mut p = good;
        p[0] |= 0xc0;
        assert_eq!(parse(&p, sent, NOW, NOW + 20), Err(Error::Unsynchronised));
        let mut p = good;
        p[40..48].fill(0);
        assert_eq!(parse(&p, sent, NOW, NOW + 20), Err(Error::BadTimes));
        // Another nonce gives another origin.
        let (_, other) = request(NOW, 8);
        assert_ne!(other, sent);
        assert_eq!(parse(&good, other, NOW, NOW + 20), Err(Error::Origin));
    }
}
