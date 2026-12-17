//! The protocol between Settings and `updated`, the update service
//! (ADR-0018). init gives `updated` an endpoint to receive on and the
//! shell a capability to call it, which the shell passes on to Settings.
//! Each reply's label is 0 or a negative error code.

use crate::ipc::{self, Handle, Message};

/// The update status. Reply: see [`Status`].
pub const UPDATE_STATUS: u64 = 1;
/// Checks for an update now (downloading and installing it when there is
/// one) and replies with the status afterwards. The call lasts as long as
/// the check.
pub const UPDATE_CHECK: u64 = 2;
/// Restarts into an installed update. Refused (`EINVAL`) when none waits;
/// otherwise there is no reply.
pub const UPDATE_RESTART: u64 = 3;
/// Signals `data[0]` (bits) on the notification passed as the message's
/// capability whenever the state changes (the shell's notification
/// centre). One watcher; a new one replaces the old.
pub const UPDATE_WATCH: u64 = 4;

/// What the update service is doing, `data[0]` of a status reply.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    /// Running live from the ISO: nothing to update.
    Live,
    /// Installed, but no update server is set.
    NoServer,
    /// Not checked yet (waiting for the network).
    NotChecked,
    /// The last check found no newer version.
    UpToDate,
    /// A newer version is installed and starts at the next restart.
    Pending,
    /// The last check failed; it is tried again later.
    Failed,
}

impl State {
    pub fn code(self) -> u64 {
        match self {
            State::Live => 0,
            State::NoServer => 1,
            State::NotChecked => 2,
            State::UpToDate => 3,
            State::Pending => 4,
            State::Failed => 5,
        }
    }

    pub fn from_code(code: u64) -> State {
        match code {
            1 => State::NoServer,
            2 => State::NotChecked,
            3 => State::UpToDate,
            4 => State::Pending,
            5 => State::Failed,
            _ => State::Live,
        }
    }
}

/// A status reply: `data[0]` state, `data[1]` running build, `data[2]`
/// pending build (0: none), `data[3]` time of the last check (ms since
/// 1970, 0: never), `data[4]` running version name, `data[5]` pending
/// version name (8 bytes each, zero padded).
#[derive(Clone, Copy, Debug)]
pub struct Status {
    pub state: State,
    pub build: u64,
    pub pending_build: u64,
    pub checked_ms: u64,
    name: [u8; 8],
    pending_name: [u8; 8],
}

fn name_str(b: &[u8; 8]) -> &str {
    let n = b.iter().position(|&c| c == 0).unwrap_or(8);
    core::str::from_utf8(&b[..n]).unwrap_or("?")
}

fn name_bytes(s: &str) -> [u8; 8] {
    let mut b = [0u8; 8];
    let n = s.len().min(8);
    b[..n].copy_from_slice(&s.as_bytes()[..n]);
    b
}

impl Status {
    pub fn new(state: State, build: u64, name: &str) -> Status {
        Status {
            state,
            build,
            pending_build: 0,
            checked_ms: 0,
            name: name_bytes(name),
            pending_name: [0; 8],
        }
    }

    /// The running version name, such as `0.2.0`.
    pub fn name(&self) -> &str {
        name_str(&self.name)
    }

    /// The pending version name (empty when none).
    pub fn pending_name(&self) -> &str {
        name_str(&self.pending_name)
    }

    pub fn set_pending(&mut self, build: u64, name: &str) {
        self.pending_build = build;
        self.pending_name = name_bytes(name);
    }

    pub fn encode(&self, msg: &mut Message) {
        msg.data = [
            self.state.code(),
            self.build,
            self.pending_build,
            self.checked_ms,
            u64::from_le_bytes(self.name),
            u64::from_le_bytes(self.pending_name),
        ];
    }

    pub fn decode(msg: &Message) -> Status {
        Status {
            state: State::from_code(msg.data[0]),
            build: msg.data[1],
            pending_build: msg.data[2],
            checked_ms: msg.data[3],
            name: msg.data[4].to_le_bytes(),
            pending_name: msg.data[5].to_le_bytes(),
        }
    }
}

/// A client of `updated`.
pub struct Updates {
    ep: Handle,
}

impl Updates {
    pub fn new(ep: Handle) -> Updates {
        Updates { ep }
    }

    fn call(&self, label: u64) -> Result<Status, i64> {
        let mut msg = Message::new(label);
        ipc::call(self.ep, &mut msg)?;
        if (msg.label as i64) < 0 {
            return Err(msg.label as i64);
        }
        Ok(Status::decode(&msg))
    }

    pub fn status(&self) -> Result<Status, i64> {
        self.call(UPDATE_STATUS)
    }

    pub fn check(&self) -> Result<Status, i64> {
        self.call(UPDATE_CHECK)
    }

    /// Signals `bits` on `notification` when the update state changes.
    pub fn watch(&self, notification: Handle, bits: u64) -> Result<(), i64> {
        let send = ipc::cap_dup(notification, ipc::rights::SEND | ipc::rights::GRANT)?;
        let mut msg = Message::new(UPDATE_WATCH);
        msg.cap = send as u64;
        msg.data[0] = bits;
        let result = ipc::call(self.ep, &mut msg).and_then(|_| {
            if (msg.label as i64) < 0 { Err(msg.label as i64) } else { Ok(()) }
        });
        let _ = ipc::cap_close(send);
        result
    }

    /// Restarts into the pending update; returns only on error.
    pub fn restart(&self) -> Result<(), i64> {
        self.call(UPDATE_RESTART).map(|_| ())
    }
}
