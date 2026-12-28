//! TCP (RFC 9293), kept small: active and passive open, orderly close,
//! resets for segments that match no connection. Loss handling (backlog
//! NET2): segments that arrive early are kept in the receive ring (up to
//! `MAX_ISLANDS` ranges past the next expected byte) and joined when the
//! gap is filled; old bytes of a segment that overlaps what was already
//! received are trimmed; the retransmission timeout follows the measured
//! round-trip time (RFC 6298, timing one segment at a time and never a
//! retransmitted one, Karn's rule); three duplicate acknowledgements resend
//! from the oldest unacknowledged byte without waiting for the timer (the
//! fast retransmit of RFC 5681); acknowledgements for data sent before such
//! a resend are accepted (`snd_max`). Congestion control (RFC 5681): a
//! congestion window limits the data in flight next to the peer's window;
//! it starts at the initial window of RFC 5681 3.1, grows by slow start up
//! to the slow-start threshold and by congestion avoidance past it, is cut
//! to half the data in flight on a fast retransmit and to one segment on a
//! timeout, and falls back to the initial window after an idle period.
//!
//! Server side: a listening socket accepts connections on a port; each
//! connection becomes its own socket, owned by the listener's client.
//! A single-threaded server serves many connections through `wait`, which
//! reports which of its sockets can be read (or accepted) and written.

use crate::loopback::is_loopback;
use crate::wire::*;
use crate::{PROTO_TCP, Pending, Stack, reply_err, reply_ok};
use libfoddi::net::{ECONNREFUSED, ETIMEDOUT, is_app};
use libfoddi::println;
use libfoddi::syscall::{EAGAIN, EBADF, EEXIST, EINVAL, ENOMEM, EPIPE};

pub const MAX_SOCKETS: usize = 32;
/// The send ring of each connection: what the program wrote and the
/// peer has not acknowledged yet.
const TX_BUF: usize = 64 * 1024;
/// The receive ring of each connection. Larger than 64 KiB needs window
/// scaling (RFC 7323), which netd offers with `RCV_SHIFT`.
const RX_BUF: usize = 128 * 1024;
/// Our window scale: the window field counts units of 4 bytes once both
/// sides offered the option in their SYN.
const RCV_SHIFT: u8 = 2;
/// The largest shift RFC 7323 2.3 allows.
const MAX_SHIFT: u8 = 14;
const MSS: usize = 1460;
/// The segment size a peer may send when it does not say (RFC 9293 3.7.1).
const DEFAULT_MSS: usize = 536;
/// Default limit for an unanswered connection attempt.
const CONNECT_MS: u64 = 30_000;
const HEADER: usize = 20;
/// Timeout before the first round-trip measurement (RFC 6298 says 1 s; a
/// local network answers far sooner and the timer adapts after one sample).
const RTO_START: u64 = 500;
/// Smallest and largest timeout once measured.
const RTO_MIN: u64 = 200;
const RTO_MAX: u64 = 8000;
/// Duplicate acknowledgements that trigger a fast retransmit.
const DUP_ACKS: u32 = 3;
/// Upper bound of the congestion window: it only has to stay above what
/// the send buffer and `MAX_FLIGHT` allow.
const CWND_MAX: u32 = 1 << 20;
/// Most bytes in flight, whatever the windows allow: the whole send ring,
/// so the congestion and peer windows are the real limits.
const MAX_FLIGHT: usize = TX_BUF;
/// The send side's in-flight size the test reports once it is passed:
/// the old send buffer, which no connection could exceed before.
const FLIGHT_NOTE: u32 = 16 * 1024;
/// Ranges of early data kept per connection.
const MAX_ISLANDS: usize = 4;
/// The loss test (`nettest` boots only): data segments of connections to
/// this port of the host's bulk server are dropped, one in `LOSS_IN` that
/// arrive and one in `LOSS_OUT` that leave. Arriving losses are rarer: in
/// our test runs QEMU's user network usually recovered from a lost segment
/// only after its retransmission timer (about 1 s), not by fast retransmit.
pub const LOSS_PORT: u16 = 8098;
const LOSS_IN: u32 = 1000;
const LOSS_OUT: u32 = 50;
/// Set by `main` from its start argument in the network test.
pub static LOSS_TEST: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
const MAX_RETRIES: u32 = 8;
/// Keep-alive (RFC 1122 4.2.3.6), off unless the program turns it on for
/// a connection: after `KA_IDLE` ms without a segment from the peer and
/// with nothing to send, netd sends a probe (one sequence number below the
/// oldest unacknowledged one, no data), which a live peer answers with an
/// acknowledgement; then one every `KA_INTERVAL` ms, and the connection is
/// dropped when `KA_PROBES` go unanswered.
const KA_IDLE: u64 = 2 * 60 * 60 * 1000;
const KA_INTERVAL: u64 = 75_000;
const KA_PROBES: u32 = 9;
/// The keep-alive test (`nettest` boots only): connections to this port of
/// the host's helper send their first probe after 1 s and the next ones
/// every second.
pub const KEEPALIVE_PORT: u16 = 8099;
static KA_ANSWER_SEEN: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
/// Connections waiting to be accepted, per listener.
const MAX_BACKLOG: usize = 8;

const FIN: u8 = 0x01;
const SYN: u8 = 0x02;
const RST: u8 = 0x04;
const PSH: u8 = 0x08;
const ACK: u8 = 0x10;

#[derive(Clone, Copy, PartialEq, Debug)]
enum State {
    Closed,
    Listen,
    SynSent,
    SynReceived,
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
    /// The peer, IPv4 as a mapped address.
    remote_ip: Addr,
    /// When an unanswered connection attempt gives up.
    connect_deadline: u64,
    remote_port: u16,
    /// For a connection made by a listener: the listener's index, until
    /// the client accepts it.
    listener: Option<usize>,
    /// Accepted from a listener: the slot stays the client's after the
    /// connection ends, until the client closes it (so it can read the
    /// last data and learn that the peer is gone).
    server_side: bool,
    /// A listener for this computer only (`LISTEN_LOCAL`).
    local_only: bool,
    /// Largest segment the peer accepts.
    mss: usize,
    iss: u32,
    /// Oldest unacknowledged sequence number.
    snd_una: u32,
    /// Next sequence number to send.
    snd_nxt: u32,
    snd_wnd: u32,
    /// Window scaling (RFC 7323): the peer's shift for the windows it
    /// sends, ours for the windows we send; both 0 unless both SYNs
    /// carried the option.
    snd_shift: u8,
    rcv_shift: u8,
    rcv_nxt: u32,
    tx_start: usize,
    tx_len: usize,
    tx_seq: u32,
    rx_start: usize,
    rx_len: usize,
    fin_received: bool,
    close_requested: bool,
    fin_sent: bool,
    fin_seq: u32,
    rto: u64,
    retransmit_at: u64,
    retries: u32,
    /// Highest sequence number sent so far (ahead of `snd_nxt` after a
    /// resend from `snd_una`).
    snd_max: u32,
    /// A FIN went out at `fin_seq` at least once (a resend may clear
    /// `fin_sent` until it goes out again).
    fin_ever_sent: bool,
    /// Round-trip estimate (RFC 6298), in ms; `srtt == 0` before the first
    /// sample.
    srtt: u64,
    rttvar: u64,
    /// The segment being timed: its end and when it left.
    rtt_seq: u32,
    rtt_start: u64,
    rtt_timing: bool,
    /// Acknowledgements in a row that acknowledged nothing new.
    dup_acks: u32,
    /// Early data in the receive ring: sequence ranges past `rcv_nxt`.
    islands: [(u32, u32); MAX_ISLANDS],
    island_count: usize,
    /// Congestion window and slow-start threshold (RFC 5681), in bytes.
    cwnd: u32,
    ssthresh: u32,
    /// When data last went out, for the restart after idle (RFC 5681 4.1).
    last_send: u64,
    /// Data segments seen each way, for the loss test.
    loss_in: u32,
    loss_out: u32,
    /// For the loss test's report: bytes acknowledged, cuts of the
    /// congestion window by fast retransmit and by timeout, its peak.
    acked: u64,
    fast_cuts: u32,
    timeout_cuts: u32,
    cwnd_peak: u32,
    /// Keep-alive: turned on by the owner; when a segment last came from
    /// the peer; probes sent since; when the last one went out.
    keepalive: bool,
    heard: u64,
    ka_probes: u32,
    ka_sent: u64,
    /// A connect call waiting for the handshake, or (listeners) an accept
    /// call waiting for a connection.
    connect: Option<Pending>,
    waiting: Option<Waiting>,
}

impl Socket {
    const fn new() -> Socket {
        Socket {
            state: State::Closed,
            owner: 0,
            local_port: 0,
            remote_ip: UNSPECIFIED,
            connect_deadline: 0,
            remote_port: 0,
            listener: None,
            server_side: false,
            local_only: false,
            mss: DEFAULT_MSS,
            iss: 0,
            snd_una: 0,
            snd_nxt: 0,
            snd_wnd: 0,
            snd_shift: 0,
            rcv_shift: 0,
            rcv_nxt: 0,
            tx_start: 0,
            tx_len: 0,
            tx_seq: 0,
            rx_start: 0,
            rx_len: 0,
            fin_received: false,
            close_requested: false,
            fin_sent: false,
            fin_seq: 0,
            rto: RTO_START,
            retransmit_at: 0,
            retries: 0,
            snd_max: 0,
            fin_ever_sent: false,
            srtt: 0,
            rttvar: 0,
            rtt_seq: 0,
            rtt_start: 0,
            rtt_timing: false,
            dup_acks: 0,
            islands: [(0, 0); MAX_ISLANDS],
            island_count: 0,
            cwnd: 0,
            ssthresh: u32::MAX,
            last_send: 0,
            loss_in: 0,
            loss_out: 0,
            acked: 0,
            fast_cuts: 0,
            timeout_cuts: 0,
            cwnd_peak: 0,
            keepalive: false,
            heard: 0,
            ka_probes: 0,
            ka_sent: 0,
            connect: None,
            waiting: None,
        }
    }

    /// Clears the socket for a new use (in place: the buffers are large).
    fn reset(&mut self) {
        self.state = State::Closed;
        self.owner = 0;
        self.local_port = 0;
        self.remote_ip = UNSPECIFIED;
        self.connect_deadline = 0;
        self.remote_port = 0;
        self.listener = None;
        self.server_side = false;
        self.local_only = false;
        self.mss = DEFAULT_MSS;
        self.iss = 0;
        self.snd_una = 0;
        self.snd_nxt = 0;
        self.snd_wnd = 0;
        self.snd_shift = 0;
        self.rcv_shift = 0;
        self.rcv_nxt = 0;
        self.tx_start = 0;
        self.tx_len = 0;
        self.tx_seq = 0;
        self.rx_start = 0;
        self.rx_len = 0;
        self.fin_received = false;
        self.close_requested = false;
        self.fin_sent = false;
        self.fin_seq = 0;
        self.rto = RTO_START;
        self.retransmit_at = 0;
        self.retries = 0;
        self.snd_max = 0;
        self.fin_ever_sent = false;
        self.srtt = 0;
        self.rttvar = 0;
        self.rtt_seq = 0;
        self.rtt_start = 0;
        self.rtt_timing = false;
        self.dup_acks = 0;
        self.island_count = 0;
        self.cwnd = 0;
        self.ssthresh = u32::MAX;
        self.last_send = 0;
        self.loss_in = 0;
        self.loss_out = 0;
        self.acked = 0;
        self.fast_cuts = 0;
        self.timeout_cuts = 0;
        self.cwnd_peak = 0;
        self.keepalive = false;
        self.heard = 0;
        self.ka_probes = 0;
        self.ka_sent = 0;
        self.connect = None;
        self.waiting = None;
    }

    /// The retransmission timeout without backoff: from the round-trip
    /// estimate once there is one (RFC 6298 2.3), else the start value.
    fn base_rto(&self) -> u64 {
        if self.srtt == 0 {
            RTO_START
        } else {
            (self.srtt + (4 * self.rttvar).max(10)).clamp(RTO_MIN, RTO_MAX)
        }
    }

    /// Takes a round-trip sample of `r` ms (RFC 6298 2.2 and 2.3).
    fn rtt_sample(&mut self, r: u64) {
        let r = r.max(1);
        if self.srtt == 0 {
            self.srtt = r;
            self.rttvar = r / 2;
        } else {
            self.rttvar = (3 * self.rttvar + self.srtt.abs_diff(r)) / 4;
            self.srtt = (7 * self.srtt + r) / 8;
        }
    }

    /// Resend from the oldest unacknowledged byte (timeout or three
    /// duplicate acknowledgements). Stops timing: a sample from a resent
    /// segment would be ambiguous (Karn).
    fn go_back(&mut self) {
        self.snd_nxt = self.snd_una;
        self.rtt_timing = false;
        self.dup_acks = 0;
        // Data still unacknowledged before the FIN is resent first, then
        // the FIN again (output() sends nothing after a FIN went out).
        if self.fin_sent && (self.snd_una.wrapping_sub(self.fin_seq) as i32) <= 0 {
            self.fin_sent = false;
            if self.state == State::FinWait1 {
                self.state = State::Established;
            } else if self.state == State::LastAck {
                self.state = State::CloseWait;
            }
        }
    }

    /// The initial window of RFC 5681 3.1 for this connection's segment size.
    fn initial_window(&self) -> u32 {
        let smss = self.mss as u32;
        if smss > 2190 {
            2 * smss
        } else if smss > 1095 {
            3 * smss
        } else {
            4 * smss
        }
    }

    /// The connection is open: congestion control starts (RFC 5681 3.1;
    /// the threshold starts arbitrarily high).
    fn start_congestion(&mut self) {
        self.cwnd = self.initial_window();
        self.ssthresh = u32::MAX;
        self.cwnd_peak = self.cwnd;
    }

    /// `n` new bytes were acknowledged: slow start below the threshold,
    /// congestion avoidance above it (about one segment per round trip).
    fn grow_cwnd(&mut self, n: u32) {
        let smss = self.mss as u32;
        let grow = if self.cwnd < self.ssthresh {
            n.min(smss)
        } else {
            (smss * smss / self.cwnd.max(1)).max(1)
        };
        self.cwnd = (self.cwnd + grow).min(CWND_MAX);
        self.cwnd_peak = self.cwnd_peak.max(self.cwnd);
    }

    /// A loss: the threshold becomes half the data in flight, at least two
    /// segments (RFC 5681, equation 4).
    fn halve_threshold(&mut self) {
        let flight = self.snd_max.wrapping_sub(self.snd_una);
        self.ssthresh = (flight / 2).max(2 * self.mss as u32);
    }

    /// Records the early range `a..b` (already written into the ring),
    /// joining overlapping and touching ranges. A range that finds no slot
    /// is forgotten; the peer sends it again.
    fn add_island(&mut self, a: u32, b: u32) {
        let (mut a, mut b) = (a, b);
        let mut k = 0;
        while k < self.island_count {
            let (x, y) = self.islands[k];
            if seq_le(x, b) && seq_le(a, y) {
                if seq_lt(x, a) {
                    a = x;
                }
                if seq_lt(b, y) {
                    b = y;
                }
                self.island_count -= 1;
                self.islands[k] = self.islands[self.island_count];
            } else {
                k += 1;
            }
        }
        if self.island_count < MAX_ISLANDS {
            self.islands[self.island_count] = (a, b);
            self.island_count += 1;
        }
    }

    /// After `rcv_nxt` moved: takes in the early ranges it now reaches.
    fn join_islands(&mut self) {
        let mut k = 0;
        while k < self.island_count {
            let (a, b) = self.islands[k];
            if seq_le(a, self.rcv_nxt) {
                if seq_lt(self.rcv_nxt, b) {
                    let n = b.wrapping_sub(self.rcv_nxt);
                    self.rcv_nxt = b;
                    self.rx_len += n as usize;
                }
                self.island_count -= 1;
                self.islands[k] = self.islands[self.island_count];
                // A range skipped before may be reachable now.
                k = 0;
            } else {
                k += 1;
            }
        }
    }

    /// True while the slot is taken (by a connection, a listener, or a
    /// finished server-side connection the client has not closed yet).
    fn in_use(&self) -> bool {
        self.state != State::Closed || self.server_side
    }

    /// Free room in the receive ring, in bytes.
    fn window(&self) -> usize {
        RX_BUF - self.rx_len
    }

    /// The window field of a segment: never scaled in a SYN (RFC 7323
    /// 2.2), and at most what 16 bits carry.
    fn window_field(&self, syn: bool) -> u16 {
        let shift = if syn { 0 } else { self.rcv_shift };
        (self.window() >> shift).min(u16::MAX as usize) as u16
    }

    /// Bytes sent but not yet acknowledged (counting SYN and FIN).
    fn in_flight(&self) -> u32 {
        self.snd_nxt.wrapping_sub(self.snd_una)
    }

    /// A read would not wait: data, the end of the stream, or a dead
    /// connection.
    fn readable(&self) -> bool {
        self.rx_len > 0 || self.fin_received || self.state == State::Closed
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

/// An initial sequence number: random, as RFC 6528 asks.
/// The sockets' send and receive rings (`tx_len` bytes from `tx_start`,
/// the first one numbered `tx_seq`; `rx_len` bytes from `rx_start`): zero-filled statics, so
/// they take no room in the program file.
static mut TX: [[u8; TX_BUF]; MAX_SOCKETS] = [[0; TX_BUF]; MAX_SOCKETS];
static mut RX: [[u8; RX_BUF]; MAX_SOCKETS] = [[0; RX_BUF]; MAX_SOCKETS];

fn tx(i: usize) -> &'static mut [u8; TX_BUF] {
    // SAFETY: netd is single-threaded and each use of a buffer ends before
    // the next call, so no two references to one buffer are alive at once.
    unsafe { &mut (*core::ptr::addr_of_mut!(TX))[i] }
}

fn rx(i: usize) -> &'static mut [u8; RX_BUF] {
    // SAFETY: as in `tx`.
    unsafe { &mut (*core::ptr::addr_of_mut!(RX))[i] }
}

fn new_iss() -> u32 {
    let mut b = [0u8; 4];
    libfoddi::syscall::random(&mut b);
    u32::from_le_bytes(b)
}

/// Sends one segment of socket `i`. SYN segments carry our MSS option
/// and, when we open the connection or the peer offered it, our window
/// scale.
fn segment(st: &mut Stack, i: usize, seq: u32, flags: u8, data_from: usize, data_len: usize) {
    let s = &st.tcp.list[i];
    let mut p = [0u8; HEADER + 8 + MSS];
    let syn = flags & SYN != 0;
    let scale = syn && (s.state == State::SynSent || s.rcv_shift > 0);
    let header = if scale {
        HEADER + 8
    } else if syn {
        HEADER + 4
    } else {
        HEADER
    };
    put16(&mut p, 0, s.local_port);
    put16(&mut p, 2, s.remote_port);
    put32(&mut p, 4, seq);
    put32(&mut p, 8, if flags & ACK != 0 { s.rcv_nxt } else { 0 });
    p[12] = ((header / 4) as u8) << 4;
    p[13] = flags;
    put16(&mut p, 14, s.window_field(syn));
    if syn {
        let ours = path_mss(st, &s.remote_ip);
        p[20..24].copy_from_slice(&[2, 4, (ours >> 8) as u8, ours as u8]);
    }
    if scale {
        // A no-operation, then the window scale option (kind 3).
        p[24..28].copy_from_slice(&[1, 3, 3, RCV_SHIFT]);
    }
    let ring = tx(i);
    for (k, b) in p[header..header + data_len].iter_mut().enumerate() {
        *b = ring[(s.tx_start + data_from + k) % TX_BUF];
    }
    let len = header + data_len;
    let dst = s.remote_ip;
    if data_len > 0 && lossy(s.remote_port) {
        let s = &mut st.tcp.list[i];
        s.loss_out += 1;
        if s.loss_out.is_multiple_of(LOSS_OUT) {
            return;
        }
    }
    st.send_l4(&dst, PROTO_TCP, &mut p[..len], 16);
}

/// The keep-alive idle time and probe interval for a connection with
/// `remote_port`: short for the keep-alive test.
fn keepalive_times(remote_port: u16) -> (u64, u64) {
    if remote_port == KEEPALIVE_PORT && LOSS_TEST.load(core::sync::atomic::Ordering::Relaxed) {
        (1000, 1000)
    } else {
        (KA_IDLE, KA_INTERVAL)
    }
}

/// True when the loss test applies to a connection with `remote_port`.
fn lossy(remote_port: u16) -> bool {
    remote_port == LOSS_PORT && LOSS_TEST.load(core::sync::atomic::Ordering::Relaxed)
}

/// The largest segment the path to `dst` carries (IPv6 headers are 20
/// bytes longer than IPv4's).
fn path_mss(st: &Stack, dst: &Addr) -> usize {
    (st.mtu_for(dst) - HEADER).min(MSS)
}

fn send_ack(st: &mut Stack, i: usize) {
    let seq = st.tcp.list[i].snd_nxt;
    segment(st, i, seq, ACK, 0, 0);
}

/// Answers a segment that belongs to no connection with a reset
/// (RFC 9293 3.10.7.1).
fn send_reset(st: &mut Stack, src: &Addr, seg: &[u8], data_len: usize) {
    let (sport, dport) = (be16(seg, 0), be16(seg, 2));
    let (seq, ack, flags) = (be32(seg, 4), be32(seg, 8), seg[13]);
    let mut p = [0u8; HEADER];
    put16(&mut p, 0, dport);
    put16(&mut p, 2, sport);
    if flags & ACK != 0 {
        put32(&mut p, 4, ack);
        p[13] = RST;
    } else {
        let len = data_len as u32 + u32::from(flags & SYN != 0) + u32::from(flags & FIN != 0);
        put32(&mut p, 8, seq.wrapping_add(len));
        p[13] = RST | ACK;
    }
    p[12] = 5 << 4;
    st.send_l4(src, PROTO_TCP, &mut p, 16);
}

/// Sends what the window allows: SYN, new data, FIN.
fn output(st: &mut Stack, i: usize, now: u64) {
    let s = &st.tcp.list[i];
    match s.state {
        State::SynSent | State::SynReceived => {
            if s.snd_nxt == s.iss {
                let (iss, flags) = (s.iss, if s.state == State::SynSent { SYN } else { SYN | ACK });
                segment(st, i, iss, flags, 0, 0);
                let s = &mut st.tcp.list[i];
                s.snd_nxt = iss.wrapping_add(1);
                s.snd_max = s.snd_nxt;
            }
        }
        State::Closed | State::Listen => return,
        _ => {
            // Restart after idle (RFC 5681 4.1): nothing in flight for longer
            // than the timeout, so what the network carried may have changed.
            let s = &mut st.tcp.list[i];
            if s.in_flight() == 0 && s.last_send != 0 && now.saturating_sub(s.last_send) > s.rto {
                s.cwnd = s.cwnd.min(s.initial_window());
            }
            loop {
                let s = &st.tcp.list[i];
                let offset = s.snd_nxt.wrapping_sub(s.tx_seq) as usize;
                if s.fin_sent || offset >= s.tx_len {
                    break;
                }
                let window = (s.snd_wnd.max(1) as usize)
                    .min(s.cwnd.max(s.mss as u32) as usize)
                    .min(MAX_FLIGHT);
                let room = window.saturating_sub(s.in_flight() as usize);
                let n = (s.tx_len - offset).min(s.mss).min(room);
                if n == 0 {
                    break;
                }
                let seq = s.snd_nxt;
                segment(st, i, seq, ACK | PSH, offset, n);
                let s = &mut st.tcp.list[i];
                s.snd_nxt = seq.wrapping_add(n as u32);
                s.last_send = now;
                flight_note(s);
                // Time one segment of new data at a time.
                if !s.rtt_timing && !seq_lt(seq, s.snd_max) {
                    s.rtt_timing = true;
                    s.rtt_seq = s.snd_nxt;
                    s.rtt_start = now;
                }
                if seq_lt(s.snd_max, s.snd_nxt) {
                    s.snd_max = s.snd_nxt;
                }
            }
            let s = &st.tcp.list[i];
            let all_sent = s.snd_nxt == s.tx_seq.wrapping_add(s.tx_len as u32);
            if s.close_requested && !s.fin_sent && all_sent {
                let seq = s.snd_nxt;
                segment(st, i, seq, FIN | ACK, 0, 0);
                let s = &mut st.tcp.list[i];
                s.fin_sent = true;
                s.fin_ever_sent = true;
                s.fin_seq = seq;
                s.snd_nxt = seq.wrapping_add(1);
                if seq_lt(s.snd_max, s.snd_nxt) {
                    s.snd_max = s.snd_nxt;
                }
                s.state =
                    if s.state == State::CloseWait { State::LastAck } else { State::FinWait1 };
            }
        }
    }
    let s = &mut st.tcp.list[i];
    if s.in_flight() > 0 && s.retransmit_at == 0 {
        s.retransmit_at = now + s.rto;
    }
}

/// The loss test's first cut of a congestion window, printed once.
static LOSS_CUT_SEEN: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Reports the first congestion window cut of the loss test.
fn loss_note(s: &Socket) {
    if lossy(s.remote_port) && !LOSS_CUT_SEEN.swap(true, core::sync::atomic::Ordering::Relaxed) {
        println!(
            "netd: loss test: congestion window cut to {} bytes after a loss (threshold {})",
            s.cwnd, s.ssthresh
        );
    }
}

/// Ends the connection of socket `i`, answering whatever waits on it.
fn release(st: &mut Stack, i: usize, error: i64) {
    let s = &mut st.tcp.list[i];
    if lossy(s.remote_port) && s.acked >= 1_000_000 {
        println!(
            "netd: loss test: {} bytes sent and acknowledged, congestion window cut {} times by fast retransmit and {} by timeout, peak {} bytes",
            s.acked, s.fast_cuts, s.timeout_cuts, s.cwnd_peak
        );
    }
    if let Some(p) = s.connect.take() {
        reply_err(p, error);
    }
    if let Some(w) = s.waiting.take() {
        if error == 0 { reply_ok(w.pending, &[0]) } else { reply_err(w.pending, error) }
    }
    if s.listener.is_some() {
        // Never accepted: nobody knows it, free it now.
        s.reset();
    } else {
        // A server-side socket keeps its slot (and unread data) until the
        // client closes it.
        s.state = State::Closed;
        s.retransmit_at = 0;
        if !s.server_side {
            s.reset();
        }
    }
}

/// The computer moved to another network: its connections cannot go on.
/// Listeners stay.
pub fn drop_connections(st: &mut Stack) {
    for i in 0..MAX_SOCKETS {
        if !matches!(st.tcp.list[i].state, State::Closed | State::Listen) {
            release(st, i, crate::ENETDOWN);
        }
    }
}

/// Completes a waiting receive if data (or the end of the stream) is there.
fn deliver(st: &mut Stack, i: usize) {
    let s = &mut st.tcp.list[i];
    let Some(w) = s.waiting else { return };
    if !s.readable() {
        return;
    }
    s.waiting = None;
    let n = take(s, i, w.buf, w.buf_len.min(w.max));
    reply_ok(w.pending, &[n as u64]);
    window_update(st, i, n);
}

/// Copies up to `max` received bytes of `s` to `buf`; returns the count.
fn take(s: &mut Socket, i: usize, buf: *mut u8, max: usize) -> usize {
    let n = s.rx_len.min(max);
    // SAFETY: `buf` is the client's shared buffer, mapped for the life of
    // netd, and `max` is within its length.
    let out = unsafe { core::slice::from_raw_parts_mut(buf, n) };
    for (k, b) in out.iter_mut().enumerate() {
        *b = rx(i)[(s.rx_start + k) % RX_BUF];
    }
    s.rx_start = (s.rx_start + n) % RX_BUF;
    s.rx_len -= n;
    n
}

/// After the client read `n` bytes: tell the peer there is room again
/// once the window has grown past two segments. Senders avoid sending into
/// a small window ("silly window syndrome") and would otherwise wait for
/// their persist timer.
fn window_update(st: &mut Stack, i: usize, n: usize) {
    let s = &st.tcp.list[i];
    let after = s.window();
    let before = after - n.min(after);
    if before < 2 * MSS && after >= 2 * MSS && s.state != State::Closed {
        send_ack(st, i);
    }
}

/// True when a segment between these ports belongs to a connection this
/// computer has (not a listening socket): the firewall lets those through.
pub fn owns(st: &Stack, src: &Addr, sport: u16, dport: u16) -> bool {
    st.tcp.list.iter().any(|s| {
        !matches!(s.state, State::Closed | State::Listen)
            && s.local_port == dport
            && s.remote_port == sport
            && s.remote_ip == *src
    })
}

/// The MSS option of a SYN segment, if present.
fn mss_option(seg: &[u8], header: usize) -> Option<usize> {
    find_option(seg, header, 2, 4).map(|o| be16(seg, o) as usize)
}

/// The window scale option of a SYN segment, if present (RFC 7323 2.2);
/// a shift above 14 counts as 14 (2.3).
fn scale_option(seg: &[u8], header: usize) -> Option<u8> {
    find_option(seg, header, 3, 3).map(|o| seg[o].min(MAX_SHIFT))
}

/// Where the value of option `kind` with length `want` starts in the
/// options of `seg`, if present.
fn find_option(seg: &[u8], header: usize, kind: u8, want: usize) -> Option<usize> {
    let mut o = HEADER;
    while o < header {
        match seg[o] {
            0 => return None,
            1 => o += 1,
            k => {
                let len = *seg.get(o + 1)? as usize;
                if len < 2 || o + len > header {
                    return None;
                }
                if k == kind && len == want {
                    return Some(o + 2);
                }
                o += len;
            }
        }
    }
    None
}

/// The test's report, once: a connection agreed on window scaling.
fn scale_note(s: &Socket) {
    if s.rcv_shift > 0
        && LOSS_TEST.load(core::sync::atomic::Ordering::Relaxed)
        && !SCALE_SEEN.swap(true, core::sync::atomic::Ordering::Relaxed)
    {
        println!(
            "netd: window scaling on: peer shift {}, ours {} (receive buffer {} KiB)",
            s.snd_shift,
            s.rcv_shift,
            RX_BUF / 1024
        );
    }
}
static SCALE_SEEN: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// The test's report, once: a connection had more than the old send
/// buffer in flight.
fn flight_note(s: &Socket) {
    if s.in_flight() > FLIGHT_NOTE
        && LOSS_TEST.load(core::sync::atomic::Ordering::Relaxed)
        && !FLIGHT_SEEN.swap(true, core::sync::atomic::Ordering::Relaxed)
    {
        println!(
            "netd: send side: more than {} KiB in flight on one connection (send buffer {} KiB)",
            FLIGHT_NOTE / 1024,
            TX_BUF / 1024
        );
    }
}
static FLIGHT_SEEN: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// A SYN for listening socket `l`: starts a connection (SYN-RECEIVED).
fn passive_open(st: &mut Stack, l: usize, src: &Addr, seg: &[u8], header: usize) {
    let backlog = st.tcp.list.iter().filter(|s| s.listener == Some(l)).count();
    if backlog >= MAX_BACKLOG {
        // The peer retries its SYN later.
        return;
    }
    let Some(i) = st.tcp.list.iter().position(|s| !s.in_use()) else { return };
    let (owner, port) = (st.tcp.list[l].owner, st.tcp.list[l].local_port);
    let iss = new_iss();
    let s = &mut st.tcp.list[i];
    s.reset();
    s.state = State::SynReceived;
    s.owner = owner;
    s.local_port = port;
    s.remote_ip = *src;
    s.remote_port = be16(seg, 0);
    s.listener = Some(l);
    let path = path_mss(st, src);
    let s = &mut st.tcp.list[i];
    s.mss = mss_option(seg, header).unwrap_or(DEFAULT_MSS).clamp(64, path);
    if let Some(shift) = scale_option(seg, header) {
        s.snd_shift = shift;
        s.rcv_shift = RCV_SHIFT;
    }
    s.iss = iss;
    s.snd_una = iss;
    s.snd_nxt = iss;
    s.snd_max = iss;
    s.rcv_nxt = be32(seg, 4).wrapping_add(1);
    s.snd_wnd = be16(seg, 14) as u32;
    output(st, i, libfoddi::syscall::uptime_ms());
    // The SYN-ACK may not have left if the peer's MAC is unknown yet.
    let s = &mut st.tcp.list[i];
    if s.retransmit_at == 0 {
        s.retransmit_at = libfoddi::syscall::uptime_ms() + 200;
    }
}

/// Hands connection `i` (just established) to its listener's waiting
/// accept call, if there is one.
fn offer(st: &mut Stack, i: usize) {
    let Some(l) = st.tcp.list[i].listener else { return };
    if let Some(p) = st.tcp.list[l].connect.take() {
        accept_into(st, i, p);
    }
}

fn accept_into(st: &mut Stack, i: usize, p: Pending) {
    let s = &mut st.tcp.list[i];
    s.listener = None;
    s.server_side = true;
    let ip = as_v4(&s.remote_ip).unwrap_or(0);
    reply_ok(p, &[i as u64, ip as u64, s.remote_port as u64]);
}

/// A segment from `src` whose checksum the caller has checked.
pub fn input(st: &mut Stack, src: &Addr, seg: &[u8]) {
    if seg.len() < HEADER {
        return;
    }
    let (sport, dport) = (be16(seg, 0), be16(seg, 2));
    let (seq, ack) = (be32(seg, 4), be32(seg, 8));
    let off = ((seg[12] >> 4) as usize * 4).clamp(HEADER, seg.len());
    let flags = seg[13];
    let window = be16(seg, 14) as u32;
    let data = &seg[off..];
    let found = st.tcp.list.iter().position(|s| {
        !matches!(s.state, State::Closed | State::Listen)
            && s.local_port == dport
            && s.remote_port == sport
            && s.remote_ip == *src
    });
    let Some(i) = found else {
        if flags & RST != 0 {
            return;
        }
        let inside = is_loopback(src);
        let listener = st.tcp.list.iter().position(|s| {
            s.state == State::Listen
                && s.local_port == dport
                && if inside { s.local_only || is_app(s.owner) } else { !s.local_only }
        });
        match listener {
            Some(l) if flags & (SYN | ACK) == SYN => passive_open(st, l, src, seg, off),
            // A SYN the backlog has no room for is dropped (above); anything
            // else is for a connection that does not exist.
            Some(_) if flags & SYN != 0 => {}
            _ => send_reset(st, src, seg, data.len()),
        }
        return;
    };
    if !data.is_empty() && lossy(sport) {
        let s = &mut st.tcp.list[i];
        s.loss_in += 1;
        if s.loss_in.is_multiple_of(LOSS_IN) {
            return;
        }
    }
    let now = libfoddi::syscall::uptime_ms();
    // The window of a segment without SYN counts in the peer's units.
    let window = if flags & SYN != 0 { window } else { window << st.tcp.list[i].snd_shift };
    let s = &mut st.tcp.list[i];
    s.heard = now;
    if s.ka_probes > 0 {
        if keepalive_times(s.remote_port).0 < KA_IDLE
            && !KA_ANSWER_SEEN.swap(true, core::sync::atomic::Ordering::Relaxed)
        {
            println!("netd: keep-alive test: probe {} answered", s.ka_probes);
        }
        s.ka_probes = 0;
    }
    if flags & RST != 0 {
        let refused = st.tcp.list[i].state == State::SynSent;
        release(st, i, if refused { ECONNREFUSED } else { EPIPE });
        return;
    }
    match st.tcp.list[i].state {
        State::SynSent => {
            let path = path_mss(st, src);
            let s = &mut st.tcp.list[i];
            if flags & (SYN | ACK) == SYN | ACK && ack == s.iss.wrapping_add(1) {
                s.rcv_nxt = seq.wrapping_add(1);
                s.snd_una = ack;
                s.snd_wnd = window;
                s.tx_seq = ack;
                s.mss = mss_option(seg, off).unwrap_or(DEFAULT_MSS).clamp(64, path);
                // Scaling only when both SYNs offered it (we always do).
                if let Some(shift) = scale_option(seg, off) {
                    s.snd_shift = shift;
                    s.rcv_shift = RCV_SHIFT;
                }
                scale_note(s);
                s.state = State::Established;
                s.retransmit_at = 0;
                s.retries = 0;
                s.rto = RTO_START;
                s.start_congestion();
                if let Some(p) = s.connect.take() {
                    reply_ok(p, &[i as u64]);
                }
                send_ack(st, i);
                output(st, i, now);
            }
            return;
        }
        State::SynReceived => {
            let s = &mut st.tcp.list[i];
            if flags & SYN != 0 {
                // Our SYN-ACK was lost: send it again.
                if seq.wrapping_add(1) == s.rcv_nxt {
                    s.snd_nxt = s.iss;
                    output(st, i, now);
                }
                return;
            }
            if flags & ACK == 0 || ack != s.iss.wrapping_add(1) {
                return;
            }
            s.snd_una = ack;
            s.snd_wnd = window;
            s.tx_seq = ack;
            scale_note(s);
            s.state = State::Established;
            s.retransmit_at = 0;
            s.retries = 0;
            s.rto = RTO_START;
            s.start_congestion();
            offer(st, i);
            // Data may ride on the handshake's last ACK: go on.
        }
        _ => {}
    }

    // Acknowledgements. Up to `snd_max`: after a resend from `snd_una`
    // the peer may acknowledge data sent before it.
    if flags & ACK != 0 {
        let s = &mut st.tcp.list[i];
        if seq_lt(s.snd_una, ack) && seq_le(ack, s.snd_max) {
            let data_acked = (ack.wrapping_sub(s.tx_seq) as usize).min(s.tx_len);
            s.tx_start = (s.tx_start + data_acked) % TX_BUF;
            s.tx_len -= data_acked;
            s.tx_seq = s.tx_seq.wrapping_add(data_acked as u32);
            let newly = ack.wrapping_sub(s.snd_una);
            s.snd_una = ack;
            s.acked += data_acked as u64;
            s.grow_cwnd(newly);
            if seq_lt(s.snd_nxt, ack) {
                s.snd_nxt = ack;
            }
            if s.rtt_timing && seq_le(s.rtt_seq, ack) {
                s.rtt_timing = false;
                s.rtt_sample(now.saturating_sub(s.rtt_start));
            }
            s.dup_acks = 0;
            s.retries = 0;
            s.rto = s.base_rto();
            // The FIN may be acknowledged after a resend cleared `fin_sent`.
            if s.fin_ever_sent && !s.fin_sent && ack == s.fin_seq.wrapping_add(1) {
                s.fin_sent = true;
                s.state = match s.state {
                    State::Established => State::FinWait1,
                    State::CloseWait => State::LastAck,
                    other => other,
                };
            }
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
        } else if ack == s.snd_una
            && data.is_empty()
            && flags & (SYN | FIN) == 0
            && window == s.snd_wnd
            && s.in_flight() > 0
        {
            // A duplicate: the peer got something past a lost segment.
            s.dup_acks += 1;
            if s.dup_acks == DUP_ACKS {
                // Fast retransmit: the window restarts at the new threshold
                // (no window inflation: the resend is go-back-N, so all of
                // the missing data goes out again within that window).
                s.halve_threshold();
                s.cwnd = s.ssthresh;
                s.fast_cuts += 1;
                loss_note(s);
                s.go_back();
                s.retransmit_at = now + s.rto;
                st.tcp.list[i].snd_wnd = window;
                output(st, i, now);
                return;
            }
        }
        st.tcp.list[i].snd_wnd = window;
    }

    // Data: bytes already received are trimmed; early segments are kept
    // in the ring at their place and joined once the gap is filled.
    let mut must_ack = false;
    let s = &mut st.tcp.list[i];
    let mut accepted_all = true;
    // An old segment without data, like the peer's keep-alive probe, is
    // answered with an acknowledgement (RFC 9293 3.10.7.4).
    if data.is_empty() && flags & (SYN | FIN) == 0 && seq_lt(seq, s.rcv_nxt) {
        must_ack = true;
    }
    if !data.is_empty() {
        must_ack = true;
        let (mut at, mut part) = (seq, data);
        if seq_lt(at, s.rcv_nxt) {
            let old = s.rcv_nxt.wrapping_sub(at) as usize;
            part = &part[old.min(part.len())..];
            at = s.rcv_nxt;
        }
        if s.fin_received {
            accepted_all = part.is_empty();
        } else if !part.is_empty() {
            let offset = at.wrapping_sub(s.rcv_nxt) as usize;
            let room = RX_BUF - s.rx_len;
            if offset < room {
                let n = part.len().min(room - offset);
                let base = s.rx_start + s.rx_len + offset;
                for (k, &b) in part[..n].iter().enumerate() {
                    rx(i)[(base + k) % RX_BUF] = b;
                }
                if offset == 0 {
                    s.rx_len += n;
                    s.rcv_nxt = s.rcv_nxt.wrapping_add(n as u32);
                    s.join_islands();
                    accepted_all = n == part.len();
                } else {
                    s.add_island(at, at.wrapping_add(n as u32));
                    accepted_all = false;
                }
            } else {
                accepted_all = false;
            }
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
        if s.state == State::SynSent && now >= s.connect_deadline {
            release(st, i, ETIMEDOUT);
            continue;
        }
        if s.keepalive
            && matches!(s.state, State::Established | State::CloseWait)
            && s.retransmit_at == 0
            && s.tx_len == 0
            && s.heard != 0
        {
            let (idle, every) = keepalive_times(s.remote_port);
            let due = if s.ka_probes == 0 { s.heard + idle } else { s.ka_sent + every };
            if now >= due {
                if s.ka_probes >= KA_PROBES {
                    release(st, i, ETIMEDOUT);
                    continue;
                }
                s.ka_probes += 1;
                s.ka_sent = now;
                let seq = s.snd_una.wrapping_sub(1);
                segment(st, i, seq, ACK, 0, 0);
                continue;
            }
        }
        if matches!(s.state, State::Closed | State::Listen)
            || s.retransmit_at == 0
            || now < s.retransmit_at
        {
            continue;
        }
        s.retries += 1;
        if s.retries > MAX_RETRIES {
            release(st, i, ETIMEDOUT);
            continue;
        }
        // Go back: resend everything from the oldest unacknowledged byte,
        // starting again from one segment (RFC 5681 3.1: the threshold is
        // set only when a segment times out for the first time).
        if s.retries == 1 {
            s.halve_threshold();
        }
        s.cwnd = s.mss as u32;
        s.timeout_cuts += 1;
        loss_note(s);
        s.rto = (s.rto * 2).min(RTO_MAX);
        s.retransmit_at = 0;
        s.go_back();
        output(st, i, now);
    }
}

/// Opens a connection to `ip` (either family); `timeout` (ms, 0 = 30 s)
/// limits the wait for an answer, so a client can try another address.
pub fn connect(st: &mut Stack, pending: Pending, ip: Addr, port: u16, timeout: u64) {
    let Some(i) = st.tcp.list.iter().position(|s| !s.in_use()) else {
        return reply_err(pending, ENOMEM);
    };
    if ip == UNSPECIFIED || port == 0 {
        return reply_err(pending, EINVAL);
    }
    // An unpredictable local port and initial sequence number (RFC 6056,
    // RFC 6528): someone who cannot see the connection must not be able
    // to guess them and slip segments into it.
    let mut r = [0u8; 2];
    libfoddi::syscall::random(&mut r);
    let mut local_port = 49152 + u16::from_le_bytes([r[0], r[1]]) % 16384;
    while st.tcp.list.iter().any(|s| s.state != State::Closed && s.local_port == local_port) {
        local_port = if local_port == 65535 { 49152 } else { local_port + 1 };
    }
    let now = libfoddi::syscall::uptime_ms();
    let iss = new_iss();
    let s = &mut st.tcp.list[i];
    s.reset();
    s.state = State::SynSent;
    s.owner = pending.badge;
    s.local_port = local_port;
    s.remote_ip = ip;
    s.remote_port = port;
    s.connect_deadline = now + if timeout == 0 { CONNECT_MS } else { timeout.min(CONNECT_MS) };
    s.iss = iss;
    s.snd_una = iss;
    s.snd_nxt = iss;
    s.snd_max = iss;
    s.connect = Some(pending);
    output(st, i, now);
    // The SYN may not have left if the next hop is unknown: the timer
    // resends it.
    let s = &mut st.tcp.list[i];
    if s.retransmit_at == 0 {
        s.retransmit_at = now + 200;
    }
}

/// Writes the ports TCP listens on for the network into `out` (two bytes each, little
/// endian, each port once); returns how many.
pub fn listening(st: &Stack, out: &mut [u8]) -> usize {
    let mut n = 0;
    for s in st.tcp.list.iter().filter(|s| s.state == State::Listen && !s.local_only) {
        let seen = out[..n * 2].chunks(2).any(|c| c == s.local_port.to_le_bytes());
        if seen || out.len() < (n + 1) * 2 {
            continue;
        }
        out[n * 2..n * 2 + 2].copy_from_slice(&s.local_port.to_le_bytes());
        n += 1;
    }
    n
}

/// Whether socket `id` of `badge` (or any of its sockets) is a loopback
/// connection or listener.
pub fn on_loopback(st: &Stack, badge: u64, id: Option<u64>) -> bool {
    st.tcp.list.iter().enumerate().any(|(i, s)| {
        id.is_none_or(|id| id == i as u64)
            && s.in_use()
            && s.owner == badge
            && (s.local_only || is_loopback(&s.remote_ip))
    })
}

/// Starts listening on `port`, for this computer only if `local`. Reply:
/// the listener's socket id.
pub fn listen(st: &mut Stack, pending: Pending, port: u16, local: bool) {
    if port == 0 {
        return reply_err(pending, EINVAL);
    }
    if st.port_reserved(pending.badge, foddi_netfilter::Proto::Tcp, port) {
        return reply_err(pending, libfoddi::syscall::EACCES);
    }
    // A port published to a container gets the network's packets first.
    if st.tcp.list.iter().any(|s| s.state == State::Listen && s.local_port == port)
        || (!local && st.nat.is_published(port))
    {
        return reply_err(pending, EEXIST);
    }
    let Some(i) = st.tcp.list.iter().position(|s| !s.in_use()) else {
        return reply_err(pending, ENOMEM);
    };
    let s = &mut st.tcp.list[i];
    s.reset();
    s.state = State::Listen;
    s.local_only = local;
    s.owner = pending.badge;
    s.local_port = port;
    reply_ok(pending, &[i as u64]);
}

/// Takes the next established connection of listener `id`; waits for one
/// unless `nowait`. Reply: socket id, peer address, peer port.
pub fn accept(st: &mut Stack, pending: Pending, id: u64, nowait: bool) {
    let Some(l) = owned(st, id, pending.badge) else { return reply_err(pending, EBADF) };
    if st.tcp.list[l].state != State::Listen || st.tcp.list[l].connect.is_some() {
        return reply_err(pending, EINVAL);
    }
    let ready = st.tcp.list.iter().position(|s| {
        s.listener == Some(l) && !matches!(s.state, State::SynReceived | State::Closed)
    });
    match ready {
        Some(i) => accept_into(st, i, pending),
        None if nowait => reply_err(pending, EAGAIN),
        None => st.tcp.list[l].connect = Some(pending),
    }
}

fn owned(st: &Stack, id: u64, badge: u64) -> Option<usize> {
    let i = id as usize;
    let s = st.tcp.list.get(i)?;
    (s.in_use() && s.listener.is_none() && s.owner == badge).then_some(i)
}

pub fn send(st: &mut Stack, pending: Pending, id: u64, data: &[u8]) {
    let Some(i) = owned(st, id, pending.badge) else { return reply_err(pending, EBADF) };
    let s = &mut st.tcp.list[i];
    if s.close_requested || !matches!(s.state, State::Established | State::CloseWait) {
        return reply_err(pending, EPIPE);
    }
    let n = data.len().min(TX_BUF - s.tx_len);
    let ring = tx(i);
    for (k, &b) in data[..n].iter().enumerate() {
        ring[(s.tx_start + s.tx_len + k) % TX_BUF] = b;
    }
    s.tx_len += n;
    reply_ok(pending, &[n as u64]);
    output(st, i, libfoddi::syscall::uptime_ms());
}

/// Turns keep-alive on or off for connection `id`.
pub fn keepalive(st: &mut Stack, pending: Pending, id: u64, on: bool) {
    let Some(i) = owned(st, id, pending.badge) else { return reply_err(pending, EBADF) };
    let s = &mut st.tcp.list[i];
    s.keepalive = on;
    s.ka_probes = 0;
    reply_ok(pending, &[]);
}

pub fn recv(
    st: &mut Stack,
    pending: Pending,
    id: u64,
    max: usize,
    nowait: bool,
    buf: &'static mut [u8],
) {
    let Some(i) = owned(st, id, pending.badge) else { return reply_err(pending, EBADF) };
    let s = &mut st.tcp.list[i];
    if s.waiting.is_some() || s.state == State::Listen {
        return reply_err(pending, EINVAL);
    }
    if nowait && !s.readable() {
        return reply_err(pending, EAGAIN);
    }
    s.waiting = Some(Waiting { pending, max, buf: buf.as_mut_ptr(), buf_len: buf.len() });
    deliver(st, i);
}

pub fn close(st: &mut Stack, pending: Pending, id: u64) {
    let Some(i) = owned(st, id, pending.badge) else { return reply_err(pending, EBADF) };
    let s = &mut st.tcp.list[i];
    if let Some(w) = s.waiting.take() {
        reply_ok(w.pending, &[0]);
    }
    match s.state {
        State::Listen => {
            if let Some(p) = s.connect.take() {
                reply_err(p, EBADF);
            }
            s.reset();
            // Connections nobody accepted are reset.
            for c in 0..MAX_SOCKETS {
                if st.tcp.list[c].listener == Some(i) {
                    abort(st, c);
                }
            }
        }
        State::Closed => s.reset(),
        _ => {
            s.close_requested = true;
            // The slot is freed when the close handshake ends.
            s.server_side = false;
            output(st, i, libfoddi::syscall::uptime_ms());
        }
    }
    reply_ok(pending, &[]);
}

/// Resets connection `i` and frees it.
fn abort(st: &mut Stack, i: usize) {
    let s = &st.tcp.list[i];
    if !matches!(s.state, State::Closed | State::Listen) {
        let seq = s.snd_nxt;
        segment(st, i, seq, RST | ACK, 0, 0);
    }
    st.tcp.list[i].reset();
}

/// The sockets of `badge` that are ready: (readable or acceptable,
/// writable among `want_write`). Bit n stands for socket n.
pub fn ready(st: &Stack, badge: u64, want_write: u64) -> (u64, u64) {
    let (mut r, mut w) = (0u64, 0u64);
    for (n, s) in st.tcp.list.iter().enumerate() {
        if !s.in_use() || s.owner != badge || s.listener.is_some() {
            continue;
        }
        let bit = 1u64 << n;
        let readable = if s.state == State::Listen {
            st.tcp.list.iter().any(|c| {
                c.listener == Some(n) && !matches!(c.state, State::SynReceived | State::Closed)
            })
        } else {
            s.readable()
        };
        if readable {
            r |= bit;
        }
        let writable = match s.state {
            State::Established | State::CloseWait => TX_BUF - s.tx_len >= MSS,
            State::Closed => true,
            _ => false,
        };
        if want_write & bit != 0 && writable && !s.close_requested {
            w |= bit;
        }
    }
    (r, w)
}
