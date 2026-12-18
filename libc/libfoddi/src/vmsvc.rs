//! The protocol between the Virtual machines app and `vmmd`, the virtual
//! machine manager (ADR-0015, V5). init gives `vmmd` an endpoint to
//! receive on and the shell a capability to call it, which the shell
//! passes on to the app. Each reply's label is 0 or a negative error
//! code.
//!
//! A machine is known by its index in `vmmd`'s list (0 to
//! `VM_COUNT` - 1, in name order). Settings and the machine's state travel
//! as [`Info`]: `data[0]` guest (bits 0-7), switch (8-15), start with
//! FoddiOS (bit 16), state (24-31) and the exit code of a monitor that
//! stopped (32-63, signed); `data[1]` memory in MiB; `data[2..6]` the
//! name, 32 bytes, zero padded.

use crate::ipc::{self, Handle, Message};

/// Reply `data[0]`: how many machines there are.
pub const VM_COUNT: u64 = 1;
/// Request `data[0]`: index. Reply: [`Info`].
pub const VM_INFO: u64 = 2;
/// Request: [`Info`] (its state is ignored). Reply `data[0]`: the new
/// machine's index. Errors: `EEXIST` (the name is taken), `EINVAL` (a bad
/// name or setting), `ENOSPC` (no room for another machine).
pub const VM_CREATE: u64 = 3;
/// Request `data[0]`: index. Starts the machine (`EBUSY` if it runs).
pub const VM_START: u64 = 4;
/// Request `data[0]`: index. Stops the machine at once (like pulling
/// its power cord).
pub const VM_STOP: u64 = 5;
/// Request: [`Info`] with the new settings, its name naming the machine.
/// Refused (`EBUSY`) while the machine runs.
pub const VM_SET: u64 = 6;
/// Request `data[0]`: index. Reply `cap`: the machine's screen, a memory
/// object (`READ` only) of [`SCREEN_WIDTH`] x [`SCREEN_HEIGHT`] pixels, 32
/// bits each (blue, green, red, unused), rows [`SCREEN_WIDTH`] pixels
/// apart. It stays after the machine ends, showing its last picture, until
/// the machine starts again with a new one. `ENOENT` if the machine has not
/// run since FoddiOS started.
pub const VM_SCREEN: u64 = 7;

/// The size of a machine's screen.
pub const SCREEN_WIDTH: i32 = 800;
pub const SCREEN_HEIGHT: i32 = 600;
/// The size of its memory object.
pub const SCREEN_BYTES: u64 = 2 << 20;

/// Longest machine name.
pub const NAME_MAX: usize = 32;
/// Most machines `vmmd` keeps.
pub const MAX_MACHINES: usize = 16;
/// Memory a machine may have, in MiB.
pub const MIN_MEMORY_MIB: u32 = 16;
pub const MAX_MEMORY_MIB: u32 = 3072;

/// What runs in the machine.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Guest {
    /// FoddiOS's own small test guest (`/boot/vm-guest`).
    Test,
    /// Linux, booted from `bzImage` (and `initramfs.gz`, `disk.img`) in
    /// the machine's folder.
    Linux,
}

/// The virtual switch the machine's network card is on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Switch {
    External,
    Internal,
    Nat,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Off,
    Running,
    /// The monitor stopped with an error (see [`Info::exit_code`]).
    Failed,
}

impl Guest {
    pub fn code(self) -> u64 {
        self as u64
    }
    pub fn from_code(c: u64) -> Option<Guest> {
        [Guest::Test, Guest::Linux].get(c as usize).copied()
    }
    pub fn name(self) -> &'static str {
        match self {
            Guest::Test => "test",
            Guest::Linux => "linux",
        }
    }
    pub fn by_name(s: &str) -> Option<Guest> {
        [Guest::Test, Guest::Linux].into_iter().find(|g| g.name() == s)
    }
}

impl Switch {
    pub fn code(self) -> u64 {
        self as u64
    }
    pub fn from_code(c: u64) -> Option<Switch> {
        [Switch::External, Switch::Internal, Switch::Nat].get(c as usize).copied()
    }
    pub fn name(self) -> &'static str {
        match self {
            Switch::External => "external",
            Switch::Internal => "internal",
            Switch::Nat => "nat",
        }
    }
    pub fn by_name(s: &str) -> Option<Switch> {
        [Switch::External, Switch::Internal, Switch::Nat].into_iter().find(|w| w.name() == s)
    }
}

impl State {
    pub fn code(self) -> u64 {
        self as u64
    }
    pub fn from_code(c: u64) -> State {
        match c {
            1 => State::Running,
            2 => State::Failed,
            _ => State::Off,
        }
    }
}

/// A machine: its name, settings and state.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Info {
    pub name: [u8; NAME_MAX],
    pub name_len: usize,
    pub guest: Guest,
    pub switch: Switch,
    pub memory_mib: u32,
    pub autostart: bool,
    pub state: State,
    pub exit_code: i32,
}

/// A name `vmmd` accepts: 1 to 32 letters, digits, spaces, `-` and `_`,
/// not starting or ending with a space. It is also the folder's name.
pub fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= NAME_MAX
        && !s.starts_with(' ')
        && !s.ends_with(' ')
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b" -_".contains(&b))
}

impl Info {
    pub fn new(name: &str, guest: Guest, switch: Switch, memory_mib: u32) -> Info {
        let mut i = Info {
            name: [0; NAME_MAX],
            name_len: 0,
            guest,
            switch,
            memory_mib,
            autostart: false,
            state: State::Off,
            exit_code: 0,
        };
        i.set_name(name);
        i
    }

    pub fn name(&self) -> &str {
        core::str::from_utf8(&self.name[..self.name_len]).unwrap_or("")
    }

    pub fn set_name(&mut self, name: &str) {
        let n = name.len().min(NAME_MAX);
        self.name = [0; NAME_MAX];
        self.name[..n].copy_from_slice(&name.as_bytes()[..n]);
        self.name_len = n;
    }

    pub fn encode(&self, msg: &mut Message) {
        msg.data[0] = self.guest.code()
            | self.switch.code() << 8
            | (self.autostart as u64) << 16
            | self.state.code() << 24
            | (self.exit_code as u32 as u64) << 32;
        msg.data[1] = self.memory_mib as u64;
        for (i, chunk) in self.name.chunks(8).enumerate() {
            let mut w = [0u8; 8];
            w.copy_from_slice(chunk);
            msg.data[2 + i] = u64::from_le_bytes(w);
        }
    }

    /// None for an unknown guest or switch.
    pub fn decode(msg: &Message) -> Option<Info> {
        let w = msg.data[0];
        let mut name = [0u8; NAME_MAX];
        for i in 0..4 {
            name[i * 8..i * 8 + 8].copy_from_slice(&msg.data[2 + i].to_le_bytes());
        }
        let name_len = name.iter().position(|&b| b == 0).unwrap_or(NAME_MAX);
        Some(Info {
            name,
            name_len,
            guest: Guest::from_code(w & 0xff)?,
            switch: Switch::from_code(w >> 8 & 0xff)?,
            autostart: w >> 16 & 1 != 0,
            state: State::from_code(w >> 24 & 0xff),
            exit_code: (w >> 32) as u32 as i32,
            memory_mib: msg.data[1].min(u32::MAX as u64) as u32,
        })
    }
}

/// A connection to `vmmd`.
pub struct Vms {
    ep: Handle,
}

impl Vms {
    pub fn new(ep: Handle) -> Vms {
        Vms { ep }
    }

    fn call(&self, msg: &mut Message) -> Result<(), i64> {
        ipc::call(self.ep, msg)?;
        crate::fs::check(msg)
    }

    pub fn count(&self) -> Result<usize, i64> {
        let mut msg = Message::new(VM_COUNT);
        self.call(&mut msg)?;
        Ok(msg.data[0] as usize)
    }

    pub fn info(&self, index: usize) -> Result<Info, i64> {
        let mut msg = Message::new(VM_INFO);
        msg.data[0] = index as u64;
        self.call(&mut msg)?;
        Info::decode(&msg).ok_or(crate::syscall::EINVAL)
    }

    pub fn create(&self, info: &Info) -> Result<usize, i64> {
        let mut msg = Message::new(VM_CREATE);
        info.encode(&mut msg);
        self.call(&mut msg)?;
        Ok(msg.data[0] as usize)
    }

    pub fn set(&self, info: &Info) -> Result<(), i64> {
        let mut msg = Message::new(VM_SET);
        info.encode(&mut msg);
        self.call(&mut msg)
    }

    pub fn start(&self, index: usize) -> Result<(), i64> {
        let mut msg = Message::new(VM_START);
        msg.data[0] = index as u64;
        self.call(&mut msg)
    }

    pub fn stop(&self, index: usize) -> Result<(), i64> {
        let mut msg = Message::new(VM_STOP);
        msg.data[0] = index as u64;
        self.call(&mut msg)
    }

    /// The machine's screen (see [`VM_SCREEN`]): a new handle each time,
    /// which the caller closes when done.
    pub fn screen(&self, index: usize) -> Result<Handle, i64> {
        let mut msg = Message::new(VM_SCREEN);
        msg.data[0] = index as u64;
        self.call(&mut msg)?;
        if msg.cap == ipc::NO_CAP {
            return Err(crate::syscall::ENOENT);
        }
        Ok(msg.cap as Handle)
    }
}
