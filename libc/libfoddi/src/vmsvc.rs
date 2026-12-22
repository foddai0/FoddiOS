//! The protocol between the Virtual machines app and `vmmd`, the virtual
//! machine manager (ADR-0015, V5). init gives `vmmd` an endpoint to
//! receive on and the shell a capability to call it, which the shell
//! passes on to the app. Each reply's label is 0 or a negative error
//! code.
//!
//! A machine is known by its index in `vmmd`'s list (0 to
//! `VM_COUNT` - 1, in name order). Settings and the machine's state travel
//! as [`Info`]: `data[0]` guest (bits 0-7), switch (8-15), start with
//! FoddiOS (bit 16), shutting down (bit 17), has a snapshot (bit 18), what
//! is being copied (bits 19-20: 1 a snapshot being taken, 2 the machine
//! going back to one), the last such copy failed (bit 21), state (24-31) and the exit code of a monitor that
//! stopped (32-63, signed); `data[1]` memory in MiB (bits 0-31),
//! processors (32-39) and percent copied (40-47); `data[2..6]` the
//! name, 32 bytes, zero padded.

use crate::ipc::{self, Handle, Message};
use core::sync::atomic::{AtomicU32, Ordering};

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
/// apart. It stays after the machine ends, showing its last picture; when
/// the machine starts again it is cleared and used again. `ENOENT` if the machine has not
/// run since FoddiOS started.
pub const VM_SCREEN: u64 = 7;
/// Request `data[0]`: index, `data[2..6]`: the new name, as in [`Info`].
/// Renames the machine and its folder. Reply `data[0]`: its new index.
/// Errors: `EBUSY` while it runs, `EEXIST` when the name is taken,
/// `EINVAL` for a bad name.
pub const VM_RENAME: u64 = 8;
/// Request `data[0]`: index. Presses the machine's power button: the
/// guest is asked to shut down and turns the machine off by itself, if it
/// answers at all. `EINVAL` if it does not run or its guest has no power
/// button (the test guest).
pub const VM_SHUTDOWN: u64 = 9;
/// Request `data[0]`: index, `data[1]`: a key for the machine's keyboard
/// (see [`key_word`]). `EINVAL` if the machine does not run, `EBUSY` when
/// it has not read its last [`KEYS_MAX`] keys.
pub const VM_KEY: u64 = 10;
/// Request `data[0]`: index, `data[1]`: [`SNAPSHOT_TAKE`] (replacing the
/// one there is), [`SNAPSHOT_GO_BACK`] or [`SNAPSHOT_DELETE`]. The first two
/// go on after the reply ([`Info::copying`]); until they end the machine
/// cannot start or change. Errors: `EBUSY` while it runs or another copy is
/// under way, `ENOENT` without a snapshot, `ENOSPC` when the disk has no
/// room for the copy.
pub const VM_SNAPSHOT: u64 = 11;
pub const SNAPSHOT_TAKE: u64 = 0;
pub const SNAPSHOT_GO_BACK: u64 = 1;
pub const SNAPSHOT_DELETE: u64 = 2;

/// Bits of a machine's notification, signalled by `vmmd` to its monitor:
/// keys wait in the [`KeyRing`]; the power button was pressed.
pub const WAKE_KEYS: u64 = 1 << 41;
pub const WAKE_POWER: u64 = 1 << 42;
/// The monitor's exit code when the guest asked for a restart.
pub const EXIT_RESTART: i32 = 10;

/// The keys waiting for a machine.
pub const KEYS_MAX: usize = 256;

/// A key as `VM_KEY` and the key ring carry it: its position (a usage of
/// the HID keyboard page) in bits 0-7, the modifiers held
/// (`foddi_keymap::mods`) in bits 8-15, bit 16 when it was released.
/// 0 releases every key (the window lost the keyboard).
pub const fn key_word(position: u8, modifiers: u8, released: bool) -> u32 {
    position as u32 | (modifiers as u32) << 8 | (released as u32) << 16
}

/// Keys on their way to a monitor: a page shared by `vmmd`, which only
/// pushes, and the monitor, which only pops.
#[repr(C)]
pub struct KeyRing {
    head: AtomicU32,
    tail: AtomicU32,
    keys: [AtomicU32; KEYS_MAX],
}

const _: () = assert!(core::mem::size_of::<KeyRing>() <= 4096);

impl KeyRing {
    /// Adds a key; false when the ring is full.
    pub fn push(&self, key: u32) -> bool {
        let head = self.head.load(Ordering::Relaxed);
        if head.wrapping_sub(self.tail.load(Ordering::Acquire)) as usize >= KEYS_MAX {
            return false;
        }
        self.keys[head as usize % KEYS_MAX].store(key, Ordering::Relaxed);
        self.head.store(head.wrapping_add(1), Ordering::Release);
        true
    }

    pub fn pop(&self) -> Option<u32> {
        let tail = self.tail.load(Ordering::Relaxed);
        if tail == self.head.load(Ordering::Acquire) {
            return None;
        }
        let key = self.keys[tail as usize % KEYS_MAX].load(Ordering::Relaxed);
        self.tail.store(tail.wrapping_add(1), Ordering::Release);
        Some(key)
    }
}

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
/// Most processors a machine may have.
pub const MAX_CPUS: u32 = 4;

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

/// What a machine's disk is being copied for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Copying {
    Taking,
    GoingBack,
}

/// A machine: its name, settings and state.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Info {
    pub name: [u8; NAME_MAX],
    pub name_len: usize,
    pub guest: Guest,
    pub switch: Switch,
    pub memory_mib: u32,
    /// Processors, 1 to [`MAX_CPUS`].
    pub cpus: u32,
    pub autostart: bool,
    pub state: State,
    /// Running, and its guest was asked to shut down.
    pub stopping: bool,
    /// It has a snapshot to go back to.
    pub snapshot: bool,
    /// Off, and its disk is being copied: which way, and how much is done.
    pub copying: Option<Copying>,
    pub percent: u8,
    /// The last copy ended with an error; nothing was replaced.
    pub copy_failed: bool,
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

/// A name in `data[2..6]`, zero padded.
fn encode_name(name: &[u8; NAME_MAX], msg: &mut Message) {
    for (i, chunk) in name.chunks(8).enumerate() {
        let mut w = [0u8; 8];
        w.copy_from_slice(chunk);
        msg.data[2 + i] = u64::from_le_bytes(w);
    }
}

/// The name in `data[2..6]` and its length.
pub fn decode_name(msg: &Message) -> ([u8; NAME_MAX], usize) {
    let mut name = [0u8; NAME_MAX];
    for i in 0..4 {
        name[i * 8..i * 8 + 8].copy_from_slice(&msg.data[2 + i].to_le_bytes());
    }
    let len = name.iter().position(|&b| b == 0).unwrap_or(NAME_MAX);
    (name, len)
}

impl Info {
    pub fn new(name: &str, guest: Guest, switch: Switch, memory_mib: u32) -> Info {
        let mut i = Info {
            name: [0; NAME_MAX],
            name_len: 0,
            guest,
            switch,
            memory_mib,
            cpus: 1,
            autostart: false,
            state: State::Off,
            stopping: false,
            snapshot: false,
            copying: None,
            percent: 0,
            copy_failed: false,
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
            | (self.stopping as u64) << 17
            | (self.snapshot as u64) << 18
            | self.copying.map_or(0, |c| c as u64 + 1) << 19
            | (self.copy_failed as u64) << 21
            | self.state.code() << 24
            | (self.exit_code as u32 as u64) << 32;
        msg.data[1] =
            self.memory_mib as u64 | (self.cpus as u64) << 32 | (self.percent as u64) << 40;
        encode_name(&self.name, msg);
    }

    /// None for an unknown guest or switch.
    pub fn decode(msg: &Message) -> Option<Info> {
        let w = msg.data[0];
        let (name, name_len) = decode_name(msg);
        Some(Info {
            name,
            name_len,
            guest: Guest::from_code(w & 0xff)?,
            switch: Switch::from_code(w >> 8 & 0xff)?,
            autostart: w >> 16 & 1 != 0,
            stopping: w >> 17 & 1 != 0,
            snapshot: w >> 18 & 1 != 0,
            copying: match w >> 19 & 3 {
                1 => Some(Copying::Taking),
                2 => Some(Copying::GoingBack),
                _ => None,
            },
            percent: (msg.data[1] >> 40) as u8,
            copy_failed: w >> 21 & 1 != 0,
            state: State::from_code(w >> 24 & 0xff),
            exit_code: (w >> 32) as u32 as i32,
            memory_mib: msg.data[1] as u32,
            cpus: (msg.data[1] >> 32 & 0xff) as u32,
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

    /// Asks the guest to shut down (see [`VM_SHUTDOWN`]).
    pub fn shut_down(&self, index: usize) -> Result<(), i64> {
        let mut msg = Message::new(VM_SHUTDOWN);
        msg.data[0] = index as u64;
        self.call(&mut msg)
    }

    /// Takes, goes back to or deletes the machine's snapshot (see
    /// [`VM_SNAPSHOT`]).
    pub fn snapshot(&self, index: usize, what: u64) -> Result<(), i64> {
        let mut msg = Message::new(VM_SNAPSHOT);
        msg.data[0] = index as u64;
        msg.data[1] = what;
        self.call(&mut msg)
    }

    /// Renames a machine that is off; its index may change.
    pub fn rename(&self, index: usize, name: &str) -> Result<usize, i64> {
        if name.len() > NAME_MAX {
            return Err(crate::syscall::EINVAL);
        }
        let mut msg = Message::new(VM_RENAME);
        msg.data[0] = index as u64;
        let mut padded = [0; NAME_MAX];
        padded[..name.len()].copy_from_slice(name.as_bytes());
        encode_name(&padded, &mut msg);
        self.call(&mut msg)?;
        Ok(msg.data[0] as usize)
    }

    /// Sends a key ([`key_word`]) to the machine's keyboard.
    pub fn key(&self, index: usize, key: u32) -> Result<(), i64> {
        let mut msg = Message::new(VM_KEY);
        msg.data[0] = index as u64;
        msg.data[1] = key as u64;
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
