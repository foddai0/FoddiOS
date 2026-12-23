//! `consentd`: puts a question of a service to the user (ADR-0101).
//!
//! `claude-d` asks before another program's action; the shell shows the
//! question and brings the answer. The two cannot call each other: the
//! shell would freeze the desktop while `claude-d` waits for the network,
//! and `claude-d` would hang before the first sign-in. So both call this
//! server, which never waits for anybody. See `libfoddi::consent`.
//!
//! An answer counts for the question it was given to: each has a ticket
//! of its own, and a question nobody answers in time ends as refused. While
//! the screens are locked nobody can ask, and locking ends the open question.
//!
//! Capabilities: 0 = own endpoint (receive).

#![no_std]
#![no_main]

use libfoddi::consent::*;
use libfoddi::ipc::{self, Handle, Message, NO_CAP};
use libfoddi::println;
use libfoddi::syscall::{self, EAGAIN, EINVAL, ENODEV, EPERM};

libfoddi::entry!(main);

const ENDPOINT: Handle = 0;
/// Where the buffer of badge 1 is mapped; that of badge 2 comes after it.
const BUFFERS: u64 = 0x1000_0000;
/// The bit of the timer that ends a question.
const EXPIRED: u64 = 1;
/// The longest a question may stay open.
const MAX_MS: u64 = 10 * 60 * 1000;

struct Question {
    ticket: u64,
    len: usize,
    /// `ANSWER_*`.
    answer: u64,
    /// When it ends (uptime, ms).
    until: u64,
}

struct Server {
    text: [u8; TEXT_MAX],
    question: Option<Question>,
    last: u64,
    attached: [bool; 2],
    watcher: Option<(Handle, u64)>,
    locked: bool,
    timer: Handle,
}

static mut SERVER: Server = Server {
    text: [0; TEXT_MAX],
    question: None,
    last: 0,
    attached: [false; 2],
    watcher: None,
    locked: false,
    timer: 0,
};

fn address(badge: u64) -> u64 {
    BUFFERS + (badge - 1) * TEXT_MAX as u64
}

impl Server {
    /// Tells the shell that the open question changed.
    fn signal(&self) {
        if let Some((n, bits)) = self.watcher {
            let _ = ipc::notify_signal(n, bits);
        }
    }

    /// Ends the open question once its time is over.
    fn expire(&mut self) {
        let now = syscall::uptime_ms();
        if let Some(q) = self.question.as_mut().filter(|q| q.answer == ANSWER_WAITING)
            && now >= q.until
        {
            q.answer = ANSWER_NONE;
            println!("consentd: nobody answered question {}", q.ticket);
            self.signal();
        }
    }

    /// Whether the user can be asked: signed in, the screens unlocked.
    fn present(&self) -> bool {
        self.watcher.is_some() && !self.locked
    }

    fn open(&mut self) -> Option<&mut Question> {
        self.question.as_mut().filter(|q| q.answer == ANSWER_WAITING)
    }

    fn buffer(&self, badge: u64) -> Result<&'static mut [u8], i64> {
        if !self.attached[badge as usize - 1] {
            return Err(EINVAL);
        }
        // SAFETY: CONSENT_ATTACH mapped TEXT_MAX bytes there; the server
        // has one thread and uses one buffer at a time.
        Ok(unsafe { core::slice::from_raw_parts_mut(address(badge) as *mut u8, TEXT_MAX) })
    }

    fn handle(&mut self, badge: u64, msg: &Message) -> Result<Message, i64> {
        self.expire();
        let mut reply = Message::new(0);
        match (badge, msg.label) {
            (BADGE_ASKER | BADGE_SHELL, CONSENT_ATTACH) => {
                if msg.cap == NO_CAP {
                    return Err(EINVAL);
                }
                let i = badge as usize - 1;
                // The same program started anew.
                if core::mem::take(&mut self.attached[i]) {
                    let _ = ipc::mem_unmap(address(badge));
                }
                let size = ipc::mem_map(msg.cap as Handle, address(badge));
                let _ = ipc::cap_close(msg.cap as Handle);
                if (size? as usize) < TEXT_MAX {
                    let _ = ipc::mem_unmap(address(badge));
                    return Err(EINVAL);
                }
                self.attached[i] = true;
            }
            (BADGE_ASKER, CONSENT_ASK) => {
                if !self.present() {
                    return Err(ENODEV);
                }
                if self.open().is_some() {
                    return Err(EAGAIN);
                }
                let len = msg.data[0] as usize;
                let text = self.buffer(badge)?.get(..len).ok_or(EINVAL)?;
                self.text[..len].copy_from_slice(text);
                let ms = msg.data[1].clamp(1, MAX_MS);
                self.last += 1;
                self.question = Some(Question {
                    ticket: self.last,
                    len,
                    answer: ANSWER_WAITING,
                    until: syscall::uptime_ms() + ms,
                });
                let _ = ipc::notify_after(self.timer, EXPIRED, ms);
                self.signal();
                reply.data[0] = self.last;
            }
            (BADGE_ASKER, CONSENT_ANSWER) => {
                let q = self.question.as_ref().filter(|q| q.ticket == msg.data[0]);
                reply.data[0] = q.map_or(ANSWER_NONE, |q| q.answer);
            }
            (BADGE_ASKER, CONSENT_WITHDRAW) => {
                if self.question.as_ref().is_some_and(|q| q.ticket == msg.data[0]) {
                    self.question = None;
                    self.signal();
                }
            }
            (BADGE_ASKER, CONSENT_PRESENT) => {
                if !self.present() {
                    return Err(ENODEV);
                }
            }
            (BADGE_SHELL, CONSENT_WATCH) => {
                if msg.cap == NO_CAP {
                    return Err(EINVAL);
                }
                if let Some((old, _)) = self.watcher.replace((msg.cap as Handle, msg.data[0])) {
                    let _ = ipc::cap_close(old);
                }
                self.locked = false;
                println!("consentd: the desktop shows questions");
                self.signal();
            }
            (BADGE_SHELL, CONSENT_SHOWN) => {
                let out = self.buffer(badge)?;
                if let Some(q) = self.open() {
                    let (ticket, len) = (q.ticket, q.len);
                    out[..len].copy_from_slice(&self.text[..len]);
                    reply.data[0] = ticket;
                    reply.data[1] = len as u64;
                }
            }
            (BADGE_SHELL, CONSENT_DECIDE) => {
                let q = self.open().filter(|q| q.ticket == msg.data[0]).ok_or(EINVAL)?;
                q.answer = if msg.data[1] == 1 { ANSWER_ALLOWED } else { ANSWER_REFUSED };
            }
            (BADGE_SHELL, CONSENT_LOCKED) => {
                self.locked = msg.data[0] == 1;
                if self.locked
                    && let Some(q) = self.open()
                {
                    q.answer = ANSWER_NONE;
                    println!("consentd: question {} ends, the screens are locked", q.ticket);
                    self.signal();
                }
            }
            (BADGE_ASKER | BADGE_SHELL, _) => return Err(EINVAL),
            _ => return Err(EPERM),
        }
        Ok(reply)
    }
}

fn main() -> i32 {
    // SAFETY: the only reference to SERVER, taken once (single thread).
    let s = unsafe { &mut *core::ptr::addr_of_mut!(SERVER) };
    match ipc::notify_create().and_then(|n| ipc::notify_bind(ENDPOINT, n).map(|()| n)) {
        Ok(n) => s.timer = n,
        Err(e) => {
            println!("consentd: no timer: error {e}");
            return 1;
        }
    }
    println!("consentd: ready");
    loop {
        let mut msg = Message::new(0);
        let Ok((token, badge)) = ipc::recv_badged(ENDPOINT, &mut msg) else { return 1 };
        if msg.label == ipc::NOTIFICATION {
            s.expire();
            continue;
        }
        let reply = s.handle(badge, &msg).unwrap_or_else(|e| Message::new(e as u64));
        let _ = ipc::reply(token, &reply);
    }
}
