//! The sound test (`audiotest` boot image, ADR-0083): plays two tones at
//! once through audiod, 440 Hz and 1000 Hz, as two streams that audiod
//! mixes; QEMU records the card's output into a WAV file, in which the
//! host finds both frequencies (`tools/wavcheck.py`). Then it captures
//! from the card's input for a moment.
//!
//! Capability 0: audiod's endpoint.

#![no_std]
#![no_main]

use libfoddi::audio::{self, Audio, FRAME};
use libfoddi::println;
use libfoddi::syscall;

libfoddi::entry!(main);

const AUDIOD: u32 = 0;
const BUF_ADDR: u64 = 0x1000_0000;
/// Each tone lasts this long.
const SECONDS: usize = 2;
const TABLE: usize = 1024;
const AMPLITUDE: f64 = 8000.0;

/// One tone: a phase accumulator over a sine table.
struct Tone {
    phase: u32,
    step: u32,
    left: usize,
}

impl Tone {
    fn new(hz: u64) -> Tone {
        Tone {
            phase: 0,
            step: ((hz << 32) / audio::RATE as u64) as u32,
            left: audio::RATE as usize * SECONDS,
        }
    }

    /// Fills `out` with up to its length of the tone; returns the bytes.
    fn fill(&mut self, table: &[i16; TABLE], out: &mut [u8]) -> usize {
        let frames = (out.len() / FRAME).min(self.left);
        for f in 0..frames {
            let v = table[(self.phase >> 22) as usize].to_le_bytes();
            out[FRAME * f..FRAME * f + 2].copy_from_slice(&v);
            out[FRAME * f + 2..FRAME * f + 4].copy_from_slice(&v);
            self.phase = self.phase.wrapping_add(self.step);
        }
        self.left -= frames;
        frames * FRAME
    }
}

fn main() -> i32 {
    // Let the desktop finish starting first: a quieter machine keeps the
    // stream fed.
    syscall::sleep_ms(3000);
    let mut a = match Audio::connect(AUDIOD as _, BUF_ADDR) {
        Ok(a) => a,
        Err(e) => {
            println!("audio-check: FAILED: cannot reach audiod: error {e}");
            return 1;
        }
    };
    let info = match a.info() {
        Ok(i) => i,
        Err(e) => {
            println!("audio-check: FAILED: no sound device: error {e}");
            return 1;
        }
    };
    println!(
        "audio-check: device {} Hz, {} channels, codec {:04x}:{:04x}",
        info.rate,
        info.channels,
        info.codec >> 16,
        info.codec & 0xffff
    );
    let mut table = [0i16; TABLE];
    for (i, t) in table.iter_mut().enumerate() {
        let x = 2.0 * foddi_math::PI * i as f64 / TABLE as f64;
        *t = (foddi_math::sin(x) * AMPLITUDE) as i16;
    }
    let (s1, s2) = match (a.open(audio::PLAYBACK), a.open(audio::PLAYBACK)) {
        (Ok(x), Ok(y)) => (x, y),
        _ => {
            println!("audio-check: FAILED: cannot open two playback streams");
            return 1;
        }
    };
    let mut tones = [(s1, Tone::new(440)), (s2, Tone::new(1000))];
    let mut pending = [[0u8; 8192]; 2];
    let mut pending_len = [0usize; 2];
    let start = syscall::uptime_ms();
    loop {
        let mut busy = false;
        let mut progress = false;
        for (k, (stream, tone)) in tones.iter_mut().enumerate() {
            if pending_len[k] == 0 {
                pending_len[k] = tone.fill(&table, &mut pending[k]);
            }
            if pending_len[k] == 0 {
                continue;
            }
            busy = true;
            match a.write(*stream, &pending[k][..pending_len[k]]) {
                Ok(n) => {
                    pending[k].copy_within(n..pending_len[k], 0);
                    pending_len[k] -= n;
                    progress |= n > 0;
                }
                Err(e) => {
                    println!("audio-check: FAILED: write: error {e}");
                    return 1;
                }
            }
        }
        if !busy {
            break;
        }
        // The queues are full: wait for audiod to play some.
        if !progress {
            syscall::sleep_ms(20);
        }
        if syscall::uptime_ms() - start > 60_000 {
            println!("audio-check: FAILED: the tones did not play in a minute");
            return 1;
        }
    }
    // Wait until both queues are played.
    loop {
        let (q1, f1, _) = a.state(s1).unwrap_or((0, 0, 0));
        let (q2, f2, _) = a.state(s2).unwrap_or((0, 0, 0));
        if q1 == 0 && q2 == 0 {
            println!("audio-check: played 440 Hz and 1000 Hz together, {f1} and {f2} frames");
            break;
        }
        syscall::sleep_ms(20);
    }
    let _ = a.close(s1, false);
    let _ = a.close(s2, false);

    if info.flags & audio::CAN_CAPTURE != 0 {
        let c = match a.open(audio::CAPTURE) {
            Ok(c) => c,
            Err(e) => {
                println!("audio-check: FAILED: cannot open a capture stream: error {e}");
                return 1;
            }
        };
        let mut got = 0usize;
        let mut buf = [0u8; 8192];
        let start = syscall::uptime_ms();
        while syscall::uptime_ms() - start < 500 {
            syscall::sleep_ms(20);
            got += a.read(c, &mut buf).unwrap_or(0);
        }
        let _ = a.close(c, false);
        if got == 0 {
            println!("audio-check: FAILED: nothing captured in 500 ms");
            return 1;
        }
        println!("audio-check: captured {} frames in 500 ms", got / FRAME);
    }
    println!("audio-check: done");
    0
}
