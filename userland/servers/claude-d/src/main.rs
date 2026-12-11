//! `claude-d`: the only program that holds the Claude API key and talks to
//! the Claude API (ADR-0011). Programs ask it questions through the
//! protocol in `libfoddi::claude`; they never see the key.
//!
//! The key is saved in `/disk/FoddiOS/claude-key`. When
//! `/disk/claude-test-server` exists, it talks instead to the
//! stand-in API of `tools/nethelper.py` ("foddios.test", port 8445, DNS on
//! the QEMU host), trusting the test root of `tools/tls-test`: that is how
//! the boot tests run without a real key.
//!
//! Capabilities: 0 = own endpoint (receive), 1 = netd, 2 = vfs.
//!
//! One answer streams at a time; `NEXT` blocks the server while it waits
//! for the network.

#![no_std]
#![no_main]

use foddi_claude::{Answer, Event, Stop, Turn, build_request, check_key};
use foddi_tls::tls::{Buffers, Client, Config, Transport};
use foddi_tls::{Error, x509};
use libfoddi::claude::*;
use libfoddi::fs::{BUF_SIZE, Mount};
use libfoddi::ipc::{self, Handle, Message, NO_CAP};
use libfoddi::net::{Ipv4, Net};
use libfoddi::println;
use libfoddi::syscall::{self, EACCES, EAGAIN, EINVAL, EIO, ENOENT};

libfoddi::entry!(main);

const ENDPOINT: Handle = 0;
const NETD: Handle = 1;
const VFS: Handle = 2;

const NET_BUF: u64 = 0x1000_0000;
const DISK_BUF: u64 = 0x2000_0000;
const CLIENTS_BASE: u64 = 0x4000_0000;
/// Address space for one client buffer.
const WINDOW: u64 = 0x10_0000;
/// Buffers mapped over the server's life: an app attaches anew each time
/// it starts, with the same badge, and the server has no way to unmap.
const MAX_WINDOWS: u64 = 256;
const MAX_CLIENTS: usize = 8;

/// The shared buffer of each client badge. Unlike `fs::Clients`, a badge
/// may attach again (the Claude app is restarted with the same badge);
/// the new buffer replaces the old one.
struct Clients {
    slots: [(u64, u64, usize); MAX_CLIENTS],
    windows: u64,
}

impl Clients {
    fn attach(&mut self, badge: u64, mem: Handle) -> Result<(), i64> {
        let slot = match self.slots.iter().position(|s| s.0 == badge) {
            Some(i) => i,
            None => self.slots.iter().position(|s| s.0 == 0).ok_or(EINVAL)?,
        };
        if self.windows == MAX_WINDOWS {
            return Err(EINVAL);
        }
        let addr = CLIENTS_BASE + self.windows * WINDOW;
        let size = ipc::mem_map(mem, addr)?;
        self.windows += 1;
        self.slots[slot] = (badge, addr, (size as usize).min(BUF_SIZE));
        Ok(())
    }

    fn buffer(&self, badge: u64) -> Option<&'static mut [u8]> {
        let &(_, addr, len) = self.slots.iter().find(|s| s.0 == badge && badge != 0)?;
        // SAFETY: `attach` mapped at least `len` bytes at `addr`; the
        // server is single-threaded and uses one buffer at a time.
        Some(unsafe { core::slice::from_raw_parts_mut(addr as *mut u8, len) })
    }
}

const KEY_DIR: &str = "FoddiOS";
const KEY_PATH: &str = "FoddiOS/claude-key";
const TEST_MARK: &str = "claude-test-server";

const SYSTEM: &str = "You are Claude, built into FoddiOS, an operating system written from scratch. \
Answer in the language the user writes in. Be clear and concise; use plain text, since the chat \
window does not render Markdown. Search the web when the question needs recent information.";

static TEST_ROOT: &[u8] = include_bytes!("../../../../tools/tls-test/root.der");

/// Where the API is.
struct Endpoint {
    host: &'static str,
    port: u16,
    /// DNS server to ask (the one from DHCP when `None`).
    dns: Option<(Ipv4, u16)>,
    roots: &'static [u8],
}

const REAL: Endpoint =
    Endpoint { host: "api.anthropic.com", port: 443, dns: None, roots: x509::ROOTS };
const TEST: Endpoint = Endpoint {
    host: "foddios.test",
    port: 8445,
    dns: Some((Ipv4::new(10, 0, 2, 2), 5353)),
    roots: TEST_ROOT,
};

static mut NET: Option<Net> = None;
static mut TLS: Buffers = Buffers::new();
static mut BODY: [u8; 96 * 1024] = [0; 96 * 1024];

/// The connection to netd, made at the first request that needs the
/// network (netd answers only once a network card is there, and the
/// server must answer status requests without one).
fn net() -> Result<&'static mut Net, i64> {
    // SAFETY: one thread; NET is only touched here, and each caller uses
    // the reference only for the duration of one call.
    let slot = unsafe { &mut *core::ptr::addr_of_mut!(NET) };
    if slot.is_none() {
        *slot = Some(
            Net::connect(NETD, NET_BUF)
                .inspect_err(|e| println!("claude-d: cannot reach netd: error {e}"))?,
        );
    }
    Ok(slot.as_mut().unwrap())
}

/// A TCP connection through netd.
struct Tcp {
    socket: u64,
}

impl Transport for Tcp {
    fn send(&mut self, data: &[u8]) -> Result<(), i64> {
        net()?.tcp_send(self.socket, data)
    }

    fn recv(&mut self, buf: &mut [u8]) -> Result<usize, i64> {
        net()?.tcp_recv(self.socket, buf)
    }
}

impl Drop for Tcp {
    fn drop(&mut self) {
        if let Ok(n) = net() {
            n.tcp_close(self.socket);
        }
    }
}

fn random(out: &mut [u8]) {
    syscall::random(out);
}

/// Opens a TLS connection to the API.
fn connect(ep: &Endpoint) -> Result<Client<'static, Tcp>, i64> {
    let ip = net()?.resolve(ep.host, ep.dns)?;
    let socket = net()?.tcp_connect(ip, ep.port)?;
    let cfg = Config {
        host: ep.host,
        now: (syscall::time_now_ms() / 1000) as i64,
        random,
        roots: ep.roots,
        alpn: Some(b"http/1.1"),
    };
    // SAFETY: one thread, and at most one connection (holding this borrow)
    // exists at a time: the previous one is dropped before a new one opens.
    let bufs = unsafe { &mut *core::ptr::addr_of_mut!(TLS) };
    Client::connect(Tcp { socket }, bufs, &cfg).map_err(|e| {
        println!("claude-d: cannot connect to {}: {e}", ep.host);
        EIO
    })
}

/// An answer being streamed.
struct Session {
    tls: Client<'static, Tcp>,
    answer: &'static mut Answer,
}

static mut ANSWER: Answer = Answer::new();

fn tls_error(e: Error) -> i64 {
    match e {
        Error::Io(code) => code,
        _ => EIO,
    }
}

fn main() -> i32 {
    let mut disk = match Mount::connect(VFS, "disk", DISK_BUF) {
        Ok(m) => m,
        Err(e) => {
            println!("claude-d: cannot reach the disk: error {e}");
            return 1;
        }
    };
    let ep = if disk.open(TEST_MARK).map(|f| disk.close(f)).is_ok() { &TEST } else { &REAL };
    let mut key = [0u8; 512];
    let mut key_len = match disk.open(KEY_PATH) {
        Ok(f) => {
            let n = disk.read(&f, 0, &mut key).unwrap_or(0);
            disk.close(f);
            n
        }
        Err(_) => 0,
    };
    println!(
        "claude-d: ready, API at {}:{}, {}",
        ep.host,
        ep.port,
        if key_len > 0 { "key saved" } else { "no key yet" }
    );

    let mut clients = Clients { slots: [(0, 0, 0); MAX_CLIENTS], windows: 0 };
    let mut session: Option<Session> = None;
    let mut owner = 0u64;
    let mut msg = Message::new(0);
    let Ok((mut token, mut badge)) = ipc::recv_badged(ENDPOINT, &mut msg) else { return 1 };
    loop {
        let mut reply = Message::new(0);
        let result: Result<(), i64> = (|| {
            if msg.label == CLAUDE_ATTACH {
                if msg.cap == NO_CAP {
                    return Err(EINVAL);
                }
                return clients.attach(badge, msg.cap as Handle);
            }
            let buf = clients.buffer(badge).ok_or(EINVAL)?;
            match msg.label {
                CLAUDE_STATUS => {
                    reply.data[0] = (key_len > 0) as u64;
                    Ok(())
                }
                CLAUDE_SET_KEY => {
                    let len = msg.data[0] as usize;
                    let k = buf.get(..len).ok_or(EINVAL)?;
                    let text = core::str::from_utf8(k).map_err(|_| EINVAL)?;
                    if text.is_empty()
                        || len > key.len()
                        || !text.bytes().all(|b| b.is_ascii_graphic())
                    {
                        return Err(EINVAL);
                    }
                    session = None;
                    let mut tls = connect(ep)?;
                    let status = check_key(&mut tls, ep.host, text).map_err(tls_error)?;
                    drop(tls);
                    println!("claude-d: key check answered {status}");
                    if status != 200 {
                        return Err(if status == 401 || status == 403 { EACCES } else { EIO });
                    }
                    match disk.create(KEY_DIR, true) {
                        Ok(f) => disk.close(f),
                        Err(libfoddi::syscall::EEXIST) => {}
                        Err(e) => return Err(e),
                    }
                    disk.save(KEY_PATH, k)?;
                    key[..len].copy_from_slice(k);
                    key_len = len;
                    println!("claude-d: key saved");
                    Ok(())
                }
                CLAUDE_FORGET => {
                    session = None;
                    wipe(&mut key);
                    key_len = 0;
                    match disk.remove(KEY_PATH) {
                        Ok(()) | Err(ENOENT) => {}
                        Err(e) => return Err(e),
                    }
                    println!("claude-d: key removed");
                    Ok(())
                }
                CLAUDE_ASK => {
                    if key_len == 0 {
                        return Err(ENOENT);
                    }
                    session = None;
                    let len = msg.data[0] as usize;
                    let data = buf.get(..len).ok_or(EINVAL)?;
                    let mut turns = [Turn { from_user: true, text: "" }; 64];
                    let mut count = 0;
                    let mut at = 0;
                    while at < data.len() {
                        if count == turns.len() || at + 5 > data.len() {
                            return Err(EINVAL);
                        }
                        let n = u32::from_le_bytes([
                            data[at + 1],
                            data[at + 2],
                            data[at + 3],
                            data[at + 4],
                        ]) as usize;
                        let text = data.get(at + 5..at + 5 + n).ok_or(EINVAL)?;
                        turns[count] = Turn {
                            from_user: data[at] == 0,
                            text: core::str::from_utf8(text).map_err(|_| EINVAL)?,
                        };
                        count += 1;
                        at += 5 + n;
                    }
                    // Keep the most recent turns that fit, starting with
                    // one from the user.
                    // SAFETY: one thread; BODY is only used here, while
                    // building the request.
                    let body = unsafe { &mut *core::ptr::addr_of_mut!(BODY) };
                    let mut first = 0;
                    let body_len = loop {
                        while first < count && !turns[first].from_user {
                            first += 1;
                        }
                        if first == count {
                            return Err(EINVAL);
                        }
                        if let Some(n) = build_request(
                            &turns[first..count],
                            SYSTEM,
                            msg.data[1] & 1 != 0,
                            "",
                            &[],
                            body,
                        ) {
                            break n;
                        }
                        first += 1;
                    };
                    let key_text = core::str::from_utf8(&key[..key_len]).map_err(|_| EINVAL)?;
                    let mut tls = connect(ep)?;
                    let mut err = [0u8; 512];
                    // SAFETY: one thread; the previous session (the only
                    // other user of ANSWER) was dropped above.
                    let answer = unsafe { &mut *core::ptr::addr_of_mut!(ANSWER) };
                    let started = answer
                        .start(&mut tls, ep.host, key_text, &body[..body_len], &mut err)
                        .map_err(tls_error)?;
                    match started {
                        Ok(()) => {
                            session = Some(Session { tls, answer });
                            owner = badge;
                            let web = if msg.data[1] & 1 != 0 { ", web search on" } else { "" };
                            println!("claude-d: asking ({} turns{web})", count - first);
                            Ok(())
                        }
                        Err((status, n)) => {
                            let text = core::str::from_utf8(&err[..n]).unwrap_or("");
                            println!("claude-d: the API answered {status}: {text}");
                            Err(if status == 401 { EACCES } else { EIO })
                        }
                    }
                }
                CLAUDE_NEXT => {
                    if owner != badge {
                        return Err(EAGAIN);
                    }
                    let Some(s) = session.as_mut() else {
                        reply.data[0] = PIECE_DONE;
                        reply.data[1] = STOP_OTHER;
                        return Ok(());
                    };
                    let event = s.answer.next(&mut s.tls);
                    match event {
                        Ok(Some(Event::Text)) => {
                            let t = s.answer.text().as_bytes();
                            let n = t.len().min(buf.len());
                            buf[..n].copy_from_slice(&t[..n]);
                            reply.data[0] = PIECE_TEXT;
                            reply.data[1] = n as u64;
                        }
                        Ok(Some(Event::Searching)) => reply.data[0] = PIECE_SEARCHING,
                        Ok(Some(Event::Failed)) => {
                            let t = s.answer.text().as_bytes();
                            let n = t.len().min(buf.len());
                            buf[..n].copy_from_slice(&t[..n]);
                            reply.data[0] = PIECE_ERROR;
                            reply.data[1] = n as u64;
                            session = None;
                        }
                        Ok(Some(Event::Stop(stop))) => {
                            reply.data[0] = PIECE_DONE;
                            reply.data[1] = match stop {
                                Stop::EndTurn | Stop::Paused => STOP_END,
                                Stop::MaxTokens => STOP_MAX_TOKENS,
                                Stop::Refusal => STOP_REFUSAL,
                                Stop::ToolUse | Stop::Other => STOP_OTHER,
                            };
                            println!("claude-d: answer finished ({})", reply.data[1]);
                            session = None;
                        }
                        Ok(_) => {
                            reply.data[0] = PIECE_DONE;
                            reply.data[1] = STOP_OTHER;
                            session = None;
                        }
                        Err(e) => {
                            println!("claude-d: answer broken off: {e}");
                            session = None;
                            return Err(tls_error(e));
                        }
                    }
                    Ok(())
                }
                _ => Err(EINVAL),
            }
        })();
        if let Err(e) = result {
            reply.label = e as u64;
        }
        let _ = ipc::reply(token, &reply);
        match ipc::recv_badged(ENDPOINT, &mut msg) {
            Ok((t, b)) => {
                token = t;
                badge = b;
            }
            Err(_) => return 1,
        }
    }
}

/// Clears a buffer that held the key.
fn wipe(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        // SAFETY: `b` is a valid, exclusive reference into the buffer.
        unsafe { core::ptr::write_volatile(b, 0) };
    }
}
