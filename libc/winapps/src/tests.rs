use super::*;

extern crate std;
use std::vec::Vec;

fn blob(out: &mut Vec<u8>, b: &[u8]) {
    out.extend_from_slice(&(b.len() as u32).to_le_bytes());
    out.extend_from_slice(b);
}

fn utf16(s: &str) -> Vec<u8> {
    s.encode_utf16().chain([0]).flat_map(|u| u.to_le_bytes()).collect()
}

/// Writes a subkey.
type Sub<'a> = &'a dyn Fn(&mut Vec<u8>);

/// A key with string values and subkeys, in winrun's hive format.
fn key(out: &mut Vec<u8>, name: &str, values: &[(&str, &str)], subkeys: &[Sub]) {
    blob(out, name.as_bytes());
    out.extend_from_slice(&(values.len() as u32).to_le_bytes());
    for (n, v) in values {
        blob(out, n.as_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        blob(out, &utf16(v));
    }
    out.extend_from_slice(&(subkeys.len() as u32).to_le_bytes());
    for s in subkeys {
        s(out);
    }
}

#[test]
fn lists_uninstall_entries() {
    let mut h = b"FODREG1\0".to_vec();
    let notes = |o: &mut Vec<u8>| {
        key(
            o,
            "FoddiNotes",
            &[("DisplayName", "Foddi Notes"), ("UninstallString", "\"C:\\P F\\u.exe\" /uninstall")],
            &[&|o: &mut Vec<u8>| key(o, "Extra", &[("x", "y")], &[])],
        )
    };
    let nameless = |o: &mut Vec<u8>| key(o, "Update123", &[("Comment", "no name")], &[]);
    let uninstall = |o: &mut Vec<u8>| key(o, "Uninstall", &[], &[&nameless, &notes]);
    let cv =
        |o: &mut Vec<u8>| key(o, "CurrentVersion", &[("ProgramFilesDir", "C:\\")], &[&uninstall]);
    let other = |o: &mut Vec<u8>| key(o, "Run", &[("a", "b")], &[]);
    let windows = |o: &mut Vec<u8>| key(o, "Windows", &[], &[&other, &cv]);
    let ms = |o: &mut Vec<u8>| key(o, "Microsoft", &[], &[&windows]);
    let vendor = |o: &mut Vec<u8>| key(o, "Vendor", &[("k", "v")], &[]);
    let sw = |o: &mut Vec<u8>| key(o, "SOFTWARE", &[], &[&vendor, &ms]);
    key(&mut h, "", &[], &[&sw]);
    let mut seen = Vec::new();
    let n = programs(&h, |p| {
        seen.push((
            std::string::String::from(p.key.as_str()),
            std::string::String::from(p.name.as_str()),
        ))
    });
    assert_eq!(n, 1);
    assert_eq!(seen, [("FoddiNotes".into(), "Foddi Notes".into())]);
    programs(&h, |p| {
        assert_eq!(split_command(p.uninstall.as_str()), ("C:\\P F\\u.exe", "/uninstall"));
    });
    assert_eq!(programs(b"nothing", |_| {}), 0);
}

#[test]
fn reads_link_targets() {
    // Header (76 bytes): size, CLSID, flags = HasLinkInfo | IsUnicode.
    let mut l = std::vec![0u8; 0x4c];
    l[0] = 0x4c;
    l[20..24].copy_from_slice(&(HAS_LINK_INFO | IS_UNICODE).to_le_bytes());
    // LinkInfo with a 0x1c header: the local base path in ANSI.
    let path = b"C:\\Program Files\\Foddi Notes\\fnotes.exe\0";
    let size = 0x1c + path.len() + 1;
    let mut info = std::vec![0u8; 0x1c];
    info[0..4].copy_from_slice(&(size as u32).to_le_bytes());
    info[4..8].copy_from_slice(&0x1cu32.to_le_bytes());
    info[8..12].copy_from_slice(&1u32.to_le_bytes());
    info[16..20].copy_from_slice(&0x1cu32.to_le_bytes());
    info[24..28].copy_from_slice(&((0x1c + path.len()) as u32).to_le_bytes());
    info.extend_from_slice(path);
    info.push(0);
    l.extend_from_slice(&info);
    let mut out = [0u8; 260];
    let n = link_target(&l, &mut out).unwrap();
    let target = core::str::from_utf8(&out[..n]).unwrap();
    assert_eq!(target, "C:\\Program Files\\Foddi Notes\\fnotes.exe");
    let mut p = [0u8; 260];
    let n = foddi_path(target, &mut p).unwrap();
    assert_eq!(&p[..n], b"/disk/Program Files/Foddi Notes/fnotes.exe");
    let n = foddi_path("Z:\\boot\\a.exe", &mut p).unwrap();
    assert_eq!(&p[..n], b"/boot/a.exe");
    assert!(foddi_path("relative", &mut p).is_none());
    assert!(link_target(b"junk", &mut out).is_none());
    assert_eq!(link_arguments(&l, &mut out), Some(0));
}

#[test]
fn reads_link_arguments() {
    // A Unicode link with a relative path, a working directory and
    // arguments, and no LinkInfo.
    let mut l = std::vec![0u8; 0x4c];
    l[0] = 0x4c;
    let flags = HAS_RELATIVE_PATH | HAS_WORKING_DIR | HAS_ARGUMENTS | IS_UNICODE;
    l[20..24].copy_from_slice(&flags.to_le_bytes());
    for s in ["..\\app\\a.exe", "C:\\app", "--flag C:\\x.html"] {
        let units: Vec<u16> = s.encode_utf16().collect();
        l.extend_from_slice(&(units.len() as u16).to_le_bytes());
        l.extend(units.iter().flat_map(|u| u.to_le_bytes()));
    }
    let mut out = [0u8; 64];
    let n = link_arguments(&l, &mut out).unwrap();
    assert_eq!(&out[..n], b"--flag C:\\x.html");
    let n = link_target(&l, &mut out).unwrap();
    assert_eq!(&out[..n], b"..\\app\\a.exe");
    // Cut short: no arguments can be read.
    assert!(link_arguments(&l[..l.len() - 4], &mut out).is_none());
    assert!(link_arguments(b"junk", &mut out).is_none());
}

#[test]
fn reads_relative_path() {
    let mut l = std::vec![0u8; 0x4c];
    l[0] = 0x4c;
    l[20..24].copy_from_slice(&(HAS_RELATIVE_PATH | IS_UNICODE | HAS_NAME).to_le_bytes());
    let name: Vec<u16> = "Notes".encode_utf16().collect();
    l.extend_from_slice(&(name.len() as u16).to_le_bytes());
    l.extend(name.iter().flat_map(|u| u.to_le_bytes()));
    let rel: Vec<u16> = ".\\fnotes.exe".encode_utf16().collect();
    l.extend_from_slice(&(rel.len() as u16).to_le_bytes());
    l.extend(rel.iter().flat_map(|u| u.to_le_bytes()));
    let mut out = [0u8; 64];
    let n = link_target(&l, &mut out).unwrap();
    assert_eq!(&out[..n], b".\\fnotes.exe");
}
