//! Self-signed server certificates (RFC 5280) with a P-256 key, for
//! servers that have no certificate from an authority, such as the web
//! administration panel on a home network. Browsers warn about them; the
//! connection is still encrypted, and the user can check the fingerprint.

use crate::der;
use foddi_crypto::hash::{Hash, Sha256};
use foddi_crypto::p256;

/// ecdsa-with-SHA256 (1.2.840.10045.4.3.2).
const ECDSA_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02];
/// id-ecPublicKey (1.2.840.10045.2.1).
const EC_PUBLIC_KEY: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
/// prime256v1 (1.2.840.10045.3.1.7).
const PRIME256V1: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
/// commonName (2.5.4.3).
const COMMON_NAME: &[u8] = &[0x55, 0x04, 0x03];
/// subjectAltName (2.5.29.17).
const SUBJECT_ALT_NAME: &[u8] = &[0x55, 0x1d, 0x11];
/// extKeyUsage (2.5.29.37) and id-kp-serverAuth (1.3.6.1.5.5.7.3.1).
const EXT_KEY_USAGE: &[u8] = &[0x55, 0x1d, 0x25];
const SERVER_AUTH: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01];
const UTF8_STRING: u8 = 0x0c;

/// A DER writer into a caller's buffer. Constructed elements are opened,
/// filled and closed; closing writes the shortest length and moves the
/// contents into place.
pub struct Writer<'a> {
    buf: &'a mut [u8],
    len: usize,
    ok: bool,
}

impl<'a> Writer<'a> {
    pub fn new(buf: &'a mut [u8]) -> Self {
        Writer { buf, len: 0, ok: true }
    }

    pub fn bytes(&mut self, data: &[u8]) {
        match self.buf.get_mut(self.len..self.len + data.len()) {
            Some(dst) => {
                dst.copy_from_slice(data);
                self.len += data.len();
            }
            None => self.ok = false,
        }
    }

    /// Opens an element with `tag`; returns where its contents start.
    pub fn open(&mut self, tag: u8) -> usize {
        self.bytes(&[tag]);
        self.len
    }

    /// Closes the element whose contents started at `start`.
    pub fn close(&mut self, start: usize) {
        if !self.ok {
            return;
        }
        let n = self.len - start;
        let mut head = [0u8; 3];
        let head = match n {
            0..=0x7f => {
                head[0] = n as u8;
                &head[..1]
            }
            0x80..=0xff => {
                head[..2].copy_from_slice(&[0x81, n as u8]);
                &head[..2]
            }
            0x100..=0xffff => {
                head.copy_from_slice(&[0x82, (n >> 8) as u8, n as u8]);
                &head[..3]
            }
            _ => {
                self.ok = false;
                return;
            }
        };
        let h = head.len();
        if self.len + h > self.buf.len() {
            self.ok = false;
            return;
        }
        self.buf.copy_within(start..self.len, start + h);
        self.buf[start..start + h].copy_from_slice(head);
        self.len += h;
    }

    /// A whole primitive element.
    pub fn element(&mut self, tag: u8, value: &[u8]) {
        let at = self.open(tag);
        self.bytes(value);
        self.close(at);
    }

    /// An unsigned big-endian integer (a leading zero is added when the
    /// top bit is set, leading zeros are dropped).
    pub fn uint(&mut self, value: &[u8]) {
        let first = value.iter().position(|&b| b != 0).unwrap_or(value.len().saturating_sub(1));
        let v = &value[first.min(value.len())..];
        let at = self.open(der::INTEGER);
        if v.first().is_none_or(|&b| b & 0x80 != 0) {
            self.bytes(&[0]);
        }
        self.bytes(v);
        self.close(at);
    }

    pub fn finish(self) -> Option<usize> {
        self.ok.then_some(self.len)
    }

    fn written(&self, from: usize) -> &[u8] {
        &self.buf[from..self.len]
    }
}

/// What goes into a certificate.
pub struct Params<'a> {
    /// The subject's (and issuer's) common name.
    pub name: &'a str,
    /// IPv4 addresses and DNS names the certificate is valid for.
    pub ips: &'a [[u8; 4]],
    pub dns: &'a [&'a str],
    /// Valid from this time (seconds since 1970) for `days` days.
    pub not_before: u64,
    pub days: u64,
    /// The serial number: positive, at most 20 bytes.
    pub serial: [u8; 16],
}

/// Writes a self-signed X.509 v3 certificate (DER) for the P-256 key
/// `secret` into `out`; returns its length, or `None` if `out` is too
/// small.
pub fn self_signed(secret: &[u8; 32], p: &Params, out: &mut [u8]) -> Option<usize> {
    let public = p256::public_key(secret);
    let mut w = Writer::new(out);
    let cert = w.open(der::SEQUENCE);
    let tbs = w.open(der::SEQUENCE);
    let version = w.open(0xa0);
    w.uint(&[2]);
    w.close(version);
    let mut serial = p.serial;
    serial[0] &= 0x7f;
    serial[0] |= 0x40;
    w.uint(&serial);
    algorithm(&mut w);
    name(&mut w, p.name);
    let validity = w.open(der::SEQUENCE);
    time(&mut w, p.not_before);
    time(&mut w, p.not_before + p.days * 86_400);
    w.close(validity);
    name(&mut w, p.name);
    let spki = w.open(der::SEQUENCE);
    let alg = w.open(der::SEQUENCE);
    w.element(der::OID, EC_PUBLIC_KEY);
    w.element(der::OID, PRIME256V1);
    w.close(alg);
    let bits = w.open(der::BIT_STRING);
    w.bytes(&[0]);
    w.bytes(&public);
    w.close(bits);
    w.close(spki);
    let exts_outer = w.open(0xa3);
    let exts = w.open(der::SEQUENCE);
    // subjectAltName: the addresses and names.
    let ext = w.open(der::SEQUENCE);
    w.element(der::OID, SUBJECT_ALT_NAME);
    let octets = w.open(der::OCTET_STRING);
    let names = w.open(der::SEQUENCE);
    for dns in p.dns {
        w.element(0x82, dns.as_bytes());
    }
    for ip in p.ips {
        w.element(0x87, ip);
    }
    w.close(names);
    w.close(octets);
    w.close(ext);
    // extKeyUsage: a TLS server.
    let ext = w.open(der::SEQUENCE);
    w.element(der::OID, EXT_KEY_USAGE);
    let octets = w.open(der::OCTET_STRING);
    let usages = w.open(der::SEQUENCE);
    w.element(der::OID, SERVER_AUTH);
    w.close(usages);
    w.close(octets);
    w.close(ext);
    w.close(exts);
    w.close(exts_outer);
    w.close(tbs);
    let mut digest = [0u8; 32];
    Sha256::digest(w.written(tbs - 1), &mut digest);
    algorithm(&mut w);
    let bits = w.open(der::BIT_STRING);
    w.bytes(&[0]);
    signature(&mut w, secret, &digest);
    w.close(bits);
    w.close(cert);
    w.finish()
}

/// An ECDSA signature value: SEQUENCE { r INTEGER, s INTEGER }.
pub fn signature(w: &mut Writer, secret: &[u8; 32], digest: &[u8; 32]) {
    let (r, s) = p256::ecdsa_sign(secret, digest);
    let seq = w.open(der::SEQUENCE);
    w.uint(&r);
    w.uint(&s);
    w.close(seq);
}

fn algorithm(w: &mut Writer) {
    let alg = w.open(der::SEQUENCE);
    w.element(der::OID, ECDSA_SHA256);
    w.close(alg);
}

fn name(w: &mut Writer, cn: &str) {
    let seq = w.open(der::SEQUENCE);
    let set = w.open(der::SET);
    let atv = w.open(der::SEQUENCE);
    w.element(der::OID, COMMON_NAME);
    w.element(UTF8_STRING, cn.as_bytes());
    w.close(atv);
    w.close(set);
    w.close(seq);
}

/// UTCTime before 2050, GeneralizedTime from then on (RFC 5280 4.1.2.5).
fn time(w: &mut Writer, secs: u64) {
    let (y, mo, d) = civil(secs / 86_400);
    let t = secs % 86_400;
    let (h, mi, s) = (t / 3600, t / 60 % 60, t % 60);
    let mut text = [0u8; 15];
    let mut n = 0;
    let mut put2 = |v: u64, text: &mut [u8; 15]| {
        text[n] = b'0' + (v / 10 % 10) as u8;
        text[n + 1] = b'0' + (v % 10) as u8;
        n += 2;
    };
    let tag = if y < 2050 {
        put2(y % 100, &mut text);
        der::UTC_TIME
    } else {
        put2(y / 100, &mut text);
        put2(y % 100, &mut text);
        der::GENERALIZED_TIME
    };
    for v in [mo, d, h, mi, s] {
        put2(v, &mut text);
    }
    text[n] = b'Z';
    w.element(tag, &text[..n + 1]);
}

/// Year, month and day of a day count since 1970-01-01 (the proleptic
/// Gregorian calendar, counted in 400-year eras).
fn civil(days: u64) -> (u64, u64, u64) {
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + (m <= 2) as u64;
    (y, m, d)
}

/// The SHA-256 fingerprint of a certificate, as browsers show it.
pub fn fingerprint(cert: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    Sha256::digest(cert, &mut out);
    out
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::x509::Certificate;

    #[test]
    fn dates() {
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(11_016), (2000, 2, 29));
        assert_eq!(civil(20_799), (2026, 12, 12));
        assert_eq!(civil(29_220), (2050, 1, 1));
    }

    #[test]
    fn integers() {
        let mut buf = [0u8; 16];
        let mut w = Writer::new(&mut buf);
        w.uint(&[0, 0, 0x80]);
        w.uint(&[0, 0]);
        let n = w.finish().unwrap();
        assert_eq!(&buf[..n], &[2, 2, 0, 0x80, 2, 1, 0]);
    }

    #[test]
    fn self_signed_parses_and_verifies() {
        let secret = [0x11u8; 32];
        let params = Params {
            name: "FoddiOS server",
            ips: &[[10, 0, 2, 15]],
            dns: &["foddios.local"],
            not_before: 1_797_000_000,
            days: 3650,
            serial: [0xab; 16],
        };
        let mut out = [0u8; 1024];
        let n = self_signed(&secret, &params, &mut out).unwrap();
        let cert = Certificate::parse(&out[..n]).unwrap();
        assert!(cert.signed_by(&cert.key));
        assert!(cert.matches_host("foddios.local"));
        assert!(!cert.matches_host("other.local"));
        // OpenSSL (through Python's cryptography) reads it too.
        let path = std::env::temp_dir().join("foddi-cert-test.der");
        std::fs::write(&path, &out[..n]).unwrap();
        let script = std::format!(
            "from cryptography import x509\n\
             from cryptography.hazmat.primitives.asymmetric import ec\n\
             c = x509.load_der_x509_certificate(open('{}','rb').read())\n\
             c.public_key().verify(c.signature, c.tbs_certificate_bytes, ec.ECDSA(c.signature_hash_algorithm))\n\
             san = c.extensions.get_extension_for_class(x509.SubjectAlternativeName).value\n\
             print(c.subject.rfc4514_string(), [str(i) for i in san.get_values_for_type(x509.IPAddress)], c.not_valid_after_utc.year)",
            path.display()
        );
        let run = std::process::Command::new("python3").arg("-c").arg(&script).output();
        match run {
            Ok(o) if o.status.success() => {
                let text = std::string::String::from_utf8_lossy(&o.stdout);
                assert!(text.contains("CN=FoddiOS server"), "{text}");
                assert!(text.contains("10.0.2.15"), "{text}");
                assert!(text.contains("2036"), "{text}");
            }
            Ok(o) => panic!("{}", std::string::String::from_utf8_lossy(&o.stderr)),
            Err(_) => std::println!("python3 not found, skipping the OpenSSL check"),
        }
    }
}
