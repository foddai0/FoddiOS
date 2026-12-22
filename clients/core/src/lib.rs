//! The part of a FoddiOS Remote Desktop client that every client shares
//! (ADR-0063, `docs/abi/frd.md`): the TLS connection with trust by
//! fingerprint, sign-in, the monitor list, the pictures of the screens
//! built from frames, acknowledgements, and input messages.
//!
//! It has no window system, files or clock of its own: a client for
//! Windows or FoddiOS, or the headless one used by the tests, gives it a
//! byte stream and random bytes, calls [`Client::step`] when data waits,
//! and draws [`Client::screen`] after each [`Event::Frame`].

#![no_std]

extern crate alloc;

#[cfg(test)]
mod fuzz;
mod picture;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use foddi_frd::clipboard::{self, Clip, Incoming};
use foddi_frd::control::{self, Control, Monitor};
use foddi_frd::input::{self, Input};
use foddi_frd::screen::{self, Message};
use foddi_frd::{HEADER, Header, channel, feature};
use foddi_tls::tls::{Buffers, Config, Pin, Transport};

pub use foddi_frd::control::{Screen as Place, bye, result};
pub use foddi_frd::input::{button, lock};
pub use picture::{Picture, Rect};

/// What this client announces unless told otherwise: palette and
/// compressed tiles, copies, clipboard text.
pub const FEATURES: u32 =
    feature::PALETTE | feature::COMPRESSED | feature::COPY | feature::CLIPBOARD_TEXT;

/// Everything this client can read: [`FEATURES`] and lossy tiles (each
/// followed by a lossless one when its picture rests). Lossy tiles are
/// announced only when the user chose them ([`Client::connect_with`]):
/// until then every pixel shown is exact at every moment.
pub const SUPPORTED: u32 = FEATURES | feature::LOSSY;

/// What went wrong; the connection is over.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    /// The TLS connection failed. `UnknownIssuer` means the server's
    /// fingerprint was not accepted.
    Tls(foddi_tls::Error),
    /// The server closed the connection.
    Closed,
    /// The server sent something the protocol does not allow.
    Protocol(&'static str),
    /// The server speaks another version of the protocol.
    Version(u16),
    /// A message does not fit: a name or password that is too long.
    TooLong,
}

impl From<foddi_tls::Error> for Error {
    fn from(e: foddi_tls::Error) -> Error {
        Error::Tls(e)
    }
}

impl From<foddi_frd::Error> for Error {
    fn from(_: foddi_frd::Error) -> Error {
        Error::Protocol("malformed message")
    }
}

/// The answer to a sign-in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SignIn {
    /// Signed in; the server gives at most this many screens.
    Welcome {
        max_screens: u8,
    },
    Wrong,
    /// Sign-in is paused: try again after this many seconds.
    Wait(u16),
    /// Someone else is connected.
    InUse,
    /// Nobody can sign in on this machine yet.
    Off,
}

/// What [`Client::step`] found.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Event {
    /// Nothing to show (a part of a frame, a ping).
    None,
    /// The server made new screens: [`Client::screens`] changed and their
    /// pictures start empty.
    Layout,
    /// Screen `screen` shows a new frame; `changed` is the area to draw
    /// again.
    Frame { screen: usize, changed: Rect },
    /// The server's clipboard text arrived: [`Client::clipboard`].
    Clipboard,
    /// The server ended the session (a `bye` reason).
    Bye(u8),
}

/// One screen of the session.
pub struct Screen {
    /// Which monitor of the list it is for, and where it is on the
    /// session's desktop.
    pub place: Place,
    /// What it shows.
    pub picture: Picture,
    frame: Option<(u32, u32)>,
    last: u32,
}

/// True if `screens` have sides a screen may have and together no more
/// pixels than `asked`.
fn screens_fit(screens: &[foddi_frd::control::Screen], asked: u64) -> bool {
    let side = |v: u16| (1..=foddi_frd::layout::MAX_SIDE).contains(&v);
    screens.iter().all(|s| side(s.w) && side(s.h))
        && screens.iter().map(|s| s.w as u64 * s.h as u64).sum::<u64>() <= asked
}

/// A connection to a FoddiOS machine.
pub struct Client<T: Transport> {
    tls: foddi_tls::tls::Client<'static, T>,
    /// The server's name and what both sides can do.
    pub server: String,
    pub features: u32,
    layout_id: u8,
    screens: Vec<Screen>,
    /// The pixels of the monitors last sent: the server's screens may
    /// not have more, whatever it says.
    asked_pixels: u64,
    /// The message being received.
    message: Vec<u8>,
    out: Vec<u8>,
    /// This computer's clipboard text as last offered, and its serial.
    clip_out: Vec<u8>,
    clip_serial: u32,
    /// The server's clipboard text: pieces, then the whole.
    clip_in: Vec<u8>,
    clip_got: Incoming,
    clip_text: String,
}

impl<T: Transport> Client<T> {
    /// Connects over `t`: the TLS handshake, in which `pin` gets the
    /// SHA-256 of the server's certificate and says whether to go on (a
    /// client shows it to the user the first time and remembers it), then
    /// the exchange of names. `name` is this computer's, shown on the
    /// server.
    pub fn connect(t: T, random: fn(&mut [u8]), pin: Pin, name: &str) -> Result<Client<T>, Error> {
        Client::connect_with(t, random, pin, name, FEATURES)
    }

    /// As [`Client::connect`], announcing only `features` (bits of
    /// [`SUPPORTED`]): a client leaves out `feature::CLIPBOARD_TEXT` to
    /// keep the two clipboards apart, or adds `feature::LOSSY`.
    pub fn connect_with(
        t: T,
        random: fn(&mut [u8]),
        pin: Pin,
        name: &str,
        features: u32,
    ) -> Result<Client<T>, Error> {
        let ours = features & SUPPORTED;
        // The buffers live as long as the connection; a client makes few
        // connections in its life, so they are not taken back.
        let buffers: &'static mut Buffers = Box::leak(Box::new(Buffers::new()));
        let cfg = Config { host: "", now: 0, random, roots: &[], alpn: None, pin: Some(pin) };
        let tls = foddi_tls::tls::Client::connect(t, buffers, &cfg)?;
        let mut c = Client {
            tls,
            server: String::new(),
            features: 0,
            layout_id: 0,
            screens: Vec::new(),
            asked_pixels: 0,
            message: Vec::new(),
            out: vec![0; 2048],
            clip_out: Vec::new(),
            clip_serial: 0,
            clip_in: Vec::new(),
            clip_got: Incoming::new(),
            clip_text: String::new(),
        };
        c.control(&Control::Hello { version: foddi_frd::VERSION, features: ours, name })?;
        loop {
            let (ch, kind) = c.receive()?;
            if ch != channel::CONTROL {
                return Err(Error::Protocol("pictures before the welcome"));
            }
            match control::parse(kind, &c.message)? {
                Some(Control::Welcome { version, features, name, .. }) => {
                    if version != foddi_frd::VERSION {
                        return Err(Error::Version(version));
                    }
                    c.features = features & ours;
                    c.server = String::from(name);
                    return Ok(c);
                }
                Some(Control::Bye { .. }) => return Err(Error::Closed),
                Some(_) => return Err(Error::Protocol("no welcome")),
                None => {}
            }
        }
    }

    /// Signs in. After `Wrong` the same connection takes another try,
    /// until the server closes it.
    pub fn sign_in(&mut self, user: &str, password: &[u8]) -> Result<SignIn, Error> {
        self.control(&Control::SignIn { user, password })?;
        loop {
            let (ch, kind) = self.receive()?;
            if ch != channel::CONTROL {
                return Err(Error::Protocol("pictures before sign-in"));
            }
            match control::parse(kind, &self.message)? {
                Some(Control::SignedIn { result: r, wait_seconds, max_screens }) => {
                    return Ok(match r {
                        result::WELCOME => SignIn::Welcome { max_screens },
                        result::WRONG => SignIn::Wrong,
                        result::WAIT => SignIn::Wait(wait_seconds),
                        result::IN_USE => SignIn::InUse,
                        result::OFF => SignIn::Off,
                        _ => return Err(Error::Protocol("unknown sign-in result")),
                    });
                }
                Some(Control::Ping(token)) => self.control(&Control::Pong(token))?,
                Some(Control::Bye { .. }) => return Err(Error::Closed),
                Some(_) => return Err(Error::Protocol("no answer to sign-in")),
                None => {}
            }
        }
    }

    /// Sends this computer's monitors (or the client's windows): the
    /// server answers with screens, which arrive as [`Event::Layout`].
    /// Also during a session, when they change.
    pub fn monitors(&mut self, monitors: &[Monitor]) -> Result<(), Error> {
        if monitors.is_empty() || monitors.len() > foddi_frd::MAX_MONITORS {
            return Err(Error::TooLong);
        }
        let mut list = [Monitor::default(); foddi_frd::MAX_MONITORS];
        list[..monitors.len()].copy_from_slice(monitors);
        self.asked_pixels = monitors.iter().map(|m| m.w as u64 * m.h as u64).sum();
        self.control(&Control::Monitors { list, count: monitors.len() })
    }

    /// Names the layout of this computer's keyboard (`it`, `us`, ...), so
    /// that key positions become the characters printed on its keys.
    pub fn keyboard(&mut self, layout: &str) -> Result<(), Error> {
        let mut code = [0u8; 4];
        if layout.len() > 4 {
            return Err(Error::TooLong);
        }
        code[..layout.len()].copy_from_slice(layout.as_bytes());
        self.control(&Control::Keyboard(code))
    }

    /// The screens of the current layout.
    pub fn screens(&self) -> &[Screen] {
        &self.screens
    }

    pub fn screen(&self, i: usize) -> Option<&Screen> {
        self.screens.get(i)
    }

    /// True when a message, or part of one, already arrived: `step` will
    /// not wait long. A client also calls `step` when its socket has
    /// data.
    pub fn waiting(&self) -> bool {
        self.tls.buffered()
    }

    /// The transport, for a client that waits on its socket.
    pub fn transport(&mut self) -> &mut T {
        self.tls.transport()
    }

    /// Receives one message and acts on it. Waits for the message.
    pub fn step(&mut self) -> Result<Event, Error> {
        let (ch, kind) = self.receive()?;
        if ch == channel::CONTROL {
            return self.on_control(kind);
        }
        if ch == channel::CLIPBOARD {
            return self.on_clipboard(kind);
        }
        let n = ch.wrapping_sub(channel::SCREEN) as usize;
        if ch < channel::SCREEN || n >= self.screens.len() {
            // Channels of later versions, and frames of screens that a
            // new layout removed.
            return Ok(Event::None);
        }
        let Some(msg) = screen::parse(kind, &self.message)? else {
            return Ok(Event::None);
        };
        let layout = self.layout_id;
        let s = &mut self.screens[n];
        match msg {
            Message::Frame { layout_id, frame } => {
                if layout_id != layout {
                    // A frame of the layout before: its parts are skipped.
                    s.frame = None;
                    return Ok(Event::None);
                }
                if s.frame.is_some() {
                    return Err(Error::Protocol("a frame inside a frame"));
                }
                s.frame = Some((frame, 0));
                s.picture.begin();
                Ok(Event::None)
            }
            Message::Part(part) => {
                let Some((_, parts)) = s.frame.as_mut() else {
                    return Ok(Event::None);
                };
                s.picture.part(&part).map_err(Error::Protocol)?;
                *parts += 1;
                Ok(Event::None)
            }
            Message::Done { frame, parts } => {
                let Some((now, count)) = s.frame.take() else {
                    return Ok(Event::None);
                };
                if frame != now || parts != count {
                    return Err(Error::Protocol("the end of another frame"));
                }
                s.last = frame;
                let changed = s.picture.end();
                let size = screen::write_ack(&mut self.out, n as u8, frame, 0)?;
                self.tls.write(&self.out[..size])?;
                Ok(Event::Frame { screen: n, changed })
            }
            Message::Ack { .. } => Err(Error::Protocol("an acknowledgement from the server")),
        }
    }

    fn on_control(&mut self, kind: u8) -> Result<Event, Error> {
        match control::parse(kind, &self.message)? {
            Some(Control::Ping(token)) => {
                self.control(&Control::Pong(token))?;
                Ok(Event::None)
            }
            Some(Control::Screens { layout_id, list, count }) => {
                // The pictures are memory of this computer: a server
                // cannot make them larger than the monitors it was given.
                if !screens_fit(&list[..count], self.asked_pixels) {
                    return Err(Error::Protocol("screens larger than the monitors"));
                }
                self.layout_id = layout_id;
                self.screens.clear();
                for place in &list[..count] {
                    self.screens.push(Screen {
                        place: *place,
                        picture: Picture::new(place.w, place.h),
                        frame: None,
                        last: 0,
                    });
                }
                Ok(Event::Layout)
            }
            Some(Control::Bye { reason, .. }) => Ok(Event::Bye(reason)),
            Some(Control::Pong(_)) | None => Ok(Event::None),
            Some(_) => Err(Error::Protocol("a client's message from the server")),
        }
    }

    // ---- input ------------------------------------------------------------

    /// A key went down or up: `usage` is its position (USB HID keyboard
    /// page), `locks` the lock keys now on (`lock` bits).
    pub fn key(&mut self, usage: u16, down: bool, locks: u8) -> Result<(), Error> {
        self.input(&Input::Key { usage, down, locks })
    }

    /// Characters that have no key position (composed, pasted by an
    /// input method).
    pub fn text(&mut self, text: &str) -> Result<(), Error> {
        self.input(&Input::Text(text))
    }

    /// The pointer is at (`x`, `y`) of screen `screen`, with these
    /// buttons down (`button` bits).
    pub fn pointer(&mut self, screen: u8, x: u16, y: u16, buttons: u8) -> Result<(), Error> {
        self.input(&Input::Pointer { screen, buttons, x, y })
    }

    /// The wheel turned, in 1/120 of a notch.
    pub fn wheel(&mut self, screen: u8, dy: i16, dx: i16) -> Result<(), Error> {
        self.input(&Input::Wheel { screen, dy, dx })
    }

    /// Releases every key and button: when the client's window loses the
    /// keyboard.
    pub fn release_all(&mut self) -> Result<(), Error> {
        self.input(&Input::ReleaseAll)
    }

    /// Ends the session.
    pub fn leave(&mut self) {
        let _ = self.control(&Control::Bye { reason: bye::USER, text: "" });
        // Nothing of the two clipboards stays in this program.
        self.clip_out.fill(0);
        self.clip_in.fill(0);
        self.clip_out.clear();
        self.clip_in.clear();
        self.clip_text.clear();
        self.tls.close();
    }

    // ---- clipboard ---------------------------------------------------------

    /// True if both sides share clipboard text.
    pub fn shares_clipboard(&self) -> bool {
        self.features & feature::CLIPBOARD_TEXT != 0
    }

    /// This computer's clipboard changed to `text` (`\n` line ends;
    /// empty: it holds no text). The server is told, and gets the text
    /// when it asks. Text above the protocol's limit is not offered.
    pub fn set_clipboard(&mut self, text: &str) -> Result<(), Error> {
        if !self.shares_clipboard() {
            return Ok(());
        }
        self.clip_out.clear();
        if text.len() <= clipboard::MAX_TOTAL as usize {
            self.clip_out.extend_from_slice(text.as_bytes());
        }
        self.clip_serial = self.clip_serial.wrapping_add(1);
        let formats = if self.clip_out.is_empty() { 0 } else { clipboard::format::TEXT };
        self.clip(&Clip::Offer { serial: self.clip_serial, formats })
    }

    /// The server's clipboard text, after [`Event::Clipboard`].
    pub fn clipboard(&self) -> &str {
        &self.clip_text
    }

    fn on_clipboard(&mut self, kind: u8) -> Result<Event, Error> {
        if !self.shares_clipboard() {
            return Ok(Event::None);
        }
        let Some(msg) = clipboard::parse(kind, &self.message)? else {
            return Ok(Event::None);
        };
        match msg {
            Clip::Offer { serial, formats } => {
                if formats & clipboard::format::TEXT != 0 {
                    self.clip_got.expect(serial);
                    self.clip(&Clip::Request { serial, format: clipboard::format::TEXT })?;
                } else {
                    self.clip_got.clear();
                }
            }
            Clip::Request { serial, format } => {
                if serial == self.clip_serial && format == clipboard::format::TEXT {
                    self.send_clipboard()?;
                }
            }
            Clip::Data { serial, format, total, offset, bytes } => {
                if format != clipboard::format::TEXT {
                    return Ok(Event::None);
                }
                if self.clip_in.len() < total as usize {
                    self.clip_in.resize(total as usize, 0);
                }
                let whole = self
                    .clip_got
                    .piece(&mut self.clip_in, serial, total, offset, bytes)
                    .map_err(|_| Error::Protocol("clipboard pieces out of order"))?;
                if let Some(len) = whole {
                    let text = core::str::from_utf8(&self.clip_in[..len])
                        .map_err(|_| Error::Protocol("clipboard text is not UTF-8"))?;
                    self.clip_text.clear();
                    self.clip_text.push_str(text);
                    return Ok(Event::Clipboard);
                }
            }
        }
        Ok(Event::None)
    }

    /// Sends the offered text in pieces.
    fn send_clipboard(&mut self) -> Result<(), Error> {
        let (serial, total) = (self.clip_serial, self.clip_out.len());
        let text = core::mem::take(&mut self.clip_out);
        let mut offset = 0;
        let result = loop {
            let end = (offset + clipboard::PIECE).min(total);
            let msg = Clip::Data {
                serial,
                format: clipboard::format::TEXT,
                total: total as u32,
                offset: offset as u32,
                bytes: &text[offset..end],
            };
            let sent = self.clip(&msg);
            offset = end;
            if sent.is_err() || offset >= total {
                break sent;
            }
        };
        self.clip_out = text;
        result
    }

    fn clip(&mut self, msg: &Clip) -> Result<(), Error> {
        let (kind, n) =
            clipboard::write(&mut self.out[HEADER..], msg).map_err(|_| Error::TooLong)?;
        self.send(channel::CLIPBOARD, kind, n)
    }

    // ---- messages ----------------------------------------------------------

    fn control(&mut self, msg: &Control) -> Result<(), Error> {
        let (kind, n) = control::write(&mut self.out[HEADER..], msg).map_err(|_| Error::TooLong)?;
        self.send(channel::CONTROL, kind, n)
    }

    fn input(&mut self, msg: &Input) -> Result<(), Error> {
        let (kind, n) = input::write(&mut self.out[HEADER..], msg).map_err(|_| Error::TooLong)?;
        self.send(channel::INPUT, kind, n)
    }

    /// Sends the message whose body of `n` bytes is in `out` after the
    /// room for a header.
    fn send(&mut self, channel: u8, kind: u8, n: usize) -> Result<(), Error> {
        Header { kind, channel, length: n as u32 }.write(&mut self.out)?;
        self.tls.write(&self.out[..HEADER + n])?;
        Ok(())
    }

    /// Receives a whole message into `message`; returns its channel and
    /// kind.
    fn receive(&mut self) -> Result<(u8, u8), Error> {
        let mut head = [0u8; HEADER];
        self.fill_head(&mut head)?;
        let h = Header::parse(&head).ok_or(Error::Protocol("malformed header"))?;
        let cap = match h.channel {
            channel::CONTROL => control::cap(h.kind),
            channel::CLIPBOARD => clipboard::cap(h.kind),
            c if c >= channel::SCREEN => screen::cap(h.kind),
            _ => 0,
        };
        // Kinds this version does not know are skipped up to a limit.
        let cap = if cap == 0 { control::SKIP_CAP } else { cap };
        if h.length as usize > cap {
            return Err(Error::Protocol("a message that is too long"));
        }
        self.message.resize(h.length as usize, 0);
        let mut got = 0;
        while got < self.message.len() {
            match self.tls.read(&mut self.message[got..])? {
                0 => return Err(Error::Closed),
                n => got += n,
            }
        }
        Ok((h.channel, h.kind))
    }

    fn fill_head(&mut self, head: &mut [u8; HEADER]) -> Result<(), Error> {
        let mut got = 0;
        while got < HEADER {
            match self.tls.read(&mut head[got..])? {
                0 => return Err(Error::Closed),
                n => got += n,
            }
        }
        Ok(())
    }
}
