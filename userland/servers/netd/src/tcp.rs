//! TCP, client side (RFC 9293), kept small: active open, in-order receive,
//! go-back-N retransmission with an exponential timeout, orderly close.

use crate::wire::*;
use crate::{PROTO_TCP, Pending, Stack, reply_err, reply_ok};
use libfoddi::net::{ECONNREFUSED, ETIMEDOUT};
use libfoddi::syscall::{EBADF, EINVAL, ENOMEM, EPIPE};

const MAX_SOCKETS: usize = 8;
const BUF: usize = 16 * 1024;
const MSS: usize = 1460;
const HEADER: usize = 20;
const RTO_START: u64 = 500;
const RTO_MAX: u64 = 8000;
const MAX_RETRIES: u32 = 8;

const FIN: u8 = 0x01;
const SYN: u8 = 0x02;
const RST: u8 = 0x04;
const PSH: u8 = 0x08;
const ACK: u8 = 0x10;

#[derive(Clone, Copy, PartialEq, Debug)]
enum State {
    Closed,
    SynSent,
    Established,
    FinWait1,
    FinWait2,
    CloseWait,
    LastAck,
}

/// A receive call waiting for data.
#[derive(Clone, Copy)]
struct Waiting {
    pending: Pending,
    max: usize,
    buf: *mut u8,
    buf_len: usize,
}

struct Socket {
    state: State,
    owner: u64,
    local_port: u16,
    remote_ip: u32,
    remote_port: u16,
    iss: u32,
    /// Oldest unacknowledged sequence number.
    snd_una: u32,
    /// Next sequence number to send.
    snd_nxt: u32,
    snd_wnd: u32,
    rcv_nxt: u32,
    /// Unacknowledged and unsent data; `tx[0]` has sequence `tx_seq`.
    tx: [u8; BUF],
    tx_len: usize,
    tx_seq: u32,
    /// Received data not yet read by the client (a ring).
    rx: [u8; BUF],
    rx_start: usize,
    rx_len: usize,
    fin_received: bool,
    close_requested: bool,
    fin_sent: bool,
    fin_seq: u32,
    rto: u64,
    retransmit_at: u64,
    retries: u32,
    connect: Option<Pending>,
    waiting: Option<Waiting>,
}

impl Socket {
    const fn new() -> Socket {
        Socket {
            state: State::Closed,
            owner: 0,
            local_port: 0,
            remote_ip: 0,
            remote_port: 0,
            iss: 0,
            snd_una: 0,
            snd_nxt: 0,
            snd_wnd: 0,
            rcv_nxt: 0,
            tx: [0; BUF],
            tx_len: 0,
            tx_seq: 0,
            rx: [0; BUF],
            rx_start: 0,
            rx_len: 0,
            fin_received: false,
            close_requested: false,
            fin_sent: false,
            fin_seq: 0,
            rto: RTO_START,
            retransmit_at: 0,
            retries: 0,
            connect: None,
            waiting: None,
        }
    }

    fn window(&self) -> u16 {
        (BUF - self.rx_len).min(u16::MAX as usize) as u16
    }

    /// Bytes sent but not yet acknowledged (counting SYN and FIN).
    fn in_flight(&self) -> u32 {
        self.snd_nxt.wrapping_sub(self.snd_una)
    }
}

pub struct Sockets {
    list: [Socket; MAX_SOCKETS],
}

impl Sockets {
    pub const fn new() -> Sockets {
        Sockets { list: [const { Socket::new() }; MAX_SOCKETS] }
    }
}

/// Sends one segment of socket `i`.
fn segment(st: &mut Stack, i: usize, seq: u32, flags: u8, data_from: usize, data_len: usize) {
    let s = &st.tcp.list[i];
    let mut p = [0u8; HEADER + MSS];
    put16(&mut p, 0, s.local_port);
    put16(&mut p, 2, s.remote_port);
    put32(&mut p, 4, seq);
    put32(&mut p, 8, if flags & ACK != 0 { s.rcv_nxt } else { 0 });
    p[12] = 5 << 4;
    p[13] = flags;
    put16(&mut p, 14, s.window());
    p[HEADER..HEADER + data_len].copy_from_slice(&s.tx[data_from..data_from + data_len]);
    let len = HEADER + data_len;
    let c = finish(sum(pseudo(st.ip, s.remote_ip, PROTO_TCP, len), &p[..len]));
    put16(&mut p, 16, c);
    let dst = s.remote_ip;
    st.send_ip(dst, PROTO_TCP, &p[..len]);
}

fn send_ack(st: &mut Stack, i: usize) {
    let seq = st.tcp.list[i].snd_nxt;
    segment(st, i, seq, ACK, 0, 0);
}

/// Sends what the window allows: SYN, new data, FIN.
fn output(st: &mut Stack, i: usize, now: u64) {
    let s = &st.tcp.list[i];
    if s.state == State::SynSent {
        if s.snd_nxt == s.iss {
            let iss = s.iss;
            segment(st, i, iss, SYN, 0, 0);
            st.tcp.list[i].snd_nxt = iss.wrapping_add(1);
        }
    } else {
        loop {
            let s = &st.tcp.list[i];
            let offset = s.snd_nxt.wrapping_sub(s.tx_seq) as usize;
            if s.fin_sent || offset >= s.tx_len {
                break;
            }
            let window = (s.snd_wnd.max(1) as usize).min(8 * MSS);
            let room = window.saturating_sub(s.in_flight() as usize);
            let n = (s.tx_len - offset).min(MSS).min(room);
            if n == 0 {
                break;
            }
            let seq = s.snd_nxt;
            segment(st, i, seq, ACK | PSH, offset, n);
            st.tcp.list[i].snd_nxt = seq.wrapping_add(n as u32);
        }
        let s = &st.tcp.list[i];
        let all_sent = s.snd_nxt == s.tx_seq.wrapping_add(s.tx_len as u32);
        if s.close_requested && !s.fin_sent && all_sent {
            let seq = s.snd_nxt;
            segment(st, i, seq, FIN | ACK, 0, 0);
            let s = &mut st.tcp.list[i];
            s.fin_sent = true;
            s.fin_seq = seq;
            s.snd_nxt = seq.wrapping_add(1);
            s.state = if s.state == State::CloseWait { State::LastAck } else { State::FinWait1 };
        }
    }
    let s = &mut st.tcp.list[i];
    if s.in_flight() > 0 && s.retransmit_at == 0 {
        s.retransmit_at = now + s.rto;
    }
}

fn release(st: &mut Stack, i: usize, error: i64) {
    let s = &mut st.tcp.list[i];
    if let Some(p) = s.connect.take() {
        reply_err(p, error);
    }
    if let Some(w) = s.waiting.take() {
        if error == 0 { reply_ok(w.pending, &[0]) } else { reply_err(w.pending, error) }
    }
    s.state = State::Closed;
}

/// Completes a waiting receive if data (or the end of the stream) is there.
fn deliver(st: &mut Stack, i: usize) {
    let s = &mut st.tcp.list[i];
    let Some(w) = s.waiting else { return };
    if s.rx_len == 0 && !s.fin_received && s.state != State::Closed {
        return;
    }
    s.waiting = None;
    let n = s.rx_len.min(w.max).min(w.buf_len);
    // SAFETY: `buf` is the client's shared buffer, mapped for the life of
    // netd; `n` is within its length.
    let out = unsafe { core::slice::from_raw_parts_mut(w.buf, n) };
    for (k, b) in out.iter_mut().enumerate() {
        *b = s.rx[(s.rx_start + k) % BUF];
    }
    let before = s.window() as usize;
    s.rx_start = (s.rx_start + n) % BUF;
    s.rx_len -= n;
    reply_ok(w.pending, &[n as u64]);
    // Tell the peer there is room again once the window has grown past two
    // segments: senders avoid sending into a small window ("silly window
    // syndrome") and would otherwise wait for their persist timer.
    let after = s.window() as usize;
    if before < 2 * MSS && after >= 2 * MSS && s.state != State::Closed {
        send_ack(st, i);
    }
}

/// True when a segment between these ports belongs to a connection this
/// computer has: the firewall lets those through.
pub fn owns(st: &Stack, src: u32, sport: u16, dport: u16) -> bool {
    st.tcp.list.iter().any(|s| {
        s.state != State::Closed
            && s.local_port == dport
            && s.remote_port == sport
            && s.remote_ip == src
    })
}

pub fn input(st: &mut Stack, src: u32, dst: u32, seg: &[u8]) {
    if seg.len() < HEADER {
        return;
    }
    if finish(sum(pseudo(src, dst, PROTO_TCP, seg.len()), seg)) != 0 {
        return;
    }
    let (sport, dport) = (be16(seg, 0), be16(seg, 2));
    let (seq, ack) = (be32(seg, 4), be32(seg, 8));
    let off = ((seg[12] >> 4) as usize * 4).clamp(HEADER, seg.len());
    let flags = seg[13];
    let window = be16(seg, 14) as u32;
    let data = &seg[off..];
    let Some(i) = st.tcp.list.iter().position(|s| {
        s.state != State::Closed
            && s.local_port == dport
            && s.remote_port == sport
            && s.remote_ip == src
    }) else {
        return;
    };
    let now = libfoddi::syscall::uptime_ms();
    if flags & RST != 0 {
        let refused = st.tcp.list[i].state == State::SynSent;
        release(st, i, if refused { ECONNREFUSED } else { EPIPE });
        return;
    }
    if st.tcp.list[i].state == State::SynSent {
        let s = &mut st.tcp.list[i];
        if flags & (SYN | ACK) == SYN | ACK && ack == s.iss.wrapping_add(1) {
            s.rcv_nxt = seq.wrapping_add(1);
            s.snd_una = ack;
            s.snd_wnd = window;
            s.tx_seq = ack;
            s.state = State::Established;
            s.retransmit_at = 0;
            s.retries = 0;
            s.rto = RTO_START;
            if let Some(p) = s.connect.take() {
                reply_ok(p, &[i as u64]);
            }
            send_ack(st, i);
            output(st, i, now);
        }
        return;
    }

    // Acknowledgements.
    if flags & ACK != 0 {
        let s = &mut st.tcp.list[i];
        if seq_lt(s.snd_una, ack) && seq_le(ack, s.snd_nxt) {
            let data_acked = (ack.wrapping_sub(s.tx_seq) as usize).min(s.tx_len);
            s.tx.copy_within(data_acked..s.tx_len, 0);
            s.tx_len -= data_acked;
            s.tx_seq = s.tx_seq.wrapping_add(data_acked as u32);
            s.snd_una = ack;
            s.retries = 0;
            s.rto = RTO_START;
            s.retransmit_at = if s.in_flight() > 0 { now + s.rto } else { 0 };
            if s.fin_sent && ack == s.fin_seq.wrapping_add(1) {
                match s.state {
                    State::FinWait1 => s.state = State::FinWait2,
                    State::LastAck => {
                        release(st, i, 0);
                        return;
                    }
                    _ => {}
                }
            }
        }
        st.tcp.list[i].snd_wnd = window;
    }

    // Data, in order only.
    let mut must_ack = false;
    let s = &mut st.tcp.list[i];
    let mut accepted_all = true;
    if !data.is_empty() {
        must_ack = true;
        if seq == s.rcv_nxt {
            let n = data.len().min(BUF - s.rx_len);
            for (k, &b) in data[..n].iter().enumerate() {
                s.rx[(s.rx_start + s.rx_len + k) % BUF] = b;
            }
            s.rx_len += n;
            s.rcv_nxt = s.rcv_nxt.wrapping_add(n as u32);
            accepted_all = n == data.len();
        } else {
            accepted_all = false;
        }
    }
    if flags & FIN != 0 && accepted_all && seq.wrapping_add(data.len() as u32) == s.rcv_nxt {
        s.rcv_nxt = s.rcv_nxt.wrapping_add(1);
        s.fin_received = true;
        must_ack = true;
        match s.state {
            State::Established => s.state = State::CloseWait,
            State::FinWait2 | State::FinWait1 => {
                send_ack(st, i);
                deliver(st, i);
                release(st, i, 0);
                return;
            }
            _ => {}
        }
    }
    if must_ack {
        send_ack(st, i);
    }
    deliver(st, i);
    output(st, i, now);
}

pub fn tick(st: &mut Stack, now: u64) {
    for i in 0..MAX_SOCKETS {
        let s = &mut st.tcp.list[i];
        if s.state == State::Closed || s.retransmit_at == 0 || now < s.retransmit_at {
            continue;
        }
        s.retries += 1;
        if s.retries > MAX_RETRIES {
            release(st, i, ETIMEDOUT);
            continue;
        }
        // Go back: resend everything from the oldest unacknowledged byte.
        s.rto = (s.rto * 2).min(RTO_MAX);
        s.retransmit_at = 0;
        s.snd_nxt = s.snd_una;
        if s.fin_sent && s.snd_una == s.fin_seq {
            s.fin_sent = false;
            if s.state == State::FinWait1 {
                s.state = State::Established;
            } else if s.state == State::LastAck {
                s.state = State::CloseWait;
            }
        }
        output(st, i, now);
    }
}

pub fn connect(st: &mut Stack, pending: Pending, ip: u32, port: u16) {
    let Some(i) = st.tcp.list.iter().position(|s| s.state == State::Closed) else {
        return reply_err(pending, ENOMEM);
    };
    if ip == 0 || port == 0 {
        return reply_err(pending, EINVAL);
    }
    // An unpredictable local port and initial sequence number (RFC 6056,
    // RFC 6528): someone who cannot see the connection must not be able
    // to guess them and slip segments into it.
    let mut r = [0u8; 6];
    libfoddi::syscall::random(&mut r);
    let mut local_port = 49152 + u16::from_le_bytes([r[0], r[1]]) % 16384;
    while st.tcp.list.iter().any(|s| s.state != State::Closed && s.local_port == local_port) {
        local_port = if local_port == 65535 { 49152 } else { local_port + 1 };
    }
    let now = libfoddi::syscall::uptime_ms();
    let iss = u32::from_le_bytes([r[2], r[3], r[4], r[5]]);
    let s = &mut st.tcp.list[i];
    *s = Socket::new();
    s.state = State::SynSent;
    s.owner = pending.badge;
    s.local_port = local_port;
    s.remote_ip = ip;
    s.remote_port = port;
    s.iss = iss;
    s.snd_una = iss;
    s.snd_nxt = iss;
    s.connect = Some(pending);
    output(st, i, now);
    // The SYN may not have left if the next hop is unknown: the timer
    // resends it.
    let s = &mut st.tcp.list[i];
    if s.retransmit_at == 0 {
        s.retransmit_at = now + 200;
    }
}

fn owned(st: &Stack, id: u64, badge: u64) -> Option<usize> {
    let i = id as usize;
    let s = st.tcp.list.get(i)?;
    (s.state != State::Closed && s.owner == badge).then_some(i)
}

pub fn send(st: &mut Stack, pending: Pending, id: u64, data: &[u8]) {
    let Some(i) = owned(st, id, pending.badge) else { return reply_err(pending, EBADF) };
    let s = &mut st.tcp.list[i];
    if s.close_requested || !matches!(s.state, State::Established | State::CloseWait) {
        return reply_err(pending, EPIPE);
    }
    let n = data.len().min(BUF - s.tx_len);
    s.tx[s.tx_len..s.tx_len + n].copy_from_slice(&data[..n]);
    s.tx_len += n;
    reply_ok(pending, &[n as u64]);
    output(st, i, libfoddi::syscall::uptime_ms());
}

pub fn recv(st: &mut Stack, pending: Pending, id: u64, max: usize, buf: &'static mut [u8]) {
    let Some(i) = owned(st, id, pending.badge) else { return reply_err(pending, EBADF) };
    let s = &mut st.tcp.list[i];
    if s.waiting.is_some() {
        return reply_err(pending, EINVAL);
    }
    s.waiting = Some(Waiting { pending, max, buf: buf.as_mut_ptr(), buf_len: buf.len() });
    deliver(st, i);
}

pub fn close(st: &mut Stack, pending: Pending, id: u64) {
    let Some(i) = owned(st, id, pending.badge) else { return reply_err(pending, EBADF) };
    st.tcp.list[i].close_requested = true;
    if let Some(w) = st.tcp.list[i].waiting.take() {
        reply_ok(w.pending, &[0]);
    }
    reply_ok(pending, &[]);
    output(st, i, libfoddi::syscall::uptime_ms());
}
