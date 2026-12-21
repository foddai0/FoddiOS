//! The sound test (`audiotest` boot image, ADR-0083): plays two tones at
//! once through audiod, 440 Hz and 1000 Hz, as two streams that audiod
//! mixes; QEMU records the card's output into a WAV file, in which the
//! host finds both frequencies (`tools/wavcheck.py`). Then it captures
//! from the card's input for a moment.
//!
//! It also checks that a program that ends while it plays leaves no
//! stream behind, and that one without the user's permission cannot
//! record (ADR-0090).
//!
//! In the sound controls test (`soundtest`, start argument 0 = 2) it
//! plays one tone, 770 Hz, for as long as the test runs: the test changes
//! the volume in the taskbar and in Settings, and the WAV file shows the
//! levels.
//!
//! Capabilities: 0 = audiod's endpoint, with the badge that may record;
//! 1 = the same endpoint with a badge without any permission (SEND and
//! GRANT). Start argument 0 = 1 is the program that is ended while it
//! plays; it has the second capability as its handle 0.

#![no_std]
#![no_main]

use libfoddi::audio::{self, Audio, FRAME};
use libfoddi::ipc::rights;
use libfoddi::println;
use libfoddi::process::{self, Grant};
use libfoddi::syscall;

libfoddi::entry!(main);

const AUDIOD: u32 = 0;
const AUDIOD_PLAIN: u32 = 1;
/// Start argument 0.
const PLAY_UNTIL_ENDED: u64 = 1;
const LONG_TONE: u64 = 2;
/// Where the second connection's buffer is mapped.
const PLAIN_BUF: u64 = 0x1100_0000;
/// Streams that audiod can have open at once.
const STREAMS: usize = 8;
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
        Tone::lasting(hz, SECONDS)
    }

    fn lasting(hz: u64, seconds: usize) -> Tone {
        Tone {
            phase: 0,
            step: ((hz << 32) / audio::RATE as u64) as u32,
            left: audio::RATE as usize * seconds,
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

/// One period of a sine.
fn sine_table() -> [i16; TABLE] {
    core::array::from_fn(|i| {
        let x = 2.0 * foddi_math::PI * i as f64 / TABLE as f64;
        (foddi_math::sin(x) * AMPLITUDE) as i16
    })
}

/// Connects, waiting for audiod to find the sound card.
fn connect_when_ready(server: u32) -> Option<Audio> {
    for _ in 0..100 {
        if let Ok(mut a) = Audio::connect(server as _, BUF_ADDR)
            && a.info().is_ok_and(|i| i.flags & audio::CAN_PLAY != 0)
        {
            return Some(a);
        }
        syscall::sleep_ms(100);
    }
    None
}

/// Plays `hz` for `seconds` and never closes the stream; `gain` as
/// `AUDIO_GAIN` (256 is full, 0 plays silence).
fn long_tone(server: u32, hz: u64, seconds: usize, gain: u32) -> i32 {
    let Some(mut a) = connect_when_ready(server) else {
        println!("audio-check: FAILED: no sound card for the {hz} Hz tone");
        return 1;
    };
    let Ok(stream) = a.open(audio::PLAYBACK) else {
        println!("audio-check: FAILED: cannot open a stream for {hz} Hz");
        return 1;
    };
    let _ = a.gain(stream, gain);
    println!("audio-check: playing {hz} Hz until the end");
    let table = sine_table();
    let mut tone = Tone::lasting(hz, seconds);
    let mut part = [0u8; 8192];
    loop {
        let len = tone.fill(&table, &mut part);
        if len == 0 {
            return 0;
        }
        let mut at = 0;
        while at < len {
            match a.write(stream, &part[at..len]) {
                Ok(0) => syscall::sleep_ms(20),
                Ok(n) => at += n,
                Err(e) => {
                    println!("audio-check: FAILED: write: error {e}");
                    return 1;
                }
            }
        }
    }
}

/// A program without the user's permission is refused, and one that ends
/// while it plays leaves its stream free (ADR-0090).
fn check_rules(a: &mut Audio) -> Result<(), &'static str> {
    let mut plain =
        Audio::connect(AUDIOD_PLAIN as _, PLAIN_BUF).map_err(|_| "a second connection")?;
    let info = plain.info().map_err(|_| "info without permission")?;
    if info.flags & audio::CAN_CAPTURE != 0 {
        return Err("a program without permission is told that it may record");
    }
    match plain.open(audio::CAPTURE) {
        Err(syscall::EACCES) => println!("audio-check: recording without permission: denied"),
        _ => return Err("a program without permission may record"),
    }
    if plain.set(audio::SET_VOLUME, 0) != Err(syscall::EACCES) {
        return Err("any program may change the system volume");
    }
    let _ = plain.detach();

    let grant = Grant::only(AUDIOD_PLAIN as _, rights::SEND);
    let child = process::spawn("audio-check", &[grant], [PLAY_UNTIL_ENDED, 0, 0, 0])
        .map_err(|_| "starting the program to end")?;
    syscall::sleep_ms(1500);
    if process::exit_code(child).is_some() {
        return Err("the program to end was gone before");
    }
    process::terminate(child, 9).map_err(|_| "ending the program")?;
    // audiod looks for ended programs twice a second.
    syscall::sleep_ms(1500);
    let mut open = [None; STREAMS + 1];
    for s in open.iter_mut() {
        *s = a.open(audio::PLAYBACK).ok();
    }
    let n = open.iter().flatten().count();
    for s in open.into_iter().flatten() {
        let _ = a.close(s, true);
    }
    if n != STREAMS {
        return Err("streams are still in use after their program ended");
    }
    println!("audio-check: a program ended while it played, all {n} streams are free again");
    Ok(())
}

fn main() -> i32 {
    match libfoddi::start_args()[0] {
        PLAY_UNTIL_ENDED => return long_tone(AUDIOD, 330, 60, 0),
        LONG_TONE => return long_tone(AUDIOD, 770, 600, 256),
        _ => {}
    }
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
    let table = sine_table();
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
    if let Err(what) = check_rules(&mut a) {
        println!("audio-check: FAILED: {what}");
        return 1;
    }
    println!("audio-check: done");
    0
}
