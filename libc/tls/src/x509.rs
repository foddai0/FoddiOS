//! X.509 certificates (RFC 5280): parsing, signature checks, chain
//! building to a trusted root and host name matching (RFC 6125).

use crate::Error;
use crate::der::{self, Der, Element};
use foddi_crypto::sig::{self, Curve, HashAlg};

// Object identifiers, as their DER contents.
const OID_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
const OID_SHA256_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0b];
const OID_SHA384_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0c];
const OID_SHA512_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0d];
const OID_EC_KEY: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
const OID_P256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
const OID_P384: &[u8] = &[0x2b, 0x81, 0x04, 0x00, 0x22];
const OID_ECDSA_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02];
const OID_ECDSA_SHA384: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x03];
const OID_ECDSA_SHA512: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x04];
// Extensions (2.5.29.x).
const OID_KEY_USAGE: &[u8] = &[0x55, 0x1d, 0x0f];
const OID_SAN: &[u8] = &[0x55, 0x1d, 0x11];
const OID_BASIC_CONSTRAINTS: &[u8] = &[0x55, 0x1d, 0x13];
const OID_NAME_CONSTRAINTS: &[u8] = &[0x55, 0x1d, 0x1e];
const OID_POLICIES: &[u8] = &[0x55, 0x1d, 0x20];
const OID_POLICY_CONSTRAINTS: &[u8] = &[0x55, 0x1d, 0x24];
const OID_EKU: &[u8] = &[0x55, 0x1d, 0x25];
const OID_INHIBIT_ANY: &[u8] = &[0x55, 0x1d, 0x36];
// Extended key usages.
const OID_SERVER_AUTH: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01];
const OID_ANY_EKU: &[u8] = &[0x55, 0x1d, 0x25, 0x00];

/// A public key from a certificate.
#[derive(Clone, Copy)]
pub enum PublicKey<'a> {
    Rsa { n: &'a [u8], e: &'a [u8] },
    Ec { curve: Curve, point: &'a [u8] },
}

/// How a certificate is signed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SigAlg {
    RsaPkcs1(HashAlg),
    Ecdsa(HashAlg),
}

/// The parts of a certificate FoddiOS checks.
#[derive(Clone, Copy)]
pub struct Certificate<'a> {
    pub tbs: &'a [u8],
    pub sig_alg: SigAlg,
    pub signature: &'a [u8],
    /// The serial number INTEGER's contents (big-endian).
    pub serial: &'a [u8],
    /// Issuer and subject names, as their whole DER encoding (compared
    /// byte for byte).
    pub issuer: &'a [u8],
    pub subject: &'a [u8],
    pub not_before: i64,
    pub not_after: i64,
    pub key: PublicKey<'a>,
    /// basicConstraints: whether this is a CA, and its path length limit.
    pub is_ca: bool,
    pub path_len: Option<u8>,
    /// keyUsage bits (bit 0 = digitalSignature ... bit 5 = keyCertSign),
    /// when present.
    pub key_usage: Option<u16>,
    /// The contents of subjectAltName (a sequence of GeneralNames).
    pub alt_names: Option<&'a [u8]>,
    /// False when extendedKeyUsage is present without serverAuth.
    pub server_auth: bool,
}

fn sig_alg(alg: &[u8]) -> Result<SigAlg, Error> {
    let mut d = Der::new(alg);
    let oid = d.expect(der::OID)?;
    Ok(match oid {
        OID_SHA256_RSA => SigAlg::RsaPkcs1(HashAlg::Sha256),
        OID_SHA384_RSA => SigAlg::RsaPkcs1(HashAlg::Sha384),
        OID_SHA512_RSA => SigAlg::RsaPkcs1(HashAlg::Sha512),
        OID_ECDSA_SHA256 => SigAlg::Ecdsa(HashAlg::Sha256),
        OID_ECDSA_SHA384 => SigAlg::Ecdsa(HashAlg::Sha384),
        OID_ECDSA_SHA512 => SigAlg::Ecdsa(HashAlg::Sha512),
        _ => return Err(Error::UnsupportedAlgorithm),
    })
}

fn public_key(spki: &[u8]) -> Result<PublicKey<'_>, Error> {
    let mut d = Der::new(spki);
    let mut alg = Der::new(d.expect(der::SEQUENCE)?);
    let bits = d.expect(der::BIT_STRING)?;
    if bits.first() != Some(&0) {
        return Err(Error::BadCertificate);
    }
    let bits = &bits[1..];
    match alg.expect(der::OID)? {
        OID_RSA => {
            let mut key = Der::new(Der::new(bits).expect(der::SEQUENCE)?);
            let n = der::unsigned(key.expect(der::INTEGER)?);
            let e = der::unsigned(key.expect(der::INTEGER)?);
            Ok(PublicKey::Rsa { n, e })
        }
        OID_EC_KEY => {
            let curve = match alg.expect(der::OID)? {
                OID_P256 => Curve::P256,
                OID_P384 => Curve::P384,
                _ => return Err(Error::UnsupportedAlgorithm),
            };
            Ok(PublicKey::Ec { curve, point: bits })
        }
        _ => Err(Error::UnsupportedAlgorithm),
    }
}

impl<'a> Certificate<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Certificate<'a>, Error> {
        let mut outer = Der::new(data);
        let mut cert = Der::new(outer.expect(der::SEQUENCE)?);
        if !outer.is_empty() {
            return Err(Error::BadCertificate);
        }
        let tbs_el = cert.read()?;
        let outer_alg = sig_alg(cert.expect(der::SEQUENCE)?)?;
        let sig_bits = cert.expect(der::BIT_STRING)?;
        if sig_bits.first() != Some(&0) || tbs_el.tag != der::SEQUENCE {
            return Err(Error::BadCertificate);
        }

        let mut tbs = Der::new(tbs_el.value);
        // [0] EXPLICIT version: only v3 certificates are accepted.
        let version = tbs.optional(0xa0)?;
        if version != Some(&[0x02, 0x01, 0x02][..]) {
            return Err(Error::BadCertificate);
        }
        let serial = tbs.expect(der::INTEGER)?;
        if sig_alg(tbs.expect(der::SEQUENCE)?)? != outer_alg {
            return Err(Error::BadCertificate);
        }
        let issuer = tbs.read()?.raw;
        let mut validity = Der::new(tbs.expect(der::SEQUENCE)?);
        let not_before = der::time(&validity.read()?)?;
        let not_after = der::time(&validity.read()?)?;
        let subject = tbs.read()?.raw;
        let key = public_key(tbs.expect(der::SEQUENCE)?)?;

        let mut c = Certificate {
            tbs: tbs_el.raw,
            sig_alg: outer_alg,
            signature: &sig_bits[1..],
            serial,
            issuer,
            subject,
            not_before,
            not_after,
            key,
            is_ca: false,
            path_len: None,
            key_usage: None,
            alt_names: None,
            server_auth: true,
        };
        // Skip the unique identifiers [1] and [2]; read extensions [3].
        tbs.optional(0x81)?;
        tbs.optional(0x82)?;
        if let Some(exts) = tbs.optional(0xa3)? {
            let mut list = Der::new(Der::new(exts).expect(der::SEQUENCE)?);
            while !list.is_empty() {
                let mut ext = Der::new(list.expect(der::SEQUENCE)?);
                let oid = ext.expect(der::OID)?;
                let critical = match ext.optional(der::BOOLEAN)? {
                    Some(v) => v == [0xff],
                    None => false,
                };
                let value = ext.expect(der::OCTET_STRING)?;
                c.extension(oid, critical, value)?;
            }
        }
        Ok(c)
    }

    fn extension(&mut self, oid: &[u8], critical: bool, value: &'a [u8]) -> Result<(), Error> {
        match oid {
            OID_BASIC_CONSTRAINTS => {
                let mut d = Der::new(Der::new(value).expect(der::SEQUENCE)?);
                if let Some(ca) = d.optional(der::BOOLEAN)? {
                    self.is_ca = ca == [0xff];
                }
                if let Some(len) = d.optional(der::INTEGER)? {
                    self.path_len = Some(if len.len() == 1 { len[0] } else { 255 });
                }
            }
            OID_KEY_USAGE => {
                let bits = Der::new(value).expect(der::BIT_STRING)?;
                // Bit 0 is the most significant bit of the first byte.
                let mut usage = 0u16;
                for (i, &b) in bits.iter().skip(1).take(2).enumerate() {
                    for j in 0..8 {
                        if b & (0x80 >> j) != 0 {
                            usage |= 1 << (i * 8 + j);
                        }
                    }
                }
                self.key_usage = Some(usage);
            }
            OID_SAN => self.alt_names = Some(Der::new(value).expect(der::SEQUENCE)?),
            OID_EKU => {
                let mut d = Der::new(Der::new(value).expect(der::SEQUENCE)?);
                let mut ok = false;
                while !d.is_empty() {
                    let purpose = d.expect(der::OID)?;
                    ok |= purpose == OID_SERVER_AUTH || purpose == OID_ANY_EKU;
                }
                self.server_auth = ok;
            }
            // Understood well enough to accept when critical; name and
            // policy constraints are not enforced yet.
            OID_NAME_CONSTRAINTS | OID_POLICIES | OID_POLICY_CONSTRAINTS | OID_INHIBIT_ANY => {}
            _ if critical => return Err(Error::UnsupportedCriticalExtension),
            _ => {}
        }
        Ok(())
    }

    /// Whether `issuer`'s key signed this certificate.
    pub fn signed_by(&self, issuer: &PublicKey) -> bool {
        match (self.sig_alg, issuer) {
            (SigAlg::RsaPkcs1(h), PublicKey::Rsa { n, e }) => {
                sig::rsa_pkcs1_verify(n, e, h, self.tbs, self.signature)
            }
            (SigAlg::Ecdsa(h), PublicKey::Ec { curve, point }) => {
                sig::ecdsa_verify(*curve, point, h, self.tbs, self.signature)
            }
            _ => false,
        }
    }

    /// Whether the certificate is valid for the DNS name `host`.
    pub fn matches_host(&self, host: &str) -> bool {
        let Some(names) = self.alt_names else {
            return false;
        };
        let mut d = Der::new(names);
        while let Ok(Element { tag, value, .. }) = d.read() {
            // [2] IMPLICIT IA5String: dNSName.
            if tag == 0x82 && name_matches(value, host.as_bytes()) {
                return true;
            }
        }
        false
    }

    /// `Expired` unless `now` (seconds since 1970) is within the validity.
    pub fn check_time(&self, now: i64) -> Result<(), Error> {
        if now < self.not_before || now > self.not_after {
            return Err(Error::Expired);
        }
        Ok(())
    }

    fn check_ca(&self, below: usize) -> Result<(), Error> {
        if !self.is_ca || self.key_usage.is_some_and(|u| u & (1 << 5) == 0) {
            return Err(Error::NotCa);
        }
        if self.path_len.is_some_and(|l| (l as usize) < below) {
            return Err(Error::NotCa);
        }
        Ok(())
    }
}

/// RFC 6125 matching: case-insensitive, with a wildcard allowed only as
/// the whole leftmost label ("*.example.com" matches "a.example.com" but
/// not "example.com" or "a.b.example.com").
fn name_matches(pattern: &[u8], host: &[u8]) -> bool {
    let eq = |a: &[u8], b: &[u8]| {
        a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.eq_ignore_ascii_case(y))
    };
    let host = host.strip_suffix(b".").unwrap_or(host);
    if let Some(rest) = pattern.strip_prefix(b"*.") {
        let Some(dot) = host.iter().position(|&c| c == b'.') else {
            return false;
        };
        // At least two labels after the wildcard.
        dot > 0 && rest.contains(&b'.') && eq(rest, &host[dot + 1..])
    } else {
        eq(pattern, host)
    }
}

/// Root certificates, concatenated DER (`roots/roots.der`).
pub static ROOTS: &[u8] = include_bytes!("../roots/roots.der");

/// The test root CA of the build machine (`tools/mktestkeys.sh`, never
/// committed), trusted only for the test servers (`foddios.test`) of the
/// boot tests. A release build (`FODDIOS_RELEASE` set) does not carry it:
/// there it is empty, so a connection that would need it is refused (LEG5).
pub const TEST_ROOT: &[u8] = if option_env!("FODDIOS_RELEASE").is_some() {
    &[]
} else {
    include_bytes!("../../../build/test-keys/root.der")
};

/// Iterates over a blob of concatenated DER certificates.
pub fn each_cert(blob: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut d = Der::new(blob);
    core::iter::from_fn(move || d.read().ok().map(|e| e.raw))
}

/// Largest number of certificates the server may send.
pub const MAX_CHAIN: usize = 10;

/// A certification path found by [`build_path`]: indexes into the
/// chain given (`order[..len]`, the leaf first), and the root that signed
/// the last of them.
#[derive(Clone, Copy)]
pub struct Path<'r> {
    pub order: [usize; MAX_CHAIN],
    pub len: usize,
    pub root: &'r [u8],
}

/// Finds a path from `chain[0]` up to one of `roots` (concatenated DER)
/// through the other certificates of `chain` (in any order), checking
/// each intermediate's validity at `now` and its CA constraints. The leaf
/// itself is not checked here (see [`verify_chain`]).
pub fn build_path<'r>(chain: &[&[u8]], now: i64, roots: &'r [u8]) -> Result<Path<'r>, Error> {
    let leaf_der = *chain.first().ok_or(Error::BadCertificate)?;
    let mut current = Certificate::parse(leaf_der)?;
    let mut path = Path { order: [0; MAX_CHAIN], len: 1, root: &[] };
    let mut used = [false; MAX_CHAIN];
    used[0] = true;
    for depth in 0..MAX_CHAIN {
        // Signed by a root?
        for root_der in each_cert(roots) {
            let Ok(root) = Certificate::parse(root_der) else {
                continue;
            };
            if root.subject == current.issuer && current.signed_by(&root.key) {
                path.root = root_der;
                return Ok(path);
            }
        }
        // Otherwise by one of the other certificates.
        let mut next = None;
        for (i, der) in chain.iter().enumerate().take(MAX_CHAIN) {
            if used[i] {
                continue;
            }
            let Ok(cand) = Certificate::parse(der) else {
                continue;
            };
            if cand.subject == current.issuer && current.signed_by(&cand.key) {
                cand.check_time(now)?;
                cand.check_ca(depth)?;
                used[i] = true;
                if path.len < MAX_CHAIN {
                    path.order[path.len] = i;
                    path.len += 1;
                }
                next = Some(cand);
                break;
            }
        }
        current = next.ok_or(Error::UnknownIssuer)?;
    }
    Err(Error::UnknownIssuer)
}

/// Checks a server's certificate chain (`chain[0]` is its own
/// certificate, the others may come in any order) for `host` at time
/// `now` (seconds since 1970) against the roots in `roots` (concatenated
/// DER). Returns the server certificate.
pub fn verify_chain<'a>(
    chain: &[&'a [u8]],
    host: &str,
    now: i64,
    roots: &[u8],
) -> Result<Certificate<'a>, Error> {
    let leaf_der = *chain.first().ok_or(Error::BadCertificate)?;
    let leaf = Certificate::parse(leaf_der)?;
    leaf.check_time(now)?;
    if !leaf.matches_host(host) {
        return Err(Error::HostMismatch);
    }
    if !leaf.server_auth {
        return Err(Error::BadCertificate);
    }
    build_path(chain, now, roots)?;
    Ok(leaf)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// LEG5: a test build carries the test root CA, a release build
    /// (`FODDIOS_RELEASE=1`, run by `make test-host`) none.
    #[test]
    fn release_trust_test_root() {
        if option_env!("FODDIOS_RELEASE").is_some() {
            assert!(TEST_ROOT.is_empty());
        } else {
            assert_eq!(each_cert(TEST_ROOT).count(), 1);
        }
    }

    #[test]
    fn host_names() {
        assert!(name_matches(b"*.anthropic.com", b"api.anthropic.com"));
        assert!(name_matches(b"*.Anthropic.com", b"API.anthropic.COM."));
        assert!(!name_matches(b"*.anthropic.com", b"anthropic.com"));
        assert!(!name_matches(b"*.anthropic.com", b"a.b.anthropic.com"));
        assert!(!name_matches(b"*.com", b"anthropic.com"));
        assert!(name_matches(b"foddios.test", b"foddios.test"));
        assert!(!name_matches(b"foddios.test", b"foddios.tes"));
    }

    #[test]
    fn roots_parse() {
        let mut count = 0;
        for der in each_cert(ROOTS) {
            let c = match Certificate::parse(der) {
                Ok(c) => c,
                Err(e) => panic!("root {count} does not parse: {e:?}"),
            };
            assert!(c.is_ca);
            assert_eq!(c.subject, c.issuer);
            assert!(c.signed_by(&c.key), "root is self-signed");
            count += 1;
        }
        assert!(count >= 20, "{count} roots");
    }
}
