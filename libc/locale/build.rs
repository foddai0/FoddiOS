//! Builds the string catalogs: `locale/<lang>.txt`, then the names of the
//! apps from their manifests (`app.<id> = <name.<lang>>`, ADR-0054), then
//! the catalogs of the bundled apps (`apps/<id>/locale/<lang>.txt`), so an
//! app adds its strings without touching the shared catalogs.

use std::fs;
use std::path::{Path, PathBuf};

fn manifests(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for dir in ["apps", "userland/apps"] {
        let Ok(entries) = fs::read_dir(root.join(dir)) else { continue };
        for e in entries.flatten() {
            let m = e.path().join("app.txt");
            if m.is_file() {
                out.push(m);
            }
        }
    }
    out.sort();
    out
}

fn main() {
    let here = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let root = here.join("../..");
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    println!("cargo:rerun-if-changed={}", root.join("locale").display());
    println!("cargo:rerun-if-changed={}", root.join("apps").display());
    println!("cargo:rerun-if-changed={}", root.join("userland/apps").display());
    let apps = manifests(&root);
    for lang in ["en", "it"] {
        let shared = root.join(format!("locale/{lang}.txt"));
        println!("cargo:rerun-if-changed={}", shared.display());
        let mut text = fs::read_to_string(&shared).unwrap();
        if !text.ends_with('\n') {
            text.push('\n');
        }
        for m in &apps {
            println!("cargo:rerun-if-changed={}", m.display());
            let manifest = fs::read_to_string(m).unwrap();
            let field = |k: &str| {
                manifest.lines().find_map(|l| l.strip_prefix(k).and_then(|r| r.strip_prefix(' ')))
            };
            let id = field("id").unwrap_or_else(|| panic!("{}: no id", m.display()));
            let name = field(&format!("name.{lang}"))
                .unwrap_or_else(|| panic!("{}: no name.{lang}", m.display()));
            text.push_str(&format!("app.{} = {}\n", id.trim(), name.trim()));
            let own = m.parent().unwrap().join(format!("locale/{lang}.txt"));
            println!("cargo:rerun-if-changed={}", own.display());
            if let Ok(t) = fs::read_to_string(&own) {
                text.push_str(&t);
                if !t.ends_with('\n') {
                    text.push('\n');
                }
            }
        }
        fs::write(out.join(format!("{lang}.txt")), text).unwrap();
    }
}
