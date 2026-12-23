//! remoted: the FoddiOS Remote Desktop server (ADR-0063). It speaks FRD,
//! the protocol of `docs/abi/frd.md` (messages in `foddi-frd`), with
//! FoddiOS Remote on another computer.
//!
//! One session at a time. A client connects over TLS, signs in and tells
//! its monitors; remoted gives the display server one remote screen per
//! monitor (`REMOTE_*` in `libfoddi::display`) and from then on sends the
//! tiles the display server changed, frame by frame, and passes on the
//! client's keys and pointer.
//!
//! It listens only while the file `FoddiOS/remote-desktop` exists on the
//! disk (`libfoddi::remote`): the switch is looked at once a second, so
//! Settings and the web panel turn it on and off
//! without a restart. While it runs it keeps `FoddiOS/remote-status`
//! current for them.
//! People sign in as the machine's administrator (`accounts.rs`). When
//! that file holds `test <password>` there is also an account named
//! `test`, with a password the boot tests make up for each run.

#![no_std]
#![no_main]

mod accounts;
mod identity;
mod screens;

use accounts::{Accounts, SignIn};
use foddi_frd::clipboard::{self, Clip, Incoming};
use foddi_frd::control::{self, Control, Monitor, bye, result};
use foddi_frd::flate::Deflater;
use foddi_frd::input::{self, Input};
use foddi_frd::layout::{self, Layout};
use foddi_frd::lossy;
use foddi_frd::screen::{self, Message as Picture, TILE, encoding};
use foddi_frd::{HEADER, Header, MAX_MONITORS, channel, feature, tile};
use foddi_keymap::{Layout as Keyboard, code, mods, translate};
use foddi_netfilter::{Proto, Rule, Scope};
use foddi_tls::server::Server as Tls;
use identity::Keys;
use libfoddi::display::MAX_OUTPUTS;
use libfoddi::fs::Mount;
use libfoddi::ipc::Handle;
use libfoddi::net::{Ipv4, Net};
use libfoddi::println;
use libfoddi::remote::{self, Name, State, Status};
use libfoddi::syscall::{self, EAGAIN, sleep_ms, uptime_ms};
use screens::Screens;

libfoddi::entry!(main);

const NETD: Handle = 0;
const VFS: Handle = 1;
const DISPLAY: Handle = 2;
const NET_BUF: u64 = 0x1000_0000;
const FS_BUF: u64 = 0x2000_0000;

const SWITCH_FILE: &str = remote::FILE;
/// How often the switch and the request to disconnect are looked at.
const SWITCH_MS: u64 = 1000;
const TEST_PREFIX: &[u8] = b"test ";
const SERVER_NAME: &str = "FoddiOS";

/// Bytes received and not yet handled; the largest message a client sends
/// is well below this.
const IN_SIZE: usize = 4096;
/// The largest body of a message a client may send: every cap below fits,
/// which the build checks.
const BODY_SIZE: usize = clipboard::DATA_HEADER + clipboard::PIECE;
const _: () = {
    let mut kind = 0u8;
    loop {
        assert!(control::cap(kind) <= BODY_SIZE && input::cap(kind) <= BODY_SIZE);
        assert!(clipboard::cap(kind) <= BODY_SIZE);
        if kind == u8::MAX {
            break;
        }
        kind += 1;
    }
    assert!(screen::cap(screen::ACK) <= BODY_SIZE && HEADER + BODY_SIZE <= IN_SIZE);
};
/// Control messages waiting to leave.
const CTL_SIZE: usize = 4096;
/// Picture messages waiting to leave: a few raw tiles.
const PIC_SIZE: usize = 96 * 1024;
/// The largest picture message: a raw tile.
const PIC_MESSAGE: usize = HEADER + screen::PART_HEADER + TILE as usize * TILE as usize * 4;
/// How often the changed rectangles are looked at.
const FRAME_MS: u64 = 15;
/// A client that has not signed in and told its monitors after this long
/// is dropped.
const SIGN_IN_MS: u64 = 120_000;
/// A connection that has not even said `HELLO` (the TLS handshake and one
/// message) after this long is dropped...
const HELLO_MS: u64 = 15_000;
/// ...and one that has not signed in yet gives way to a new connection
/// once it is this old: there is one place, and whoever holds it without
/// signing in must not keep everybody else out for two minutes.
const GIVE_WAY_MS: u64 = 5_000;
/// A `PING` leaves when nothing was sent for this long...
const PING_MS: u64 = 10_000;
/// ...and a client that was silent for this long is gone.
const SILENT_MS: u64 = 30_000;
/// Sign-in attempts on one connection.
const ATTEMPTS: u8 = 5;
/// Tiles per side of a tile bitmap (room for the largest screen, 7680
/// pixels, rounded up to a power of two), and its words.
const GRID: usize = 128;
const WORDS: usize = GRID * GRID / 64;
const TILE_AREA: usize = TILE as usize * TILE as usize;
/// The optional features this server has.
const FEATURES: u32 = feature::PALETTE
    | feature::COMPRESSED
    | feature::COPY
    | feature::LOSSY
    | feature::CLIPBOARD_TEXT;
/// How often the desktop's clipboard is looked at for a change.
const CLIP_MS: u64 = 250;
/// How often tiles that were sent lossy are looked at: one that has not
/// changed for a whole turn is sent again without loss.
const RESEND_MS: u64 = 400;
/// A tile is sent lossy only if its lossless form would be larger than
/// this share of its pixels' bytes: a quarter. Flat drawings and text
/// compress far below it and never travel lossy.
const LOSSY_ABOVE: usize = 4;
/// Rectangles smaller than this many pixels are not worth a lossy part.
const LOSSY_MIN: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Hello,
    SignIn,
    Monitors,
    Active,
}

/// One bit per tile of a screen.
#[derive(Clone, Copy)]
struct Tiles([u64; WORDS]);

impl Tiles {
    const fn new() -> Tiles {
        Tiles([0; WORDS])
    }

    fn clear(&mut self) {
        self.0 = [0; WORDS];
    }

    fn any(&self) -> bool {
        self.0.iter().any(|&w| w != 0)
    }

    /// Marks the tiles a rectangle of pixels touches.
    fn mark(&mut self, x: i32, y: i32, w: i32, h: i32) {
        if w <= 0 || h <= 0 || x < 0 || y < 0 {
            return;
        }
        let t = TILE as i32;
        let last = GRID as i32 - 1;
        for ty in (y / t).min(last)..=((y + h - 1) / t).min(last) {
            for tx in (x / t).min(last)..=((x + w - 1) / t).min(last) {
                let bit = ty as usize * GRID + tx as usize;
                self.0[bit / 64] |= 1 << (bit % 64);
            }
        }
    }

    fn has(&self, tx: usize, ty: usize) -> bool {
        let bit = ty * GRID + tx;
        self.0[bit / 64] & 1 << (bit % 64) != 0
    }

    fn set(&mut self, tx: usize, ty: usize, on: bool) {
        let bit = ty * GRID + tx;
        if on {
            self.0[bit / 64] |= 1 << (bit % 64);
        } else {
            self.0[bit / 64] &= !(1 << (bit % 64));
        }
    }

    /// Adds the tiles marked in `other`.
    fn add(&mut self, other: &Tiles) {
        for (a, b) in self.0.iter_mut().zip(&other.0) {
            *a |= b;
        }
    }

    /// Takes the first marked tile out: its column and row.
    fn take(&mut self) -> Option<(usize, usize)> {
        let (i, w) = self.0.iter_mut().enumerate().find(|(_, w)| **w != 0)?;
        let b = w.trailing_zeros() as usize;
        *w &= *w - 1;
        let bit = i * 64 + b;
        Some((bit % GRID, bit / GRID))
    }
}

/// The frame being sent.
#[derive(Clone, Copy)]
struct Sending {
    screen: usize,
    frame: u32,
    parts: u32,
    /// `FRAME` left: at least one tile differed from what the client has.
    started: bool,
    /// The screen's first frame of a layout: every tile travels.
    whole: bool,
    /// A move the display server reported, not yet looked at.
    moved: Option<Moved>,
}

/// The display server said that a rectangle will show what the screen had
/// at `from`.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Moved {
    to: (u16, u16, u16, u16),
    from: (u16, u16),
}

/// The moves reported for a screen since its last frame.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Moves {
    None,
    One(Moved),
    /// Several that do not make one move: sent as changed tiles.
    Mixed,
}

impl Moves {
    fn add(&mut self, m: Moved) {
        *self = match *self {
            Moves::None => Moves::One(m),
            // The same rectangle moved again: one move from where it was
            // at first.
            Moves::One(a) if (a.to.0, a.to.1) == m.from && (a.to.2, a.to.3) == (m.to.2, m.to.3) => {
                Moves::One(Moved { to: m.to, from: a.from })
            }
            _ => Moves::Mixed,
        };
    }

    fn take(&mut self) -> Option<Moved> {
        match core::mem::replace(self, Moves::None) {
            Moves::One(m) if (m.to.0, m.to.1) != m.from => Some(m),
            _ => None,
        }
    }
}

struct Session {
    socket: u64,
    peer: Ipv4,
    /// The name the client gave for its computer.
    device: Name,
    /// The account that signed in.
    account: Name,
    phase: Phase,
    inbuf: [u8; IN_SIZE],
    in_len: usize,
    /// Bytes of a message of an unknown kind still to be thrown away.
    skip: usize,
    ctl: [u8; CTL_SIZE],
    ctl_pos: usize,
    ctl_len: usize,
    pic: [u8; PIC_SIZE],
    pic_pos: usize,
    pic_len: usize,
    /// Bytes of the picture message now leaving that have not left yet:
    /// while it is not zero, nothing else may go in between.
    pic_left: usize,
    started: u64,
    /// When the socket was last asked whether the peer is still there.
    probed: u64,
    last_in: u64,
    last_out: u64,
    attempts: u8,
    layout: Option<Layout>,
    layout_id: u8,
    /// A monitor list that arrived while a frame was leaving: it becomes
    /// the layout when the picture queue is empty.
    pending: Option<([Monitor; MAX_MONITORS], usize)>,
    /// Per screen: the tiles that changed and were not sent yet.
    dirty: [Tiles; MAX_OUTPUTS],
    /// Per screen: what moved since its last frame.
    moves: [Moves; MAX_OUTPUTS],
    /// The tiles of the frame being sent that still have to leave.
    job: Tiles,
    sending: Option<Sending>,
    /// Per screen: the last frame sent whole, and the last one the client
    /// said it showed.
    sent: [u32; MAX_OUTPUTS],
    acked: [u32; MAX_OUTPUTS],
    /// Per screen: the client has not been sent the whole picture yet.
    whole: [bool; MAX_OUTPUTS],
    /// Per screen: tiles the client shows from a lossy part sent since
    /// the last turn of [`RESEND_MS`], and those from the turn before,
    /// which are sent again without loss at the next turn unless they
    /// changed in between.
    lossy_new: [Tiles; MAX_OUTPUTS],
    lossy_old: [Tiles; MAX_OUTPUTS],
    /// Per screen: tiles whose turn it is to be sent without loss.
    resend: [Tiles; MAX_OUTPUTS],
    /// The same for the frame being sent.
    resending: Tiles,
    lossy_turn: u64,
    /// Lossy parts sent, and tiles sent again without loss after one.
    lossy_parts: u64,
    resent: u64,
    /// What both sides can do (`foddi_frd::feature` bits).
    features: u32,
    /// Where the search for a screen with changes starts, so every screen
    /// gets its turn.
    turn: usize,
    /// Modifier keys held and Caps Lock, as `foddi_keymap::mods` bits.
    mods: u8,
    /// The layout of the client's keyboard.
    keyboard: Keyboard,
    buttons: u64,
    pointer: (i32, i32),
    /// Wheel movement not yet worth a whole notch.
    wheel: i32,
    frames: u64,
    bytes: u64,
    /// The sequence number of the desktop's clipboard last looked at.
    clip_seen: u64,
    clip_checked: u64,
    /// The serial of the last offer made to the client.
    clip_serial: u32,
    /// Clipboard text on its way to the client: serial, position, length.
    clip_out: Option<(u32, usize, usize)>,
    /// Clipboard text arriving from the client.
    clip_in: Incoming,
    /// The desktop clipboard's sequence number when it last got text
    /// from the client: such text goes when the session ends.
    clip_theirs: Option<u64>,
}

impl Session {
    const fn new() -> Session {
        Session {
            socket: 0,
            peer: Ipv4(0),
            device: Name::empty(),
            account: Name::empty(),
            phase: Phase::Hello,
            inbuf: [0; IN_SIZE],
            in_len: 0,
            skip: 0,
            ctl: [0; CTL_SIZE],
            ctl_pos: 0,
            ctl_len: 0,
            pic: [0; PIC_SIZE],
            pic_pos: 0,
            pic_len: 0,
            pic_left: 0,
            started: 0,
            probed: 0,
            last_in: 0,
            last_out: 0,
            attempts: 0,
            layout: None,
            layout_id: 0,
            pending: None,
            dirty: [Tiles::new(); MAX_OUTPUTS],
            moves: [Moves::None; MAX_OUTPUTS],
            job: Tiles::new(),
            sending: None,
            sent: [0; MAX_OUTPUTS],
            acked: [0; MAX_OUTPUTS],
            whole: [true; MAX_OUTPUTS],
            lossy_new: [Tiles::new(); MAX_OUTPUTS],
            lossy_old: [Tiles::new(); MAX_OUTPUTS],
            resend: [Tiles::new(); MAX_OUTPUTS],
            resending: Tiles::new(),
            lossy_turn: 0,
            lossy_parts: 0,
            resent: 0,
            features: 0,
            turn: 0,
            mods: 0,
            keyboard: Keyboard::Us,
            buttons: 0,
            pointer: (0, 0),
            wheel: 0,
            frames: 0,
            bytes: 0,
            clip_seen: 0,
            clip_checked: 0,
            clip_serial: 0,
            clip_out: None,
            clip_in: Incoming::new(),
            clip_theirs: None,
        }
    }

    /// Ready for a new connection. Done in place: the session is too
    /// large to be built on the stack and copied.
    fn reset(&mut self) {
        self.phase = Phase::Hello;
        self.device = Name::empty();
        self.account = Name::empty();
        self.in_len = 0;
        self.skip = 0;
        (self.ctl_pos, self.ctl_len) = (0, 0);
        (self.pic_pos, self.pic_len, self.pic_left) = (0, 0, 0);
        self.attempts = 0;
        self.layout = None;
        self.layout_id = 0;
        self.pending = None;
        for d in self.dirty.iter_mut() {
            d.clear();
        }
        self.job.clear();
        self.moves = [Moves::None; MAX_OUTPUTS];
        self.sending = None;
        self.sent = [0; MAX_OUTPUTS];
        self.acked = [0; MAX_OUTPUTS];
        self.whole = [true; MAX_OUTPUTS];
        self.forget_lossy();
        (self.lossy_parts, self.resent) = (0, 0);
        self.features = 0;
        self.turn = 0;
        self.mods = 0;
        self.keyboard = Keyboard::Us;
        self.buttons = 0;
        self.pointer = (0, 0);
        self.wheel = 0;
        (self.clip_seen, self.clip_checked, self.clip_serial) = (0, 0, 0);
        self.clip_out = None;
        self.clip_in.clear();
        self.clip_theirs = None;
        self.frames = 0;
        self.bytes = 0;
    }

    fn pending_out(&self) -> bool {
        self.ctl_pos < self.ctl_len || self.pic_pos < self.pic_len
    }

    fn consume(&mut self, n: usize) {
        self.inbuf.copy_within(n..self.in_len, 0);
        self.in_len -= n;
    }

    /// Queues a control message. False: no room, which only a client that
    /// floods the server without reading can cause.
    fn control(&mut self, msg: &Control) -> bool {
        let mut body = [0u8; 700];
        let Ok((kind, n)) = control::write(&mut body, msg) else { return false };
        self.queue(channel::CONTROL, kind, &body[..n])
    }

    /// Queues a clipboard message, in the same queue. False: no room.
    fn clip(&mut self, msg: &Clip) -> bool {
        let mut body = [0u8; clipboard::DATA_HEADER + clipboard::PIECE];
        let Ok((kind, n)) = clipboard::write(&mut body, msg) else { return false };
        self.queue(channel::CLIPBOARD, kind, &body[..n])
    }

    fn queue(&mut self, channel: u8, kind: u8, body: &[u8]) -> bool {
        if self.ctl_pos == self.ctl_len {
            self.ctl_pos = 0;
            self.ctl_len = 0;
        }
        match foddi_frd::message(&mut self.ctl[self.ctl_len..], channel, kind, body) {
            Ok(m) => {
                self.ctl_len += m;
                true
            }
            Err(_) => false,
        }
    }

    /// Room left in the queue of control and clipboard messages.
    fn ctl_room(&self) -> usize {
        // A queue that was sent whole starts again at its beginning.
        if self.ctl_pos == self.ctl_len { CTL_SIZE } else { CTL_SIZE - self.ctl_len }
    }

    /// Says goodbye; the caller then drops the connection.
    fn bye(&mut self, reason: u8, text: &str) {
        self.control(&Control::Bye { reason, text });
    }

    /// Room for picture messages, after moving what waits to the front.
    fn pic_space(&mut self) -> &mut [u8] {
        if self.pic_pos == self.pic_len {
            self.pic_pos = 0;
            self.pic_len = 0;
        } else if self.pic_pos >= PIC_SIZE / 2 {
            self.pic.copy_within(self.pic_pos..self.pic_len, 0);
            self.pic_len -= self.pic_pos;
            self.pic_pos = 0;
        }
        &mut self.pic[self.pic_len..]
    }

    fn forget_lossy(&mut self) {
        for i in 0..MAX_OUTPUTS {
            self.lossy_new[i].clear();
            self.lossy_old[i].clear();
            self.resend[i].clear();
        }
        self.resending.clear();
    }

    /// Once every [`RESEND_MS`]: the tiles that were sent lossy a turn ago
    /// and have not changed since are due without loss, so nothing stays
    /// blurred for longer than two turns after it stopped changing.
    fn turn_lossy(&mut self, now: u64) {
        if now.saturating_sub(self.lossy_turn) < RESEND_MS {
            return;
        }
        self.lossy_turn = now;
        for i in 0..MAX_OUTPUTS {
            let due = self.lossy_old[i];
            self.resend[i].add(&due);
            self.dirty[i].add(&due);
            self.lossy_old[i] = self.lossy_new[i];
            self.lossy_new[i].clear();
        }
    }

    fn all_dirty(&mut self, screens: &Screens) {
        for i in 0..screens.count() {
            let (w, h) = screens.size(i);
            self.dirty[i].mark(0, 0, w, h);
        }
    }
}

static mut SESSION: Session = Session::new();
static mut TLS: Tls = Tls::new();
/// Scratch for the tile being sent: its pixels, the same as bytes, and
/// its packed form.
static mut TILE_PIXELS: [u32; TILE_AREA] = [0; TILE_AREA];
static mut TILE_BYTES: [u8; TILE_AREA * 4] = [0; TILE_AREA * 4];
static mut TILE_PACKED: [u8; TILE_AREA * 4] = [0; TILE_AREA * 4];
static mut TILE_TRY: [u8; TILE_AREA * 4] = [0; TILE_AREA * 4];
/// One DEFLATE stream per screen.
static mut STREAMS: [Deflater; MAX_OUTPUTS] = [const { Deflater::new() }; MAX_OUTPUTS];

struct Server {
    net: Net,
    screens: Screens,
    disk: Mount,
    keys: Keys,
    accounts: Accounts,
    /// The optional features announced: all, or all but the clipboard.
    features: u32,
    /// What Settings, the web panel and the server console show.
    status: Status,
}

/// Sends what TLS has ready, as far as the socket takes it.
fn send_tls(net: &mut Net, socket: u64, t: &mut Tls) -> Result<(), i64> {
    while !t.output().is_empty() {
        let n = net.tcp_send_some(socket, t.output())?;
        if n == 0 {
            break;
        }
        t.sent(n);
    }
    Ok(())
}

/// A name a client sent, made safe for the log: printable characters
/// only, at most 48 bytes.
fn clean<'a>(name: &str, out: &'a mut [u8; 48]) -> &'a str {
    let mut len = 0;
    for c in name.chars().filter(|c| !c.is_control()) {
        if len + c.len_utf8() > out.len() {
            break;
        }
        len += c.encode_utf8(&mut out[len..]).len();
    }
    core::str::from_utf8(&out[..len]).unwrap_or("")
}

/// Adler-32 of `bytes`, for the boot tests' log lines only.
fn adler(bytes: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for chunk in bytes.chunks(4096) {
        for &byte in chunk {
            a += byte as u32;
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    b << 16 | a
}

impl Server {
    /// Moves queued output towards the socket: control messages first,
    /// and never one message inside another. False: the connection broke.
    fn flush(&mut self, s: &mut Session, t: &mut Tls) -> bool {
        loop {
            if send_tls(&mut self.net, s.socket, t).is_err() {
                return false;
            }
            if !t.output().is_empty() {
                return true;
            }
            let n = if s.pic_left == 0 && s.ctl_pos < s.ctl_len {
                let n = t.write(&s.ctl[s.ctl_pos..s.ctl_len]);
                s.ctl_pos += n;
                n
            } else if s.pic_pos < s.pic_len {
                if s.pic_left == 0 {
                    // The queue holds whole messages only.
                    let Some(h) = Header::parse(&s.pic[s.pic_pos..s.pic_len]) else { return false };
                    s.pic_left = (HEADER + h.length as usize).min(s.pic_len - s.pic_pos);
                }
                let n = t.write(&s.pic[s.pic_pos..s.pic_pos + s.pic_left]);
                s.pic_pos += n;
                s.pic_left -= n;
                n
            } else {
                return true;
            };
            if n == 0 {
                return true;
            }
            s.bytes += n as u64;
            s.last_out = uptime_ms();
        }
    }

    /// Ends the session: closes its connection, lets go of every button
    /// and gives the desktop back. Returns false, the new value of "a
    /// session is in use".
    fn end(&mut self, s: &mut Session, t: &mut Tls) -> bool {
        t.close();
        let _ = send_tls(&mut self.net, s.socket, t);
        self.net.tcp_close(s.socket);
        // No button stays held on the machine after the client left.
        if s.buttons != 0 && s.phase == Phase::Active {
            self.screens.pointer(s.pointer, 0, 0);
        }
        // Text that came from this client does not stay for whoever uses
        // the desktop next, here or from another computer; text copied
        // in FoddiOS itself does. The copies made on the way go too.
        if let Some(seq) = s.clip_theirs.take()
            && self.screens.clipboard_state().is_some_and(|(_, now)| now == seq)
        {
            let _ = self.screens.clipboard_put(0);
        }
        self.screens.clipboard_wipe();
        // First the status, then the screens: the shell reads who is
        // connected when the screens change, and locks the desktop when
        // it finds nobody.
        if self.status.client.take().is_some() {
            self.publish();
        }
        self.screens.end();
        if s.lossy_parts > 0 {
            println!(
                "remoted: {}: {} lossy part(s), {} tile(s) sent again without loss",
                s.peer, s.lossy_parts, s.resent
            );
        }
        println!("remoted: {}: disconnected ({} frames, {} bytes sent)", s.peer, s.frames, s.bytes);
        false
    }

    /// Writes the status for Settings, the web panel and the console.
    fn publish(&mut self) {
        if let Err(e) = self.status.write(&mut self.disk) {
            println!("remoted: cannot write the status: error {e}");
        }
    }

    /// Which optional features the next client is offered: the clipboard
    /// only while its switch is on (passwords travel through clipboards).
    fn offer(&mut self) {
        self.features = FEATURES;
        if !remote::clipboard(&mut self.disk) {
            self.features &= !feature::CLIPBOARD_TEXT;
        }
    }

    /// Receives into the session's input. `Ok(0)`: the peer closed.
    fn receive(&mut self, s: &mut Session, t: &mut Tls) -> Result<usize, i64> {
        let id = self.keys.identity();
        loop {
            let r = t.process(&id, syscall::random);
            let n = t.read(&mut s.inbuf[s.in_len..]);
            let sent = send_tls(&mut self.net, s.socket, t);
            if r.is_err() {
                return Err(syscall::EIO);
            }
            sent?;
            if n > 0 {
                return Ok(n);
            }
            if t.is_closed() {
                return Ok(0);
            }
            let space = t.input_space();
            if space.is_empty() {
                return Err(EAGAIN);
            }
            match self.net.tcp_recv_now(s.socket, space)? {
                0 => return Ok(0),
                got => t.received(got),
            }
        }
    }

    /// Handles every whole message in the input. False: drop the client
    /// (after what is queued has left).
    fn pump(&mut self, s: &mut Session) -> bool {
        loop {
            if s.skip > 0 {
                let n = s.skip.min(s.in_len);
                s.consume(n);
                s.skip -= n;
                if s.skip > 0 {
                    return true;
                }
            }
            // Answers must fit the control queue: wait while it is busy.
            if s.ctl_len - s.ctl_pos > CTL_SIZE / 2 {
                return true;
            }
            let Some(h) = Header::parse(&s.inbuf[..s.in_len]) else { return true };
            let length = h.length as usize;
            // The cap of the message, or `None` for one to skip.
            let cap = match (h.channel, h.kind) {
                (channel::CONTROL, k) if control::cap(k) > 0 => Some(control::cap(k)),
                (channel::INPUT, input::RELEASE_ALL) => Some(0),
                (channel::INPUT, k) if input::cap(k) > 0 => Some(input::cap(k)),
                (channel::CLIPBOARD, k)
                    if clipboard::cap(k) > 0 && s.features & feature::CLIPBOARD_TEXT != 0 =>
                {
                    Some(clipboard::cap(k))
                }
                (c, screen::ACK) if c >= channel::SCREEN => Some(screen::cap(screen::ACK)),
                _ => None,
            };
            // Before the session starts only the control channel exists.
            let early = s.phase != Phase::Active && h.channel != channel::CONTROL;
            let Some(cap) = cap.filter(|_| !early) else {
                if early || length > control::SKIP_CAP {
                    println!("remoted: {}: unexpected message, closing", s.peer);
                    s.bye(bye::PROTOCOL, "unexpected message");
                    return false;
                }
                s.skip = HEADER + length;
                continue;
            };
            if length > cap {
                println!("remoted: {}: message too long, closing", s.peer);
                s.bye(bye::PROTOCOL, "message too long");
                return false;
            }
            if s.in_len < HEADER + length {
                return true;
            }
            let mut body = [0u8; BODY_SIZE];
            body[..length].copy_from_slice(&s.inbuf[HEADER..HEADER + length]);
            s.consume(HEADER + length);
            let ok = match h.channel {
                channel::CONTROL => self.control(s, h.kind, &body[..length]),
                channel::INPUT => self.input(s, h.kind, &body[..length]),
                channel::CLIPBOARD => self.clip_message(s, h.kind, &body[..length]),
                c => self.ack(s, (c - channel::SCREEN) as usize, &body[..length]),
            };
            match ok {
                Ok(true) => {}
                Ok(false) => return false,
                Err(what) => {
                    println!("remoted: {}: {what}, closing", s.peer);
                    s.bye(bye::PROTOCOL, what);
                    return false;
                }
            }
        }
    }

    /// A clipboard message from the client.
    fn clip_message(
        &mut self,
        s: &mut Session,
        kind: u8,
        body: &[u8],
    ) -> Result<bool, &'static str> {
        let msg = clipboard::parse(kind, body).map_err(|_| "malformed clipboard message")?;
        match msg {
            Some(Clip::Offer { serial, formats }) => {
                // The desktop's clipboard holds content, not a promise:
                // text is fetched as soon as it is offered. An offer
                // without text leaves the desktop's clipboard alone.
                if formats & clipboard::format::TEXT != 0 {
                    s.clip_in.expect(serial);
                    s.clip(&Clip::Request { serial, format: clipboard::format::TEXT });
                } else {
                    s.clip_in.clear();
                }
            }
            Some(Clip::Request { serial, format }) => {
                // Only the latest offer can be asked for, and only once
                // at a time.
                if serial == s.clip_serial && format == clipboard::format::TEXT {
                    let len = self.screens.clipboard_take().unwrap_or(0);
                    s.clip_out = Some((serial, 0, len));
                }
            }
            Some(Clip::Data { serial, format, total, offset, bytes }) => {
                if format != clipboard::format::TEXT {
                    return Ok(true);
                }
                let store = self.screens.clipboard_in();
                let whole = s
                    .clip_in
                    .piece(store, serial, total, offset, bytes)
                    .map_err(|_| "clipboard pieces out of order")?;
                if let Some(len) = whole {
                    let text = &self.screens.clipboard_in()[..len];
                    if core::str::from_utf8(text).is_err() {
                        return Err("clipboard text is not UTF-8");
                    }
                    let sum = adler(text);
                    match self.screens.clipboard_put(len) {
                        // Our own change is not offered back.
                        Ok(seq) => {
                            s.clip_seen = seq;
                            s.clip_theirs = Some(seq);
                            s.clip_out = None;
                            println!(
                                "remoted: {}: clipboard text from the client, {len} bytes",
                                s.peer
                            );
                            if self.accounts.has_test_account() {
                                println!("remoted: test: clipboard from the client {sum:08x}");
                            }
                        }
                        Err(e) => println!("remoted: {}: clipboard not set: error {e}", s.peer),
                    }
                }
            }
            None => {}
        }
        Ok(true)
    }

    /// Offers the desktop's clipboard when it changed (and once when the
    /// session starts, if it holds something), and sends the pieces of
    /// text the client asked for as the queue has room.
    fn clipboard(&mut self, s: &mut Session, now: u64) {
        if s.features & feature::CLIPBOARD_TEXT == 0 {
            return;
        }
        if now.saturating_sub(s.clip_checked) >= CLIP_MS {
            s.clip_checked = now;
            if let Some((len, seq)) = self.screens.clipboard_state()
                && seq != s.clip_seen
            {
                s.clip_seen = seq;
                s.clip_serial = s.clip_serial.wrapping_add(1);
                s.clip_out = None;
                let text = len > 0 && len <= screens::CLIP_MAX as u64;
                let formats = if text { clipboard::format::TEXT } else { 0 };
                s.clip(&Clip::Offer { serial: s.clip_serial, formats });
            }
        }
        while let Some((serial, pos, len)) = s.clip_out {
            if s.ctl_room() < CTL_SIZE / 2 {
                break;
            }
            let end = (pos + clipboard::PIECE).min(len);
            let bytes = &self.screens.clipboard_out()[pos..end];
            let format = clipboard::format::TEXT;
            let total = len as u32;
            if !s.clip(&Clip::Data { serial, format, total, offset: pos as u32, bytes }) {
                break;
            }
            if end == len {
                s.clip_out = None;
                println!("remoted: {}: clipboard text to the client, {len} bytes", s.peer);
                if self.accounts.has_test_account() {
                    let sum = adler(&self.screens.clipboard_out()[..len]);
                    println!("remoted: test: clipboard to the client {sum:08x}");
                }
            } else {
                s.clip_out = Some((serial, end, len));
            }
        }
    }

    /// A control message. `Ok(false)`: the session ends without a fault.
    fn control(&mut self, s: &mut Session, kind: u8, body: &[u8]) -> Result<bool, &'static str> {
        let msg = control::parse(kind, body).map_err(|_| "malformed control message")?;
        let Some(msg) = msg else { return Ok(true) };
        let mut name_buf = [0u8; 48];
        match (s.phase, msg) {
            (_, Control::Ping(token)) => Ok(s.control(&Control::Pong(token))),
            (_, Control::Pong(_)) => Ok(true),
            (_, Control::Bye { reason, text }) => {
                let text = clean(text, &mut name_buf);
                println!("remoted: {}: the client left (reason {reason}) {text}", s.peer);
                if self.accounts.has_test_account() && s.phase == Phase::Active {
                    // For the boot tests, as in `layout`. Parts not yet
                    // sent are in the record but not at the client.
                    // The same holds for tiles the client still shows
                    // from a lossy part.
                    let owed = (0..self.screens.count())
                        .any(|i| s.lossy_new[i].any() || s.lossy_old[i].any() || s.resend[i].any());
                    if s.sending.is_none() && s.pic_pos == s.pic_len && !owed {
                        for i in 0..self.screens.count() {
                            let sum = self.screens.shadow_sum(i);
                            println!("remoted: test: screen {i} ended as {sum:08x}");
                        }
                    } else {
                        println!("remoted: test: a frame was on its way");
                    }
                }
                Ok(false)
            }
            (Phase::Hello, Control::Hello { version, features, name }) => {
                s.features = features & self.features;
                let name = clean(name, &mut name_buf);
                // The lower of the two; true to its name once the
                // protocol has a version after 0.
                #[allow(clippy::unnecessary_min_or_max)]
                let version = version.min(foddi_frd::VERSION);
                println!("remoted: {}: '{name}' connected, protocol {version}", s.peer);
                s.device = Name::new(name);
                s.phase = Phase::SignIn;
                Ok(s.control(&Control::Welcome {
                    version,
                    features: s.features,
                    auth: control::AUTH_PASSWORD,
                    name: SERVER_NAME,
                }))
            }
            (Phase::SignIn, Control::SignIn { user, password }) => {
                s.attempts += 1;
                let answer = self.accounts.sign_in(&mut self.disk, user, password, uptime_ms());
                let (result, wait_seconds) = match answer {
                    SignIn::Ok => {
                        // The name of an account that exists: safe to log.
                        let account = clean(user, &mut name_buf);
                        println!("remoted: {}: '{account}' signed in", s.peer);
                        s.account = Name::new(account);
                        s.phase = Phase::Monitors;
                        s.keyboard = self.screens.machine_layout().unwrap_or(Keyboard::Us);
                        return Ok(s.control(&Control::SignedIn {
                            result: result::WELCOME,
                            wait_seconds: 0,
                            max_screens: MAX_OUTPUTS as u8,
                        }));
                    }
                    // The name is not logged: people type passwords into
                    // the name field by mistake.
                    SignIn::Wrong => {
                        println!("remoted: {}: wrong name or password", s.peer);
                        (result::WRONG, 0)
                    }
                    SignIn::Wait(seconds) => {
                        println!("remoted: {}: sign-in is paused for {seconds} s", s.peer);
                        (result::WAIT, seconds)
                    }
                    SignIn::Off => {
                        println!("remoted: {}: no administrator has a password yet", s.peer);
                        (result::OFF, 0)
                    }
                };
                let more = s.attempts < ATTEMPTS && result != result::OFF;
                let sent = s.control(&Control::SignedIn { result, wait_seconds, max_screens: 0 });
                if !more {
                    s.bye(bye::PROTOCOL, "no more attempts");
                }
                Ok(sent && more)
            }
            (Phase::Monitors, Control::Monitors { list, count }) => {
                self.layout(s, &list[..count])?;
                s.phase = Phase::Active;
                // Only who signed in is shown as connected.
                self.status.client =
                    Some(remote::Client { peer: s.peer.0, device: s.device, account: s.account });
                self.publish();
                Ok(true)
            }
            (Phase::Active, Control::Monitors { list, count }) => {
                // Checked now, used when the frame being sent has left.
                layout::make(&list[..count], MAX_OUTPUTS).map_err(|_| "unusable monitors")?;
                s.pending = Some((list, count));
                Ok(true)
            }
            (Phase::Monitors | Phase::Active, Control::Keyboard(name)) => {
                // A layout FoddiOS does not have leaves the machine's.
                let end = name.iter().position(|&b| b == 0).unwrap_or(4);
                let known = core::str::from_utf8(&name[..end]).ok().and_then(Keyboard::from_code);
                if let Some(k) = known {
                    s.keyboard = k;
                    println!("remoted: {}: keyboard layout {}", s.peer, k.code());
                }
                Ok(true)
            }
            _ => Err("control message out of order"),
        }
    }

    /// Puts the desktop on screens made from the client's monitors and
    /// tells the client.
    fn layout(&mut self, s: &mut Session, monitors: &[Monitor]) -> Result<(), &'static str> {
        let made = layout::make(monitors, MAX_OUTPUTS).map_err(|_| "unusable monitors")?;
        if self.accounts.has_test_account() {
            // For the boot tests: their client compares these with the
            // pictures it built from the parts.
            for i in 0..self.screens.count() {
                println!("remoted: test: screen {i} sent as {:08x}", self.screens.shadow_sum(i));
            }
        }
        if let Err(e) = self.screens.set(&made) {
            println!("remoted: {}: the display server refused the screens: error {e}", s.peer);
            return Err("screens refused");
        }
        s.layout_id = s.layout_id.wrapping_add(1);
        s.layout = Some(made);
        s.sending = None;
        s.job.clear();
        s.moves = [Moves::None; MAX_OUTPUTS];
        for d in s.dirty.iter_mut() {
            d.clear();
        }
        // Frame numbers go on; nothing of the old layout is still owed.
        s.acked = s.sent;
        s.whole = [true; MAX_OUTPUTS];
        // Every tile travels again: what was lossy on the old screens
        // does not matter any more.
        s.forget_lossy();
        // SAFETY: single-threaded; no other reference to the streams
        // exists while this one does.
        for stream in unsafe { (*core::ptr::addr_of_mut!(STREAMS)).iter_mut() } {
            stream.reset();
        }
        s.all_dirty(&self.screens);
        println!(
            "remoted: {}: session on {} screen(s), desktop {}x{}",
            s.peer, made.count, made.width, made.height
        );
        if s.control(&Control::Screens {
            layout_id: s.layout_id,
            list: made.screens,
            count: made.count,
        }) {
            Ok(())
        } else {
            Err("no room for the answer")
        }
    }

    fn input(&mut self, s: &mut Session, kind: u8, body: &[u8]) -> Result<bool, &'static str> {
        let msg = input::parse(kind, body).map_err(|_| "malformed input message")?;
        let Some(layout) = s.layout else { return Ok(true) };
        match msg {
            Some(Input::Key { usage, down, locks }) => {
                s.mods = if locks & input::lock::CAPS != 0 {
                    s.mods | mods::CAPS
                } else {
                    s.mods & !mods::CAPS
                };
                // Modifier keys of the USB keyboard page: left and right
                // Control, Shift, Alt (the right one is AltGr), system key.
                let bit = match usage {
                    0xe0 | 0xe4 => mods::CTRL,
                    0xe1 | 0xe5 => mods::SHIFT,
                    0xe6 => mods::ALTGR,
                    _ => 0,
                };
                if bit != 0 {
                    s.mods = if down { s.mods | bit } else { s.mods & !bit };
                } else if down
                    && (4..0xe0).contains(&usage)
                    && let Some(c) = translate(s.keyboard, usage as u8, s.mods)
                {
                    self.screens.code(c);
                }
            }
            Some(Input::Pointer { screen, buttons, x, y }) => {
                let at = layout.to_desktop(screen, x, y).ok_or("pointer on a screen not there")?;
                s.pointer = at;
                s.buttons = (buttons & 7) as u64;
                self.screens.pointer(at, s.buttons, 0);
            }
            Some(Input::Wheel { dy, .. }) => {
                s.wheel += dy as i32;
                let steps = s.wheel / 120;
                s.wheel -= steps * 120;
                if steps != 0 {
                    self.screens.pointer(s.pointer, s.buttons, steps as i64);
                }
            }
            Some(Input::ReleaseAll) => {
                s.mods &= mods::CAPS;
                if s.buttons != 0 {
                    s.buttons = 0;
                    self.screens.pointer(s.pointer, 0, 0);
                }
            }
            Some(Input::Text(text)) => {
                for c in text.chars() {
                    match c {
                        '\n' => self.screens.code(code::ENTER),
                        '\t' => self.screens.code(code::TAB),
                        // Private-use characters would read as named keys.
                        c if !c.is_control()
                            && !('\u{e000}'..='\u{f8ff}').contains(&c)
                            && (c as u32) < 0xf_0000 =>
                        {
                            self.screens.code(c as u32)
                        }
                        _ => {}
                    }
                }
            }
            None => {}
        }
        Ok(true)
    }

    fn ack(&mut self, s: &mut Session, n: usize, body: &[u8]) -> Result<bool, &'static str> {
        let msg = screen::parse(screen::ACK, body).map_err(|_| "malformed acknowledgement")?;
        let Some(Picture::Ack { frame, .. }) = msg else { return Ok(true) };
        if n >= self.screens.count() {
            // A screen of an earlier layout.
            return Ok(true);
        }
        // Only frames that were sent and not acknowledged yet count.
        if frame.wrapping_sub(s.acked[n]) <= s.sent[n].wrapping_sub(s.acked[n]) {
            s.acked[n] = frame;
        }
        Ok(true)
    }

    /// Collects what changed and queues picture messages while there is
    /// room for them.
    fn pictures(&mut self, s: &mut Session) {
        if self.screens.take_lost() {
            s.all_dirty(&self.screens);
        }
        s.turn_lossy(uptime_ms());
        while let Some(d) = self.screens.next_dirty() {
            let i = d.output() as usize;
            if i >= self.screens.count() {
                continue;
            }
            match d.from() {
                Some(from) => s.moves[i].add(Moved { to: (d.x, d.y, d.w, d.h), from }),
                None => s.dirty[i].mark(d.x as i32, d.y as i32, d.w as i32, d.h as i32),
            }
        }
        loop {
            let Some(mut z) = s.sending else {
                if !self.next_frame(s) {
                    return;
                }
                continue;
            };
            let (sw, sh) = self.screens.size(z.screen);
            let n = z.screen as u8;
            if s.pic_space().len() < PIC_MESSAGE {
                return;
            }
            // A reported move goes first, as one copy part, when at least
            // half of it is right: the tiles that follow repair the rest
            // (what another window covers, the edges), compared with what
            // the client shows after the copy.
            if let Some(m) = z.moved.take() {
                let to = (m.to.0 as i32, m.to.1 as i32, m.to.2 as i32, m.to.3 as i32);
                let from = (m.from.0 as i32, m.from.1 as i32);
                let right = self.screens.moved_right(z.screen, to, from);
                if right * 2 >= to.2 as usize * to.3 as usize {
                    let layout_id = s.layout_id;
                    if let Ok(k) = screen::write_frame(s.pic_space(), n, layout_id, z.frame) {
                        s.pic_len += k;
                    }
                    z.started = true;
                    let mut data = [0u8; 4];
                    data[..2].copy_from_slice(&m.from.0.to_le_bytes());
                    data[2..].copy_from_slice(&m.from.1.to_le_bytes());
                    let space = s.pic_space();
                    if let Ok(head) = screen::write_part_start(space, n, encoding::COPY, m.to, 4) {
                        space[head..head + 4].copy_from_slice(&data);
                        s.pic_len += head + 4;
                        z.parts += 1;
                        self.screens.shadow_move(z.screen, to, from);
                        // The client copied what it shows: if any of it
                        // was lossy, where it went is too.
                        if s.lossy_new[z.screen].any() || s.lossy_old[z.screen].any() {
                            s.lossy_new[z.screen].mark(to.0, to.1, to.2, to.3);
                        }
                    }
                }
                s.sending = Some(z);
            }
            let Some((tx, ty)) = s.job.take() else {
                // Everything of the frame is queued; a frame in which no
                // tile turned out to differ was never begun.
                if z.started {
                    let space = s.pic_space();
                    if let Ok(m) = screen::write_done(space, n, z.frame, z.parts) {
                        s.pic_len += m;
                    }
                    s.sent[z.screen] = z.frame;
                    s.whole[z.screen] = false;
                    s.frames += 1;
                }
                s.sending = None;
                continue;
            };
            let (x, y) = (tx as i32 * TILE as i32, ty as i32 * TILE as i32);
            if x >= sw || y >= sh {
                continue;
            }
            let (w, h) = ((sw - x).min(TILE as i32), (sh - y).min(TILE as i32));
            let full = w as usize * h as usize;
            // SAFETY: single-threaded, and `pictures` is not re-entered:
            // the only references to the scratch buffers.
            let (tile, bytes, packed) = unsafe {
                (
                    &mut *core::ptr::addr_of_mut!(TILE_PIXELS),
                    &mut *core::ptr::addr_of_mut!(TILE_BYTES),
                    &mut *core::ptr::addr_of_mut!(TILE_PACKED),
                )
            };
            // The tile as it is now, taken once: the display server may
            // be drawing it. Only the smallest rectangle around the
            // pixels that differ from what the client shows is sent;
            // tiles the client already shows are skipped.
            let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0, 0);
            for r in 0..h {
                let src = self.screens.row(z.screen, x, y + r, w);
                let row = &mut tile[r as usize * w as usize..][..w as usize];
                for (d, p) in row.iter_mut().zip(src) {
                    *d = p & 0x00ff_ffff;
                }
                let shadow = self.screens.shadow(z.screen, x, y + r, w);
                if shadow.len() != row.len() {
                    continue;
                }
                if let Some(a) = shadow.iter().zip(row.iter()).position(|(s, n)| s != n) {
                    let b = shadow.iter().zip(row.iter()).rposition(|(s, n)| s != n).unwrap_or(a);
                    (x0, x1) = (x0.min(a as i32), x1.max(b as i32 + 1));
                    (y0, y1) = (y0.min(r), r + 1);
                    shadow.copy_from_slice(row);
                }
            }
            // A tile whose turn it is to be sent without loss travels
            // whole, whether it differs from the record or not.
            let resend = s.resending.has(tx, ty);
            if z.whole || resend {
                (x0, y0, x1, y1) = (0, 0, w, h);
            }
            if x0 >= x1 || y0 >= y1 {
                continue;
            }
            let (bw, bh) = ((x1 - x0) as usize, (y1 - y0) as usize);
            if bw * bh < full {
                // Rows move towards the start, so none is overwritten
                // before it is read.
                for r in 0..bh {
                    let at = (y0 as usize + r) * w as usize + x0 as usize;
                    tile.copy_within(at..at + bw, r * bw);
                }
            }
            let rect = ((x + x0) as u16, (y + y0) as u16, bw as u16, bh as u16);
            let count = bw * bh;
            let (tile, bytes) = (&mut tile[..count], &mut bytes[..count * 4]);
            // The smallest form the client reads: one colour, a palette
            // with runs, the screen's DEFLATE stream, or the pixels.
            let mut kind = encoding::RAW;
            let mut size = count * 4;
            if let Some(colour) = tile::plain(tile) {
                packed[..4].copy_from_slice(&colour.to_le_bytes());
                (kind, size) = (encoding::FILL, 4);
            } else {
                if s.features & feature::PALETTE != 0
                    && let Some(n) = tile::pack(tile, &mut packed[..size - 1])
                {
                    (kind, size) = (encoding::PALETTE, n);
                }
                // Lossy only by size, never by looking at what the
                // picture shows: when the client takes lossy parts and no
                // lossless form of this rectangle gets below a quarter of
                // its pixels. The tile then follows without loss once it
                // has stopped changing.
                let lossy = s.features & feature::LOSSY != 0
                    && !resend
                    && kind == encoding::RAW
                    && count >= LOSSY_MIN;
                let limit = if lossy { count * 4 / LOSSY_ABOVE } else { size - 1 };
                let mut fits = false;
                // Worth a try when the palette form is not already tiny.
                if s.features & feature::COMPRESSED != 0 && size > 256 {
                    for (b, p) in bytes.chunks_exact_mut(4).zip(tile.iter()) {
                        b.copy_from_slice(&p.to_le_bytes());
                    }
                    // SAFETY: as above; one stream per screen.
                    let stream = unsafe { &mut (*core::ptr::addr_of_mut!(STREAMS))[z.screen] };
                    // Kept only if smaller than what was found so far;
                    // otherwise the stream is as if this was not tried.
                    // SAFETY: as above.
                    let attempt = unsafe { &mut *core::ptr::addr_of_mut!(TILE_TRY) };
                    if let Some(n) = stream.compress(bytes, &mut attempt[..limit]) {
                        packed[..n].copy_from_slice(&attempt[..n]);
                        (kind, size) = (encoding::COMPRESSED, n);
                        fits = true;
                    }
                    if lossy && !fits {
                        match lossy::encode(tile, bw, bh, lossy::SCALE, &mut packed[..limit]) {
                            Some(n) => (kind, size) = (encoding::LOSSY, n),
                            // Not smaller either: without loss after all.
                            None => {
                                if let Some(n) = stream.compress(bytes, &mut attempt[..size - 1]) {
                                    packed[..n].copy_from_slice(&attempt[..n]);
                                    (kind, size) = (encoding::COMPRESSED, n);
                                }
                            }
                        }
                    }
                }
            }
            if kind == encoding::LOSSY {
                s.lossy_new[z.screen].set(tx, ty, true);
                s.lossy_old[z.screen].set(tx, ty, false);
                s.lossy_parts += 1;
            } else if resend {
                s.resent += 1;
            } else if bw * bh == full {
                // The whole tile without loss: nothing of it is owed.
                s.lossy_new[z.screen].set(tx, ty, false);
                s.lossy_old[z.screen].set(tx, ty, false);
            }
            if !z.started {
                let layout_id = s.layout_id;
                if let Ok(m) = screen::write_frame(s.pic_space(), n, layout_id, z.frame) {
                    s.pic_len += m;
                }
                z.started = true;
            }
            let space = s.pic_space();
            let Ok(head) = screen::write_part_start(space, n, kind, rect, size) else {
                continue;
            };
            let out = &mut space[head..head + size];
            if kind == encoding::RAW {
                for (d, p) in out.chunks_exact_mut(4).zip(tile.iter()) {
                    d.copy_from_slice(&p.to_le_bytes());
                }
            } else {
                out.copy_from_slice(&packed[..size]);
            }
            s.pic_len += head + size;
            z.parts += 1;
            s.sending = Some(z);
        }
    }

    /// Starts the next frame, or a new layout that was waiting for the
    /// queue to be empty. False: nothing to start now.
    fn next_frame(&mut self, s: &mut Session) -> bool {
        if let Some((list, count)) = s.pending {
            if s.pic_pos < s.pic_len {
                return false;
            }
            s.pending = None;
            if self.layout(s, &list[..count]).is_err() {
                // The old screens are gone and the new ones were refused:
                // the session cannot go on. The main loop sees the phase.
                s.bye(bye::PROTOCOL, "screens refused");
                s.phase = Phase::Hello;
                return false;
            }
        }
        let count = self.screens.count();
        for k in 0..count {
            let i = (s.turn + k) % count;
            let waiting = s.sent[i].wrapping_sub(s.acked[i]);
            if !s.dirty[i].any() || waiting >= screen::MAX_UNACKED {
                continue;
            }
            let frame = s.sent[i].wrapping_add(1);
            s.job = s.dirty[i];
            s.dirty[i].clear();
            s.resending = s.resend[i];
            s.resend[i].clear();
            let moved =
                s.moves[i].take().filter(|_| !s.whole[i] && s.features & feature::COPY != 0);
            s.sending = Some(Sending {
                screen: i,
                frame,
                parts: 0,
                started: false,
                whole: s.whole[i],
                moved,
            });
            s.turn = (i + 1) % count;
            return true;
        }
        false
    }
}

/// Reads the switch file: `None` if remote desktop is off, otherwise the
/// test account's password (empty outside the boot tests).
fn switched_on(disk: &mut Mount) -> Option<([u8; 64], usize)> {
    let f = disk.open(SWITCH_FILE).ok()?;
    let mut text = [0u8; 96];
    let n = disk.read(&f, 0, &mut text).unwrap_or(0);
    disk.close(f);
    let mut password = [0u8; 64];
    let mut len = 0;
    if let Some(p) = text[..n].trim_ascii().strip_prefix(TEST_PREFIX)
        && (16..=64).contains(&p.len())
    {
        password[..p.len()].copy_from_slice(p);
        len = p.len();
    }
    Some((password, len))
}

/// Why [`serve`] came back.
enum Stopped {
    /// The switch was turned off.
    SwitchedOff,
    /// Something failed that will not get better by trying again.
    Failed,
}

/// Listens and serves sessions until remote desktop is switched off.
fn serve(server: &mut Server, s: &mut Session, t: &mut Tls) -> Stopped {
    // Without a network address there is nothing to listen on yet.
    let mut waiting = false;
    let address = loop {
        match server.net.config() {
            Ok(Some(c)) => break c.address,
            Ok(None) => {}
            Err(e) => {
                println!("remoted: cannot ask netd for the address: error {e}");
                return Stopped::Failed;
            }
        }
        if !waiting {
            waiting = true;
            println!("remoted: no network address yet, waiting");
            server.status = Status { state: State::NoNetwork, ..Status::default() };
            server.publish();
        }
        sleep_ms(SWITCH_MS);
        if !remote::enabled(&mut server.disk) {
            return Stopped::SwitchedOff;
        }
    };
    let port = foddi_frd::PORT;
    let listener = match server.net.tcp_listen(port) {
        Ok(l) => l,
        Err(e) => {
            println!("remoted: cannot listen on port {port}: error {e}");
            return Stopped::Failed;
        }
    };
    // The firewall lets the local network in while the server is on.
    let rule = Rule::new(Proto::Tcp, port, Scope::Local, "Remote desktop");
    if let Err(e) = server.net.firewall_allow(&rule) {
        println!("remoted: cannot open the firewall: error {e}");
    }
    let hex = server.keys.fingerprint();
    println!("remoted: fingerprint {}", core::str::from_utf8(&hex).unwrap_or(""));
    let note = if server.accounts.has_test_account() { " (with the test account)" } else { "" };
    println!("remoted: ready at {address}:{port}{note}");
    server.status = Status {
        state: State::Listening,
        address: address.0,
        port,
        fingerprint: hex,
        client: None,
    };
    server.publish();
    server.offer();
    if server.features & feature::CLIPBOARD_TEXT == 0 {
        println!("remoted: the clipboard is not shared");
    }

    let mut used = false;
    let mut looked = uptime_ms();
    loop {
        let mut want_write = 0u64;
        if used && (s.pending_out() || !t.output().is_empty()) {
            want_write |= 1 << s.socket;
        }
        let timeout = if used && s.phase == Phase::Active { FRAME_MS } else { SWITCH_MS };
        let (readable, writable) = match server.net.wait(want_write, timeout) {
            Ok(r) => r,
            Err(e) => {
                println!("remoted: wait failed: error {e}");
                sleep_ms(1000);
                continue;
            }
        };
        let now = uptime_ms();
        if now.saturating_sub(looked) >= SWITCH_MS {
            looked = now;
            let on = remote::enabled(&mut server.disk);
            // Asked in Settings (inside the remote session) or in the web panel.
            let leave = remote::take_disconnect(&mut server.disk);
            if used && (!on || leave) {
                if on {
                    println!("remoted: {}: disconnected by an administrator", s.peer);
                    s.bye(bye::USER, "ended by an administrator");
                } else {
                    s.bye(bye::SWITCHED_OFF, "remote desktop was switched off");
                }
                let _ = server.flush(s, t);
                used = server.end(s, t);
            }
            if !on {
                server.net.tcp_close(listener);
                if let Err(e) = server.net.firewall_remove(Proto::Tcp, port) {
                    println!("remoted: cannot close the firewall: error {e}");
                }
                println!("remoted: switched off, not listening any more");
                return Stopped::SwitchedOff;
            }
        }
        if readable & 1 << listener != 0 {
            while let Ok((socket, peer, _)) = server.net.tcp_accept(listener, false) {
                // A client that vanished must not turn the next one away:
                // before refusing, the socket of the session is asked
                // whether the other end is still there.
                if used && s.in_len < IN_SIZE {
                    match server.receive(s, t) {
                        Ok(0) => used = server.end(s, t),
                        Ok(n) => {
                            s.in_len += n;
                            s.last_in = uptime_ms();
                        }
                        Err(EAGAIN) => {}
                        Err(_) => used = server.end(s, t),
                    }
                }
                let waiting = s.phase != Phase::Active && s.phase != Phase::Monitors;
                if used && waiting && uptime_ms().saturating_sub(s.started) > GIVE_WAY_MS {
                    println!("remoted: {}: not signed in, gives way to {peer}", s.peer);
                    used = server.end(s, t);
                }
                if used {
                    // One session at a time; the sign-in work answers
                    // "in use" properly.
                    println!("remoted: {peer}: busy, refused");
                    server.net.tcp_close(socket);
                    continue;
                }
                s.reset();
                t.reset();
                server.offer();
                s.socket = socket;
                s.peer = peer;
                s.started = uptime_ms();
                s.probed = s.started;
                s.last_in = s.started;
                s.last_out = s.started;
                used = true;
            }
        }
        if !used {
            continue;
        }
        let bit = 1u64 << s.socket;
        let mut alive = true;
        if writable & bit != 0 || s.pending_out() {
            alive = server.flush(s, t);
        }
        // A connection that was reset is not always reported as readable:
        // once a second the socket is asked anyway, so a client that
        // vanished does not keep the one session.
        let probe = now.saturating_sub(s.probed) >= 1000;
        if probe {
            s.probed = now;
        }
        if alive && (readable & bit != 0 || t.has_input() || probe) && s.in_len < IN_SIZE {
            match server.receive(s, t) {
                Ok(0) => alive = false,
                Ok(n) => {
                    s.in_len += n;
                    s.last_in = now;
                }
                Err(EAGAIN) => {}
                Err(_) => alive = false,
            }
        }
        if alive {
            alive = server.pump(s);
            if alive && s.phase == Phase::Active {
                server.pictures(s);
                server.clipboard(s, now);
                // A layout change that failed ends the session.
                alive = s.phase == Phase::Active;
                if alive && now.saturating_sub(s.last_out) > PING_MS {
                    s.control(&Control::Ping(now));
                    s.last_out = now;
                }
            }
            // Whatever was queued, also a goodbye, goes out now.
            let flushed = server.flush(s, t);
            alive = alive && flushed;
        }
        if alive && s.phase == Phase::Hello && now.saturating_sub(s.started) > HELLO_MS {
            println!("remoted: {}: no HELLO in time, closing", s.peer);
            alive = false;
        }
        if alive && s.phase != Phase::Active && now.saturating_sub(s.started) > SIGN_IN_MS {
            println!("remoted: {}: not signed in in time, closing", s.peer);
            alive = false;
        }
        if alive && s.phase == Phase::Active && now.saturating_sub(s.last_in) > SILENT_MS {
            println!("remoted: {}: silent for too long, closing", s.peer);
            s.bye(bye::IDLE, "silent");
            let _ = server.flush(s, t);
            alive = false;
        }
        if !alive {
            used = server.end(s, t);
        }
    }
}

fn main() -> i32 {
    let Ok(mut disk) = Mount::connect(VFS, "disk", FS_BUF) else {
        println!("remoted: no disk, remote desktop is off");
        return 0;
    };
    // Nothing of an earlier run counts: neither a request to disconnect
    // nor, after a power cut, a status that says someone is connected.
    let _ = remote::take_disconnect(&mut disk);
    if Status::read(&mut disk).is_some_and(|s| s.state != State::Off) {
        let _ = Status::default().write(&mut disk);
    }
    // While it is off (as on a fresh disk) the server talks to nobody but
    // the disk: no connection to the network service, no key, no port.
    let mut said = false;
    let (password, password_len) = loop {
        if let Some(p) = switched_on(&mut disk) {
            break p;
        }
        if !said {
            said = true;
            println!("remoted: remote desktop is off");
        }
        sleep_ms(2 * SWITCH_MS);
    };
    let net = match Net::connect(NETD, NET_BUF) {
        Ok(n) => n,
        Err(e) => {
            println!("remoted: cannot reach netd: error {e}");
            return 1;
        }
    };
    let Some(keys) = Keys::load_or_make(&mut disk) else {
        println!("remoted: cannot make a certificate");
        return 1;
    };
    let accounts = Accounts::new(&password[..password_len]);
    let mut server = Server {
        net,
        screens: Screens::new(DISPLAY),
        disk,
        keys,
        accounts,
        features: FEATURES,
        status: Status::default(),
    };
    // SAFETY: single-threaded; the only references to the session state.
    let s = unsafe { &mut *core::ptr::addr_of_mut!(SESSION) };
    // SAFETY: as above.
    let t = unsafe { &mut *core::ptr::addr_of_mut!(TLS) };
    loop {
        if let Stopped::Failed = serve(&mut server, s, t) {
            return 1;
        }
        server.status = Status::default();
        server.publish();
        // Off: wait for the switch, as at the start.
        let (password, len) = loop {
            sleep_ms(2 * SWITCH_MS);
            if let Some(p) = switched_on(&mut server.disk) {
                break p;
            }
        };
        server.accounts = Accounts::new(&password[..len]);
    }
}
