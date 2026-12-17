//! One-shot UDP exchanges for programs (`UDP_EXCHANGE`): a datagram goes
//! to a server, and the first answer from that server's address and port
//! to the random local port it left from comes back to the caller. The
//! time service uses it for SNTP (ADR-0045). Nothing else may answer, so
//! an exchange opens no port to the rest of the network, and the firewall
//! never sees the answer.

use crate::wire::*;
use crate::{Pending, Stack, reply_err, reply_ok};
use libfoddi::net::{ENETUNREACH, ETIMEDOUT};
use libfoddi::syscall::{EINVAL, ENOMEM, uptime_ms};

/// Largest datagram a program may send or receive this way.
pub const MAX_DATA: usize = 512;
const PORT_BASE: u16 = 49152;
const PORT_COUNT: u16 = 16384;
const DEFAULT_TIMEOUT_MS: u64 = 2000;
const MAX_TIMEOUT_MS: u64 = 10_000;

#[derive(Clone, Copy)]
pub struct Exchange {
    pending: Pending,
    to: Addr,
    port: u16,
    local_port: u16,
    data: [u8; MAX_DATA],
    len: usize,
    sent: bool,
    deadline: u64,
    /// The client's buffer, for the answer.
    out: *mut u8,
}

pub struct Exchanges {
    list: [Option<Exchange>; 8],
}

impl Exchanges {
    pub const fn new() -> Exchanges {
        Exchanges { list: [None; 8] }
    }
}

impl Stack {
    /// Starts an exchange: `data` to `to`:`port`, waiting `timeout_ms`
    /// (0: 2 s) for the answer.
    pub fn udp_exchange(
        &mut self,
        pending: Pending,
        to: Addr,
        port: u16,
        data: &[u8],
        timeout_ms: u64,
        out: &mut [u8],
    ) {
        if port == 0 || data.is_empty() || data.len() > MAX_DATA || timeout_ms > MAX_TIMEOUT_MS {
            return reply_err(pending, EINVAL);
        }
        if !self.reachable(&to) {
            return reply_err(pending, ENETUNREACH);
        }
        let Some(slot) = self.udp.list.iter().position(Option::is_none) else {
            return reply_err(pending, ENOMEM);
        };
        let mut r = [0u8; 2];
        libfoddi::syscall::random(&mut r);
        let timeout = if timeout_ms == 0 { DEFAULT_TIMEOUT_MS } else { timeout_ms };
        let mut x = Exchange {
            pending,
            to,
            port,
            local_port: PORT_BASE + u16::from_le_bytes(r) % PORT_COUNT,
            data: [0; MAX_DATA],
            len: data.len(),
            sent: false,
            deadline: uptime_ms() + timeout,
            out: out.as_mut_ptr(),
        };
        x.data[..data.len()].copy_from_slice(data);
        x.sent = self.send_udp_to(&to, x.local_port, port, &x.data[..x.len]);
        self.udp.list[slot] = Some(x);
    }

    /// The exchange a datagram from `src:src_port` to `dst_port` answers.
    pub fn udp_match(&self, src: &Addr, src_port: u16, dst_port: u16) -> Option<usize> {
        self.udp.list.iter().position(|x| {
            x.as_ref().is_some_and(|x| {
                x.sent && x.to == *src && x.port == src_port && x.local_port == dst_port
            })
        })
    }

    /// The answer to exchange `slot`.
    pub fn udp_answer(&mut self, slot: usize, data: &[u8]) {
        let Some(x) = self.udp.list[slot].take() else { return };
        let n = data.len().min(MAX_DATA);
        // SAFETY: `out` is the client's shared buffer (64 KiB), mapped for
        // the life of netd; the answer takes at most MAX_DATA bytes.
        let out = unsafe { core::slice::from_raw_parts_mut(x.out, n) };
        out.copy_from_slice(&data[..n]);
        reply_ok(x.pending, &[n as u64]);
    }

    /// Sends what waited for the next hop's address; ends late exchanges.
    pub fn udp_tick(&mut self, now: u64) {
        for i in 0..self.udp.list.len() {
            let Some(mut x) = self.udp.list[i] else { continue };
            if now >= x.deadline {
                self.udp.list[i] = None;
                reply_err(x.pending, ETIMEDOUT);
                continue;
            }
            if !x.sent {
                x.sent = self.send_udp_to(&x.to, x.local_port, x.port, &x.data[..x.len]);
                self.udp.list[i] = Some(x);
            }
        }
    }
}
