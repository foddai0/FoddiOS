//! WS2_32, part 1, from Microsoft's public Windows Sockets documentation:
//! `WSAStartup`/`WSACleanup`, TCP and UDP sockets over netd (`socket`,
//! `bind`, `connect`, `listen`, `accept`, `send`, `recv`, `sendto`,
//! `recvfrom`, `shutdown`, `closesocket`, `select`, `ioctlsocket`,
//! `setsockopt`/`getsockopt`, `getsockname`/`getpeername`), name lookups
//! (`getaddrinfo`, `GetAddrInfoW`, `gethostbyname`, `getnameinfo`,
//! `gethostname`) and the address helpers (`inet_addr`, `inet_ntoa`,
//! `inet_pton`, `inet_ntop`, `htons` and friends).
//!
//! A socket is a winrun object, not a file handle. TCP sockets become
//! netd sockets when they connect or listen; UDP sockets get theirs at
//! once. netd never blocks on reads, so blocking calls wait with
//! `NET_WAIT` outside the winrun lock and then read without waiting.
//! TCP data is read into the socket's own buffer first, which gives
//! `MSG_PEEK` and `FIONREAD` their answers.
#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::exports;
use crate::memory::HEAP;
use crate::process::{self, set_last_error};
use crate::threads::call_out;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use libfoddi::ipc::{self, Message};
use libfoddi::net::{self, IpAddr, Ipv4, Ipv6, Net};
use libfoddi::syscall::{self, EAGAIN};

/// The ordinals of the Windows Sockets 1.1 specification's functions
/// (its appendix lists them), which WS2_32 keeps.
pub fn by_ordinal(n: u16) -> Option<&'static [u8]> {
    Some(match n {
        1 => b"accept",
        2 => b"bind",
        3 => b"closesocket",
        4 => b"connect",
        5 => b"getpeername",
        6 => b"getsockname",
        7 => b"getsockopt",
        8 => b"htonl",
        9 => b"htons",
        10 => b"ioctlsocket",
        11 => b"inet_addr",
        12 => b"inet_ntoa",
        13 => b"listen",
        14 => b"ntohl",
        15 => b"ntohs",
        16 => b"recv",
        17 => b"recvfrom",
        18 => b"select",
        19 => b"send",
        20 => b"sendto",
        21 => b"setsockopt",
        22 => b"shutdown",
        23 => b"socket",
        51 => b"gethostbyaddr",
        52 => b"gethostbyname",
        57 => b"gethostname",
        111 => b"WSAGetLastError",
        112 => b"WSASetLastError",
        115 => b"WSAStartup",
        116 => b"WSACleanup",
        151 => b"__WSAFDIsSet",
        _ => return None,
    })
}

exports! {
    WSACleanup, WSAGetLastError, WSASetLastError, WSAStartup, __WSAFDIsSet, accept, bind,
    closesocket, connect, freeaddrinfo, FreeAddrInfoW, getaddrinfo, GetAddrInfoW,
    gethostbyname, gethostname, getnameinfo, getpeername, getsockname, getsockopt, htonl,
    htons, inet_addr, inet_ntoa, inet_ntop, inet_pton, InetNtopW, InetPtonW, ioctlsocket,
    listen, ntohl, ntohs, recv, recvfrom, select, send, sendto, setsockopt, shutdown, socket,
    WSACloseEvent, WSACreateEvent, WSAEnumNetworkEvents, WSAEventSelect, WSAGetOverlappedResult,
    WSAPoll, WSARecv, WSARecvFrom, WSAResetEvent, WSASend, WSASendTo, WSASetEvent, WSASocketA,
    WSASocketW, WSAWaitForMultipleEvents, FreeAddrInfoExW, GetAddrInfoExW, GetAddrInfoExCancel,
    WSADuplicateSocketW, WSAEnumNameSpaceProvidersW, WSAEnumProtocolsW, WSCEnumProtocols,
    WSCGetProviderPath, WSAIoctl, WSALookupServiceBeginW, WSALookupServiceNextW,
    WSALookupServiceEnd, WSASetServiceW,
}

type SOCKET = u64;
const INVALID_SOCKET: SOCKET = !0;
const SOCKET_ERROR: i32 = -1;

const AF_UNSPEC: i32 = 0;
const AF_INET: i32 = 2;
const AF_INET6: i32 = 23;
const SOCK_STREAM: i32 = 1;
const SOCK_DGRAM: i32 = 2;
const IPPROTO_TCP: i32 = 6;
const IPPROTO_UDP: i32 = 17;

const SOL_SOCKET: i32 = 0xffff;
const SO_REUSEADDR: i32 = 4;
const SO_KEEPALIVE: i32 = 8;
const SO_BROADCAST: i32 = 0x20;
const SO_LINGER: i32 = 0x80;
const SO_SNDBUF: i32 = 0x1001;
const SO_RCVBUF: i32 = 0x1002;
const SO_SNDTIMEO: i32 = 0x1005;
const SO_RCVTIMEO: i32 = 0x1006;
const SO_ERROR: i32 = 0x1007;
const SO_TYPE: i32 = 0x1008;
const TCP_NODELAY: i32 = 1;
const IPPROTO_IPV6: i32 = 41;
const IPV6_V6ONLY: i32 = 27;

const FIONBIO: i32 = 0x8004_667e_u32 as i32;
const FIONREAD: i32 = 0x4004_667f;
const MSG_PEEK: i32 = 2;
const SD_RECEIVE: i32 = 0;
const SD_SEND: i32 = 1;
const SD_BOTH: i32 = 2;

const AI_PASSIVE: i32 = 1;
const AI_CANONNAME: i32 = 2;
const AI_NUMERICHOST: i32 = 4;
const NI_NUMERICHOST: i32 = 2;

/// Windows Sockets error codes (WinError.h).
mod wsa {
    pub const EACCES: u32 = 10013;
    pub const EFAULT: u32 = 10014;
    pub const EINVAL: u32 = 10022;
    pub const EMFILE: u32 = 10024;
    pub const EWOULDBLOCK: u32 = 10035;
    pub const ENOTSOCK: u32 = 10038;
    pub const EDESTADDRREQ: u32 = 10039;
    pub const EMSGSIZE: u32 = 10040;
    pub const ENOPROTOOPT: u32 = 10042;
    pub const EPROTONOSUPPORT: u32 = 10043;
    pub const ESOCKTNOSUPPORT: u32 = 10044;
    pub const EOPNOTSUPP: u32 = 10045;
    pub const EAFNOSUPPORT: u32 = 10047;
    pub const EADDRINUSE: u32 = 10048;
    pub const EADDRNOTAVAIL: u32 = 10049;
    pub const ENETDOWN: u32 = 10050;
    pub const ENETUNREACH: u32 = 10051;
    pub const ECONNRESET: u32 = 10054;
    pub const ENOBUFS: u32 = 10055;
    pub const EISCONN: u32 = 10056;
    pub const ENOTCONN: u32 = 10057;
    pub const ESHUTDOWN: u32 = 10058;
    pub const ETIMEDOUT: u32 = 10060;
    pub const ECONNREFUSED: u32 = 10061;
    pub const EHOSTUNREACH: u32 = 10065;
    pub const NOTINITIALISED: u32 = 10093;
    pub const HOST_NOT_FOUND: u32 = 11001;
    pub const NO_DATA: u32 = 11004;
}

/// The WSA error for a netd or kernel error.
fn wsa_error(e: i64) -> u32 {
    match e {
        net::ETIMEDOUT => wsa::ETIMEDOUT,
        net::ECONNREFUSED => wsa::ECONNREFUSED,
        net::ENETDOWN => wsa::ENETDOWN,
        net::ENETUNREACH => wsa::ENETUNREACH,
        net::EHOSTUNREACH => wsa::EHOSTUNREACH,
        net::EADDRINUSE => wsa::EADDRINUSE,
        EAGAIN => wsa::EWOULDBLOCK,
        syscall::ENOMEM => wsa::ENOBUFS,
        syscall::ENOENT => wsa::HOST_NOT_FOUND,
        syscall::EPIPE => wsa::ECONNRESET,
        syscall::EACCES => wsa::EACCES,
        _ => wsa::EINVAL,
    }
}

fn fail<T>(code: u32, value: T) -> T {
    set_last_error(code);
    value
}

// ---- State -----------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Tcp,
    Udp,
}

struct Sock {
    kind: Kind,
    family: i32,
    /// The netd socket, once there is one.
    id: Option<u64>,
    nonblocking: bool,
    /// `SO_BROADCAST`: may send to broadcast and multicast addresses.
    broadcast: bool,
    local: Option<(IpAddr, u16)>,
    peer: Option<(IpAddr, u16)>,
    listening: bool,
    shut_send: bool,
    shut_recv: bool,
    /// The peer closed its side (a TCP read returned 0).
    eof: bool,
    rcvtimeo: u32,
    sndtimeo: u32,
    /// TCP bytes read from netd and not yet given to the program.
    rx: Vec<u8>,
    /// `IPV6_V6ONLY` (an IPv6 socket takes no IPv4 peers; the default).
    v6only: bool,
    /// `WSAEventSelect`: the event to set and the `FD_*` events wanted.
    ev_handle: u64,
    ev_mask: i32,
    /// `FD_*` events recorded and not yet read by `WSAEnumNetworkEvents`.
    ev_seen: i32,
    /// `FD_WRITE` is due when the socket can be written: after it became
    /// usable, and after a send that would have blocked.
    write_armed: bool,
    /// `FD_CLOSE` and `FD_CONNECT` were reported (each happens once).
    close_told: bool,
    connect_told: bool,
    /// The connection was reset (reported with `FD_CLOSE`).
    reset: bool,
}

struct State {
    started: u32,
    net: Option<Net>,
    sockets: Vec<Option<Sock>>,
    /// `gethostbyname`'s and `inet_ntoa`'s answers (one per process).
    hostent: u64,
    ntoa: u64,
}

struct Shared(UnsafeCell<State>);

// SAFETY: only touched under the winrun lock.
unsafe impl Sync for Shared {}

static STATE: Shared = Shared(UnsafeCell::new(State {
    started: 0,
    net: None,
    sockets: Vec::new(),
    hostent: 0,
    ntoa: 0,
}));

fn state() -> &'static mut State {
    // SAFETY: under the winrun lock; callers keep no reference across a
    // `call_out`.
    unsafe { &mut *STATE.0.get() }
}

/// Socket values: small multiples of 4 above a base, so they never look
/// like the program's file handles.
const SOCKET_BASE: u64 = 0x5000;

fn sock(s: SOCKET) -> Option<&'static mut Sock> {
    let i = s.checked_sub(SOCKET_BASE)? / 4;
    if !s.is_multiple_of(4) {
        return None;
    }
    state().sockets.get_mut(i as usize)?.as_mut()
}

/// The connection to netd, made on first use.
pub(super) fn net() -> Result<&'static mut Net, u32> {
    let st = state();
    if st.net.is_none() {
        let Some(cap) = crate::net_cap() else { return Err(wsa::ENETDOWN) };
        st.net = Some(Net::connect(cap, crate::layout::NET_BUFFER).map_err(|_| wsa::ENETDOWN)?);
    }
    Ok(st.net.as_mut().unwrap())
}

/// Waits outside the lock, at most `ms`, for netd socket `id` to become
/// readable (or writable with `write`). True when it is.
fn wait_for(id: u64, write: bool, ms: u64) -> bool {
    let Some(cap) = crate::net_cap() else { return false };
    let bit = 1u64 << id;
    call_out(|| {
        let mut msg = Message::new(net::NET_WAIT);
        msg.data[0] = if write { bit } else { 0 };
        msg.data[1] = ms;
        if ipc::call(cap, &mut msg).is_err() || libfoddi::fs::check(&msg).is_err() {
            syscall::sleep_ms(ms.min(20));
            return false;
        }
        let mask = if write { msg.data[1] } else { msg.data[0] };
        mask & bit != 0
    })
}

/// How long a blocking call may still wait: `timeout` ms from `start`
/// (0: for ever).
fn left(start: u64, timeout: u32) -> Option<u64> {
    if timeout == 0 {
        return Some(u64::MAX);
    }
    let gone = syscall::uptime_ms().saturating_sub(start);
    (gone < timeout as u64).then(|| timeout as u64 - gone)
}

// ---- Addresses -------------------------------------------------------------------------

fn rd16(p: u64, off: u64) -> u16 {
    // SAFETY: a structure of the program, large enough for the field.
    unsafe { ((p + off) as *const u16).read_unaligned() }
}

fn rd32(p: u64, off: u64) -> u32 {
    // SAFETY: as for `rd16`.
    unsafe { ((p + off) as *const u32).read_unaligned() }
}

fn rd64(p: u64, off: u64) -> u64 {
    // SAFETY: as for `rd16`.
    unsafe { ((p + off) as *const u64).read_unaligned() }
}

fn wr16(p: u64, off: u64, v: u16) {
    // SAFETY: a structure of the program, large enough for the field.
    unsafe { ((p + off) as *mut u16).write_unaligned(v) }
}

fn wr32(p: u64, off: u64, v: u32) {
    // SAFETY: as for `wr16`.
    unsafe { ((p + off) as *mut u32).write_unaligned(v) }
}

fn wr64(p: u64, off: u64, v: u64) {
    // SAFETY: as for `wr16`.
    unsafe { ((p + off) as *mut u64).write_unaligned(v) }
}

fn bytes(p: u64, n: usize) -> &'static [u8] {
    // SAFETY: the program passes `n` readable bytes at `p`.
    unsafe { core::slice::from_raw_parts(p as *const u8, n) }
}

fn bytes_mut(p: u64, n: usize) -> &'static mut [u8] {
    // SAFETY: the program passes `n` writable bytes at `p`.
    unsafe { core::slice::from_raw_parts_mut(p as *mut u8, n) }
}

/// A `sockaddr_in` or `sockaddr_in6` of `len` bytes.
fn read_addr(p: u64, len: i32) -> Option<(IpAddr, u16)> {
    if p == 0 || len < 16 {
        return None;
    }
    let port = u16::from_be(rd16(p, 2));
    match rd16(p, 0) as i32 {
        AF_INET => Some((IpAddr::V4(Ipv4(u32::from_be(rd32(p, 4)))), port)),
        AF_INET6 if len >= 28 => {
            let mut a = [0u8; 16];
            a.copy_from_slice(bytes(p + 8, 16));
            Some((IpAddr::V6(Ipv6(a)), port))
        }
        _ => None,
    }
}

/// Writes `addr` as a `sockaddr_in`/`sockaddr_in6` for `family` into a
/// buffer of `*len` bytes and stores the size used. False when it is too
/// small.
fn write_addr(p: u64, len: *mut i32, family: i32, addr: (IpAddr, u16)) -> bool {
    let (ip, port) = addr;
    let v6 = family == AF_INET6 || matches!(ip, IpAddr::V6(_));
    let need = if v6 { 28 } else { 16 };
    if p == 0 || len.is_null() {
        return false;
    }
    // SAFETY: the program passes the size of its buffer.
    let have = unsafe { len.read_unaligned() };
    if have < need {
        return false;
    }
    bytes_mut(p, need as usize).fill(0);
    wr16(p, 2, port.to_be());
    if v6 {
        wr16(p, 0, AF_INET6 as u16);
        let a = match ip {
            IpAddr::V6(v) => v.0,
            IpAddr::V4(v4) => Ipv6::from_v4(v4).0,
        };
        bytes_mut(p + 8, 16).copy_from_slice(&a);
    } else {
        wr16(p, 0, AF_INET as u16);
        let IpAddr::V4(v4) = ip else { return false };
        wr32(p, 4, v4.0.to_be());
    }
    // SAFETY: as above.
    unsafe { len.write_unaligned(need) };
    true
}

fn cstr(p: u64) -> Option<String> {
    if p == 0 {
        return None;
    }
    let mut n = 0;
    // SAFETY: a NUL-terminated string of the program.
    while unsafe { *((p + n) as *const u8) } != 0 {
        n += 1;
    }
    core::str::from_utf8(bytes(p, n as usize)).ok().map(String::from)
}

fn wstr(p: u64) -> Option<String> {
    (p != 0).then(|| crate::user::read_text(p, true))
}

/// Copies `s` with a NUL into the program's buffer of `size` units.
fn put_str(p: u64, size: usize, s: &str, wide: bool) -> bool {
    if p == 0 || s.len() + 1 > size {
        return false;
    }
    if wide {
        for (i, u) in s.encode_utf16().chain(Some(0)).enumerate() {
            wr16(p, 2 * i as u64, u);
        }
    } else {
        let b = bytes_mut(p, s.len() + 1);
        b[..s.len()].copy_from_slice(s.as_bytes());
        b[s.len()] = 0;
    }
    true
}

fn text_of(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(v4) => alloc::format!("{v4}"),
        IpAddr::V6(v6) => alloc::format!("{v6}"),
    }
}

// ---- Start and errors ------------------------------------------------------------------

/// `WSAStartup`: any version from 1.0 up is accepted and 2.2 given.
extern "win64" fn WSAStartup(version: u16, data: u64) -> i32 {
    if version & 0xff == 0 {
        return wsa::EINVAL as i32; // VERNOTSUPPORTED is 10092; 0.x is invalid
    }
    if data != 0 {
        // WSADATA (64-bit): wVersion, wHighVersion, iMaxSockets,
        // iMaxUdpDg, lpVendorInfo (8), szDescription[257] (16),
        // szSystemStatus[129] (273).
        bytes_mut(data, 408).fill(0);
        let v = if version & 0xff >= 2 { 0x0202 } else { version };
        wr16(data, 0, v);
        wr16(data, 2, 0x0202);
        put_str(data + 16, 257, "FoddiOS Sockets 2.2 over netd", false);
        put_str(data + 273, 129, "Running", false);
    }
    state().started += 1;
    0
}

extern "win64" fn WSACleanup() -> i32 {
    let st = state();
    if st.started == 0 {
        return fail(wsa::NOTINITIALISED, SOCKET_ERROR);
    }
    st.started -= 1;
    if st.started == 0 {
        // The last cleanup closes what is still open.
        for i in 0..st.sockets.len() {
            if st.sockets[i].is_some() {
                closesocket(SOCKET_BASE + 4 * i as u64);
            }
        }
    }
    0
}

extern "win64" fn WSAGetLastError() -> i32 {
    process::last_error() as i32
}

extern "win64" fn WSASetLastError(code: i32) {
    set_last_error(code as u32);
}

fn started() -> bool {
    state().started > 0
}

// ---- Sockets ---------------------------------------------------------------------------

extern "win64" fn socket(family: i32, kind: i32, protocol: i32) -> SOCKET {
    if !started() {
        return fail(wsa::NOTINITIALISED, INVALID_SOCKET);
    }
    if family != AF_INET && family != AF_INET6 {
        return fail(wsa::EAFNOSUPPORT, INVALID_SOCKET);
    }
    let kind = match (kind, protocol) {
        (SOCK_STREAM, 0 | IPPROTO_TCP) => Kind::Tcp,
        (SOCK_DGRAM, 0 | IPPROTO_UDP) => Kind::Udp,
        (SOCK_STREAM | SOCK_DGRAM, _) => return fail(wsa::EPROTONOSUPPORT, INVALID_SOCKET),
        _ => return fail(wsa::ESOCKTNOSUPPORT, INVALID_SOCKET),
    };
    let net = match net() {
        Ok(n) => n,
        Err(e) => return fail(e, INVALID_SOCKET),
    };
    let mut id = None;
    let mut local = None;
    if kind == Kind::Udp {
        match net.udp_open(0) {
            Ok((i, port)) => {
                id = Some(i);
                local = Some((unspecified(family), port));
            }
            Err(e) => return fail(wsa_error(e), INVALID_SOCKET),
        }
    }
    let s = Sock {
        kind,
        family,
        id,
        nonblocking: false,
        broadcast: false,
        local,
        peer: None,
        listening: false,
        shut_send: false,
        shut_recv: false,
        eof: false,
        rcvtimeo: 0,
        sndtimeo: 0,
        rx: Vec::new(),
        v6only: family == AF_INET6,
        ev_handle: 0,
        ev_mask: 0,
        ev_seen: 0,
        write_armed: true,
        close_told: false,
        connect_told: true,
        reset: false,
    };
    let list = &mut state().sockets;
    let i = match list.iter().position(Option::is_none) {
        Some(i) => i,
        None if list.len() < 1024 => {
            list.push(None);
            list.len() - 1
        }
        None => return fail(wsa::EMFILE, INVALID_SOCKET),
    };
    list[i] = Some(s);
    SOCKET_BASE + 4 * i as u64
}

fn unspecified(family: i32) -> IpAddr {
    if family == AF_INET6 { IpAddr::V6(Ipv6([0; 16])) } else { IpAddr::V4(Ipv4(0)) }
}

extern "win64" fn closesocket(s: SOCKET) -> i32 {
    let Some(k) = sock(s) else { return fail(wsa::ENOTSOCK, SOCKET_ERROR) };
    if let (Some(id), Ok(net)) = (k.id, net()) {
        match k.kind {
            Kind::Tcp => net.tcp_close(id),
            Kind::Udp => net.udp_close(id),
        }
    }
    state().sockets[((s - SOCKET_BASE) / 4) as usize] = None;
    0
}

fn is_loopback(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.0 >> 24 == 127,
        IpAddr::V6(v6) => v6.0 == [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1],
    }
}

extern "win64" fn bind(s: SOCKET, addr: u64, len: i32) -> i32 {
    let Some(k) = sock(s) else { return fail(wsa::ENOTSOCK, SOCKET_ERROR) };
    let Some((ip, port)) = read_addr(addr, len) else { return fail(wsa::EFAULT, SOCKET_ERROR) };
    // netd's loopback carries TCP only: a UDP socket bound to it would be
    // open on the network instead, so it is refused.
    if is_loopback(ip) && k.kind == Kind::Udp {
        return fail(wsa::EADDRNOTAVAIL, SOCKET_ERROR);
    }
    if k.listening || k.peer.is_some() {
        return fail(wsa::EINVAL, SOCKET_ERROR);
    }
    if k.kind == Kind::Udp && port != 0 {
        // Move the socket to the asked port.
        let Ok(net) = net() else { return fail(wsa::ENETDOWN, SOCKET_ERROR) };
        let (id, local) = match net.udp_open(port) {
            Ok(x) => x,
            Err(e) => return fail(wsa_error(e), SOCKET_ERROR),
        };
        if let Some(old) = k.id.replace(id) {
            net.udp_close(old);
        }
        k.local = Some((ip, local));
        return 0;
    }
    k.local = Some((ip, port));
    0
}

/// Asks netd for a TCP connection to `ip`:`port` and waits for it outside
/// the lock (the call uses no shared buffer): netd's socket id.
fn tcp_connect_out(cap: ipc::Handle, ip: IpAddr, port: u16, timeout: u64) -> Result<u64, i64> {
    call_out(|| {
        let mut msg = match ip {
            IpAddr::V4(v4) => {
                let mut m = Message::new(net::TCP_CONNECT);
                m.data[0] = v4.0 as u64;
                m.data[1] = port as u64;
                m.data[2] = timeout;
                m
            }
            IpAddr::V6(v6) => {
                let mut m = Message::new(net::TCP_CONNECT6);
                (m.data[0], m.data[1]) = v6.words();
                m.data[2] = port as u64;
                m.data[3] = timeout;
                m
            }
        };
        ipc::call(cap, &mut msg)?;
        libfoddi::fs::check(&msg)?;
        Ok::<u64, i64>(msg.data[0])
    })
}

extern "win64" fn connect(s: SOCKET, addr: u64, len: i32) -> i32 {
    let Some(k) = sock(s) else { return fail(wsa::ENOTSOCK, SOCKET_ERROR) };
    let Some((ip, port)) = read_addr(addr, len) else { return fail(wsa::EFAULT, SOCKET_ERROR) };
    if k.kind == Kind::Udp {
        // A default peer for send and recv.
        k.peer = Some((ip, port));
        return 0;
    }
    if k.peer.is_some() || k.listening {
        return fail(wsa::EISCONN, SOCKET_ERROR);
    }
    if port == 0 {
        return fail(wsa::EINVAL, SOCKET_ERROR);
    }
    let Some(cap) = crate::net_cap() else { return fail(wsa::ENETDOWN, SOCKET_ERROR) };
    if net().is_err() {
        return fail(wsa::ENETDOWN, SOCKET_ERROR);
    }
    let timeout = k.sndtimeo as u64;
    let result = tcp_connect_out(cap, ip, port, timeout);
    // The socket may have been closed by another thread meanwhile.
    let Some(k) = sock(s) else {
        if let (Ok(id), Ok(net)) = (result, net()) {
            net.tcp_close(id);
        }
        return fail(wsa::ENOTSOCK, SOCKET_ERROR);
    };
    match result {
        Ok(id) => {
            k.id = Some(id);
            k.peer = Some((ip, port));
            k.connect_told = false;
            // netd does not report the local port of a connection yet;
            // getsockname gives our address with port 0.
            k.local.get_or_insert((unspecified(k.family), 0));
            // On Windows a non-blocking connect never completes in the
            // call: it says "would block" and FD_CONNECT (or writability
            // in select) reports the connection. Programs such as
            // Chromium count on that, so the finished connection is told
            // the same way.
            if k.nonblocking {
                return fail(wsa::EWOULDBLOCK, SOCKET_ERROR);
            }
            0
        }
        Err(e) => fail(wsa_error(e), SOCKET_ERROR),
    }
}

extern "win64" fn listen(s: SOCKET, _backlog: i32) -> i32 {
    let Some(k) = sock(s) else { return fail(wsa::ENOTSOCK, SOCKET_ERROR) };
    if k.kind != Kind::Tcp {
        return fail(wsa::EOPNOTSUPP, SOCKET_ERROR);
    }
    if k.listening {
        return 0;
    }
    let Some((ip, port)) = k.local.filter(|l| l.1 != 0) else {
        return fail(wsa::EINVAL, SOCKET_ERROR);
    };
    let Ok(net) = net() else { return fail(wsa::ENETDOWN, SOCKET_ERROR) };
    // On a loopback address only this computer's programs may connect.
    let listener = if is_loopback(ip) { net.tcp_listen_local(port) } else { net.tcp_listen(port) };
    match listener {
        Ok(id) => {
            k.id = Some(id);
            k.listening = true;
            0
        }
        Err(e) => fail(wsa_error(e), SOCKET_ERROR),
    }
}

extern "win64" fn accept(s: SOCKET, addr: u64, len: *mut i32) -> SOCKET {
    let start = syscall::uptime_ms();
    loop {
        let Some(k) = sock(s) else { return fail(wsa::ENOTSOCK, INVALID_SOCKET) };
        let (Some(id), true) = (k.id, k.listening) else {
            return fail(wsa::EINVAL, INVALID_SOCKET);
        };
        let (family, local, nonblocking, timeout, v6only) =
            (k.family, k.local, k.nonblocking, k.rcvtimeo, k.v6only);
        let Ok(net) = net() else { return fail(wsa::ENETDOWN, INVALID_SOCKET) };
        match net.tcp_accept(id, false) {
            Ok((conn, ip, port)) => {
                if family == AF_INET6 && v6only {
                    // netd's listeners take both families; an IPv6-only
                    // socket turns the IPv4 peer away.
                    net.tcp_close(conn);
                    continue;
                }
                let peer = (IpAddr::V4(ip), port);
                let new = socket(family, SOCK_STREAM, IPPROTO_TCP);
                let Some(n) = sock(new) else {
                    net.tcp_close(conn);
                    return INVALID_SOCKET;
                };
                n.id = Some(conn);
                n.peer = Some(peer);
                n.local = local;
                if addr != 0 && !len.is_null() {
                    write_addr(addr, len, family, peer);
                }
                return new;
            }
            Err(EAGAIN) if nonblocking => return fail(wsa::EWOULDBLOCK, INVALID_SOCKET),
            Err(EAGAIN) => {
                let Some(ms) = left(start, timeout) else {
                    return fail(wsa::ETIMEDOUT, INVALID_SOCKET);
                };
                wait_for(id, false, ms.min(200));
            }
            Err(e) => return fail(wsa_error(e), INVALID_SOCKET),
        }
    }
}

/// Moves what netd has for TCP socket `k` into its buffer without
/// waiting. False when nothing came (or the peer closed).
fn pull(k: &mut Sock) -> Result<bool, u32> {
    let Some(id) = k.id else { return Err(wsa::ENOTCONN) };
    if k.eof {
        return Ok(false);
    }
    let Ok(net) = net() else { return Err(wsa::ENETDOWN) };
    let mut buf = [0u8; 4096];
    match net.tcp_recv_now(id, &mut buf) {
        Ok(0) => {
            k.eof = true;
            Ok(false)
        }
        Ok(n) => {
            k.rx.extend_from_slice(&buf[..n]);
            Ok(true)
        }
        Err(EAGAIN) => Ok(false),
        Err(e) => {
            k.reset = true;
            Err(wsa_error(e))
        }
    }
}

/// Reads from a TCP socket: waits (unless non-blocking) until data or the
/// end arrives. Returns the byte count, 0 at the end.
fn tcp_read(s: SOCKET, out: &mut [u8], peek: bool) -> Result<usize, u32> {
    let start = syscall::uptime_ms();
    loop {
        let Some(k) = sock(s) else { return Err(wsa::ENOTSOCK) };
        if k.shut_recv {
            return Err(wsa::ESHUTDOWN);
        }
        if k.rx.is_empty() {
            pull(k)?;
        }
        if !k.rx.is_empty() {
            let n = out.len().min(k.rx.len());
            out[..n].copy_from_slice(&k.rx[..n]);
            if !peek {
                k.rx.drain(..n);
            }
            return Ok(n);
        }
        if k.eof || out.is_empty() {
            return Ok(0);
        }
        if k.nonblocking {
            return Err(wsa::EWOULDBLOCK);
        }
        let Some(ms) = left(start, k.rcvtimeo) else { return Err(wsa::ETIMEDOUT) };
        let id = k.id.unwrap();
        wait_for(id, false, ms.min(200));
    }
}

/// Reads a datagram: (bytes, sender, port, full length).
fn udp_read(s: SOCKET, out: &mut [u8]) -> Result<(usize, IpAddr, u16, usize), u32> {
    let start = syscall::uptime_ms();
    loop {
        let Some(k) = sock(s) else { return Err(wsa::ENOTSOCK) };
        let id = k.id.ok_or(wsa::EINVAL)?;
        let (nonblocking, timeout, peer) = (k.nonblocking, k.rcvtimeo, k.peer);
        let net = net()?;
        match net.udp_recvfrom(id, out) {
            Ok(r) => {
                // A connected UDP socket keeps only its peer's datagrams.
                if peer.is_some_and(|p| p != (r.1, r.2)) {
                    continue;
                }
                return Ok(r);
            }
            Err(EAGAIN) if nonblocking => return Err(wsa::EWOULDBLOCK),
            Err(EAGAIN) => {
                let Some(ms) = left(start, timeout) else { return Err(wsa::ETIMEDOUT) };
                wait_for(id, false, ms.min(200));
            }
            Err(e) => return Err(wsa_error(e)),
        }
    }
}

extern "win64" fn recv(s: SOCKET, buf: u64, len: i32, flags: i32) -> i32 {
    recvfrom(s, buf, len, flags, 0, core::ptr::null_mut())
}

extern "win64" fn recvfrom(
    s: SOCKET,
    buf: u64,
    len: i32,
    flags: i32,
    from: u64,
    from_len: *mut i32,
) -> i32 {
    let Some(k) = sock(s) else { return fail(wsa::ENOTSOCK, SOCKET_ERROR) };
    if len < 0 || (buf == 0 && len > 0) {
        return fail(wsa::EFAULT, SOCKET_ERROR);
    }
    let out = if len == 0 { &mut [][..] } else { bytes_mut(buf, len as usize) };
    match k.kind {
        Kind::Tcp => {
            if k.id.is_none() || k.listening {
                return fail(wsa::ENOTCONN, SOCKET_ERROR);
            }
            let (family, peer) = (k.family, k.peer);
            match tcp_read(s, out, flags & MSG_PEEK != 0) {
                Ok(n) => {
                    if let Some(p) = peer.filter(|_| from != 0) {
                        write_addr(from, from_len, family, p);
                    }
                    n as i32
                }
                Err(e) => fail(e, SOCKET_ERROR),
            }
        }
        Kind::Udp => {
            let family = k.family;
            match udp_read(s, out) {
                Ok((n, ip, port, full)) => {
                    if from != 0 {
                        write_addr(from, from_len, family, (ip, port));
                    }
                    if full > n { fail(wsa::EMSGSIZE, SOCKET_ERROR) } else { n as i32 }
                }
                Err(e) => fail(e, SOCKET_ERROR),
            }
        }
    }
}

extern "win64" fn send(s: SOCKET, buf: u64, len: i32, _flags: i32) -> i32 {
    let Some(k) = sock(s) else { return fail(wsa::ENOTSOCK, SOCKET_ERROR) };
    if len < 0 || (buf == 0 && len > 0) {
        return fail(wsa::EFAULT, SOCKET_ERROR);
    }
    if k.shut_send {
        return fail(wsa::ESHUTDOWN, SOCKET_ERROR);
    }
    if k.kind == Kind::Udp {
        let Some((ip, port)) = k.peer else { return fail(wsa::ENOTCONN, SOCKET_ERROR) };
        return udp_send(s, buf, len, ip, port);
    }
    let Some(id) = k.id.filter(|_| !k.listening) else {
        return fail(wsa::ENOTCONN, SOCKET_ERROR);
    };
    let data = bytes(buf, len as usize);
    let start = syscall::uptime_ms();
    let mut done = 0;
    while done < data.len() {
        let Some(k) = sock(s) else { return fail(wsa::ENOTSOCK, SOCKET_ERROR) };
        let (nonblocking, timeout) = (k.nonblocking, k.sndtimeo);
        let Ok(net) = net() else { return fail(wsa::ENETDOWN, SOCKET_ERROR) };
        match net.tcp_send_some(id, &data[done..]) {
            Ok(0) if nonblocking => {
                if let Some(k) = sock(s) {
                    k.write_armed = true;
                }
                return if done > 0 { done as i32 } else { fail(wsa::EWOULDBLOCK, SOCKET_ERROR) };
            }
            Ok(0) => {
                let Some(ms) = left(start, timeout) else {
                    return fail(wsa::ETIMEDOUT, SOCKET_ERROR);
                };
                wait_for(id, true, ms.min(200));
            }
            Ok(n) => done += n,
            Err(e) => return fail(wsa_error(e), SOCKET_ERROR),
        }
    }
    done as i32
}

fn udp_send(s: SOCKET, buf: u64, len: i32, ip: IpAddr, port: u16) -> i32 {
    let Some(k) = sock(s) else { return fail(wsa::ENOTSOCK, SOCKET_ERROR) };
    let Some(id) = k.id else { return fail(wsa::EINVAL, SOCKET_ERROR) };
    if len as usize > net::UDP_MAX {
        return fail(wsa::EMSGSIZE, SOCKET_ERROR);
    }
    // Broadcast and multicast need SO_BROADCAST, as on Windows.
    let wide = match ip {
        IpAddr::V4(v4) => v4.0 == u32::MAX || v4.0 >> 28 == 0xe,
        IpAddr::V6(v6) => v6.0[0] == 0xff,
    };
    if wide && !k.broadcast {
        return fail(wsa::EACCES, SOCKET_ERROR);
    }
    let Ok(net) = net() else { return fail(wsa::ENETDOWN, SOCKET_ERROR) };
    match net.udp_sendto(id, ip, port, bytes(buf, len as usize)) {
        Ok(n) => n as i32,
        Err(e) => fail(wsa_error(e), SOCKET_ERROR),
    }
}

extern "win64" fn sendto(s: SOCKET, buf: u64, len: i32, flags: i32, to: u64, to_len: i32) -> i32 {
    let Some(k) = sock(s) else { return fail(wsa::ENOTSOCK, SOCKET_ERROR) };
    if k.kind == Kind::Tcp || to == 0 {
        return send(s, buf, len, flags);
    }
    if len < 0 || (buf == 0 && len > 0) {
        return fail(wsa::EFAULT, SOCKET_ERROR);
    }
    let Some((ip, port)) = read_addr(to, to_len) else {
        return fail(wsa::EDESTADDRREQ, SOCKET_ERROR);
    };
    udp_send(s, buf, len, ip, port)
}

extern "win64" fn shutdown(s: SOCKET, how: i32) -> i32 {
    let Some(k) = sock(s) else { return fail(wsa::ENOTSOCK, SOCKET_ERROR) };
    if k.kind == Kind::Tcp && k.peer.is_none() {
        return fail(wsa::ENOTCONN, SOCKET_ERROR);
    }
    match how {
        SD_RECEIVE => k.shut_recv = true,
        SD_SEND => k.shut_send = true,
        SD_BOTH => (k.shut_recv, k.shut_send) = (true, true),
        _ => return fail(wsa::EINVAL, SOCKET_ERROR),
    }
    0
}

extern "win64" fn ioctlsocket(s: SOCKET, cmd: i32, arg: *mut u32) -> i32 {
    let Some(k) = sock(s) else { return fail(wsa::ENOTSOCK, SOCKET_ERROR) };
    if arg.is_null() {
        return fail(wsa::EFAULT, SOCKET_ERROR);
    }
    match cmd {
        FIONBIO => {
            // SAFETY: the program passes a u_long.
            k.nonblocking = unsafe { arg.read_unaligned() } != 0;
            0
        }
        FIONREAD => {
            let n = match k.kind {
                Kind::Tcp => {
                    if k.id.is_some() && !k.listening {
                        while let Ok(true) = pull(k) {}
                    }
                    k.rx.len() as u32
                }
                // The next datagram's size is not known without reading
                // it: say whether one waits.
                Kind::Udp => k.id.map_or(0, |id| {
                    let r = net().ok().and_then(|n| n.wait(0, 0).ok()).map_or(0, |r| r.0);
                    (r & (1 << id) != 0) as u32
                }),
            };
            // SAFETY: as above.
            unsafe { arg.write_unaligned(n) };
            0
        }
        _ => fail(wsa::EINVAL, SOCKET_ERROR),
    }
}

extern "win64" fn setsockopt(s: SOCKET, level: i32, name: i32, value: u64, len: i32) -> i32 {
    let Some(k) = sock(s) else { return fail(wsa::ENOTSOCK, SOCKET_ERROR) };
    if value == 0 || len < 1 {
        return fail(wsa::EFAULT, SOCKET_ERROR);
    }
    let v = if len >= 4 { rd32(value, 0) } else { bytes(value, 1)[0] as u32 };
    match (level, name) {
        (SOL_SOCKET, SO_BROADCAST) => k.broadcast = v != 0,
        (SOL_SOCKET, SO_RCVTIMEO) => k.rcvtimeo = v,
        (SOL_SOCKET, SO_SNDTIMEO) => k.sndtimeo = v,
        (IPPROTO_IPV6, IPV6_V6ONLY) if k.family == AF_INET6 => {
            if k.listening || k.peer.is_some() {
                return fail(wsa::EINVAL, SOCKET_ERROR);
            }
            k.v6only = v != 0;
        }
        // Accepted; netd decides these for itself.
        (SOL_SOCKET, SO_REUSEADDR | SO_KEEPALIVE | SO_LINGER)
        | (SOL_SOCKET, SO_SNDBUF | SO_RCVBUF)
        | (IPPROTO_TCP, TCP_NODELAY) => {}
        _ => return fail(wsa::ENOPROTOOPT, SOCKET_ERROR),
    }
    0
}

extern "win64" fn getsockopt(s: SOCKET, level: i32, name: i32, value: u64, len: *mut i32) -> i32 {
    let Some(k) = sock(s) else { return fail(wsa::ENOTSOCK, SOCKET_ERROR) };
    // SAFETY: the program passes the size of its buffer.
    if value == 0 || len.is_null() || unsafe { len.read_unaligned() } < 4 {
        return fail(wsa::EFAULT, SOCKET_ERROR);
    }
    let v = match (level, name) {
        (SOL_SOCKET, SO_TYPE) => {
            if k.kind == Kind::Tcp {
                SOCK_STREAM as u32
            } else {
                SOCK_DGRAM as u32
            }
        }
        (SOL_SOCKET, SO_ERROR) => 0,
        (SOL_SOCKET, SO_RCVTIMEO) => k.rcvtimeo,
        (SOL_SOCKET, SO_SNDTIMEO) => k.sndtimeo,
        (SOL_SOCKET, SO_SNDBUF | SO_RCVBUF) => 16384,
        (SOL_SOCKET, SO_BROADCAST) => k.broadcast as u32,
        (IPPROTO_IPV6, IPV6_V6ONLY) if k.family == AF_INET6 => k.v6only as u32,
        (SOL_SOCKET, SO_REUSEADDR | SO_KEEPALIVE) | (IPPROTO_TCP, TCP_NODELAY) => 0,
        _ => return fail(wsa::ENOPROTOOPT, SOCKET_ERROR),
    };
    wr32(value, 0, v);
    // SAFETY: as above.
    unsafe { len.write_unaligned(4) };
    0
}

extern "win64" fn getsockname(s: SOCKET, addr: u64, len: *mut i32) -> i32 {
    let Some(k) = sock(s) else { return fail(wsa::ENOTSOCK, SOCKET_ERROR) };
    let Some(local) = k.local else { return fail(wsa::EINVAL, SOCKET_ERROR) };
    // Our own address stands in for "any" once connected.
    let local = match (k.peer, local.0, net().ok().and_then(|n| n.config().ok().flatten())) {
        (Some(_), IpAddr::V4(Ipv4(0)), Some(c)) => (IpAddr::V4(c.address), local.1),
        _ => local,
    };
    if write_addr(addr, len, k.family, local) { 0 } else { fail(wsa::EFAULT, SOCKET_ERROR) }
}

extern "win64" fn getpeername(s: SOCKET, addr: u64, len: *mut i32) -> i32 {
    let Some(k) = sock(s) else { return fail(wsa::ENOTSOCK, SOCKET_ERROR) };
    let Some(peer) = k.peer else { return fail(wsa::ENOTCONN, SOCKET_ERROR) };
    if write_addr(addr, len, k.family, peer) { 0 } else { fail(wsa::EFAULT, SOCKET_ERROR) }
}

// ---- select ----------------------------------------------------------------------------

/// The sockets of an `fd_set` (u_int fd_count, then SOCKET fd_array[]).
fn set_members(set: u64) -> Vec<SOCKET> {
    if set == 0 {
        return Vec::new();
    }
    let n = (rd32(set, 0) as u64).min(1024);
    (0..n).map(|i| rd64(set, 8 + 8 * i)).collect()
}

fn set_store(set: u64, list: &[SOCKET]) {
    if set == 0 {
        return;
    }
    wr32(set, 0, list.len() as u32);
    for (i, s) in list.iter().enumerate() {
        wr64(set, 8 + 8 * i as u64, *s);
    }
}

/// Whether `s` can be read (data, a connection to accept, or the end)
/// and written, from netd's masks.
fn ready_now(s: SOCKET, r: u64, w: u64) -> (bool, bool) {
    let Some(k) = sock(s) else { return (false, false) };
    let Some(id) = k.id else {
        // A TCP socket that is not connected yet: neither.
        return (false, false);
    };
    let bit = 1u64 << id;
    let readable = !k.rx.is_empty() || k.eof || r & bit != 0;
    (readable, w & bit != 0)
}

extern "win64" fn select(_n: i32, read: u64, write: u64, except: u64, timeout: u64) -> i32 {
    let rs = set_members(read);
    let ws = set_members(write);
    if rs.iter().chain(&ws).any(|s| sock(*s).is_none()) {
        return fail(wsa::ENOTSOCK, SOCKET_ERROR);
    }
    let limit = (timeout != 0).then(|| {
        let sec = rd32(timeout, 0) as u64;
        let usec = rd32(timeout, 4) as u64;
        sec * 1000 + usec.div_ceil(1000)
    });
    let want_write =
        ws.iter().filter_map(|s| sock(*s).and_then(|k| k.id)).fold(0, |m, id| m | 1 << id);
    let start = syscall::uptime_ms();
    loop {
        let Ok(net) = net() else { return fail(wsa::ENETDOWN, SOCKET_ERROR) };
        let (r, w) = net.wait(want_write, 0).unwrap_or((0, 0));
        let got_r: Vec<SOCKET> = rs.iter().copied().filter(|s| ready_now(*s, r, w).0).collect();
        let got_w: Vec<SOCKET> = ws.iter().copied().filter(|s| ready_now(*s, r, w).1).collect();
        let total = got_r.len() + got_w.len();
        let gone = syscall::uptime_ms().saturating_sub(start);
        let over = limit.is_some_and(|l| gone >= l);
        if total > 0 || over {
            set_store(read, &got_r);
            set_store(write, &got_w);
            set_store(except, &[]);
            return total as i32;
        }
        let slice = limit.map_or(200, |l| (l - gone).min(200));
        let Some(cap) = crate::net_cap() else { return fail(wsa::ENETDOWN, SOCKET_ERROR) };
        call_out(|| {
            let mut msg = Message::new(net::NET_WAIT);
            msg.data[0] = want_write;
            msg.data[1] = slice;
            if ipc::call(cap, &mut msg).is_err() {
                syscall::sleep_ms(slice.min(20));
            }
        });
    }
}

/// `__WSAFDIsSet`, behind the `FD_ISSET` macro.
extern "win64" fn __WSAFDIsSet(s: SOCKET, set: u64) -> i32 {
    set_members(set).contains(&s) as i32
}

// ---- Windows Sockets 2: event selection, WSAPoll, buffer arrays -----------------------

const FD_READ: i32 = 0x01;
const FD_WRITE: i32 = 0x02;
const FD_ACCEPT: i32 = 0x08;
const FD_CONNECT: i32 = 0x10;
const FD_CLOSE: i32 = 0x20;
/// Bit numbers of `FD_CONNECT` and `FD_CLOSE` in `WSANETWORKEVENTS.iErrorCode`.
const FD_CONNECT_BIT: u64 = 4;
const FD_CLOSE_BIT: u64 = 5;

const POLLERR: i16 = 0x0001;
const POLLHUP: i16 = 0x0002;
const POLLNVAL: i16 = 0x0004;
const POLLWRNORM: i16 = 0x0010;
const POLLRDNORM: i16 = 0x0100;

/// Whether some socket has events selected: waits must then look at the
/// network now and then.
pub fn selecting() -> bool {
    state().sockets.iter().flatten().any(|k| k.ev_mask != 0)
}

/// What a socket can do now, from netd's masks (`r`, `w`): the
/// `FD_*` events, without the once-only bookkeeping.
fn events_now(k: &mut Sock, r: u64, w: u64) -> i32 {
    let Some(id) = k.id else { return 0 };
    let bit = 1u64 << id;
    let mut got = 0;
    if k.listening {
        if r & bit != 0 {
            got |= FD_ACCEPT;
        }
        return got;
    }
    match k.kind {
        Kind::Tcp => {
            if r & bit != 0 && k.rx.is_empty() && !k.eof {
                // Data or the end: find out which.
                if pull(k).is_err() {
                    k.eof = true;
                }
            }
            if !k.rx.is_empty() {
                got |= FD_READ;
            }
            if k.eof {
                got |= FD_CLOSE;
            }
            if w & bit != 0 {
                got |= FD_WRITE;
            }
        }
        Kind::Udp => {
            if r & bit != 0 {
                got |= FD_READ;
            }
            got |= FD_WRITE;
        }
    }
    got
}

/// Records the network events of the sockets with `WSAEventSelect` and
/// sets their events. Called by `WSAEnumNetworkEvents` and by every wait.
pub fn poll_events() {
    if !selecting() {
        return;
    }
    let want = state()
        .sockets
        .iter()
        .flatten()
        .filter(|k| k.ev_mask & FD_WRITE != 0 && k.write_armed)
        .filter_map(|k| k.id)
        .fold(0u64, |m, id| m | 1 << id);
    let Ok(net) = net() else { return };
    let (r, w) = net.wait(want, 0).unwrap_or((0, 0));
    for i in 0..state().sockets.len() {
        let Some(k) = state().sockets[i].as_mut() else { continue };
        if k.ev_mask == 0 || k.ev_handle == 0 {
            continue;
        }
        let now = events_now(k, r, w);
        let mut got = now & (FD_READ | FD_ACCEPT);
        if now & FD_WRITE != 0 && k.write_armed {
            got |= FD_WRITE;
        }
        if now & FD_CLOSE != 0 && !k.close_told {
            got |= FD_CLOSE;
        }
        if k.id.is_some() && !k.connect_told {
            got |= FD_CONNECT;
        }
        got &= k.ev_mask;
        if got == 0 {
            continue;
        }
        if got & FD_WRITE != 0 {
            k.write_armed = false;
        }
        if got & FD_CLOSE != 0 {
            k.close_told = true;
        }
        if got & FD_CONNECT != 0 {
            k.connect_told = true;
        }
        k.ev_seen |= got;
        super::synch::SetEvent(k.ev_handle);
    }
}

extern "win64" fn WSACreateEvent() -> u64 {
    // A manual-reset event, not set: the same object as `CreateEvent` makes.
    super::synch::CreateEventW(0, 1, 0, 0)
}

extern "win64" fn WSACloseEvent(event: u64) -> i32 {
    super::fileapi::CloseHandle(event)
}

extern "win64" fn WSASetEvent(event: u64) -> i32 {
    super::synch::SetEvent(event)
}

extern "win64" fn WSAResetEvent(event: u64) -> i32 {
    super::synch::ResetEvent(event)
}

/// `WSAWaitForMultipleEvents`: the kernel32 wait, which looks at the
/// sockets with selected events while it waits (`poll_events`).
extern "win64" fn WSAWaitForMultipleEvents(
    count: u32,
    events: *const u64,
    all: i32,
    timeout: u32,
    alertable: i32,
) -> u32 {
    super::synch::WaitForMultipleObjectsEx(count, events, all, timeout, alertable)
}

extern "win64" fn WSAEventSelect(s: SOCKET, event: u64, mask: i32) -> i32 {
    let Some(k) = sock(s) else { return fail(wsa::ENOTSOCK, SOCKET_ERROR) };
    if mask != 0 && event == 0 {
        return fail(wsa::EINVAL, SOCKET_ERROR);
    }
    k.ev_handle = if mask == 0 { 0 } else { event };
    k.ev_mask = mask;
    k.ev_seen = 0;
    // The socket becomes non-blocking, and a write already possible is
    // reported again.
    k.nonblocking = true;
    k.write_armed = true;
    poll_events();
    0
}

/// `WSAEnumNetworkEvents`: the events recorded since the last call
/// (`WSANETWORKEVENTS`: long lNetworkEvents, int iErrorCode[10]); resets
/// `event` when given.
extern "win64" fn WSAEnumNetworkEvents(s: SOCKET, event: u64, out: u64) -> i32 {
    if sock(s).is_none() {
        return fail(wsa::ENOTSOCK, SOCKET_ERROR);
    }
    if out == 0 {
        return fail(wsa::EFAULT, SOCKET_ERROR);
    }
    poll_events();
    let Some(k) = sock(s) else { return fail(wsa::ENOTSOCK, SOCKET_ERROR) };
    let seen = core::mem::take(&mut k.ev_seen);
    bytes_mut(out, 44).fill(0);
    wr32(out, 0, seen as u32);
    if seen & FD_CLOSE != 0 && k.reset {
        wr32(out, 4 + 4 * FD_CLOSE_BIT, wsa::ECONNRESET);
    }
    if seen & FD_CONNECT != 0 && k.id.is_none() {
        wr32(out, 4 + 4 * FD_CONNECT_BIT, wsa::ECONNREFUSED);
    }
    if event != 0 {
        super::synch::ResetEvent(event);
    }
    0
}

/// `WSAPoll`: `WSAPOLLFD` entries of 16 bytes (SOCKET fd, short events,
/// short revents); `timeout` in ms, negative for ever.
extern "win64" fn WSAPoll(fds: u64, count: u32, timeout: i32) -> i32 {
    if fds == 0 && count > 0 {
        return fail(wsa::EFAULT, SOCKET_ERROR);
    }
    if !started() {
        return fail(wsa::NOTINITIALISED, SOCKET_ERROR);
    }
    let entry = |i: u32| fds + 16 * i as u64;
    let start = syscall::uptime_ms();
    loop {
        let mut want = 0u64;
        for i in 0..count {
            let p = entry(i);
            if rd16(p, 8) as i16 & POLLWRNORM != 0
                && let Some(id) = sock(rd64(p, 0)).and_then(|k| k.id)
            {
                want |= 1 << id;
            }
        }
        let Ok(net) = net() else { return fail(wsa::ENETDOWN, SOCKET_ERROR) };
        let (r, w) = net.wait(want, 0).unwrap_or((0, 0));
        let mut ready = 0;
        for i in 0..count {
            let p = entry(i);
            let asked = rd16(p, 8) as i16;
            let revents = match sock(rd64(p, 0)) {
                None => POLLNVAL,
                Some(k) => {
                    let now = events_now(k, r, w);
                    let mut e = 0;
                    if now & (FD_READ | FD_ACCEPT) != 0 {
                        e |= POLLRDNORM;
                    }
                    if now & FD_WRITE != 0 {
                        e |= POLLWRNORM;
                    }
                    if now & FD_CLOSE != 0 {
                        e |= if k.reset { POLLERR } else { POLLHUP };
                    }
                    e & (asked | POLLERR | POLLHUP)
                }
            };
            wr16(p, 10, revents as u16);
            if revents != 0 {
                ready += 1;
            }
        }
        let gone = syscall::uptime_ms().saturating_sub(start);
        if ready > 0 || timeout == 0 || (timeout > 0 && gone >= timeout as u64) {
            return ready;
        }
        let slice = if timeout > 0 { (timeout as u64 - gone).min(200) } else { 200 };
        let Some(cap) = crate::net_cap() else { return fail(wsa::ENETDOWN, SOCKET_ERROR) };
        call_out(|| {
            let mut msg = Message::new(net::NET_WAIT);
            msg.data[0] = want;
            msg.data[1] = slice;
            if ipc::call(cap, &mut msg).is_err() {
                syscall::sleep_ms(slice.min(20));
            }
        });
    }
}

/// The bytes of a `WSABUF` array (16 bytes each: ULONG len, CHAR *buf).
fn wsabufs(bufs: u64, count: u32) -> Option<Vec<(u64, usize)>> {
    if bufs == 0 && count > 0 {
        return None;
    }
    let list: Vec<(u64, usize)> = (0..count as u64)
        .map(|i| (rd64(bufs + 16 * i, 8), rd32(bufs + 16 * i, 0) as usize))
        .collect();
    list.iter().all(|&(p, n)| p != 0 || n == 0).then_some(list)
}

fn gather(list: &[(u64, usize)]) -> Vec<u8> {
    let mut v = Vec::with_capacity(list.iter().map(|l| l.1).sum());
    for &(p, n) in list {
        if n > 0 {
            v.extend_from_slice(bytes(p, n));
        }
    }
    v
}

fn scatter(list: &[(u64, usize)], data: &[u8]) {
    let mut at = 0;
    for &(p, n) in list {
        let take = n.min(data.len() - at);
        if take > 0 {
            bytes_mut(p, take).copy_from_slice(&data[at..at + take]);
        }
        at += take;
    }
}

fn store_u32(p: *mut u32, v: u32) {
    if !p.is_null() {
        // SAFETY: the program passes a DWORD to fill.
        unsafe { p.write_unaligned(v) };
    }
}

/// Finishes an `OVERLAPPED` call at once: Internal = 0 (success),
/// InternalHigh = bytes, and its event set.
fn complete(overlapped: u64, n: u32) {
    if overlapped == 0 {
        return;
    }
    crate::aio::store_result(overlapped, 0, n as u64);
    let event = crate::aio::event(overlapped);
    if event != 0 {
        super::synch::SetEvent(event);
    }
}

/// `WSASend` and `WSASendTo`: gathers the buffers and sends them. An
/// overlapped call completes before it returns; completion routines are
/// not supported yet.
#[allow(clippy::too_many_arguments)]
fn wsa_send(
    s: SOCKET,
    bufs: u64,
    count: u32,
    sent: *mut u32,
    flags: u32,
    to: u64,
    to_len: i32,
    overlapped: u64,
    routine: u64,
) -> i32 {
    if routine != 0 {
        return fail(wsa::EOPNOTSUPP, SOCKET_ERROR);
    }
    let Some(list) = wsabufs(bufs, count) else { return fail(wsa::EFAULT, SOCKET_ERROR) };
    let data = gather(&list);
    let n = sendto(s, data.as_ptr() as u64, data.len() as i32, flags as i32, to, to_len);
    if n < 0 {
        return SOCKET_ERROR;
    }
    store_u32(sent, n as u32);
    complete(overlapped, n as u32);
    0
}

extern "win64" fn WSASend(
    s: SOCKET,
    bufs: u64,
    count: u32,
    sent: *mut u32,
    flags: u32,
    overlapped: u64,
    routine: u64,
) -> i32 {
    wsa_send(s, bufs, count, sent, flags, 0, 0, overlapped, routine)
}

#[allow(clippy::too_many_arguments)]
extern "win64" fn WSASendTo(
    s: SOCKET,
    bufs: u64,
    count: u32,
    sent: *mut u32,
    flags: u32,
    to: u64,
    to_len: i32,
    overlapped: u64,
    routine: u64,
) -> i32 {
    wsa_send(s, bufs, count, sent, flags, to, to_len, overlapped, routine)
}

/// `WSARecv` and `WSARecvFrom`: reads once and fills the buffers in
/// order. `flags` is in and out (`MSG_PEEK` in; 0 out).
#[allow(clippy::too_many_arguments)]
fn wsa_recv(
    s: SOCKET,
    bufs: u64,
    count: u32,
    got: *mut u32,
    flags: *mut u32,
    from: u64,
    from_len: *mut i32,
    overlapped: u64,
    routine: u64,
) -> i32 {
    if routine != 0 {
        return fail(wsa::EOPNOTSUPP, SOCKET_ERROR);
    }
    let Some(list) = wsabufs(bufs, count) else { return fail(wsa::EFAULT, SOCKET_ERROR) };
    let total: usize = list.iter().map(|l| l.1).sum();
    let mut data = alloc::vec![0u8; total];
    let f = if flags.is_null() {
        0
    } else {
        // SAFETY: the program passes its flags word.
        unsafe { flags.read_unaligned() }
    };
    let n = recvfrom(s, data.as_mut_ptr() as u64, total as i32, f as i32, from, from_len);
    if n < 0 {
        return SOCKET_ERROR;
    }
    scatter(&list, &data[..n as usize]);
    store_u32(got, n as u32);
    store_u32(flags, 0);
    complete(overlapped, n as u32);
    0
}

extern "win64" fn WSARecv(
    s: SOCKET,
    bufs: u64,
    count: u32,
    got: *mut u32,
    flags: *mut u32,
    overlapped: u64,
    routine: u64,
) -> i32 {
    wsa_recv(s, bufs, count, got, flags, 0, core::ptr::null_mut(), overlapped, routine)
}

#[allow(clippy::too_many_arguments)]
extern "win64" fn WSARecvFrom(
    s: SOCKET,
    bufs: u64,
    count: u32,
    got: *mut u32,
    flags: *mut u32,
    from: u64,
    from_len: *mut i32,
    overlapped: u64,
    routine: u64,
) -> i32 {
    wsa_recv(s, bufs, count, got, flags, from, from_len, overlapped, routine)
}

/// `WSAGetOverlappedResult`: every overlapped call has already finished.
extern "win64" fn WSAGetOverlappedResult(
    _s: SOCKET,
    overlapped: u64,
    bytes_done: *mut u32,
    _wait: i32,
    flags: *mut u32,
) -> i32 {
    if overlapped == 0 {
        return fail(wsa::EFAULT, 0);
    }
    store_u32(bytes_done, crate::aio::result(overlapped).1 as u32);
    store_u32(flags, 0);
    1
}

/// `WSASocketW` and `WSASocketA`: `socket` with Windows Sockets 2 extras.
/// `WSA_FLAG_OVERLAPPED` needs nothing: overlapped calls finish at once.
extern "win64" fn WSASocketW(
    family: i32,
    kind: i32,
    protocol: i32,
    _info: u64,
    _group: u32,
    _flags: u32,
) -> SOCKET {
    socket(family, kind, protocol)
}

extern "win64" fn WSASocketA(
    family: i32,
    kind: i32,
    protocol: i32,
    _info: u64,
    _group: u32,
    _flags: u32,
) -> SOCKET {
    socket(family, kind, protocol)
}

// ---- Byte streams for winrun's HTTP client (WinHTTP, WinINet) --------------------

/// Opens a TCP connection to `host` (a name or a literal address) at
/// `port`, trying each address: netd's socket id, or a Windows Sockets
/// error (`WSAHOST_NOT_FOUND`, `WSAECONNREFUSED`, ...).
pub(super) fn stream_open(host: &str, port: u16, timeout_ms: u64) -> Result<u64, u32> {
    let addrs = match IpAddr::parse(host) {
        Some(a) => alloc::vec![a],
        None => resolve_name(host)?,
    };
    let Some(cap) = crate::net_cap() else { return Err(wsa::ENETDOWN) };
    net()?;
    let mut last = wsa::ECONNREFUSED;
    for ip in addrs {
        match tcp_connect_out(cap, ip, port, timeout_ms) {
            Ok(id) => return Ok(id),
            Err(e) => last = wsa_error(e),
        }
    }
    Err(last)
}

/// Sends all of `data`, waiting outside the lock while netd's buffer is
/// full; `ETIMEDOUT` after `timeout_ms` without progress.
pub(super) fn stream_send(id: u64, data: &[u8], timeout_ms: u64) -> Result<(), i64> {
    let mut done = 0;
    let mut since = syscall::uptime_ms();
    while done < data.len() {
        match net().map_err(|_| net::ENETDOWN)?.tcp_send_some(id, &data[done..])? {
            0 => {
                if syscall::uptime_ms() - since >= timeout_ms {
                    return Err(net::ETIMEDOUT);
                }
                wait_for(id, true, 200);
            }
            n => {
                done += n;
                since = syscall::uptime_ms();
            }
        }
    }
    Ok(())
}

/// Receives what has come (waiting outside the lock until something
/// does); 0 at the end of the stream.
pub(super) fn stream_recv(id: u64, out: &mut [u8], timeout_ms: u64) -> Result<usize, i64> {
    let start = syscall::uptime_ms();
    loop {
        match net().map_err(|_| net::ENETDOWN)?.tcp_recv_now(id, out) {
            Err(EAGAIN) => {
                if syscall::uptime_ms() - start >= timeout_ms {
                    return Err(net::ETIMEDOUT);
                }
                wait_for(id, false, 200);
            }
            r => return r,
        }
    }
}

pub(super) fn stream_close(id: u64) {
    if let Ok(n) = net() {
        n.tcp_close(id);
    }
}

// ---- Byte order and address text -------------------------------------------------------

extern "win64" fn htons(v: u16) -> u16 {
    v.to_be()
}

extern "win64" fn ntohs(v: u16) -> u16 {
    u16::from_be(v)
}

extern "win64" fn htonl(v: u32) -> u32 {
    v.to_be()
}

extern "win64" fn ntohl(v: u32) -> u32 {
    u32::from_be(v)
}

/// `inet_addr`: dotted decimal to an address in network order;
/// `INADDR_NONE` for anything else.
extern "win64" fn inet_addr(text: u64) -> u32 {
    cstr(text).and_then(|t| Ipv4::parse(&t)).map_or(u32::MAX, |a| a.0.to_be())
}

extern "win64" fn inet_ntoa(addr: u32) -> u64 {
    let st = state();
    if st.ntoa == 0 {
        st.ntoa = HEAP.alloc(16) as u64;
        if st.ntoa == 0 {
            return 0;
        }
    }
    let text = alloc::format!("{}", Ipv4(u32::from_be(addr)));
    put_str(st.ntoa, 16, &text, false);
    st.ntoa
}

fn pton(family: i32, text: Option<String>, out: u64) -> i32 {
    let Some(text) = text else { return fail(wsa::EFAULT, -1) };
    if out == 0 {
        return fail(wsa::EFAULT, -1);
    }
    match family {
        AF_INET => match Ipv4::parse(&text) {
            Some(a) => {
                wr32(out, 0, a.0.to_be());
                1
            }
            None => 0,
        },
        AF_INET6 => match IpAddr::parse(&text) {
            Some(IpAddr::V6(v6)) => {
                bytes_mut(out, 16).copy_from_slice(&v6.0);
                1
            }
            Some(IpAddr::V4(_)) | None => 0,
        },
        _ => fail(wsa::EAFNOSUPPORT, -1),
    }
}

extern "win64" fn inet_pton(family: i32, text: u64, out: u64) -> i32 {
    pton(family, cstr(text), out)
}

extern "win64" fn InetPtonW(family: i32, text: u64, out: u64) -> i32 {
    pton(family, wstr(text), out)
}

fn ntop(family: i32, addr: u64, out: u64, size: usize, wide: bool) -> u64 {
    if addr == 0 {
        return fail(wsa::EFAULT, 0);
    }
    let ip = match family {
        AF_INET => IpAddr::V4(Ipv4(u32::from_be(rd32(addr, 0)))),
        AF_INET6 => {
            let mut a = [0u8; 16];
            a.copy_from_slice(bytes(addr, 16));
            IpAddr::V6(Ipv6(a))
        }
        _ => return fail(wsa::EAFNOSUPPORT, 0),
    };
    if put_str(out, size, &text_of(ip), wide) { out } else { fail(wsa::EINVAL, 0) }
}

extern "win64" fn inet_ntop(family: i32, addr: u64, out: u64, size: usize) -> u64 {
    ntop(family, addr, out, size, false)
}

extern "win64" fn InetNtopW(family: i32, addr: u64, out: u64, size: usize) -> u64 {
    ntop(family, addr, out, size, true)
}

// ---- Names -----------------------------------------------------------------------------

/// The host's own name: the computer name, in lower case.
fn host_name() -> String {
    crate::env::COMPUTER_NAME.to_ascii_lowercase()
}

extern "win64" fn gethostname(out: u64, size: i32) -> i32 {
    if !started() {
        return fail(wsa::NOTINITIALISED, SOCKET_ERROR);
    }
    if size < 0 || !put_str(out, size as usize, &host_name(), false) {
        return fail(wsa::EFAULT, SOCKET_ERROR);
    }
    0
}

/// The addresses of `name`, both families, through netd's resolver. The
/// host's own name and "localhost" are answered here.
fn resolve_name(name: &str) -> Result<Vec<IpAddr>, u32> {
    if name.eq_ignore_ascii_case("localhost") {
        return Ok(alloc::vec![IpAddr::V4(Ipv4::new(127, 0, 0, 1))]);
    }
    let net = net()?;
    if name.eq_ignore_ascii_case(&host_name()) {
        return match net.config() {
            Ok(Some(c)) => Ok(alloc::vec![IpAddr::V4(c.address)]),
            _ => Ok(alloc::vec![IpAddr::V4(Ipv4::new(127, 0, 0, 1))]),
        };
    }
    // Names under the reserved "test" domain (RFC 6761) go to the test
    // network's DNS server, as in the browser; everything else to the
    // one from DHCP. The resolver waits for DNS with the lock held: the
    // shared buffer carries the name and the answer.
    let lower = name.to_ascii_lowercase();
    // Names under "invalid" never exist (RFC 6761, section 6.4).
    if lower == "invalid" || lower.ends_with(".invalid") {
        return Err(wsa::HOST_NOT_FOUND);
    }
    let test = lower == "test" || lower.ends_with(".test");
    let dns = test.then_some((Ipv4::new(10, 0, 2, 2), 5353));
    match net.resolve_all(name, dns) {
        Ok(a) if a.len > 0 => Ok(a.as_slice().to_vec()),
        Ok(_) => Err(wsa::NO_DATA),
        Err(e) => Err(if e == net::ETIMEDOUT { wsa::HOST_NOT_FOUND } else { wsa_error(e) }),
    }
}

/// `gethostbyname`: IPv4 addresses only, in one `hostent` per process.
extern "win64" fn gethostbyname(name: u64) -> u64 {
    if !started() {
        return fail(wsa::NOTINITIALISED, 0);
    }
    let Some(name) = cstr(name) else { return fail(wsa::EFAULT, 0) };
    let list = match resolve_name(&name) {
        Ok(l) => l,
        Err(e) => return fail(e, 0),
    };
    let v4: Vec<u32> = list
        .iter()
        .filter_map(|a| if let IpAddr::V4(v) = a { Some(v.0) } else { None })
        .take(8)
        .collect();
    if v4.is_empty() {
        return fail(wsa::NO_DATA, 0);
    }
    let st = state();
    // hostent (32 bytes), alias list (8), address list (9 x 8), addresses
    // (8 x 4), the name (256).
    const SIZE: u64 = 32 + 8 + 72 + 32 + 256;
    if st.hostent == 0 {
        st.hostent = HEAP.alloc(SIZE) as u64;
        if st.hostent == 0 {
            return fail(wsa::ENOBUFS, 0);
        }
    }
    let h = st.hostent;
    bytes_mut(h, SIZE as usize).fill(0);
    let (aliases, addr_list, addrs, name_at) = (h + 32, h + 40, h + 112, h + 144);
    put_str(name_at, 256, &name[..name.len().min(255)], false);
    wr64(h, 0, name_at);
    wr64(h, 8, aliases);
    wr16(h, 16, AF_INET as u16);
    wr16(h, 18, 4);
    wr64(h, 24, addr_list);
    for (i, a) in v4.iter().enumerate() {
        wr32(addrs, 4 * i as u64, a.to_be());
        wr64(addr_list, 8 * i as u64, addrs + 4 * i as u64);
    }
    h
}

/// A port from a service name or number ("80", "http").
fn service_port(text: &str) -> Option<u16> {
    if let Ok(p) = text.parse::<u16>() {
        return Some(p);
    }
    let known = [
        ("ftp", 21),
        ("ssh", 22),
        ("telnet", 23),
        ("smtp", 25),
        ("domain", 53),
        ("http", 80),
        ("pop3", 110),
        ("ntp", 123),
        ("imap", 143),
        ("https", 443),
    ];
    known.iter().find(|(n, _)| text.eq_ignore_ascii_case(n)).map(|(_, p)| *p)
}

/// `getaddrinfo` for both character widths: a chain of `addrinfo`
/// blocks, each holding its address and (on the first) the canonical
/// name, freed together by `freeaddrinfo`.
fn addrinfo(
    node: Option<String>,
    service: Option<String>,
    hints: u64,
    out: *mut u64,
    wide: bool,
) -> i32 {
    if out.is_null() || (node.is_none() && service.is_none()) {
        return wsa::HOST_NOT_FOUND as i32;
    }
    if !started() {
        return wsa::NOTINITIALISED as i32;
    }
    let (flags, family, socktype, protocol) = if hints != 0 {
        (
            rd32(hints, 0) as i32,
            rd32(hints, 4) as i32,
            rd32(hints, 8) as i32,
            rd32(hints, 12) as i32,
        )
    } else {
        (0, AF_UNSPEC, 0, 0)
    };
    if !matches!(family, AF_UNSPEC | AF_INET | AF_INET6) {
        return wsa::EAFNOSUPPORT as i32;
    }
    if !matches!(socktype, 0 | SOCK_STREAM | SOCK_DGRAM) {
        return wsa::ESOCKTNOSUPPORT as i32;
    }
    let port = match &service {
        Some(s) => match service_port(s) {
            Some(p) => p,
            None => return wsa::HOST_NOT_FOUND as i32,
        },
        None => 0,
    };
    let addrs: Vec<IpAddr> = match &node {
        None if flags & AI_PASSIVE != 0 => {
            alloc::vec![unspecified(if family == AF_INET6 { AF_INET6 } else { AF_INET })]
        }
        None => alloc::vec![IpAddr::V4(Ipv4::new(127, 0, 0, 1))],
        Some(n) => match IpAddr::parse(n) {
            Some(a) => alloc::vec![a],
            None if flags & AI_NUMERICHOST != 0 => return wsa::HOST_NOT_FOUND as i32,
            None => match resolve_name(n) {
                Ok(l) => l,
                Err(e) => return e as i32,
            },
        },
    };
    let addrs: Vec<IpAddr> = addrs
        .into_iter()
        .filter(|a| match family {
            AF_INET => matches!(a, IpAddr::V4(_)),
            AF_INET6 => matches!(a, IpAddr::V6(_)),
            _ => true,
        })
        .collect();
    if addrs.is_empty() {
        return wsa::NO_DATA as i32;
    }
    let kinds: &[(i32, i32)] = match socktype {
        SOCK_STREAM => &[(SOCK_STREAM, IPPROTO_TCP)],
        SOCK_DGRAM => &[(SOCK_DGRAM, IPPROTO_UDP)],
        _ => &[(SOCK_STREAM, IPPROTO_TCP), (SOCK_DGRAM, IPPROTO_UDP)],
    };
    let canon = (flags & AI_CANONNAME != 0).then(|| node.clone().unwrap_or_default());
    // Each block: addrinfo (48), sockaddr (28, rounded to 32), then the
    // canonical name on the first.
    let mut first = 0u64;
    let mut prev = 0u64;
    for a in &addrs {
        for &(st, pr) in kinds.iter().filter(|k| protocol == 0 || k.1 == protocol) {
            let name_size = match (&canon, first) {
                (Some(c), 0) => (c.len() + 1) * if wide { 2 } else { 1 },
                _ => 0,
            };
            let block = HEAP.alloc(80 + name_size as u64) as u64;
            if block == 0 {
                free_chain(first);
                return wsa::ENOBUFS as i32;
            }
            bytes_mut(block, 80).fill(0);
            let fam = if matches!(a, IpAddr::V6(_)) { AF_INET6 } else { AF_INET };
            let mut len = 32i32;
            write_addr(block + 48, &mut len, fam, (*a, port));
            wr32(block, 0, flags as u32);
            wr32(block, 4, fam as u32);
            wr32(block, 8, st as u32);
            wr32(block, 12, pr as u32);
            wr64(block, 16, len as u64);
            wr64(block, 32, block + 48);
            if name_size > 0 {
                put_str(block + 80, name_size, canon.as_deref().unwrap_or(""), wide);
                wr64(block, 24, block + 80);
            }
            if prev == 0 {
                first = block;
            } else {
                wr64(prev, 40, block);
            }
            prev = block;
        }
    }
    // SAFETY: checked non-null above; the program's result pointer.
    unsafe { out.write_unaligned(first) };
    0
}

fn free_chain(mut p: u64) {
    while p != 0 {
        let next = rd64(p, 40);
        HEAP.free(p as *mut u8);
        p = next;
    }
}

extern "win64" fn getaddrinfo(node: u64, service: u64, hints: u64, out: *mut u64) -> i32 {
    let r = addrinfo(cstr(node), cstr(service), hints, out, false);
    set_last_error(r as u32);
    r
}

extern "win64" fn GetAddrInfoW(node: u64, service: u64, hints: u64, out: *mut u64) -> i32 {
    let r = addrinfo(wstr(node), wstr(service), hints, out, true);
    set_last_error(r as u32);
    r
}

extern "win64" fn freeaddrinfo(p: u64) {
    free_chain(p);
}

extern "win64" fn FreeAddrInfoW(p: u64) {
    free_chain(p);
}

/// `getnameinfo`: numeric answers, and the name for addresses it can
/// tell (the host itself and localhost); no reverse DNS yet.
extern "win64" fn getnameinfo(
    addr: u64,
    len: i32,
    host: u64,
    host_size: u32,
    serv: u64,
    serv_size: u32,
    flags: i32,
) -> i32 {
    let Some((ip, port)) = read_addr(addr, len) else { return wsa::EAFNOSUPPORT as i32 };
    if host != 0 {
        let name = if flags & NI_NUMERICHOST == 0 && ip == IpAddr::V4(Ipv4::new(127, 0, 0, 1)) {
            String::from("localhost")
        } else {
            text_of(ip)
        };
        if !put_str(host, host_size as usize, &name, false) {
            return wsa::EFAULT as i32;
        }
    }
    if serv != 0 && !put_str(serv, serv_size as usize, &alloc::format!("{port}"), false) {
        return wsa::EFAULT as i32;
    }
    0
}

// ---- ADDRINFOEXW, protocols, name services ---------------------------------

// ADDRINFOEXW on x64: the four ints of ADDRINFOW (0..16), ai_addrlen (16),
// ai_canonname (24), ai_addr (32), ai_blob (40), ai_bufferlength (48),
// ai_provider (56), ai_next (64): 72 bytes. Each node made here carries its
// address (32 bytes) and name after it.
const ADDRINFOEX_SIZE: u64 = 72;

/// Copies an ADDRINFOW chain into ADDRINFOEXW nodes.
fn to_ex(mut w: u64) -> Result<u64, i32> {
    let (mut first, mut prev) = (0u64, 0u64);
    while w != 0 {
        let canon = rd64(w, 24);
        let name = if canon != 0 { crate::user::read_text(canon, true) } else { String::new() };
        let name_size = if canon != 0 { (name.encode_utf16().count() + 1) * 2 } else { 0 };
        let block = HEAP.alloc(ADDRINFOEX_SIZE + 32 + name_size as u64) as u64;
        if block == 0 {
            free_ex(first);
            return Err(wsa::ENOBUFS as i32);
        }
        bytes_mut(block, (ADDRINFOEX_SIZE + 32) as usize).fill(0);
        bytes_mut(block, 16).copy_from_slice(bytes_mut(w, 16));
        let len = rd64(w, 16).min(32);
        wr64(block, 16, len);
        bytes_mut(block + ADDRINFOEX_SIZE, len as usize)
            .copy_from_slice(bytes_mut(rd64(w, 32), len as usize));
        wr64(block, 32, block + ADDRINFOEX_SIZE);
        if name_size > 0 {
            put_str(block + ADDRINFOEX_SIZE + 32, name_size / 2, &name, true);
            wr64(block, 24, block + ADDRINFOEX_SIZE + 32);
        }
        if prev == 0 {
            first = block;
        } else {
            wr64(prev, 64, block);
        }
        prev = block;
        w = rd64(w, 40);
    }
    Ok(first)
}

fn free_ex(mut p: u64) {
    while p != 0 {
        let next = rd64(p, 64);
        HEAP.free(p as *mut u8);
        p = next;
    }
}

extern "win64" fn FreeAddrInfoExW(p: u64) {
    free_ex(p);
}

/// Resolves at once, also when asked to overlap: the result is ready on
/// return, the OVERLAPPED's event is set, and the call returns 0.
#[allow(clippy::too_many_arguments)]
extern "win64" fn GetAddrInfoExW(
    name: u64,
    service: u64,
    _namespace: u32,
    _provider: u64,
    hints: u64,
    out: *mut u64,
    _timeout: u64,
    overlapped: u64,
    _completion: u64,
    handle: *mut u64,
) -> i32 {
    if out.is_null() {
        return wsa::EFAULT as i32;
    }
    // The first 16 bytes of ADDRINFOEXW are those of ADDRINFOW.
    let mut w_hints = [0u8; 48];
    if hints != 0 {
        w_hints[..16].copy_from_slice(bytes_mut(hints, 16));
    }
    let mut chain = 0u64;
    let hints_ptr = if hints != 0 { w_hints.as_mut_ptr() as u64 } else { 0 };
    let r = addrinfo(wstr(name), wstr(service), hints_ptr, &mut chain, true);
    if r != 0 {
        set_last_error(r as u32);
        return r;
    }
    let ex = to_ex(chain);
    free_chain(chain);
    match ex {
        Ok(first) => {
            // SAFETY: checked non-null above.
            unsafe { out.write_unaligned(first) };
            if !handle.is_null() {
                // SAFETY: the program's cancel handle.
                unsafe { handle.write_unaligned(0) };
            }
            if overlapped != 0 {
                let event = rd64(overlapped, 24);
                if event != 0 {
                    super::synch::SetEvent(event);
                }
            }
            0
        }
        Err(e) => {
            set_last_error(e as u32);
            e
        }
    }
}

/// Lookups end before they could be cancelled.
extern "win64" fn GetAddrInfoExCancel(_handle: *mut u64) -> i32 {
    6 // WSA_INVALID_HANDLE
}

/// Sockets do not move between processes yet.
extern "win64" fn WSADuplicateSocketW(_s: SOCKET, _pid: u32, _info: u64) -> i32 {
    fail(wsa::EOPNOTSUPP, SOCKET_ERROR)
}

const PROTOCOL_INFO_SIZE: usize = 628;

/// `WSCEnumProtocols`: the transports `WSAEnumProtocolsW` lists, with the
/// error in `errno` instead of the thread's last error.
extern "win64" fn WSCEnumProtocols(
    protocols: *const i32,
    buf: u64,
    len: *mut u32,
    errno: *mut i32,
) -> i32 {
    let n = WSAEnumProtocolsW(protocols, buf, len);
    if n == SOCKET_ERROR && !errno.is_null() {
        // SAFETY: the program passed a pointer to an int.
        unsafe { errno.write_unaligned(crate::process::last_error() as i32) };
    }
    n
}

/// The transports are winrun's own, not provider DLLs on disk.
extern "win64" fn WSCGetProviderPath(_id: u64, _path: u64, _len: *mut i32, errno: *mut i32) -> i32 {
    if !errno.is_null() {
        // SAFETY: the program passed a pointer to an int.
        unsafe { errno.write_unaligned(wsa::EINVAL as i32) };
    }
    SOCKET_ERROR
}

/// Name resolution is winrun's own (DNS through netd); no name space
/// provider is installed.
extern "win64" fn WSAEnumNameSpaceProvidersW(len: *mut u32, _buf: u64) -> i32 {
    if !len.is_null() {
        // SAFETY: the program passed a pointer to a DWORD.
        unsafe { len.write_unaligned(0) };
    }
    0
}

/// The four transports: TCP and UDP over IPv4 and IPv6.
extern "win64" fn WSAEnumProtocolsW(protocols: *const i32, buf: u64, len: *mut u32) -> i32 {
    if len.is_null() {
        return fail(wsa::EFAULT, SOCKET_ERROR);
    }
    let all = [
        (AF_INET, SOCK_STREAM, IPPROTO_TCP, "MSAFD Tcpip [TCP/IP]"),
        (AF_INET, SOCK_DGRAM, 17, "MSAFD Tcpip [UDP/IP]"),
        (AF_INET6, SOCK_STREAM, IPPROTO_TCP, "MSAFD Tcpip [TCP/IPv6]"),
        (AF_INET6, SOCK_DGRAM, 17, "MSAFD Tcpip [UDP/IPv6]"),
    ];
    let wanted = |p: i32| {
        if protocols.is_null() {
            return true;
        }
        let mut i = 0;
        loop {
            // SAFETY: the program's zero-terminated array of protocols.
            let q = unsafe { protocols.add(i).read_unaligned() };
            if q == 0 {
                return false;
            }
            if q == p {
                return true;
            }
            i += 1;
        }
    };
    let list: Vec<_> = all.iter().filter(|e| wanted(e.2)).collect();
    let need = (list.len() * PROTOCOL_INFO_SIZE) as u32;
    // SAFETY: the program's size.
    let room = unsafe { len.read_unaligned() };
    if buf == 0 || room < need {
        // SAFETY: as above.
        unsafe { len.write_unaligned(need) };
        return fail(wsa::ENOBUFS, SOCKET_ERROR);
    }
    for (i, &&(family, kind, protocol, label)) in list.iter().enumerate() {
        let p = buf + (i * PROTOCOL_INFO_SIZE) as u64;
        bytes_mut(p, PROTOCOL_INFO_SIZE).fill(0);
        wr32(p, 36, 1001 + i as u32); // dwCatalogEntryId
        wr32(p, 40, 1); // ProtocolChain.ChainLen: a base protocol
        wr32(p, 72, 2); // iVersion
        wr32(p, 76, family as u32);
        wr32(p, 80, if family == AF_INET6 { 28 } else { 16 });
        wr32(p, 84, if family == AF_INET6 { 28 } else { 16 });
        wr32(p, 88, kind as u32);
        wr32(p, 92, protocol as u32);
        wr32(p, 108, if kind == SOCK_STREAM { 0 } else { 65467 });
        put_str(p + 116, 256, label, true);
    }
    list.len() as i32
}

const FIONBIO_IOCTL: u32 = 0x8004_667E;
const SIO_KEEPALIVE_VALS: u32 = 0x9800_0004;

/// FIONBIO, and keep-alive settings (accepted; TCP keep-alive is the
/// stack's own); other controls are not supported.
#[allow(clippy::too_many_arguments)]
extern "win64" fn WSAIoctl(
    s: SOCKET,
    code: u32,
    input: u64,
    in_len: u32,
    _output: u64,
    _out_len: u32,
    returned: *mut u32,
    _overlapped: u64,
    _completion: u64,
) -> i32 {
    if !returned.is_null() {
        // SAFETY: the program's count.
        unsafe { returned.write_unaligned(0) };
    }
    match code {
        FIONBIO_IOCTL if input != 0 && in_len >= 4 => ioctlsocket(s, FIONBIO, input as *mut u32),
        SIO_KEEPALIVE_VALS if sock(s).is_some() => 0,
        _ if sock(s).is_none() => fail(wsa::ENOTSOCK, SOCKET_ERROR),
        _ => fail(wsa::EOPNOTSUPP, SOCKET_ERROR),
    }
}

const WSASERVICE_NOT_FOUND: u32 = 10108;
const WSA_E_NO_MORE: u32 = 10110;

/// No name-service providers (network location awareness): every
/// lookup finds nothing.
extern "win64" fn WSALookupServiceBeginW(_query: u64, _flags: u32, _handle: *mut u64) -> i32 {
    fail(WSASERVICE_NOT_FOUND, SOCKET_ERROR)
}

extern "win64" fn WSALookupServiceNextW(
    _handle: u64,
    _flags: u32,
    _len: *mut u32,
    _results: u64,
) -> i32 {
    fail(WSA_E_NO_MORE, SOCKET_ERROR)
}

extern "win64" fn WSALookupServiceEnd(_handle: u64) -> i32 {
    0
}

extern "win64" fn WSASetServiceW(_info: u64, _op: u32, _flags: u32) -> i32 {
    fail(wsa::EOPNOTSUPP, SOCKET_ERROR)
}
