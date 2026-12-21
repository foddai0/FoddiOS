//! The sound server. Programs open playback and capture streams here
//! (`libfoddi::audio`); audiod mixes every playback stream into the sound
//! card's one output stream and copies what the card captures to every
//! open capture stream. See ADR-0083 and `docs/abi/audio.md`.
//!
//! Mixing: each playback stream has a queue of `STREAM_QUEUE` bytes in
//! the device format. After each part the card plays (about 10 ms) the
//! driver signals audiod, which tops the card's ring up to `LATENCY_MS`
//! ahead: it adds the queued samples of every stream (each scaled by its
//! gain), scales the sum by the system volume and clamps it to 16 bits. A stream that runs dry adds silence until it is written
//! again, so one slow program does not stall the others.
//!
//! Settings and permissions (ADR-0090): audiod holds the volume, the mute,
//! the chosen ports and the user's microphone answers, and enforces them;
//! the shell saves them and asks the user. A program may record only when
//! the user allowed it. While a stream is open audiod looks twice a second
//! whether its program still exists, and frees the streams of those that
//! ended.
//!
//! Capabilities: 0 = the sound card driver's endpoint (send right; calls
//! to it fail when there is no card), 1 = audiod's own endpoint (receive
//! right).

#![no_std]
#![no_main]

use foddi_sound::settings::{self, MAX_FILE, MAX_PATH, Settings};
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
/// The driver's signals set the pace; this only covers a lost one, well
/// within `LATENCY_MS`.
const POLL_MS: u64 = 40;
/// The driver finished a part; another port is in use.
const PART: u64 = 1 << 2;
const PORTS: u64 = 1 << 3;
/// Time to look for programs that ended.
const SWEEP: u64 = 1 << 4;
const SWEEP_MS: u64 = 500;
const MAX_GAIN: u64 = 1024;
/// Sessions (`AUDIO_ATTACH`) at once; as many as shared buffers.
const MAX_SESSIONS: usize = libfoddi::fs::MAX_CLIENTS;

/// A session, id 0 for a free slot. Several processes may share a badge
/// (Windows programs pass theirs on to the programs they start), so a
/// client is its session, not its badge.
#[derive(Clone, Copy)]
struct Session {
    badge: u64,
    id: u64,
    /// The client's buffer, to see when the client is gone.
    mem: Handle,
}

struct Sessions {
    list: [Session; MAX_SESSIONS],
    next: u64,
}

impl Sessions {
    const FREE: Session = Session { badge: 0, id: 0, mem: 0 };

    /// A new session for `badge`, or `None` when every slot is taken.
    fn add(&mut self, badge: u64, mem: Handle) -> Option<u64> {
        let slot = self.list.iter_mut().find(|s| s.id == 0)?;
        self.next += 1;
        *slot = Session { badge, id: self.next, mem };
        Some(self.next)
    }

    /// The oldest session without an open stream.
    fn idle(&self, streams: &[Stream]) -> Option<u64> {
        let busy = |id| streams.iter().any(|st| st.kind != Kind::Free && st.owner == id);
        self.list.iter().map(|s| s.id).filter(|&id| id != 0 && !busy(id)).min()
    }

    /// A session whose client no longer maps its buffer: only audiod's
    /// own capability and mapping are left.
    fn gone(&self) -> Option<u64> {
        self.list
            .iter()
            .find(|s| s.id != 0 && ipc::mem_refs(s.mem).is_ok_and(|n| n <= 2))
            .map(|s| s.id)
    }

    /// The session `id` if it belongs to `badge`.
    fn find(&self, badge: u64, id: u64) -> Option<u64> {
        self.list.iter().any(|s| id != 0 && s.id == id && s.badge == badge).then_some(id)
    }

    fn badge(&self, id: u64) -> Option<u64> {
        self.list.iter().find(|s| id != 0 && s.id == id).map(|s| s.badge)
    }

    fn remove(&mut self, id: u64) {
        for s in self.list.iter_mut().filter(|s| s.id == id) {
            let _ = ipc::cap_close(s.mem);
            *s = Self::FREE;
        }
    }
}

/// A program's path.
#[derive(Clone, Copy)]
struct Path {
    bytes: [u8; MAX_PATH],
    len: usize,
}

impl Path {
    fn new(path: &str) -> Option<Path> {
        if !settings::valid_path(path) {
            return None;
        }
        let mut p = Path { bytes: [0; MAX_PATH], len: path.len() };
        p.bytes[..path.len()].copy_from_slice(path.as_bytes());
        Some(p)
    }

    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }
}

/// Badges whose program is known at once; a new one takes the place of
/// the oldest.
const MAX_PROGRAMS: usize = 16;
const MAX_WATCHERS: usize = 4;

/// The settings, who is who, and who wants to know of changes.
struct Control {
    settings: Settings,
    /// The programs the shell started, by badge, oldest first.
    programs: [Option<(u64, Path)>; MAX_PROGRAMS],
    /// The program that waits for the user's answer.
    asking: Option<Path>,
    /// Session, notification, bits.
    watchers: [Option<(u64, Handle, u64)>; MAX_WATCHERS],
}

impl Control {
    fn program(&self, badge: u64) -> Option<&Path> {
        self.programs.iter().flatten().find(|p| p.0 == badge).map(|p| &p.1)
    }

    /// Whether a program holding `badge` may record now.
    fn may_record(&self, badge: u64) -> bool {
        self.settings.microphone
            && (badge & audio::MAY_CAPTURE != 0
                || self.program(badge).is_some_and(|p| self.settings.may_record(p.as_str())))
    }

    /// A program was refused the microphone: if the user never answered
    /// for it, the shell asks. Returns whether there is a new question.
    fn ask(&mut self, badge: u64) -> bool {
        let Some(p) = self.program(badge).copied() else { return false };
        if !self.settings.microphone
            || self.asking.is_some()
            || self.settings.answer(p.as_str()).is_some()
        {
            return false;
        }
        println!("audiod: {} asks for the microphone", settings::file_name(p.as_str()));
        self.asking = Some(p);
        true
    }

    fn changed(&self) {
        for (_, n, bits) in self.watchers.iter().flatten() {
            let _ = ipc::notify_signal(*n, *bits);
        }
    }

    fn watch(&mut self, session: u64, n: Handle, bits: u64) -> Result<(), i64> {
        self.forget(session);
        let slot = self.watchers.iter_mut().find(|w| w.is_none()).ok_or(EBUSY)?;
        *slot = Some((session, n, bits));
        Ok(())
    }

    /// Drops the watcher of a session that ended.
    fn forget(&mut self, session: u64) {
        for w in &mut self.watchers {
            if let Some((_, n, _)) = w.take_if(|w| w.0 == session) {
                let _ = ipc::cap_close(n);
            }
        }
    }
}

/// Sends the driver the user's choice of ports.
fn use_ports(s: &Settings) {
    for (id, direction) in [(s.output, audio::PLAYBACK), (s.input, audio::CAPTURE)] {
        let mut msg = Message::new(audio::DEV_USE);
        msg.data[0] = id as u64;
        msg.data[1] = direction;
        let _ = ipc::call(DEVICE, &mut msg);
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
    /// The system volume in 1/65536: where it is and where it goes (it
    /// moves over 10 ms, so that a change does not click).
    level: u32,
    target: u32,
}

/// The volume's largest step from one frame to the next.
const RAMP: u32 = 65536 / 480;

/// `level` one frame later.
fn ramp(level: u32, target: u32) -> u32 {
    if level < target { (level + RAMP).min(target) } else { level.saturating_sub(RAMP).max(target) }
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
            // Nothing sounds: no ramp to hear.
            self.level = self.target;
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
                if j % 2 == 0 {
                    self.level = ramp(self.level, self.target);
                }
                let v = (*a as i64 * self.level as i64) >> 16;
                let v = v.clamp(i16::MIN as i64, i16::MAX as i64) as i16;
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

    /// Frees every stream that `drop` picks; returns whether a capture
    /// stream was among them.
    fn release_where(&mut self, drop: impl Fn(&Stream) -> bool) -> bool {
        let mut capture = false;
        for i in 0..MAX_STREAMS {
            if self.streams[i].kind != Kind::Free && drop(&self.streams[i]) {
                capture |= self.streams[i].kind == Kind::Capture;
                self.release(i);
            }
        }
        if capture {
            self.set_capture();
        }
        capture
    }

    fn recording(&self) -> usize {
        self.streams.iter().filter(|s| s.kind == Kind::Capture).count()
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
    let mut watch = Message::new(audio::DEV_WATCH);
    watch.cap = events as u64;
    watch.data[0] = PART;
    watch.data[1] = PORTS;
    if ipc::call(DEVICE, &mut watch).is_err() || watch.label != 0 {
        println!("audiod: the sound card does not signal");
    }
    let mut control = Control {
        settings: Settings::DEFAULT,
        programs: [None; MAX_PROGRAMS],
        asking: None,
        watchers: [None; MAX_WATCHERS],
    };
    let gain = control.settings.gain();
    let mut mixer =
        Mixer { streams: [Stream::FREE; MAX_STREAMS], dev, mixing: 0, level: gain, target: gain };
    let mut armed = false;
    let mut sweeping = false;
    let mut clients = Clients::new(CLIENTS_BASE);
    let mut sessions = Sessions { list: [Sessions::FREE; MAX_SESSIONS], next: 0 };
    let mut msg = Message::new(0);
    loop {
        let Ok((token, caller)) = ipc::recv_badged(ENDPOINT, &mut msg) else { return 1 };
        if msg.label == NOTIFICATION {
            let bits = msg.data[0];
            armed &= bits & POLL == 0;
            if bits & (POLL | PART) != 0 && mixer.tick() && !armed {
                armed = ipc::notify_after(events, POLL, POLL_MS).is_ok();
            }
            if bits & PORTS != 0 {
                control.changed();
            }
            if bits & SWEEP != 0 {
                sweeping = false;
                if sweep(&mut mixer, &mut sessions, &mut clients, &mut control) {
                    control.changed();
                }
                if mixer.streams.iter().any(|s| s.kind != Kind::Free) {
                    sweeping = ipc::notify_after(events, SWEEP, SWEEP_MS).is_ok();
                }
            }
            continue;
        }
        let mut reply = Message::new(0);
        // A capability that came with a call that takes none.
        if msg.cap != NO_CAP && !matches!(msg.label, audio::AUDIO_ATTACH | audio::AUDIO_WATCH) {
            let _ = ipc::cap_close(msg.cap as Handle);
            msg.cap = NO_CAP;
        }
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
                let mem = msg.cap as Handle;
                let mut id = sessions.add(caller, mem);
                if id.is_none() {
                    // Room: from programs that ended, or else from the
                    // oldest session that has no open stream.
                    if sweep(&mut mixer, &mut sessions, &mut clients, &mut control) {
                        control.changed();
                    } else if let Some(old) = sessions.idle(&mixer.streams) {
                        clients.detach(old);
                        control.forget(old);
                        sessions.remove(old);
                    }
                    id = sessions.add(caller, mem);
                }
                match id {
                    Some(id) => match clients.attach(id, mem) {
                        Ok(()) => {
                            reply.data[0] = id;
                            Ok(())
                        }
                        Err(e) => {
                            sessions.remove(id);
                            Err(e)
                        }
                    },
                    None => {
                        let _ = ipc::cap_close(mem);
                        Err(EBUSY)
                    }
                }
            }
            audio::AUDIO_DETACH => {
                let recorded = mixer.release_where(|s| s.owner == badge);
                clients.detach(badge);
                control.forget(badge);
                sessions.remove(badge);
                if recorded {
                    control.changed();
                }
                Ok(())
            }
            audio::AUDIO_INFO => {
                reply.data[..4].copy_from_slice(&info.data[..4]);
                // Who may not record is told that there is an input to
                // ask for.
                if reply.data[2] & audio::CAN_CAPTURE != 0 && !control.may_record(caller) {
                    reply.data[2] &= !audio::CAN_CAPTURE;
                    reply.data[2] |= audio::ASK_CAPTURE;
                }
                Ok(())
            }
            audio::AUDIO_OPEN => {
                let kind = match msg.data[0] {
                    audio::PLAYBACK if info.data[2] & audio::CAN_PLAY != 0 => Ok(Kind::Playback),
                    audio::CAPTURE if info.data[2] & audio::CAN_CAPTURE != 0 => {
                        if control.may_record(caller) {
                            Ok(Kind::Capture)
                        } else {
                            if control.ask(caller) {
                                control.changed();
                            }
                            Err(EACCES)
                        }
                    }
                    audio::PLAYBACK | audio::CAPTURE => Err(ENODEV),
                    _ => Err(EINVAL),
                };
                kind.and_then(|kind| {
                    let free = |m: &Mixer| m.streams.iter().position(|s| s.kind == Kind::Free);
                    let i = match free(&mixer) {
                        Some(i) => i,
                        None => {
                            if sweep(&mut mixer, &mut sessions, &mut clients, &mut control) {
                                control.changed();
                            }
                            free(&mixer).ok_or(EBUSY)?
                        }
                    };
                    if mixer.streams.iter().all(|s| s.kind != Kind::Playback) {
                        mixer.mixing = 0;
                    }
                    mixer.open(i, kind, badge)?;
                    if kind == Kind::Capture {
                        mixer.set_capture();
                        control.changed();
                    }
                    if !sweeping {
                        sweeping = ipc::notify_after(events, SWEEP, SWEEP_MS).is_ok();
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
                    // Start at once rather than at the next signal.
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
                        control.changed();
                    }
                } else {
                    mixer.streams[i].closing = true;
                }
            }),
            audio::AUDIO_SOUND => {
                reply.data[0] = control.settings.volume as u64;
                reply.data[1] = control.settings.muted as u64;
                if may_control(caller) {
                    reply.data[2] = control.settings.microphone as u64;
                    reply.data[3] = mixer.recording() as u64;
                    reply.data[4] = control.settings.output as u64;
                    reply.data[5] = control.settings.input as u64;
                }
                Ok(())
            }
            audio::AUDIO_SET..=audio::AUDIO_SAVE if !may_control(caller) => Err(EACCES),
            audio::AUDIO_WATCH if msg.cap != NO_CAP => {
                control.watch(badge, msg.cap as Handle, msg.data[0]).inspect_err(|_| {
                    let _ = ipc::cap_close(msg.cap as Handle);
                })
            }
            audio::AUDIO_PORT => {
                let mut port = Message::new(audio::DEV_PORT);
                port.data[..2].copy_from_slice(&msg.data[..2]);
                ipc::call(DEVICE, &mut port).map(|()| reply.data = port.data)
            }
            audio::AUDIO_SET..=audio::AUDIO_SAVE => match clients.buffer(badge) {
                Some(buf) => {
                    let before = control.settings;
                    let r = control_call(&msg, &mut reply, &mut control, &mixer, &sessions, buf);
                    let now = control.settings;
                    if now != before {
                        mixer.target = now.gain();
                        if (now.output, now.input) != (before.output, before.input) {
                            use_ports(&now);
                        }
                        // Recording stops for whoever may no longer.
                        let denied = |s: &Stream| {
                            s.kind == Kind::Capture
                                && !sessions.badge(s.owner).is_some_and(|b| control.may_record(b))
                        };
                        if mixer.release_where(denied) {
                            println!("audiod: recording stopped: no longer allowed");
                        }
                        control.changed();
                    }
                    r
                }
                None => Err(EINVAL),
            },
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

/// Whether `badge` may change settings and permissions.
fn may_control(badge: u64) -> bool {
    badge == 0 || badge & audio::MAY_CONTROL != 0
}

/// Ends the sessions of programs that no longer exist and frees their
/// streams; returns whether a recording ended with them.
fn sweep(
    mixer: &mut Mixer,
    sessions: &mut Sessions,
    clients: &mut Clients,
    control: &mut Control,
) -> bool {
    let mut recorded = false;
    while let Some(id) = sessions.gone() {
        let streams = mixer.streams.iter().filter(|s| s.kind != Kind::Free && s.owner == id);
        let n = streams.count();
        if n > 0 {
            println!("audiod: a program ended, {n} stream(s) freed");
        }
        recorded |= mixer.release_where(|s| s.owner == id);
        clients.detach(id);
        control.forget(id);
        sessions.remove(id);
    }
    recorded
}

/// The control calls that work on the settings and the program lists.
fn control_call(
    msg: &Message,
    reply: &mut Message,
    control: &mut Control,
    mixer: &Mixer,
    sessions: &Sessions,
    buf: &mut [u8],
) -> Result<(), i64> {
    let mut text = [0u8; MAX_FILE];
    let [first, second, ..] = msg.data;
    match msg.label {
        audio::AUDIO_SET => {
            let s = &mut control.settings;
            match first {
                audio::SET_VOLUME => s.volume = second.min(100) as u8,
                audio::SET_MUTED => s.muted = second != 0,
                audio::SET_MICROPHONE => s.microphone = second != 0,
                audio::SET_OUTPUT => s.output = second as u32,
                audio::SET_INPUT => s.input = second as u32,
                _ => return Err(EINVAL),
            }
            return Ok(());
        }
        audio::AUDIO_PROGRAM => {
            let path = Path::new(copied(buf, second, &mut text)?).ok_or(EINVAL)?;
            let list = &mut control.programs;
            if list[MAX_PROGRAMS - 1].is_some() {
                list.rotate_left(1);
                list[MAX_PROGRAMS - 1] = None;
            }
            if let Some(slot) = list.iter_mut().find(|p| p.is_none()) {
                *slot = Some((first, path));
            }
            return Ok(());
        }
        audio::AUDIO_PERMIT => {
            let path = copied(buf, second, &mut text)?;
            if control.asking.is_some_and(|p| p.as_str().eq_ignore_ascii_case(path)) {
                control.asking = None;
            }
            let ok = match first {
                audio::DENY | audio::ALLOW => control.settings.set(path, first == audio::ALLOW),
                audio::FORGET => control.settings.forget(path),
                _ => false,
            };
            return if ok { Ok(()) } else { Err(EINVAL) };
        }
        audio::AUDIO_LOAD => {
            control.settings = Settings::parse(copied(buf, first, &mut text)?);
            return Ok(());
        }
        _ => {}
    }
    // The others answer with text in the buffer.
    let mut put = |text: &str| {
        buf[..text.len()].copy_from_slice(text.as_bytes());
        reply.data[0] = text.len() as u64;
    };
    match msg.label {
        audio::AUDIO_ANSWER => {
            if let Some(p) = control.settings.programs().nth(first as usize) {
                put(p.path());
                reply.data[1] = p.allowed as u64;
            }
        }
        audio::AUDIO_ASKING => {
            if let Some(p) = &control.asking {
                put(p.as_str());
            }
        }
        audio::AUDIO_RECORDER => {
            let mut open = mixer.streams.iter().filter(|s| s.kind == Kind::Capture);
            let owner = open.nth(first as usize).and_then(|s| sessions.badge(s.owner));
            if let Some(p) = owner.and_then(|b| control.program(b)) {
                put(p.as_str());
            }
        }
        audio::AUDIO_SAVE => {
            let n = control.settings.write(&mut text);
            put(core::str::from_utf8(&text[..n]).unwrap_or(""));
        }
        _ => return Err(EINVAL),
    }
    Ok(())
}

/// The first `len` bytes of a client's buffer as text. The client shares
/// the buffer, so they are copied before anything looks at them.
fn copied<'a>(buf: &[u8], len: u64, text: &'a mut [u8; MAX_FILE]) -> Result<&'a str, i64> {
    let from = buf.get(..len as usize).ok_or(EINVAL)?;
    let to = text.get_mut(..from.len()).ok_or(EINVAL)?;
    to.copy_from_slice(from);
    core::str::from_utf8(to).map_err(|_| EINVAL)
}
