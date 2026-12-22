//! Fuzzing of the picture a client builds from the server's parts
//! (ADR-0063, day 18): valid parts of every encoding, damaged ones and
//! noise, on screens of many sizes. A part is drawn or refused, never a
//! panic, and no pixel gets a fourth byte. The generator and the time
//! budget are those of `libc/frd/tests/fuzz.rs` (FRD_FUZZ_MS,
//! FRD_FUZZ_SEED).

extern crate std;

use crate::picture::Picture;
use crate::screens_fit;
use alloc::vec;
use alloc::vec::Vec;
use foddi_frd::control::Screen;
use foddi_frd::flate::Deflater;
use foddi_frd::screen::{Part, TILE, encoding};
use foddi_frd::{lossy, tile};
use std::time::{Duration, Instant};

/// xorshift64*, as in libc/frd/tests/fuzz.rs (source named there).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() >> 16) as usize % n
    }
}

fn setting(name: &str, default: u64) -> u64 {
    std::env::var(name).ok().and_then(|s| s.parse().ok()).unwrap_or(default)
}

/// Pixels of a tile: few colours in runs, or noise.
fn pixels(r: &mut Rng, n: usize) -> Vec<u32> {
    let colours = [1u32, 3, 16, 1 << 24][r.below(4)];
    let run = 1 + r.below(9);
    let mut c = 0;
    (0..n)
        .map(|i| {
            if i % run == 0 {
                c = (r.next() as u32 % colours).wrapping_mul(0x0003_0507) & 0x00ff_ffff;
            }
            c
        })
        .collect()
}

#[test]
fn parts_of_every_kind_on_screens_of_every_size() {
    let seed = setting("FRD_FUZZ_SEED", 1).max(1);
    let end = Instant::now() + Duration::from_millis(setting("FRD_FUZZ_MS", 300));
    let mut r = Rng(seed ^ 0x05ee_d0fa_c11e);
    let mut deflater = Deflater::new();
    let mut packed = vec![0u8; 40_000];
    let mut rounds = 0u64;
    while Instant::now() < end {
        let (sw, sh) = (1 + r.below(300) as u16, 1 + r.below(300) as u16);
        let mut picture = Picture::new(sw, sh);
        deflater.reset();
        'frames: for _ in 0..1 + r.below(4) {
            picture.begin();
            for _ in 0..r.below(12) {
                rounds += 1;
                // A rectangle: mostly inside one tile of the screen.
                let (tx, ty) = (
                    r.below(sw as usize) as u16 / TILE * TILE,
                    r.below(sh as usize) as u16 / TILE * TILE,
                );
                let (mut w, mut h) =
                    (1 + r.below(TILE as usize) as u16, 1 + r.below(TILE as usize) as u16);
                if r.below(8) != 0 {
                    w = w.min(sw - tx);
                    h = h.min(sh - ty);
                }
                let n = w as usize * h as usize;
                let tile_pixels = pixels(&mut r, n);
                let kind = r.below(7) as u8;
                let mut data: Vec<u8> = match kind {
                    encoding::RAW => tile_pixels.iter().flat_map(|p| p.to_le_bytes()).collect(),
                    encoding::FILL => (tile_pixels[0]).to_le_bytes().to_vec(),
                    encoding::PALETTE => match tile::pack(&tile_pixels, &mut packed) {
                        Some(size) => packed[..size].to_vec(),
                        None => vec![2, 0, 0, 0, 0],
                    },
                    encoding::COMPRESSED => {
                        let raw: Vec<u8> =
                            tile_pixels.iter().flat_map(|p| p.to_le_bytes()).collect();
                        match deflater.compress(&raw, &mut packed) {
                            Some(size) => packed[..size].to_vec(),
                            None => vec![0],
                        }
                    }
                    encoding::COPY => {
                        let from = (r.below(sw as usize) as u16, r.below(sh as usize) as u16);
                        [from.0.to_le_bytes(), from.1.to_le_bytes()].concat()
                    }
                    encoding::LOSSY => match lossy::encode(
                        &tile_pixels,
                        w as usize,
                        h as usize,
                        lossy::SCALE,
                        &mut packed,
                    ) {
                        Some(size) => packed[..size].to_vec(),
                        None => vec![50, 0, 0],
                    },
                    _ => (0..r.below(40)).map(|_| r.next() as u8).collect(),
                };
                if r.below(5) == 0 && !data.is_empty() {
                    // Damage: a flipped bit, a cut, or a pixel's fourth byte.
                    let at = r.below(data.len());
                    match r.below(3) {
                        0 => data[at] ^= 1 << r.below(8),
                        1 => data.truncate(at),
                        _ => {
                            let fourth = (at | 3).min(data.len() - 1);
                            data[fourth] = 0xff;
                        }
                    }
                }
                let part = Part { encoding: kind, x: tx, y: ty, w, h, data: &data };
                if picture.part(&part).is_err() {
                    // A client ends the connection here; the picture and
                    // its stream are not used again.
                    break 'frames;
                }
            }
            let changed = picture.end();
            assert!(changed.x as u32 + changed.w as u32 <= sw as u32);
            assert!(changed.y as u32 + changed.h as u32 <= sh as u32);
            assert!(
                picture.pixels().iter().all(|p| p >> 24 == 0),
                "a pixel with a fourth byte is shown"
            );
        }
    }
    std::println!("fuzz picture: {rounds} parts");
}

#[test]
fn screens_larger_than_the_monitors_are_refused() {
    let screen = |w, h| Screen { monitor: 0, x: 0, y: 0, w, h };
    assert!(screens_fit(&[screen(800, 600)], 800 * 600));
    assert!(screens_fit(&[screen(800, 600), screen(1024, 768)], 800 * 600 + 1024 * 768));
    // More pixels than asked for, a side no screen has, an empty screen.
    assert!(!screens_fit(&[screen(801, 600)], 800 * 600));
    assert!(!screens_fit(&[screen(800, 600), screen(800, 600)], 800 * 600));
    assert!(!screens_fit(&[screen(65535, 1)], u64::MAX));
    assert!(!screens_fit(&[screen(0, 600)], u64::MAX));
    // Nothing was asked for yet: no screens.
    assert!(!screens_fit(&[screen(320, 320)], 0));
}
