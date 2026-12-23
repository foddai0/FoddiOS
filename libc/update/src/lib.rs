//! Update packages (ADR-0018).
//!
//! A release is a package file (the new `initrd.tar`, which carries the
//! kernel and the version) and a manifest describing it, signed with
//! Ed25519:
//!
//! ```text
//! foddios-update 1
//! version 0.19.1 1797100000 0123456789ab
//! file initrd-1797100000.tar
//! size 9154560
//! sha256 <64 hex digits>
//! signature <128 hex digits>
//! ```
//!
//! Each bundled app (ADR-0052) may add a line, also signed:
//!
//! ```text
//! app browser 1.0.0 1797100000 app-browser-1797100000.elf 1172696 <64 hex digits>
//! ```
//!
//! (id, version name, build, file, size, SHA-256). Systems before ADR-0052
//! ignore those lines.
//!
//! The signature covers every byte before the `signature` line. The
//! updater trusts the public keys built into it; [`Manifest::parse`]
//! checks the signature against them before it reads any field.

#![no_std]

use foddi_crypto::ed25519;
use foddi_slots::Version;

/// The key releases are signed with (its private half is kept off the
/// repository; see `tools/release.py`).
pub const RELEASE_KEY: [u8; 32] =
    hex32("dea05de30056052cafad5a990d75acc6122784961c2337736e2478bc1a1ad36a");

/// Whether this is a release build (`FODDIOS_RELEASE` set, `make
/// release`): a release image trusts no test key (LEG5).
pub const RELEASE_BUILD: bool = option_env!("FODDIOS_RELEASE").is_some();

/// The test update key, made on each build machine by
/// `tools/mktestkeys.sh` (never committed), trusted only by systems booted
/// with `updatetest` on the kernel command line (the boot tests). A release
/// build does not carry it: there it is all zeros and [`trusted_keys`]
/// never returns it.
pub const TEST_KEY: [u8; 32] = if RELEASE_BUILD {
    [0; 32]
} else {
    hex32(include_str!("../../../build/test-keys/test-update.pub"))
};

/// The keys an update must be signed with: the release key, and under the
/// boot tests (`test`) also the test key, but never in a release build.
pub fn trusted_keys(test: bool) -> &'static [[u8; 32]] {
    if test && !RELEASE_BUILD { &[RELEASE_KEY, TEST_KEY] } else { &[RELEASE_KEY] }
}

const fn hex_digit(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        b'A'..=b'F' => c - b'A' + 10,
        _ => panic!("not a hex digit"),
    }
}

/// 64 hex digits to 32 bytes, at compile time.
pub const fn hex32(s: &str) -> [u8; 32] {
    let b = s.as_bytes();
    assert!(b.len() == 64);
    let mut out = [0u8; 32];
    let mut i = 0;
    while i < 32 {
        out[i] = hex_digit(b[2 * i]) << 4 | hex_digit(b[2 * i + 1]);
        i += 1;
    }
    out
}

fn parse_hex(s: &str, out: &mut [u8]) -> Option<()> {
    let b = s.as_bytes();
    if b.len() != out.len() * 2 {
        return None;
    }
    for (i, o) in out.iter_mut().enumerate() {
        let d = |c: u8| match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            _ => None,
        };
        *o = d(b[2 * i])? << 4 | d(b[2 * i + 1])?;
    }
    Some(())
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    /// Not a manifest, or a field is missing or malformed.
    Format,
    /// The signature does not match any trusted key.
    Signature,
}

/// Most bundled apps one manifest lists.
pub const MAX_APPS: usize = 8;

/// A bundled app in a manifest (ADR-0052).
#[derive(Clone, Copy, Debug)]
pub struct App {
    id: [u8; 16],
    id_len: usize,
    pub version: Version,
    file: [u8; 64],
    file_len: usize,
    pub size: u64,
    pub sha256: [u8; 32],
}

impl App {
    /// The app's id, which is also its program name (`browser`).
    pub fn id(&self) -> &str {
        core::str::from_utf8(&self.id[..self.id_len]).unwrap_or("")
    }

    /// The app's file name, next to the manifest.
    pub fn file(&self) -> &str {
        core::str::from_utf8(&self.file[..self.file_len]).unwrap_or("")
    }

    /// Parses `<id> <name> <build> <file> <size> <sha256>`.
    fn parse(value: &str) -> Option<App> {
        let mut w = value.split_whitespace();
        let (id, name, build) = (w.next()?, w.next()?, w.next()?);
        let (file, size, sha) = (w.next()?, w.next()?, w.next()?);
        if w.next().is_some()
            || id.is_empty()
            || id.len() > 16
            || !id.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
            || !plain_file_name(file)
        {
            return None;
        }
        let mut v = [0u8; 64];
        let mut line = Buf64 { b: &mut v, n: 0 };
        line.put(name)?;
        line.put(" ")?;
        line.put(build)?;
        let n = line.n;
        let version = Version::parse(core::str::from_utf8(&v[..n]).ok()?)?;
        let mut app = App {
            id: [0; 16],
            id_len: id.len(),
            version,
            file: [0; 64],
            file_len: file.len(),
            size: size.parse().ok()?,
            sha256: [0; 32],
        };
        parse_hex(sha, &mut app.sha256)?;
        app.id[..id.len()].copy_from_slice(id.as_bytes());
        app.file[..file.len()].copy_from_slice(file.as_bytes());
        Some(app)
    }
}

struct Buf64<'a> {
    b: &'a mut [u8; 64],
    n: usize,
}

impl Buf64<'_> {
    fn put(&mut self, s: &str) -> Option<()> {
        let end = self.n.checked_add(s.len()).filter(|&e| e <= self.b.len())?;
        self.b[self.n..end].copy_from_slice(s.as_bytes());
        self.n = end;
        Some(())
    }
}

/// A plain file name: no paths, no spaces, at most 64 bytes.
fn plain_file_name(file: &str) -> bool {
    !file.is_empty()
        && file.len() <= 64
        && file.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        && !file.starts_with('.')
}

/// A verified manifest.
#[derive(Clone, Copy, Debug)]
pub struct Manifest {
    pub version: Version,
    file: [u8; 64],
    file_len: usize,
    pub size: u64,
    pub sha256: [u8; 32],
    apps: [Option<App>; MAX_APPS],
}

impl Manifest {
    /// Checks the signature with `keys`, then reads the fields.
    pub fn parse(text: &[u8], keys: &[[u8; 32]]) -> Result<Manifest, Error> {
        let text = core::str::from_utf8(text).map_err(|_| Error::Format)?;
        let at = text.find("\nsignature ").ok_or(Error::Format)? + 1;
        let (signed, sig_line) = text.split_at(at);
        let mut sig = [0u8; 64];
        parse_hex(sig_line["signature ".len()..].trim(), &mut sig).ok_or(Error::Format)?;
        if !keys.iter().any(|k| ed25519::verify(k, signed.as_bytes(), &sig)) {
            return Err(Error::Signature);
        }
        let mut lines = signed.lines();
        if lines.next() != Some("foddios-update 1") {
            return Err(Error::Format);
        }
        let (mut version, mut file, mut size, mut sha) = (None, None, None, None);
        let mut apps = [None; MAX_APPS];
        let mut app_count = 0;
        for line in lines {
            let (key, value) = line.split_once(' ').ok_or(Error::Format)?;
            match key {
                "version" => version = Version::parse(value),
                "file" => file = Some(value),
                "size" => size = value.parse().ok(),
                "sha256" => {
                    let mut h = [0u8; 32];
                    sha = parse_hex(value, &mut h).map(|_| h);
                }
                "app" => {
                    let app = App::parse(value).ok_or(Error::Format)?;
                    if app_count == MAX_APPS
                        || apps.iter().flatten().any(|a: &App| a.id() == app.id())
                    {
                        return Err(Error::Format);
                    }
                    apps[app_count] = Some(app);
                    app_count += 1;
                }
                _ => {} // later fields are ignored by older systems
            }
        }
        let file = file.ok_or(Error::Format)?;
        if !plain_file_name(file) {
            return Err(Error::Format);
        }
        let mut m = Manifest {
            version: version.ok_or(Error::Format)?,
            file: [0; 64],
            file_len: file.len(),
            size: size.ok_or(Error::Format)?,
            sha256: sha.ok_or(Error::Format)?,
            apps,
        };
        m.file[..file.len()].copy_from_slice(file.as_bytes());
        Ok(m)
    }

    /// The package's file name, next to the manifest.
    pub fn file(&self) -> &str {
        core::str::from_utf8(&self.file[..self.file_len]).unwrap_or("")
    }

    /// The bundled apps the manifest lists.
    pub fn apps(&self) -> impl Iterator<Item = &App> {
        self.apps.iter().flatten()
    }
}

fn octal(field: &[u8]) -> Option<u64> {
    let mut v = 0u64;
    for &c in field {
        match c {
            b'0'..=b'7' => v = v.checked_mul(8)?.checked_add((c - b'0') as u64)?,
            b' ' | 0 => {}
            _ => return None,
        }
    }
    Some(v)
}

/// Walks the headers of a ustar archive: give it each 512-byte header in
/// turn; it says where the member's data is and where the next header is.
pub struct TarMember {
    /// Name of the member (without a leading "./").
    pub name: [u8; 100],
    pub name_len: usize,
    pub size: u64,
    /// Offset of the next header from this header's offset.
    pub next: u64,
}

impl TarMember {
    /// Reads one header; `None` at the end of the archive (a zero block)
    /// or for a damaged header.
    pub fn parse(header: &[u8; 512]) -> Option<TarMember> {
        if header.iter().all(|&b| b == 0) {
            return None;
        }
        let size = octal(&header[124..136])?;
        let len = header[..100].iter().position(|&c| c == 0).unwrap_or(100);
        let start = if header[..len].starts_with(b"./") { 2 } else { 0 };
        let mut name = [0u8; 100];
        name[..len - start].copy_from_slice(&header[start..len]);
        Some(TarMember { name, name_len: len - start, size, next: 512 + size.div_ceil(512) * 512 })
    }

    pub fn name(&self) -> &[u8] {
        &self.name[..self.name_len]
    }
}

#[cfg(test)]
mod tests;
