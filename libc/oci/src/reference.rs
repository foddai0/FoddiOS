//! Image references, following the grammar of the OCI Distribution
//! Specification and the short-name rules most tools share:
//!
//! ```text
//! reference   ::= name [ ":" tag ] [ "@" digest ]
//! name        ::= [ registry "/" ] component ( "/" component )*
//! component   ::= [a-z0-9]+ ( ( "." | "_" | "__" | "-"+ ) [a-z0-9]+ )*
//! tag         ::= [A-Za-z0-9_] [A-Za-z0-9_.-]{0,127}
//! ```
//!
//! The first part of a name is a registry when it contains a `.` or a
//! `:` or is `localhost`; otherwise the image is on the default public
//! registry (`docker.io`), where one-part names live under `library/`.

use alloc::format;
use alloc::string::{String, ToString};
use core::fmt;

use crate::Error;
use crate::digest::Digest;

/// The registry of names without one.
pub const DEFAULT_REGISTRY: &str = "docker.io";
/// The host that serves the registry API of [`DEFAULT_REGISTRY`].
const DEFAULT_REGISTRY_HOST: &str = "registry-1.docker.io";
/// The tag of references without a tag or digest.
pub const DEFAULT_TAG: &str = "latest";
/// Longest name (registry and repository) accepted.
const MAX_NAME: usize = 255;

/// A parsed image reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reference {
    /// Host, with an optional port (`ghcr.io`, `localhost:5000`).
    pub registry: String,
    /// Repository path in the registry (`library/alpine`).
    pub repository: String,
    pub tag: Option<String>,
    pub digest: Option<Digest>,
}

fn is_alnum(b: u8) -> bool {
    b.is_ascii_lowercase() || b.is_ascii_digit()
}

fn valid_component(c: &str) -> bool {
    let b = c.as_bytes();
    if b.is_empty() || !is_alnum(b[0]) || !is_alnum(b[b.len() - 1]) {
        return false;
    }
    let mut i = 0;
    while i < b.len() {
        if is_alnum(b[i]) {
            i += 1;
            continue;
        }
        // A separator: ".", "_", "__" or one or more "-".
        let start = i;
        match b[i] {
            b'.' => i += 1,
            b'_' => {
                i += 1;
                if b.get(i) == Some(&b'_') {
                    i += 1;
                }
            }
            b'-' => {
                while b.get(i) == Some(&b'-') {
                    i += 1;
                }
            }
            _ => return false,
        }
        if i == start || !b.get(i).is_some_and(|&c| is_alnum(c)) {
            return false;
        }
    }
    true
}

fn valid_port(p: &str) -> bool {
    !p.is_empty() && p.len() <= 5 && p.bytes().all(|b| b.is_ascii_digit())
}

fn valid_registry(r: &str) -> bool {
    if let Some(inner) = r.strip_prefix('[') {
        // An IPv6 literal, with an optional port.
        let Some((addr, rest)) = inner.split_once(']') else { return false };
        let addr_ok = !addr.is_empty() && addr.bytes().all(|b| b.is_ascii_hexdigit() || b == b':');
        return addr_ok && (rest.is_empty() || rest.strip_prefix(':').is_some_and(valid_port));
    }
    let host = match r.split_once(':') {
        Some((h, p)) => {
            if !valid_port(p) {
                return false;
            }
            h
        }
        None => r,
    };
    !host.is_empty()
        && host.split('.').all(|label| {
            let b = label.as_bytes();
            !b.is_empty()
                && b[0].is_ascii_alphanumeric()
                && b[b.len() - 1].is_ascii_alphanumeric()
                && b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'-')
        })
}

fn valid_tag(t: &str) -> bool {
    let b = t.as_bytes();
    !b.is_empty()
        && b.len() <= 128
        && (b[0].is_ascii_alphanumeric() || b[0] == b'_')
        && b.iter().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'-'))
}

impl Reference {
    pub fn parse(s: &str) -> Result<Reference, Error> {
        let (rest, digest) = match s.split_once('@') {
            Some((r, d)) => (r, Some(Digest::parse(d).map_err(|_| Error::BadReference)?)),
            None => (s, None),
        };
        // A tag is after the last ':' that follows the last '/'.
        let slash = rest.rfind('/').map_or(0, |i| i + 1);
        let (name, tag) = match rest[slash..].find(':') {
            Some(i) => (&rest[..slash + i], Some(&rest[slash + i + 1..])),
            None => (rest, None),
        };
        if let Some(t) = tag
            && !valid_tag(t)
        {
            return Err(Error::BadReference);
        }
        if name.is_empty() || name.len() > MAX_NAME {
            return Err(Error::BadReference);
        }
        let (registry, path) = match name.split_once('/') {
            Some((first, path))
                if first.contains('.') || first.contains(':') || first == "localhost" =>
            {
                if !valid_registry(first) {
                    return Err(Error::BadReference);
                }
                let registry = if first == "index.docker.io" { DEFAULT_REGISTRY } else { first };
                (registry, path)
            }
            _ => (DEFAULT_REGISTRY, name),
        };
        if !path.split('/').all(valid_component) {
            return Err(Error::BadReference);
        }
        let repository = if registry == DEFAULT_REGISTRY && !path.contains('/') {
            format!("library/{path}")
        } else {
            path.to_string()
        };
        Ok(Reference {
            registry: registry.to_string(),
            repository,
            tag: tag.map(|t| t.to_string()),
            digest,
        })
    }

    /// The host (and port) to send registry API requests to.
    pub fn api_host(&self) -> &str {
        if self.registry == DEFAULT_REGISTRY { DEFAULT_REGISTRY_HOST } else { &self.registry }
    }

    /// What to ask the registry for: the digest if there is one, else the
    /// tag, else `latest`.
    pub fn target(&self) -> String {
        match (&self.digest, &self.tag) {
            (Some(d), _) => d.to_string(),
            (None, Some(t)) => t.clone(),
            (None, None) => DEFAULT_TAG.to_string(),
        }
    }

    /// The path of the manifest request (`/v2/<name>/manifests/<target>`).
    pub fn manifest_path(&self) -> String {
        format!("/v2/{}/manifests/{}", self.repository, self.target())
    }

    /// The path of a blob request.
    pub fn blob_path(&self, digest: &Digest) -> String {
        format!("/v2/{}/blobs/{}", self.repository, digest)
    }

    /// The short form people type: no default registry, no `library/`,
    /// no `:latest` when there is no tag.
    pub fn short(&self) -> String {
        let mut s = if self.registry == DEFAULT_REGISTRY {
            String::from(self.repository.strip_prefix("library/").unwrap_or(&self.repository))
        } else {
            format!("{}/{}", self.registry, self.repository)
        };
        if let Some(t) = &self.tag {
            s.push(':');
            s.push_str(t);
        }
        if let Some(d) = &self.digest {
            s.push('@');
            s.push_str(&d.to_string());
        }
        s
    }
}

/// The full form: registry, repository, tag (default `latest` when there
/// is no digest) and digest.
impl fmt::Display for Reference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.registry, self.repository)?;
        match (&self.tag, &self.digest) {
            (Some(t), _) => write!(f, ":{t}")?,
            (None, None) => write!(f, ":{DEFAULT_TAG}")?,
            (None, Some(_)) => {}
        }
        if let Some(d) = &self.digest {
            write!(f, "@{d}")?;
        }
        Ok(())
    }
}
