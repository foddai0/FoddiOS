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
/// Restarts into a waiting update by itself at night, 03:00-04:59 local
/// time (`data[0]` 1), or only when the user asks (0, the default). For
/// servers without anyone at the screen. Reply: the status.
pub const UPDATE_AUTO_RESTART: u64 = 7;
/// (Label 4 is the notification centre's `UPDATE_WATCH`, 5 is unused.)
/// Bundled app number `data[0]` (from 0): reply `data[0..2]` its id,
/// `data[2]` build, `data[3]` version name, `data[4]` 1 when an update
/// installed on its own runs, 0 for the system's copy; `ENOENT` past the
/// last one.
pub const UPDATE_APP_INFO: u64 = 6;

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

/// A status reply: `data[0]` state (low 8 bits; bit 8: restarts into
/// updates by itself at night; bit 9: the running version came as an
/// update applied without a restart), `data[1]` running build, `data[2]`
/// pending build (0: none), `data[3]` time of the last check (ms since
/// 1970, 0: never), `data[4]` running version name, `data[5]` pending
/// version name (8 bytes each, zero padded).
#[derive(Clone, Copy, Debug)]
pub struct Status {
    pub state: State,
    pub build: u64,
    pub pending_build: u64,
    pub checked_ms: u64,
    /// Restarts into a waiting update by itself at night
    /// ([`UPDATE_AUTO_RESTART`]).
    pub auto_restart: bool,
    /// The running version was applied without a restart (ADR-0053).
    pub applied_live: bool,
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
            auto_restart: false,
            applied_live: false,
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

    /// The running version, after an update applied without a restart.
    pub fn set_running(&mut self, build: u64, name: &str) {
        self.build = build;
        self.name = name_bytes(name);
    }

    pub fn set_pending(&mut self, build: u64, name: &str) {
        self.pending_build = build;
        self.pending_name = name_bytes(name);
    }

    pub fn encode(&self, msg: &mut Message) {
        msg.data = [
            self.state.code() | (self.auto_restart as u64) << 8 | (self.applied_live as u64) << 9,
            self.build,
            self.pending_build,
            self.checked_ms,
            u64::from_le_bytes(self.name),
            u64::from_le_bytes(self.pending_name),
        ];
    }

    pub fn decode(msg: &Message) -> Status {
        Status {
            state: State::from_code(msg.data[0] & 0xff),
            auto_restart: msg.data[0] & 1 << 8 != 0,
            applied_live: msg.data[0] & 1 << 9 != 0,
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

    /// Turns restarting into updates at night on or off.
    pub fn set_auto_restart(&self, on: bool) -> Result<Status, i64> {
        let mut msg = Message::new(UPDATE_AUTO_RESTART);
        msg.data[0] = on as u64;
        ipc::call(self.ep, &mut msg)?;
        if (msg.label as i64) < 0 {
            return Err(msg.label as i64);
        }
        Ok(Status::decode(&msg))
    }

    /// Restarts into the pending update; returns only on error.
    pub fn restart(&self) -> Result<(), i64> {
        self.call(UPDATE_RESTART).map(|_| ())
    }

    /// Bundled app number `index`, or `None` past the last one.
    pub fn app_info(&self, index: u64) -> Result<Option<AppInfo>, i64> {
        let mut msg = Message::new(UPDATE_APP_INFO);
        msg.data[0] = index;
        ipc::call(self.ep, &mut msg)?;
        match msg.label as i64 {
            0 => {
                let mut id = [0u8; 16];
                id[..8].copy_from_slice(&msg.data[0].to_le_bytes());
                id[8..].copy_from_slice(&msg.data[1].to_le_bytes());
                Ok(Some(AppInfo {
                    id,
                    build: msg.data[2],
                    name: msg.data[3].to_le_bytes(),
                    updated: msg.data[4] == 1,
                }))
            }
            crate::syscall::ENOENT => Ok(None),
            e => Err(e),
        }
    }
}

/// A bundled app as `updated` reports it.
#[derive(Clone, Copy, Debug)]
pub struct AppInfo {
    id: [u8; 16],
    pub build: u64,
    name: [u8; 8],
    /// True when an update installed on its own runs, false for the
    /// system's copy.
    pub updated: bool,
}

impl AppInfo {
    /// The app id, which is its program name (`browser`).
    pub fn id(&self) -> &str {
        let n = self.id.iter().position(|&c| c == 0).unwrap_or(16);
        core::str::from_utf8(&self.id[..n]).unwrap_or("?")
    }

    /// The version name, such as `1.0.0`.
    pub fn name(&self) -> &str {
        name_str(&self.name)
    }
}
