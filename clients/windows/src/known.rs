//! The servers this user trusted: one line per server, its address as
//! typed and the SHA-256 of its certificate in hexadecimal. Like SSH's
//! list of known hosts.

/// What the list says about a server.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Known {
    /// Never seen: the user decides.
    New,
    /// The fingerprint is the one remembered.
    Same,
    /// Another fingerprint than the one remembered: a warning.
    Changed,
}

fn lines(text: &str) -> impl Iterator<Item = (&str, &str)> {
    text.lines().filter_map(|l| l.trim().rsplit_once(' '))
}

pub fn look_up(text: &str, address: &str, fingerprint: &str) -> Known {
    match lines(text).find(|(a, _)| a.eq_ignore_ascii_case(address)) {
        None => Known::New,
        Some((_, f)) if f.eq_ignore_ascii_case(fingerprint) => Known::Same,
        Some(_) => Known::Changed,
    }
}

/// The list with `address` remembered as `fingerprint`, instead of what
/// it said about that address.
pub fn remember(text: &str, address: &str, fingerprint: &str) -> String {
    let mut out = String::new();
    for (a, f) in lines(text).filter(|(a, _)| !a.eq_ignore_ascii_case(address)) {
        out.push_str(&format!("{a} {f}\n"));
    }
    out.push_str(&format!("{address} {fingerprint}\n"));
    out
}

/// `address` with the protocol's port when none is given.
pub fn with_port(address: &str) -> String {
    let address = address.trim();
    // An IPv6 address in brackets, or a name or IPv4 address.
    let has_port = match address.rfind(':') {
        Some(i) => {
            address.starts_with('[') && address[..i].ends_with(']') || !address[..i].contains(':')
        }
        None => false,
    };
    if has_port { address.into() } else { format!("{address}:{}", foddi_frd::PORT) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_is_new_then_known_then_changed() {
        let list = remember("", "nas.home:5791", "aa11");
        assert_eq!(look_up(&list, "nas.home:5791", "AA11"), Known::Same);
        assert_eq!(look_up(&list, "NAS.home:5791", "bb22"), Known::Changed);
        assert_eq!(look_up(&list, "other:5791", "aa11"), Known::New);
        let list = remember(&remember(&list, "other:5791", "cc33"), "nas.home:5791", "bb22");
        assert_eq!(list, "other:5791 cc33\nnas.home:5791 bb22\n");
    }

    #[test]
    fn the_port_is_added_when_missing() {
        assert_eq!(with_port(" 192.168.1.10 "), "192.168.1.10:5791");
        assert_eq!(with_port("nas.home:6000"), "nas.home:6000");
        assert_eq!(with_port("[fe80::1]"), "[fe80::1]:5791");
        assert_eq!(with_port("[fe80::1]:6000"), "[fe80::1]:6000");
    }
}
