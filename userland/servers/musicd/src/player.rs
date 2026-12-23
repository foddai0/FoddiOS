//! The queue and the sound: decodes ahead, hands `audiod` what it takes
//! and knows which moment of which song is heard now.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use foddi_music::Decoder;
use foddi_music::resample::Resampler;
use libfoddi::audio::{Audio, FRAME, PLAYBACK, RATE};
use libfoddi::fs::{FileInfo, Mount};
use libfoddi::ipc::{self, Handle};
use libfoddi::println;
use libfoddi::syscall::{EINVAL, EIO, ENOENT};

use crate::library::{File, Library};

/// Where the buffer shared with audiod is mapped.
const AUDIO_BUF: u64 = 0x1100_0000;
/// Sound decoded ahead of what audiod holds, in samples (2 s): a slow
/// disk is not heard.
const AHEAD: usize = 2 * 2 * RATE as usize;
/// The most decoded in one go (half a second), so that the service
/// answers meanwhile.
const AT_ONCE: usize = RATE as usize;
/// The music's loudness, and while somebody speaks (of 256).
const GAIN: u32 = 256;
const GAIN_LOW: u32 = 48;
/// "Previous" goes to the start of a song that has played this long.
const RESTART_MS: u64 = 3000;

/// The song being decoded, which may come after the one that is heard.
struct Source {
    file: FileInfo,
    decoder: Decoder,
    resampler: Resampler,
    at: usize,
}

/// From sample frame `from` of the stream on, song number `at` of the
/// queue is heard, from its moment `ms`.
#[derive(Clone, Copy)]
struct Mark {
    from: u64,
    at: usize,
    ms: u64,
}

pub struct Player {
    server: Handle,
    audio: Option<Audio>,
    stream: Option<u64>,
    pub queue: Vec<u32>,
    /// The song that is heard or paused, and where it was paused.
    at: usize,
    paused_ms: u64,
    source: Option<Source>,
    marks: VecDeque<Mark>,
    /// Decoded samples that audiod has not taken yet.
    ahead: Vec<i16>,
    /// Frames decoded for this stream.
    made: u64,
    gain: u32,
}

impl Player {
    pub fn new(server: Handle) -> Player {
        Player {
            server,
            audio: None,
            stream: None,
            queue: Vec::new(),
            at: 0,
            paused_ms: 0,
            source: None,
            marks: VecDeque::new(),
            ahead: Vec::new(),
            made: 0,
            gain: GAIN,
        }
    }

    pub fn playing(&self) -> bool {
        self.stream.is_some()
    }

    /// Its number in the queue.
    pub fn at(&self) -> usize {
        self.at
    }

    /// The song that is heard or paused.
    pub fn song(&self) -> Option<u32> {
        self.queue.get(self.at).copied()
    }

    /// Opens a stream. audiod may have given the session of an idle player
    /// to somebody else: then a new one is made.
    fn open_stream(&mut self) -> Result<(), i64> {
        for _ in 0..2 {
            if self.audio.is_none() {
                self.audio = Some(Audio::connect(self.server, AUDIO_BUF)?);
            }
            let Some(a) = self.audio.as_mut() else { return Err(EINVAL) };
            match a.open(PLAYBACK) {
                Ok(s) => {
                    let _ = a.gain(s, self.gain);
                    self.stream = Some(s);
                    return Ok(());
                }
                Err(EINVAL) => {
                    self.audio = None;
                    let _ = ipc::mem_unmap(AUDIO_BUF);
                }
                Err(e) => return Err(e),
            }
        }
        Err(EIO)
    }

    /// Ends the sound at once; the queue stays.
    fn silence(&mut self, disk: &mut Option<Mount>) {
        if let (Some(s), Some(a)) = (self.stream.take(), self.audio.as_mut()) {
            let _ = a.close(s, true);
        }
        self.drop_source(disk);
        self.marks.clear();
        self.ahead.clear();
        self.made = 0;
    }

    fn drop_source(&mut self, disk: &mut Option<Mount>) {
        if let (Some(s), Some(d)) = (self.source.take(), disk.as_mut()) {
            d.close(s.file);
        }
    }

    /// Opens song `at` of the queue at `ms` for decoding.
    fn load(&mut self, disk: &mut Option<Mount>, lib: &Library, at: usize, ms: u64) -> Option<()> {
        self.drop_source(disk);
        let song = lib.song(*self.queue.get(at)?)?;
        let d = disk.as_mut()?;
        let file = d.open(&song.path).ok()?;
        let mut f = File { disk: d, info: &file };
        let Ok(mut decoder) = Decoder::open(&mut f) else {
            d.close(file);
            return None;
        };
        let info = decoder.info();
        let mut ms = ms;
        if ms > 0 {
            ms = decoder.seek(&mut f, ms * info.rate as u64 / 1000) * 1000 / info.rate as u64;
        }
        let resampler = Resampler::new(info.rate, RATE);
        self.marks.push_back(Mark { from: self.made, at, ms });
        self.source = Some(Source { file, decoder, resampler, at });
        println!("musicd: song {} of {}, {} Hz", at + 1, self.queue.len(), info.rate);
        Some(())
    }

    /// Plays from song `at` of the queue, from its moment `ms`. Songs that
    /// cannot be read are passed over.
    pub fn start(
        &mut self,
        disk: &mut Option<Mount>,
        lib: &Library,
        at: usize,
        ms: u64,
    ) -> Result<(), i64> {
        self.silence(disk);
        self.open_stream()?;
        for (k, at) in (at..self.queue.len()).enumerate() {
            if self.load(disk, lib, at, if k == 0 { ms } else { 0 }).is_some() {
                self.at = at;
                self.fill(disk, lib);
                return Ok(());
            }
        }
        self.silence(disk);
        Err(ENOENT)
    }

    pub fn pause(&mut self, disk: &mut Option<Mount>) {
        if self.playing() {
            self.paused_ms = self.position_ms();
            self.silence(disk);
        }
    }

    pub fn resume(&mut self, disk: &mut Option<Mount>, lib: &Library) -> Result<(), i64> {
        if self.playing() {
            return Ok(());
        }
        self.start(disk, lib, self.at, self.paused_ms)
    }

    pub fn stop(&mut self, disk: &mut Option<Mount>) {
        self.silence(disk);
        self.queue.clear();
        (self.at, self.paused_ms) = (0, 0);
    }

    /// Goes to song `at` at `ms`, and stays paused if it was.
    pub fn go(
        &mut self,
        disk: &mut Option<Mount>,
        lib: &Library,
        at: usize,
        ms: u64,
    ) -> Result<(), i64> {
        if at >= self.queue.len() {
            return Err(ENOENT);
        }
        if self.playing() {
            return self.start(disk, lib, at, ms);
        }
        (self.at, self.paused_ms) = (at, ms);
        Ok(())
    }

    pub fn step(&mut self, disk: &mut Option<Mount>, lib: &Library, by: i64) -> Result<(), i64> {
        if self.queue.is_empty() {
            return Err(ENOENT);
        }
        if by < 0 && (self.position_ms() > RESTART_MS || self.at == 0) {
            return self.go(disk, lib, self.at, 0);
        }
        let n = self.queue.len() as i64;
        self.go(disk, lib, (self.at as i64 + by).rem_euclid(n) as usize, 0)
    }

    /// Stream frames that were heard.
    fn heard(&mut self) -> u64 {
        let queued = match (self.stream, self.audio.as_mut()) {
            (Some(s), Some(a)) => a.state(s).map_or(0, |s| s.0),
            _ => 0,
        };
        self.made.saturating_sub((self.ahead.len() / 2 + queued / FRAME) as u64)
    }

    pub fn position_ms(&mut self) -> u64 {
        if !self.playing() {
            return self.paused_ms;
        }
        let heard = self.heard();
        self.marks.front().map_or(0, |m| m.ms + heard.saturating_sub(m.from) * 1000 / RATE as u64)
    }

    /// Lowers the music while somebody speaks.
    pub fn duck(&mut self, low: bool) {
        self.gain = if low { GAIN_LOW } else { GAIN };
        if let (Some(s), Some(a)) = (self.stream, self.audio.as_mut()) {
            let _ = a.gain(s, self.gain);
        }
    }

    /// Decodes a little and hands over what audiod takes.
    fn fill(&mut self, disk: &mut Option<Mount>, lib: &Library) {
        let until = (self.ahead.len() + AT_ONCE).min(AHEAD);
        let mut part = Vec::new();
        while self.ahead.len() < until {
            let Some(src) = self.source.as_mut() else { break };
            let Some(d) = disk.as_mut() else { break };
            part.clear();
            let before = self.ahead.len();
            let more = src.decoder.next(&mut File { disk: d, info: &src.file }, &mut part);
            if more {
                src.resampler.push(&part, &mut self.ahead);
            } else {
                src.resampler.finish(&mut self.ahead);
            }
            self.made += ((self.ahead.len() - before) / 2) as u64;
            if !more {
                // The next song follows without a gap.
                let next = src.at + 1;
                self.drop_source(disk);
                for at in next..self.queue.len() {
                    if self.load(disk, lib, at, 0).is_some() {
                        break;
                    }
                }
            }
        }
        let (Some(s), Some(a)) = (self.stream, self.audio.as_mut()) else { return };
        while !self.ahead.is_empty() {
            // SAFETY: samples are plain numbers; the slice covers exactly
            // the vector's.
            let bytes = unsafe {
                core::slice::from_raw_parts(self.ahead.as_ptr() as *const u8, self.ahead.len() * 2)
            };
            match a.write(s, bytes) {
                Ok(n) if n >= FRAME => {
                    self.ahead.drain(..n / 2);
                }
                _ => break,
            }
        }
    }

    /// Called about ten times a second while music plays. Returns true
    /// when another song is heard or the music ended.
    pub fn tick(&mut self, disk: &mut Option<Mount>, lib: &Library) -> bool {
        if !self.playing() {
            return false;
        }
        self.fill(disk, lib);
        let heard = self.heard();
        let mut changed = false;
        while self.marks.get(1).is_some_and(|m| m.from <= heard) {
            self.marks.pop_front();
            changed = true;
        }
        if let Some(m) = self.marks.front() {
            self.at = m.at;
        }
        if self.source.is_none() && self.ahead.is_empty() && heard >= self.made {
            self.silence(disk);
            (self.at, self.paused_ms) = (0, 0);
            println!("musicd: the end of the queue");
            changed = true;
        }
        changed
    }

    /// The library changed: songs that are gone leave the queue.
    pub fn forget_missing(&mut self, disk: &mut Option<Mount>, lib: &Library) {
        if self.queue.iter().all(|id| lib.song(*id).is_some()) {
            return;
        }
        let now = self.song();
        let (playing, ms) = (self.playing(), self.position_ms());
        self.queue.retain(|id| lib.song(*id).is_some());
        match self.queue.iter().position(|id| Some(*id) == now) {
            Some(at) if playing => {
                let _ = self.start(disk, lib, at, ms);
            }
            Some(at) => self.at = at,
            None => {
                self.silence(disk);
                (self.at, self.paused_ms) = (0, 0);
            }
        }
    }
}
