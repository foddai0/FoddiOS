//! Decodes the files in `tests/data` (written by
//! `tools/gen-image-fixtures.py`) and checks damaged input.

use foddi_image::{inflate, png};
use std::fs;
use std::path::PathBuf;

fn data(name: &str) -> Vec<u8> {
    fs::read(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data").join(name)).unwrap()
}

#[test]
fn zlib_streams() {
    let plain = data("text.bin");
    for name in ["text-stored.zlib", "text-fixed.zlib", "text-dynamic.zlib", "text-blocks.zlib"] {
        assert_eq!(inflate::zlib(&data(name), 1 << 20).as_deref(), Ok(&plain[..]), "{name}");
    }
}

#[test]
fn gzip_stream() {
    let packed = data("text.gz");
    assert!(inflate::is_gzip(&packed));
    assert!(!inflate::is_gzip(b"<!doctype html>"));
    assert_eq!(inflate::gzip(&packed, 1 << 20), Ok(data("text.bin")));
}

#[test]
fn output_limit() {
    let plain = data("text.bin");
    for name in ["text-stored.zlib", "text-fixed.zlib", "text-dynamic.zlib"] {
        assert_eq!(
            inflate::zlib(&data(name), plain.len() - 1),
            Err(inflate::Error::TooBig),
            "{name}"
        );
        assert!(inflate::zlib(&data(name), plain.len()).is_ok(), "{name}");
    }
    assert_eq!(inflate::gzip(&data("text.gz"), 100), Err(inflate::Error::TooBig));
    // What came before the limit, or before the end of a cut stream, is kept.
    let mut out = Vec::new();
    assert_eq!(inflate::gzip_into(&data("text.gz"), &mut out, 100), Err(inflate::Error::TooBig));
    assert!(!out.is_empty() && plain.starts_with(&out));
    let packed = data("text.gz");
    let mut out = Vec::new();
    assert!(inflate::gzip_into(&packed[..packed.len() / 2], &mut out, 1 << 20).is_err());
    assert!(out.len() > 1000 && plain.starts_with(&out));
}

#[test]
fn checksums() {
    let mut z = data("text-dynamic.zlib");
    let n = z.len();
    z[n - 1] ^= 1;
    assert_eq!(inflate::zlib(&z, 1 << 20), Err(inflate::Error::Checksum));
    let mut g = data("text.gz");
    let n = g.len();
    g[n - 6] ^= 1;
    assert_eq!(inflate::gzip(&g, 1 << 20), Err(inflate::Error::Checksum));
    assert_eq!(inflate::adler32(b"Wikipedia"), 0x11e6_0398);
    assert_eq!(inflate::crc32(0, b"123456789"), 0xcbf4_3926);
}

/// Cut short or with any one byte changed, a stream must give an error
/// or some output, never a panic or a hang.
#[test]
fn damaged_streams() {
    for name in ["text-fixed.zlib", "text-dynamic.zlib", "text-blocks.zlib", "text.gz"] {
        let good = data(name);
        for cut in (0..good.len()).step_by(7) {
            assert!(inflate::zlib(&good[..cut], 1 << 20).is_err(), "{name} cut at {cut}");
            assert!(inflate::gzip(&good[..cut], 1 << 20).is_err(), "{name} cut at {cut}");
        }
        for at in (0..good.len().min(600)).chain((600..good.len()).step_by(37)) {
            let mut bad = good.clone();
            bad[at] ^= 0x5a;
            let _ = inflate::zlib(&bad, 1 << 20);
            let _ = inflate::gzip(&bad, 1 << 20);
        }
    }
}

fn pictures() -> Vec<String> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data");
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter_map(|n| n.strip_suffix(".png").map(str::to_owned))
        .collect();
    names.sort();
    names
}

#[test]
fn every_png() {
    let names = pictures();
    assert_eq!(names.len(), 39);
    for name in names {
        let file = data(&format!("{name}.png"));
        let want = data(&format!("{name}.rgba"));
        let image = png::decode(&file, 1 << 20).unwrap_or_else(|e| panic!("{name}: {e:?}"));
        assert_eq!(png::size(&file), Some((image.width, image.height)), "{name}");
        assert_eq!(image.pixels.len() * 4, want.len(), "{name}");
        for (i, (got, rgba)) in image.pixels.iter().zip(want.chunks(4)).enumerate() {
            let want = u32::from_be_bytes([rgba[3], rgba[0], rgba[1], rgba[2]]);
            assert_eq!(*got, want, "{name}: pixel {i}");
        }
    }
}

#[test]
fn png_limits_and_damage() {
    let good = data("c6-d8.png");
    assert_eq!(png::decode(&good, 19 * 13 - 1), Err(png::Error::TooBig));
    assert_eq!(png::decode(b"GIF89a", 1 << 20), Err(png::Error::NotPng));
    assert_eq!(png::size(b"\x89PNG\r\n\x1a\n"), None);
    for name in pictures() {
        let good = data(&format!("{name}.png"));
        for cut in 0..good.len() {
            assert!(png::decode(&good[..cut], 1 << 20).is_err(), "{name} cut at {cut}");
        }
        // Every chunk carries a CRC, so any changed byte is noticed.
        for at in 0..good.len() {
            let mut bad = good.clone();
            bad[at] ^= 0x21;
            assert!(png::decode(&bad, 1 << 20).is_err(), "{name} changed at {at}");
        }
    }
}

/// The same damage with the CRCs repaired, so it reaches the decoder
/// proper: it may fail or show something, but must not panic.
#[test]
fn png_damage_behind_valid_crcs() {
    for name in pictures() {
        let good = data(&format!("{name}.png"));
        for at in 8..good.len() {
            let mut bad = good.clone();
            bad[at] ^= 0x21;
            let mut pos = 8;
            while pos + 12 <= bad.len() {
                let len = u32::from_be_bytes(bad[pos..pos + 4].try_into().unwrap()) as usize;
                let Some(end) = pos.checked_add(8 + len).filter(|e| e + 4 <= bad.len()) else {
                    break;
                };
                let crc = inflate::crc32(0, &bad[pos + 4..end]);
                bad[end..end + 4].copy_from_slice(&crc.to_be_bytes());
                pos = end + 4;
            }
            let _ = png::decode(&bad, 1 << 16);
        }
    }
}

fn check(name: &str, image: &foddi_image::Image) {
    let want = data(&format!("{name}.rgba"));
    assert_eq!(image.pixels.len() * 4, want.len(), "{name}");
    for (i, (got, rgba)) in image.pixels.iter().zip(want.chunks(4)).enumerate() {
        let want = u32::from_be_bytes([rgba[3], rgba[0], rgba[1], rgba[2]]);
        assert_eq!(*got, want, "{name}: pixel {i}");
    }
}

#[test]
fn every_gif() {
    use foddi_image::gif;
    for name in ["gif-2colors", "gif-16colors-interlaced", "gif-transparent", "gif-256colors-big"] {
        let file = data(&format!("{name}.gif"));
        let image = gif::decode(&file, 1 << 20).unwrap_or_else(|e| panic!("{name}: {e:?}"));
        assert_eq!(gif::size(&file), Some((image.width, image.height)), "{name}");
        check(name, &image);
    }
    let big = data("gif-256colors-big.gif");
    assert_eq!(gif::decode(&big, 300 * 200 - 1), Err(gif::Error::TooBig));
    assert_eq!(gif::decode(b"\x89PNG", 1 << 20), Err(gif::Error::NotGif));
}

/// Cut short or damaged, a GIF gives an error or some picture, never a
/// panic.
#[test]
fn gif_damage() {
    use foddi_image::gif;
    for name in ["gif-2colors", "gif-16colors-interlaced", "gif-transparent", "gif-256colors-big"] {
        let good = data(&format!("{name}.gif"));
        let step = (good.len() / 400).max(1);
        for cut in (0..good.len()).step_by(step) {
            let _ = gif::decode(&good[..cut], 1 << 20);
        }
        for at in (0..good.len()).step_by(step) {
            for bit in [0x01, 0x10, 0x80] {
                let mut bad = good.clone();
                bad[at] ^= bit;
                let _ = gif::decode(&bad, 1 << 20);
            }
        }
    }
}

const JPEGS: [&str; 9] = [
    "jpeg-444",
    "jpeg-420-odd",
    "jpeg-422",
    "jpeg-grey",
    "jpeg-progressive",
    "jpeg-progressive-grey",
    "jpeg-optimized",
    "jpeg-restart",
    "jpeg-progressive-restart",
];

/// JPEG decoders may round and upsample differently: the pictures must
/// match the reference closely, not exactly.
#[test]
fn every_jpeg() {
    use foddi_image::jpeg;
    for name in JPEGS {
        let file = data(&format!("{name}.jpg"));
        let image = jpeg::decode(&file, 1 << 20).unwrap_or_else(|e| panic!("{name}: {e:?}"));
        assert_eq!(jpeg::size(&file), Some((image.width, image.height)), "{name}");
        let want = data(&format!("{name}.rgba"));
        assert_eq!(image.pixels.len() * 4, want.len(), "{name}");
        let (mut total, mut worst) = (0u64, 0u32);
        for (got, rgba) in image.pixels.iter().zip(want.chunks(4)) {
            assert_eq!(got >> 24, 0xff, "{name}");
            for (i, &w) in rgba[..3].iter().enumerate() {
                let g = (got >> (16 - 8 * i)) & 0xff;
                let d = g.abs_diff(w as u32);
                total += d as u64;
                worst = worst.max(d);
            }
        }
        let mean = total as f64 / (image.pixels.len() * 3) as f64;
        println!("{name}: mean error {mean:.2}, worst {worst}");
        assert!(mean < 0.5 && worst <= 4, "{name}: mean error {mean:.2}, worst {worst}");
    }
    let file = data("jpeg-444.jpg");
    assert_eq!(jpeg::decode(&file, 64 * 48 - 1), Err(jpeg::Error::TooBig));
    assert_eq!(jpeg::decode(b"GIF89a", 1 << 20), Err(jpeg::Error::NotJpeg));
}

/// Cut short or damaged, a JPEG gives an error or some picture, never a
/// panic.
#[test]
fn jpeg_damage() {
    use foddi_image::jpeg;
    for name in JPEGS {
        let good = data(&format!("{name}.jpg"));
        for cut in (0..good.len()).step_by(3) {
            let _ = jpeg::decode(&good[..cut], 1 << 20);
        }
        for at in 0..good.len() {
            for bit in [0x01, 0x20, 0x80] {
                let mut bad = good.clone();
                bad[at] ^= bit;
                let _ = jpeg::decode(&bad, 1 << 20);
            }
        }
    }
}

#[test]
fn any_format() {
    for name in ["c6-d8.png", "gif-2colors.gif", "jpeg-444.jpg"] {
        assert!(foddi_image::decode(&data(name), 1 << 20).is_ok(), "{name}");
    }
    assert_eq!(foddi_image::decode(b"RIFF....WEBP", 1 << 20), Err(foddi_image::Error::Unknown));
}

#[test]
fn png_and_zlib_round_trip() {
    let data: Vec<u8> =
        (0..5000u32).map(|i| (i * 7 % 251) as u8).chain(core::iter::repeat_n(9, 3000)).collect();
    let z = foddi_image::encode::zlib(&data);
    assert!(z.len() < data.len());
    assert_eq!(foddi_image::inflate::zlib(&z, 1 << 20).unwrap(), data);
    let (w, h) = (37u32, 23u32);
    let px: Vec<u32> =
        (0..w * h).map(|i| 0x8000_0000 | (i * 2654435761) >> 8 | (i % 3) << 24).collect();
    for alpha in [true, false] {
        let file = foddi_image::encode::png(w, h, &px, alpha);
        let img = foddi_image::png::decode(&file, 1 << 20).unwrap();
        let want: Vec<u32> = px.iter().map(|&p| if alpha { p } else { p | 0xff00_0000 }).collect();
        assert_eq!((img.width, img.height), (w, h));
        assert_eq!(img.pixels, want);
    }
    let bmp = foddi_image::encode::bmp(w, h, &px, false);
    assert_eq!(&bmp[..2], b"BM");
    assert_eq!(bmp.len(), 54 + 112 * 23);
}
