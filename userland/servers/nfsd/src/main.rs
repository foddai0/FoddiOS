//! `nfsd`: an NFS version 3 server (RFC 1813) over TCP, so Linux and
//! macOS computers can mount the disk (`mount -t nfs <address>:/Disk`).
//!
//! It serves the portmapper (port 111, so clients find the other
//! programs), MOUNT 3 and NFS 3 (both on port 2049). NFS 3 has no
//! passwords: it trusts the client's network address. NFS is therefore
//! off until it is turned on in the web panel, which writes the networks
//! allowed in `FoddiOS/nfs` (`allow=192.168.1.0/24`); other addresses
//! are disconnected at once. The system folder `FoddiOS` is not
//! exported.
//!
//! One thread serves up to `MAX_CONNS` connections through `NET_WAIT`.
//! Capabilities: 0 = netd (client), 1 = vfs.

#![no_std]
#![no_main]

mod fs;
mod handles;
mod nfs;
mod xdr;

use handles::Handles;
use libfoddi::fs::{FileInfo, Mount};
use libfoddi::ipc::Handle;
use libfoddi::net::{Ipv4, Net};
use libfoddi::println;
use libfoddi::syscall::{EAGAIN, random, sleep_ms, uptime_ms};
use xdr::{Reader, Writer};

libfoddi::entry!(main);

const NETD: Handle = 0;
const VFS: Handle = 1;
const NET_BUF: u64 = 0x1000_0000;
const FS_BUF: u64 = 0x2000_0000;
const CONFIG: &str = "FoddiOS/nfs";
/// How old the list of volumes and shares may be when a request is served.
const REFRESH_MS: u64 = 5000;

const MAX_CONNS: usize = 4;
/// Largest READ or WRITE.
pub const MAX_IO: usize = 65536;
const IN_SIZE: usize = MAX_IO + 4096;
const OUT_SIZE: usize = MAX_IO + 4096;
const IDLE_MS: u64 = 30 * 60 * 1000;
/// Most networks allowed in the configuration.
const MAX_ALLOW: usize = 8;

struct Conn {
    used: bool,
    socket: u64,
    inbuf: [u8; IN_SIZE],
    in_len: usize,
    out: [u8; OUT_SIZE],
    out_pos: usize,
    out_len: usize,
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
            last: 0,
        }
    }
}

static mut CONNS: [Conn; MAX_CONNS] = [const { Conn::new() }; MAX_CONNS];
static mut HANDLES: Handles = Handles::new();
static mut REPLY: [u8; OUT_SIZE] = [0; OUT_SIZE];

pub struct Server {
    pub net: Net,
    /// The Disk export and the volumes of other disks.
    pub fs: fs::Fs,
    pub handles: &'static mut Handles,
    /// Files kept open between READs and WRITEs: (path hash, file).
    pub open: [Option<(u64, FileInfo)>; 4],
    pub next_open: usize,
    /// When the volumes and shares were last read (uptime, ms).
    pub refreshed: u64,
    /// When they were last all closed (milliseconds since the start).
    pub opened: u64,
    /// WRITE and COMMIT verifier: changes when the server restarts.
    pub verifier: [u8; 8],
}

/// Networks allowed to use NFS, read from `FoddiOS/nfs` at each
/// connection so that turning NFS on or off takes effect at once.
fn allowed(disk: Option<&mut Mount>, peer: Ipv4) -> bool {
    let Some(disk) = disk else { return false };
    let Ok(f) = disk.open(CONFIG) else { return false };
    let mut buf = [0u8; 512];
    let n = disk.read(&f, 0, &mut buf).unwrap_or(0);
    disk.close(f);
    let text = core::str::from_utf8(&buf[..n]).unwrap_or("");
    text.lines()
        .filter_map(|l| l.trim().strip_prefix("allow="))
        .take(MAX_ALLOW)
        .filter_map(parse_net)
        .any(|(net, bits)| {
            let mask = if bits == 0 { 0 } else { u32::MAX << (32 - bits) };
            peer.0 & mask == net & mask
        })
}

/// `a.b.c.d/n`.
fn parse_net(s: &str) -> Option<(u32, u32)> {
    let (addr, bits) = s.split_once('/').unwrap_or((s, "32"));
    let bits: u32 = bits.parse().ok().filter(|b| *b <= 32)?;
    let mut v = 0u32;
    let mut parts = 0;
    for p in addr.split('.') {
        v = v << 8 | p.parse::<u8>().ok()? as u32;
        parts += 1;
    }
    (parts == 4).then_some((v, bits))
}

impl Server {
    /// Brings the exported volumes in line with vfs. Files kept open
    /// are forgotten when volumes change, as their ids may now name
    /// another volume's files.
    pub fn refresh(&mut self) {
        self.refreshed = uptime_ms();
        let handles = &mut *self.handles;
        if self.fs.refresh(VFS, |volume| handles.forget(volume)) {
            self.open = [None; 4];
        }
    }

    /// Handles one RPC call record; returns the reply's length in `out`.
    fn call(&mut self, record: &[u8], out: &mut [u8]) -> Option<usize> {
        let mut r = Reader::new(record);
        let xid = r.u32()?;
        if r.u32()? != 0 {
            return None; // not a CALL
        }
        let rpcvers = r.u32()?;
        let (prog, vers, proc_) = (r.u32()?, r.u32()?, r.u32()?);
        let cred_flavor = r.u32()?;
        r.opaque(400)?;
        r.u32()?;
        r.opaque(400)?;
        let mut w = Writer::new(out);
        w.u32(xid);
        w.u32(1); // REPLY
        if rpcvers != 2 {
            w.u32(1); // MSG_DENIED
            w.u32(0); // RPC_MISMATCH
            w.u32(2);
            w.u32(2);
            return Some(w.len);
        }
        if cred_flavor > 1 {
            w.u32(1); // MSG_DENIED
            w.u32(1); // AUTH_ERROR
            w.u32(5); // AUTH_TOOWEAK
            return Some(w.len);
        }
        w.u32(0); // MSG_ACCEPTED
        w.u32(0); // verifier: AUTH_NONE
        w.u32(0);
        let stat_at = w.len;
        w.u32(nfs::SUCCESS);
        let stat = match prog {
            nfs::PORTMAP => self.portmap(vers, proc_, &mut r, &mut w),
            nfs::MOUNT => self.mount(vers, proc_, &mut r, &mut w),
            nfs::NFS => {
                // A share that was removed stops answering soon, also to
                // clients that already hold its handles.
                if uptime_ms() - self.refreshed >= REFRESH_MS {
                    self.refresh();
                }
                self.nfs(vers, proc_, &mut r, &mut w)
            }
            _ => nfs::PROG_UNAVAIL,
        };
        if stat != nfs::SUCCESS {
            w.len = stat_at;
            w.ok = true;
            w.u32(stat);
            if stat == nfs::PROG_MISMATCH {
                let v = if prog == nfs::PORTMAP { 2 } else { 3 };
                w.u32(v);
                w.u32(v);
            }
        }
        w.ok.then_some(w.len)
    }

    /// Processes complete records while the output is free.
    fn pump(&mut self, c: &mut Conn) {
        while c.used && c.out_pos >= c.out_len && c.in_len >= 4 {
            let mark = u32::from_be_bytes([c.inbuf[0], c.inbuf[1], c.inbuf[2], c.inbuf[3]]);
            let len = (mark & 0x7fff_ffff) as usize;
            // Records in several fragments are not used by NFS clients
            // for calls this small.
            if mark & 0x8000_0000 == 0 || len > IN_SIZE - 4 {
                println!("nfsd: unsupported record, disconnecting");
                c.used = false;
                return;
            }
            if c.in_len < 4 + len {
                return;
            }
            // SAFETY: single-threaded; one reply is built at a time.
            let reply = unsafe { &mut *core::ptr::addr_of_mut!(REPLY) };
            let n = self.call(&c.inbuf[4..4 + len], &mut reply[..]);
            c.inbuf.copy_within(4 + len..c.in_len, 0);
            c.in_len -= 4 + len;
            match n {
                Some(n) if n + 4 <= OUT_SIZE => {
                    c.out[..4].copy_from_slice(&(0x8000_0000 | n as u32).to_be_bytes());
                    c.out[4..4 + n].copy_from_slice(&reply[..n]);
                    c.out_pos = 0;
                    c.out_len = 4 + n;
                }
                _ => {
                    c.used = false;
                    return;
                }
            }
        }
    }
}

fn main() -> i32 {
    let mut net = match Net::connect(NETD, NET_BUF) {
        Ok(n) => n,
        Err(e) => {
            println!("nfsd: cannot reach netd: error {e}");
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
        println!("nfsd: no network address, not starting");
        return 0;
    };
    let mut disk = Mount::connect(VFS, "disk", FS_BUF).ok();
    // Off until the user turns on sharing (ADR-0051).
    if !disk.as_mut().is_some_and(libfoddi::sharing::enabled) {
        println!("nfsd: off (sharing is off in Settings > System)");
        return 0;
    }
    let (Ok(pm), Ok(nfs_l)) = (net.tcp_listen(111), net.tcp_listen(nfs::NFS_PORT as u16)) else {
        println!("nfsd: cannot listen on ports 111 and 2049");
        return 1;
    };
    let mut seed = [0u8; 12];
    random(&mut seed);
    // SAFETY: single-threaded; the only reference to the table.
    let handles = unsafe { &mut *core::ptr::addr_of_mut!(HANDLES) };
    handles.init(u32::from_le_bytes([seed[0], seed[1], seed[2], seed[3]]));
    let mut verifier = [0u8; 8];
    verifier.copy_from_slice(&seed[4..]);
    println!("nfsd: ready, export {address}:{}", nfs::EXPORT);
    let fs = fs::Fs::new(disk, FS_BUF + libfoddi::volumes::WINDOW);
    let mut server = Server {
        net,
        fs,
        handles,
        open: [None; 4],
        next_open: 0,
        opened: 0,
        refreshed: 0,
        verifier,
    };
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
        for listener in [pm, nfs_l] {
            if readable & 1 << listener == 0 {
                continue;
            }
            while let Ok((socket, ip, _)) = server.net.tcp_accept(listener, false) {
                let free = conns.iter_mut().find(|c| !c.used);
                match free {
                    Some(c) if allowed(server.fs.disk.as_mut(), ip) => {
                        c.used = true;
                        c.socket = socket;
                        c.in_len = 0;
                        c.out_pos = 0;
                        c.out_len = 0;
                        c.last = uptime_ms();
                    }
                    Some(_) => {
                        println!("nfsd: connection from {ip} refused (NFS not allowed for it)");
                        server.net.tcp_close(socket);
                    }
                    None => server.net.tcp_close(socket),
                }
            }
        }
        let now = uptime_ms();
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
                server.net.tcp_close(c.socket);
            }
        }
    }
}
