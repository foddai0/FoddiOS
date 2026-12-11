//! The conversation: messages kept in one fixed text buffer, oldest first.
//! When the buffer or the message table is full, the oldest messages go.

pub const MAX_MESSAGES: usize = 64;
const TEXT_SIZE: usize = 48 * 1024;

#[derive(Clone, Copy)]
struct Entry {
    from_user: bool,
    /// An error note shown instead of an answer; never sent to Claude.
    failed: bool,
    /// A line about something Claude did (or asks to do); never sent.
    action: bool,
    start: usize,
    len: usize,
}

/// A message as the window shows it.
pub struct Message<'a> {
    pub from_user: bool,
    pub failed: bool,
    pub action: bool,
    pub last: bool,
    pub text: &'a str,
}

pub struct Chat {
    text: [u8; TEXT_SIZE],
    used: usize,
    entries: [Entry; MAX_MESSAGES],
    count: usize,
}

impl Chat {
    pub const fn new() -> Chat {
        Chat {
            text: [0; TEXT_SIZE],
            used: 0,
            entries: [Entry { from_user: false, failed: false, action: false, start: 0, len: 0 };
                MAX_MESSAGES],
            count: 0,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn clear(&mut self) {
        self.text.fill(0);
        self.used = 0;
        self.count = 0;
    }

    fn drop_oldest(&mut self) {
        if self.count == 0 {
            return;
        }
        let n = self.entries[0].len;
        self.text.copy_within(n..self.used, 0);
        self.used -= n;
        self.entries.copy_within(1..self.count, 0);
        self.count -= 1;
        for e in &mut self.entries[..self.count] {
            e.start -= n;
        }
    }

    /// Cuts `t` to at most `max` bytes at a character boundary.
    fn fit(t: &str, max: usize) -> &str {
        let mut n = t.len().min(max);
        while !t.is_char_boundary(n) {
            n -= 1;
        }
        &t[..n]
    }

    /// Adds a message.
    pub fn push(&mut self, from_user: bool, t: &str) {
        let t = Self::fit(t, TEXT_SIZE / 4);
        while self.count == MAX_MESSAGES || self.used + t.len() > TEXT_SIZE {
            self.drop_oldest();
        }
        self.text[self.used..self.used + t.len()].copy_from_slice(t.as_bytes());
        self.entries[self.count] =
            Entry { from_user, failed: false, action: false, start: self.used, len: t.len() };
        self.used += t.len();
        self.count += 1;
    }

    /// Adds a line about an action of Claude's.
    pub fn push_action(&mut self, t: &str) {
        let empty_answer = self.count > 0 && {
            let e = &self.entries[self.count - 1];
            !e.from_user && !e.action && !e.failed && e.len == 0
        };
        if empty_answer {
            self.append(t);
        } else {
            self.push(false, t);
        }
        self.entries[self.count - 1].action = true;
    }

    /// Adds text to the last message (to a new answer after an action).
    pub fn append(&mut self, t: &str) {
        if self.count == 0 || self.entries[self.count - 1].action {
            return self.push(false, t);
        }
        while self.used + t.len() > TEXT_SIZE && self.count > 1 {
            self.drop_oldest();
        }
        let t = Self::fit(t, TEXT_SIZE - self.used);
        self.text[self.used..self.used + t.len()].copy_from_slice(t.as_bytes());
        self.used += t.len();
        self.entries[self.count - 1].len += t.len();
    }

    /// Adds a note at the end of the last answer.
    pub fn note(&mut self, t: &str) {
        self.append("\n\n");
        self.append(t);
    }

    /// Shows an error: in place of the last answer if it is still empty,
    /// else after it.
    pub fn fail(&mut self, t: &str) {
        let empty_answer = self.count > 0 && {
            let e = &self.entries[self.count - 1];
            !e.from_user && !e.action && e.len == 0
        };
        if !empty_answer {
            self.push(false, "");
        }
        self.append(t);
        self.entries[self.count - 1].failed = true;
    }

    pub fn last_len(&self) -> usize {
        if self.count == 0 { 0 } else { self.entries[self.count - 1].len }
    }

    fn text_of(&self, e: &Entry) -> &str {
        core::str::from_utf8(&self.text[e.start..e.start + e.len]).unwrap_or("")
    }

    pub fn messages(&self) -> impl Iterator<Item = Message<'_>> {
        let count = self.count;
        self.entries[..count].iter().enumerate().map(move |(i, e)| Message {
            from_user: e.from_user,
            failed: e.failed,
            action: e.action,
            last: i + 1 == count,
            text: self.text_of(e),
        })
    }

    /// The conversation to send: every message with text, except error
    /// notes. Returns how many turns it wrote.
    pub fn turns<'a>(&'a self, out: &mut [(bool, &'a str)]) -> usize {
        let mut n = 0;
        for e in &self.entries[..self.count] {
            if e.failed || e.action || e.len == 0 || n == out.len() {
                continue;
            }
            out[n] = (e.from_user, self.text_of(e));
            n += 1;
        }
        n
    }
}
