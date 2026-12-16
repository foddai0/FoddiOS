//! Host tests: manifests made by `tools/release.py` with the test key
//! (when Python's `cryptography` is installed) and tampered copies.

extern crate std;

use super::*;
use std::process::Command;
use std::string::String;
use std::vec::Vec;
use std::{format, fs};

fn root() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn test_key_matches_file() -> bool {
    let text = fs::read_to_string(root().join("build/test-keys/test-update.pub")).unwrap();
    hex32(text.trim()) == TEST_KEY
}

#[test]
fn keys_match_the_files() {
    assert!(test_key_matches_file());
    let text = fs::read_to_string(root().join("tools/keys/release-update.pub")).unwrap();
    assert_eq!(hex32(text.trim()), RELEASE_KEY);
}

/// Makes a small archive and a release of it; returns the manifest text
/// and the package.
fn release(dir: &std::path::Path) -> Option<(Vec<u8>, Vec<u8>)> {
    fs::create_dir_all(dir.join("in")).unwrap();
    fs::write(dir.join("in/version"), "0.19.0 100 abc\n").unwrap();
    fs::write(dir.join("in/foddios-kernel"), [7u8; 1000]).unwrap();
    let ok = Command::new("tar")
        .args(["--format=ustar", "--owner=0", "--group=0", "-cf"])
        .arg(dir.join("in.tar"))
        .arg("-C")
        .arg(dir.join("in"))
        .args(["foddios-kernel", "version"])
        .status()
        .ok()?;
    assert!(ok.success());
    let out = Command::new("python3")
        .arg(root().join("tools/release.py"))
        .arg(dir.join("in.tar"))
        .arg(root().join("build/test-keys/test-update.key"))
        .arg(dir.join("out"))
        .args(["--build", "200", "--name", "0.19.1"])
        .output()
        .ok()?;
    if !out.status.success() {
        std::eprintln!(
            "release.py failed (no cryptography?): {}",
            String::from_utf8_lossy(&out.stderr)
        );
        return None;
    }
    Some((
        fs::read(dir.join("out/manifest")).unwrap(),
        fs::read(dir.join("out/initrd-200.tar")).unwrap(),
    ))
}

#[test]
fn manifests_from_release_py() {
    let dir = std::env::temp_dir().join(format!("foddi-update-{}", std::process::id()));
    let Some((manifest, package)) = release(&dir) else { return };
    let m = Manifest::parse(&manifest, &[RELEASE_KEY, TEST_KEY]).unwrap();
    assert_eq!((m.version.name(), m.version.build), ("0.19.1", 200));
    assert_eq!(m.file(), "initrd-200.tar");
    assert_eq!(m.size, package.len() as u64);
    use foddi_crypto::hash::{Hash, Sha256};
    let mut h = [0u8; 32];
    Sha256::digest(&package, &mut h);
    assert_eq!(m.sha256, h);
    // Only the release key: refused.
    assert_eq!(Manifest::parse(&manifest, &[RELEASE_KEY]).unwrap_err(), Error::Signature);
    // Any changed byte before the signature: refused.
    let text = String::from_utf8(manifest.clone()).unwrap();
    let changed = text.replace("size ", "size 1");
    assert_eq!(Manifest::parse(changed.as_bytes(), &[TEST_KEY]).unwrap_err(), Error::Signature);
    let changed = text.replace("0.19.1", "0.19.9");
    assert_eq!(Manifest::parse(changed.as_bytes(), &[TEST_KEY]).unwrap_err(), Error::Signature);
    assert_eq!(Manifest::parse(b"hello", &[TEST_KEY]).unwrap_err(), Error::Format);
    // The members of the package: kernel then version (200).
    let mut at = 0usize;
    let mut names = Vec::new();
    while let Some(m) = TarMember::parse(package[at..at + 512].try_into().unwrap()) {
        names.push((String::from_utf8_lossy(m.name()).into_owned(), m.size));
        at += m.next as usize;
    }
    assert_eq!(names, [("foddios-kernel".into(), 1000), ("version".into(), 15)]);
    fs::remove_dir_all(&dir).ok();
}
