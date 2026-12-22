//! Tests on volumes made by `tools/mkntfs.py`, on known answers, and (by
//! hand) on volumes made by other software: `tools/ntfs-reference.sh`.

use crate::*;
use std::collections::BTreeMap;
use std::path::Path;

struct Image(Vec<u8>);

impl Device for Image {
    fn read(&mut self, offset: u64, out: &mut [u8]) -> Result<(), Error> {
        assert!(offset.is_multiple_of(512) && out.len().is_multiple_of(512));
        let at = offset as usize;
        out.copy_from_slice(self.0.get(at..at + out.len()).ok_or(Error::Io)?);
        Ok(())
    }
}

type Tree = BTreeMap<String, Option<Result<Vec<u8>, Error>>>;

fn read_all<D: Device>(v: &mut Volume<D>, f: &mut File, step: usize) -> Result<Vec<u8>, Error> {
    let mut all = Vec::new();
    let mut buf = vec![0xaa; step];
    loop {
        let n = v.read(f, all.len() as u64, &mut buf)?;
        if n == 0 {
            return Ok(all);
        }
        all.extend_from_slice(&buf[..n]);
    }
}

/// Everything below `path`: `None` for directories, else the contents.
fn walk<D: Device>(v: &mut Volume<D>, path: &str, step: usize, out: &mut Tree) {
    let mut dir = v.open(path).unwrap_or_else(|e| panic!("{path}: {e:?}"));
    let mut cursor = Cursor::default();
    while let Some((e, next)) = v.next_entry(&mut dir, cursor).unwrap() {
        cursor = next;
        let full = if path.is_empty() { e.name.clone() } else { format!("{path}/{}", e.name) };
        let new = if e.is_dir {
            None
        } else {
            Some(v.open(&full).and_then(|mut f| {
                assert_eq!(f.size, e.size, "{full}");
                read_all(v, &mut f, step)
            }))
        };
        assert!(out.insert(full.clone(), new).is_none(), "{full} listed twice");
        if e.is_dir {
            walk(v, &full, step, out);
        }
    }
}

/// The volume in `NTFS_IMAGE` holds exactly what the directory `NTFS_TREE`
/// does. Run by `tools/ntfs-reference.sh`.
#[test]
#[ignore = "needs a volume made by other software"]
fn reference() {
    let image = std::fs::read(std::env::var("NTFS_IMAGE").unwrap()).unwrap();
    let root = std::env::var("NTFS_TREE").unwrap();
    let size = image.len() as u64;
    let mut v = Volume::mount(Image(image), size).unwrap();
    let space = v.space().unwrap();
    println!("label {:?}, dirty {}, space {space:?}", v.label(), v.is_dirty());
    let mut found = Tree::new();
    walk(&mut v, "", 65536, &mut found);
    fn expect(at: &Path, name: &str, out: &mut Tree) {
        for e in std::fs::read_dir(at).unwrap() {
            let e = e.unwrap();
            let own = e.file_name().into_string().unwrap();
            let full = if name.is_empty() { own } else { format!("{name}/{own}") };
            if e.file_type().unwrap().is_dir() {
                out.insert(full.clone(), None);
                expect(&e.path(), &full, out);
            } else {
                out.insert(full, Some(Ok(std::fs::read(e.path()).unwrap())));
            }
        }
    }
    let mut wanted = Tree::new();
    expect(Path::new(&root), "", &mut wanted);
    for (name, data) in &wanted {
        let got = found.get(name).unwrap_or_else(|| panic!("{name}: not found"));
        if let (Some(Ok(a)), Some(Ok(b))) = (got, data) {
            let same = a.iter().zip(b).take_while(|(a, b)| a == b).count();
            assert!(a == b, "{name}: {} and {} bytes, same up to {same}", a.len(), b.len());
        } else {
            assert_eq!(got, data, "{name}");
        }
        v.open(&name.to_ascii_lowercase())
            .unwrap_or_else(|e| panic!("{name} in lower case: {e:?}"));
    }
    assert_eq!(found.len(), wanted.len());
    println!("{} files and directories are the same", found.len());
}

fn mkntfs(what: &str, out: &Path) {
    let tool = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tools/mkntfs.py");
    let done = std::process::Command::new("python3").arg(tool).arg(what).arg(out).status();
    assert!(done.unwrap().success());
}

/// Our test volume, made once.
fn image() -> &'static [u8] {
    static IMAGE: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    IMAGE.get_or_init(|| {
        let path = std::env::temp_dir().join(format!("foddi-ntfs-{}.img", std::process::id()));
        mkntfs("volume", &path);
        let image = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        image
    })
}

/// The test volume with some bytes changed.
struct Changed {
    image: &'static [u8],
    changes: Vec<(usize, u8)>,
}

impl Device for Changed {
    fn read(&mut self, offset: u64, out: &mut [u8]) -> Result<(), Error> {
        let at = offset as usize;
        out.copy_from_slice(self.image.get(at..at + out.len()).ok_or(Error::Io)?);
        for &(i, b) in &self.changes {
            if (at..at + out.len()).contains(&i) {
                out[i - at] = b;
            }
        }
        Ok(())
    }
}

fn mount(changes: Vec<(usize, u8)>) -> Result<Volume<Changed>, Error> {
    Volume::mount(Changed { image: image(), changes }, image().len() as u64)
}

fn contents(v: &mut Volume<Changed>, path: &str) -> Result<Vec<u8>, Error> {
    let mut f = v.open(path)?;
    read_all(v, &mut f, 4000)
}

const REFUSED: [(&str, Error); 3] = [
    ("segreto.txt", Error::Encrypted),
    ("collegamento", Error::Unsupported),
    ("altrove.dll", Error::Unsupported),
];

#[test]
fn every_file_has_its_bytes() {
    let dir = std::env::temp_dir().join(format!("foddi-ntfs-tree-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    mkntfs("tree", &dir);
    let mut wanted = Tree::new();
    fn expect(at: &Path, name: &str, out: &mut Tree) {
        for e in std::fs::read_dir(at).unwrap().map(Result::unwrap) {
            let full = format!("{name}{}", e.file_name().to_str().unwrap());
            if e.path().is_dir() {
                out.insert(full.clone(), None);
                expect(&e.path(), &format!("{full}/"), out);
            } else {
                out.insert(full, Some(Ok(std::fs::read(e.path()).unwrap())));
            }
        }
    }
    expect(&dir, "", &mut wanted);
    std::fs::remove_dir_all(&dir).unwrap();
    for (name, error) in REFUSED {
        wanted.insert(name.into(), Some(Err(error)));
    }
    assert!(wanted.len() > 1200);
    for step in [1000, 4096, 65536, 100_001] {
        let mut found = Tree::new();
        walk(&mut mount(vec![]).unwrap(), "", step, &mut found);
        assert_eq!(found.keys().collect::<Vec<_>>(), wanted.keys().collect::<Vec<_>>());
        assert!(found == wanted, "contents differ, reading {step} bytes at a time");
    }
}

#[test]
fn volume_facts() {
    let mut v = mount(vec![]).unwrap();
    assert_eq!(v.label(), "Disco Windows");
    assert!(!v.is_dirty());
    let (total, free) = v.space().unwrap();
    assert_eq!(total, 16 << 20);
    assert!(free > 10 << 20 && free < 14 << 20, "{free}");
    let boot = Boot::parse(&image()[..512]).unwrap();
    let at = boot.record_at(3) as usize;
    let label = label_of(&boot, image()[at..at + boot.record].to_vec());
    assert_eq!(label.as_deref(), Some("Disco Windows"));
    let f = v.open("leggimi.txt").unwrap();
    // 2026-12-21 10:30:00 UTC.
    assert_eq!((f.modified, f.size, f.is_dir), (1_797_849_000_000, 28, false));
}

#[test]
fn names() {
    let mut v = mount(vec![]).unwrap();
    let hello = b"Scritto su un disco Windows\n";
    for path in ["leggimi.txt", "/LEGGIMI.TXT", "leggim~1.txt", "./leggimi.txt"] {
        assert_eq!(contents(&mut v, path).unwrap(), hello, "{path}");
    }
    assert!(contents(&mut v, "documenti/CITTÀ GIÀ VISTA 日本.TXT").is_ok());
    let missing = ["manca", "Documenti/manca", "Molti/File numero 9999", "~#zz", "Molti/~#1"];
    for path in missing {
        assert_eq!(v.open(path).err(), Some(Error::NotFound), "{path}");
    }
    // The filesystem's own files are not for users.
    for path in ["$MFT", "$Volume", "$Extend"] {
        assert_eq!(v.open(path).err(), Some(Error::NotFound), "{path}");
    }
    assert_eq!(v.open("leggimi.txt/x").err(), Some(Error::NotDirectory));
    let mut root = v.open("").unwrap();
    assert!(root.is_dir);
    assert_eq!(v.read(&mut root, 0, &mut [0; 8]), Err(Error::IsDirectory));
}

#[test]
fn names_that_are_not_text_get_a_stand_in() {
    use crate::index::shown_name;
    assert_eq!(shown_name(&[0x61, 0x62], 7), "ab");
    assert_eq!(shown_name(&[0x61, 0xd800, 0x62], 0x2_0000_0000_00ff), "a_b~#ff");
    let long = shown_name(&[0x65e5; 200], 0x1234);
    assert!(long.len() <= 255 && long.starts_with("日") && long.ends_with("~#1234"));

    // An unpaired half of a character in place of the first letter.
    let units: Vec<u8> = "leggimi.txt".encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut changes = Vec::new();
    for at in 0..image().len() - units.len() {
        if image()[at] == units[0] && image()[at..].starts_with(&units) {
            changes.extend([(at, 0x00), (at + 1, 0xdc)]);
        }
    }
    assert!(!changes.is_empty());
    let mut v = mount(changes).unwrap();
    let mut root = v.open("").unwrap();
    let mut cursor = Cursor::default();
    let mut found = None;
    while let Some((e, next)) = v.next_entry(&mut root, cursor).unwrap() {
        cursor = next;
        if e.name.starts_with("_eggimi.txt~#") {
            found = Some(e.name);
        }
    }
    assert!(contents(&mut v, &found.unwrap()).unwrap().starts_with(b"Scritto"));
}

#[test]
fn a_damaged_first_record_has_a_copy() {
    let boot = Boot::parse(&image()[..512]).unwrap();
    let mut v = mount(vec![(boot.record_at(0) as usize, b'X')]).unwrap();
    assert!(contents(&mut v, "leggimi.txt").is_ok());
}

#[test]
fn torn_and_foreign_volumes_are_refused() {
    let boot = Boot::parse(&image()[..512]).unwrap();
    // A record written only in part: its last sector is of another time.
    let end = boot.record_at(5) as usize + boot.record - 2;
    let mut v = mount(vec![(end, image()[end] ^ 1)]).unwrap();
    assert_eq!(v.open("").err(), Some(Error::Corrupt));
    // exFAT and BitLocker have their own names in the same place.
    for name in [b"EXFAT   ", b"-FVE-FS-"] {
        let changes = name.iter().enumerate().map(|(i, &b)| (3 + i, b)).collect();
        assert_eq!(mount(changes).err(), Some(Error::NotNtfs));
    }
    // A volume cut short.
    let cut = Volume::mount(Image(image()[..8 << 20].to_vec()), 8 << 20);
    assert_eq!(cut.err(), Some(Error::Corrupt));
}

/// Whatever the bytes of the structures are, the reader comes back with
/// data or an error: no panic, no endless loop.
#[test]
fn damage_never_panics() {
    let boot = Boot::parse(&image()[..512]).unwrap();
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut random = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed as usize
    };
    // Blocks of the directories' trees, and the compressed data.
    let index: Vec<usize> =
        (0..image().len()).step_by(4096).filter(|&at| image()[at..].starts_with(b"INDX")).collect();
    let (mut mounted, mut errors) = (0, 0);
    for round in 0..3000 {
        let area = match round % 4 {
            0 => 0x0b + random() % 0x40,
            1 => index[random() % index.len()] + random() % 600,
            // The records of the volume's own files, then all others.
            2 => boot.record_at(random() as u64 % 12) as usize + random() % 400,
            _ => boot.record_at(24 + random() as u64 % 8) as usize + random() % 400,
        };
        let changes = (0..1 + random() % 3).map(|i| (area + i * 3, random() as u8)).collect();
        let Ok(mut v) = mount(changes) else { continue };
        mounted += 1;
        let _ = v.space();
        for dir in ["", "Documenti", "Molti"] {
            let Ok(mut d) = v.open(dir) else {
                errors += 1;
                continue;
            };
            let mut cursor = Cursor::default();
            let mut seen = 0;
            while let Ok(Some((e, next))) = v.next_entry(&mut d, cursor) {
                assert!(next > cursor);
                cursor = next;
                seen += 1;
                assert!(seen < 100_000);
                if seen > 12 {
                    continue;
                }
                let path = format!("{dir}/{}", e.name);
                let Ok(mut f) = v.open(&path) else {
                    errors += 1;
                    continue;
                };
                for at in [0, 70_000, f.size.saturating_sub(100)] {
                    errors += v.read(&mut f, at, &mut [0; 5000]).is_err() as u32;
                }
            }
        }
    }
    assert!(mounted > 1000 && errors > 100, "{mounted} {errors}");
}

#[test]
fn lznt1_known_answer() {
    // [MS-XCA] 3.3: the example of the specification.
    let packed = [
        0x38, 0xb0, 0x88, 0x46, 0x23, 0x20, 0x00, 0x20, 0x47, 0x20, 0x41, 0x00, 0x10, 0xa2, 0x47,
        0x01, 0xa0, 0x45, 0x20, 0x44, 0x00, 0x08, 0x45, 0x01, 0x50, 0x79, 0x00, 0xc0, 0x45, 0x20,
        0x05, 0x24, 0x13, 0x88, 0x05, 0xb4, 0x02, 0x4a, 0x44, 0xef, 0x03, 0x58, 0x02, 0x8c, 0x09,
        0x16, 0x01, 0x48, 0x45, 0x00, 0xbe, 0x00, 0x9e, 0x00, 0x04, 0x01, 0x18, 0x90, 0x00,
    ];
    let text = b"F# F# G A A G F# E D D E F# F# E E F# F# G A A G F# E D D E F# E D D E E F# D E \
F# G F# D E F# G F# E D E A F# F# G A A G F# E D D E F# E D D\0";
    let mut out = [0xff; 200];
    lznt1::decompress(&packed, &mut out).unwrap();
    assert_eq!(&out[..text.len()], text);
    assert!(out[text.len()..].iter().all(|&b| b == 0));
    // A distance from before the start.
    assert_eq!(lznt1::decompress(&[3, 0xb0, 1, 0, 0, 0], &mut out), Err(Error::Corrupt));
    assert_eq!(lznt1::decompress(&packed[..40], &mut out), Err(Error::Corrupt));
}

#[test]
fn mapping_pairs() {
    use crate::runs::{Run, decode, find};
    let run = |vcn, len, lcn| Run { vcn, len, lcn };
    // 0x18 clusters at 0x5634, a hole of 2, 3 clusters 0x34 before.
    let pairs = [0x21, 0x18, 0x34, 0x56, 0x01, 0x02, 0x11, 0x03, 0xcc, 0];
    let mut runs = Vec::new();
    decode(&pairs, 0, 29, 1 << 20, &mut runs).unwrap();
    assert_eq!(runs, [run(0, 24, Some(0x5634)), run(24, 2, None), run(26, 3, Some(0x5600))]);
    assert_eq!(find(&runs, 25), Some(&runs[1]));
    assert_eq!(find(&runs, 29), None);
    // Too few or too many clusters, past the volume, no end, before 0.
    assert!(decode(&pairs, 0, 30, 1 << 20, &mut Vec::new()).is_err());
    assert!(decode(&pairs, 0, 28, 1 << 20, &mut Vec::new()).is_err());
    assert!(decode(&pairs, 0, 29, 0x5640, &mut Vec::new()).is_err());
    assert!(decode(&pairs[..9], 0, 29, 1 << 20, &mut Vec::new()).is_err());
    assert!(decode(&[0x11, 1, 0xff, 0], 0, 1, 1 << 20, &mut Vec::new()).is_err());
}
