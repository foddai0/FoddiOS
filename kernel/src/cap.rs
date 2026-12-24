//! Capabilities: unforgeable references to kernel objects.
//!
//! Every process owns a capability table. User code names a capability by
//! its index in the table (a "handle"); the kernel checks the handle and the
//! rights it carries on every system call. A process can only use objects
//! it was given, and can pass a capability on (possibly with fewer rights)
//! in an IPC message.

use crate::ipc::{Endpoint, Notification};
use crate::mm::memobj::MemoryObject;
use alloc::sync::Arc;
use alloc::vec::Vec;

/// Access rights carried by a capability (bit flags).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rights(pub u32);

impl Rights {
    pub const READ: Rights = Rights(1 << 0);
    pub const WRITE: Rights = Rights(1 << 1);
    /// Call an endpoint / signal a notification.
    pub const SEND: Rights = Rights(1 << 2);
    /// Receive on an endpoint / wait on a notification.
    pub const RECV: Rights = Rights(1 << 3);
    /// Copy the capability (or send it in a message).
    pub const GRANT: Rights = Rights(1 << 4);
    pub const ALL: Rights = Rights(0x1f);

    pub const fn contains(self, other: Rights) -> bool {
        self.0 & other.0 == other.0
    }

    pub const fn union(self, other: Rights) -> Rights {
        Rights(self.0 | other.0)
    }

    pub const fn intersect(self, other: Rights) -> Rights {
        Rights(self.0 & other.0)
    }
}

/// A kernel object a capability can refer to.
#[derive(Clone)]
pub enum Object {
    /// An endpoint and the badge that calls through this capability carry
    /// (0 = unbadged). Servers use badges to tell their clients apart.
    Endpoint(Arc<Endpoint>, u64),
    Notification(Arc<Notification>),
    Memory(Arc<MemoryObject>),
    /// A device interrupt line (Global System Interrupt number).
    Irq(u32),
    /// A range of I/O ports `[base, base + count)`.
    IoPorts {
        base: u16,
        count: u16,
    },
    /// A message-signalled interrupt vector.
    Msi(u8),
    /// Root right to allocate MSI vectors (held by the device manager).
    IrqControl,
    /// Root right to wrap device registers (physical ranges outside RAM)
    /// in memory objects (held by the device manager).
    DeviceMemory,
    /// A process started by the holder (to watch it or read its exit code).
    Process(Arc<crate::proc::ProcessStatus>),
    /// Root right over the whole system: list and end processes, change
    /// their priority, power off and restart (held by init, handed to the
    /// shell and the Task Manager).
    System,
    /// Root right to create virtual machines.
    Hypervisor,
    /// A virtual machine's guest-physical address space.
    Vm(Arc<crate::hv::Vm>),
    /// A virtual processor.
    Vcpu(Arc<crate::hv::Vcpu>),
}

#[derive(Clone)]
pub struct Capability {
    pub object: Object,
    pub rights: Rights,
    /// Counts this capability on its endpoint while it can receive.
    _recv: Option<RecvGuard>,
}

impl Capability {
    pub fn new(object: Object, rights: Rights) -> Capability {
        let recv = match &object {
            Object::Endpoint(ep, _) if rights.contains(Rights::RECV) => Some(RecvGuard::new(ep)),
            _ => None,
        };
        Capability { object, rights, _recv: recv }
    }
}

/// Keeps an endpoint's count of RECV capabilities: one per guard, so the
/// endpoint knows when nobody can answer its callers any more.
pub struct RecvGuard(Arc<Endpoint>);

impl RecvGuard {
    fn new(ep: &Arc<Endpoint>) -> RecvGuard {
        ep.recv_cap_added();
        RecvGuard(ep.clone())
    }
}

impl Clone for RecvGuard {
    fn clone(&self) -> RecvGuard {
        RecvGuard::new(&self.0)
    }
}

impl Drop for RecvGuard {
    fn drop(&mut self) {
        self.0.recv_cap_dropped();
    }
}

/// Index of a capability in a process's table.
pub type Handle = u32;

/// Maximum number of capabilities per process.
pub const MAX_CAPS: usize = 1024;

#[derive(Default)]
pub struct CapTable {
    slots: Vec<Option<Capability>>,
}

impl CapTable {
    /// Stores a capability in the lowest free slot.
    pub fn insert(&mut self, cap: Capability) -> Option<Handle> {
        if let Some(i) = self.slots.iter().position(Option::is_none) {
            self.slots[i] = Some(cap);
            return Some(i as Handle);
        }
        if self.slots.len() >= MAX_CAPS {
            return None;
        }
        self.slots.push(Some(cap));
        Some((self.slots.len() - 1) as Handle)
    }

    pub fn get(&self, handle: Handle) -> Option<&Capability> {
        self.slots.get(handle as usize)?.as_ref()
    }

    pub fn remove(&mut self, handle: Handle) -> Option<Capability> {
        self.slots.get_mut(handle as usize)?.take()
    }
}

/// The sub-range `[new_base, new_base + new_count)` of the I/O port range
/// `[base, base + count)`, or `None` if it is empty or does not lie inside
/// it. `new_base` and `new_count` come from user space, so the sum is
/// checked and both must fit the port space before they are narrowed.
pub fn narrow_io_ports(base: u16, count: u16, new_base: u64, new_count: u64) -> Option<(u16, u16)> {
    if new_count == 0 || new_base < u64::from(base) {
        return None;
    }
    let end = new_base.checked_add(new_count)?;
    if end > u64::from(base) + u64::from(count) {
        return None;
    }
    Some((u16::try_from(new_base).ok()?, u16::try_from(new_count).ok()?))
}
