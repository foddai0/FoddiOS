//! The NVD CVE API 2.0 (A4 step 4, ADR-0035): the National Vulnerability
//! Database's records of known flaws, searched by keyword for each maker
//! and product the Security Center found on the network.
//!
//! An answer is a JSON document with `totalResults` and a
//! `vulnerabilities` array of `{"cve": {...}}` objects, cut out as they
//! arrive by [`crate::kev::Splitter`] (same depth) and read by
//! [`Cve::parse`]. NVD's terms of use ask every product that uses the API
//! to show [`NOTICE`].

use core::cmp::Ordering;

use crate::kev::Field;

pub const HOST: &str = "services.nvd.nist.gov";
pub const PATH: &str = "/rest/json/cves/2.0";
/// Records asked for per keyword: a few for a maker, more when the
/// product's version is known and each record is checked against it.
pub const PER_QUERY: &str = "20";
pub const PER_VERSION: &str = "200";
/// Without an API key NVD allows 5 requests in 30 seconds; one every this
/// many milliseconds stays well below. With at most a few searches a day
/// a personal key would save under a minute, so none is asked for.
pub const GAP_MS: u64 = 7_000;
/// The notice NVD's terms of use ask products to display.
pub const NOTICE: &str =
    "This product uses the NVD API but is not endorsed or certified by the NVD.";

/// Writes the query path for `keyword` into `out`; `None` when the
/// keyword has characters that would need escaping (makers and products
/// come from banners: only letters, digits, `-`, `_` and `.` are sent).
pub fn query<'a>(keyword: &str, records: &str, out: &'a mut [u8]) -> Option<&'a str> {
    let ok = !keyword.is_empty()
        && keyword.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'));
    if !ok {
        return None;
    }
    let mut n = 0;
    for part in [PATH, "?keywordSearch=", keyword, "&resultsPerPage=", records] {
        out.get_mut(n..n + part.len())?.copy_from_slice(part.as_bytes());
        n += part.len();
    }
    core::str::from_utf8(&out[..n]).ok()
}

/// `totalResults` from the start of an answer, if it is there.
pub fn total(head: &[u8]) -> Option<u32> {
    let key = b"\"totalResults\"";
    let at = head.windows(key.len()).position(|w| w == key)? + key.len();
    let rest = &head[at..];
    let start = rest.iter().position(|c| c.is_ascii_digit())?;
    if rest[..start].iter().any(|&c| c != b':' && !c.is_ascii_whitespace()) {
        return None;
    }
    let mut v: u32 = 0;
    for &c in rest[start..].iter().take_while(|c| c.is_ascii_digit()) {
        v = v.saturating_mul(10).saturating_add((c - b'0') as u32);
    }
    Some(v)
}

/// What the Security Center keeps of a record.
#[derive(Clone, Copy)]
pub struct Cve {
    pub id: Field<24>,
    /// CVSS base score times ten (98 for 9.8); 0 when not scored yet.
    pub score: u16,
    pub severity: Field<12>,
    pub description: Field<200>,
}

/// A JSON number such as `9.8` as tenths.
fn tenths(v: &[u8]) -> u16 {
    let s = core::str::from_utf8(v).unwrap_or("").trim();
    let (whole, frac) = s.split_once('.').unwrap_or((s, "0"));
    let w: u16 = whole.parse().unwrap_or(0);
    let f: u16 = frac.get(..1).and_then(|d| d.parse().ok()).unwrap_or(0);
    (w * 10 + f).min(100)
}

impl Cve {
    /// Reads one `{"cve": {...}}` entry.
    pub fn parse(entry: &[u8]) -> Option<Cve> {
        let cve = foddi_json::field(entry, "cve")?;
        let id = Field::from_value(foddi_json::field(cve, "id"));
        if !id.as_str().starts_with("CVE-") {
            return None;
        }
        let mut description = Field::from_value(None);
        if let Some(list) = foddi_json::field(cve, "descriptions") {
            foddi_json::items(list, |d| {
                if description.as_str().is_empty()
                    && foddi_json::is(foddi_json::field(d, "lang"), "en")
                {
                    description = Field::from_value(foddi_json::field(d, "value"));
                }
            });
        }
        let (mut score, mut severity) = (0, Field::from_value(None));
        if let Some(metrics) = foddi_json::field(cve, "metrics") {
            for key in ["cvssMetricV40", "cvssMetricV31", "cvssMetricV30"] {
                let Some(list) = foddi_json::field(metrics, key) else { continue };
                let mut first = None;
                foddi_json::items(list, |m| {
                    if first.is_none() {
                        first = foddi_json::field(m, "cvssData");
                    }
                });
                if let Some(data) = first {
                    score = foddi_json::field(data, "baseScore").map_or(0, tenths);
                    severity = Field::from_value(foddi_json::field(data, "baseSeverity"));
                    break;
                }
            }
        }
        Some(Cve { id, score, severity, description })
    }
}

/// Compares two versions part by part, numbers as numbers: `1.10` is after
/// `1.9`, `9.6p1` after `9.6`.
fn compare(a: &str, b: &str) -> Ordering {
    /// The next run of digits or of letters; dots only separate.
    fn part<'a>(s: &mut &'a str) -> &'a str {
        *s = s.trim_start_matches(|c: char| !c.is_ascii_alphanumeric());
        let digits = s.starts_with(|c: char| c.is_ascii_digit());
        let end = s
            .find(|c: char| !c.is_ascii_alphanumeric() || c.is_ascii_digit() != digits)
            .unwrap_or(s.len());
        let (p, rest) = s.split_at(end);
        *s = rest;
        p
    }
    let (mut a, mut b) = (a, b);
    loop {
        let (x, y) = (part(&mut a), part(&mut b));
        if x.is_empty() || y.is_empty() {
            return x.len().cmp(&y.len());
        }
        let order = match (x.parse::<u64>(), y.parse::<u64>()) {
            (Ok(x), Ok(y)) => x.cmp(&y),
            _ => x
                .bytes()
                .map(|c| c.to_ascii_lowercase())
                .cmp(y.bytes().map(|c| c.to_ascii_lowercase())),
        };
        if order != Ordering::Equal {
            return order;
        }
    }
}

/// Whether one `cpeMatch` of a record covers `product` at `version`.
fn covers(m: &[u8], product: &str, version: &str) -> bool {
    if foddi_json::field(m, "vulnerable") != Some(b"true") {
        return false;
    }
    let criteria = Field::<160>::from_value(foddi_json::field(m, "criteria"));
    // cpe:2.3:part:vendor:product:version:update:...
    let mut parts = criteria.as_str().split(':').skip(4);
    let (Some(p), Some(v)) = (parts.next(), parts.next()) else { return false };
    if !p.eq_ignore_ascii_case(product) {
        return false;
    }
    if v != "*" {
        return v != "-" && compare(version, v) == Ordering::Equal;
    }
    let bound = |key, ok: fn(Ordering) -> bool| {
        let limit = Field::<32>::from_value(foddi_json::field(m, key));
        (!limit.as_str().is_empty()).then(|| ok(compare(version, limit.as_str())))
    };
    let bounds = [
        bound("versionStartIncluding", Ordering::is_ge),
        bound("versionStartExcluding", Ordering::is_gt),
        bound("versionEndIncluding", Ordering::is_le),
        bound("versionEndExcluding", Ordering::is_lt),
    ];
    // Without any bound every version is meant.
    bounds.into_iter().flatten().all(|ok| ok)
}

/// Whether a `{"cve": {...}}` entry says that `product` at `version` is
/// affected (NVD's `configurations`). A record that is not analysed yet
/// has none, and counts as not affected.
pub fn affects(entry: &[u8], product: &str, version: &str) -> bool {
    let Some(list) = foddi_json::path(entry, &["cve", "configurations"]) else { return false };
    let mut hit = false;
    foddi_json::items(list, |c| {
        let Some(nodes) = foddi_json::field(c, "nodes") else { return };
        foddi_json::items(nodes, |n| {
            let Some(matches) = foddi_json::field(n, "cpeMatch") else { return };
            foddi_json::items(matches, |m| hit |= covers(m, product, version));
        });
    });
    hit
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kev::Splitter;

    const ANSWER: &[u8] = br#"{"resultsPerPage":2,"startIndex":0,"totalResults":2,"format":"NVD_CVE","version":"2.0","timestamp":"2026-12-17T00:00:00.000",
"vulnerabilities":[
{"cve":{"id":"CVE-2099-0002","sourceIdentifier":"x","published":"2026-12-01T00:00:00.000","vulnStatus":"Analyzed",
 "descriptions":[{"lang":"es","value":"Clave"},{"lang":"en","value":"FoddiCam firmware before 2.0 ships a fixed Telnet password."}],
 "metrics":{"cvssMetricV31":[{"type":"Primary","cvssData":{"version":"3.1","baseScore":9.8,"baseSeverity":"CRITICAL"}}]},
 "references":[{"url":"https://example.com/{advisory}"}]}},
{"cve":{"id":"CVE-2099-0003","descriptions":[{"lang":"en","value":"A minor flaw."}],
 "metrics":{"cvssMetricV30":[{"cvssData":{"baseScore":4,"baseSeverity":"MEDIUM"}}]}}}
]}"#;

    #[test]
    fn reads_records() {
        assert_eq!(total(ANSWER), Some(2));
        let mut s = Splitter::new();
        let mut seen = [(0u16, false); 2];
        let mut n = 0;
        for piece in ANSWER.chunks(37) {
            s.push(piece, |e| {
                let c = Cve::parse(e).unwrap();
                seen[n] = (c.score, c.description.as_str().starts_with("FoddiCam"));
                if n == 0 {
                    assert_eq!(c.id.as_str(), "CVE-2099-0002");
                    assert_eq!(c.severity.as_str(), "CRITICAL");
                }
                n += 1;
            });
        }
        assert_eq!(seen, [(98, true), (40, false)]);
    }

    #[test]
    fn queries() {
        let mut b = [0u8; 128];
        assert_eq!(
            query("FoddiCam", PER_QUERY, &mut b),
            Some("/rest/json/cves/2.0?keywordSearch=FoddiCam&resultsPerPage=20")
        );
        assert_eq!(query("two words", PER_QUERY, &mut b), None);
        assert_eq!(query("a&b", PER_QUERY, &mut b), None);
        assert_eq!(query("", PER_QUERY, &mut b), None);
        assert_eq!(total(b"{\"totalResults\": 1234,"), Some(1234));
        assert_eq!(total(b"{\"resultsPerPage\":20"), None);
    }

    #[test]
    fn versions() {
        for (a, b) in [("1.9", "1.10"), ("9.6", "9.6p1"), ("0.94.13", "0.94.14rc21"), ("1", "1.0")]
        {
            assert_eq!(compare(a, b), Ordering::Less, "{a} {b}");
            assert_eq!(compare(b, a), Ordering::Greater, "{b} {a}");
        }
        assert_eq!(compare("1.4.35", "1.4.35"), Ordering::Equal);

        let entry = br#"{"cve":{"id":"CVE-2099-0002","configurations":[{"nodes":[{"operator":"OR","negate":false,"cpeMatch":[
            {"vulnerable":true,"criteria":"cpe:2.3:a:foddi:foddicam:*:*:*:*:*:*:*:*","versionStartIncluding":"1.2","versionEndExcluding":"2.0"},
            {"vulnerable":true,"criteria":"cpe:2.3:a:foddi:foddicam:3.1:*:*:*:*:*:*:*"},
            {"vulnerable":true,"criteria":"cpe:2.3:a:foddi:foddicam:-:*:*:*:*:*:*:*"},
            {"vulnerable":false,"criteria":"cpe:2.3:h:foddi:camera:*:*:*:*:*:*:*:*"}]}]}]}}"#;
        for (v, yes) in
            [("1.1", false), ("1.2", true), ("1.10", true), ("2.0", false), ("3.1", true)]
        {
            assert_eq!(affects(entry, "FoddiCam", v), yes, "{v}");
        }
        assert!(!affects(entry, "camera", "1.2"));
        assert!(!affects(entry, "Foddi", "1.2"));
        assert!(!affects(br#"{"cve":{"id":"CVE-1"}}"#, "FoddiCam", "1.2"));
    }
}
