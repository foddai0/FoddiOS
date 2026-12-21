//! Names the user gives to the devices of the home network (A5 step 3,
//! ADR-0036), kept by MAC address in `FoddiOS/device-names`: one line per
//! device, `aa:bb:cc:dd:ee:ff Name`. A MAC stays the same when a device's
//! address changes, so the name follows the device.

/// Where the names are kept on the disk.
pub const PATH: &str = "FoddiOS/device-names";
/// Where the groups the user puts devices in are kept, in the same format
/// (`aa:bb:cc:dd:ee:ff Group`).
pub const GROUPS_PATH: &str = "FoddiOS/device-groups";
/// The longest name, in bytes.
pub const MAX_NAME: usize = 40;

/// Parses `aa:bb:cc:dd:ee:ff` (or with `-`), any case.
pub fn parse_mac(s: &str) -> Option<[u8; 6]> {
    let s = s.trim();
    let mut mac = [0u8; 6];
    let mut parts = s.split([':', '-']);
    for b in mac.iter_mut() {
        let p = parts.next()?;
        if p.len() != 2 {
            return None;
        }
        *b = u8::from_str_radix(p, 16).ok()?;
    }
    parts.next().is_none().then_some(mac)
}

/// Whether `name` can be saved: not too long, one line, printable.
pub fn valid(name: &str) -> bool {
    name.len() <= MAX_NAME && !name.chars().any(char::is_control)
}

/// The name of the device with `mac` in the names file `text`.
pub fn lookup(text: &str, mac: [u8; 6]) -> Option<&str> {
    text.lines().find_map(|l| {
        let (m, name) = l.split_once(' ')?;
        (parse_mac(m)? == mac).then(|| name.trim()).filter(|n| !n.is_empty())
    })
}

/// Writes into `out` the names file `text` with the name of `mac` set to
/// `name` (an empty name removes it). Returns the new length, or `None`
/// when `out` is too small or the name is not valid.
pub fn set(text: &str, mac: [u8; 6], name: &str, out: &mut [u8]) -> Option<usize> {
    let name = name.trim();
    if !valid(name) {
        return None;
    }
    let mut n = 0;
    let mut push = |s: &[u8], n: &mut usize| -> Option<()> {
        out.get_mut(*n..*n + s.len())?.copy_from_slice(s);
        *n += s.len();
        Some(())
    };
    for l in text.lines() {
        let keep = l.split_once(' ').and_then(|(m, _)| parse_mac(m)).is_some_and(|m| m != mac);
        if keep {
            push(l.as_bytes(), &mut n)?;
            push(b"\n", &mut n)?;
        }
    }
    if !name.is_empty() {
        let mut m = [0u8; 17];
        const HEX: &[u8; 16] = b"0123456789abcdef";
        for (i, b) in mac.iter().enumerate() {
            m[i * 3] = HEX[(b >> 4) as usize];
            m[i * 3 + 1] = HEX[(b & 15) as usize];
            if i < 5 {
                m[i * 3 + 2] = b':';
            }
        }
        push(&m, &mut n)?;
        push(b" ", &mut n)?;
        push(name.as_bytes(), &mut n)?;
        push(b"\n", &mut n)?;
    }
    Some(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAM: [u8; 6] = [0x44, 0x19, 0xb6, 0x01, 0x02, 0x03];
    const ROUTER: [u8; 6] = [0x52, 0x55, 0x0a, 0x00, 0x02, 0x02];

    #[test]
    fn macs() {
        assert_eq!(parse_mac("44:19:B6:01:02:03"), Some(CAM));
        assert_eq!(parse_mac("44-19-b6-01-02-03"), Some(CAM));
        assert_eq!(parse_mac("44:19:b6:01:02"), None);
        assert_eq!(parse_mac("44:19:b6:01:02:03:04"), None);
        assert_eq!(parse_mac("10.0.2.2"), None);
    }

    #[test]
    fn set_replace_remove() {
        let mut out = [0u8; 256];
        let n = set("", CAM, "Telecamera ingresso", &mut out).unwrap();
        let text = core::str::from_utf8(&out[..n]).unwrap();
        assert_eq!(text, "44:19:b6:01:02:03 Telecamera ingresso\n");
        assert_eq!(lookup(text, CAM), Some("Telecamera ingresso"));
        assert_eq!(lookup(text, ROUTER), None);

        let mut out2 = [0u8; 256];
        let n = set(text, ROUTER, " Router di casa ", &mut out2).unwrap();
        let text = core::str::from_utf8(&out2[..n]).unwrap();
        assert_eq!(lookup(text, ROUTER), Some("Router di casa"));
        assert_eq!(lookup(text, CAM), Some("Telecamera ingresso"));

        let mut out3 = [0u8; 256];
        let n = set(text, CAM, "", &mut out3).unwrap();
        let text = core::str::from_utf8(&out3[..n]).unwrap();
        assert_eq!(text, "52:55:0a:00:02:02 Router di casa\n");
    }

    #[test]
    fn refuses() {
        let mut out = [0u8; 256];
        assert!(set("", CAM, "two\nlines", &mut out).is_none());
        assert!(set("", CAM, "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx", &mut out).is_none());
        let mut tiny = [0u8; 8];
        assert!(set("", CAM, "Telecamera", &mut tiny).is_none());
    }
}
