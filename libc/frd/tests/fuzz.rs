//! Fuzzing of every parser and decoder of the protocol (ADR-0063, day 18):
//! random bytes and damaged copies of valid messages go into each of
//! them, which must answer with a value or an error, never a panic, and
//! what they accept must be written back to the same bytes or pixels.
//!
//! `cargo test` runs each target for a moment (FRD_FUZZ_MS, default 300
//! milliseconds a target). `make fuzz-frd` runs them for as long as asked
//! with overflow checks on. The generator is a fixed xorshift sequence
//! started from FRD_FUZZ_SEED (default 1): a failure names the seed and
//! the round, and the same values find it again.

use foddi_frd::clipboard::{self, Incoming};
use foddi_frd::control::{self, Control, Monitor};
use foddi_frd::flate::{Deflater, Inflater};
use foddi_frd::screen::{self, Message, Part};
use foddi_frd::{Header, input, layout, lossy, message, tile};
use std::time::{Duration, Instant};

/// xorshift64* (G. Marsaglia, "Xorshift RNGs", 2003; S. Vigna, "An
/// experimental exploration of Marsaglia's xorshift generators,
/// scrambled", 2016, https://arxiv.org/abs/1402.6246): a published
/// algorithm with its published constants, written here from the paper.
/// Not for cryptography.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    /// A number below `n` (`n` > 0).
    fn below(&mut self, n: usize) -> usize {
        (self.next() >> 16) as usize % n
    }

    fn byte(&mut self) -> u8 {
        (self.next() >> 24) as u8
    }

    /// Bytes of a length up to `max`, short ones more often.
    fn bytes(&mut self, max: usize) -> Vec<u8> {
        let len = match self.below(4) {
            0 => self.below(8),
            1 => self.below(64.min(max) + 1),
            _ => self.below(max + 1),
        };
        (0..len.min(max)).map(|_| self.byte()).collect()
    }

    /// Damages `data`: flips bits, overwrites, cuts, or lengthens.
    fn damage(&mut self, data: &mut Vec<u8>) {
        for _ in 0..1 + self.below(3) {
            match self.below(5) {
                0 if !data.is_empty() => {
                    let at = self.below(data.len());
                    data[at] ^= 1 << self.below(8);
                }
                1 if !data.is_empty() => {
                    let at = self.below(data.len());
                    data[at] = [0, 1, 0x7f, 0x80, 0xff][self.below(5)];
                }
                2 if !data.is_empty() => data.truncate(self.below(data.len())),
                3 => {
                    let b = self.byte();
                    data.push(b);
                }
                _ if !data.is_empty() => {
                    let at = self.below(data.len());
                    data[at] = self.byte();
                }
                _ => {}
            }
        }
    }
}

fn seed() -> u64 {
    std::env::var("FRD_FUZZ_SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .filter(|&s| s != 0)
        .unwrap_or(1)
}

fn budget() -> Duration {
    let ms = std::env::var("FRD_FUZZ_MS").ok().and_then(|s| s.parse().ok()).unwrap_or(300);
    Duration::from_millis(ms)
}

/// Runs `round` with fresh random values until the time is used up. A
/// panic inside names the target, the seed and the round.
fn fuzz(name: &str, mut round: impl FnMut(&mut Rng)) {
    let seed = seed() ^ name.bytes().fold(0u64, |h, b| h.wrapping_mul(131) ^ b as u64);
    // `FRD_FUZZ_STATE` replays from the state a failed run printed.
    let state = std::env::var("FRD_FUZZ_STATE")
        .ok()
        .and_then(|s| u64::from_str_radix(s.trim_start_matches("0x"), 16).ok());
    let mut rng = Rng(state.unwrap_or(seed | 1));
    let end = Instant::now() + budget();
    let mut rounds = 0u64;
    while Instant::now() < end {
        for _ in 0..256 {
            let before = rng.0;
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| round(&mut rng)));
            if let Err(e) = result {
                eprintln!(
                    "fuzz target {name}: seed {}, round {rounds}, state {before:#x}",
                    self::seed()
                );
                std::panic::resume_unwind(e);
            }
            rounds += 1;
        }
    }
    println!("fuzz {name}: {rounds} rounds");
}

#[test]
fn headers_and_whole_messages() {
    let mut out = vec![0u8; 70_000];
    fuzz("header", |r| {
        let data = r.bytes(16);
        if let Some(h) = Header::parse(&data) {
            let mut back = [0u8; 8];
            let n = h.write(&mut back).expect("a parsed header is written");
            assert_eq!(&back[..n], &data[..n]);
        }
        // A message of any size either fits and starts with its header, or
        // is refused.
        let body = r.bytes(66_000);
        let (channel, kind) = (r.byte(), r.byte());
        if let Ok(n) = message(&mut out, channel, kind, &body) {
            let h = Header::parse(&out[..n]).expect("a written message has a header");
            assert_eq!((h.channel, h.kind, h.length as usize), (channel, kind, body.len()));
            assert_eq!(&out[n - body.len()..n], &body[..]);
        }
    });
}

/// Valid control bodies to damage.
fn control_samples() -> Vec<(u8, Vec<u8>)> {
    let monitor = |x: i32, w: u16| Monitor { x, y: 0, w, h: 600, scale: 100, primary: x == 0 };
    let mut monitors = [Monitor::default(); foddi_frd::MAX_MONITORS];
    monitors[0] = monitor(0, 800);
    monitors[1] = monitor(800, 1024);
    let screens = layout::make(&monitors[..2], 5).expect("two monitors side by side");
    let mut list = [control::Screen::default(); foddi_frd::MAX_SCREENS];
    list[..2].copy_from_slice(screens.screens());
    let all = [
        Control::Hello { version: 0, features: 0x27, name: "fuzz" },
        Control::Welcome { version: 0, features: 0x37, auth: 1, name: "FoddiOS" },
        Control::SignIn { user: "test", password: b"not a real one" },
        Control::SignedIn { result: 0, wait_seconds: 0, max_screens: 5 },
        Control::Monitors { list: monitors, count: 2 },
        Control::Screens { layout_id: 3, list, count: 2 },
        Control::Ping(0x1122_3344_5566_7788),
        Control::Pong(7),
        Control::Bye { reason: 1, text: "bye" },
        Control::Keyboard(*b"it\0\0"),
    ];
    let mut buf = [0u8; 1024];
    all.iter()
        .map(|m| {
            let (kind, n) = control::write(&mut buf, m).expect("a sample is written");
            (kind, buf[..n].to_vec())
        })
        .collect()
}

#[test]
fn control_messages() {
    let samples = control_samples();
    let mut buf = [0u8; 2048];
    fuzz("control", |r| {
        let (kind, body) = if r.below(3) == 0 {
            (r.byte() % 24, r.bytes(600))
        } else {
            let (kind, mut body) = samples[r.below(samples.len())].clone();
            r.damage(&mut body);
            (if r.below(8) == 0 { r.byte() % 24 } else { kind }, body)
        };
        if let Ok(Some(msg)) = control::parse(kind, &body) {
            // What was understood is written back and understood the same.
            let (k, n) = control::write(&mut buf, &msg).expect("a parsed message is written");
            assert_eq!(k, kind);
            let again = control::parse(k, &buf[..n]).expect("its own writing is parsed");
            assert_eq!(again, Some(msg));
            if let Control::Monitors { list, count } = msg {
                // Any monitor list makes a layout or is refused.
                if let Ok(l) = layout::make(&list[..count], 1 + r.below(16)) {
                    for (i, s) in l.screens().iter().enumerate() {
                        let _ = l.to_desktop(i as u8, r.next() as u16, r.next() as u16);
                        assert!(s.w >= layout::MIN_SIDE && s.h >= layout::MIN_SIDE);
                    }
                    let _ = l.to_desktop(r.byte(), 0, 0);
                }
            }
        }
    });
}

#[test]
fn input_and_clipboard_messages() {
    let mut buf = vec![0u8; 70_000];
    let mut store = vec![0u8; 4096];
    fuzz("input", |r| {
        let (kind, body) = (r.byte() % 16, r.bytes(300));
        if let Ok(Some(msg)) = input::parse(kind, &body) {
            let (k, n) = input::write(&mut buf, &msg).expect("a parsed message is written");
            assert_eq!(input::parse(k, &buf[..n]), Ok(Some(msg)));
        }
    });
    fuzz("clipboard", |r| {
        let max = if r.below(8) == 0 { 66_000 } else { 200 };
        let (kind, body) = (r.byte() % 12, r.bytes(max));
        let parsed = clipboard::parse(kind, &body);
        if let Ok(Some(msg)) = parsed {
            let (k, n) = clipboard::write(&mut buf, &msg).expect("a parsed message is written");
            assert_eq!(clipboard::parse(k, &buf[..n]), Ok(Some(msg)));
        }
        // Pieces in any order and of any claimed size stay inside the store.
        let mut incoming = Incoming::new();
        incoming.expect(r.below(3) as u32);
        for _ in 0..r.below(6) {
            let piece = r.bytes(600);
            let total = [r.below(5000) as u32, r.next() as u32, piece.len() as u32][r.below(3)];
            let offset = [0, r.below(5000) as u32, r.next() as u32][r.below(3)];
            if let Ok(Some(n)) =
                incoming.piece(&mut store, r.below(3) as u32, total, offset, &piece)
            {
                assert!(n <= store.len());
            }
        }
    });
}

#[test]
fn screen_messages() {
    let mut buf = [0u8; 64];
    fuzz("screen", |r| {
        let (kind, mut body) = (r.byte() % 8, r.bytes(400));
        if r.below(2) == 0 {
            // A well-formed start of a part with random numbers in it.
            let (n, rect) = (r.byte() % 16, [r.next() as u16 % 2000, r.next() as u16 % 2000]);
            let size = [1 + r.next() as u16 % 80, 1 + r.next() as u16 % 80];
            let start = screen::write_part_start(
                &mut buf,
                n,
                r.byte() % 8,
                (rect[0], rect[1], size[0], size[1]),
                body.len(),
            );
            if let Ok(head) = start {
                // The header of the message is not part of its body.
                let mut whole = buf[foddi_frd::HEADER.min(head)..head].to_vec();
                whole.append(&mut body);
                body = whole;
            }
        }
        if let Ok(Some(Message::Part(p))) = screen::parse(kind, &body) {
            let (sw, sh) = (r.next() as u16 % 2100, r.next() as u16 % 2100);
            if p.check(sw, sh).is_ok() {
                assert!(
                    p.x as u32 + p.w as u32 <= sw as u32 && p.y as u32 + p.h as u32 <= sh as u32
                );
                if let Some((fx, fy)) = p.copy_from() {
                    assert!(
                        fx as u32 + p.w as u32 <= sw as u32 && fy as u32 + p.h as u32 <= sh as u32
                    );
                }
            }
        }
        // A part made of random numbers is judged the same way.
        let data = r.bytes(40);
        let p = Part {
            encoding: r.byte() % 8,
            x: r.next() as u16,
            y: r.next() as u16,
            w: r.next() as u16,
            h: r.next() as u16,
            data: &data,
        };
        let _ = p.check(r.next() as u16, r.next() as u16);
        let _ = p.copy_from();
    });
}

/// Pixels with few colours, many, or one.
fn tile_pixels(r: &mut Rng, n: usize) -> Vec<u32> {
    let colours = [1usize, 2, 5, 16, 17, 1 << 24][r.below(6)];
    let run = 1 + r.below(12);
    let mut v = Vec::with_capacity(n);
    let mut c = 0u32;
    for i in 0..n {
        if i % run == 0 {
            c = (r.next() as u32 % colours as u32).wrapping_mul(0x0003_0507) & 0x00ff_ffff;
        }
        v.push(c);
    }
    v
}

#[test]
fn palette_tiles() {
    let mut packed = [0u8; 20_000];
    fuzz("palette", |r| {
        let (w, h) = (1 + r.below(64), 1 + r.below(64));
        let pixels = tile_pixels(r, w * h);
        let mut out = vec![0u32; w * h];
        if let Some(n) = tile::pack(&pixels, &mut packed) {
            tile::unpack(&packed[..n], &mut out).expect("a packed tile is unpacked");
            assert_eq!(out, pixels);
            // Damaged, it gives pixels or an error.
            let mut bad = packed[..n].to_vec();
            r.damage(&mut bad);
            let _ = tile::unpack(&bad, &mut out);
        }
        let _ = tile::plain(&pixels);
        let noise = r.bytes(300);
        let _ = tile::unpack(&noise, &mut out);
        assert!(out.iter().all(|p| p >> 24 == 0), "a pixel with a fourth byte came out");
    });
}

#[test]
fn compressed_streams() {
    let mut deflater = Deflater::new();
    let mut inflater = Inflater::new();
    let mut packed = vec![0u8; 40_000];
    fuzz("deflate", |r| {
        // A stream of several pieces, as a session's tiles are.
        deflater.reset();
        inflater.reset();
        let mut healthy = true;
        for _ in 0..1 + r.below(5) {
            let n = 1 + r.below(16_384);
            let input: Vec<u8> = match r.below(3) {
                0 => (0..n).map(|_| r.byte()).collect(),
                1 => (0..n).map(|i| (i / (1 + r.0 as usize % 7)) as u8).collect(),
                _ => tile_pixels(r, n / 4 + 1).iter().flat_map(|p| p.to_le_bytes()).collect(),
            };
            let Some(size) = deflater.compress(&input, &mut packed) else { continue };
            let mut out = vec![0u8; input.len()];
            if healthy && r.below(6) != 0 {
                inflater.inflate(&packed[..size], &mut out).expect("a compressed piece is read");
                assert_eq!(out, input);
            } else {
                // Damaged, or after damage: bytes or an error, and the
                // reader is used again only after a reset.
                let mut bad = packed[..size].to_vec();
                r.damage(&mut bad);
                let wrong =
                    [input.len(), r.below(input.len() + 1), input.len() + r.below(100)][r.below(3)];
                let mut out = vec![0u8; wrong];
                let _ = inflater.inflate(&bad, &mut out);
                healthy = false;
            }
        }
        inflater.reset();
        let noise = r.bytes(2000);
        let mut out = vec![0u8; r.below(20_000)];
        let _ = inflater.inflate(&noise, &mut out);
    });
}

#[test]
fn lossy_tiles() {
    let mut packed = [0u8; 40_000];
    fuzz("lossy", |r| {
        let (w, h) = (1 + r.below(64), 1 + r.below(64));
        let pixels: Vec<u32> = match r.below(3) {
            0 => (0..w * h).map(|_| r.next() as u32 & 0x00ff_ffff).collect(),
            1 => {
                (0..w * h).map(|i| ((i % w) * 4 + (i / w) * 0x0301) as u32 & 0x00ff_ffff).collect()
            }
            _ => tile_pixels(r, w * h),
        };
        let scale = [1, 10, lossy::SCALE, 100, 255, r.byte()][r.below(6)];
        let mut out = vec![0u32; w * h];
        if let Some(n) = lossy::encode(&pixels, w, h, scale, &mut packed) {
            if scale != 0 {
                lossy::decode(&packed[..n], w, h, &mut out).expect("an encoded tile is decoded");
            }
            let mut bad = packed[..n].to_vec();
            r.damage(&mut bad);
            let _ = lossy::decode(&bad, w, h, &mut out);
            // The same data for a tile of another size.
            let (w2, h2) = (1 + r.below(64), 1 + r.below(64));
            let mut other = vec![0u32; w2 * h2];
            let _ = lossy::decode(&packed[..n], w2, h2, &mut other);
        }
        let noise = r.bytes(500);
        let _ = lossy::decode(&noise, w, h, &mut out);
        assert!(out.iter().all(|p| p >> 24 == 0), "a pixel with a fourth byte came out");
    });
}
