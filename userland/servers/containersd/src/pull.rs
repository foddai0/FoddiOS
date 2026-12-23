//! Pulling an image (OCI Distribution Specification): the manifest (an
//! index first when the image has several platforms), the configuration
//! and the layers, each checked against its digest before it is kept.
//!
//! Registries that want a token answer `401` with a bearer challenge; the
//! token is asked for anonymously (credentials come with a later step,
//! ADR-0056) and only from an HTTPS realm. Blob requests are often
//! redirected to a storage host: the token is sent only to the
//! registry's own host, never along a redirect to another one.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use foddi_oci::auth::{Challenge, Token};
use foddi_oci::digest::{Algorithm, Digest};
use foddi_oci::layer::{self, Limits, Rootfs};
use foddi_oci::manifest::{self, Config, Descriptor, Document, Platform};
use foddi_oci::reference::Reference;
use libfoddi::fs::Mount;
use libfoddi::println;
use libfoddi::syscall::{EACCES, EINVAL, EIO, ENOENT};

use crate::http::{self, Reply, Url};
use crate::store::{self, Saved};

const MAX_REDIRECTS: usize = 5;
/// Layers up to this size (compressed) are also unpacked in memory to
/// check their uncompressed digest and count their files; bigger ones
/// are checked by the container host when it unpacks them.
const CHECK_IN_MEMORY: u64 = 64 << 20;
const MAX_UNPACKED: usize = 256 << 20;
/// FAT32's largest file.
const MAX_BLOB: u64 = u32::MAX as u64;

/// What a pull brought.
pub struct Pulled {
    pub name: String,
    pub layers: usize,
    pub downloaded: u64,
}

/// Why a pull stopped; `code` is the error for IPC callers.
pub struct Failed {
    pub code: i64,
    pub why: String,
}

fn fail(code: i64, why: impl Into<String>) -> Failed {
    Failed { code, why: why.into() }
}

fn oci(e: foddi_oci::Error) -> Failed {
    use foddi_oci::Error as E;
    let why = match e {
        E::DigestMismatch => "a blob differs from its digest",
        E::NoPlatform => "the image has no linux/amd64 version",
        E::BadPath | E::PathThroughLink | E::BadLink => "a layer would write outside its tree",
        E::UnsupportedCompression => "a layer uses zstd compression, not supported yet",
        E::InsecureRealm => "the registry asks for a token over plain HTTP",
        E::TooLarge => "the image is too large",
        E::BadReference => "the image name is not valid",
        _ => "the registry sent a document we cannot read",
    };
    fail(EINVAL, why)
}

fn io(e: i64, what: &str) -> Failed {
    fail(e, format!("{what} failed ({e})"))
}

struct Session {
    registry: Url,
    repository: String,
    token: Option<Token>,
}

impl Session {
    /// GET `path` on the registry, getting a token on a `401` and
    /// following redirects. `accept` is the `Accept` header, if any.
    fn get(&mut self, path: &str, accept: Option<&str>) -> Result<Reply, Failed> {
        let mut retried = false;
        loop {
            let mut url = Url { path: path.into(), ..self.registry.clone() };
            let mut to_registry = true;
            let mut hops = 0;
            let reply = loop {
                let auth = self.token.as_ref().filter(|_| to_registry).map(Token::header);
                let mut headers: Vec<(&str, &str)> = Vec::new();
                if let Some(a) = accept {
                    headers.push(("Accept", a));
                }
                if let Some(a) = &auth {
                    headers.push(("Authorization", a));
                }
                let reply = http::get(&url, &headers).map_err(|e| io(e, "the connection"))?;
                if !matches!(reply.status, 301 | 302 | 303 | 307 | 308) {
                    break reply;
                }
                hops += 1;
                let next = reply.location.as_deref().map(|l| http::redirect(&url, l));
                reply.close();
                let Some(Ok(next)) = next else { return Err(fail(EIO, "a bad redirect")) };
                if hops > MAX_REDIRECTS {
                    return Err(fail(EIO, "too many redirects"));
                }
                // The token is for the registry only.
                to_registry &= next.same_origin(&self.registry);
                url = next;
            };
            if reply.status != 401 || retried {
                return Ok(reply);
            }
            let challenge = reply.www_authenticate.clone();
            reply.close();
            let challenge = challenge.ok_or_else(|| fail(EACCES, "the registry refused access"))?;
            let challenge = Challenge::parse(&challenge).map_err(oci)?;
            self.token = Some(self.fetch_token(&challenge)?);
            retried = true;
        }
    }

    fn fetch_token(&self, challenge: &Challenge) -> Result<Token, Failed> {
        let url = challenge.token_url(&self.repository).map_err(oci)?;
        let host = challenge.realm_host().unwrap_or("?");
        println!("containersd: the registry asks for a token from {host}");
        let url = Url::parse(&url).ok_or_else(|| fail(EINVAL, "a bad token address"))?;
        let reply = http::get(&url, &[]).map_err(|e| io(e, "the token request"))?;
        if reply.status != 200 {
            let s = reply.status;
            reply.close();
            return Err(fail(EACCES, format!("the token service answered HTTP {s}")));
        }
        let body = reply.body(64 * 1024).map_err(|e| io(e, "the token request"))?;
        Token::parse(&body).map_err(oci)
    }

    /// A manifest or index, checked against `digest` when there is one.
    fn document(
        &mut self,
        target: &str,
        want: Option<&Digest>,
    ) -> Result<(Document, Digest, Vec<u8>), Failed> {
        let path = format!("/v2/{}/manifests/{target}", self.repository);
        let reply = self.get(&path, Some(manifest::ACCEPT))?;
        match reply.status {
            200 => {}
            404 => {
                reply.close();
                return Err(fail(ENOENT, "the registry does not have this image"));
            }
            s => {
                reply.close();
                return Err(fail(EIO, format!("the registry answered HTTP {s}")));
            }
        }
        let ctype = reply.content_type.clone();
        let body =
            reply.body(manifest::MAX_DOCUMENT).map_err(|e| io(e, "the manifest download"))?;
        let digest = match want {
            Some(d) => {
                d.check(&body).map_err(oci)?;
                d.clone()
            }
            None => Digest::of(Algorithm::Sha256, &body),
        };
        let doc = Document::parse(&body, ctype.as_deref()).map_err(oci)?;
        Ok((doc, digest, body))
    }

    /// A blob into the store (unless it is there already). Returns the
    /// bytes downloaded (0 when reused).
    fn blob(&mut self, disk: &mut Mount, d: &Descriptor, what: &str) -> Result<u64, Failed> {
        if d.size > MAX_BLOB {
            return Err(oci(foddi_oci::Error::TooLarge));
        }
        if store::has(disk, &d.digest, d.size).map_err(|e| io(e, "reading the store"))? {
            println!("containersd: {what}: already in the store");
            return Ok(0);
        }
        let path = format!("/v2/{}/blobs/{}", self.repository, d.digest);
        let reply = self.get(&path, None)?;
        if reply.status != 200 {
            let s = reply.status;
            reply.close();
            return Err(fail(EIO, format!("the registry answered HTTP {s} for {what}")));
        }
        match store::save(disk, reply, &d.digest, d.size).map_err(|e| io(e, "the download"))? {
            Saved::Ok => {
                println!("containersd: {what}: {} bytes, digest ok", d.size);
                Ok(d.size)
            }
            Saved::Mismatch => Err(oci(foddi_oci::Error::DigestMismatch)),
        }
    }
}

/// Pulls `name` into the store.
pub fn pull(disk: &mut Mount, name: &str) -> Result<Pulled, Failed> {
    let reference = Reference::parse(name).map_err(oci)?;
    let registry = Url::new(reference.api_host(), "/")
        .ok_or_else(|| fail(EINVAL, "the registry name is not valid"))?;
    let mut s = Session { registry, repository: reference.repository.clone(), token: None };
    let full = reference.to_string();
    println!("containersd: pulling {full}");

    let (mut doc, mut digest, mut body) =
        s.document(&reference.target(), reference.digest.as_ref())?;
    if let Document::Index(index) = &doc {
        let want = Platform::linux_amd64();
        let chosen = index.select(&want).map_err(oci)?.clone();
        println!("containersd: index, picked linux/amd64 manifest {}", chosen.digest);
        store::write(disk, &digest, &body).map_err(|e| io(e, "saving the index"))?;
        (doc, digest, body) = s.document(&chosen.digest.to_string(), Some(&chosen.digest))?;
    }
    let Document::Manifest(m) = doc else {
        return Err(fail(EINVAL, "an index points to another index"));
    };

    // The configuration.
    let mut downloaded = s.blob(disk, &m.config, "configuration")?;
    let cfg_bytes = store::read(disk, &m.config.digest, manifest::MAX_DOCUMENT)
        .map_err(|e| io(e, "reading the configuration"))?;
    let config = Config::parse(&cfg_bytes).map_err(oci)?;
    if config.platform.os != "linux" || config.platform.architecture != "amd64" {
        return Err(oci(foddi_oci::Error::NoPlatform));
    }
    if config.diff_ids.len() != m.layers.len() {
        return Err(fail(EINVAL, "the configuration and the manifest list different layers"));
    }

    // The layers, lowest first.
    let mut reused = 0;
    let mut rootfs = Rootfs::new();
    let mut checked_all = true;
    for (i, l) in m.layers.iter().enumerate() {
        let what = format!("layer {} of {}", i + 1, m.layers.len());
        let compression = manifest::layer_compression(&l.media_type)
            .ok_or_else(|| fail(EINVAL, format!("{what} has an unknown media type")))?;
        let got = s.blob(disk, l, &what)?;
        if got == 0 {
            reused += 1;
        }
        downloaded += got;
        if !checked_all || l.size > CHECK_IN_MEMORY {
            checked_all = false;
            continue;
        }
        let blob = store::read(disk, &l.digest, CHECK_IN_MEMORY as usize)
            .map_err(|e| io(e, "reading a layer"))?;
        let tar = layer::decompress(&blob, compression, MAX_UNPACKED).map_err(oci)?;
        drop(blob);
        if !config.diff_ids[i].matches(&tar) {
            println!("containersd: {what}: the unpacked layer differs from the configuration");
            let _ = disk.remove(&store::blob_path(&l.digest));
            return Err(oci(foddi_oci::Error::DigestMismatch));
        }
        if let Err(e) = layer::apply(&tar, &mut rootfs, Limits::default()) {
            let _ = disk.remove(&store::blob_path(&l.digest));
            return Err(oci(e));
        }
    }

    // The manifest last: an image is listed only when all of it is here.
    store::write(disk, &digest, &body).map_err(|e| io(e, "saving the manifest"))?;
    store::set_image(disk, &full, &digest).map_err(|e| io(e, "saving the image list"))?;
    let files = match checked_all {
        true => format!("{} files", rootfs.nodes.len()),
        false => String::from("files not counted"),
    };
    println!(
        "containersd: pulled {full} ({} layers, {reused} reused, {downloaded} bytes downloaded, {files}), manifest {digest}",
        m.layers.len()
    );
    Ok(Pulled { name: full, layers: m.layers.len(), downloaded })
}

/// A pulled image: its manifest's digest, the manifest and the
/// configuration, read back from the store.
pub struct Image {
    pub manifest_digest: Digest,
    pub manifest: manifest::Manifest,
    pub config: Config,
}

pub fn image(disk: &mut Mount, name: &str) -> Result<Image, i64> {
    let reference = Reference::parse(name).map_err(|_| EINVAL)?;
    let full = reference.to_string();
    let (_, digest) = store::images(disk).into_iter().find(|(n, _)| *n == full).ok_or(ENOENT)?;
    let digest = Digest::parse(&digest).map_err(|_| EIO)?;
    let body = store::read(disk, &digest, manifest::MAX_DOCUMENT)?;
    let Ok(Document::Manifest(m)) = Document::parse(&body, None) else { return Err(EIO) };
    let cfg = store::read(disk, &m.config.digest, manifest::MAX_DOCUMENT)?;
    let config = Config::parse(&cfg).map_err(|_| EIO)?;
    Ok(Image { manifest_digest: digest, manifest: m, config })
}

/// The command line an image starts with (for the log).
pub fn command(disk: &mut Mount, name: &str) -> Result<String, i64> {
    Ok(image(disk, name)?.config.run.command().join(" ").to_string())
}
