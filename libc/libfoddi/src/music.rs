//! The protocol of `musicd`, the music player's service (ADR-0110), and a
//! client for it. See `docs/abi/music.md`.
//!
//! `musicd` keeps the library (the `Music` folder), the queue and the
//! sound; the shell draws the player, claude-d and the voice service
//! start music by name. Each client attaches one buffer for texts. A
//! reply's label is 0 on success or a negative error code.

use crate::fs::{self, BUF_SIZE};
use crate::ipc::{self, Handle, Message};
use crate::syscall::EINVAL;

/// Attach the shared buffer (`cap` = memory object).
pub const MUSIC_ATTACH: u64 = 1;
/// Play what the text of `data[0]` bytes in the buffer names, with
/// `data[1]` `PLAY_*` flags. Without text and flags: go on, or play
/// everything. Reply: `data[0]` a [`What`], `data[1]` how many songs,
/// `data[2]` the length of its name in the buffer. `ENOENT`: nothing like
/// that.
pub const MUSIC_PLAY: u64 = 2;
/// Play song `data[0]`, and after it the others that the search text of
/// `data[1]` bytes in the buffer finds.
pub const MUSIC_PLAY_SONG: u64 = 3;
/// `data[0]` one of `CONTROL_*`, `data[1]` its value.
pub const MUSIC_CONTROL: u64 = 4;
/// Reply: `data[0]` `STATE_*` flags, `data[1]` the song's id, `data[2]`
/// position and `data[3]` length in ms, `data[4]` songs in the library,
/// `data[5]` a number that changes with the library; in the buffer title,
/// artist and album, a line each, then a zero byte.
pub const MUSIC_STATE: u64 = 5;
/// The names in the library: `data[0]` one of `LIST_*`, `data[1]` where
/// to start, `data[2]` the length of a search text in the buffer. Reply:
/// `data[0]` how many are in the buffer, `data[1]` how many there are,
/// `data[2]` bytes in the buffer: a line each, for songs
/// `id TAB length in ms TAB title TAB artist`, else the name.
pub const MUSIC_LIST: u64 = 6;
/// The cover of song `data[0]` as a square of `data[1]` pixels, four bytes
/// each (red, green, blue, 255). `ENOENT`: it has none.
pub const MUSIC_COVER: u64 = 7;
/// Signal the notification `cap` with `data[0]` when the state or the
/// library changes (not as the position moves).
pub const MUSIC_WATCH: u64 = 8;
/// `data[0]` 1: lower the music for a while (somebody speaks), 0: as
/// before. It ends by itself after [`DUCK_MS`].
pub const MUSIC_DUCK: u64 = 9;

/// Play the user's favourite playlist: the one played most.
pub const PLAY_FAVOURITE: u64 = 1;

pub const CONTROL_PAUSE: u64 = 0;
pub const CONTROL_RESUME: u64 = 1;
pub const CONTROL_TOGGLE: u64 = 2;
pub const CONTROL_NEXT: u64 = 3;
/// The song before; its own start when it has played for some seconds.
pub const CONTROL_PREVIOUS: u64 = 4;
/// Ends the music and forgets the queue.
pub const CONTROL_STOP: u64 = 5;
/// Go to `data[1]` ms in the song.
pub const CONTROL_SEEK: u64 = 6;
/// Look for new songs.
pub const CONTROL_RESCAN: u64 = 7;

pub const STATE_PLAYING: u64 = 1;
/// There is a song (playing or paused).
pub const STATE_LOADED: u64 = 2;

pub const LIST_SONGS: u64 = 0;
pub const LIST_PLAYLISTS: u64 = 1;
pub const LIST_ARTISTS: u64 = 2;

pub const DUCK_MS: u64 = 30_000;
/// The largest cover that fits the buffer.
pub const COVER_MAX: usize = 128;

/// Badge of claude-d.
pub const BADGE_CLAUDE: u64 = 1;
/// Badge of the voice service: it may lower the music and read the names,
/// nothing else.
pub const BADGE_VOICE: u64 = 2;

/// What [`MUSIC_PLAY`] chose.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum What {
    Everything,
    Playlist,
    Artist,
    Album,
    Song,
    /// The music that was paused.
    Resumed,
}

impl What {
    pub fn from_code(code: u64) -> What {
        match code {
            1 => What::Playlist,
            2 => What::Artist,
            3 => What::Album,
            4 => What::Song,
            5 => What::Resumed,
            _ => What::Everything,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct State {
    pub playing: bool,
    pub loaded: bool,
    pub song: u32,
    pub position_ms: u64,
    pub length_ms: u64,
    pub songs: u32,
    pub library: u64,
}

pub struct Music {
    server: Handle,
    buf: &'static mut [u8],
}

impl Music {
    /// Attaches a buffer of `BUF_SIZE` bytes mapped at `buf_addr` (page
    /// aligned, `BUF_SIZE` bytes free).
    pub fn connect(server: Handle, buf_addr: u64) -> Result<Music, i64> {
        let mem = ipc::mem_create(BUF_SIZE as u64)?;
        if let Err(e) = ipc::mem_map(mem, buf_addr) {
            let _ = ipc::cap_close(mem);
            return Err(e);
        }
        let mut msg = Message::new(MUSIC_ATTACH);
        msg.cap = mem as u64;
        let attached = ipc::call(server, &mut msg).and_then(|_| fs::check(&msg));
        // The server has its own capability to the buffer now.
        let _ = ipc::cap_close(mem);
        if let Err(e) = attached {
            let _ = ipc::mem_unmap(buf_addr);
            return Err(e);
        }
        // SAFETY: the object was just mapped there, writable, BUF_SIZE
        // bytes, and nothing else in this process uses that range.
        let buf = unsafe { core::slice::from_raw_parts_mut(buf_addr as *mut u8, BUF_SIZE) };
        Ok(Music { server, buf })
    }

    fn call(&self, label: u64, data: [u64; 3]) -> Result<Message, i64> {
        let mut msg = Message::new(label);
        msg.data[..3].copy_from_slice(&data);
        ipc::call(self.server, &mut msg)?;
        fs::check(&msg)?;
        Ok(msg)
    }

    fn put(&mut self, text: &str) -> Result<u64, i64> {
        self.buf.get_mut(..text.len()).ok_or(EINVAL)?.copy_from_slice(text.as_bytes());
        Ok(text.len() as u64)
    }

    fn text(&self, len: u64) -> &str {
        core::str::from_utf8(&self.buf[..(len as usize).min(self.buf.len())]).unwrap_or("")
    }

    /// Plays what `name` means; returns what it is, how many songs and its
    /// name.
    pub fn play(&mut self, name: &str, flags: u64) -> Result<(What, u64, &str), i64> {
        let len = self.put(name)?;
        let m = self.call(MUSIC_PLAY, [len, flags, 0])?;
        Ok((What::from_code(m.data[0]), m.data[1], self.text(m.data[2])))
    }

    pub fn play_song(&mut self, id: u32, search: &str) -> Result<(), i64> {
        let len = self.put(search)?;
        self.call(MUSIC_PLAY_SONG, [id as u64, len, 0]).map(|_| ())
    }

    pub fn control(&mut self, what: u64, value: u64) -> Result<(), i64> {
        self.call(MUSIC_CONTROL, [what, value, 0]).map(|_| ())
    }

    /// The state, and title, artist and album of the song.
    pub fn state(&mut self) -> Result<(State, [&str; 3]), i64> {
        let m = self.call(MUSIC_STATE, [0; 3])?;
        let s = State {
            playing: m.data[0] & STATE_PLAYING != 0,
            loaded: m.data[0] & STATE_LOADED != 0,
            song: m.data[1] as u32,
            position_ms: m.data[2],
            length_ms: m.data[3],
            songs: m.data[4] as u32,
            library: m.data[5],
        };
        let end = self.buf.iter().take(1024).position(|b| *b == 0).unwrap_or(0);
        let mut lines = self.text(end as u64).split('\n');
        Ok((s, [(); 3].map(|_| lines.next().unwrap_or(""))))
    }

    /// Names from number `start` on: how many the text holds, how many
    /// there are, and the text.
    pub fn list(&mut self, what: u64, start: u64, search: &str) -> Result<(u64, u64, &str), i64> {
        let len = self.put(search)?;
        let m = self.call(MUSIC_LIST, [what, start, len])?;
        Ok((m.data[0], m.data[1], self.text(m.data[2])))
    }

    /// The cover as `size` x `size` pixels of four bytes.
    pub fn cover(&mut self, id: u32, size: usize) -> Result<&[u8], i64> {
        self.call(MUSIC_COVER, [id as u64, size as u64, 0])?;
        self.buf.get(..size * size * 4).ok_or(EINVAL)
    }

    pub fn watch(&mut self, n: Handle, bits: u64) -> Result<(), i64> {
        let mut msg = Message::new(MUSIC_WATCH);
        msg.cap = n as u64;
        msg.data[0] = bits;
        ipc::call(self.server, &mut msg)?;
        fs::check(&msg)
    }

    pub fn duck(&mut self, on: bool) -> Result<(), i64> {
        self.call(MUSIC_DUCK, [on as u64, 0, 0]).map(|_| ())
    }
}
