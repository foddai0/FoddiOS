//! UTF-16 names, Windows times and wildcard matching.

/// Encodes `s` as UTF-16LE into `out`; returns the byte count, or `None`
/// if it does not fit.
pub fn utf16_encode(s: &str, out: &mut [u8]) -> Option<usize> {
    let mut n = 0;
    let mut units = [0u16; 2];
    for c in s.chars() {
        for u in c.encode_utf16(&mut units).iter() {
            out.get_mut(n..n + 2)?.copy_from_slice(&u.to_le_bytes());
            n += 2;
        }
    }
    Some(n)
}

/// Decodes UTF-16LE `bytes` into UTF-8 in `out`; `None` for broken
/// surrogates, an odd length or text longer than `out`.
pub fn utf16_decode<'o>(bytes: &[u8], out: &'o mut [u8]) -> Option<&'o str> {
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let units = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]]));
    let mut n = 0;
    for c in char::decode_utf16(units) {
        let c = c.ok()?;
        let len = c.len_utf8();
        c.encode_utf8(out.get_mut(n..n + len)?);
        n += len;
    }
    core::str::from_utf8(&out[..n]).ok()
}

/// UTF-16LE of `s` in upper case (ASCII and Latin-1 letters), as NTLMv2
/// wants the user name.
pub fn utf16_upper(s: &str, out: &mut [u8]) -> Option<usize> {
    let mut n = 0;
    let mut units = [0u16; 2];
    for c in s.chars() {
        let mut upper = c.to_uppercase();
        let u = if upper.len() == 1 { upper.next().unwrap_or(c) } else { c };
        for unit in u.encode_utf16(&mut units).iter() {
            out.get_mut(n..n + 2)?.copy_from_slice(&unit.to_le_bytes());
            n += 2;
        }
    }
    Some(n)
}

/// 100-nanosecond intervals between 1601-01-01 and 1970-01-01.
const UNIX_EPOCH_FILETIME: u64 = 116_444_736_000_000_000;

/// Days from 1970-01-01 to `y-m-d` (proleptic Gregorian calendar).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// A FAT date and time (date in the high 16 bits, as the FoddiOS file
/// protocol reports it) as a Windows FILETIME; 0 stays 0.
pub fn fat_to_filetime(fat: u32) -> u64 {
    if fat == 0 {
        return 0;
    }
    let (date, time) = (fat >> 16, fat & 0xffff);
    let days = days_from_civil(
        1980 + (date >> 9) as i64,
        ((date >> 5) & 15).max(1) as i64,
        (date & 31).max(1) as i64,
    );
    let secs = days * 86_400
        + (time >> 11) as i64 * 3600
        + ((time >> 5) & 63) as i64 * 60
        + (time & 31) as i64 * 2;
    UNIX_EPOCH_FILETIME + secs.max(0) as u64 * 10_000_000
}

/// Milliseconds since 1970 as a FILETIME.
pub fn unix_ms_to_filetime(ms: u64) -> u64 {
    UNIX_EPOCH_FILETIME + ms * 10_000
}

/// Matches `name` against a Windows wildcard pattern (`*` any run, `?`
/// one character), ignoring ASCII case. The DOS wildcards `<`, `>` and
/// `"` that clients send are treated as `*`, `?` and `.`.
pub fn wildcard(pattern: &str, name: &str) -> bool {
    let p: [char; 256] = chars(pattern);
    let n: [char; 256] = chars(name);
    let (pl, nl) = (pattern.chars().count().min(256), name.chars().count().min(256));
    let (mut pi, mut ni) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while ni < nl {
        let pc = if pi < pl { Some(p[pi]) } else { None };
        match pc {
            Some('*') | Some('<') => {
                star = Some(pi);
                mark = ni;
                pi += 1;
            }
            Some(c) if c == '?' || c == '>' || eq(c, n[ni]) || (c == '"' && n[ni] == '.') => {
                pi += 1;
                ni += 1;
            }
            _ => match star {
                Some(s) => {
                    pi = s + 1;
                    mark += 1;
                    ni = mark;
                }
                None => return false,
            },
        }
    }
    while pi < pl && matches!(p[pi], '*' | '<' | '>' | '"') {
        pi += 1;
    }
    pi == pl
}

fn chars(s: &str) -> [char; 256] {
    let mut out = ['\0'; 256];
    for (o, c) in out.iter_mut().zip(s.chars()) {
        *o = c;
    }
    out
}

fn eq(a: char, b: char) -> bool {
    a == b || (a.is_ascii() && b.is_ascii() && a.eq_ignore_ascii_case(&b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_round_trip() {
        let mut b = [0u8; 64];
        let n = utf16_encode("Città 😀", &mut b).unwrap();
        assert_eq!(n, 2 * 6 + 4);
        let mut s = [0u8; 64];
        assert_eq!(utf16_decode(&b[..n], &mut s), Some("Città 😀"));
        assert_eq!(utf16_decode(&[0x00, 0xd8], &mut s), None);
        let n = utf16_upper("User", &mut b).unwrap();
        assert_eq!(utf16_decode(&b[..n], &mut s), Some("USER"));
    }

    #[test]
    fn times() {
        // 2026-12-12 01:30:00 as a FAT date and time.
        let date = (2026 - 1980) << 9 | 12 << 5 | 12;
        let time = 1 << 11 | 30 << 5;
        let ft = fat_to_filetime((date << 16 | time) as u32);
        // calendar.timegm((2026, 12, 12, 1, 30, 0)) in Python.
        let unix = (ft - UNIX_EPOCH_FILETIME) / 10_000_000;
        assert_eq!(unix, 1_797_039_000);
        assert_eq!(fat_to_filetime(0), 0);
        assert_eq!(unix_ms_to_filetime(0), UNIX_EPOCH_FILETIME);
    }

    #[test]
    fn wildcards() {
        assert!(wildcard("*", "anything.txt"));
        assert!(wildcard("*.TXT", "nota.txt"));
        assert!(!wildcard("*.txt", "nota.bin"));
        assert!(wildcard("no?a.txt", "nota.txt"));
        assert!(wildcard("nota.txt", "NOTA.TXT"));
        assert!(!wildcard("nota", "nota.txt"));
        assert!(wildcard("<.txt", "a.b.txt"));
        assert!(wildcard("a*b*c", "aXXbYYc"));
        assert!(!wildcard("a*b*c", "aXXbYY"));
    }
}
