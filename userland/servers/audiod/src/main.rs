//! The sound server. Programs open playback and capture streams here
//! (`libfoddi::audio`); audiod mixes every playback stream into the sound
//! card's one output stream and copies what the card captures to every
//! open capture stream. See ADR-0083 and `docs/abi/audio.md`.
//!
//! Mixing: each playback stream has a queue of `STREAM_QUEUE` bytes in
//! the device format. Every 10 ms, while any stream has something queued,
//! audiod tops the card's ring up to `LATENCY_MS` ahead: it adds the
//! queued samples of every stream (each scaled by its gain) and clamps the
//! sum to 16 bits. A stream that runs dry adds silence until it is written
//! again, so one slow program does not stall the others.
//!
//! Capabilities: 0 = the sound card driver's endpoint (send right; calls
//! to it fail when there is no card), 1 = audiod's own endpoint (receive
//! right).

#![no_std]
#![no_main]

use libfoddi::audio::{self, FRAME, STREAM_QUEUE};
use libfoddi::fs::{BUF_SIZE, Clients};
use libfoddi::ipc::{self, Handle, Message, NO_CAP, NOTIFICATION};
use libfoddi::println;
use libfoddi::syscall::{EACCES, EBUSY, EINVAL, ENODEV};

libfoddi::entry!(main);

const DEVICE: Handle = 0;
const ENDPOINT: Handle = 1;

const DEV_BUF: u64 = 0x1000_0000;
const CLIENTS_BASE: u64 = 0x2000_0000;

const MAX_STREAMS: usize = 8;
/// How far ahead of the card audiod keeps the mix.
const LATENCY_MS: usize = 100;
const LATENCY: usize = audio::RATE as usize * FRAME * LATENCY_MS / 1000;
const POLL: u64 = 1 << 1;
const POLL_MS: u64 = 10;
const MAX_GAIN: u64 = 1024;
/// Sessions (`AUDIO_ATTACH`) at once; as many as shared buffers.
const MAX_SESSIONS: usize = libfoddi::fs::MAX_CLIENTS;

/// The sessions: (badge of the capability that attached, session id).
/// Several processes may share a badge (Windows programs pass theirs on
/// to the programs they start), so a client is its session, not its badge.
struct Sessions {
    list: [(u64, u64); MAX_SESSIONS],
    next: u64,
}

impl Sessions {
    /// A new session for `badge`; a full table drops the oldest session
    /// that has no open stream.
    fn add(&mut self, badge: u64, streams: &[Stream]) -> Option<(u64, Option<u64>)> {
        let free = self.list.iter().position(|s| s.1 == 0);
        let (i, dropped) = match free {
            Some(i) => (i, None),
            None => {
                let i = (0..MAX_SESSIONS)
                    .filter(|&i| {
                        !streams
                            .iter()
                            .any(|st| st.kind != Kind::Free && st.owner == self.list[i].1)
                    })
                    .min_by_key(|&i| self.list[i].1)?;
                (i, Some(self.list[i].1))
            }
        };
        self.next += 1;
        self.list[i] = (badge, self.next);
        Some((self.next, dropped))
    }

    /// The session `id` if it belongs to `badge`.
    fn find(&self, badge: u64, id: u64) -> Option<u64> {
        (id != 0 && self.list.contains(&(badge, id))).then_some(id)
    }

    fn remove(&mut self, id: u64) {
        for s in self.list.iter_mut().filter(|s| s.1 == id) {
            *s = (0, 0);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Free,
    Playback,
    Capture,
}

#[derive(Clone, Copy)]
struct Stream {
    kind: Kind,
    owner: u64,
    gain: u32,
    /// Plays what it has queued, then frees itself.
    closing: bool,
    head: usize,
    len: usize,
    frames: u64,
    /// The memory object of the queue.
    mem: Handle,
}

impl Stream {
    const FREE: Stream = Stream {
        kind: Kind::Free,
        owner: 0,
        gain: 256,
        closing: false,
        head: 0,
        len: 0,
        frames: 0,
        mem: 0,
    };
}

/// Where stream `i`'s queue (a ring of `STREAM_QUEUE` bytes) is mapped
/// while the stream is open: memory is taken only for open streams.
const QUEUE_BASE: u64 = 0x4000_0000;

fn queue_addr(i: usize) -> u64 {
    QUEUE_BASE + (i * STREAM_QUEUE) as u64
}

fn queue(i: usize) -> &'static mut [u8] {
    // SAFETY: stream i is open, so its queue is mapped there, writable,
    // STREAM_QUEUE bytes (`Mixer::open`); audiod is single-threaded and
    // uses one queue at a time.
    unsafe { core::slice::from_raw_parts_mut(queue_addr(i) as *mut u8, STREAM_QUEUE) }
}

struct Mixer {
    streams: [Stream; MAX_STREAMS],
    dev: &'static mut [u8],
    /// The most playback streams mixed at once since a stream last
    /// opened with none open (for the log).
    mixing: usize,
}

impl Mixer {
    /// Opens a stream of `kind` for `badge` in slot `i`, with its queue.
    fn open(&mut self, i: usize, kind: Kind, badge: u64) -> Result<(), i64> {
        let mem = ipc::mem_create(STREAM_QUEUE as u64)?;
        if let Err(e) = ipc::mem_map(mem, queue_addr(i)) {
            let _ = ipc::cap_close(mem);
            return Err(e);
        }
        self.streams[i] = Stream { kind, owner: badge, mem, ..Stream::FREE };
        Ok(())
    }

    /// Frees stream `i` and its queue.
    fn release(&mut self, i: usize) {
        let mem = self.streams[i].mem;
        self.streams[i] = Stream::FREE;
        let _ = ipc::mem_unmap(queue_addr(i));
        let _ = ipc::cap_close(mem);
    }

    fn push(&mut self, i: usize, data: &[u8], overwrite: bool) -> usize {
        let s = &mut self.streams[i];
        let q = queue(i);
        let mut n = data.len() / FRAME * FRAME;
        if overwrite && s.len + n > STREAM_QUEUE {
            // Capture: drop the oldest sound nobody read.
            let drop = (s.len + n - STREAM_QUEUE).min(s.len);
            s.head = (s.head + drop) % STREAM_QUEUE;
            s.len -= drop;
        }
        n = n.min(STREAM_QUEUE - s.len);
        for (k, b) in data[..n].iter().enumerate() {
            q[(s.head + s.len + k) % STREAM_QUEUE] = *b;
        }
        s.len += n;
        n
    }

    fn pop(&mut self, i: usize, out: &mut [u8]) -> usize {
        let s = &mut self.streams[i];
        let q = queue(i);
        let n = out.len().min(s.len) / FRAME * FRAME;
        for (k, b) in out[..n].iter_mut().enumerate() {
            *b = q[(s.head + k) % STREAM_QUEUE];
        }
        s.head = (s.head + n) % STREAM_QUEUE;
        s.len -= n;
        n
    }

    /// Mixes up to `bytes` of every playback stream into the device
    /// buffer; returns the bytes mixed.
    fn mix(&mut self, bytes: usize) -> usize {
        let longest = self
            .streams
            .iter()
            .filter(|s| s.kind == Kind::Playback)
            .map(|s| s.len)
            .max()
            .unwrap_or(0);
        let n = bytes.min(longest).min(self.dev.len()) / FRAME * FRAME;
        if n == 0 {
            return 0;
        }
        let mut sounding = 0;
        let mut acc = [0i32; 512];
        let mut done = 0;
        while done < n {
            let chunk = (n - done).min(acc.len() * 2);
            acc[..chunk / 2].fill(0);
            for i in 0..MAX_STREAMS {
                let s = self.streams[i];
                if s.kind != Kind::Playback || s.len <= done {
                    continue;
                }
                if done == 0 {
                    sounding += 1;
                }
                let have = (s.len - done).min(chunk);
                let q = queue(i);
                for (j, a) in acc[..have / 2].iter_mut().enumerate() {
                    let at = (s.head + done + 2 * j) % STREAM_QUEUE;
                    let v = i16::from_le_bytes([q[at], q[(at + 1) % STREAM_QUEUE]]) as i32;
                    *a += (v * s.gain as i32) >> 8;
                }
            }
            for (j, a) in acc[..chunk / 2].iter().enumerate() {
                let v = (*a).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
                self.dev[done + 2 * j..done + 2 * j + 2].copy_from_slice(&v.to_le_bytes());
            }
            done += chunk;
        }
        // Take the mixed part off every queue.
        for i in 0..MAX_STREAMS {
            let s = &mut self.streams[i];
            if s.kind == Kind::Playback {
                let k = s.len.min(n);
                s.head = (s.head + k) % STREAM_QUEUE;
                s.len -= k;
                s.frames += (k / FRAME) as u64;
            }
        }
        if sounding > self.mixing {
            println!("audiod: mixing {sounding} stream(s)");
            self.mixing = sounding;
        }
        n
    }

    /// One step: tops the card up and hands out captured sound. Returns
    /// whether audiod has to look again in 10 ms.
    fn tick(&mut self) -> bool {
        let mut msg = Message::new(audio::DEV_STATE);
        let (free, queued) = match ipc::call(DEVICE, &mut msg) {
            Ok(()) if msg.label == 0 => (msg.data[0] as usize, msg.data[1] as usize),
            _ => (0, 0),
        };
        let want = free.min(LATENCY.saturating_sub(queued));
        let n = self.mix(want);
        if n > 0 {
            let mut msg = Message::new(audio::DEV_PLAY);
            msg.data[0] = n as u64;
            let _ = ipc::call(DEVICE, &mut msg);
        }
        if self.streams.iter().all(|s| s.kind != Kind::Playback) {
            self.mixing = 0;
        }
        for i in 0..MAX_STREAMS {
            let s = self.streams[i];
            if s.kind == Kind::Playback && s.closing && s.len == 0 {
                println!("audiod: stream {i} finished, {} frames played", s.frames);
                self.release(i);
            }
        }
        let capturing = self.streams.iter().any(|s| s.kind == Kind::Capture);
        if capturing {
            let mut msg = Message::new(audio::DEV_RECORD);
            if ipc::call(DEVICE, &mut msg).is_ok() && msg.label == 0 {
                let got = (msg.data[0] as usize).min(self.dev.len());
                let mut data = [0u8; 4096];
                let mut at = 0;
                while at < got {
                    let k = (got - at).min(data.len());
                    data[..k].copy_from_slice(&self.dev[at..at + k]);
                    for i in 0..MAX_STREAMS {
                        if self.streams[i].kind == Kind::Capture {
                            self.push(i, &data[..k], true);
                            self.streams[i].frames += (k / FRAME) as u64;
                        }
                    }
                    at += k;
                }
            }
        }
        capturing || self.streams.iter().any(|s| s.kind == Kind::Playback && s.len > 0)
    }

    fn set_capture(&self) {
        let on = self.streams.iter().any(|s| s.kind == Kind::Capture);
        let mut msg = Message::new(audio::DEV_CAPTURE);
        msg.data[0] = on as u64;
        let _ = ipc::call(DEVICE, &mut msg);
    }

    fn stream(&mut self, badge: u64, i: u64) -> Result<usize, i64> {
        let i = i as usize;
        match self.streams.get(i) {
            Some(s) if s.kind != Kind::Free && s.owner == badge && !s.closing => Ok(i),
            _ => Err(EINVAL),
        }
    }
}

/// Answers every call with "no device" (there is no sound card).
fn serve_no_device() -> i32 {
    let mut msg = Message::new(0);
    loop {
        let Ok((token, _)) = ipc::recv_badged(ENDPOINT, &mut msg) else { return 1 };
        if msg.label == NOTIFICATION {
            continue;
        }
        let _ = ipc::reply(token, &Message::new(ENODEV as u64));
    }
}

fn main() -> i32 {
    let mut info = Message::new(audio::DEV_INFO);
    if ipc::call(DEVICE, &mut info).is_err() || info.label != 0 {
        println!("audiod: no sound card");
        return serve_no_device();
    }
    let dev = match ipc::mem_create(BUF_SIZE as u64).and_then(|m| {
        ipc::mem_map(m, DEV_BUF)?;
        let mut msg = Message::new(audio::DEV_ATTACH);
        msg.cap = m as u64;
        ipc::call(DEVICE, &mut msg)?;
        if msg.label != 0 { Err(msg.label as i64) } else { Ok(()) }
    }) {
        // SAFETY: the buffer was just mapped there, writable, BUF_SIZE bytes.
        Ok(()) => unsafe { core::slice::from_raw_parts_mut(DEV_BUF as *mut u8, BUF_SIZE) },
        Err(e) => {
            println!("audiod: cannot share a buffer with the sound card: error {e}");
            return serve_no_device();
        }
    };
    println!(
        "audiod: ready, {} Hz, {} channels, playback {}, capture {}",
        info.data[0],
        info.data[1],
        if info.data[2] & audio::CAN_PLAY != 0 { "yes" } else { "no" },
        if info.data[2] & audio::CAN_CAPTURE != 0 { "yes" } else { "no" }
    );
    let events = ipc::notify_create().expect("audiod: notification");
    if ipc::notify_bind(ENDPOINT, events).is_err() {
        println!("audiod: cannot bind the timer");
        return 1;
    }
    let mut mixer = Mixer { streams: [Stream::FREE; MAX_STREAMS], dev, mixing: 0 };
    let mut armed = false;
    let mut clients = Clients::new(CLIENTS_BASE);
    let mut sessions = Sessions { list: [(0, 0); MAX_SESSIONS], next: 0 };
    let mut msg = Message::new(0);
    loop {
        let Ok((token, caller)) = ipc::recv_badged(ENDPOINT, &mut msg) else { return 1 };
        if msg.label == NOTIFICATION {
            armed = false;
            if mixer.tick() {
                armed = ipc::notify_after(events, POLL, POLL_MS).is_ok();
            }
            continue;
        }
        let mut reply = Message::new(0);
        // Every call but ATTACH names its session in data[5].
        let badge = if msg.label == audio::AUDIO_ATTACH {
            0
        } else {
            match sessions.find(caller, msg.data[5]) {
                Some(id) => id,
                None => {
                    let _ = ipc::reply(token, &Message::new(EINVAL as u64));
                    continue;
                }
            }
        };
        let result: Result<(), i64> = match msg.label {
            audio::AUDIO_ATTACH if msg.cap != NO_CAP => {
                match sessions.add(caller, &mixer.streams) {
                    Some((id, dropped)) => {
                        if let Some(old) = dropped {
                            clients.detach(old);
                        }
                        match clients.attach(id, msg.cap as Handle) {
                            Ok(()) => {
                                reply.data[0] = id;
                                Ok(())
                            }
                            Err(e) => {
                                sessions.remove(id);
                                Err(e)
                            }
                        }
                    }
                    None => Err(EBUSY),
                }
            }
            audio::AUDIO_DETACH => {
                for i in 0..MAX_STREAMS {
                    if mixer.streams[i].kind != Kind::Free && mixer.streams[i].owner == badge {
                        let capture = mixer.streams[i].kind == Kind::Capture;
                        mixer.release(i);
                        if capture {
                            mixer.set_capture();
                        }
                    }
                }
                clients.detach(badge);
                sessions.remove(badge);
                Ok(())
            }
            audio::AUDIO_INFO => {
                reply.data[..4].copy_from_slice(&info.data[..4]);
                // Recording is only shown to those who may record.
                if caller & audio::MAY_CAPTURE == 0 {
                    reply.data[2] &= !audio::CAN_CAPTURE;
                }
                Ok(())
            }
            audio::AUDIO_OPEN => {
                let kind = match msg.data[0] {
                    audio::PLAYBACK if info.data[2] & audio::CAN_PLAY != 0 => Ok(Kind::Playback),
                    audio::CAPTURE if caller & audio::MAY_CAPTURE == 0 => Err(EACCES),
                    audio::CAPTURE if info.data[2] & audio::CAN_CAPTURE != 0 => Ok(Kind::Capture),
                    audio::PLAYBACK | audio::CAPTURE => Err(ENODEV),
                    _ => Err(EINVAL),
                };
                kind.and_then(|kind| {
                    let i = mixer.streams.iter().position(|s| s.kind == Kind::Free).ok_or(EBUSY)?;
                    if mixer.streams.iter().all(|s| s.kind != Kind::Playback) {
                        mixer.mixing = 0;
                    }
                    mixer.open(i, kind, badge)?;
                    if kind == Kind::Capture {
                        mixer.set_capture();
                    }
                    reply.data[0] = i as u64;
                    Ok(())
                })
            }
            audio::AUDIO_WRITE => match (mixer.stream(badge, msg.data[0]), clients.buffer(badge)) {
                (Ok(i), Some(buf))
                    if mixer.streams[i].kind == Kind::Playback
                        && (msg.data[1] as usize) <= buf.len() =>
                {
                    reply.data[0] = mixer.push(i, &buf[..msg.data[1] as usize], false) as u64;
                    // Start at once rather than at the next tick.
                    if !armed && mixer.tick() {
                        armed = ipc::notify_after(events, POLL, POLL_MS).is_ok();
                    }
                    Ok(())
                }
                _ => Err(EINVAL),
            },
            audio::AUDIO_READ => match (mixer.stream(badge, msg.data[0]), clients.buffer(badge)) {
                (Ok(i), Some(buf)) if mixer.streams[i].kind == Kind::Capture => {
                    let want = (msg.data[1] as usize).min(buf.len());
                    reply.data[0] = mixer.pop(i, &mut buf[..want]) as u64;
                    Ok(())
                }
                _ => Err(EINVAL),
            },
            audio::AUDIO_STATE => mixer.stream(badge, msg.data[0]).map(|i| {
                let s = mixer.streams[i];
                reply.data[0] = s.len as u64;
                reply.data[1] = s.frames;
                reply.data[2] = (STREAM_QUEUE - s.len) as u64;
            }),
            audio::AUDIO_GAIN => mixer.stream(badge, msg.data[0]).map(|i| {
                mixer.streams[i].gain = msg.data[1].min(MAX_GAIN) as u32;
            }),
            audio::AUDIO_CLOSE => mixer.stream(badge, msg.data[0]).map(|i| {
                let s = mixer.streams[i];
                if s.kind == Kind::Capture || msg.data[1] != 0 || s.len == 0 {
                    mixer.release(i);
                    if s.kind == Kind::Capture {
                        mixer.set_capture();
                    }
                } else {
                    mixer.streams[i].closing = true;
                }
            }),
            _ => Err(EINVAL),
        };
        if let Err(e) = result {
            reply = Message::new(e as u64);
        }
        let _ = ipc::reply(token, &reply);
        if !armed && mixer.streams.iter().any(|s| s.kind == Kind::Capture) {
            armed = ipc::notify_after(events, POLL, POLL_MS).is_ok();
        }
    }
}
