//! Descriptors, image indexes, image manifests and image configurations
//! (OCI Image Format v1.1). The older manifest format that registries
//! still serve has the same structure under other media types, so it is
//! read the same way.

use alloc::string::String;
use alloc::vec::Vec;

use foddi_json::{field, items, members};

use crate::Error;
use crate::digest::Digest;
use crate::text::{keys, number, string, strings};

pub const OCI_INDEX: &str = "application/vnd.oci.image.index.v1+json";
pub const OCI_MANIFEST: &str = "application/vnd.oci.image.manifest.v1+json";
pub const OCI_CONFIG: &str = "application/vnd.oci.image.config.v1+json";
pub const OCI_LAYER: &str = "application/vnd.oci.image.layer.v1.tar";
pub const OCI_LAYER_GZIP: &str = "application/vnd.oci.image.layer.v1.tar+gzip";
pub const OCI_LAYER_ZSTD: &str = "application/vnd.oci.image.layer.v1.tar+zstd";
/// The older formats ("Image Manifest V2, Schema 2" and its manifest list).
pub const LEGACY_INDEX: &str = "application/vnd.docker.distribution.manifest.list.v2+json";
pub const LEGACY_MANIFEST: &str = "application/vnd.docker.distribution.manifest.v2+json";
pub const LEGACY_CONFIG: &str = "application/vnd.docker.container.image.v1+json";
pub const LEGACY_LAYER_GZIP: &str = "application/vnd.docker.image.rootfs.diff.tar.gzip";

/// The `Accept` header of a manifest request: every document type we read.
pub const ACCEPT: &str = "application/vnd.oci.image.index.v1+json, \
application/vnd.oci.image.manifest.v1+json, \
application/vnd.docker.distribution.manifest.list.v2+json, \
application/vnd.docker.distribution.manifest.v2+json";

/// Largest manifest or configuration document read (the specification
/// lets registries refuse manifests over 4 MiB).
pub const MAX_DOCUMENT: usize = 4 << 20;
/// Most layers in one image.
pub const MAX_LAYERS: usize = 256;
/// Most entries in an index.
const MAX_MANIFESTS: usize = 1024;

/// The platform an image is built for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Platform {
    /// `linux`, or `foddios` for native FoddiOS images (ADR-0056).
    pub os: String,
    /// `amd64`, `arm64`...
    pub architecture: String,
    pub variant: Option<String>,
}

impl Platform {
    pub fn new(os: &str, architecture: &str) -> Platform {
        Platform { os: String::from(os), architecture: String::from(architecture), variant: None }
    }

    /// Linux on x86-64: what the container host runs.
    pub fn linux_amd64() -> Platform {
        Platform::new("linux", "amd64")
    }

    fn parse(v: &[u8]) -> Result<Platform, Error> {
        Ok(Platform {
            os: string(field(v, "os")).ok_or(Error::BadDocument)?,
            architecture: string(field(v, "architecture")).ok_or(Error::BadDocument)?,
            variant: string(field(v, "variant")),
        })
    }
}

/// A descriptor: what a piece of content is, its digest and size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Descriptor {
    pub media_type: String,
    pub digest: Digest,
    pub size: u64,
    pub platform: Option<Platform>,
}

impl Descriptor {
    fn parse(v: &[u8]) -> Result<Descriptor, Error> {
        let media_type = string(field(v, "mediaType")).ok_or(Error::BadDocument)?;
        let digest = Digest::parse(&string(field(v, "digest")).ok_or(Error::BadDocument)?)?;
        let size = number(field(v, "size")).ok_or(Error::BadDocument)?;
        let platform = match field(v, "platform") {
            Some(p) if p != b"null" => Some(Platform::parse(p)?),
            _ => None,
        };
        Ok(Descriptor { media_type, digest, size, platform })
    }
}

/// An image index (or manifest list): one manifest per platform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Index {
    pub manifests: Vec<Descriptor>,
}

impl Index {
    /// The manifest for `want`. A variant asked for must match; with no
    /// variant asked for, an entry without one is preferred.
    pub fn select(&self, want: &Platform) -> Result<&Descriptor, Error> {
        let mut best: Option<&Descriptor> = None;
        for d in &self.manifests {
            let Some(p) = &d.platform else { continue };
            if p.os != want.os || p.architecture != want.architecture {
                continue;
            }
            if !matches!(d.media_type.as_str(), OCI_MANIFEST | LEGACY_MANIFEST) {
                continue;
            }
            match &want.variant {
                Some(v) if p.variant.as_ref() != Some(v) => continue,
                Some(_) => return Ok(d),
                None if p.variant.is_none() => return Ok(d),
                None => {
                    best.get_or_insert(d);
                }
            }
        }
        best.ok_or(Error::NoPlatform)
    }
}

/// An image manifest: the configuration and the layers, lowest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub config: Descriptor,
    pub layers: Vec<Descriptor>,
}

/// A manifest request can return either document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Document {
    Index(Index),
    Manifest(Manifest),
}

fn schema_2(v: &[u8]) -> Result<(), Error> {
    match number(field(v, "schemaVersion")) {
        Some(2) => Ok(()),
        Some(_) => Err(Error::UnsupportedDocument),
        None => Err(Error::BadDocument),
    }
}

fn descriptors(v: Option<&[u8]>, max: usize) -> Result<Vec<Descriptor>, Error> {
    let v = v.ok_or(Error::BadDocument)?;
    let mut out = Vec::new();
    let mut err = None;
    let ok = items(v, |item| {
        if err.is_some() {
            return;
        }
        if out.len() == max {
            err = Some(Error::TooLarge);
            return;
        }
        match Descriptor::parse(item) {
            Ok(d) => out.push(d),
            Err(e) => err = Some(e),
        }
    });
    if let Some(e) = err {
        return Err(e);
    }
    if !ok {
        return Err(Error::BadDocument);
    }
    Ok(out)
}

impl Document {
    /// Parses a manifest response. `content_type` is the response's
    /// `Content-Type` (without parameters), if any. When the document
    /// also names its `mediaType`, a known content type must agree with
    /// it.
    pub fn parse(data: &[u8], content_type: Option<&str>) -> Result<Document, Error> {
        if data.len() > MAX_DOCUMENT {
            return Err(Error::TooLarge);
        }
        let own = string(field(data, "mediaType"));
        let media_type = match (own.as_deref(), content_type) {
            (Some(a), Some(b)) if a != b && is_known(b) => return Err(Error::BadDocument),
            (Some(a), _) => String::from(a),
            (None, Some(b)) if is_known(b) => String::from(b),
            // Without a media type, the shape decides.
            (None, _) if field(data, "manifests").is_some() => String::from(OCI_INDEX),
            (None, _) if field(data, "config").is_some() => String::from(OCI_MANIFEST),
            (None, _) => return Err(Error::UnsupportedDocument),
        };
        match media_type.as_str() {
            OCI_INDEX | LEGACY_INDEX => {
                schema_2(data)?;
                Ok(Document::Index(Index {
                    manifests: descriptors(field(data, "manifests"), MAX_MANIFESTS)?,
                }))
            }
            OCI_MANIFEST | LEGACY_MANIFEST => {
                schema_2(data)?;
                let config = Descriptor::parse(field(data, "config").ok_or(Error::BadDocument)?)?;
                let layers = descriptors(field(data, "layers"), MAX_LAYERS)?;
                Ok(Document::Manifest(Manifest { config, layers }))
            }
            _ => Err(Error::UnsupportedDocument),
        }
    }
}

fn is_known(media_type: &str) -> bool {
    matches!(media_type, OCI_INDEX | OCI_MANIFEST | LEGACY_INDEX | LEGACY_MANIFEST)
}

/// How a layer blob is compressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compression {
    None,
    Gzip,
    Zstd,
}

/// The compression of a layer media type, or `None` for media types
/// that are not layers.
pub fn layer_compression(media_type: &str) -> Option<Compression> {
    match media_type {
        OCI_LAYER | "application/vnd.oci.image.layer.nondistributable.v1.tar" => {
            Some(Compression::None)
        }
        OCI_LAYER_GZIP
        | LEGACY_LAYER_GZIP
        | "application/vnd.oci.image.layer.nondistributable.v1.tar+gzip"
        | "application/vnd.docker.image.rootfs.foreign.diff.tar.gzip" => Some(Compression::Gzip),
        OCI_LAYER_ZSTD | "application/vnd.oci.image.layer.nondistributable.v1.tar+zstd" => {
            Some(Compression::Zstd)
        }
        _ => None,
    }
}

/// A port a container listens on (`ExposedPorts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Port {
    pub number: u16,
    pub udp: bool,
}

/// What a container starts with (the `config` object of an image
/// configuration).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunConfig {
    /// `user`, `user:group`, `uid` or `uid:gid`; empty for root.
    pub user: String,
    /// `NAME=value` entries.
    pub env: Vec<String>,
    pub entrypoint: Vec<String>,
    pub cmd: Vec<String>,
    pub working_dir: String,
    pub exposed_ports: Vec<Port>,
    pub volumes: Vec<String>,
    pub stop_signal: Option<String>,
}

impl RunConfig {
    /// The command line a container runs with no arguments of its own:
    /// the entrypoint followed by the default command.
    pub fn command(&self) -> Vec<String> {
        let mut c = self.entrypoint.clone();
        c.extend(self.cmd.iter().cloned());
        c
    }
}

/// An image configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub platform: Platform,
    pub run: RunConfig,
    /// Digests of the uncompressed layers, lowest first.
    pub diff_ids: Vec<Digest>,
}

fn port(key: &str) -> Option<Port> {
    let (n, proto) = key.split_once('/').unwrap_or((key, "tcp"));
    let udp = match proto {
        "tcp" => false,
        "udp" => true,
        _ => return None,
    };
    let number = number(Some(n.as_bytes()))?;
    (1..=65535).contains(&number).then_some(Port { number: number as u16, udp })
}

impl Config {
    pub fn parse(data: &[u8]) -> Result<Config, Error> {
        if data.len() > MAX_DOCUMENT {
            return Err(Error::TooLarge);
        }
        let platform = Platform::parse(data)?;
        let rootfs = field(data, "rootfs").ok_or(Error::BadDocument)?;
        if string(field(rootfs, "type")).as_deref() != Some("layers") {
            return Err(Error::UnsupportedDocument);
        }
        let mut diff_ids = Vec::new();
        for s in strings(field(rootfs, "diff_ids")).ok_or(Error::BadDocument)? {
            if diff_ids.len() == MAX_LAYERS {
                return Err(Error::TooLarge);
            }
            diff_ids.push(Digest::parse(&s)?);
        }
        let mut run = RunConfig::default();
        if let Some(c) = field(data, "config").filter(|c| *c != b"null") {
            let bad = Error::BadDocument;
            run.user = string(field(c, "User")).unwrap_or_default();
            run.env = strings(field(c, "Env")).ok_or(bad)?;
            run.entrypoint = strings(field(c, "Entrypoint")).ok_or(bad)?;
            run.cmd = strings(field(c, "Cmd")).ok_or(bad)?;
            run.working_dir = string(field(c, "WorkingDir")).unwrap_or_default();
            run.volumes = keys(field(c, "Volumes")).ok_or(bad)?;
            run.stop_signal = string(field(c, "StopSignal"));
            for k in keys(field(c, "ExposedPorts")).ok_or(bad)? {
                run.exposed_ports.push(port(&k).ok_or(bad)?);
            }
        }
        // `members` is only used to check the object is well formed.
        if !members(data, |_, _| {}) {
            return Err(Error::BadDocument);
        }
        Ok(Config { platform, run, diff_ids })
    }
}
