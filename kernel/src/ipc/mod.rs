//! Inter-process communication.
//!
//! - **Endpoints**: synchronous call/reply. A client `call`s with a short
//!   message and blocks until the server `reply`s. A server `recv`s the next
//!   message (blocking if none) and gets a one-shot reply token.
//! - **Notifications**: a word of bits. `signal` ORs bits in; `wait` blocks
//!   until some bit is set, then returns and clears them. Used for events
//!   such as interrupts forwarded to drivers (M7).
//!
//! Messages are copied by the kernel (8 words); bulk data travels through
//! shared memory objects, whose capabilities can be passed in a message.
//!
//! Single CPU: all state changes happen with interrupts disabled (the spin
//! locks guarantee it), so blocking and waking cannot race.

use crate::cap::Capability;
use crate::sched::{self, ThreadId};
use crate::sync::SpinLock;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec::Vec;

/// Number of data words in a message.
pub const MESSAGE_WORDS: usize = 6;

/// A message as the kernel stores it.
#[derive(Clone)]
pub struct Message {
    pub label: u64,
    pub data: [u64; MESSAGE_WORDS],
    /// An optional capability transferred with the message.
    pub cap: Option<Capability>,
    /// Badge of the capability the caller used (set by the kernel).
    pub badge: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum IpcError {
    /// The other side exited before answering.
    PeerGone,
    /// The reply token does not belong to a pending call of this thread.
    BadToken,
}

/// Per-thread IPC state.
#[derive(Default)]
struct Slot {
    /// Message delivered to this thread while it was receiving: (message, caller).
    incoming: Option<(Message, ThreadId)>,
    /// Reply delivered to this thread while it was waiting in `call`.
    reply: Option<Result<Message, IpcError>>,
    /// Callers waiting for a reply from this thread.
    can_reply: Vec<ThreadId>,
}

static SLOTS: SpinLock<BTreeMap<ThreadId, Slot>> = SpinLock::new(BTreeMap::new());

fn with_slot<R>(tid: ThreadId, f: impl FnOnce(&mut Slot) -> R) -> R {
    f(SLOTS.lock().entry(tid).or_default())
}

pub struct Endpoint {
    state: SpinLock<EndpointState>,
}

#[derive(Default)]
struct EndpointState {
    /// Calls waiting for a receiver: (caller, message).
    callers: VecDeque<(ThreadId, Message)>,
    /// Receivers waiting for a call.
    receivers: VecDeque<ThreadId>,
}

impl Endpoint {
    pub fn new() -> Endpoint {
        Endpoint { state: SpinLock::new(EndpointState::default()) }
    }

    /// Sends `msg` and waits for the reply.
    pub fn call(&self, msg: Message) -> Result<Message, IpcError> {
        let me = sched::current();
        crate::arch::context::without_interrupts(|| {
            let receiver = {
                let mut st = self.state.lock();
                // Skip receivers that exited while waiting.
                let mut found = None;
                while let Some(r) = st.receivers.pop_front() {
                    if sched::is_alive(r) {
                        found = Some(r);
                        break;
                    }
                }
                match found {
                    Some(r) => Some((r, msg)),
                    None => {
                        st.callers.push_back((me, msg));
                        None
                    }
                }
            };
            if let Some((r, msg)) = receiver {
                with_slot(r, |s| {
                    s.incoming = Some((msg, me));
                    s.can_reply.push(me);
                });
                sched::wake(r);
            }
            sched::prepare_block();
            sched::schedule();
        });
        with_slot(me, |s| s.reply.take()).unwrap_or(Err(IpcError::PeerGone))
    }

    /// Waits for the next call. Returns the message and the reply token.
    pub fn recv(&self) -> (Message, ThreadId) {
        let me = sched::current();
        loop {
            let got = crate::arch::context::without_interrupts(|| {
                let pending = {
                    let mut st = self.state.lock();
                    let mut found = None;
                    while let Some((caller, msg)) = st.callers.pop_front() {
                        if sched::is_alive(caller) {
                            found = Some((caller, msg));
                            break;
                        }
                    }
                    if found.is_none() {
                        st.receivers.push_back(me);
                    }
                    found
                };
                match pending {
                    Some((caller, msg)) => {
                        with_slot(me, |s| s.can_reply.push(caller));
                        Some((msg, caller))
                    }
                    None => {
                        sched::prepare_block();
                        sched::schedule();
                        with_slot(me, |s| s.incoming.take())
                    }
                }
            });
            if let Some(got) = got {
                return got;
            }
        }
    }
}

/// Answers the call identified by `token` (from [`Endpoint::recv`]).
pub fn reply(token: ThreadId, msg: Message) -> Result<(), IpcError> {
    let me = sched::current();
    let allowed = with_slot(me, |s| match s.can_reply.iter().position(|&c| c == token) {
        Some(i) => {
            s.can_reply.swap_remove(i);
            true
        }
        None => false,
    });
    if !allowed {
        return Err(IpcError::BadToken);
    }
    with_slot(token, |s| s.reply = Some(Ok(msg)));
    sched::wake(token);
    Ok(())
}

/// Cleans up when a thread exits: callers waiting for its reply get an
/// error, and its IPC state is dropped.
pub fn thread_exiting(tid: ThreadId) {
    let slot = SLOTS.lock().remove(&tid);
    if let Some(slot) = slot {
        for caller in slot.can_reply {
            with_slot(caller, |s| s.reply = Some(Err(IpcError::PeerGone)));
            sched::wake(caller);
        }
    }
}

pub struct Notification {
    state: SpinLock<NotificationState>,
}

#[derive(Default)]
struct NotificationState {
    bits: u64,
    waiter: Option<ThreadId>,
}

impl Notification {
    pub fn new() -> Notification {
        Notification { state: SpinLock::new(NotificationState::default()) }
    }

    /// Sets `bits` and wakes the waiter, if any.
    pub fn signal(&self, bits: u64) {
        let waiter = {
            let mut st = self.state.lock();
            st.bits |= bits;
            st.waiter.take()
        };
        if let Some(w) = waiter {
            sched::wake(w);
        }
    }

    /// Waits until at least one bit is set, then returns and clears them.
    pub fn wait(&self) -> u64 {
        let me = sched::current();
        loop {
            let bits = crate::arch::context::without_interrupts(|| {
                {
                    let mut st = self.state.lock();
                    if st.bits != 0 {
                        return core::mem::take(&mut st.bits);
                    }
                    st.waiter = Some(me);
                }
                sched::prepare_block();
                sched::schedule();
                0
            });
            if bits != 0 {
                return bits;
            }
        }
    }
}
