//! Host tests: references, digests, documents, challenges, tar archives
//! made by GNU tar and by hand, and layers applied in order.

extern crate std;

use std::format;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::string::{String, ToString};
use std::vec;
use std::vec::Vec;

use crate::Error;
use crate::auth::{Challenge, Scheme, Token, basic};
use crate::digest::{Algorithm, Digest, Verifier};
use crate::layer::{self, Limits, Meta, Node, Rootfs};
use crate::manifest::{self, Compression, Config, Document, Platform};
use crate::reference::Reference;
use crate::tar::{self, Kind};

const EMPTY_SHA256: &str =
    "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

// ---- references ----

fn r(s: &str) -> Reference {
    Reference::parse(s).unwrap_or_else(|e| panic!("{s}: {e:?}"))
}

#[test]
fn short_names_use_the_default_registry() {
    let a = r("alpine");
    assert_eq!((a.registry.as_str(), a.repository.as_str()), ("docker.io", "library/alpine"));
    assert_eq!(a.tag, None);
    assert_eq!(a.target(), "latest");
    assert_eq!(a.api_host(), "registry-1.docker.io");
    assert_eq!(a.to_string(), "docker.io/library/alpine:latest");
    assert_eq!(a.short(), "alpine");
    assert_eq!(a.manifest_path(), "/v2/library/alpine/manifests/latest");

    let b = r("bitnami/redis:7.2");
    assert_eq!(b.repository, "bitnami/redis");
    assert_eq!(b.tag.as_deref(), Some("7.2"));
    assert_eq!(r("index.docker.io/library/nginx").registry, "docker.io");
}

#[test]
fn registries_ports_tags_and_digests() {
    let a = r("ghcr.io/owner/tool:v1.0_rc-2");
    assert_eq!((a.registry.as_str(), a.repository.as_str()), ("ghcr.io", "owner/tool"));
    assert_eq!(a.api_host(), "ghcr.io");
    assert_eq!(a.tag.as_deref(), Some("v1.0_rc-2"));

    let b = r("localhost:5000/my-app");
    assert_eq!((b.registry.as_str(), b.repository.as_str()), ("localhost:5000", "my-app"));

    let c = r(&format!("quay.io/a/b/c@{EMPTY_SHA256}"));
    assert_eq!(c.repository, "a/b/c");
    assert_eq!(c.target(), EMPTY_SHA256);
    assert_eq!(c.to_string(), format!("quay.io/a/b/c@{EMPTY_SHA256}"));

    let d = r(&format!("foddios.test:8443/x:1@{EMPTY_SHA256}"));
    assert_eq!(d.tag.as_deref(), Some("1"));
    assert_eq!(d.target(), EMPTY_SHA256, "the digest wins over the tag");
    assert_eq!(r("[::1]:5000/x").registry, "[::1]:5000");
    assert_eq!(r("x/a__b.c-d---e/f_g").repository, "x/a__b.c-d---e/f_g");
}

#[test]
fn bad_references_are_refused() {
    let long = "a".repeat(256);
    let tag = "t".repeat(129);
    for s in [
        "",
        "Alpine",
        "alpine:",
        ":latest",
        "a//b",
        "a/",
        "-a",
        "a-",
        "a..b",
        "a___b",
        "alpine:-x",
        &format!("alpine:{tag}"),
        "alpine@sha256:abc",
        "alpine@md5:0123456789abcdef0123456789abcdef",
        "ghcr.io:/x",
        "ghcr.io:99999999/x",
        "bad_host.io/x",
        "[zz]/x",
        &long,
        "a b",
        "a/../b",
    ] {
        assert_eq!(Reference::parse(s), Err(Error::BadReference), "{s:?}");
    }
}

// ---- digests ----

#[test]
fn digests() {
    let d = Digest::parse(EMPTY_SHA256).unwrap();
    assert_eq!(d, Digest::of(Algorithm::Sha256, b""));
    assert!(d.matches(b""));
    assert_eq!(d.check(b"x"), Err(Error::DigestMismatch));
    assert_eq!(d.to_string(), EMPTY_SHA256);
    assert_eq!(d.hex().len(), 64);

    // SHA-512 of "abc" (FIPS 180-2).
    let s = "sha512:ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a\
             2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f";
    let d = Digest::parse(s).unwrap();
    assert!(d.matches(b"abc"));
    let mut v = Verifier::new(Algorithm::Sha512);
    v.update(b"a");
    v.update(b"bc");
    assert_eq!(v.finish(), d);

    assert_eq!(Digest::parse("sha256:E3B0").unwrap_err(), Error::BadDigest);
    assert_eq!(Digest::parse(&EMPTY_SHA256.replace('e', "E")).unwrap_err(), Error::BadDigest);
    assert_eq!(Digest::parse("sha256").unwrap_err(), Error::BadDigest);
    assert_eq!(Digest::parse("sha256:").unwrap_err(), Error::BadDigest);
    assert_eq!(Digest::parse("blake3:abcd").unwrap_err(), Error::UnsupportedDigest);
    assert_eq!(Digest::parse("multihash+base58:QmRZxt2b1F").unwrap_err(), Error::UnsupportedDigest);
    assert_eq!(Digest::parse("SHA256:abcd").unwrap_err(), Error::BadDigest);
}

// ---- documents ----

fn hex_digest(c: char) -> String {
    format!("sha256:{}", std::iter::repeat_n(c, 64).collect::<String>())
}

fn index_json() -> String {
    format!(
        r#"{{
  "schemaVersion": 2,
  "mediaType": "application/vnd.oci.image.index.v1+json",
  "manifests": [
    {{"mediaType": "application/vnd.oci.image.manifest.v1+json", "digest": "{a}", "size": 1000,
      "platform": {{"architecture": "arm", "os": "linux", "variant": "v7"}}}},
    {{"mediaType": "application/vnd.oci.image.manifest.v1+json", "digest": "{b}", "size": 1001,
      "platform": {{"architecture": "amd64", "os": "linux"}}}},
    {{"mediaType": "application/vnd.oci.image.manifest.v1+json", "digest": "{c}", "size": 566,
      "annotations": {{"vnd.docker.reference.type": "attestation-manifest"}},
      "platform": {{"architecture": "unknown", "os": "unknown"}}}},
    {{"mediaType": "application/vnd.oci.image.manifest.v1+json", "digest": "{d}", "size": 1002,
      "platform": {{"architecture": "amd64", "os": "foddios"}}}}
  ]
}}"#,
        a = hex_digest('a'),
        b = hex_digest('b'),
        c = hex_digest('c'),
        d = hex_digest('d')
    )
}

#[test]
fn index_selects_the_platform() {
    let Document::Index(ix) = Document::parse(index_json().as_bytes(), None).unwrap() else {
        panic!("not an index")
    };
    assert_eq!(ix.manifests.len(), 4);
    assert_eq!(ix.select(&Platform::linux_amd64()).unwrap().digest.to_string(), hex_digest('b'));
    assert_eq!(ix.select(&Platform::new("foddios", "amd64")).unwrap().size, 1002);
    let mut arm = Platform::new("linux", "arm");
    assert_eq!(ix.select(&arm).unwrap().digest.to_string(), hex_digest('a'), "any variant");
    arm.variant = Some("v6".into());
    assert_eq!(ix.select(&arm), Err(Error::NoPlatform));
    assert_eq!(ix.select(&Platform::new("linux", "riscv64")), Err(Error::NoPlatform));

    // The older manifest list, found by its content type.
    let legacy = index_json()
        .replace(r#""mediaType": "application/vnd.oci.image.index.v1+json","#, "")
        .replace(manifest::OCI_MANIFEST, manifest::LEGACY_MANIFEST);
    let Document::Index(ix) =
        Document::parse(legacy.as_bytes(), Some(manifest::LEGACY_INDEX)).unwrap()
    else {
        panic!("not an index")
    };
    assert_eq!(ix.select(&Platform::linux_amd64()).unwrap().size, 1001);
}

fn manifest_json(media: &str, layer_media: &str) -> String {
    format!(
        r#"{{"schemaVersion":2,"mediaType":"{media}",
  "config":{{"mediaType":"application/vnd.oci.image.config.v1+json","digest":"{c}","size":1469}},
  "layers":[
    {{"mediaType":"{layer_media}","digest":"{l1}","size":3623807}},
    {{"mediaType":"{layer_media}","digest":"{l2}","size":32}}],
  "annotations":{{"org.opencontainers.image.created":"2026-01-01T00:00:00Z"}}}}"#,
        c = hex_digest('c'),
        l1 = hex_digest('1'),
        l2 = hex_digest('2'),
    )
}

#[test]
fn manifests() {
    let m = manifest_json(manifest::OCI_MANIFEST, manifest::OCI_LAYER_GZIP);
    let Document::Manifest(m) =
        Document::parse(m.as_bytes(), Some(manifest::OCI_MANIFEST)).unwrap()
    else {
        panic!("not a manifest")
    };
    assert_eq!(m.config.size, 1469);
    assert_eq!(m.layers.len(), 2);
    assert_eq!(m.layers[0].size, 3623807);
    assert_eq!(manifest::layer_compression(&m.layers[0].media_type), Some(Compression::Gzip));

    let legacy = manifest_json(manifest::LEGACY_MANIFEST, manifest::LEGACY_LAYER_GZIP);
    assert!(matches!(Document::parse(legacy.as_bytes(), None), Ok(Document::Manifest(_))));
    assert_eq!(manifest::layer_compression(manifest::OCI_LAYER), Some(Compression::None));
    assert_eq!(manifest::layer_compression(manifest::OCI_LAYER_ZSTD), Some(Compression::Zstd));
    assert_eq!(manifest::layer_compression("application/vnd.example.sbom+json"), None);

    // Disagreeing types, other schemas, missing fields, damage.
    let oci = manifest_json(manifest::OCI_MANIFEST, manifest::OCI_LAYER_GZIP);
    assert_eq!(
        Document::parse(oci.as_bytes(), Some(manifest::LEGACY_INDEX)),
        Err(Error::BadDocument)
    );
    let v1 = oci.replace("\"schemaVersion\":2", "\"schemaVersion\":1");
    assert_eq!(Document::parse(v1.as_bytes(), None), Err(Error::UnsupportedDocument));
    let no_size = oci.replace(",\"size\":32", "");
    assert_eq!(Document::parse(no_size.as_bytes(), None), Err(Error::BadDocument));
    let neg = oci.replace("\"size\":32", "\"size\":-32");
    assert_eq!(Document::parse(neg.as_bytes(), None), Err(Error::BadDocument));
    let bad_digest = oci.replace(&hex_digest('2'), "sha256:zz");
    assert_eq!(Document::parse(bad_digest.as_bytes(), None), Err(Error::BadDigest));
    let other = oci.replace(manifest::OCI_MANIFEST, "application/vnd.example+json");
    assert_eq!(Document::parse(other.as_bytes(), None), Err(Error::UnsupportedDocument));
    for cut in 0..oci.len() {
        // Never a panic; a cut document may still parse when only
        // trailing members were lost, so the result is not checked.
        let _ = Document::parse(&oci.as_bytes()[..cut], None);
    }
}

fn config_json() -> String {
    format!(
        r#"{{
  "created": "2026-01-01T00:00:00Z",
  "architecture": "amd64",
  "os": "linux",
  "config": {{
    "User": "app:app",
    "ExposedPorts": {{"80/tcp": {{}}, "53/udp": {{}}, "8080": {{}}}},
    "Env": ["PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin", "GREETING=ciao \"mondo\""],
    "Entrypoint": ["/docker-entrypoint.sh"],
    "Cmd": ["nginx", "-g", "daemon off;"],
    "WorkingDir": "/srv",
    "Volumes": {{"/data": {{}}}},
    "Labels": {{"maintainer": "someone"}},
    "StopSignal": "SIGQUIT"
  }},
  "rootfs": {{"type": "layers", "diff_ids": ["{a}", "{b}"]}},
  "history": [{{"created_by": "/bin/sh -c #(nop) ADD file:abc in /"}}]
}}"#,
        a = hex_digest('a'),
        b = hex_digest('b')
    )
}

#[test]
fn configurations() {
    let c = Config::parse(config_json().as_bytes()).unwrap();
    assert_eq!(c.platform, Platform::linux_amd64());
    assert_eq!(c.diff_ids.len(), 2);
    assert_eq!(c.run.user, "app:app");
    assert_eq!(c.run.env[1], "GREETING=ciao \"mondo\"");
    assert_eq!(c.run.command(), ["/docker-entrypoint.sh", "nginx", "-g", "daemon off;"]);
    assert_eq!(c.run.working_dir, "/srv");
    assert_eq!(c.run.volumes, ["/data"]);
    assert_eq!(c.run.stop_signal.as_deref(), Some("SIGQUIT"));
    let ports: Vec<_> = c.run.exposed_ports.iter().map(|p| (p.number, p.udp)).collect();
    assert_eq!(ports, [(80, false), (53, true), (8080, false)]);

    // Null fields, as many images have.
    let nulls = config_json()
        .replace(r#""Entrypoint": ["/docker-entrypoint.sh"]"#, r#""Entrypoint": null"#)
        .replace(r#""Volumes": {"/data": {}}"#, r#""Volumes": null"#);
    let c = Config::parse(nulls.as_bytes()).unwrap();
    assert_eq!(c.run.command(), ["nginx", "-g", "daemon off;"]);
    assert!(c.run.volumes.is_empty());

    let bad_port = config_json().replace("80/tcp", "80/sctp");
    assert_eq!(Config::parse(bad_port.as_bytes()), Err(Error::BadDocument));
    let zero = config_json().replace("8080", "0");
    assert_eq!(Config::parse(zero.as_bytes()), Err(Error::BadDocument));
    let not_layers = config_json().replace(r#""type": "layers""#, r#""type": "other""#);
    assert_eq!(Config::parse(not_layers.as_bytes()), Err(Error::UnsupportedDocument));
    let env_numbers = config_json().replace(r#""Env": ["#, r#""Env": [1, "#);
    assert_eq!(Config::parse(env_numbers.as_bytes()), Err(Error::BadDocument));
}

// ---- registry tokens ----

#[test]
fn challenges_and_tokens() {
    let c = Challenge::parse(
        r#"Bearer realm="https://auth.example.test/token",service="registry.example.test",scope="repository:library/alpine:pull""#,
    )
    .unwrap();
    assert_eq!(c.scheme, Scheme::Bearer);
    assert_eq!(c.service.as_deref(), Some("registry.example.test"));
    assert_eq!(
        c.token_url("library/alpine").unwrap(),
        "https://auth.example.test/token?service=registry.example.test&scope=repository%3Alibrary%2Falpine%3Apull"
    );

    assert_eq!(c.realm_host(), Some("auth.example.test"));
    assert!(!format!("{:?}", Token { token: "secret".into(), expires_in: 60 }).contains("secret"));
    let c = Challenge::parse(r#"bearer realm="https://ghcr.test/token?x=1", Basic realm="other""#)
        .unwrap();
    assert_eq!(c.realm, "https://ghcr.test/token?x=1");
    assert_eq!(c.service, None);
    assert_eq!(
        c.token_url("o/n").unwrap(),
        "https://ghcr.test/token?x=1&scope=repository%3Ao%2Fn%3Apull"
    );

    assert_eq!(c.realm_host(), Some("ghcr.test"));
    let c = Challenge::parse(r#"Bearer realm="https://user@evil.test/""#).unwrap();
    assert_eq!(c.realm_host(), None);
    let c = Challenge::parse(r#"Bearer realm="http://plain.test/token""#).unwrap();
    assert_eq!(c.realm_host(), None);
    assert_eq!(c.token_url("a"), Err(Error::InsecureRealm));
    let c = Challenge::parse(r#"Basic realm="Registry \"Realm\"""#).unwrap();
    assert_eq!((c.scheme, c.realm.as_str()), (Scheme::Basic, r#"Registry "Realm""#));
    assert_eq!(c.token_url("a"), Err(Error::BadChallenge));
    for bad in
        ["", "Negotiate abc", "Bearer", "Bearer realm=\"unterminated", "Bearer service=\"x\""]
    {
        assert_eq!(Challenge::parse(bad), Err(Error::BadChallenge), "{bad:?}");
    }

    let t =
        Token::parse(br#"{"token":"abc.def","expires_in":300,"issued_at":"2026-01-01T00:00:00Z"}"#)
            .unwrap();
    assert_eq!((t.token.as_str(), t.expires_in), ("abc.def", 300));
    assert_eq!(t.header(), "Bearer abc.def");
    let t = Token::parse(br#"{"access_token":"xyz","expires_in":5}"#).unwrap();
    assert_eq!((t.token.as_str(), t.expires_in), ("xyz", 60), "at least 60 seconds");
    assert_eq!(Token::parse(br#"{"token":""}"#), Err(Error::BadDocument));
    assert_eq!(Token::parse(br#"{"token":"a\nb"}"#), Err(Error::BadDocument));
    // RFC 7617 section 2 example.
    assert_eq!(basic("Aladdin", "open sesame"), "Basic QWxhZGRpbjpvcGVuIHNlc2FtZQ==");
}

// ---- tar ----

/// Writes ustar members by hand, for archives no tool would make.
struct TarWriter(Vec<u8>);

impl TarWriter {
    fn new() -> Self {
        TarWriter(Vec::new())
    }

    fn member(&mut self, name: &str, flag: u8, link: &str, data: &[u8]) -> &mut Self {
        let mut h = [0u8; 512];
        h[..name.len()].copy_from_slice(name.as_bytes());
        h[100..107].copy_from_slice(b"0000644");
        h[108..115].copy_from_slice(b"0000000");
        h[116..123].copy_from_slice(b"0000000");
        h[124..135].copy_from_slice(format!("{:011o}", data.len()).as_bytes());
        h[136..147].copy_from_slice(b"00000000000");
        h[156] = flag;
        h[157..157 + link.len()].copy_from_slice(link.as_bytes());
        h[257..263].copy_from_slice(b"ustar\0");
        h[263..265].copy_from_slice(b"00");
        h[148..156].copy_from_slice(b"        ");
        let sum: u32 = h.iter().map(|&b| u32::from(b)).sum();
        h[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
        self.0.extend_from_slice(&h);
        self.0.extend_from_slice(data);
        self.0.resize(self.0.len().div_ceil(512) * 512, 0);
        self
    }

    fn file(&mut self, name: &str, data: &[u8]) -> &mut Self {
        self.member(name, b'0', "", data)
    }

    fn finish(&mut self) -> Vec<u8> {
        let mut v = self.0.clone();
        v.extend_from_slice(&[0u8; 1024]);
        v
    }
}

fn work_dir(name: &str) -> PathBuf {
    let dir =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../build/host-test/oci").join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Makes an archive of `dir`'s contents with GNU tar in `format`.
fn gnu_tar(dir: &PathBuf, format: &str, extra: &[&str]) -> Vec<u8> {
    let out = dir.with_extension(format!("{format}.tar"));
    let ok = Command::new("tar")
        .args([&format!("--format={format}"), "--owner=0", "--group=0", "--sort=name", "-cf"])
        .arg(&out)
        .args(extra)
        .arg("-C")
        .arg(dir)
        .arg(".")
        .status()
        .expect("GNU tar is needed for the host tests")
        .success();
    assert!(ok);
    fs::read(out).unwrap()
}

#[test]
fn archives_from_gnu_tar() {
    let dir = work_dir("gnu");
    let long_dir = "d".repeat(120);
    let long_name = format!("{long_dir}/{}", "f".repeat(150));
    fs::create_dir_all(dir.join(&long_dir)).unwrap();
    fs::write(dir.join(&long_name), b"long").unwrap();
    fs::write(dir.join("hello.txt"), b"ciao\n").unwrap();
    fs::write(dir.join("big.bin"), vec![7u8; 70_000]).unwrap();
    std::os::unix::fs::symlink("hello.txt", dir.join("link")).unwrap();
    fs::hard_link(dir.join("hello.txt"), dir.join("hard")).unwrap();
    fs::write(dir.join("caffè.txt"), b"accents").unwrap();

    for format in ["gnu", "pax", "ustar"] {
        // ustar cannot store a 150-character name.
        let exclude = format!("--exclude=./{long_dir}");
        let extra: &[&str] = if format == "ustar" { &[&exclude] } else { &[] };
        let data = gnu_tar(&dir, format, extra);
        let entries = match tar::entries(&data) {
            Ok(e) => e,
            Err(e) => panic!("{format}: {e:?}"),
        };
        let find = |p: &str| entries.iter().find(|e| e.path.trim_start_matches("./") == p);
        if format != "ustar" {
            let e = find(&long_name).unwrap_or_else(|| panic!("{format}: long name"));
            assert_eq!(e.data, b"long");
        }
        // With names sorted, "hard" is stored first and "hello.txt" is
        // the link to it.
        assert_eq!(find("hard").unwrap().data, b"ciao\n");
        assert_eq!(find("big.bin").unwrap().data.len(), 70_000);
        let l = find("link").unwrap();
        assert_eq!((l.kind, l.link.as_str()), (Kind::SymLink, "hello.txt"));
        let h = find("hello.txt").unwrap();
        assert_eq!((h.kind, h.link.trim_start_matches("./")), (Kind::HardLink, "hard"), "{format}");
        assert_eq!(find("caffè.txt").unwrap().data, b"accents");
        assert!(entries.iter().any(|e| e.kind == Kind::Directory), "{format}: folders");
    }
}

#[test]
fn damaged_archives_are_refused() {
    let good = TarWriter::new().file("a.txt", b"hello").finish();
    assert_eq!(tar::entries(&good).unwrap().len(), 1);
    let mut bad_sum = good.clone();
    bad_sum[0] = b'b';
    assert_eq!(tar::entries(&bad_sum), Err(Error::BadArchive));
    // Truncated anywhere: an error or fewer entries, never a panic.
    for cut in 0..good.len() {
        let _ = tar::entries(&good[..cut]);
    }
    let mut short = good.clone();
    short.truncate(512 + 3);
    assert_eq!(tar::entries(&short), Err(Error::BadArchive));
    // A size that runs past the end.
    let mut big = TarWriter::new().file("a", b"x").finish();
    big[124..135].copy_from_slice(b"77777777777");
    big[148..156].copy_from_slice(b"        ");
    let sum: u32 = big[..512].iter().map(|&b| u32::from(b)).sum();
    big[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
    assert_eq!(tar::entries(&big), Err(Error::BadArchive));
    // A huge pax header.
    let mut w = TarWriter::new();
    let pax = vec![b'x'; 70_000];
    w.member("pax", b'x', "", &pax);
    assert_eq!(tar::entries(&w.finish()), Err(Error::TooLarge));
}

#[test]
fn pax_records_override_the_header() {
    let mut w = TarWriter::new();
    let rec = |k: &str, v: &str| {
        let body = format!(" {k}={v}\n");
        let mut n = body.len() + 1;
        while format!("{n}{body}").len() != n {
            n += 1;
        }
        format!("{n}{body}")
    };
    let pax = format!("{}{}", rec("path", "renamed/é.txt"), rec("mtime", "1797000000.25"));
    w.member("PaxHeaders/x", b'x', "", pax.as_bytes()).file("x", b"data");
    let archive = w.finish();
    let entries = tar::entries(&archive).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!((entries[0].path.as_str(), entries[0].mtime), ("renamed/é.txt", 1797000000));
    let mut w = TarWriter::new();
    w.member("p", b'x', "", b"99 path=x\n").file("x", b"");
    assert_eq!(tar::entries(&w.finish()), Err(Error::BadArchive));
}

// ---- layers ----

fn file(fs: &Rootfs, p: &str) -> Option<Vec<u8>> {
    match fs.get(p)? {
        Node::File(_, d) => Some(d.clone()),
        _ => None,
    }
}

#[test]
fn layers_with_whiteouts() {
    let mut root = Rootfs::new();
    let base = TarWriter::new()
        .member("etc/", b'5', "", b"")
        .file("etc/hostname", b"base")
        .file("etc/os-release", b"NAME=test")
        .file("var/cache/a", b"1")
        .file("var/cache/sub/b", b"2")
        .member("bin/sh", b'0', "", b"#!")
        .member("bin/ash", b'1', "bin/sh", b"")
        .member("usr/bin/env", b'2', "../../bin/sh", b"")
        .finish();
    let s = layer::apply(&base, &mut root, Limits::default()).unwrap();
    assert_eq!(s.entries, 8);
    assert!(matches!(root.get("var"), Some(Node::Dir(Meta { mode: 0o755, .. }))), "implied folder");
    assert_eq!(file(&root, "bin/ash").as_deref(), Some(&b"#!"[..]));
    assert!(matches!(root.get("usr/bin/env"), Some(Node::SymLink(_, t)) if t == "../../bin/sh"));

    // The upper layer removes a file, empties a folder (keeping what it
    // adds there itself, wherever the opaque marker comes in the
    // archive) and replaces a file with a folder.
    let upper = TarWriter::new()
        .file("var/cache/new", b"3")
        .file("var/cache/.wh..wh..opq", b"")
        .file("etc/.wh.os-release", b"")
        .file("etc/.wh.missing", b"")
        .file("nowhere/.wh.x", b"")
        .member("etc/hostname/", b'5', "", b"")
        .file("etc/hostname/inside", b"now a folder")
        .finish();
    let s = layer::apply(&upper, &mut root, Limits::default()).unwrap();
    assert_eq!(s.whiteouts, 4);
    assert_eq!(root.get("etc/os-release"), None);
    assert_eq!(root.get("var/cache/a"), None);
    assert_eq!(root.get("var/cache/sub/b"), None);
    assert_eq!(root.get("var/cache/sub"), None);
    assert_eq!(file(&root, "var/cache/new").as_deref(), Some(&b"3"[..]));
    assert!(matches!(root.get("var/cache"), Some(Node::Dir(_))));
    assert!(matches!(root.get("etc/hostname"), Some(Node::Dir(_))));
    assert_eq!(file(&root, "etc/hostname/inside").as_deref(), Some(&b"now a folder"[..]));
    assert!(root.nodes.keys().all(|k| !k.contains(".wh.")), "whiteouts are not files");

    // A whole-tree opaque marker empties everything below the root.
    let wipe = TarWriter::new().file(".wh..wh..opq", b"").file("only", b"!").finish();
    layer::apply(&wipe, &mut root, Limits::default()).unwrap();
    assert_eq!(root.nodes.keys().collect::<Vec<_>>(), ["only"]);
}

#[test]
fn layers_cannot_escape() {
    for (name, flag, link) in [
        ("../evil", b'0', ""),
        ("a/../../evil", b'0', ""),
        ("x", b'1', "../etc/passwd"),
        ("x", b'1', "missing"),
        ("a/.wh.", b'0', ""),
        ("a/.wh..", b'0', ""),
    ] {
        let mut root = Rootfs::new();
        let t = TarWriter::new().file("a/keep", b"k").member(name, flag, link, b"").finish();
        let r = layer::apply(&t, &mut root, Limits::default());
        assert!(r.is_err(), "{name} {link}: {r:?}");
        if name.contains("..") && flag == b'0' {
            assert!(root.nodes.is_empty(), "nothing is written before a bad path is found");
        }
    }
    // Absolute and dotted paths are cleaned, not refused.
    let mut root = Rootfs::new();
    let t = TarWriter::new()
        .file("/abs", b"1")
        .file("./dot/./x", b"2")
        .member("./", b'5', "", b"")
        .finish();
    layer::apply(&t, &mut root, Limits::default()).unwrap();
    assert!(root.get("abs").is_some() && root.get("dot/x").is_some());

    // A link from a lower layer must not redirect a write.
    let mut root = Rootfs::new();
    let lower = TarWriter::new().member("etc", b'2', "/host/etc", b"").finish();
    layer::apply(&lower, &mut root, Limits::default()).unwrap();
    let upper = TarWriter::new().file("etc/passwd", b"root::0:0").finish();
    assert_eq!(layer::apply(&upper, &mut root, Limits::default()), Err(Error::PathThroughLink));
    // Nor a file used as a folder.
    let mut root = Rootfs::new();
    let t = TarWriter::new().file("f", b"").file("f/g", b"").finish();
    assert_eq!(layer::apply(&t, &mut root, Limits::default()), Err(Error::PathThroughLink));
    // Hard links to links are refused too.
    let mut root = Rootfs::new();
    let t =
        TarWriter::new().member("l", b'2', "/etc/shadow", b"").member("h", b'1', "l", b"").finish();
    assert_eq!(layer::apply(&t, &mut root, Limits::default()), Err(Error::BadLink));
}

#[test]
fn limits() {
    let t = TarWriter::new().file("a", &[1; 600]).file("b", b"").file("c", b"").finish();
    let mut root = Rootfs::new();
    let few = Limits { max_entries: 2, max_bytes: 1 << 20 };
    assert_eq!(layer::apply(&t, &mut root, few), Err(Error::TooLarge));
    let small = Limits { max_entries: 10, max_bytes: 599 };
    assert_eq!(layer::apply(&t, &mut root, small), Err(Error::TooLarge));
    assert!(root.nodes.is_empty());
    let long = format!("{}/x", "n".repeat(256));
    assert_eq!(layer::clean(&long), Err(Error::BadPath));
    assert_eq!(layer::clean("/"), Ok(None));
}

#[test]
fn gzip_layers_and_diff_ids() {
    let dir = work_dir("gzip");
    let src = dir.join("tree");
    fs::create_dir_all(src.join("app")).unwrap();
    fs::write(src.join("app/main.txt"), b"FoddiOS containers").unwrap();
    let tar_bytes = gnu_tar(&src, "pax", &[]);
    let gz_path = dir.join("layer.tar.gz");
    fs::write(dir.join("layer.tar"), &tar_bytes).unwrap();
    let ok = Command::new("gzip")
        .args(["-k", "-9", "-n"])
        .arg(dir.join("layer.tar"))
        .status()
        .unwrap()
        .success();
    assert!(ok);
    let blob = fs::read(gz_path).unwrap();

    let out = layer::decompress(&blob, Compression::Gzip, 1 << 20).unwrap();
    assert_eq!(out, tar_bytes);
    let diff_id = Digest::of(Algorithm::Sha256, &out);
    let sha = Command::new("sha256sum").arg(dir.join("layer.tar")).output().unwrap();
    assert_eq!(diff_id.hex(), String::from_utf8_lossy(&sha.stdout)[..64]);

    let mut root = Rootfs::new();
    layer::apply(&out, &mut root, Limits::default()).unwrap();
    assert_eq!(file(&root, "app/main.txt").as_deref(), Some(&b"FoddiOS containers"[..]));

    assert_eq!(layer::decompress(&blob, Compression::Gzip, 100), Err(Error::TooLarge));
    assert_eq!(
        layer::decompress(&blob[..blob.len() / 2], Compression::Gzip, 1 << 20),
        Err(Error::BadCompression)
    );
    assert_eq!(
        layer::decompress(&blob, Compression::Zstd, 1 << 20),
        Err(Error::UnsupportedCompression)
    );
    assert_eq!(layer::decompress(b"abc", Compression::None, 2), Err(Error::TooLarge));
}

#[test]
fn writer_round_trip() {
    let long = "deep/".repeat(30) + "file.txt";
    let big = vec![7u8; 1500];
    let mut w = tar::Writer::new();
    w.add("dir/", Kind::Directory, 0o755, 1000, 1000, 1_700_000_000, "", b"");
    w.add("dir/a.txt", Kind::File, 0o644, 1000, 100, 5, "", b"hello");
    w.add("dir/link", Kind::SymLink, 0o777, 0, 0, 5, "a.txt", b"");
    w.add(&long, Kind::File, 0o600, 3_000_000, 2, 9, "", &big);
    w.add("dir/far", Kind::SymLink, 0o777, 0, 0, 5, &"x/".repeat(70), b"");
    let data = w.finish();
    assert_eq!(data.len() % 512, 0);
    let e = tar::entries(&data).unwrap();
    assert_eq!(e.len(), 5);
    assert_eq!(
        (e[0].path.as_str(), e[0].kind, e[0].mode, e[0].mtime),
        ("dir/", Kind::Directory, 0o755, 1_700_000_000)
    );
    assert_eq!((e[1].data, e[1].uid, e[1].gid), (&b"hello"[..], 1000, 100));
    assert_eq!((e[2].kind, e[2].link.as_str()), (Kind::SymLink, "a.txt"));
    assert_eq!((e[3].path.as_str(), e[3].uid, e[3].data.len()), (long.as_str(), 3_000_000, 1500));
    assert_eq!(e[4].link, "x/".repeat(70));
    // An empty archive is two zero blocks and reads as no entries.
    let empty = tar::Writer::new().finish();
    assert_eq!(empty.len(), 1024);
    assert!(tar::entries(&empty).unwrap().is_empty());
}
