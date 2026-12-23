//! The loopback interface: TCP between programs of this computer
//! (127.0.0.0/8 and ::1). Segments never reach a network card or the
//! firewall; they wait in a queue here and [`run`], called by the main
//! loop, hands them to TCP. Frames from outside that claim a loopback
//! address are dropped where they come in (RFC 1122 3.2.1.3).
//!
//! A socket listens on loopback only (`LISTEN_LOCAL`) or for the network.
//! Of the second kind only the listeners of apps also take connections
//! from loopback, as programs expect; the system's network services do
//! not, so that no program reaches them around the firewall.
//!
//! No UDP yet.

use crate::Stack;
use crate::wire::*;

const FRAME: usize = 1480;
const FRAMES: usize = 64;

struct Queue {
    data: [[u8; FRAME]; FRAMES],
    len: [u16; FRAMES],
    dst: [Addr; FRAMES],
    head: usize,
    count: usize,
}

static mut QUEUE: Queue = Queue {
    data: [[0; FRAME]; FRAMES],
    len: [0; FRAMES],
    dst: [UNSPECIFIED; FRAMES],
    head: 0,
    count: 0,
};

fn queue() -> &'static mut Queue {
    // SAFETY: netd is single-threaded and no reference to the queue is
    // kept across a call that uses it again.
    unsafe { &mut *core::ptr::addr_of_mut!(QUEUE) }
}

pub fn is_loopback(a: &Addr) -> bool {
    match as_v4(a) {
        Some(v4) => v4 >> 24 == 127,
        None => a[..15] == [0; 15] && a[15] == 1,
    }
}

/// Queues a TCP segment for this computer. False when the queue is full:
/// TCP then sends it again, as after any loss.
pub fn send(dst: &Addr, segment: &[u8]) -> bool {
    let q = queue();
    if q.count == FRAMES || segment.len() > FRAME {
        return false;
    }
    let i = (q.head + q.count) % FRAMES;
    q.data[i][..segment.len()].copy_from_slice(segment);
    q.len[i] = segment.len() as u16;
    q.dst[i] = *dst;
    q.count += 1;
    true
}

/// Delivers the queued segments, and those sent in answer.
pub fn run(st: &mut Stack) {
    let mut segment = [0u8; FRAME];
    while queue().count > 0 {
        let q = queue();
        let i = q.head;
        let (n, dst) = (q.len[i] as usize, q.dst[i]);
        segment[..n].copy_from_slice(&q.data[i][..n]);
        q.head = (i + 1) % FRAMES;
        q.count -= 1;
        // Both ends have the address the client connected to.
        crate::tcp::input(st, &dst, &segment[..n]);
    }
}
