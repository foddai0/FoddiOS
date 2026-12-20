//! The protocol between `updated` and `init` for updates without a restart
//! (ADR-0053). init owns every service's endpoints, so a service it starts
//! again from a new image keeps its clients: their capabilities name
//! init's endpoints, not the process. Only `updated` gets a capability to
//! init's supervisor endpoint. Each reply's label is 0 or a negative error
//! code.

use crate::ipc::{self, Handle, Message};

/// Restarts service `data[0..2]` (its name, zero padded) from the ELF image
/// in the attached memory object (the first `data[2]` bytes). init ends
/// the running process, starts the new image with the same capabilities
/// and arguments, and keeps it if it is still running a moment later;
/// otherwise it starts the old image again and replies `EIO`. `EINVAL`
/// for a service that is not [`RESTARTABLE`]. Reply `data[0]`: the new
/// process id.
pub const RESTART_SERVICE: u64 = 1;

/// Services that can be restarted from a new image while the system runs:
/// they keep no state that their clients would lose (their settings are
/// files, and clients retry a call that the restart interrupts). Services
/// with live state (open files, TCP connections, windows) join once they
/// can hand their state over to the new process (ADR-0053).
pub const RESTARTABLE: &[&str] = &["timed", "healthd", "securityd"];

/// A service name in two words, zero padded (at most 16 bytes).
pub fn name_words(name: &str) -> Option<[u64; 2]> {
    let b = name.as_bytes();
    if b.is_empty() || b.len() > 16 {
        return None;
    }
    let mut w = [0u8; 16];
    w[..b.len()].copy_from_slice(b);
    Some([
        u64::from_le_bytes(w[..8].try_into().unwrap()),
        u64::from_le_bytes(w[8..].try_into().unwrap()),
    ])
}

/// The name in `words` (as [`name_words`] wrote it) into `out`.
pub fn name_from_words<'a>(words: [u64; 2], out: &'a mut [u8; 16]) -> &'a str {
    out[..8].copy_from_slice(&words[0].to_le_bytes());
    out[8..].copy_from_slice(&words[1].to_le_bytes());
    let n = out.iter().position(|&c| c == 0).unwrap_or(16);
    core::str::from_utf8(&out[..n]).unwrap_or("")
}

/// Asks init (through `ep`) to restart `name` from `image` (`len` bytes).
/// init receives its own capability to `image`; the caller keeps (and
/// closes) its one. Returns the new process id.
pub fn restart_service(ep: Handle, name: &str, image: Handle, len: u64) -> Result<u64, i64> {
    let words = name_words(name).ok_or(crate::syscall::EINVAL)?;
    let mut msg = Message::new(RESTART_SERVICE);
    msg.data[0] = words[0];
    msg.data[1] = words[1];
    msg.data[2] = len;
    msg.cap = image as u64;
    ipc::call(ep, &mut msg)?;
    match msg.label as i64 {
        0 => Ok(msg.data[0]),
        e => Err(e),
    }
}
