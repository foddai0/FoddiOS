//! winmm.dll: waveform audio (`waveOut*`, `waveIn*`), `PlaySound`, and
//! the multimedia timer functions (`timeGetTime`, `timeBeginPeriod`...).
//! Written from Microsoft's public documentation of these functions.
//!
//! Sound goes to `audiod` (ADR-0083, `libfoddi::audio`) through the
//! capability the program's parent gave winrun (`crate::audio_cap`). The
//! device format is fixed (48 kHz, 16-bit, stereo), so every program
//! format is converted here: 8, 16, 24 and 32-bit integer samples and
//! 32-bit floats, one or more channels (the first two are used; mono is
//! played on both), any rate (linear interpolation). `WASAPI`
//! (`mmdevapi.rs`) uses the same connection and conversion.
//!
//! One pump thread of winrun's own feeds every open device: every 10 ms it
//! converts the queued buffers (`WAVEHDR`) into audiod's streams, keeps
//! audiod about `AHEAD_MS` ahead, marks a buffer done once audiod has
//! played its last frame and tells the program (callback function, event,
//! window or thread message). Recording works the same way backwards.
//! Not done: 32-bit programs (no thunks yet), loops over several buffers,
//! `waveOutSetPitch`/`SetPlaybackRate`, MIDI, mixers (`mixer*`), the
//! `mci*` command interface, `timeSetEvent`.
#![allow(non_snake_case)]

use super::exports;
use crate::layout::AUDIO_BUFFER;
use crate::threads::{self, call_out};
use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;
use libfoddi::audio::{self, Audio, FRAME};
use libfoddi::syscall;

exports! {
    waveOutGetNumDevs, waveOutGetDevCapsA, waveOutGetDevCapsW, waveOutOpen, waveOutClose,
    waveOutPrepareHeader, waveOutUnprepareHeader, waveOutWrite, waveOutPause, waveOutRestart,
    waveOutReset, waveOutBreakLoop, waveOutGetPosition, waveOutGetVolume, waveOutSetVolume,
    waveOutGetErrorTextA, waveOutGetErrorTextW, waveOutGetID, waveOutMessage,
    waveInGetNumDevs, waveInGetDevCapsA, waveInGetDevCapsW, waveInOpen, waveInClose,
    waveInPrepareHeader, waveInUnprepareHeader, waveInAddBuffer, waveInStart, waveInStop,
    waveInReset, waveInGetPosition, waveInGetID, waveInGetErrorTextA, waveInGetErrorTextW,
    waveInMessage,
    PlaySoundA, PlaySoundW, sndPlaySoundA, sndPlaySoundW,
    timeGetTime, timeBeginPeriod, timeEndPeriod, timeGetDevCaps, timeGetSystemTime,
}

// MMRESULT values.
pub const MMSYSERR_NOERROR: u32 = 0;
const MMSYSERR_ERROR: u32 = 1;
const MMSYSERR_NOTENABLED: u32 = 3;
const MMSYSERR_BADDEVICEID: u32 = 2;
const MMSYSERR_INVALHANDLE: u32 = 5;
const MMSYSERR_NODRIVER: u32 = 6;
const MMSYSERR_NOMEM: u32 = 7;
const MMSYSERR_NOTSUPPORTED: u32 = 8;
const MMSYSERR_INVALFLAG: u32 = 10;
const MMSYSERR_INVALPARAM: u32 = 11;
const WAVERR_BADFORMAT: u32 = 32;
const WAVERR_STILLPLAYING: u32 = 33;
const WAVERR_UNPREPARED: u32 = 34;

const WAVE_MAPPER: u32 = u32::MAX;
const WAVE_FORMAT_QUERY: u32 = 1;
const CALLBACK_TYPEMASK: u32 = 0x7_0000;
const CALLBACK_NULL: u32 = 0;
const CALLBACK_WINDOW: u32 = 0x1_0000;
const CALLBACK_THREAD: u32 = 0x2_0000;
const CALLBACK_FUNCTION: u32 = 0x3_0000;
const CALLBACK_EVENT: u32 = 0x5_0000;

const WOM_OPEN: u32 = 0x3bb;
const WOM_CLOSE: u32 = 0x3bc;
const WOM_DONE: u32 = 0x3bd;
const WIM_OPEN: u32 = 0x3be;
const WIM_CLOSE: u32 = 0x3bf;
const WIM_DATA: u32 = 0x3c0;

// WAVEHDR (64-bit layout) and its flags.
const HDR_DATA: usize = 0;
const HDR_LENGTH: usize = 8;
const HDR_RECORDED: usize = 12;
const HDR_FLAGS: usize = 24;
const HDR_LOOPS: usize = 28;
const HDR_SIZE: u32 = 48;
const WHDR_DONE: u32 = 1;
const WHDR_PREPARED: u32 = 2;
const WHDR_BEGINLOOP: u32 = 4;
const WHDR_ENDLOOP: u32 = 8;
const WHDR_INQUEUE: u32 = 0x10;

const TIME_MS: u32 = 1;
const TIME_SAMPLES: u32 = 2;
const TIME_BYTES: u32 = 4;

pub const WAVE_FORMAT_PCM: u16 = 1;
pub const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
pub const WAVE_FORMAT_EXTENSIBLE: u16 = 0xfffe;

/// How far ahead of the card audiod is kept for winmm devices.
const AHEAD_MS: u64 = 150;
/// Device handles are small numbers above this, never valid pointers.
const HANDLE_BASE: u64 = 0x5a00;

// ---- The connection to audiod ------------------------------------------

struct Global(core::cell::UnsafeCell<Option<State>>);

// SAFETY: only used under the winrun lock.
unsafe impl Sync for Global {}

static STATE: Global = Global(core::cell::UnsafeCell::new(None));

pub(crate) struct State {
    pub audio: Option<Audio>,
    pub info: Option<audio::Info>,
    outs: Vec<Option<Box<WaveOut>>>,
    ins: Vec<Option<Box<WaveIn>>>,
    /// WASAPI clients fed by the pump (`mmdevapi.rs`), by address.
    pub clients: Vec<u64>,
    pump: bool,
    /// The sound `PlaySound` plays, if any.
    sound: Option<Sound>,
}

/// A `PlaySound` sound: its waveOut device, its samples and its header.
type Sound = (u64, Box<[u8]>, Box<[u8; 48]>);

/// winmm's state; connects to audiod the first time. Under the lock.
pub(crate) fn state() -> &'static mut State {
    // SAFETY: under the winrun lock; no reference is kept across a
    // `call_out`.
    let s = unsafe { &mut *STATE.0.get() };
    s.get_or_insert_with(|| {
        let audio = crate::audio_cap().and_then(|cap| Audio::connect(cap, AUDIO_BUFFER).ok());
        let mut st = State {
            audio,
            info: None,
            outs: Vec::new(),
            ins: Vec::new(),
            clients: Vec::new(),
            pump: false,
            sound: None,
        };
        st.info = st.audio.as_mut().and_then(|a| a.info().ok());
        st
    })
}

impl State {
    pub fn can_play(&self) -> bool {
        self.info.is_some_and(|i| i.flags & audio::CAN_PLAY != 0)
    }

    pub fn can_capture(&self) -> bool {
        // An input the user has not allowed yet counts as a device: opening
        // it makes the desktop ask (ADR-0090).
        self.info.is_some_and(|i| i.flags & (audio::CAN_CAPTURE | audio::ASK_CAPTURE) != 0)
    }
}

// ---- Formats and conversion ---------------------------------------------

/// A program's PCM format, from its `WAVEFORMATEX`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Format {
    pub rate: u32,
    pub channels: u16,
    pub bits: u16,
    pub float: bool,
    pub block: u16,
}

impl Format {
    /// Reads a `WAVEFORMATEX` (or `WAVEFORMATEXTENSIBLE`); None when it
    /// is not a format this converter plays.
    pub fn read(p: *const u8) -> Option<Format> {
        if p.is_null() {
            return None;
        }
        // SAFETY: the program passed a WAVEFORMATEX (18 bytes, more with
        // cbSize for the extensible form).
        let (tag, channels, rate, block, bits, extra) = unsafe {
            (
                (p as *const u16).read_unaligned(),
                (p.add(2) as *const u16).read_unaligned(),
                (p.add(4) as *const u32).read_unaligned(),
                (p.add(12) as *const u16).read_unaligned(),
                (p.add(14) as *const u16).read_unaligned(),
                (p.add(16) as *const u16).read_unaligned(),
            )
        };
        let float = match tag {
            WAVE_FORMAT_PCM => false,
            WAVE_FORMAT_IEEE_FLOAT => true,
            WAVE_FORMAT_EXTENSIBLE if extra >= 22 => {
                // SubFormat's first field: 1 PCM, 3 IEEE float (the
                // rest of the GUID is the same for both).
                // SAFETY: cbSize says the 22 extra bytes are there.
                match unsafe { (p.add(24) as *const u32).read_unaligned() } {
                    1 => false,
                    3 => true,
                    _ => return None,
                }
            }
            _ => return None,
        };
        let ok_bits = if float { bits == 32 } else { matches!(bits, 8 | 16 | 24 | 32) };
        let f = Format { rate, channels, bits, float, block };
        (ok_bits
            && (1..=8).contains(&channels)
            && (8000..=192_000).contains(&rate)
            && block as u32 == channels as u32 * bits as u32 / 8)
            .then_some(f)
    }

    /// The device format.
    pub fn device() -> Format {
        Format { rate: audio::RATE, channels: 2, bits: 16, float: false, block: FRAME as u16 }
    }

    /// Frame `i` of `data` as two 16-bit-range samples.
    fn frame(&self, data: &[u8], i: usize) -> [i32; 2] {
        let at = i * self.block as usize;
        let bytes = (self.bits / 8) as usize;
        let sample = |c: usize| -> i32 {
            let o = at + c * bytes;
            match (self.float, bytes) {
                (true, _) => {
                    let v = f32::from_le_bytes([data[o], data[o + 1], data[o + 2], data[o + 3]]);
                    // Clamped first: NaN becomes 0 through the cast.
                    (v.clamp(-1.0, 1.0) * 32767.0) as i32
                }
                (false, 1) => (data[o] as i32 - 128) << 8,
                (false, 2) => i16::from_le_bytes([data[o], data[o + 1]]) as i32,
                (false, 3) => i16::from_le_bytes([data[o + 1], data[o + 2]]) as i32,
                (false, _) => i16::from_le_bytes([data[o + 2], data[o + 3]]) as i32,
            }
        };
        let l = sample(0);
        let r = if self.channels > 1 { sample(1) } else { l };
        [l, r]
    }

    /// Writes one frame (two 16-bit-range samples) at `out[..block]`;
    /// mono gets the average, extra channels silence.
    fn put(&self, out: &mut [u8], f: [i32; 2]) {
        let bytes = (self.bits / 8) as usize;
        for c in 0..self.channels as usize {
            let v = match (c, self.channels) {
                (0, 1) => (f[0] + f[1]) / 2,
                (0, _) => f[0],
                (1, _) => f[1],
                _ => 0,
            }
            .clamp(-32768, 32767);
            let o = c * bytes;
            match (self.float, bytes) {
                (true, _) => out[o..o + 4].copy_from_slice(&(v as f32 / 32768.0).to_le_bytes()),
                (false, 1) => out[o] = ((v >> 8) + 128) as u8,
                (false, 2) => out[o..o + 2].copy_from_slice(&(v as i16).to_le_bytes()),
                (false, 3) => {
                    out[o] = 0;
                    out[o + 1..o + 3].copy_from_slice(&(v as i16).to_le_bytes());
                }
                (false, _) => {
                    out[o..o + 2].fill(0);
                    out[o + 2..o + 4].copy_from_slice(&(v as i16).to_le_bytes());
                }
            }
        }
    }
}

/// A rate and format converter (linear interpolation between frames).
pub(crate) struct Converter {
    from: Format,
    to: Format,
    /// Input frames per output frame, 32.32 fixed point.
    step: u64,
    /// Where the next output frame lies after `prev`, 32.32.
    pos: u64,
    prev: [i32; 2],
    cur: [i32; 2],
}

impl Converter {
    pub fn new(from: Format, to: Format) -> Converter {
        Converter {
            from,
            to,
            step: ((from.rate as u64) << 32) / to.rate as u64,
            pos: 1 << 32,
            prev: [0; 2],
            cur: [0; 2],
        }
    }

    /// Converts from `input` (whole frames of `from`) into `out` (whole
    /// frames of `to`). Returns (input bytes used, output bytes written).
    pub fn run(&mut self, input: &[u8], out: &mut [u8]) -> (usize, usize) {
        let in_frames = input.len() / self.from.block as usize;
        let out_frames = out.len() / self.to.block as usize;
        let ob = self.to.block as usize;
        let (mut i, mut o) = (0, 0);
        while o < out_frames {
            while self.pos >= 1 << 32 {
                if i == in_frames {
                    return (i * self.from.block as usize, o * ob);
                }
                self.prev = self.cur;
                self.cur = self.from.frame(input, i);
                i += 1;
                self.pos -= 1 << 32;
            }
            let t = (self.pos >> 16) as i64;
            let mix = |a: i32, b: i32| (a as i64 + (((b as i64 - a as i64) * t) >> 16)) as i32;
            let f = [mix(self.prev[0], self.cur[0]), mix(self.prev[1], self.cur[1])];
            self.to.put(&mut out[o * ob..(o + 1) * ob], f);
            o += 1;
            self.pos += self.step;
        }
        (i * self.from.block as usize, o * ob)
    }
}

// ---- Callbacks -----------------------------------------------------------

#[derive(Clone, Copy)]
struct Callback {
    kind: u32,
    target: u64,
    instance: u64,
}

/// A notice for the program, given after the lock is released.
struct Notice {
    cb: Callback,
    handle: u64,
    msg: u32,
    param: u64,
}

fn notify(n: &Notice) {
    type WaveProc = extern "win64" fn(u64, u32, u64, u64, u64);
    match n.cb.kind {
        CALLBACK_FUNCTION if n.cb.target != 0 => {
            // SAFETY: the program gave a waveOutProc/waveInProc.
            let f: WaveProc = unsafe { core::mem::transmute(n.cb.target) };
            call_out(|| f(n.handle, n.msg, n.cb.instance, n.param, 0));
        }
        CALLBACK_EVENT => {
            super::synch::SetEvent(n.cb.target);
        }
        CALLBACK_WINDOW => {
            super::user32::PostMessageW(n.cb.target, n.msg, n.handle, n.param);
        }
        CALLBACK_THREAD => {
            super::user32::PostThreadMessageW(n.cb.target as u32, n.msg, n.handle, n.param);
        }
        _ => {}
    }
}

fn notify_all(list: Vec<Notice>) {
    for n in &list {
        notify(n);
    }
}

// ---- Headers -------------------------------------------------------------

fn hdr_u32(h: u64, off: usize) -> u32 {
    // SAFETY: a WAVEHDR of the program (checked non-null and prepared).
    unsafe { ((h as usize + off) as *const u32).read_unaligned() }
}

fn set_hdr_u32(h: u64, off: usize, v: u32) {
    // SAFETY: as in `hdr_u32`.
    unsafe { ((h as usize + off) as *mut u32).write_unaligned(v) }
}

fn hdr_data<'a>(h: u64) -> &'a mut [u8] {
    // SAFETY: lpData points at dwBufferLength bytes of the program's.
    unsafe {
        let p = ((h as usize + HDR_DATA) as *const u64).read_unaligned();
        if p == 0 {
            return &mut [];
        }
        core::slice::from_raw_parts_mut(p as *mut u8, hdr_u32(h, HDR_LENGTH) as usize)
    }
}

fn flags_or(h: u64, set: u32, clear: u32) {
    set_hdr_u32(h, HDR_FLAGS, (hdr_u32(h, HDR_FLAGS) | set) & !clear);
}

fn check_header(h: u64, size: u32) -> Result<(), u32> {
    if h == 0 || size < HDR_SIZE {
        return Err(MMSYSERR_INVALPARAM);
    }
    Ok(())
}

// ---- waveOut -----------------------------------------------------------

struct WaveOut {
    stream: u64,
    format: Format,
    conv: Converter,
    cb: Callback,
    /// Headers waiting, the first one being converted from `offset`.
    queue: VecDeque<u64>,
    offset: usize,
    loops_left: u32,
    /// Device bytes written to audiod since the stream opened.
    sent: u64,
    /// Headers fully sent, with the device byte count their end reaches.
    sent_headers: VecDeque<(u64, u64)>,
    paused: bool,
    /// Device frames played before the last reset (positions start there).
    base: u64,
    played: u64,
    volume: u32,
}

fn out_dev(handle: u64) -> Option<&'static mut WaveOut> {
    let i = handle.checked_sub(HANDLE_BASE)? as usize;
    // SAFETY: the box lives as long as the slot; under the lock.
    state().outs.get_mut(i)?.as_deref_mut().map(|d| unsafe { &mut *(d as *mut WaveOut) })
}

fn in_dev(handle: u64) -> Option<&'static mut WaveIn> {
    let i = handle.checked_sub(HANDLE_BASE + 0x100)? as usize;
    // SAFETY: as in `out_dev`.
    state().ins.get_mut(i)?.as_deref_mut().map(|d| unsafe { &mut *(d as *mut WaveIn) })
}

extern "win64" fn waveOutGetNumDevs() -> u32 {
    state().can_play() as u32
}

/// The device name both waveOut and waveIn capabilities report.
const DEVICE_NAME: &str = "FoddiOS sound";

fn put_caps(out: *mut u8, size: u32, wide: bool, input: bool) -> u32 {
    let name_len = if wide { 64 } else { 32 };
    let tail = if input { 8 } else { 12 };
    let need = 8 + name_len + tail;
    if out.is_null() || (size as usize) < need {
        return MMSYSERR_INVALPARAM;
    }
    let mut caps = alloc::vec![0u8; need];
    caps[0..2].copy_from_slice(&0xffffu16.to_le_bytes()); // MM_UNMAPPED manufacturer
    caps[2..4].copy_from_slice(&0xffffu16.to_le_bytes());
    caps[4..8].copy_from_slice(&0x0100u32.to_le_bytes());
    for (i, ch) in DEVICE_NAME.encode_utf16().enumerate() {
        if wide {
            caps[8 + 2 * i..10 + 2 * i].copy_from_slice(&ch.to_le_bytes());
        } else {
            caps[8 + i] = ch as u8;
        }
    }
    let t = 8 + name_len;
    caps[t..t + 4].copy_from_slice(&0x000f_ffffu32.to_le_bytes()); // every WAVE_FORMAT_*
    caps[t + 4..t + 6].copy_from_slice(&2u16.to_le_bytes());
    if !input {
        // WAVECAPS_VOLUME | WAVECAPS_LRVOLUME | WAVECAPS_SAMPLEACCURATE
        caps[t + 8..t + 12].copy_from_slice(&0x2cu32.to_le_bytes());
    }
    // SAFETY: the program gave `size` >= need bytes.
    unsafe { core::ptr::copy_nonoverlapping(caps.as_ptr(), out, need) };
    MMSYSERR_NOERROR
}

fn device_id_ok(id: u64, present: bool) -> u32 {
    let id = id as u32;
    if !present {
        MMSYSERR_NODRIVER
    } else if id != 0 && id != WAVE_MAPPER && (id as u64) < HANDLE_BASE {
        MMSYSERR_BADDEVICEID
    } else {
        MMSYSERR_NOERROR
    }
}

extern "win64" fn waveOutGetDevCapsA(id: u64, out: *mut u8, size: u32) -> u32 {
    match device_id_ok(id, state().can_play()) {
        MMSYSERR_NOERROR => put_caps(out, size, false, false),
        e => e,
    }
}

extern "win64" fn waveOutGetDevCapsW(id: u64, out: *mut u8, size: u32) -> u32 {
    match device_id_ok(id, state().can_play()) {
        MMSYSERR_NOERROR => put_caps(out, size, true, false),
        e => e,
    }
}

fn callback(flags: u32, target: u64, instance: u64) -> Result<Callback, u32> {
    let kind = flags & CALLBACK_TYPEMASK;
    if !matches!(
        kind,
        CALLBACK_NULL | CALLBACK_WINDOW | CALLBACK_THREAD | CALLBACK_FUNCTION | CALLBACK_EVENT
    ) {
        return Err(MMSYSERR_INVALFLAG);
    }
    Ok(Callback { kind, target, instance })
}

extern "win64" fn waveOutOpen(
    out: *mut u64,
    id: u32,
    fmt: *const u8,
    cb: u64,
    instance: u64,
    flags: u32,
) -> u32 {
    let st = state();
    let e = device_id_ok(id as u64, st.can_play());
    if e != MMSYSERR_NOERROR {
        return e;
    }
    let Some(format) = Format::read(fmt) else { return WAVERR_BADFORMAT };
    if flags & WAVE_FORMAT_QUERY != 0 {
        return MMSYSERR_NOERROR;
    }
    if out.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let cb = match callback(flags, cb, instance) {
        Ok(c) => c,
        Err(e) => return e,
    };
    let Some(a) = st.audio.as_mut() else { return MMSYSERR_NODRIVER };
    let Ok(stream) = a.open(audio::PLAYBACK) else { return MMSYSERR_NOMEM };
    let dev = Box::new(WaveOut {
        stream,
        format,
        conv: Converter::new(format, Format::device()),
        cb,
        queue: VecDeque::new(),
        offset: 0,
        loops_left: 0,
        sent: 0,
        sent_headers: VecDeque::new(),
        paused: false,
        base: 0,
        played: 0,
        volume: 0xffff_ffff,
    });
    let slot = match st.outs.iter().position(Option::is_none) {
        Some(i) => i,
        None => {
            st.outs.push(None);
            st.outs.len() - 1
        }
    };
    st.outs[slot] = Some(dev);
    let handle = HANDLE_BASE + slot as u64;
    // SAFETY: the program passed a pointer to an HWAVEOUT.
    unsafe { out.write_unaligned(handle) };
    start_pump();
    notify(&Notice { cb, handle, msg: WOM_OPEN, param: 0 });
    MMSYSERR_NOERROR
}

extern "win64" fn waveOutClose(h: u64) -> u32 {
    let Some(d) = out_dev(h) else { return MMSYSERR_INVALHANDLE };
    if !d.queue.is_empty() || !d.sent_headers.is_empty() {
        return WAVERR_STILLPLAYING;
    }
    let cb = d.cb;
    let stream = d.stream;
    let st = state();
    if let Some(a) = st.audio.as_mut() {
        let _ = a.close(stream, true);
    }
    st.outs[(h - HANDLE_BASE) as usize] = None;
    notify(&Notice { cb, handle: h, msg: WOM_CLOSE, param: 0 });
    MMSYSERR_NOERROR
}

extern "win64" fn waveOutPrepareHeader(h: u64, hdr: u64, size: u32) -> u32 {
    if out_dev(h).is_none() {
        return MMSYSERR_INVALHANDLE;
    }
    prepare(hdr, size)
}

fn prepare(hdr: u64, size: u32) -> u32 {
    if let Err(e) = check_header(hdr, size) {
        return e;
    }
    flags_or(hdr, WHDR_PREPARED, 0);
    MMSYSERR_NOERROR
}

fn unprepare(hdr: u64, size: u32) -> u32 {
    if let Err(e) = check_header(hdr, size) {
        return e;
    }
    if hdr_u32(hdr, HDR_FLAGS) & WHDR_INQUEUE != 0 {
        return WAVERR_STILLPLAYING;
    }
    flags_or(hdr, 0, WHDR_PREPARED);
    MMSYSERR_NOERROR
}

extern "win64" fn waveOutUnprepareHeader(h: u64, hdr: u64, size: u32) -> u32 {
    if out_dev(h).is_none() {
        return MMSYSERR_INVALHANDLE;
    }
    unprepare(hdr, size)
}

extern "win64" fn waveOutWrite(h: u64, hdr: u64, size: u32) -> u32 {
    let Some(d) = out_dev(h) else { return MMSYSERR_INVALHANDLE };
    if let Err(e) = check_header(hdr, size) {
        return e;
    }
    let flags = hdr_u32(hdr, HDR_FLAGS);
    if flags & WHDR_PREPARED == 0 {
        return WAVERR_UNPREPARED;
    }
    if flags & WHDR_INQUEUE != 0 {
        return WAVERR_STILLPLAYING;
    }
    flags_or(hdr, WHDR_INQUEUE, WHDR_DONE);
    if d.queue.is_empty() {
        d.offset = 0;
        d.loops_left = loops_of(hdr);
    }
    d.queue.push_back(hdr);
    // Start at once rather than at the pump's next turn.
    let notices = feed_out(h);
    notify_all(notices);
    MMSYSERR_NOERROR
}

/// How many times a header plays: `dwLoops` for a header that both begins
/// and ends a loop, else once.
fn loops_of(hdr: u64) -> u32 {
    let f = hdr_u32(hdr, HDR_FLAGS);
    if f & WHDR_BEGINLOOP != 0 && f & WHDR_ENDLOOP != 0 {
        hdr_u32(hdr, HDR_LOOPS).max(1)
    } else {
        1
    }
}

extern "win64" fn waveOutPause(h: u64) -> u32 {
    match out_dev(h) {
        Some(d) => {
            d.paused = true;
            MMSYSERR_NOERROR
        }
        None => MMSYSERR_INVALHANDLE,
    }
}

extern "win64" fn waveOutRestart(h: u64) -> u32 {
    match out_dev(h) {
        Some(d) => {
            d.paused = false;
            let notices = feed_out(h);
            notify_all(notices);
            MMSYSERR_NOERROR
        }
        None => MMSYSERR_INVALHANDLE,
    }
}

/// Stops the sound and gives every buffer back as done.
extern "win64" fn waveOutReset(h: u64) -> u32 {
    let Some(d) = out_dev(h) else { return MMSYSERR_INVALHANDLE };
    let mut notices = Vec::new();
    let st = state();
    if let Some(a) = st.audio.as_mut() {
        let _ = a.close(d.stream, true);
        match a.open(audio::PLAYBACK) {
            Ok(s) => d.stream = s,
            Err(_) => return MMSYSERR_NOMEM,
        }
    }
    for (hdr, _) in d.sent_headers.drain(..) {
        flags_or(hdr, WHDR_DONE, WHDR_INQUEUE);
        notices.push(Notice { cb: d.cb, handle: h, msg: WOM_DONE, param: hdr });
    }
    for hdr in d.queue.drain(..) {
        flags_or(hdr, WHDR_DONE, WHDR_INQUEUE);
        notices.push(Notice { cb: d.cb, handle: h, msg: WOM_DONE, param: hdr });
    }
    d.sent = 0;
    d.base = 0;
    d.played = 0;
    d.offset = 0;
    d.paused = false;
    d.conv = Converter::new(d.format, Format::device());
    notify_all(notices);
    MMSYSERR_NOERROR
}

extern "win64" fn waveOutBreakLoop(h: u64) -> u32 {
    match out_dev(h) {
        Some(d) => {
            d.loops_left = 1;
            MMSYSERR_NOERROR
        }
        None => MMSYSERR_INVALHANDLE,
    }
}

/// Fills an MMTIME with a position of `frames` frames of `format`.
fn put_time(t: *mut u8, size: u32, frames: u64, format: Format) -> u32 {
    if t.is_null() || size < 8 {
        return MMSYSERR_INVALPARAM;
    }
    // SAFETY: an MMTIME of at least 8 bytes (wType and a DWORD).
    unsafe {
        let kind = (t as *const u32).read_unaligned();
        let (kind, v) = match kind {
            TIME_MS => (TIME_MS, frames * 1000 / format.rate as u64),
            TIME_SAMPLES => (TIME_SAMPLES, frames),
            _ => (TIME_BYTES, frames * format.block as u64),
        };
        (t as *mut u32).write_unaligned(kind);
        (t.add(4) as *mut u32).write_unaligned(v as u32);
    }
    MMSYSERR_NOERROR
}

extern "win64" fn waveOutGetPosition(h: u64, t: *mut u8, size: u32) -> u32 {
    let Some(d) = out_dev(h) else { return MMSYSERR_INVALHANDLE };
    let frames = (d.played - d.base) * d.format.rate as u64 / audio::RATE as u64;
    put_time(t, size, frames, d.format)
}

extern "win64" fn waveOutGetVolume(h: u64, out: *mut u32) -> u32 {
    if out.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let v = out_dev(h).map_or(0xffff_ffff, |d| d.volume);
    // SAFETY: the program passed a pointer to a DWORD.
    unsafe { out.write_unaligned(v) };
    MMSYSERR_NOERROR
}

extern "win64" fn waveOutSetVolume(h: u64, v: u32) -> u32 {
    let Some(d) = out_dev(h) else { return MMSYSERR_INVALHANDLE };
    d.volume = v;
    // One gain for both channels: their average, 0xffff = unchanged.
    let level = ((v & 0xffff) + (v >> 16)) / 2;
    let stream = d.stream;
    if let Some(a) = state().audio.as_mut() {
        let _ = a.gain(stream, level * 256 / 0xffff);
    }
    MMSYSERR_NOERROR
}

fn error_text(e: u32) -> &'static str {
    match e {
        MMSYSERR_NOERROR => "The command completed successfully.",
        MMSYSERR_BADDEVICEID => "The device ID is out of range.",
        MMSYSERR_INVALHANDLE => "The handle is not valid.",
        MMSYSERR_NODRIVER => "There is no sound device.",
        MMSYSERR_NOMEM => "There is not enough memory.",
        WAVERR_BADFORMAT => "The sound format is not supported.",
        WAVERR_STILLPLAYING => "The buffers are still playing.",
        WAVERR_UNPREPARED => "The buffer is not prepared.",
        _ => "An unknown error occurred.",
    }
}

fn put_text(e: u32, out: *mut u8, len: u32, wide: bool) -> u32 {
    if out.is_null() || len == 0 {
        return MMSYSERR_INVALPARAM;
    }
    let text = error_text(e);
    let n = text.len().min(len as usize - 1);
    // SAFETY: the program gave `len` characters.
    unsafe {
        for (i, b) in text.bytes().take(n).enumerate() {
            if wide {
                (out as *mut u16).add(i).write_unaligned(b as u16);
            } else {
                out.add(i).write(b);
            }
        }
        if wide {
            (out as *mut u16).add(n).write_unaligned(0);
        } else {
            out.add(n).write(0);
        }
    }
    MMSYSERR_NOERROR
}

extern "win64" fn waveOutGetErrorTextA(e: u32, out: *mut u8, len: u32) -> u32 {
    put_text(e, out, len, false)
}

extern "win64" fn waveOutGetErrorTextW(e: u32, out: *mut u8, len: u32) -> u32 {
    put_text(e, out, len, true)
}

extern "win64" fn waveOutGetID(h: u64, out: *mut u32) -> u32 {
    if out_dev(h).is_none() {
        return MMSYSERR_INVALHANDLE;
    }
    if out.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    // SAFETY: the program passed a pointer to a UINT.
    unsafe { out.write_unaligned(0) };
    MMSYSERR_NOERROR
}

extern "win64" fn waveOutMessage(_h: u64, _msg: u32, _p1: u64, _p2: u64) -> u32 {
    MMSYSERR_NOTSUPPORTED
}

/// Converts what device `h` has queued into audiod, up to `AHEAD_MS`
/// ahead of the card, and finishes the headers audiod has played.
fn feed_out(h: u64) -> Vec<Notice> {
    let mut notices = Vec::new();
    let Some(d) = out_dev(h) else { return notices };
    let Some(a) = state().audio.as_mut() else { return notices };
    let Ok((queued, frames, free)) = a.state(d.stream) else { return notices };
    d.played = d.base + frames;
    // Headers whose last frame audiod has played.
    let played_bytes = frames * FRAME as u64;
    while let Some(&(hdr, end)) = d.sent_headers.front() {
        if end > played_bytes {
            break;
        }
        d.sent_headers.pop_front();
        flags_or(hdr, WHDR_DONE, WHDR_INQUEUE);
        notices.push(Notice { cb: d.cb, handle: h, msg: WOM_DONE, param: hdr });
    }
    if d.paused {
        return notices;
    }
    let ahead = (audio::RATE as u64 * FRAME as u64 * AHEAD_MS / 1000) as usize;
    let mut budget = free.min(ahead.saturating_sub(queued)) / FRAME * FRAME;
    let mut buf = [0u8; 8192];
    while budget > 0 {
        let Some(&hdr) = d.queue.front() else { break };
        let data = hdr_data(hdr);
        let want = budget.min(buf.len());
        let (used, made) = d.conv.run(&data[d.offset.min(data.len())..], &mut buf[..want]);
        d.offset += used;
        if made > 0 {
            let taken = a.write(d.stream, &buf[..made]).unwrap_or(0);
            d.sent += taken as u64;
            budget -= made.min(budget);
        }
        if d.offset >= data.len() / d.format.block as usize * d.format.block as usize {
            // The whole header is converted: loop it or move on.
            if d.loops_left > 1 {
                d.loops_left -= 1;
                d.offset = 0;
                continue;
            }
            d.queue.pop_front();
            d.sent_headers.push_back((hdr, d.sent));
            d.offset = 0;
            if let Some(&next) = d.queue.front() {
                d.loops_left = loops_of(next);
            }
        } else if made == 0 {
            break;
        }
    }
    notices
}

// ---- waveIn ------------------------------------------------------------

struct WaveIn {
    /// The capture stream while recording.
    stream: Option<u64>,
    format: Format,
    conv: Converter,
    cb: Callback,
    queue: VecDeque<u64>,
    /// Bytes recorded so far (in the program's format).
    recorded: u64,
}

extern "win64" fn waveInGetNumDevs() -> u32 {
    state().can_capture() as u32
}

extern "win64" fn waveInGetDevCapsA(id: u64, out: *mut u8, size: u32) -> u32 {
    match device_id_ok(id, state().can_capture()) {
        MMSYSERR_NOERROR => put_caps(out, size, false, true),
        e => e,
    }
}

extern "win64" fn waveInGetDevCapsW(id: u64, out: *mut u8, size: u32) -> u32 {
    match device_id_ok(id, state().can_capture()) {
        MMSYSERR_NOERROR => put_caps(out, size, true, true),
        e => e,
    }
}

extern "win64" fn waveInOpen(
    out: *mut u64,
    id: u32,
    fmt: *const u8,
    cb: u64,
    instance: u64,
    flags: u32,
) -> u32 {
    let st = state();
    let e = device_id_ok(id as u64, st.can_capture());
    if e != MMSYSERR_NOERROR {
        return e;
    }
    let Some(format) = Format::read(fmt) else { return WAVERR_BADFORMAT };
    if flags & WAVE_FORMAT_QUERY != 0 {
        return MMSYSERR_NOERROR;
    }
    if out.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    let cb = match callback(flags, cb, instance) {
        Ok(c) => c,
        Err(e) => return e,
    };
    let dev = Box::new(WaveIn {
        stream: None,
        format,
        conv: Converter::new(Format::device(), format),
        cb,
        queue: VecDeque::new(),
        recorded: 0,
    });
    let slot = match st.ins.iter().position(Option::is_none) {
        Some(i) => i,
        None => {
            st.ins.push(None);
            st.ins.len() - 1
        }
    };
    st.ins[slot] = Some(dev);
    let handle = HANDLE_BASE + 0x100 + slot as u64;
    // SAFETY: the program passed a pointer to an HWAVEIN.
    unsafe { out.write_unaligned(handle) };
    start_pump();
    notify(&Notice { cb, handle, msg: WIM_OPEN, param: 0 });
    MMSYSERR_NOERROR
}

extern "win64" fn waveInClose(h: u64) -> u32 {
    let Some(d) = in_dev(h) else { return MMSYSERR_INVALHANDLE };
    if !d.queue.is_empty() {
        return WAVERR_STILLPLAYING;
    }
    stop_in(d);
    let cb = d.cb;
    state().ins[(h - HANDLE_BASE - 0x100) as usize] = None;
    notify(&Notice { cb, handle: h, msg: WIM_CLOSE, param: 0 });
    MMSYSERR_NOERROR
}

fn stop_in(d: &mut WaveIn) {
    if let (Some(s), Some(a)) = (d.stream.take(), state().audio.as_mut()) {
        let _ = a.close(s, true);
    }
}

extern "win64" fn waveInPrepareHeader(h: u64, hdr: u64, size: u32) -> u32 {
    if in_dev(h).is_none() {
        return MMSYSERR_INVALHANDLE;
    }
    prepare(hdr, size)
}

extern "win64" fn waveInUnprepareHeader(h: u64, hdr: u64, size: u32) -> u32 {
    if in_dev(h).is_none() {
        return MMSYSERR_INVALHANDLE;
    }
    unprepare(hdr, size)
}

extern "win64" fn waveInAddBuffer(h: u64, hdr: u64, size: u32) -> u32 {
    let Some(d) = in_dev(h) else { return MMSYSERR_INVALHANDLE };
    if let Err(e) = check_header(hdr, size) {
        return e;
    }
    let flags = hdr_u32(hdr, HDR_FLAGS);
    if flags & WHDR_PREPARED == 0 {
        return WAVERR_UNPREPARED;
    }
    if flags & WHDR_INQUEUE != 0 {
        return WAVERR_STILLPLAYING;
    }
    flags_or(hdr, WHDR_INQUEUE, WHDR_DONE);
    set_hdr_u32(hdr, HDR_RECORDED, 0);
    d.queue.push_back(hdr);
    MMSYSERR_NOERROR
}

extern "win64" fn waveInStart(h: u64) -> u32 {
    let Some(d) = in_dev(h) else { return MMSYSERR_INVALHANDLE };
    if d.stream.is_none() {
        let Some(a) = state().audio.as_mut() else { return MMSYSERR_NODRIVER };
        match a.open(audio::CAPTURE) {
            Ok(s) => d.stream = Some(s),
            Err(libfoddi::syscall::EACCES) => return MMSYSERR_NOTENABLED,
            Err(_) => return MMSYSERR_ERROR,
        }
    }
    MMSYSERR_NOERROR
}

/// Stops recording; the buffer being filled is given back with what it
/// holds (`waveInStop`), or every buffer (`waveInReset`).
fn stop_and_return(h: u64, all: bool) -> u32 {
    let Some(d) = in_dev(h) else { return MMSYSERR_INVALHANDLE };
    let mut notices = feed_in(h);
    stop_in(d);
    while let Some(&hdr) = d.queue.front() {
        if !all && hdr_u32(hdr, HDR_RECORDED) == 0 {
            break;
        }
        d.queue.pop_front();
        flags_or(hdr, WHDR_DONE, WHDR_INQUEUE);
        notices.push(Notice { cb: d.cb, handle: h, msg: WIM_DATA, param: hdr });
        if !all {
            break;
        }
    }
    d.conv = Converter::new(Format::device(), d.format);
    notify_all(notices);
    MMSYSERR_NOERROR
}

extern "win64" fn waveInStop(h: u64) -> u32 {
    stop_and_return(h, false)
}

extern "win64" fn waveInReset(h: u64) -> u32 {
    let r = stop_and_return(h, true);
    if let Some(d) = in_dev(h) {
        d.recorded = 0;
    }
    r
}

extern "win64" fn waveInGetPosition(h: u64, t: *mut u8, size: u32) -> u32 {
    let Some(d) = in_dev(h) else { return MMSYSERR_INVALHANDLE };
    put_time(t, size, d.recorded / d.format.block as u64, d.format)
}

extern "win64" fn waveInGetID(h: u64, out: *mut u32) -> u32 {
    if in_dev(h).is_none() {
        return MMSYSERR_INVALHANDLE;
    }
    if out.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    // SAFETY: the program passed a pointer to a UINT.
    unsafe { out.write_unaligned(0) };
    MMSYSERR_NOERROR
}

extern "win64" fn waveInGetErrorTextA(e: u32, out: *mut u8, len: u32) -> u32 {
    put_text(e, out, len, false)
}

extern "win64" fn waveInGetErrorTextW(e: u32, out: *mut u8, len: u32) -> u32 {
    put_text(e, out, len, true)
}

extern "win64" fn waveInMessage(_h: u64, _msg: u32, _p1: u64, _p2: u64) -> u32 {
    MMSYSERR_NOTSUPPORTED
}

/// Copies what audiod recorded into the device's buffers; full buffers
/// go back to the program.
fn feed_in(h: u64) -> Vec<Notice> {
    let mut notices = Vec::new();
    let Some(d) = in_dev(h) else { return notices };
    let Some(stream) = d.stream else { return notices };
    let Some(a) = state().audio.as_mut() else { return notices };
    let mut buf = [0u8; 8192];
    loop {
        let Ok(n) = a.read(stream, &mut buf) else {
            // The user took the permission back: audiod closed the stream,
            // and waveInStart asks for a new one.
            libfoddi::println!("winrun: the recording was stopped");
            d.stream = None;
            break;
        };
        if n == 0 {
            break;
        }
        let mut at = 0;
        while at < n {
            let Some(&hdr) = d.queue.front() else {
                // No buffer: what was recorded is lost, as on Windows.
                at = n;
                continue;
            };
            let data = hdr_data(hdr);
            let filled = hdr_u32(hdr, HDR_RECORDED) as usize;
            let room = (data.len() - filled.min(data.len())) / d.format.block as usize
                * d.format.block as usize;
            let (used, made) = d.conv.run(&buf[at..n], &mut data[filled..filled + room]);
            at += used;
            d.recorded += made as u64;
            set_hdr_u32(hdr, HDR_RECORDED, (filled + made) as u32);
            if made == room {
                d.queue.pop_front();
                flags_or(hdr, WHDR_DONE, WHDR_INQUEUE);
                notices.push(Notice { cb: d.cb, handle: h, msg: WIM_DATA, param: hdr });
            } else if used == 0 {
                break;
            }
        }
        if n < buf.len() {
            break;
        }
    }
    notices
}

// ---- The pump ------------------------------------------------------------

fn start_pump() {
    let st = state();
    if st.pump {
        return;
    }
    st.pump = threads::create(pump as *const () as u64, 0, 64 << 10, false, false).is_some();
}

/// Feeds every open device every 10 ms; ends when none is left.
extern "win64" fn pump(_: u64) -> u32 {
    loop {
        threads::ensure_locked();
        let st = state();
        let outs: Vec<u64> = (0..st.outs.len())
            .filter(|&i| st.outs[i].is_some())
            .map(|i| HANDLE_BASE + i as u64)
            .collect();
        let ins: Vec<u64> = (0..st.ins.len())
            .filter(|&i| st.ins[i].is_some())
            .map(|i| HANDLE_BASE + 0x100 + i as u64)
            .collect();
        let clients = st.clients.clone();
        if outs.is_empty() && ins.is_empty() && clients.is_empty() {
            st.pump = false;
            threads::unlock();
            return 0;
        }
        let mut notices = Vec::new();
        for h in outs {
            notices.extend(feed_out(h));
        }
        for h in ins {
            notices.extend(feed_in(h));
        }
        for c in clients {
            super::mmdevapi::pump_client(c);
        }
        notify_all(notices);
        sound_tick();
        threads::unlock();
        syscall::sleep_ms(10);
    }
}

/// Starts the pump for WASAPI clients too.
pub(crate) fn ensure_pump() {
    start_pump();
}

// ---- PlaySound -----------------------------------------------------------

const SND_ASYNC: u32 = 0x1;
const SND_NODEFAULT: u32 = 0x2;
const SND_MEMORY: u32 = 0x4;
const SND_LOOP: u32 = 0x8;
const SND_NOSTOP: u32 = 0x10;
const SND_PURGE: u32 = 0x40;
const SND_ALIAS: u32 = 0x1_0000;
const SND_FILENAME: u32 = 0x2_0000;
const SND_RESOURCE: u32 = 0x4_0004;

/// The format and samples of a RIFF WAVE file.
fn parse_wave(b: &[u8]) -> Option<(Format, &[u8])> {
    if b.len() < 12 || &b[0..4] != b"RIFF" || &b[8..12] != b"WAVE" {
        return None;
    }
    let (mut at, mut format, mut data) = (12, None, None);
    while at + 8 <= b.len() {
        let size = u32::from_le_bytes([b[at + 4], b[at + 5], b[at + 6], b[at + 7]]) as usize;
        let body = &b[at + 8..b.len().min(at + 8 + size)];
        match &b[at..at + 4] {
            b"fmt " if body.len() >= 16 => {
                let mut fmt = [0u8; 40];
                let n = body.len().min(40);
                fmt[..n].copy_from_slice(&body[..n]);
                if n < 18 {
                    fmt[16] = 0;
                    fmt[17] = 0;
                }
                format = Format::read(fmt.as_ptr());
            }
            b"data" => data = Some(body),
            _ => {}
        }
        at += 8 + size + (size & 1);
    }
    Some((format?, data?))
}

/// The bytes of the sound `name` names under `flags`, or None.
fn sound_bytes(name: u64, module: u64, flags: u32, wide: bool) -> Option<Vec<u8>> {
    let text = || {
        if wide {
            super::com::wide_arg(name as *const u16)
        } else {
            // SAFETY: a NUL-terminated string of the program's.
            Some(String::from_utf8_lossy(unsafe { super::cstr(name as *const u8) }).into_owned())
        }
    };
    if flags & SND_MEMORY != 0 {
        // SAFETY: the program points at a whole WAVE file in memory; its
        // RIFF size says how long it is.
        let len = unsafe { ((name + 4) as *const u32).read_unaligned() } as usize + 8;
        // SAFETY: as above.
        return Some(unsafe { core::slice::from_raw_parts(name as *const u8, len) }.to_vec());
    }
    if flags & SND_RESOURCE == SND_RESOURCE {
        let wave: Vec<u16> = "WAVE".encode_utf16().chain(Some(0)).collect();
        let name_arg = if name >> 16 == 0 {
            name
        } else {
            let s = text()?;
            let w: Vec<u16> = s.encode_utf16().chain(Some(0)).collect();
            let r = super::rsrc::FindResourceW(module, w.as_ptr() as u64, wave.as_ptr() as u64);
            return resource_bytes(module, r);
        };
        let r = super::rsrc::FindResourceW(module, name_arg, wave.as_ptr() as u64);
        return resource_bytes(module, r);
    }
    if flags & SND_ALIAS != 0 {
        return None;
    }
    let path = text()?;
    crate::files::read_all(&path).ok()
}

fn resource_bytes(module: u64, r: u64) -> Option<Vec<u8>> {
    if r == 0 {
        return None;
    }
    let at = super::rsrc::LoadResource(module, r);
    let size = super::rsrc::SizeofResource(module, r);
    // SAFETY: the resource data lies in the loaded image.
    (at != 0)
        .then(|| unsafe { core::slice::from_raw_parts(at as *const u8, size as usize) }.to_vec())
}

fn stop_sound() {
    let st = state();
    if let Some((h, _, _)) = st.sound.take() {
        if let Some(d) = out_dev(h) {
            d.queue.clear();
            d.sent_headers.clear();
        }
        waveOutReset(h);
        waveOutClose(h);
    }
}

/// Ends a `PlaySound` sound that has finished (called by the pump).
fn sound_tick() {
    let st = state();
    let Some((_, _, hdr)) = st.sound.as_ref() else { return };
    if hdr_u32(hdr.as_ptr() as u64, HDR_FLAGS) & WHDR_DONE != 0 {
        stop_sound();
    }
}

fn play_sound(name: u64, module: u64, flags: u32, wide: bool) -> i32 {
    if name == 0 || flags & SND_PURGE != 0 {
        stop_sound();
        return 1;
    }
    if flags & SND_NOSTOP != 0 && state().sound.is_some() {
        return 0;
    }
    let Some(bytes) = sound_bytes(name, module, flags, wide) else {
        // A system sound (alias) or a missing file: Windows plays the
        // default sound unless SND_NODEFAULT; FoddiOS has none.
        return (flags & SND_ALIAS != 0 || flags & SND_NODEFAULT == 0) as i32;
    };
    let Some((format, data)) = parse_wave(&bytes) else { return 0 };
    stop_sound();
    let data: Box<[u8]> = data.into();
    let mut fmt = [0u8; 18];
    fmt[0..2].copy_from_slice(&(if format.float { 3u16 } else { 1u16 }).to_le_bytes());
    fmt[2..4].copy_from_slice(&format.channels.to_le_bytes());
    fmt[4..8].copy_from_slice(&format.rate.to_le_bytes());
    fmt[8..12].copy_from_slice(&(format.rate * format.block as u32).to_le_bytes());
    fmt[12..14].copy_from_slice(&format.block.to_le_bytes());
    fmt[14..16].copy_from_slice(&format.bits.to_le_bytes());
    let mut h = 0u64;
    if waveOutOpen(&mut h, WAVE_MAPPER, fmt.as_ptr(), 0, 0, 0) != MMSYSERR_NOERROR {
        return 0;
    }
    let mut hdr = Box::new([0u8; 48]);
    let hp = hdr.as_mut_ptr() as u64;
    // SAFETY: the header is ours, 48 bytes.
    unsafe {
        (hp as *mut u64).write_unaligned(data.as_ptr() as u64);
        ((hp + 8) as *mut u32).write_unaligned(data.len() as u32);
    }
    if flags & SND_LOOP != 0 {
        set_hdr_u32(hp, HDR_LOOPS, u32::MAX);
        set_hdr_u32(hp, HDR_FLAGS, WHDR_BEGINLOOP | WHDR_ENDLOOP);
    }
    waveOutPrepareHeader(h, hp, HDR_SIZE);
    state().sound = Some((h, data, hdr));
    waveOutWrite(h, hp, HDR_SIZE);
    if flags & SND_ASYNC == 0 && flags & SND_LOOP == 0 {
        // Synchronous: wait until it has played.
        loop {
            let done = match state().sound.as_ref() {
                Some((sh, _, hd)) if *sh == h => {
                    hdr_u32(hd.as_ptr() as u64, HDR_FLAGS) & WHDR_DONE != 0
                }
                _ => true,
            };
            if done {
                break;
            }
            call_out(|| syscall::sleep_ms(10));
        }
        if state().sound.as_ref().is_some_and(|s| s.0 == h) {
            stop_sound();
        }
    }
    1
}

extern "win64" fn PlaySoundA(name: u64, module: u64, flags: u32) -> i32 {
    play_sound(name, module, flags, false)
}

extern "win64" fn PlaySoundW(name: u64, module: u64, flags: u32) -> i32 {
    play_sound(name, module, flags, true)
}

/// `sndPlaySound` takes the same low flags, and a file name or alias.
extern "win64" fn sndPlaySoundA(name: u64, flags: u32) -> i32 {
    let kind = if flags & SND_MEMORY != 0 { 0 } else { SND_FILENAME };
    play_sound(name, 0, (flags & 0xff) | kind, false)
}

extern "win64" fn sndPlaySoundW(name: u64, flags: u32) -> i32 {
    let kind = if flags & SND_MEMORY != 0 { 0 } else { SND_FILENAME };
    play_sound(name, 0, (flags & 0xff) | kind, true)
}

// ---- Timers ------------------------------------------------------------

/// Milliseconds since the system started.
extern "win64" fn timeGetTime() -> u32 {
    syscall::uptime_ms() as u32
}

/// FoddiOS's timers already have a resolution of 1 ms or better.
extern "win64" fn timeBeginPeriod(period: u32) -> u32 {
    if period == 0 { 97 } else { MMSYSERR_NOERROR } // TIMERR_NOCANDO
}

extern "win64" fn timeEndPeriod(period: u32) -> u32 {
    timeBeginPeriod(period)
}

extern "win64" fn timeGetDevCaps(caps: *mut u32, size: u32) -> u32 {
    if caps.is_null() || size < 8 {
        return 97; // TIMERR_NOCANDO
    }
    // SAFETY: a TIMECAPS (two UINTs).
    unsafe {
        caps.write_unaligned(1);
        caps.add(1).write_unaligned(1_000_000);
    }
    MMSYSERR_NOERROR
}

extern "win64" fn timeGetSystemTime(t: *mut u8, size: u32) -> u32 {
    if t.is_null() || size < 8 {
        return MMSYSERR_INVALPARAM;
    }
    // SAFETY: an MMTIME of at least 8 bytes.
    unsafe {
        (t as *mut u32).write_unaligned(TIME_MS);
        (t.add(4) as *mut u32).write_unaligned(timeGetTime());
    }
    MMSYSERR_NOERROR
}
