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
//! An endpoint counts the capabilities that can receive on it (RECV). When
//! the last one is gone, nobody can ever answer: queued callers get
//! `PeerGone` and later calls fail at once instead of blocking forever
//! (ADR-0028).
//!
//! All state changes happen under spin locks with interrupts disabled. A
//! thread lists itself as waiting under the lock, then blocks; a wake-up
//! from another processor that comes in between makes the block return at
//! once (`sched::wake`), so none is lost (ADR-0141).

use crate::cap::Capability;
use crate::sched::{self, ThreadId};
use crate::sync::SpinLock;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

/// Ids for endpoints and notifications, so that the thread dump of
/// [`crate::diag`] can tell which one a thread waits for.
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

/// Label of the message `recv` returns when the endpoint's bound
/// notification fires instead of a call; `data[0]` holds the bits.
pub const NOTIFICATION_LABEL: u64 = u64::MAX;
/// Reply token returned with a notification message (nothing to reply to).
pub const NO_TOKEN: ThreadId = 0;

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
    /// The waiting process was asked to end.
    Interrupted,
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
    /// A notification whose signals also wake receivers of this endpoint,
    /// so a server can wait for calls and events at the same time.
    bound: SpinLock<Option<Arc<Notification>>>,
    /// Capabilities with RECV on this endpoint (see [`crate::cap::RecvGuard`]).
    /// Decremented under `state`'s lock, so `call` sees a consistent value.
    recv_caps: AtomicUsize,
    /// Number shown in the thread dump.
    id: u64,
    /// The last thread that received on this endpoint (0: none yet): the
    /// server that a queued call is waiting for, in the thread dump.
    last_receiver: AtomicU64,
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
        Endpoint {
            state: SpinLock::new(EndpointState::default()),
            bound: SpinLock::new(None),
            recv_caps: AtomicUsize::new(0),
            id: next_id(),
            last_receiver: AtomicU64::new(0),
        }
    }

    /// A capability with RECV on this endpoint was created.
    pub(crate) fn recv_cap_added(&self) {
        self.recv_caps.fetch_add(1, Ordering::SeqCst);
    }

    /// A capability with RECV on this endpoint was dropped. When it was the
    /// last one, the queued callers can never be answered: they get
    /// `PeerGone`. Must not be called with the scheduler lock held.
    pub(crate) fn recv_cap_dropped(&self) {
        let orphans = crate::arch::context::without_interrupts(|| {
            let mut st = self.state.lock();
            if self.recv_caps.fetch_sub(1, Ordering::SeqCst) != 1 {
                return VecDeque::new();
            }
            core::mem::take(&mut st.callers)
        });
        for (caller, msg) in orphans {
            // A capability in the message is dropped here, outside the lock.
            drop(msg);
            if sched::is_alive(caller) {
                with_slot(caller, |s| s.reply = Some(Err(IpcError::PeerGone)));
                sched::wake(caller);
            }
        }
    }

    /// Binds `n` to this endpoint (replacing any earlier binding).
    pub fn bind_notification(self: &Arc<Self>, n: Arc<Notification>) {
        n.state.lock().endpoint = Some(Arc::downgrade(self));
        *self.bound.lock() = Some(n);
        // Bits that were already pending reach a waiting receiver now.
        self.deliver_notification();
    }

    fn notification_message(bits: u64) -> Message {
        let mut data = [0; MESSAGE_WORDS];
        data[0] = bits;
        Message { label: NOTIFICATION_LABEL, data, cap: None, badge: 0 }
    }

    /// Hands pending bits of the bound notification to a waiting receiver.
    fn deliver_notification(&self) {
        let Some(n) = self.bound.lock().clone() else { return };
        crate::arch::context::without_interrupts(|| {
            let receiver = {
                let mut st = self.state.lock();
                let mut found = None;
                while let Some(r) = st.receivers.pop_front() {
                    if sched::is_alive(r) {
                        found = Some(r);
                        break;
                    }
                }
                found
            };
            let Some(r) = receiver else { return };
            let bits = n.take();
            if bits == 0 {
                self.state.lock().receivers.push_front(r);
                return;
            }
            with_slot(r, |s| s.incoming = Some((Self::notification_message(bits), NO_TOKEN)));
            sched::wake(r);
        });
    }

    /// Sends `msg` and waits for the reply.
    pub fn call(&self, msg: Message) -> Result<Message, IpcError> {
        let me = sched::current();
        let queued = crate::arch::context::without_interrupts(|| {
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
                    // Nobody can receive any more: fail now. The message
                    // (and any capability in it) is dropped after the lock.
                    None if self.recv_caps.load(Ordering::SeqCst) == 0 => {
                        return Err(msg);
                    }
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
            let server = self.last_receiver.load(Ordering::Relaxed);
            sched::note_wait(sched::Wait::Call(self.id, server));
            sched::prepare_block();
            sched::schedule();
            Ok(())
        });
        if let Err(msg) = queued {
            drop(msg);
            return Err(IpcError::PeerGone);
        }
        with_slot(me, |s| s.reply.take()).unwrap_or(Err(IpcError::PeerGone))
    }

    /// Waits for the next call. Returns the message and the reply token.
    pub fn recv(&self) -> Result<(Message, ThreadId), IpcError> {
        let me = sched::current();
        self.last_receiver.store(me, Ordering::Relaxed);
        loop {
            if sched::current_killed() {
                return Err(IpcError::Interrupted);
            }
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
                        // A pending event counts like a waiting call.
                        let bits = self.bound.lock().as_ref().map_or(0, |n| n.take());
                        if bits != 0 {
                            return Some((Self::notification_message(bits), NO_TOKEN));
                        }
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
                        sched::note_wait(sched::Wait::Recv(self.id));
                        sched::prepare_block();
                        sched::schedule();
                        with_slot(me, |s| s.incoming.take())
                    }
                }
            });
            if let Some(got) = got {
                return Ok(got);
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
    // A caller that is gone (it was ended while waiting) gets nothing;
    // storing the reply would leave a slot behind for a dead thread.
    if sched::is_alive(token) {
        with_slot(token, |s| s.reply = Some(Ok(msg)));
        sched::wake(token);
    }
    Ok(())
}

/// Cleans up when a thread exits: callers waiting for its reply get an
/// error, and its IPC state is dropped.
pub fn thread_exiting(tid: ThreadId) {
    let slot = SLOTS.lock().remove(&tid);
    if let Some(slot) = slot {
        for caller in slot.can_reply {
            if sched::is_alive(caller) {
                with_slot(caller, |s| s.reply = Some(Err(IpcError::PeerGone)));
                sched::wake(caller);
            }
        }
    }
}

/// The thread that took the call of `caller` and has not answered it yet,
/// if any (for the thread dump).
pub fn server_of(caller: ThreadId) -> Option<ThreadId> {
    SLOTS.lock().iter().find(|(_, s)| s.can_reply.contains(&caller)).map(|(&t, _)| t)
}

pub struct Notification {
    state: SpinLock<NotificationState>,
    /// Number shown in the thread dump.
    id: u64,
}

#[derive(Default)]
struct NotificationState {
    bits: u64,
    waiter: Option<ThreadId>,
    /// Endpoint this notification is bound to, if any.
    endpoint: Option<Weak<Endpoint>>,
}

impl Notification {
    pub fn new() -> Notification {
        Notification { state: SpinLock::new(NotificationState::default()), id: next_id() }
    }

    /// Sets `bits` and wakes the waiter, if any.
    pub fn signal(&self, bits: u64) {
        let (waiter, endpoint) = {
            let mut st = self.state.lock();
            st.bits |= bits;
            (st.waiter.take(), st.endpoint.as_ref().and_then(Weak::upgrade))
        };
        if let Some(w) = waiter {
            sched::wake(w);
        }
        if let Some(ep) = endpoint {
            ep.deliver_notification();
        }
    }

    /// Takes and clears the pending bits without waiting.
    pub(crate) fn take(&self) -> u64 {
        core::mem::take(&mut self.state.lock().bits)
    }

    /// Waits until at least one bit is set, then returns and clears them.
    /// Returns 0 only when the waiting process was asked to end.
    pub fn wait(&self) -> u64 {
        let me = sched::current();
        loop {
            if sched::current_killed() {
                // The process is ending: return so the thread can exit.
                return 0;
            }
            let bits = crate::arch::context::without_interrupts(|| {
                {
                    let mut st = self.state.lock();
                    if st.bits != 0 {
                        return core::mem::take(&mut st.bits);
                    }
                    st.waiter = Some(me);
                }
                sched::note_wait(sched::Wait::Notification(self.id));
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
