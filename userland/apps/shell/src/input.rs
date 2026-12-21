//! Typed text for the sign-in screen and the setup: a line of text with
//! its editing keys, drawn as dots when it is a password, and the calls to
//! `authd` (ADR-0088).

use foddi_gfx::font::Font;
use foddi_gfx::ui;
use foddi_gfx::{Canvas, Rect};
use libfoddi::auth;
use libfoddi::display::key;
use libfoddi::println;
use libfoddi::syscall::{EACCES, EBUSY, EINVAL};

/// Where the object shared with `authd` is mapped during a call.
const AUTH_BUF: u64 = 0x1600_0000;
/// The longest password, in bytes (`foddi_vault::PASSWORD_MAX`).
pub const MAX: usize = 128;
/// The shortest, in characters.
pub const PASSWORD_MIN: usize = 8;

/// A line of typed text; wiped when dropped.
pub struct Input {
    buf: [u8; MAX],
    len: usize,
}

impl Input {
    pub const fn new() -> Input {
        Input { buf: [0; MAX], len: 0 }
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn clear(&mut self) {
        for b in &mut self.buf {
            // SAFETY: a valid, exclusive reference; volatile, so that the
            // compiler keeps the write.
            unsafe { core::ptr::write_volatile(b, 0) };
        }
        self.len = 0;
    }

    /// Handles a typing key; true if the text changed.
    pub fn key(&mut self, code: u32) -> bool {
        if code == key::BACKSPACE {
            let Some((at, _)) = self.as_str().char_indices().next_back() else { return false };
            self.buf[at..self.len].fill(0);
            self.len = at;
            return true;
        }
        let Some(c) = char::from_u32(code).filter(|c| !c.is_control() && code < 0xe000) else {
            return false;
        };
        let n = c.len_utf8();
        if self.len + n > MAX {
            return false;
        }
        c.encode_utf8(&mut self.buf[self.len..]);
        self.len += n;
        true
    }

    /// Draws the text in a field, the end of it when it is too long;
    /// `secret` shows dots instead.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &self,
        c: &mut Canvas,
        font: &Font,
        r: Rect,
        placeholder: &str,
        secret: bool,
        focused: bool,
        caret: bool,
    ) {
        let mut dots = [0u8; 3 * MAX];
        let mut text = self.as_str();
        if secret {
            let mut n = 0;
            for _ in text.chars() {
                n += '\u{2022}'.encode_utf8(&mut dots[n..]).len();
            }
            text = core::str::from_utf8(&dots[..n]).unwrap_or("");
        }
        while font.width(text) > r.w - 24 {
            let mut chars = text.chars();
            chars.next();
            text = chars.as_str();
        }
        ui::text_field(c, font, r, text, placeholder, focused, caret);
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        self.clear();
    }
}

/// Why a new password cannot be used, as a catalog key, before `authd` is
/// asked.
pub fn password_problem(new: &Input, again: &Input) -> Option<&'static str> {
    if new.as_str().chars().count() < PASSWORD_MIN {
        Some("auth.short")
    } else if new.as_str() != again.as_str() {
        Some("auth.differ")
    } else {
        None
    }
}

/// The recovery code, to be shown once.
pub struct Code {
    pub text: Input,
}

/// Runs `f` with an object to talk to `authd`.
fn with<R>(f: impl FnOnce(&mut auth::Buf) -> Result<R, i64>) -> Result<R, i64> {
    let mut buf = auth::Buf::new(AUTH_BUF)?;
    f(&mut buf)
}

fn code(text: &str) -> Code {
    let mut c = Code { text: Input::new() };
    for ch in text.chars() {
        c.text.key(ch as u32);
    }
    c
}

/// Checks the password. `Err` holds the pause in ms when there is one, or
/// 0 for a wrong password.
pub fn sign_in(password: &Input) -> Result<(), Result<u64, i64>> {
    let mut buf = auth::Buf::new(AUTH_BUF).map_err(Err)?;
    buf.sign_in(crate::AUTHD, password.as_str()).map_err(|(e, pause)| match e {
        EBUSY | EACCES | EINVAL => Ok(pause),
        e => Err(e),
    })
}

/// Sets the first password.
pub fn set_password(new: &Input) -> Result<Code, i64> {
    with(|b| b.set(crate::AUTHD, "", new.as_str()).map(code))
}

/// Sets a new password with the recovery code.
pub fn recover(typed: &Input, new: &Input) -> Result<Code, i64> {
    with(|b| b.recover(crate::AUTHD, typed.as_str(), new.as_str()).map(code))
}

/// `authd`'s status; a service that does not answer counts as "there is a
/// password", so that a fault never opens the desktop.
pub fn status() -> auth::Status {
    auth::status(crate::AUTHD).unwrap_or_else(|e| {
        println!("shell: no answer about the password: error {e}");
        auth::Status { has_password: true, ..auth::Status::default() }
    })
}

/// The message for an error of a password change, as a catalog key.
pub fn error_key(e: i64) -> &'static str {
    match e {
        EACCES => "auth.wrong_code",
        EINVAL => "auth.invalid",
        _ => "auth.failed",
    }
}
