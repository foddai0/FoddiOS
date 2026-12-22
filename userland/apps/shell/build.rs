//! Links with the user linker script and builds the app registry
//! (ADR-0054): every `app.txt` in `apps/*/` (bundled apps) and
//! `userland/apps/*/` (system apps) that has an `icon` becomes an entry of
//! the Start menu, pinned apps also a taskbar button. Writes
//! `$OUT_DIR/registry.rs` with `APPS`, `PINNED`, `CLAUDE_APP` and
//! `BUNDLED`.

use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};

struct Entry {
    id: String,
    icon: String,
    color: String,
    service: String,
    order: i64,
    pinned: bool,
    system: bool,
    bundled: bool,
}

fn field<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix(' ')).map(str::trim)
}

fn read(dir: &Path, bundled: bool, out: &mut Vec<Entry>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let path = e.path().join("app.txt");
        let Ok(text) = fs::read_to_string(&path) else { continue };
        println!("cargo:rerun-if-changed={}", path.display());
        let need = |k: &str| {
            field(&text, k)
                .unwrap_or_else(|| panic!("{}: `{k}` is missing", path.display()))
                .to_string()
        };
        if field(&text, "icon").is_none() {
            continue; // not shown in the Start menu
        }
        let id = need("id");
        assert!(
            id.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-'),
            "{}: bad id {id}",
            path.display()
        );
        out.push(Entry {
            icon: need("icon"),
            color: need("color"),
            service: need("service"),
            order: need("order")
                .parse()
                .unwrap_or_else(|_| panic!("{}: bad order", path.display())),
            pinned: field(&text, "pinned") == Some("yes"),
            system: field(&text, "system") == Some("yes"),
            bundled,
            id,
        });
    }
}

fn service(s: &str) -> &'static str {
    match s {
        "none" => "Display",
        "installer" => "Installer",
        "files" => "Files",
        "settings" => "ClaudeSettings",
        "claude" => "Claude",
        "updates" => "Updates",
        "net" => "Net",
        "monitor" => "Monitor",
        "netfiles" => "NetFiles",
        "mail" => "Mail",
        "accounts" => "Accounts",
        "storage" => "Storage",
        "terminal" => "Terminal",
        "vms" => "Vms",
        "models" => "Models",
        other => panic!("unknown service `{other}` in an app.txt"),
    }
}

fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    println!("cargo:rustc-link-arg-bins=-T{dir}/../../user.ld");
    println!("cargo:rerun-if-changed=../../user.ld");

    let root = PathBuf::from(&dir).join("../../..");
    println!("cargo:rerun-if-changed={}", root.join("apps").display());
    println!("cargo:rerun-if-changed={}", root.join("userland/apps").display());
    let mut apps = Vec::new();
    read(&root.join("apps"), true, &mut apps);
    read(&root.join("userland/apps"), false, &mut apps);
    // Pinned apps first (they are the taskbar's buttons), each group in
    // the manifests' order.
    apps.sort_by_key(|a| (!a.pinned, a.order, a.id.clone()));
    let pinned = apps.iter().filter(|a| a.pinned).count();
    let claude = apps.iter().position(|a| a.id == "claude").expect("no claude app.txt");

    let mut s = String::new();
    writeln!(s, "/// The apps of the Start menu, from their `app.txt` (ADR-0054).").unwrap();
    writeln!(s, "const APPS: [App; {}] = [", apps.len()).unwrap();
    for a in &apps {
        let color = if a.color == "brand" {
            "BRAND_TILE".to_string()
        } else {
            u32::from_str_radix(&a.color, 16)
                .unwrap_or_else(|_| panic!("{}: bad color {}", a.id, a.color));
            format!("Color::hex(0x{})", a.color)
        };
        writeln!(
            s,
            "    App {{ program: {:?}, title: \"app.{}\", glyph: icons::{}, color: {color}, system: {}, service: Service::{} }},",
            a.id, a.id, a.icon, a.system, service(&a.service)
        )
        .unwrap();
    }
    writeln!(s, "];").unwrap();
    writeln!(
        s,
        "/// The first apps have a button on the taskbar; the rest are only in the\n/// Start menu."
    )
    .unwrap();
    writeln!(s, "const PINNED: usize = {pinned};").unwrap();
    writeln!(s, "/// The Claude app, opened by the Ctrl+Space shortcut too.").unwrap();
    writeln!(s, "const CLAUDE_APP: usize = {claude};").unwrap();
    let bundled: Vec<String> =
        apps.iter().filter(|a| a.bundled).map(|a| format!("{:?}", a.id)).collect();
    writeln!(s, "/// Bundled apps (ADR-0052): they may run from a newer copy that `updated`\n/// installed on the boot partition.").unwrap();
    writeln!(s, "#[allow(dead_code)]\nconst BUNDLED: &[&str] = &[{}];", bundled.join(", "))
        .unwrap();
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    fs::write(out.join("registry.rs"), s).unwrap();
}
