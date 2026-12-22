//! The FoddiOS Remote Desktop switch and what its server says about itself
//! (ADR-0063, `docs/abi/frd.md`).
//!
//! `remoted` listens only while the file [`FILE`] exists on the disk. It is
//! made and removed by the switch on Settings > Network > Remote desktop
//! (and by the web panel and the server console); the server looks for it
//! about once a second, so a change takes effect at once. A fresh disk has
//! no such file: nothing listens on the network until the user asks for it.
//!
//! While it runs the server keeps [`STATUS`] current: whether it listens,
//! at which address, its certificate's fingerprint and who is connected.
//! The file has a fixed size and is rewritten in place, so a reader never
//! sees half of it. Making [`DISCONNECT`] asks the server to end the
//! session; the server removes the file when it has seen it.

use crate::fs::Mount;

/// Present while remote desktop is on. Its content is `on`; the boot tests
/// write a test account's password there instead.
pub const FILE: &str = "FoddiOS/remote-desktop";
/// Present while the clipboard is not shared with remote clients.
pub const CLIPBOARD_OFF: &str = "FoddiOS/remote-clipboard-off";
/// What the server says about itself.
pub const STATUS: &str = "FoddiOS/remote-status";
/// Made to ask the server to end the session.
pub const DISCONNECT: &str = "FoddiOS/remote-disconnect";

/// The fixed size of [`STATUS`].
pub const STATUS_SIZE: usize = 320;
/// The longest device or account name kept in the status.
pub const NAME_MAX: usize = 48;

fn exists(disk: &mut Mount, path: &str) -> bool {
    match disk.open(path) {
        Ok(f) => {
            disk.close(f);
            true
        }
        Err(_) => false,
    }
}

/// Makes `path` with `content` when `present`, removes it otherwise.
fn set_file(disk: &mut Mount, path: &str, present: bool, content: &[u8]) -> Result<(), i64> {
    if present == exists(disk, path) {
        return Ok(());
    }
    if !present {
        return disk.remove(path);
    }
    // The system folder exists on any disk FoddiOS has started from, but
    // make it if it does not.
    if let Ok(dir) = disk.create("FoddiOS", true) {
        disk.close(dir);
    }
    let mut f = disk.create(path, false)?;
    let written = disk.write_all(&mut f, 0, content);
    disk.close(f);
    written
}

/// Whether remote desktop is on for this disk.
pub fn enabled(disk: &mut Mount) -> bool {
    exists(disk, FILE)
}

/// Turns remote desktop on (makes [`FILE`]) or off (removes it).
pub fn set(disk: &mut Mount, on: bool) -> Result<(), i64> {
    set_file(disk, FILE, on, b"on\n")
}

/// Whether the clipboard is shared with remote clients.
pub fn clipboard(disk: &mut Mount) -> bool {
    !exists(disk, CLIPBOARD_OFF)
}

/// Turns the sharing of the clipboard on or off. It applies to the next
/// connection.
pub fn set_clipboard(disk: &mut Mount, on: bool) -> Result<(), i64> {
    set_file(disk, CLIPBOARD_OFF, !on, b"off\n")
}

/// Asks the server to end the session, if there is one.
pub fn disconnect(disk: &mut Mount) -> Result<(), i64> {
    set_file(disk, DISCONNECT, true, b"now\n")
}

/// Whether a disconnection was asked for; the request is taken away.
pub fn take_disconnect(disk: &mut Mount) -> bool {
    exists(disk, DISCONNECT) && disk.remove(DISCONNECT).is_ok()
}

/// What the server is doing.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum State {
    /// Not listening: switched off.
    #[default]
    Off,
    /// Switched on, but there is no network address yet.
    NoNetwork,
    /// Listening at `address`:`port`.
    Listening,
}

/// A short name, as bytes of UTF-8.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Name {
    pub bytes: [u8; NAME_MAX],
    pub len: usize,
}

impl Default for Name {
    fn default() -> Name {
        Name::empty()
    }
}

impl Name {
    pub const fn empty() -> Name {
        Name { bytes: [0; NAME_MAX], len: 0 }
    }

    /// Keeps as much of `text` as fits, cut at a character boundary, and
    /// only what can stand in one line of the status file.
    pub fn new(text: &str) -> Name {
        let mut n = Name::default();
        for ch in text.chars() {
            if ch.is_control() {
                continue;
            }
            let mut b = [0u8; 4];
            let s = ch.encode_utf8(&mut b);
            if n.len + s.len() > NAME_MAX {
                break;
            }
            n.bytes[n.len..n.len + s.len()].copy_from_slice(s.as_bytes());
            n.len += s.len();
        }
        n
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }
}

/// Who is connected.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Client {
    /// The client's IPv4 address.
    pub peer: u32,
    /// The name the client gave for its computer.
    pub device: Name,
    /// The account that signed in.
    pub account: Name,
}

/// The content of [`STATUS`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Status {
    pub state: State,
    /// This computer's IPv4 address.
    pub address: u32,
    pub port: u16,
    /// The certificate's SHA-256 fingerprint in hex, as clients show it.
    pub fingerprint: [u8; 64],
    pub client: Option<Client>,
}

impl Default for Status {
    fn default() -> Status {
        Status { state: State::Off, address: 0, port: 0, fingerprint: [b'0'; 64], client: None }
    }
}

struct Out<'a> {
    buf: &'a mut [u8],
    len: usize,
}

impl core::fmt::Write for Out<'_> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let end = self.len + s.len();
        if end > self.buf.len() {
            return Err(core::fmt::Error);
        }
        self.buf[self.len..end].copy_from_slice(s.as_bytes());
        self.len = end;
        Ok(())
    }
}

impl Status {
    /// The status as the file holds it: lines of `key=value`, then spaces
    /// up to the fixed size.
    pub fn encode(&self) -> [u8; STATUS_SIZE] {
        use core::fmt::Write;
        let mut buf = [b' '; STATUS_SIZE];
        let mut out = Out { buf: &mut buf[..STATUS_SIZE - 1], len: 0 };
        let state = match self.state {
            State::Off => "off",
            State::NoNetwork => "no-network",
            State::Listening => "listening",
        };
        let hex = core::str::from_utf8(&self.fingerprint).unwrap_or("");
        // The longest status fits: the names are capped.
        let _ = write!(
            out,
            "state={state}\naddress={}\nport={}\nfingerprint={hex}\n",
            self.address, self.port
        );
        if let Some(c) = &self.client {
            let _ = write!(
                out,
                "peer={}\ndevice={}\naccount={}\n",
                c.peer,
                c.device.as_str(),
                c.account.as_str()
            );
        }
        buf[STATUS_SIZE - 1] = b'\n';
        buf
    }

    /// Reads what [`Status::encode`] wrote. `None` for anything else.
    pub fn decode(bytes: &[u8]) -> Option<Status> {
        let text = core::str::from_utf8(bytes).ok()?;
        let mut s = Status::default();
        let mut client = Client::default();
        let mut seen_state = false;
        let mut seen_peer = false;
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else { continue };
            match key {
                "state" => {
                    s.state = match value {
                        "off" => State::Off,
                        "no-network" => State::NoNetwork,
                        "listening" => State::Listening,
                        _ => return None,
                    };
                    seen_state = true;
                }
                "address" => s.address = value.parse().ok()?,
                "port" => s.port = value.parse().ok()?,
                "fingerprint" => {
                    let v = value.as_bytes();
                    if v.len() != 64 || !v.iter().all(u8::is_ascii_hexdigit) {
                        return None;
                    }
                    s.fingerprint.copy_from_slice(v);
                }
                "peer" => {
                    client.peer = value.parse().ok()?;
                    seen_peer = true;
                }
                "device" => client.device = Name::new(value),
                "account" => client.account = Name::new(value),
                _ => {}
            }
        }
        if !seen_state {
            return None;
        }
        if seen_peer && s.state == State::Listening {
            s.client = Some(client);
        }
        Some(s)
    }

    /// Reads the server's status from the disk. `None` when the server has
    /// written none.
    pub fn read(disk: &mut Mount) -> Option<Status> {
        let f = disk.open(STATUS).ok()?;
        let mut buf = [0u8; STATUS_SIZE];
        let mut n = 0;
        while n < buf.len() {
            match disk.read(&f, n as u64, &mut buf[n..]) {
                Ok(0) | Err(_) => break,
                Ok(k) => n += k,
            }
        }
        disk.close(f);
        Status::decode(&buf[..n])
    }

    /// Writes the status in place, making the file the first time.
    pub fn write(&self, disk: &mut Mount) -> Result<(), i64> {
        let bytes = self.encode();
        let mut f = match disk.open(STATUS) {
            Ok(f) if f.size == STATUS_SIZE as u64 => f,
            Ok(f) => {
                // Not ours, or from another version: start again.
                disk.close(f);
                disk.remove(STATUS)?;
                disk.create(STATUS, false)?
            }
            Err(_) => disk.create(STATUS, false)?,
        };
        let written = disk.write_all(&mut f, 0, &bytes);
        disk.close(f);
        written
    }
}
