//! Host tests: CRC vectors, a round trip, and tables checked against
//! `sgdisk` (gdisk) in both directions.

extern crate std;

use super::*;
use std::process::Command;
use std::vec::Vec;
use std::{format, fs, vec};

#[test]
fn crc32_vectors() {
    assert_eq!(crc32(b""), 0);
    assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    assert_eq!(crc32_update(crc32(b"1234"), b"56789"), 0xcbf4_3926);
}

#[test]
fn guid_text_order() {
    // C12A7328-F81F-11D2-BA4B-00A0C93EC93B as stored on disk.
    assert_eq!(
        Guid::EFI_SYSTEM.0,
        [
            0x28, 0x73, 0x2a, 0xc1, 0x1f, 0xf8, 0xd2, 0x11, 0xba, 0x4b, 0x00, 0xa0, 0xc9, 0x3e,
            0xc9, 0x3b
        ]
    );
    let g = Guid::random([0xff; 16]);
    assert_eq!(g.0[7] >> 4, 4);
    assert_eq!(g.0[8] >> 6, 2);
}

const DISK: u64 = 64 * 2048; // 64 MiB

fn layout() -> Gpt {
    let mut gpt = Gpt::new(DISK, Guid::random([7; 16])).unwrap();
    gpt.add_in_free(Guid::BIOS_BOOT, Guid::random([1; 16]), "BIOS boot", 2048, 2048).unwrap();
    gpt.add_in_free(Guid::EFI_SYSTEM, Guid::random([2; 16]), "FoddiOS boot", 16 * 2048, 2048)
        .unwrap();
    gpt.add_in_free(Guid::BASIC_DATA, Guid::random([3; 16]), "FoddiOS data", 0, 2048).unwrap();
    gpt
}

/// Writes the table into a disk image the way an installer does.
fn image(gpt: &Gpt) -> Vec<u8> {
    let mut disk = vec![0u8; DISK as usize * SECTOR];
    let mut mbr = [0u8; SECTOR];
    mbr[..4].copy_from_slice(b"BOOT");
    gpt.protective_mbr(&mut mbr);
    disk[..SECTOR].copy_from_slice(&mbr);
    let mut array = [0u8; MAX_ENTRIES * ENTRY_SIZE];
    gpt.entries_bytes(&mut array);
    let at = |lba: u64| lba as usize * SECTOR;
    disk[at(1)..at(2)].copy_from_slice(&gpt.header(false));
    disk[at(2)..at(2) + array.len()].copy_from_slice(&array);
    let b = gpt.backup_entries_lba();
    disk[at(b)..at(b) + array.len()].copy_from_slice(&array);
    disk[at(gpt.backup_header_lba())..].copy_from_slice(&gpt.header(true));
    disk
}

#[test]
fn layout_and_round_trip() {
    let gpt = layout();
    let used: Vec<_> = gpt.used().map(|(_, e)| (e.first_lba, e.last_lba)).collect();
    assert_eq!(used, [(2048, 4095), (4096, 4096 + 16 * 2048 - 1), (4096 + 16 * 2048, DISK - 34)]);
    let disk = image(&gpt);
    assert_eq!(&disk[..4], b"BOOT");
    assert!(is_protective_mbr(&disk[..SECTOR]));
    let info = parse_header(&disk[SECTOR..2 * SECTOR]).unwrap();
    let back = Gpt::parse(DISK, &disk[SECTOR..2 * SECTOR], &disk[2 * SECTOR..]).unwrap();
    assert_eq!(info.entries_lba, 2);
    assert_eq!(back.entries, gpt.entries);
    assert!(back.find_name("FoddiOS data").is_some_and(|e| e.kind == Guid::BASIC_DATA));
    assert_eq!(back.find_kind(Guid::EFI_SYSTEM).unwrap().first_lba, 4096);
    // Backup header points back at the primary.
    let last = (DISK - 1) as usize * SECTOR;
    let binfo = parse_header(&disk[last..]).unwrap();
    assert_eq!(binfo.entries_lba, gpt.backup_entries_lba());
    // A flipped bit is caught.
    let mut bad = disk.clone();
    bad[2 * SECTOR + 3] ^= 1;
    assert_eq!(
        Gpt::parse(DISK, &bad[SECTOR..2 * SECTOR], &bad[2 * SECTOR..]).unwrap_err(),
        Error::BadCrc
    );
}

#[test]
fn overlaps_and_free_space() {
    let mut gpt = layout();
    assert_eq!(
        gpt.add(Entry::new(Guid::BASIC_DATA, Guid::ZERO, 3000, 5000, "x")).unwrap_err(),
        Error::Overlap
    );
    assert_eq!(
        gpt.add_in_free(Guid::BASIC_DATA, Guid::ZERO, "x", 1, 2048).unwrap_err(),
        Error::NoSpace
    );
    gpt.remove(1).unwrap();
    assert_eq!(gpt.remove(1).unwrap_err(), Error::NotFound);
    let i = gpt.add_in_free(Guid::BASIC_DATA, Guid::ZERO, "small", 2048, 2048).unwrap();
    assert_eq!(gpt.entries[i].first_lba, 4096);
    let j = gpt.add_in_free(Guid::BASIC_DATA, Guid::ZERO, "rest", 0, 2048).unwrap();
    assert_eq!((gpt.entries[j].first_lba, gpt.entries[j].last_lba), (6144, 4096 + 16 * 2048 - 1));
}

fn have_sgdisk() -> bool {
    Command::new("sgdisk").arg("--version").output().is_ok()
}

#[test]
fn sgdisk_reads_our_table() {
    if !have_sgdisk() {
        std::eprintln!("sgdisk not installed; skipped");
        return;
    }
    let path = std::env::temp_dir().join(format!("foddi-part-{}.img", std::process::id()));
    fs::write(&path, image(&layout())).unwrap();
    let out = Command::new("sgdisk").arg("-v").arg(&path).output().unwrap();
    let text = std::string::String::from_utf8_lossy(&out.stdout).into_owned();
    let print = Command::new("sgdisk").arg("-p").arg(&path).output().unwrap();
    let listing = std::string::String::from_utf8_lossy(&print.stdout).into_owned();
    fs::remove_file(&path).ok();
    assert!(text.contains("No problems found"), "{text}");
    assert!(listing.contains("FoddiOS boot") && listing.contains("EF00"), "{listing}");
    assert!(listing.contains("EF02") && listing.contains("FoddiOS data"), "{listing}");
}

#[test]
fn we_read_sgdisk_table() {
    if !have_sgdisk() {
        std::eprintln!("sgdisk not installed; skipped");
        return;
    }
    let path = std::env::temp_dir().join(format!("foddi-part-sg-{}.img", std::process::id()));
    fs::write(&path, vec![0u8; DISK as usize * SECTOR]).unwrap();
    let ok = Command::new("sgdisk")
        .args([
            "-o",
            "-n",
            "1:2048:+1M",
            "-t",
            "1:EF00",
            "-c",
            "1:EFI",
            "-n",
            "2:0:0",
            "-t",
            "2:0700",
        ])
        .arg(&path)
        .output()
        .unwrap();
    assert!(ok.status.success());
    let disk = fs::read(&path).unwrap();
    fs::remove_file(&path).ok();
    let gpt = Gpt::parse(DISK, &disk[SECTOR..2 * SECTOR], &disk[2 * SECTOR..]).unwrap();
    let e = gpt.find_name("EFI").unwrap();
    assert_eq!((e.kind, e.first_lba, e.last_lba), (Guid::EFI_SYSTEM, 2048, 4095));
    assert_eq!(gpt.used().count(), 2);
    assert_eq!(gpt.used().nth(1).unwrap().1.kind, Guid::BASIC_DATA);
}

#[test]
fn guid_text() {
    let text = Guid::EFI_SYSTEM.text();
    assert_eq!(&text, b"c12a7328-f81f-11d2-ba4b-00a0c93ec93b");
}
