//! Host tests: a formatted image must pass `fsck.fat` and take files with
//! mtools (both checked when installed).

extern crate std;

use super::*;
use std::process::Command;
use std::vec::Vec;
use std::{format, fs, vec};

struct Image(Vec<u8>);

impl Sectors for Image {
    type Error = ();
    fn write(&mut self, lba: u64, data: &[u8]) -> Result<(), ()> {
        let at = lba as usize * SECTOR;
        self.0.get_mut(at..at + data.len()).ok_or(())?.copy_from_slice(data);
        Ok(())
    }
}

#[test]
fn layouts() {
    assert!(layout(MIN_SECTORS - 1, 0).is_none());
    let l = layout(512 * 2048, 0).unwrap(); // 512 MiB
    assert_eq!(l.cluster_sectors, 8);
    assert!(l.clusters >= 65_525);
    assert!(l.fat_sectors as u64 * 128 >= l.clusters as u64 + 2);
    let big = layout(1 << 31, 0).unwrap(); // 1 TiB
    assert_eq!(big.cluster_sectors, 64);
    assert!(layout(512 * 2048, 3).is_none());
}

fn check(sectors: u64, cluster_sectors: u8) {
    let mut img = Image(vec![0xa5; sectors as usize * SECTOR]);
    let o =
        Options { sectors, hidden: 0, label: b"FoddiData", serial: 0x1234_5678, cluster_sectors };
    let l = format(&mut img, &o).unwrap();
    assert_eq!(&img.0[82..90], b"FAT32   ");
    assert_eq!(&img.0[6 * SECTOR..6 * SECTOR + 90], &img.0[..90]);
    if Command::new("fsck.fat").arg("--help").output().is_err() {
        std::eprintln!("fsck.fat not installed; skipped");
        return;
    }
    let path =
        std::env::temp_dir().join(format!("foddi-fatfmt-{}-{sectors}.img", std::process::id()));
    fs::write(&path, &img.0).unwrap();
    let out = Command::new("fsck.fat").args(["-n", "-v"]).arg(&path).output().unwrap();
    let text = std::string::String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(out.status.success(), "{text}");
    assert!(!text.contains("uninitialized") && !text.contains("Fix"), "{text}");
    assert!(
        text.contains(&format!("{} bytes per cluster", l.cluster_sectors as usize * SECTOR)),
        "{text}"
    );
    if Command::new("mcopy").arg("-V").output().is_ok() {
        let p = path.to_str().unwrap();
        let ok = Command::new("sh")
            .arg("-c")
            .arg(format!("echo hello | mcopy -i {p} - ::/hello.txt && mmd -i {p} ::/FoddiOS && mdir -i {p} ::/"))
            .output()
            .unwrap();
        let listing = std::string::String::from_utf8_lossy(&ok.stdout).into_owned();
        assert!(
            ok.status.success() && listing.contains("FODDIDATA") && listing.contains("hello"),
            "{listing}"
        );
        let fsck = Command::new("fsck.fat").arg("-n").arg(&path).output().unwrap();
        assert!(fsck.status.success());
    }
    fs::remove_file(&path).ok();
}

#[test]
fn fsck_accepts_small_volume() {
    check(70_000, 0);
}

#[test]
fn fsck_accepts_esp_sized_volume() {
    check(512 * 2048, 0);
}

#[test]
fn fsck_accepts_big_clusters() {
    check(300 * 2048, 8);
}
