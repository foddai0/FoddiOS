//! The protocol of `securityd`, the Security Center's service (A4,
//! ADR-0035). init gives it an endpoint to receive on; `claude-d` calls it
//! with badge [`BADGE_CLAUDE`], the Security page of Settings with
//! [`BADGE_SETTINGS`]. A reply's label is 0 or a negative error code.

use crate::ipc::{self, Handle, Message};

pub const BADGE_CLAUDE: u64 = 1;
pub const BADGE_SETTINGS: u64 = 2;

/// Gives securityd a memory object (`cap`, at least [`REPORT_SIZE`] bytes)
/// to write reports into, one per badge.
pub const SECURITY_ATTACH: u64 = 1;
/// Writes the security report (English text, for Claude) into the attached
/// buffer. Reply: `data[0]` its length.
pub const SECURITY_REPORT: u64 = 2;

/// The counts of what was found, for the score (`foddi_scan::score`).
/// Reply: `data[0..3]` the packed `Summary`. Needs no buffer.
pub const SECURITY_SUMMARY: u64 = 3;

/// Undoes a fix (Settings' badge only, ADR-0061): the history line's undo
/// is in the attached buffer, `data[0]` its length. `restore:<stored>`
/// puts a file back from the quarantine (known malicious files are refused
/// with `EPERM`; `EEXIST` when a file is back at the original path);
/// `allow:<proto>/<port>/<scope>/<name>,...` opens firewall rules again.
pub const SECURITY_UNDO: u64 = 4;

/// Size of a report buffer.
pub const REPORT_SIZE: usize = 8 * 1024;

fn check(msg: &Message) -> Result<(), i64> {
    if (msg.label as i64) < 0 { Err(msg.label as i64) } else { Ok(()) }
}

/// Attaches a report buffer: creates [`REPORT_SIZE`] bytes, maps them at
/// `addr` (page aligned) and hands them to securityd.
pub fn attach(securityd: Handle, addr: u64) -> Result<&'static mut [u8], i64> {
    let mem = ipc::mem_create(REPORT_SIZE as u64)?;
    ipc::mem_map(mem, addr)?;
    let mut msg = Message::new(SECURITY_ATTACH);
    msg.cap = mem as u64;
    ipc::call(securityd, &mut msg)?;
    check(&msg)?;
    // SAFETY: the object was just mapped there, writable, REPORT_SIZE bytes,
    // and nothing else in this process uses that range.
    Ok(unsafe { core::slice::from_raw_parts_mut(addr as *mut u8, REPORT_SIZE) })
}

/// Asks for the report in the attached buffer; returns its length.
pub fn report(securityd: Handle) -> Result<usize, i64> {
    let mut msg = Message::new(SECURITY_REPORT);
    ipc::call(securityd, &mut msg)?;
    check(&msg)?;
    Ok((msg.data[0] as usize).min(REPORT_SIZE))
}

/// Asks for the packed counts of what was found.
pub fn summary(securityd: Handle) -> Result<[u64; 3], i64> {
    let mut msg = Message::new(SECURITY_SUMMARY);
    ipc::call(securityd, &mut msg)?;
    check(&msg)?;
    Ok([msg.data[0], msg.data[1], msg.data[2]])
}

/// Asks securityd to undo a fix, through the attached buffer `buf`.
pub fn undo(securityd: Handle, buf: &mut [u8], token: &str) -> Result<(), i64> {
    let n = token.len().min(buf.len());
    buf[..n].copy_from_slice(&token.as_bytes()[..n]);
    let mut msg = Message::new(SECURITY_UNDO);
    msg.data[0] = n as u64;
    ipc::call(securityd, &mut msg)?;
    check(&msg)
}
