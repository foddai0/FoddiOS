//! The CISA Known Exploited Vulnerabilities catalog (A4 step 4,
//! ADR-0035): flaws that attackers are using now, by vendor and product.
//!
//! The catalog is one JSON document of over a megabyte, so it is read as
//! it arrives: [`Splitter`] cuts out each entry of its `vulnerabilities`
//! array, [`Entry::parse`] reads the fields, and [`matches`] says whether
//! an entry is about something on the user's computer or network (the
//! makers of their devices, the products their banners name).

/// The catalog's address (CISA's official feed).
pub const HOST: &str = "www.cisa.gov";
pub const PATH: &str = "/sites/default/files/feeds/known_exploited_vulnerabilities.json";

/// The longest entry kept; longer ones are skipped.
pub const MAX_ENTRY: usize = 16 * 1024;

/// Cuts the entries of the catalog's `vulnerabilities` array out of the
/// document, piece by piece.
pub struct Splitter {
    buf: [u8; MAX_ENTRY],
    len: usize,
    depth: u32,
    in_string: bool,
    escape: bool,
    /// The current entry did not fit and is skipped.
    overflow: bool,
    /// Entries seen (also those skipped).
    pub entries: u32,
}

impl Default for Splitter {
    fn default() -> Self {
        Self::new()
    }
}

impl Splitter {
    pub const fn new() -> Splitter {
        Splitter {
            buf: [0; MAX_ENTRY],
            len: 0,
            depth: 0,
            in_string: false,
            escape: false,
            overflow: false,
            entries: 0,
        }
    }

    /// Takes the next piece of the document; calls `each` with every entry
    /// (an object at depth 3: document, array, entry) completed in it.
    pub fn push(&mut self, data: &[u8], mut each: impl FnMut(&[u8])) {
        for &c in data {
            let inside = self.depth >= 3;
            if inside {
                if self.len < self.buf.len() {
                    self.buf[self.len] = c;
                    self.len += 1;
                } else {
                    self.overflow = true;
                }
            }
            if self.in_string {
                if self.escape {
                    self.escape = false;
                } else if c == b'\\' {
                    self.escape = true;
                } else if c == b'"' {
                    self.in_string = false;
                }
                continue;
            }
            match c {
                b'"' => self.in_string = true,
                b'{' | b'[' => {
                    self.depth += 1;
                    if self.depth == 3 && c == b'{' {
                        self.buf[0] = c;
                        self.len = 1;
                        self.overflow = false;
                    }
                }
                b'}' | b']' => {
                    if self.depth == 3 && c == b'}' {
                        self.entries += 1;
                        if !self.overflow {
                            each(&self.buf[..self.len]);
                        }
                        self.len = 0;
                    }
                    self.depth = self.depth.saturating_sub(1);
                }
                _ => {}
            }
        }
    }
}

/// A short text field of an entry.
#[derive(Clone, Copy)]
pub struct Field<const N: usize> {
    b: [u8; N],
    len: usize,
}

impl<const N: usize> Field<N> {
    const EMPTY: Self = Field { b: [0; N], len: 0 };

    pub(crate) fn read(entry: &[u8], key: &str) -> Self {
        Self::from_value(foddi_json::field(entry, key))
    }

    pub(crate) fn from_value(v: Option<&[u8]>) -> Self {
        let mut f = Self::EMPTY;
        if let Some(v) = v {
            f.len = foddi_json::string(v, &mut f.b).unwrap_or(0);
        }
        f
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.b[..self.len]).unwrap_or("")
    }
}

/// The fields of an entry FoddiOS uses.
#[derive(Clone, Copy)]
pub struct Entry {
    pub cve: Field<24>,
    pub vendor: Field<48>,
    pub product: Field<64>,
    pub name: Field<120>,
    pub added: Field<12>,
    /// Known to be used in ransomware campaigns.
    pub ransomware: bool,
}

impl Entry {
    pub fn parse(entry: &[u8]) -> Option<Entry> {
        let e = Entry {
            cve: Field::read(entry, "cveID"),
            vendor: Field::read(entry, "vendorProject"),
            product: Field::read(entry, "product"),
            name: Field::read(entry, "vulnerabilityName"),
            added: Field::read(entry, "dateAdded"),
            ransomware: Field::<16>::read(entry, "knownRansomwareCampaignUse")
                .as_str()
                .eq_ignore_ascii_case("known"),
        };
        e.cve.as_str().starts_with("CVE-").then_some(e)
    }
}

fn contains_ci(hay: &str, needle: &str) -> bool {
    let (h, n) = (hay.as_bytes(), needle.as_bytes());
    !n.is_empty() && h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

/// Whether `entry` is about one of `watch`: a maker (matched against the
/// catalog's vendor) or a product name from a banner (matched against
/// vendor and product). Terms shorter than three letters match nothing.
pub fn matches<'a>(entry: &Entry, watch: &[&'a str]) -> Option<&'a str> {
    watch.iter().copied().find(|w| {
        w.len() >= 3
            && (entry.vendor.as_str().eq_ignore_ascii_case(w)
                || contains_ci(entry.product.as_str(), w)
                || contains_ci(entry.vendor.as_str(), w))
    })
}

/// The first word of a banner and the version right after it (empty when
/// there is none).
fn product_and_version(banner: &str) -> (&str, &str) {
    let end =
        banner.find(|c: char| !(c.is_ascii_alphanumeric() || c == '-')).unwrap_or(banner.len());
    let (word, rest) = banner.split_at(end);
    let Some(rest) = rest.strip_prefix(['/', '_', ' ']) else { return (word, "") };
    let rest = rest.strip_prefix(['v', 'V']).unwrap_or(rest);
    let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '.')).unwrap_or(rest.len());
    let v = rest[..end].trim_end_matches('.');
    (word, if v.starts_with(|c: char| c.is_ascii_digit()) { v } else { "" })
}

/// What an SSH banner says about its program.
fn ssh_software(banner: &str) -> Option<&str> {
    banner.strip_prefix("SSH-2.0-").or_else(|| banner.strip_prefix("SSH-1.99-"))
}

/// The product a banner names, as a watch term: `SSH-2.0-OpenSSH_9.6` is
/// OpenSSH, `Boa/0.94.14rc21` is Boa, `FoddiCam 1.4 login:` is FoddiCam.
/// Watch terms are searched on the internet, so a word counts only in an SSH
/// banner or with a version after it: `annas-nas login:` is the name the
/// owner gave the device.
pub fn banner_product(banner: &str) -> &str {
    let ssh = ssh_software(banner);
    let (word, version) = product_and_version(ssh.unwrap_or(banner));
    // Words that name no product.
    const NOT: [&str; 6] = ["HTTP", "RTSP", "login", "Password", "Welcome", "220"];
    let named = word.len() >= 3 && !NOT.iter().any(|n| word.eq_ignore_ascii_case(n));
    // `annas_2` is a name, not version 2 of a product.
    let versioned = version.contains('.') && !banner[word.len()..].starts_with('_');
    if named && (ssh.is_some() || versioned) { word } else { "" }
}

/// The version that follows the product in a banner: `9.6p1` in
/// `SSH-2.0-OpenSSH_9.6p1 Debian-1`, `0.94.14rc21` in `Boa/0.94.14rc21`.
pub fn banner_version(banner: &str) -> &str {
    if banner_product(banner).is_empty() {
        return "";
    }
    product_and_version(ssh_software(banner).unwrap_or(banner)).1
}

/// The maker of a device as a watch term: its first word, unless it names
/// a virtual card or a randomised address.
pub fn maker_term(vendor: &str) -> &str {
    if vendor.contains("virtual") || vendor.contains("QEMU") || vendor.contains("random") {
        return "";
    }
    vendor.split(' ').next().unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &[u8] = br#"{"title":"CISA Catalog of Known Exploited Vulnerabilities","catalogVersion":"2026.12.17","count":3,
"vulnerabilities":[
{"cveID":"CVE-2021-36260","vendorProject":"Hikvision","product":"Various Products","vulnerabilityName":"Hikvision Improper Input Validation","dateAdded":"2022-01-10","shortDescription":"A command injection {with braces} and \"quotes\"","knownRansomwareCampaignUse":"Unknown","cwes":["CWE-20"]},
{"cveID":"CVE-2099-0001","vendorProject":"FoddiCam","product":"FoddiCam Firmware","vulnerabilityName":"FoddiCam Telnet Default Password","dateAdded":"2026-12-01","knownRansomwareCampaignUse":"Known","cwes":[]},
{"cveID":"CVE-2023-0002","vendorProject":"Microsoft","product":"Windows","vulnerabilityName":"x","dateAdded":"2023-01-01"}
]}"#;

    #[test]
    fn splits_across_pieces() {
        for piece in [1usize, 7, 64, DOC.len()] {
            let mut s = Splitter::new();
            let mut cves = [[0u8; 24]; 4];
            let mut n = 0;
            for chunk in DOC.chunks(piece) {
                s.push(chunk, |e| {
                    let e = Entry::parse(e).unwrap();
                    cves[n][..e.cve.len].copy_from_slice(e.cve.as_str().as_bytes());
                    n += 1;
                });
            }
            assert_eq!((n, s.entries), (3, 3), "piece {piece}");
            assert!(cves[1].starts_with(b"CVE-2099-0001"));
        }
    }

    #[test]
    fn matching() {
        let mut s = Splitter::new();
        let mut found = 0;
        s.push(DOC, |e| {
            let e = Entry::parse(e).unwrap();
            if let Some(w) = matches(&e, &["FoddiCam", "BaseHTTP", "", "ab"]) {
                assert_eq!(w, "FoddiCam");
                assert!(e.ransomware);
                assert_eq!(e.name.as_str(), "FoddiCam Telnet Default Password");
                found += 1;
            }
            if matches(&e, &["hikvision"]).is_some() {
                found += 10;
            }
        });
        assert_eq!(found, 11);
    }

    #[test]
    fn terms() {
        assert_eq!(banner_product("SSH-2.0-OpenSSH_9.6"), "OpenSSH");
        assert_eq!(banner_product("Boa/0.94.14rc21"), "Boa");
        assert_eq!(banner_product("FoddiCam 1.4 login:"), "FoddiCam");
        for name in [
            "annas-nas login:",
            "annas-nas.local login:",
            "annas_nas login:",
            "annas_2 login:",
            "Anna 2 login:",
            "Anna's NAS login:",
            "annas-nas",
        ] {
            assert_eq!(banner_product(name), "", "{name}");
        }
        assert_eq!(banner_product("HTTP/1.1 404 Not Found"), "");
        assert_eq!(banner_product("login:"), "");
        assert_eq!(banner_version("SSH-2.0-OpenSSH_9.6p1 Debian-1"), "9.6p1");
        assert_eq!(banner_version("Boa/0.94.14rc21"), "0.94.14rc21");
        assert_eq!(banner_version("FoddiCam v1.4."), "1.4");
        assert_eq!(banner_version("FoddiCam login:"), "");
        assert_eq!(banner_version("HTTP/1.1 404 Not Found"), "");
        assert_eq!(maker_term("Hikvision"), "Hikvision");
        assert_eq!(maker_term("TP-Link"), "TP-Link");
        assert_eq!(maker_term("QEMU user network"), "");
        assert_eq!(maker_term("VMware virtual card"), "");
    }

    #[test]
    fn long_entry_skipped() {
        let mut s = Splitter::new();
        let mut doc = [b' '; 20000];
        let head = br#"{"vulnerabilities":[{"cveID":"CVE-1","x":""#;
        doc[..head.len()].copy_from_slice(head);
        let tail = br#""},{"cveID":"CVE-2024-1","vendorProject":"A"}]}"#;
        doc[20000 - tail.len()..].copy_from_slice(tail);
        let mut n = 0;
        s.push(&doc, |_| n += 1);
        assert_eq!((n, s.entries), (1, 2));
    }
}
