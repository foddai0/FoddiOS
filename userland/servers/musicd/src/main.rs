//! `musicd`: the music player's service (ADR-0110).
//!
//! It keeps the library (the sound files and playlists in the disk's
//! `Music` folder), the queue and the playback through `audiod`. The shell
//! draws the player, claude-d starts music by name, and the voice service
//! lowers it while somebody speaks; all of them use `libfoddi::music`.
//!
//! The journal says what happens but never names a song, an artist or a
//! playlist: what somebody listens to is theirs.
//!
//! How often each playlist was played is in `FoddiOS/music` (`count TAB
//! name` lines), to know the favourite one.
//!
//! Capabilities: 0 = its endpoint (RECV), 1 = vfs (SEND), 2 = `audiod`
//! (client badge).

#![no_std]
#![no_main]

extern crate alloc;

mod library;
mod player;

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

use foddi_music::read_exact;
use libfoddi::fs::{Clients, MAX_CLIENTS, Mount};
use libfoddi::ipc::{self, Handle, Message, NO_CAP};
use libfoddi::music::*;
use libfoddi::println;
use libfoddi::syscall::{self, EACCES, EINVAL, ENOENT};

use library::{File, Library};
use player::Player;

libfoddi::entry!(main);
libfoddi::heap!();

const ENDPOINT: Handle = 0;
const VFS: Handle = 1;
const AUDIOD: Handle = 2;

const DISK_BUF: u64 = 0x1000_0000;
/// Client buffers, a 16 MiB window each.
const CLIENTS_BASE: u64 = 0x1_0000_0000;

const COUNTS: &str = "FoddiOS/music";
const COUNTS_MAX: usize = 32 * 1024;
/// The most pixels of a cover that is decoded.
const COVER_PIXELS: usize = 6_000_000;

/// Timer bits: the playback, the scan, the search for a first song.
const TICK: u64 = 1;
const SCAN: u64 = 2;
const LOOK: u64 = 4;
const TICK_MS: u64 = 100;
/// Between two pieces of a scan: other programs come first.
const SCAN_MS: u64 = 10;
/// While there is no music, the folder is looked for this often; the
/// first time soon after the start, when the disk is there.
const LOOK_MS: u64 = 60_000;
const FIRST_LOOK_MS: u64 = 3_000;

struct Service {
    clients: Clients,
    watchers: [Option<(Handle, u64)>; MAX_CLIENTS],
    disk: Option<Mount>,
    library: Library,
    player: Player,
    counts: Vec<(u32, String)>,
    timer: Handle,
    /// Uptime (ms) when the music gets loud again; 0 when it is.
    ducked_until: u64,
    /// The last cover asked for: song, size and pixels.
    cover: Option<(u32, usize, Vec<u8>)>,
}

impl Service {
    fn arm(&self, bit: u64, ms: u64) {
        let _ = ipc::notify_after(self.timer, bit, ms);
    }

    fn changed(&self) {
        for (n, bits) in self.watchers.iter().flatten() {
            let _ = ipc::notify_signal(*n, *bits);
        }
    }

    /// After a command: the timer runs while music plays.
    fn played(&mut self) {
        if self.player.playing() {
            self.arm(TICK, TICK_MS);
        }
        self.changed();
    }

    fn rescan(&mut self) {
        if self.disk.is_none() {
            self.disk = Mount::connect(VFS, "disk", DISK_BUF).ok();
            self.load_counts();
        }
        if self.disk.is_some() {
            self.library.start_scan();
            self.arm(SCAN, SCAN_MS);
        }
    }

    fn timers(&mut self, bits: u64) {
        if bits & LOOK != 0 {
            if self.library.songs.is_empty() {
                self.rescan();
            }
            self.arm(LOOK, LOOK_MS);
        }
        if bits & SCAN != 0
            && let Some(d) = self.disk.as_mut()
        {
            if self.library.step(d) == Some(true) {
                self.player.forget_missing(&mut self.disk, &self.library);
                self.cover = None;
                self.changed();
            }
            if self.library.scanning() {
                self.arm(SCAN, SCAN_MS);
            }
        }
        if bits & TICK != 0 && self.player.playing() {
            if self.ducked_until != 0 && syscall::uptime_ms() >= self.ducked_until {
                self.duck(false);
            }
            if self.player.tick(&mut self.disk, &self.library) {
                self.changed();
            }
            if self.player.playing() {
                self.arm(TICK, TICK_MS);
            }
        }
    }

    fn duck(&mut self, low: bool) {
        self.ducked_until = if low { syscall::uptime_ms() + DUCK_MS } else { 0 };
        self.player.duck(low);
    }

    fn load_counts(&mut self) {
        let Some(d) = self.disk.as_mut() else { return };
        let mut buf = alloc::vec![0u8; COUNTS_MAX];
        let n = d.read_file(COUNTS, &mut buf).unwrap_or(0);
        self.counts = core::str::from_utf8(&buf[..n])
            .unwrap_or("")
            .lines()
            .filter_map(|l| l.split_once('\t'))
            .filter_map(|(n, name)| Some((n.parse().ok()?, String::from(name))))
            .collect();
    }

    /// One more play of the playlist `name`.
    fn count(&mut self, name: &str) {
        match self.counts.iter_mut().find(|c| c.1 == name) {
            Some(c) => c.0 = c.0.saturating_add(1),
            None => self.counts.push((1, String::from(name))),
        }
        let library = &self.library;
        self.counts.retain(|c| library.playlists.iter().any(|p| p.name == c.1));
        let mut text = String::new();
        for (n, name) in &self.counts {
            let _ = writeln!(text, "{n}\t{name}");
        }
        let Some(d) = self.disk.as_mut() else { return };
        if let Ok(dir) = d.create("FoddiOS", true) {
            d.close(dir);
        }
        if text.len() <= COUNTS_MAX
            && let Err(e) = d.save(COUNTS, text.as_bytes())
        {
            println!("musicd: cannot save the play counts: error {e}");
        }
    }

    /// The playlist played most, or the first one.
    fn favourite(&self) -> Option<&library::Playlist> {
        let plays = |name: &str| self.counts.iter().find(|c| c.1 == name).map_or(0, |c| c.0);
        let mut best = self.library.playlists.first()?;
        for p in &self.library.playlists[1..] {
            if plays(&p.name) > plays(&best.name) {
                best = p;
            }
        }
        Some(best)
    }

    fn play(&mut self, text: &str, flags: u64) -> Result<(What, u64, String), i64> {
        let empty = text.trim().is_empty() && flags & PLAY_FAVOURITE == 0;
        if empty && let Some(id) = self.player.song() {
            self.player.resume(&mut self.disk, &self.library)?;
            let name = self.library.song(id).map_or(String::new(), |s| s.tags.title.clone());
            return Ok((What::Resumed, self.player.queue.len() as u64, name));
        }
        let (what, name, songs) = if flags & PLAY_FAVOURITE != 0 {
            let p = self.favourite().ok_or(ENOENT)?;
            (What::Playlist, p.name.clone(), p.songs.clone())
        } else {
            self.library.choose(text).ok_or(ENOENT)?
        };
        let count = songs.len() as u64;
        self.player.stop(&mut self.disk);
        self.player.queue = songs;
        self.player.start(&mut self.disk, &self.library, 0, 0)?;
        if what == What::Playlist {
            self.count(&name);
        }
        println!("musicd: playing {what:?}, {count} songs");
        Ok((what, count, name))
    }

    fn control(&mut self, what: u64, value: u64) -> Result<(), i64> {
        let (disk, lib) = (&mut self.disk, &self.library);
        match what {
            CONTROL_PAUSE => self.player.pause(disk),
            CONTROL_TOGGLE if self.player.playing() => self.player.pause(disk),
            CONTROL_RESUME | CONTROL_TOGGLE => self.play("", 0).map(|_| ())?,
            CONTROL_NEXT => self.player.step(disk, lib, 1)?,
            CONTROL_PREVIOUS => self.player.step(disk, lib, -1)?,
            CONTROL_STOP => self.player.stop(disk),
            CONTROL_SEEK => {
                let id = self.player.song().ok_or(ENOENT)?;
                let ms = value.min(lib.song(id).map_or(0, |s| s.ms));
                let at = self.player.at();
                self.player.go(disk, lib, at, ms)?;
            }
            CONTROL_RESCAN => {
                self.rescan();
                return Ok(());
            }
            _ => return Err(EINVAL),
        }
        self.played();
        Ok(())
    }

    /// The cover of song `id`, cut to a square of `size` pixels.
    fn make_cover(&mut self, id: u32, size: usize) -> Result<Vec<u8>, i64> {
        let song = self.library.song(id).ok_or(ENOENT)?;
        let (at, len) = song.tags.cover.ok_or(ENOENT)?;
        let d = self.disk.as_mut().ok_or(ENOENT)?;
        let info = d.open(&song.path)?;
        let mut data = alloc::vec![0u8; len];
        let read = read_exact(&mut File { disk: d, info: &info }, at, &mut data);
        d.close(info);
        read.ok_or(ENOENT)?;
        let image = foddi_image::decode(&data, COVER_PIXELS).map_err(|_| ENOENT)?;
        drop(data);
        let (w, h) = (image.width as usize, image.height as usize);
        let side = w.min(h);
        if side == 0 {
            return Err(ENOENT);
        }
        let (left, top) = ((w - side) / 2, (h - side) / 2);
        let mut out = Vec::with_capacity(size * size * 4);
        // Each pixel is the mean of those it covers.
        let part = |i: usize| (i * side / size, ((i + 1) * side / size).max(i * side / size + 1));
        for y in 0..size {
            for x in 0..size {
                let ((x0, x1), (y0, y1)) = (part(x), part(y));
                let mut sum = [0u32; 3];
                for row in y0..y1 {
                    for p in &image.pixels[(top + row) * w + left..][x0..x1] {
                        let a = p >> 24;
                        for (s, shift) in sum.iter_mut().zip([16, 8, 0]) {
                            // What is transparent is black.
                            *s += (p >> shift & 255) * a / 255;
                        }
                    }
                }
                let n = ((x1 - x0) * (y1 - y0)) as u32;
                out.extend([(sum[0] / n) as u8, (sum[1] / n) as u8, (sum[2] / n) as u8, 255]);
            }
        }
        Ok(out)
    }

    fn request(&mut self, badge: u64, msg: &Message, reply: &mut Message) -> Result<(), i64> {
        if msg.label == MUSIC_ATTACH && msg.cap != NO_CAP {
            return self.clients.attach(badge, msg.cap as Handle);
        }
        // The voice service lowers the music and reads the names.
        if badge == BADGE_VOICE && !matches!(msg.label, MUSIC_DUCK | MUSIC_LIST) {
            return Err(EACCES);
        }
        let slot = self.clients.index(badge).ok_or(EINVAL)?;
        let buf = self.clients.buffer(badge).ok_or(EINVAL)?;
        let text = |buf: &[u8], len: u64| -> Result<String, i64> {
            let b = buf.get(..(len as usize).min(1024)).ok_or(EINVAL)?;
            Ok(String::from(core::str::from_utf8(b).map_err(|_| EINVAL)?))
        };
        match msg.label {
            MUSIC_PLAY => {
                let t = text(buf, msg.data[0])?;
                let (what, count, name) = self.play(&t, msg.data[1])?;
                let n = name.len().min(buf.len());
                buf[..n].copy_from_slice(&name.as_bytes()[..n]);
                reply.data[..3].copy_from_slice(&[what as u64, count, n as u64]);
                self.played();
            }
            MUSIC_PLAY_SONG => {
                let id = msg.data[0] as u32;
                let t = text(buf, msg.data[1])?;
                let mut ids: Vec<u32> = self.library.search(&t).map(|s| s.id).collect();
                if !ids.contains(&id) {
                    self.library.song(id).ok_or(ENOENT)?;
                    ids = alloc::vec![id];
                }
                let at = ids.iter().position(|i| *i == id).unwrap_or(0);
                self.player.stop(&mut self.disk);
                self.player.queue = ids;
                self.player.start(&mut self.disk, &self.library, at, 0)?;
                self.played();
            }
            MUSIC_CONTROL => self.control(msg.data[0], msg.data[1])?,
            MUSIC_STATE => {
                let id = self.player.song();
                let song = id.and_then(|id| self.library.song(id));
                let playing = if self.player.playing() { STATE_PLAYING } else { 0 };
                let loaded = if song.is_some() { STATE_LOADED } else { 0 };
                reply.data = [
                    playing | loaded,
                    id.unwrap_or(0) as u64,
                    self.player.position_ms(),
                    song.map_or(0, |s| s.ms),
                    self.library.songs.len() as u64,
                    self.library.version,
                ];
                let mut t = String::new();
                if let Some(s) = song {
                    let _ = write!(t, "{}\n{}\n{}", s.tags.title, s.tags.artist, s.tags.album);
                }
                t.push('\0');
                buf.get_mut(..t.len()).ok_or(EINVAL)?.copy_from_slice(t.as_bytes());
            }
            MUSIC_LIST => {
                let t = text(buf, msg.data[2])?;
                let mut out = List { buf, len: 0, count: 0, total: 0, start: msg.data[1] };
                match msg.data[0] {
                    LIST_SONGS => {
                        for s in self.library.search(&t) {
                            let (id, ms) = (s.id, s.ms);
                            out.add(format_args!(
                                "{id}\t{ms}\t{}\t{}\n",
                                s.tags.title, s.tags.artist
                            ));
                        }
                    }
                    LIST_PLAYLISTS => {
                        for p in &self.library.playlists {
                            out.add(format_args!("{}\n", p.name));
                        }
                    }
                    LIST_ARTISTS => {
                        for a in self.library.artists() {
                            out.add(format_args!("{a}\n"));
                        }
                    }
                    _ => return Err(EINVAL),
                }
                reply.data[..3].copy_from_slice(&[out.count, out.total, out.len as u64]);
            }
            MUSIC_COVER => {
                let (id, size) = (msg.data[0] as u32, msg.data[1] as usize);
                if !(1..=COVER_MAX).contains(&size) || buf.len() < size * size * 4 {
                    return Err(EINVAL);
                }
                if self.cover.as_ref().is_none_or(|c| (c.0, c.1) != (id, size)) {
                    self.cover = Some((id, size, self.make_cover(id, size)?));
                }
                if let Some((_, _, pixels)) = &self.cover {
                    buf[..pixels.len()].copy_from_slice(pixels);
                }
            }
            MUSIC_WATCH if msg.cap != NO_CAP => {
                if let Some((old, _)) = self.watchers[slot].take() {
                    let _ = ipc::cap_close(old);
                }
                self.watchers[slot] = Some((msg.cap as Handle, msg.data[0]));
            }
            MUSIC_DUCK => self.duck(msg.data[0] != 0),
            _ => return Err(EINVAL),
        }
        Ok(())
    }
}

/// Lines of a reply: those from number `start` on, as many as fit.
struct List<'a> {
    buf: &'a mut [u8],
    len: usize,
    count: u64,
    total: u64,
    start: u64,
}

impl List<'_> {
    fn add(&mut self, line: core::fmt::Arguments) {
        self.total += 1;
        // Nothing after the first line that did not fit.
        if self.total <= self.start || self.start + self.count + 1 != self.total {
            return;
        }
        let line = alloc::fmt::format(line);
        if let Some(room) = self.buf.get_mut(self.len..self.len + line.len()) {
            room.copy_from_slice(line.as_bytes());
            self.len += line.len();
            self.count += 1;
        }
    }
}

fn main() -> i32 {
    let timer = ipc::notify_create().and_then(|n| ipc::notify_bind(ENDPOINT, n).map(|_| n));
    let Ok(timer) = timer else {
        println!("musicd: cannot set up the timer");
        return 1;
    };
    let mut s = Service {
        clients: Clients::new(CLIENTS_BASE),
        watchers: [None; MAX_CLIENTS],
        disk: None,
        library: Library::default(),
        player: Player::new(AUDIOD),
        counts: Vec::new(),
        timer,
        ducked_until: 0,
        cover: None,
    };
    s.arm(LOOK, FIRST_LOOK_MS);
    println!("musicd: ready");
    let mut msg = Message::new(0);
    loop {
        let Ok((token, badge)) = ipc::recv_badged(ENDPOINT, &mut msg) else { return 1 };
        if msg.label == ipc::NOTIFICATION {
            s.timers(msg.data[0]);
            continue;
        }
        let mut reply = Message::new(0);
        if let Err(e) = s.request(badge, &msg, &mut reply) {
            reply = Message::new(e as u64);
        }
        // A capability that no request keeps would stay open for ever.
        if msg.cap != NO_CAP
            && (reply.label != 0 || !matches!(msg.label, MUSIC_ATTACH | MUSIC_WATCH))
        {
            let _ = ipc::cap_close(msg.cap as Handle);
        }
        let _ = ipc::reply(token, &reply);
    }
}
