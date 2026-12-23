//! `voiced`: the voice service (ADR-0109).
//!
//! While a client asks it to, it listens to the microphone through
//! `audiod`, lowers the music meanwhile (`musicd`), finds where the
//! sentence ends from the silence after it, and turns the sentence into
//! text with the speech model in `FoddiOS/models` (`foddi-speech`). The
//! sound stays in its memory and is dropped as soon as the text is made:
//! it is never written to disk and never sent anywhere. The journal says
//! that something was heard, never what.
//!
//! Test images put `FoddiOS/llm-test/voice-test` on the disk: then the
//! test sound and the tiny test model take the place of the microphone and
//! of the real model, so a boot test checks the whole path. Images people
//! download ignore it.
//!
//! Capabilities: 0 = its endpoint (RECV), 1 = vfs (SEND), 2 = `audiod`
//! (its own badge, which records only with the user's permission),
//! 3 = `musicd` (the voice badge: lower the music, read names).

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use foddi_llm::gguf::Gguf;
use foddi_speech::listen::{EndPoint, Heard, Resampler};
use foddi_speech::model::Model;
use libfoddi::audio::{self, Audio};
use libfoddi::fs::{Clients, MAX_CLIENTS, Mount};
use libfoddi::ipc::{self, Handle, Message, NO_CAP};
use libfoddi::music::Music;
use libfoddi::println;
use libfoddi::syscall::{self, EACCES, EBUSY, EINVAL, ENOENT};
use libfoddi::voice::*;

libfoddi::entry!(main);
libfoddi::heap!();

const ENDPOINT: Handle = 0;
const VFS: Handle = 1;
const AUDIOD: Handle = 2;
const MUSICD: Handle = 3;

const RELEASE: bool = option_env!("FODDIOS_RELEASE").is_some();

const DISK_BUF: u64 = 0x1000_0000;
const AUDIO_BUF: u64 = 0x1001_0000;
const MUSIC_BUF: u64 = 0x1002_0000;
/// Client buffers, a 16 MiB window each.
const CLIENTS_BASE: u64 = 0x1_0000_0000;

const MODELS_DIR: &str = "FoddiOS/models";
const TEST_MARK: &str = "FoddiOS/llm-test/voice-test";
const TEST_MODEL: &str = "FoddiOS/llm-test/tiny-whisper-f32.gguf";
const TEST_SOUND: &str = "FoddiOS/llm-test/sound.f32";
/// The tiny test model's reference answer has this many tokens.
const TEST_TOKENS: usize = 10;

/// Timer bit and period of reading the microphone.
const TICK: u64 = 1;
const TICK_MS: u64 = 40;
/// Silence kept after the last word, so the model hears its end.
const TAIL: usize = 16_000 / 5;

struct Service {
    clients: Clients,
    watchers: [Option<(Handle, u64)>; MAX_CLIENTS],
    timer: Handle,
    disk: Option<Mount>,
    audio: Option<Audio>,
    music: Option<Music>,
    test: bool,
    /// The model, loaded the first time somebody speaks, and kept.
    model: Option<Model<'static>>,
    state: u64,
    /// The client that asked for the sentence: only it gets the text.
    owner: Option<usize>,
    lang: u64,
    stream: Option<u64>,
    resampler: Resampler,
    endpoint: EndPoint,
    samples: Vec<f32>,
    level: u8,
    text: String,
    sentence: u64,
    ms: u64,
}

impl Service {
    fn changed(&self) {
        for (n, bits) in self.watchers.iter().flatten() {
            let _ = ipc::notify_signal(*n, *bits);
        }
    }

    fn set(&mut self, state: u64) {
        self.state = state;
        self.changed();
    }

    fn disk(&mut self) -> Result<&mut Mount, i64> {
        if self.disk.is_none() {
            self.disk = Some(Mount::connect(VFS, "disk", DISK_BUF)?);
            self.test = !RELEASE && self.disk.as_mut().is_some_and(|d| d.open(TEST_MARK).is_ok());
            if self.test {
                println!("voiced: test mode, the test sound instead of the microphone");
            }
        }
        self.disk.as_mut().ok_or(ENOENT)
    }

    /// The first speech model in `FoddiOS/models`, or the test model.
    fn model_path(&mut self) -> Result<String, i64> {
        let test = {
            self.disk()?;
            self.test
        };
        if test {
            return Ok(String::from(TEST_MODEL));
        }
        let d = self.disk()?;
        let dir = d.open(MODELS_DIR)?;
        let mut found = None;
        let mut i = 0;
        while let Ok(Some(e)) = d.read_dir(&dir, i) {
            i += 1;
            let name = e.name();
            if name.starts_with("whisper") && name.ends_with(".gguf") {
                found = Some(alloc::format!("{MODELS_DIR}/{name}"));
                break;
            }
        }
        d.close(dir);
        found.ok_or(ENOENT)
    }

    fn load_model(&mut self) -> Result<(), i64> {
        if self.model.is_some() {
            return Ok(());
        }
        let path = self.model_path()?;
        let data = read(self.disk()?, &path).ok_or(ENOENT)?;
        // Kept for as long as voiced runs: the model borrows from it.
        let data: &'static [u8] = Box::leak(data.into_boxed_slice());
        let file = Gguf::parse(data).map_err(|_| EINVAL)?;
        let model = Model::load(&file).map_err(|e| {
            println!("voiced: the speech model cannot be used: {e:?}");
            EINVAL
        })?;
        println!(
            "voiced: speech model ready ({} layers, {} mel bands)",
            model.config.n_text_layer, model.config.n_mels
        );
        self.model = Some(model);
        Ok(())
    }

    fn listen(&mut self, slot: usize, lang: u64) -> Result<(), i64> {
        if matches!(self.state, STATE_LISTENING | STATE_THINKING) {
            return Err(EBUSY);
        }
        self.load_model()?;
        self.text.clear();
        self.owner = Some(slot);
        self.lang = lang;
        self.samples.clear();
        self.resampler = Resampler::new();
        self.endpoint = EndPoint::new();
        self.level = 0;
        if !self.test {
            if self.audio.is_none() {
                self.audio = Some(Audio::connect(AUDIOD, AUDIO_BUF)?);
            }
            let stream = self.audio.as_mut().ok_or(ENOENT)?.open(audio::CAPTURE)?;
            self.stream = Some(stream);
            self.duck(true);
        }
        println!("voiced: listening");
        self.set(STATE_LISTENING);
        let _ = ipc::notify_after(self.timer, TICK, TICK_MS);
        Ok(())
    }

    fn duck(&mut self, low: bool) {
        if self.music.is_none() {
            self.music = Music::connect(MUSICD, MUSIC_BUF).ok();
        }
        if let Some(m) = self.music.as_mut() {
            let _ = m.duck(low);
        }
    }

    /// Closes the microphone.
    fn close(&mut self) {
        if let (Some(s), Some(a)) = (self.stream.take(), self.audio.as_mut()) {
            let _ = a.close(s, true);
            self.duck(false);
        }
    }

    /// Reads what the microphone got since the last time.
    fn tick(&mut self) {
        if self.state != STATE_LISTENING {
            return;
        }
        if self.test {
            // The whole test sound at once, as one sentence.
            let sound = self.disk().ok().and_then(|d| read(d, TEST_SOUND));
            match sound {
                Some(s) => {
                    self.samples = s
                        .chunks_exact(4)
                        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                        .collect();
                    self.finish(Some(self.samples.len()));
                }
                None => self.fail("the test sound is missing"),
            }
            return;
        }
        let (Some(stream), Some(a)) = (self.stream, self.audio.as_mut()) else { return };
        let mut pcm = alloc::vec![0u8; 32 * 1024];
        let mut new = Vec::new();
        loop {
            match a.read(stream, &mut pcm) {
                Ok(0) => break,
                Ok(n) => self.resampler.push(&pcm[..n], &mut new),
                Err(_) => {
                    // The permission ended or the device went away.
                    self.close();
                    self.fail("the microphone stopped");
                    return;
                }
            }
        }
        if let Some(peak) = new.iter().map(|s| s.abs()).reduce(f32::max) {
            self.level = (peak.min(1.0) * 100.0) as u8;
            self.changed();
        }
        let heard = self.endpoint.push(&new);
        self.samples.extend_from_slice(&new);
        match heard {
            Heard::Waiting => {
                let _ = ipc::notify_after(self.timer, TICK, TICK_MS);
            }
            Heard::End(at) => {
                self.close();
                self.finish(Some(at));
            }
            Heard::Nothing => {
                self.close();
                self.finish(None);
            }
        }
    }

    fn fail(&mut self, why: &str) {
        println!("voiced: {why}");
        self.samples = Vec::new();
        self.set(STATE_FAILED);
    }

    /// The sentence ended at sample `end` (`None`: nobody spoke).
    fn finish(&mut self, end: Option<usize>) {
        let Some(end) = end else {
            self.samples = Vec::new();
            println!("voiced: nothing heard");
            self.set(STATE_NOTHING);
            return;
        };
        self.set(STATE_THINKING);
        let samples = core::mem::take(&mut self.samples);
        let end = (end + TAIL).min(samples.len());
        let start = syscall::uptime_ms();
        let Some(model) = self.model.as_ref() else { return self.fail("no speech model") };
        let lang = language(self.lang);
        let mel = foddi_speech::mel::log_mel(&samples[..end], model.config.n_mels);
        drop(samples);
        let audio = model.encode(&mel);
        let max = if self.test { TEST_TOKENS } else { model.config.n_text_ctx / 2 };
        match model.transcribe(&audio, lang, max) {
            Ok(ids) => {
                self.text = String::from(model.vocab.text(&ids).trim());
                self.ms = syscall::uptime_ms() - start;
                self.sentence += 1;
                // What was said is the user's: only that something was.
                println!(
                    "voiced: sentence {} heard, {} characters, in {} ms",
                    self.sentence,
                    self.text.chars().count(),
                    self.ms
                );
                self.set(STATE_HEARD);
            }
            Err(e) => {
                println!("voiced: the model failed: {e:?}");
                self.set(STATE_FAILED);
            }
        }
    }

    fn request(&mut self, badge: u64, msg: &Message, reply: &mut Message) -> Result<(), i64> {
        if msg.label == VOICE_ATTACH && msg.cap != NO_CAP {
            return self.clients.attach(badge, msg.cap as Handle);
        }
        let slot = self.clients.index(badge).ok_or(EINVAL)?;
        match msg.label {
            VOICE_LISTEN => {
                if msg.data[0] > LANG_ITALIAN {
                    return Err(EINVAL);
                }
                self.listen(slot, msg.data[0])?;
            }
            VOICE_STOP => {
                if self.owner != Some(slot) {
                    return Err(EACCES);
                }
                if self.state != STATE_LISTENING {
                    return Ok(());
                }
                let forget = msg.data[0] == 1;
                self.close();
                if forget || !self.endpoint.heard_speech() {
                    self.finish(None);
                } else {
                    let n = self.samples.len();
                    self.finish(Some(n));
                }
            }
            VOICE_STATE => {
                let buf = self.clients.buffer(badge).ok_or(EINVAL)?;
                // What the user said goes only to the client that asked,
                // and only once.
                let mine = self.owner == Some(slot) && self.state == STATE_HEARD;
                let n = if mine { self.text.len().min(buf.len()) } else { 0 };
                buf[..n].copy_from_slice(&self.text.as_bytes()[..n]);
                if mine {
                    self.text = String::new();
                }
                reply.data[..5].copy_from_slice(&[
                    self.state,
                    self.level as u64,
                    n as u64,
                    self.sentence,
                    self.ms,
                ]);
            }
            VOICE_WATCH if msg.cap != NO_CAP => {
                if let Some((old, _)) = self.watchers[slot].take() {
                    let _ = ipc::cap_close(old);
                }
                self.watchers[slot] = Some((msg.cap as Handle, msg.data[0]));
            }
            VOICE_INFO => {
                let model = self.model.is_some() || self.model_path().is_ok();
                reply.data[0] =
                    if model { INFO_MODEL } else { 0 } | if self.test { INFO_TEST } else { 0 };
            }
            _ => return Err(EINVAL),
        }
        Ok(())
    }
}

fn read(disk: &mut Mount, path: &str) -> Option<Vec<u8>> {
    let file = disk.open(path).ok()?;
    let mut data = alloc::vec![0u8; file.size as usize];
    let mut at = 0;
    while at < data.len() {
        match disk.read(&file, at as u64, &mut data[at..]) {
            Ok(0) | Err(_) => break,
            Ok(n) => at += n,
        }
    }
    disk.close(file);
    (at == data.len()).then_some(data)
}

fn main() -> i32 {
    let timer = ipc::notify_create().and_then(|n| ipc::notify_bind(ENDPOINT, n).map(|_| n));
    let Ok(timer) = timer else {
        println!("voiced: cannot set up the timer");
        return 1;
    };
    let mut s = Service {
        clients: Clients::new(CLIENTS_BASE),
        watchers: [None; MAX_CLIENTS],
        timer,
        disk: None,
        audio: None,
        music: None,
        test: false,
        model: None,
        state: STATE_IDLE,
        owner: None,
        lang: LANG_ENGLISH,
        stream: None,
        resampler: Resampler::new(),
        endpoint: EndPoint::new(),
        samples: Vec::new(),
        level: 0,
        text: String::new(),
        sentence: 0,
        ms: 0,
    };
    println!("voiced: ready");
    let mut msg = Message::new(0);
    loop {
        let Ok((token, badge)) = ipc::recv_badged(ENDPOINT, &mut msg) else { return 1 };
        if msg.label == ipc::NOTIFICATION {
            if msg.data[0] & TICK != 0 {
                s.tick();
            }
            continue;
        }
        let mut reply = Message::new(0);
        if let Err(e) = s.request(badge, &msg, &mut reply) {
            if e == EACCES {
                println!("voiced: the microphone is not allowed");
            }
            reply = Message::new(e as u64);
        }
        // A capability that no request keeps would stay open for ever.
        if msg.cap != NO_CAP
            && (reply.label != 0 || !matches!(msg.label, VOICE_ATTACH | VOICE_WATCH))
        {
            let _ = ipc::cap_close(msg.cap as Handle);
        }
        let _ = ipc::reply(token, &reply);
    }
}
