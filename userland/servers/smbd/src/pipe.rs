//! The `srvsvc` named pipe on `IPC$`: just enough DCE/RPC (C706,
//! [MS-RPCE]) and [MS-SRVS] NetrShareEnum for clients to list the
//! shares (`smbclient -L`, the Windows network view, macOS's "Connect to
//! Server").

use crate::shares::{Shares, Who};
use foddi_smb::{le, util};

const BIND: u8 = 11;
const BIND_ACK: u8 = 12;
const REQUEST: u8 = 0;
const RESPONSE: u8 = 2;
const FAULT: u8 = 3;

/// NDR transfer syntax 8a885d04-1ceb-11c9-9fe8-08002b104860 version 2.
const NDR: [u8; 20] = [
    0x04, 0x5d, 0x88, 0x8a, 0xeb, 0x1c, 0xc9, 0x11, 0x9f, 0xe8, 0x08, 0x00, 0x2b, 0x10, 0x48, 0x60,
    2, 0, 0, 0,
];
/// srvsvc interface 4b324fc8-1670-01d3-1278-5a47bf6ee188 version 3.0.
const SRVSVC: [u8; 16] = [
    0xc8, 0x4f, 0x32, 0x4b, 0x70, 0x16, 0xd3, 0x01, 0x12, 0x78, 0x5a, 0x47, 0xbf, 0x6e, 0xe1, 0x88,
];

/// STYPE_DISKTREE and STYPE_IPC | STYPE_SPECIAL.
const DISKTREE: u32 = 0;
const IPC: u32 = 0x8000_0003;

/// The pipes a client may open.
pub fn known(name: &str) -> bool {
    let n = name.trim_start_matches('\\');
    n.eq_ignore_ascii_case("srvsvc")
}

/// An NDR writer (little endian, 4-byte alignment for strings).
struct Ndr<'a> {
    b: &'a mut [u8],
    at: usize,
    ok: bool,
}

impl Ndr<'_> {
    fn u32(&mut self, v: u32) {
        match self.b.get_mut(self.at..self.at + 4) {
            Some(d) => d.copy_from_slice(&v.to_le_bytes()),
            None => self.ok = false,
        }
        self.at += 4;
    }

    /// A conformant varying UTF-16 string with its terminating NUL.
    fn string(&mut self, s: &str) {
        let n = s.encode_utf16().count() as u32 + 1;
        self.u32(n);
        self.u32(0);
        self.u32(n);
        let mut tmp = [0u8; 128];
        let len = util::utf16_encode(s, &mut tmp).unwrap_or(0);
        match self.b.get_mut(self.at..self.at + len + 2) {
            Some(d) => {
                d[..len].copy_from_slice(&tmp[..len]);
                d[len..].fill(0);
            }
            None => self.ok = false,
        }
        self.at += len + 2;
        while !self.at.is_multiple_of(4) {
            if let Some(b) = self.b.get_mut(self.at) {
                *b = 0;
            }
            self.at += 1;
        }
    }
}

/// Fills in a PDU header at `out[..16]`.
fn header(out: &mut [u8], kind: u8, len: usize, call_id: u32) {
    out[..16].fill(0);
    out[0] = 5;
    out[2] = kind;
    out[3] = 0x03; // first and last fragment
    out[4] = 0x10; // little endian, ASCII, IEEE floats
    le::put16(out, 8, len as u16);
    le::put32(out, 12, call_id);
}

/// Handles one PDU written to the pipe; the answer goes to `out`.
/// Returns its length (0: nothing to answer).
pub fn transact(shares: &Shares, who: &Who, input: &[u8], out: &mut [u8]) -> usize {
    if input.len() < 16 || input[0] != 5 || out.len() < 512 {
        return 0;
    }
    let call_id = le::u32(input, 12);
    match input[2] {
        BIND => bind(input, out, call_id),
        REQUEST => request(shares, who, input, out, call_id),
        _ => 0,
    }
}

fn bind(input: &[u8], out: &mut [u8], call_id: u32) -> usize {
    if input.len() < 28 {
        return 0;
    }
    let count = input[24] as usize;
    // max_xmit_frag, max_recv_frag, assoc_group_id
    le::put16(out, 16, 4280);
    le::put16(out, 18, 4280);
    le::put32(out, 20, 0x1234);
    let port = b"\\PIPE\\srvsvc\0";
    le::put16(out, 24, port.len() as u16);
    out[26..26 + port.len()].copy_from_slice(port);
    let mut at = (26 + port.len()).div_ceil(4) * 4;
    out[26 + port.len()..at].fill(0);
    out[at] = count as u8;
    out[at + 1..at + 4].fill(0);
    at += 4;
    let mut p = 28;
    for _ in 0..count {
        let Some(ctx) = input.get(p..p + 24) else { return 0 };
        let n_syntax = ctx[2] as usize;
        let ours = ctx[4..20] == SRVSVC;
        let syntaxes = input.get(p + 24..p + 24 + 20 * n_syntax).unwrap_or(&[]);
        let ndr = syntaxes.chunks(20).any(|s| s == NDR);
        if ours && ndr {
            le::put16(out, at, 0); // acceptance
            le::put16(out, at + 2, 0);
            out[at + 4..at + 24].copy_from_slice(&NDR);
        } else {
            le::put16(out, at, 2); // provider rejection
            le::put16(out, at + 2, if ours { 2 } else { 1 });
            out[at + 4..at + 24].fill(0);
        }
        at += 24;
        p += 24 + 20 * n_syntax;
    }
    header(out, BIND_ACK, at, call_id);
    at
}

fn fault(out: &mut [u8], call_id: u32, status: u32) -> usize {
    out[16..32].fill(0);
    le::put32(out, 16, 32);
    le::put32(out, 24, status);
    header(out, FAULT, 32, call_id);
    32
}

fn request(shares: &Shares, who: &Who, input: &[u8], out: &mut [u8], call_id: u32) -> usize {
    if input.len() < 24 {
        return 0;
    }
    let context = le::u16(input, 20);
    let opnum = le::u16(input, 22);
    let stub = &input[24..];
    if opnum != 15 {
        // nca_s_op_rng_error: only NetrShareEnum is offered.
        return fault(out, call_id, 0x1c01_0002);
    }
    // ServerName: a unique pointer to a conformant varying string.
    let mut p = 0;
    if stub.len() < 4 {
        return fault(out, call_id, 0x1c01_0003);
    }
    if le::u32(stub, 0) != 0 {
        if stub.len() < 16 {
            return fault(out, call_id, 0x1c01_0003);
        }
        let actual = le::u32(stub, 12) as usize;
        p = (16 + actual * 2).div_ceil(4) * 4;
    } else {
        p += 4;
    }
    let level = if stub.len() >= p + 4 { le::u32(stub, p) } else { 99 };

    let (head, body) = out.split_at_mut(24);
    let mut w = Ndr { b: body, at: 0, ok: true };
    if level > 1 {
        w.u32(level);
        w.u32(level);
        w.u32(0); // no container
        w.u32(0); // total entries
        w.u32(0); // no resume handle
        w.u32(124); // ERROR_INVALID_LEVEL
    } else {
        w.u32(level);
        w.u32(level);
        w.u32(0x0002_0000); // container
        // The disk shares, then IPC$.
        let count = shares.count(who) as u32 + 1;
        w.u32(count);
        w.u32(0x0002_0004); // array
        w.u32(count);
        let mut referent = 0x0002_0008;
        let mut entry = |w: &mut Ndr, kind: u32| {
            w.u32(referent);
            referent += 4;
            if level == 1 {
                w.u32(kind);
                w.u32(referent);
                referent += 4;
            }
        };
        shares.each(who, |_, _| entry(&mut w, DISKTREE));
        entry(&mut w, IPC);
        let strings = |w: &mut Ndr, name: &str, comment: &str| {
            w.string(name);
            if level == 1 {
                w.string(comment);
            }
        };
        shares.each(who, |name, comment| strings(&mut w, name, comment));
        strings(&mut w, "IPC$", "IPC Service");
        w.u32(count);
        w.u32(0x0002_1000); // resume handle
        w.u32(0);
        w.u32(0); // WERR_OK
    }
    if !w.ok {
        return fault(out, call_id, 0x1c01_0003);
    }
    let stub_len = w.at;
    le::put32(head, 16, stub_len as u32);
    le::put16(head, 20, context);
    head[22] = 0;
    head[23] = 0;
    let total = 24 + stub_len;
    header(out, RESPONSE, total, call_id);
    total
}
