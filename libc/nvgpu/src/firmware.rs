//! The GSP firmware a card needs, where it comes from and how to check it
//! (ADR-0049).
//!
//! The firmware is NVIDIA's, under `LICENCE.nvidia` in linux-firmware: it
//! may be redistributed only unmodified, and it may not be reverse
//! engineered. FoddiOS never stores it in its repository: the driver
//! downloads the exact files listed here, pinned to one linux-firmware
//! commit, and refuses any file whose size or SHA-256 differs. The GSP's
//! RPC interface is tied to one firmware version, so the version here is
//! the one the driver speaks.

use crate::{Chip, Family};

/// The firmware version the driver speaks.
pub const VERSION: &str = "570.144";

/// The linux-firmware commit the files and hashes below were taken from.
pub const SOURCE_COMMIT: &str = "af1629cc577b2c04e16fffe5b930ae9a6a0b0a83";

/// The server the files are downloaded from, over HTTPS.
pub const HOST: &str = "gitlab.com";

/// The path of a file on [`HOST`]: `{RAW_PATH}{SOURCE_COMMIT}/{File::path}`.
pub const RAW_PATH: &str = "/kernel-firmware/linux-firmware/-/raw/";

/// The licence the files come with, at the same commit. The driver
/// downloads it (only when the user asks to see it), checks it against
/// this size and hash, and shows it; no firmware is downloaded before the
/// user accepts exactly this text.
pub const LICENCE: File = file(
    Role::Licence,
    "LICENSES/LICENCE.nvidia",
    6_212,
    "bc5225a57f49c5249dcf238e4ae6437811677a2a8a7f579c3d839e058653ee44",
);

/// What each file is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// The GSP-RM image: an ELF file whose `.fwimage` section runs on the
    /// GSP and whose `.fwsignature_*` sections sign it for each chip family.
    Gsp,
    /// The GSP's own boot loader.
    Bootloader,
    /// Run on the SEC2 engine to start the GSP, and to stop it.
    BooterLoad,
    BooterUnload,
    /// The licence text (`LICENCE.nvidia`).
    Licence,
}

impl Role {
    /// The role's name in a manifest ([`Manifest::parse`]).
    pub fn name(self) -> &'static str {
        match self {
            Role::Gsp => "gsp",
            Role::Bootloader => "bootloader",
            Role::BooterLoad => "booter_load",
            Role::BooterUnload => "booter_unload",
            Role::Licence => "licence",
        }
    }
}

/// One file to download.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct File {
    pub role: Role,
    /// Path in linux-firmware, such as `nvidia/ga102/gsp/...`.
    pub path: &'static str,
    pub size: u64,
    pub sha256: [u8; 32],
}

const fn hex32(s: &str) -> [u8; 32] {
    let b = s.as_bytes();
    let mut out = [0u8; 32];
    let mut i = 0;
    while i < 32 {
        out[i] = (nibble(b[2 * i]) << 4) | nibble(b[2 * i + 1]);
        i += 1;
    }
    out
}

const fn nibble(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        _ => panic!("not a lower-case hex digit"),
    }
}

const fn file(role: Role, path: &'static str, size: u64, sha256: &str) -> File {
    File { role, path, size, sha256: hex32(sha256) }
}

/// Turing TU102, TU104 and TU106 (linux-firmware links the last two to
/// `tu102`).
const TU10X: [File; 4] = [
    file(
        Role::Gsp,
        "nvidia/tu102/gsp/gsp-570.144.bin",
        28_542_040,
        "3052aee2872182a14d8d7c069e3a14fe4642405894b24692c4aca4101dfb1809",
    ),
    file(
        Role::Bootloader,
        "nvidia/tu102/gsp/bootloader-570.144.bin",
        4_196,
        "12e987b636c2f00fa40f42fd95097515c0817b158119c584049a37faf38f8f96",
    ),
    file(
        Role::BooterLoad,
        "nvidia/tu102/gsp/booter_load-570.144.bin",
        59_272,
        "7bb181f544a942299bbf4642da6d9bb58bfed8459725094e2ace56647cd3ec8c",
    ),
    file(
        Role::BooterUnload,
        "nvidia/tu102/gsp/booter_unload-570.144.bin",
        39_304,
        "5c7f1aa37d045cc20bb81584a830e8dfa4483f1cd63943de83a58c4be19a1782",
    ),
];

/// Ampere GA102, GA103, GA104, GA106 and GA107 (linked to `ga102`).
const GA10X: [File; 4] = [
    file(
        Role::Gsp,
        "nvidia/ga102/gsp/gsp-570.144.bin",
        63_571_696,
        "a8c3ebeed280323aedb51c061f321e73379cce7a9ae643a33dd03915df027f7f",
    ),
    file(
        Role::Bootloader,
        "nvidia/ga102/gsp/bootloader-570.144.bin",
        24_684,
        "82428f532240727e95bb3083fbaaba9b2cc7b937314323f2d546ce7245f27fad",
    ),
    file(
        Role::BooterLoad,
        "nvidia/ga102/gsp/booter_load-570.144.bin",
        61_304,
        "4497e3eff7e95c774b8a569d17b27c08c9650158d10b229d2be81cdcad9a085b",
    ),
    file(
        Role::BooterUnload,
        "nvidia/ga102/gsp/booter_unload-570.144.bin",
        41_080,
        "8e63db5b78d7d3e349f20a2d11099c3d7109081393cb09ffc0a28133324ae009",
    ),
];

/// The files for `chip`, with the signature section its GSP image is
/// checked with. `None` for chips not supported yet (TU116/TU117, GA100,
/// Ada and later need other files or steps).
pub fn for_chip(chip: &Chip) -> Option<(&'static [File; 4], &'static str)> {
    match (chip.family, chip.implementation) {
        (Family::Turing, 2 | 4 | 6) => Some((&TU10X, ".fwsignature_tu10x")),
        (Family::Ampere, 2 | 3 | 4 | 6 | 7) => Some((&GA10X, ".fwsignature_ga10x")),
        _ => None,
    }
}

/// A set of files to download: the licence and a chip's four firmware
/// files, in [`Role`] order (GSP image, boot loader, booter load and
/// unload).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Manifest {
    pub licence: File,
    pub files: [File; 4],
}

impl Manifest {
    /// The real files for `chip` ([`for_chip`]).
    pub fn for_chip(chip: &Chip) -> Option<Manifest> {
        for_chip(chip).map(|(files, _)| Manifest { licence: LICENCE, files: *files })
    }

    /// Reads a manifest written as one `role path size sha256` line per
    /// file, licence first, then the firmware files in [`Role`] order (the
    /// boot tests' stand-in files, made at build time by
    /// `tools/nvgen/mktestfw.py`). `None` for anything else.
    pub fn parse(text: &'static str) -> Option<Manifest> {
        let mut lines = text.lines().filter(|l| !l.trim().is_empty());
        let mut next = |role: Role| -> Option<File> {
            let mut words = lines.next()?.split_whitespace();
            if words.next()? != role.name() {
                return None;
            }
            let path = words.next()?;
            let size = words.next()?.parse().ok()?;
            let sha256 = parse_hex32(words.next()?)?;
            words.next().is_none().then_some(File { role, path, size, sha256 })
        };
        let licence = next(Role::Licence)?;
        let files = [
            next(Role::Gsp)?,
            next(Role::Bootloader)?,
            next(Role::BooterLoad)?,
            next(Role::BooterUnload)?,
        ];
        lines.next().is_none().then_some(Manifest { licence, files })
    }

    /// The bytes all five files take.
    pub fn total(&self) -> u64 {
        self.licence.size + self.files.iter().map(|f| f.size).sum::<u64>()
    }
}

fn parse_hex32(s: &str) -> Option<[u8; 32]> {
    let b = s.as_bytes();
    if b.len() != 64 {
        return None;
    }
    let digit = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        _ => None,
    };
    let mut out = [0u8; 32];
    for (i, o) in out.iter_mut().enumerate() {
        *o = digit(b[2 * i])? << 4 | digit(b[2 * i + 1])?;
    }
    Some(out)
}

/// Where a section is inside an ELF file: byte offset and size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Section {
    pub offset: u64,
    pub size: u64,
}

/// Finds section `name` in a 64-bit little-endian ELF file (the format of
/// the GSP image), from its section header table and section name table
/// (System V ABI, "Sections"). Returns `None` for anything malformed.
pub fn elf_section(elf: &[u8], name: &str) -> Option<Section> {
    let u16_at = |at: usize| Some(u16::from_le_bytes(elf.get(at..at + 2)?.try_into().ok()?));
    let u32_at = |at: usize| Some(u32::from_le_bytes(elf.get(at..at + 4)?.try_into().ok()?));
    let u64_at = |at: usize| Some(u64::from_le_bytes(elf.get(at..at + 8)?.try_into().ok()?));
    // Magic, 64-bit class, little-endian.
    if elf.get(0..6)? != b"\x7fELF\x02\x01" {
        return None;
    }
    let shoff = usize::try_from(u64_at(0x28)?).ok()?;
    let shentsize = u16_at(0x3a)? as usize;
    let shnum = u16_at(0x3c)? as usize;
    let shstrndx = u16_at(0x3e)? as usize;
    if shentsize < 0x40 || shstrndx >= shnum {
        return None;
    }
    let header = |i: usize| shoff.checked_add(i.checked_mul(shentsize)?);
    let strtab = header(shstrndx)?;
    let names_at = usize::try_from(u64_at(strtab + 0x18)?).ok()?;
    let names_size = usize::try_from(u64_at(strtab + 0x20)?).ok()?;
    let names = elf.get(names_at..names_at.checked_add(names_size)?)?;
    for i in 0..shnum {
        let h = header(i)?;
        let at = u32_at(h)? as usize;
        let rest = names.get(at..)?;
        let end = rest.iter().position(|&b| b == 0)?;
        if &rest[..end] == name.as_bytes() {
            let offset = u64_at(h + 0x18)?;
            let size = u64_at(h + 0x20)?;
            let end = offset.checked_add(size)?;
            if end > elf.len() as u64 {
                return None;
            }
            return Some(Section { offset, size });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;

    /// A small ELF64 file with sections .fwimage, .fwsignature_ga10x and
    /// the name table, laid out by hand.
    fn sample() -> Vec<u8> {
        let names = b"\0.fwimage\0.fwsignature_ga10x\0.shstrtab\0";
        let image = [0xaa; 48];
        let signature = [0x55; 16];
        let mut elf = std::vec![0u8; 0x40];
        elf[..6].copy_from_slice(b"\x7fELF\x02\x01");
        let image_at = elf.len();
        elf.extend_from_slice(&image);
        let sig_at = elf.len();
        elf.extend_from_slice(&signature);
        let names_at = elf.len();
        elf.extend_from_slice(names);
        while !elf.len().is_multiple_of(8) {
            elf.push(0);
        }
        let shoff = elf.len();
        let mut section = |name: u32, at: usize, size: usize| {
            let mut h = [0u8; 0x40];
            h[0..4].copy_from_slice(&name.to_le_bytes());
            h[0x18..0x20].copy_from_slice(&(at as u64).to_le_bytes());
            h[0x20..0x28].copy_from_slice(&(size as u64).to_le_bytes());
            elf.extend_from_slice(&h);
        };
        section(0, 0, 0);
        section(1, image_at, image.len());
        section(10, sig_at, signature.len());
        section(29, names_at, names.len());
        elf[0x28..0x30].copy_from_slice(&(shoff as u64).to_le_bytes());
        elf[0x3a..0x3c].copy_from_slice(&0x40u16.to_le_bytes());
        elf[0x3c..0x3e].copy_from_slice(&4u16.to_le_bytes());
        elf[0x3e..0x40].copy_from_slice(&3u16.to_le_bytes());
        elf
    }

    #[test]
    fn finds_sections() {
        let elf = sample();
        let image = elf_section(&elf, ".fwimage").unwrap();
        assert_eq!((image.offset, image.size), (0x40, 48));
        let sig = elf_section(&elf, ".fwsignature_ga10x").unwrap();
        assert_eq!(sig.size, 16);
        assert_eq!(elf[sig.offset as usize], 0x55);
        assert_eq!(elf_section(&elf, ".fwsignature_tu10x"), None);
    }

    #[test]
    fn refuses_bad_files() {
        let mut elf = sample();
        assert_eq!(elf_section(&elf[..0x30], ".fwimage"), None);
        elf[4] = 1; // 32-bit class
        assert_eq!(elf_section(&elf, ".fwimage"), None);
        let mut elf = sample();
        // A section that ends past the file.
        let shoff = u64::from_le_bytes(elf[0x28..0x30].try_into().unwrap()) as usize;
        elf[shoff + 0x40 + 0x20..shoff + 0x40 + 0x28].copy_from_slice(&u64::MAX.to_le_bytes());
        assert_eq!(elf_section(&elf, ".fwimage"), None);
    }

    #[test]
    fn files_for_chips() {
        let ga104 = Chip::decode(0, 0x17 << 24 | 4 << 20).unwrap();
        let (files, signature) = for_chip(&ga104).unwrap();
        assert_eq!(signature, ".fwsignature_ga10x");
        assert_eq!(files[0].role, Role::Gsp);
        assert!(
            files
                .iter()
                .all(|f| f.path.starts_with("nvidia/ga102/gsp/") && f.path.contains(VERSION))
        );
        assert_eq!(files[0].sha256[..2], [0xa8, 0xc3]);
        let tu104 = Chip::decode(0, 0x16 << 24 | 4 << 20).unwrap();
        assert_eq!(for_chip(&tu104).unwrap().1, ".fwsignature_tu10x");
        let ad102 = Chip::decode(0, 0x19 << 24 | 2 << 20).unwrap();
        assert!(for_chip(&ad102).is_none());
    }

    #[test]
    fn manifests() {
        let ga104 = Chip::decode(0, 0x17 << 24 | 4 << 20).unwrap();
        let m = Manifest::for_chip(&ga104).unwrap();
        assert_eq!(m.licence, LICENCE);
        assert_eq!(m.total(), 6_212 + 63_571_696 + 24_684 + 61_304 + 41_080);
        let text = "licence LICENSES/LICENCE.nvidia 12 \
                    0000000000000000000000000000000000000000000000000000000000000001\n\
                    gsp nvidia/ga102/gsp/gsp.bin 300 \
                    ff00000000000000000000000000000000000000000000000000000000000000\n\
                    bootloader b 1 0000000000000000000000000000000000000000000000000000000000000000\n\
                    booter_load c 2 0000000000000000000000000000000000000000000000000000000000000000\n\
                    booter_unload d 3 0000000000000000000000000000000000000000000000000000000000000000\n";
        let m = Manifest::parse(text).unwrap();
        assert_eq!(m.licence.size, 12);
        assert_eq!(m.licence.sha256[31], 1);
        assert_eq!(m.files[0].role, Role::Gsp);
        assert_eq!(m.files[0].path, "nvidia/ga102/gsp/gsp.bin");
        assert_eq!(m.files[0].sha256[0], 0xff);
        assert_eq!(m.files[3].size, 3);
        assert_eq!(m.total(), 318);
        // Wrong order, a missing file, a bad hash, an extra line.
        assert!(Manifest::parse(&text[text.find("gsp ").unwrap()..]).is_none());
        assert!(Manifest::parse(&text[..text.rfind("booter_unload").unwrap()]).is_none());
        let leaked: &'static str =
            std::string::String::from(text).replacen("ff00", "fg00", 1).leak();
        assert!(Manifest::parse(leaked).is_none());
        let leaked: &'static str = std::format!("{text}extra x 1 00\n").leak();
        assert!(Manifest::parse(leaked).is_none());
    }

    /// Checks the parser on a real GSP image, when one is given:
    /// `FODDIOS_GSP_IMAGE=gsp-570.144.bin cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn real_gsp_image() {
        let path = std::env::var("FODDIOS_GSP_IMAGE").expect("FODDIOS_GSP_IMAGE");
        let elf = std::fs::read(path).unwrap();
        let image = elf_section(&elf, ".fwimage").unwrap();
        assert_eq!(image.offset, 0x40);
        assert!(image.size > 16 << 20);
        let sig = elf_section(&elf, ".fwsignature_ga10x").unwrap();
        assert_eq!(sig.size, 0x1000);
    }
}
