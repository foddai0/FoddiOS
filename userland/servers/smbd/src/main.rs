//! `smbd`: an SMB 2 file server ([MS-SMB2], dialects 2.0.2 and 2.1),
//! so Windows, macOS and Linux computers can open the disk as a network
//! share (`\\<address>\Disk`).
//!
//! Users sign in with NTLMv2 with the user name and password they have in
//! the web administration panel (`FoddiOS/accounts`, which also holds
//! the NT hashes). Administrators may open every share; other users only
//! the shared folders they were given, read only or read and write.
//! Every response of a signed-in session is signed (HMAC-SHA256), and
//! signed requests are checked. The system folder `FoddiOS` is not shared.
//!
//! One thread serves up to `MAX_CONNS` connections through `NET_WAIT`;
//! each request is answered before the next one of that connection is
//! read. Capabilities: 0 = netd (client), 1 = vfs.

#![no_std]
#![no_main]

mod files;
mod pipe;
mod session;
mod shares;

use foddi_accounts::Access;
use foddi_smb::le;
use libfoddi::fs::Mount;
use libfoddi::ipc::Handle;
use libfoddi::net::Net;
use libfoddi::println;
use libfoddi::syscall::{EAGAIN, sleep_ms, uptime_ms};

libfoddi::entry!(main);

const NETD: Handle = 0;
const VFS: Handle = 1;
const NET_BUF: u64 = 0x1000_0000;
const FS_BUF: u64 = 0x2000_0000;
const PORT: u16 = 445;

pub const MAX_CONNS: usize = 4;
/// Largest read or write (no multi-credit requests).
pub const MAX_IO: usize = 65536;
const IN_SIZE: usize = MAX_IO + 4096;
const OUT_SIZE: usize = MAX_IO + 8192;
const HEADER: usize = 64;
/// Size of the transform header in front of encrypted messages.
const TRANSFORM: usize = 52;
const IDLE_MS: u64 = 15 * 60 * 1000;
/// How often the volume shares are brought in line with vfs.
const REFRESH_MS: u64 = 2000;

// Commands.
pub const NEGOTIATE: u16 = 0;
pub const SESSION_SETUP: u16 = 1;
pub const LOGOFF: u16 = 2;
pub const TREE_CONNECT: u16 = 3;
pub const TREE_DISCONNECT: u16 = 4;
pub const CREATE: u16 = 5;
pub const CLOSE: u16 = 6;
pub const FLUSH: u16 = 7;
pub const READ: u16 = 8;
pub const WRITE: u16 = 9;
pub const LOCK: u16 = 10;
pub const IOCTL: u16 = 11;
pub const CANCEL: u16 = 12;
pub const ECHO: u16 = 13;
pub const QUERY_DIRECTORY: u16 = 14;
pub const CHANGE_NOTIFY: u16 = 15;
pub const QUERY_INFO: u16 = 16;
pub const SET_INFO: u16 = 17;

// Header flags.
const FLAG_RESPONSE: u32 = 0x1;
const FLAG_RELATED: u32 = 0x4;
const FLAG_SIGNED: u32 = 0x8;

// NT status codes ([MS-ERREF]).
pub mod status {
    pub const SUCCESS: u32 = 0;
    pub const BUFFER_OVERFLOW: u32 = 0x8000_0005;
    pub const NO_MORE_FILES: u32 = 0x8000_0006;
    pub const UNSUCCESSFUL: u32 = 0xC000_0001;
    pub const NOT_IMPLEMENTED: u32 = 0xC000_0002;
    pub const INVALID_INFO_CLASS: u32 = 0xC000_0003;
    pub const INFO_LENGTH_MISMATCH: u32 = 0xC000_0004;
    pub const INVALID_HANDLE: u32 = 0xC000_0008;
    pub const INVALID_DEVICE_REQUEST: u32 = 0xC000_0010;
    pub const FILE_CLOSED: u32 = 0xC000_0128;
    pub const INVALID_PARAMETER: u32 = 0xC000_000D;
    pub const NO_SUCH_FILE: u32 = 0xC000_000F;
    pub const END_OF_FILE: u32 = 0xC000_0011;
    pub const MORE_PROCESSING_REQUIRED: u32 = 0xC000_0016;
    pub const ACCESS_DENIED: u32 = 0xC000_0022;
    pub const OBJECT_NAME_INVALID: u32 = 0xC000_0033;
    pub const OBJECT_NAME_NOT_FOUND: u32 = 0xC000_0034;
    pub const OBJECT_NAME_COLLISION: u32 = 0xC000_0035;
    pub const OBJECT_PATH_NOT_FOUND: u32 = 0xC000_003A;
    pub const LOGON_FAILURE: u32 = 0xC000_006D;
    pub const DISK_FULL: u32 = 0xC000_007F;
    pub const MEDIA_WRITE_PROTECTED: u32 = 0xC000_00A2;
    pub const FILE_IS_A_DIRECTORY: u32 = 0xC000_00BA;
    pub const NOT_SUPPORTED: u32 = 0xC000_00BB;
    pub const NETWORK_NAME_DELETED: u32 = 0xC000_00C9;
    pub const BAD_NETWORK_NAME: u32 = 0xC000_00CC;
    pub const DIRECTORY_NOT_EMPTY: u32 = 0xC000_0101;
    pub const NOT_A_DIRECTORY: u32 = 0xC000_0103;
    pub const FS_DRIVER_REQUIRED: u32 = 0xC000_019C;
    pub const USER_SESSION_DELETED: u32 = 0xC000_0203;
    pub const INSUFFICIENT_RESOURCES: u32 = 0xC000_009A;
    pub const PIPE_EMPTY: u32 = 0xC000_00D9;
}

/// A file or directory opened by a client.
#[derive(Clone, Copy)]
pub struct Open {
    pub id: u64,
    pub tree: u32,
    /// The share (`shares::IPC` for a pipe).
    pub share: u8,
    pub file: libfoddi::fs::FileInfo,
    pub path: [u8; 512],
    pub path_len: usize,
    pub delete_on_close: bool,
    /// Directory enumeration: next virtual index (0 ".", 1 "..", then the
    /// file system's entries from 2) and the search pattern.
    pub cursor: u64,
    pub pattern: [u8; 256],
    pub pattern_len: usize,
    pub listed: bool,
    /// A named pipe on IPC$ (`srvsvc`), not a file.
    pub pipe: bool,
}

impl Open {
    pub fn path(&self) -> &str {
        core::str::from_utf8(&self.path[..self.path_len]).unwrap_or("")
    }
}

pub const MAX_OPENS: usize = 24;
pub const MAX_TREES: usize = 4;

/// A share a client connected to.
#[derive(Clone, Copy)]
pub struct Tree {
    pub id: u32,
    /// The share's index, or `shares::IPC`.
    pub share: u8,
    /// Which folder the share was then.
    pub at: Option<shares::At>,
    pub writable: bool,
}

pub struct Conn {
    pub used: bool,
    pub socket: u64,
    inbuf: [u8; IN_SIZE],
    in_len: usize,
    pub out: [u8; OUT_SIZE],
    out_pos: usize,
    out_len: usize,
    pub dialect: u16,
    /// SMB 3.1.1: the integrity hash over the NEGOTIATE messages.
    pub preauth: [u8; 64],
    /// The client can encrypt (SMB 3): AES-128-CCM, or AES-128-GCM when
    /// `gcm` is set (SMB 3.1.1 only).
    pub cipher: bool,
    pub gcm: bool,
    pub session: session::Session,
    pub trees: [Option<Tree>; MAX_TREES],
    pub opens: [Option<Open>; MAX_OPENS],
    pub next_id: u64,
    /// The answer waiting to be read from a named pipe.
    pub pipe_out: [u8; 2048],
    pub pipe_len: usize,
    last: u64,
}

impl Conn {
    const fn new() -> Conn {
        Conn {
            used: false,
            socket: 0,
            inbuf: [0; IN_SIZE],
            in_len: 0,
            out: [0; OUT_SIZE],
            out_pos: 0,
            out_len: 0,
            dialect: 0,
            preauth: [0; 64],
            cipher: false,
            gcm: false,
            session: session::Session::new(),
            trees: [None; MAX_TREES],
            opens: [None; MAX_OPENS],
            next_id: 1,
            pipe_out: [0; 2048],
            pipe_len: 0,
            last: 0,
        }
    }

    /// Brings the trees in line with the accounts as they are now: a tree
    /// ends, with its files, when its share is another folder, is gone, or
    /// is not for this user any more, and becomes read only when the
    /// user may only read.
    fn check_trees(&mut self, shares: &mut shares::Shares) {
        for t in self.trees.iter_mut() {
            let Some(tree) = t.as_mut().filter(|t| t.share != shares::IPC) else { continue };
            let access = shares.access(&self.session.who, tree.share);
            if tree.at.is_some() && tree.at == shares.at(tree.share) && access != Access::None {
                tree.writable = access == Access::Write;
                continue;
            }
            let (id, at) = (tree.id, tree.at);
            *t = None;
            for o in self.opens.iter_mut().filter(|o| o.is_some_and(|o| o.tree == id)) {
                if let (Some(open), Some(at)) = (o.take(), at) {
                    shares.close(at, open.file);
                }
            }
        }
    }

    fn reset(&mut self, socket: u64) {
        self.used = true;
        self.socket = socket;
        self.in_len = 0;
        self.out_pos = 0;
        self.out_len = 0;
        self.dialect = 0;
        self.preauth = [0; 64];
        self.cipher = false;
        self.gcm = false;
        self.session = session::Session::new();
        self.trees = [None; MAX_TREES];
        self.opens = [None; MAX_OPENS];
        self.next_id = 1;
        self.pipe_len = 0;
        self.last = uptime_ms();
    }
}

static mut CONNS: [Conn; MAX_CONNS] = [const { Conn::new() }; MAX_CONNS];

pub struct Server {
    pub net: Net,
    pub shares: shares::Shares,
    pub guid: [u8; 16],
}

/// The parts of a request's header a handler needs.
#[derive(Clone, Copy)]
pub struct Header {
    pub command: u16,
    pub flags: u32,
    pub message_id: u64,
    pub tree_id: u32,
    pub session_id: u64,
    credits: u16,
}

/// A response being written: the body goes at `out[start + 64..]`.
pub struct Reply<'a> {
    pub buf: &'a mut [u8],
    /// Bytes of body written.
    pub len: usize,
    pub status: u32,
    /// Session id to put in the header (set by SESSION_SETUP).
    pub session_id: Option<u64>,
    pub tree_id: Option<u32>,
    /// No response at all (CANCEL).
    pub none: bool,
}

impl Reply<'_> {
    pub fn body(&mut self) -> &mut [u8] {
        self.buf
    }

    /// An error response (StructureSize 9, no data).
    pub fn error(&mut self, status: u32) {
        self.status = status;
        self.buf[..9].fill(0);
        le::put16(self.buf, 0, 9);
        self.len = 9;
    }

    /// A response with only its StructureSize (ECHO, FLUSH...).
    pub fn empty(&mut self, size: u16) {
        self.buf[..size as usize].fill(0);
        le::put16(self.buf, 0, size);
        self.len = size as usize;
    }
}

/// Converts a file system error into an NT status.
pub fn fs_status(e: i64) -> u32 {
    use libfoddi::syscall::*;
    match e {
        ENOENT => status::OBJECT_NAME_NOT_FOUND,
        EEXIST => status::OBJECT_NAME_COLLISION,
        ENOTEMPTY => status::DIRECTORY_NOT_EMPTY,
        ENOSPC => status::DISK_FULL,
        ENOTDIR => status::OBJECT_PATH_NOT_FOUND,
        EISDIR => status::FILE_IS_A_DIRECTORY,
        EROFS => status::MEDIA_WRITE_PROTECTED,
        EACCES => status::ACCESS_DENIED,
        EINVAL | ENAMETOOLONG => status::OBJECT_NAME_INVALID,
        ENOMEM => status::INSUFFICIENT_RESOURCES,
        ENODEV => status::NETWORK_NAME_DELETED,
        _ => status::UNSUCCESSFUL,
    }
}

impl Server {
    /// Handles one message (a frame may hold several, compounded).
    fn command(
        &mut self,
        c: &mut Conn,
        h: &Header,
        msg: &[u8],
        r: &mut Reply,
        last_file: &mut Option<u64>,
    ) {
        if h.command != NEGOTIATE && h.command != SESSION_SETUP && h.command != ECHO {
            if !c.session.ready() || h.session_id != c.session.id {
                return r.error(status::USER_SESSION_DELETED);
            }
            c.check_trees(&mut self.shares);
            let needs_tree = !matches!(h.command, LOGOFF | TREE_CONNECT | CANCEL);
            if needs_tree && !c.trees.iter().flatten().any(|t| t.id == h.tree_id) {
                return r.error(status::NETWORK_NAME_DELETED);
            }
        }
        let body = &msg[HEADER..];
        match h.command {
            NEGOTIATE => session::negotiate(self, c, msg, body, r),
            SESSION_SETUP => session::setup(self, c, h, msg, body, r),
            LOGOFF => {
                let who = c.session.who;
                for o in c.opens.iter_mut() {
                    if let Some(open) = o.take()
                        && let Some(mut disk) = self.shares.mount(open.share, &who)
                    {
                        disk.close(open.file);
                    }
                }
                c.trees = [None; MAX_TREES];
                c.session.logoff();
                r.empty(4);
            }
            TREE_CONNECT => session::tree_connect(self, c, body, r),
            TREE_DISCONNECT => {
                let who = c.session.who;
                for o in c.opens.iter_mut() {
                    if o.is_some_and(|o| o.tree == h.tree_id)
                        && let Some(open) = o.take()
                        && let Some(mut disk) = self.shares.mount(open.share, &who)
                    {
                        disk.close(open.file);
                    }
                }
                for t in c.trees.iter_mut() {
                    if t.is_some_and(|t| t.id == h.tree_id) {
                        *t = None;
                    }
                }
                r.empty(4);
            }
            ECHO | FLUSH | LOCK => r.empty(4),
            CANCEL => r.none = true,
            CHANGE_NOTIFY => r.error(status::NOT_SUPPORTED),
            IOCTL if body.len() >= 8 && le::u32(body, 4) == files::FSCTL_PIPE_TRANSCEIVE => {
                files::transceive(&self.shares, c, h, body, r, *last_file)
            }
            IOCTL => session::ioctl(self, c, r, body),
            CREATE => files::create(self, c, h, msg, body, r, last_file),
            CLOSE | READ | WRITE | QUERY_DIRECTORY | QUERY_INFO | SET_INFO => {
                files::with_file(self, c, h, body, r, *last_file)
            }
            _ => r.error(status::NOT_SUPPORTED),
        }
    }

    /// Answers the SMB1 NEGOTIATE that older clients start with: if they
    /// offer SMB 2, the answer is an SMB2 NEGOTIATE response with the
    /// wildcard dialect 0x02FF, and they go on with SMB2.
    fn smb1_negotiate(&mut self, c: &mut Conn, frame: &[u8]) -> bool {
        let offers_smb2 = frame.windows(10).any(|w| w == b"SMB 2.???\0" || w == b"SMB 2.002\0");
        if !offers_smb2 {
            return false;
        }
        let start = 4;
        c.out[start..start + HEADER].fill(0);
        let h = &mut c.out[start..start + HEADER];
        h[..4].copy_from_slice(b"\xfeSMB");
        le::put16(h, 4, 64);
        le::put16(h, 14, 1);
        le::put32(h, 16, FLAG_RESPONSE);
        let mut r = Reply {
            buf: &mut c.out[start + HEADER..],
            len: 0,
            status: 0,
            session_id: None,
            tree_id: None,
            none: false,
        };
        session::negotiate_response(self, 0x02ff, &mut r);
        let total = HEADER + r.len;
        c.out_pos = 0;
        c.out_len = start + total;
        c.out[..4].copy_from_slice(&(total as u32).to_be_bytes());
        true
    }

    /// Handles one NetBIOS frame (`frame` excludes the 4-byte length).
    fn frame(&mut self, c: &mut Conn, frame: &[u8], encrypted: bool) {
        if frame.starts_with(b"\xffSMB") {
            if !self.smb1_negotiate(c, frame) {
                c.used = false;
            }
            return;
        }
        let mut off = 0;
        let mut out = 4;
        let mut prev_start: Option<usize> = None;
        let mut last_file = None;
        let mut last_status = status::SUCCESS;
        let (mut last_session, mut last_tree) = (0u64, 0u32);
        loop {
            let rest = &frame[off..];
            if rest.len() < HEADER || &rest[..4] != b"\xfeSMB" {
                c.used = false;
                return;
            }
            let next = le::u32(rest, 20) as usize;
            let len = if next == 0 { rest.len() } else { next.min(rest.len()) };
            let msg = &rest[..len];
            let mut h = Header {
                command: le::u16(msg, 12),
                flags: le::u32(msg, 16),
                message_id: le::u64(msg, 24),
                tree_id: le::u32(msg, 36),
                session_id: le::u64(msg, 40),
                credits: le::u16(msg, 14),
            };
            let related = h.flags & FLAG_RELATED != 0 && prev_start.is_some();
            if related {
                h.session_id = last_session;
                h.tree_id = last_tree;
            }
            // Responses in a compound start on 8-byte boundaries.
            let start = 4 + ((out - 4 + 7) & !7);
            if let Some(p) = prev_start {
                c.out[out..start].fill(0);
                le::put32(&mut c.out, p + 20, (start - p) as u32);
                self.sign(c, p, start);
            }
            if start + HEADER + 512 > OUT_SIZE - TRANSFORM {
                break;
            }
            // Signing is required: once signed in, every request but
            // NEGOTIATE, SESSION_SETUP and CANCEL must carry a valid
            // signature. Encrypted requests are authenticated by their
            // encryption instead, and a session that encrypts takes no
            // others. An ECHO outside any session, which asks only whether
            // the server is there, has nothing to sign it with.
            let signed_ok = if encrypted || h.command == ECHO && h.session_id == 0 {
                true
            } else if c.session.ready() && c.session.encrypts() {
                matches!(h.command, NEGOTIATE | SESSION_SETUP)
            } else if h.flags & FLAG_SIGNED != 0 {
                !c.session.ready() || c.session.verify(msg)
            } else {
                !c.session.ready() || matches!(h.command, NEGOTIATE | SESSION_SETUP | CANCEL)
            };
            let mut r = Reply {
                buf: reply_buf(),
                len: 0,
                status: 0,
                session_id: None,
                tree_id: None,
                none: false,
            };
            if !signed_ok {
                println!("smbd: unsigned, badly signed or unencrypted request refused");
                r.error(status::ACCESS_DENIED);
            } else if related && last_status != status::SUCCESS {
                // A failed open fails the related requests after it.
                r.error(last_status);
            } else {
                self.command(c, &h, msg, &mut r, &mut last_file);
            }
            if start + HEADER + r.len > OUT_SIZE - TRANSFORM {
                r.error(status::INSUFFICIENT_RESOURCES);
            }
            let (len, st, none) = (r.len, r.status, r.none);
            c.out[start + HEADER..start + HEADER + len].copy_from_slice(&r.buf[..len]);
            let session_id = r.session_id.unwrap_or(h.session_id);
            let tree_id = r.tree_id.unwrap_or(h.tree_id);
            if !none {
                let hd = &mut c.out[start..start + HEADER];
                hd.fill(0);
                hd[..4].copy_from_slice(b"\xfeSMB");
                le::put16(hd, 4, 64);
                le::put32(hd, 8, st);
                le::put16(hd, 12, h.command);
                le::put16(hd, 14, h.credits.clamp(1, 64));
                let mut flags = FLAG_RESPONSE | (h.flags & FLAG_RELATED);
                if !encrypted && c.session.signs(h.flags & FLAG_SIGNED != 0) {
                    flags |= FLAG_SIGNED;
                }
                le::put32(hd, 16, flags);
                le::put64(hd, 24, h.message_id);
                le::put32(hd, 36, tree_id);
                le::put64(hd, 40, session_id);
                prev_start = Some(start);
                out = start + HEADER + len;
                // SMB 3.1.1 hashes the negotiation and the unfinished
                // session setup, so that tampering changes the keys.
                if c.dialect == 0x0311 {
                    if h.command == NEGOTIATE && st == status::SUCCESS {
                        let after_request = session::chain(&[0; 64], msg);
                        c.preauth = session::chain(&after_request, &c.out[start..out]);
                    } else if h.command == SESSION_SETUP && st == status::MORE_PROCESSING_REQUIRED {
                        let (session, response) = (&mut c.session, &c.out[start..out]);
                        session.hash(response);
                    }
                }
            }
            last_status = st;
            last_session = session_id;
            last_tree = tree_id;
            if next == 0 || off + next >= frame.len() {
                break;
            }
            off += next;
        }
        if let Some(p) = prev_start {
            self.sign(c, p, out);
        }
        if out > 4 && encrypted {
            // The whole answer goes inside one transform header.
            c.out.copy_within(4..out, 4 + TRANSFORM);
            let (head, data) = c.out[4..out + TRANSFORM].split_at_mut(TRANSFORM);
            c.session.seal(head, data);
            out += TRANSFORM;
        }
        if out > 4 {
            c.out[..4].copy_from_slice(&((out - 4) as u32).to_be_bytes());
            c.out_pos = 0;
            c.out_len = out;
        }
    }

    /// Signs the response at `out[start..end]` if its header asks for it.
    fn sign(&self, c: &mut Conn, start: usize, end: usize) {
        if le::u32(&c.out, start + 16) & FLAG_SIGNED != 0 {
            c.session.sign(&mut c.out[start..end]);
        }
    }

    /// Processes complete frames in the input while the output is free.
    fn pump(&mut self, c: &mut Conn) {
        while c.used && c.out_pos >= c.out_len && c.in_len >= 4 {
            let len = (le::u32(&c.inbuf, 0).swap_bytes() & 0x00ff_ffff) as usize;
            if c.inbuf[0] != 0 || len > IN_SIZE - 4 {
                c.used = false;
                return;
            }
            if c.in_len < 4 + len {
                return;
            }
            // The frame is copied out so handlers can borrow the
            // connection freely.
            let frame = frame_copy(&c.inbuf[4..4 + len]);
            c.inbuf.copy_within(4 + len..c.in_len, 0);
            c.in_len -= 4 + len;
            if frame.starts_with(b"\xfdSMB") {
                // An encrypted request: a transform header, then the
                // messages. Anything that does not decrypt ends the
                // connection.
                if frame.len() < TRANSFORM + HEADER {
                    c.used = false;
                    return;
                }
                let (head, data) = frame.split_at_mut(TRANSFORM);
                let ok = c.session.ready()
                    && le::u64(head, 44) == c.session.id
                    && le::u32(head, 36) as usize == data.len()
                    && le::u16(head, 42) == 1
                    && c.session.open(head, data);
                if !ok {
                    println!("smbd: request that does not decrypt, disconnecting");
                    c.used = false;
                    return;
                }
                self.frame(c, data, true);
            } else {
                self.frame(c, frame, false);
            }
        }
    }
}

static mut REPLY: [u8; OUT_SIZE] = [0; OUT_SIZE];

/// The buffer a response body is built in before it is copied after its
/// header.
fn reply_buf() -> &'static mut [u8] {
    // SAFETY: single-threaded; one response is built at a time and the
    // reference is dropped before the next call.
    unsafe { &mut *core::ptr::addr_of_mut!(REPLY) }
}

static mut FRAME: [u8; IN_SIZE] = [0; IN_SIZE];

/// Copies a request frame to a buffer of its own.
fn frame_copy(src: &[u8]) -> &'static mut [u8] {
    // SAFETY: single-threaded; each frame is handled completely before
    // the next one is copied here.
    let buf = unsafe { &mut *core::ptr::addr_of_mut!(FRAME) };
    buf[..src.len()].copy_from_slice(src);
    &mut buf[..src.len()]
}

fn main() -> i32 {
    let mut net = match Net::connect(NETD, NET_BUF) {
        Ok(n) => n,
        Err(e) => {
            println!("smbd: cannot reach netd: error {e}");
            return 1;
        }
    };
    let mut address = None;
    for _ in 0..600 {
        match net.config() {
            Ok(Some(c)) => {
                address = Some(c.address);
                break;
            }
            Ok(None) => sleep_ms(100),
            Err(_) => return 0,
        }
    }
    let Some(address) = address else {
        println!("smbd: no network address, not starting");
        return 0;
    };
    let mut disk = Mount::connect(VFS, "disk", FS_BUF).ok();
    // Off until the user turns on sharing (ADR-0051).
    if !disk.as_mut().is_some_and(libfoddi::sharing::enabled) {
        println!("smbd: off (sharing is off in Settings > System)");
        return 0;
    }
    let listener = match net.tcp_listen(PORT) {
        Ok(l) => l,
        Err(e) => {
            println!("smbd: cannot listen on port {PORT}: error {e}");
            return 1;
        }
    };
    let mut guid = [0u8; 16];
    libfoddi::syscall::random(&mut guid);
    println!("smbd: ready, share \\\\{address}\\Disk");
    let mut server =
        Server { net, shares: shares::Shares::new(disk, FS_BUF + libfoddi::volumes::WINDOW), guid };
    let mut refreshed = 0;
    // SAFETY: single-threaded; the only reference to the connections.
    let conns = unsafe { &mut *core::ptr::addr_of_mut!(CONNS) };
    loop {
        let mut want_write = 0u64;
        for c in conns.iter().filter(|c| c.used && c.out_pos < c.out_len) {
            want_write |= 1 << c.socket;
        }
        let Ok((readable, writable)) = server.net.wait(want_write, 1000) else {
            sleep_ms(1000);
            continue;
        };
        if readable & 1 << listener != 0 {
            while let Some(c) = conns.iter_mut().find(|c| !c.used) {
                match server.net.tcp_accept(listener, false) {
                    Ok((socket, ip, _)) => {
                        println!("smbd: connection from {ip}");
                        c.reset(socket);
                    }
                    Err(_) => break,
                }
            }
        }
        let now = uptime_ms();
        if now.saturating_sub(refreshed) >= REFRESH_MS {
            refreshed = now;
            server.shares.refresh(VFS);
        }
        for c in conns.iter_mut().filter(|c| c.used) {
            let bit = 1u64 << c.socket;
            if writable & bit != 0 && c.out_pos < c.out_len {
                match server.net.tcp_send_some(c.socket, &c.out[c.out_pos..c.out_len]) {
                    Ok(n) => c.out_pos += n,
                    Err(_) => c.used = false,
                }
            }
            if c.used && readable & bit != 0 && c.in_len < IN_SIZE {
                match server.net.tcp_recv_now(c.socket, &mut c.inbuf[c.in_len..]) {
                    Ok(0) => c.used = false,
                    Ok(n) => {
                        c.in_len += n;
                        c.last = now;
                    }
                    Err(EAGAIN) => {}
                    Err(_) => c.used = false,
                }
            }
            if c.used {
                server.pump(c);
                // Start sending at once.
                if c.out_pos < c.out_len {
                    match server.net.tcp_send_some(c.socket, &c.out[c.out_pos..c.out_len]) {
                        Ok(n) => c.out_pos += n,
                        Err(_) => c.used = false,
                    }
                }
            }
            if c.used && now.saturating_sub(c.last) > IDLE_MS {
                c.used = false;
            }
            if !c.used {
                c.check_trees(&mut server.shares);
                let who = c.session.who;
                for o in c.opens.iter_mut() {
                    if let Some(open) = o.take()
                        && let Some(mut disk) = server.shares.mount(open.share, &who)
                    {
                        disk.close(open.file);
                    }
                }
                server.net.tcp_close(c.socket);
                println!("smbd: connection closed");
            }
        }
    }
}
