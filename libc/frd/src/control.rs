//! The control channel: hello, sign-in, monitors and screens, ping, bye.
//! Functions named `write_*` produce a message body; `parse` reads one.

use crate::wire::{Reader, Writer};
use crate::{Error, MAGIC, MAX_MONITORS, MAX_SCREENS};

pub const HELLO: u8 = 1;
pub const WELCOME: u8 = 2;
pub const SIGN_IN: u8 = 3;
pub const SIGNED_IN: u8 = 4;
pub const MONITORS: u8 = 5;
pub const SCREENS: u8 = 6;
pub const PING: u8 = 7;
pub const PONG: u8 = 8;
pub const BYE: u8 = 9;
pub const KEYBOARD: u8 = 10;

/// The largest body of each message; 0 for kinds this version does not
/// know (they are skipped, up to `SKIP_CAP` bytes).
pub const fn cap(kind: u8) -> usize {
    match kind {
        HELLO | WELCOME => 256,
        SIGN_IN => 600,
        SIGNED_IN | PING | PONG | KEYBOARD => 8,
        MONITORS => 4 + MAX_MONITORS * 24,
        SCREENS => 4 + MAX_SCREENS * 16,
        BYE => 64,
        _ => 0,
    }
}

/// The most bytes of an unknown message that are skipped before the
/// connection is ended instead.
pub const SKIP_CAP: usize = 64 * 1024;

/// `auth` of `WELCOME`: name and password inside TLS.
pub const AUTH_PASSWORD: u8 = 1;

/// Results of `SIGNED_IN`.
pub mod result {
    pub const WELCOME: u8 = 0;
    pub const WRONG: u8 = 1;
    pub const WAIT: u8 = 2;
    pub const IN_USE: u8 = 3;
    pub const OFF: u8 = 4;
}

/// Reasons of `BYE`.
pub mod bye {
    pub const USER: u8 = 0;
    pub const PROTOCOL: u8 = 1;
    pub const ELSEWHERE: u8 = 2;
    pub const SWITCHED_OFF: u8 = 3;
    pub const IDLE: u8 = 4;
}

/// A monitor as the client lists it, in the client's own coordinates.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Monitor {
    pub x: i32,
    pub y: i32,
    pub w: u16,
    pub h: u16,
    /// Percent; 100 is one to one.
    pub scale: u16,
    pub primary: bool,
}

/// A screen as the server made it, on the session's desktop.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Screen {
    /// Which monitor of the client's list it is for.
    pub monitor: u8,
    pub x: i32,
    pub y: i32,
    pub w: u16,
    pub h: u16,
}

/// A control message.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Control<'a> {
    Hello { version: u16, features: u32, name: &'a str },
    Welcome { version: u16, features: u32, auth: u8, name: &'a str },
    SignIn { user: &'a str, password: &'a [u8] },
    SignedIn { result: u8, wait_seconds: u16, max_screens: u8 },
    Monitors { list: [Monitor; MAX_MONITORS], count: usize },
    Screens { layout_id: u8, list: [Screen; MAX_SCREENS], count: usize },
    Ping(u64),
    Pong(u64),
    Bye { reason: u8, text: &'a str },
    Keyboard([u8; 4]),
}

/// The longest name (of a client, a server or a user), in bytes.
pub const MAX_NAME: usize = 200;
/// The longest password, in bytes.
pub const MAX_PASSWORD: usize = 256;
/// The longest text of a `BYE`, in bytes.
pub const MAX_BYE_TEXT: usize = 60;

/// Reads a text with its length byte in front. A longer one than `max` is
/// refused: nothing is understood that this side could not write itself.
fn name<'a>(r: &mut Reader<'a>, max: usize) -> Result<&'a str, Error> {
    let n = r.u8()? as usize;
    if n > max {
        return Err(Error::TooLong);
    }
    r.text(n)
}

/// Parses the body of control message `kind`. `Ok(None)`: a kind this
/// version does not know, to be skipped.
pub fn parse(kind: u8, body: &[u8]) -> Result<Option<Control<'_>>, Error> {
    if cap(kind) == 0 {
        return Ok(None);
    }
    if body.len() > cap(kind) {
        return Err(Error::TooLong);
    }
    let mut r = Reader::new(body);
    let msg = match kind {
        HELLO => {
            if r.bytes(4)? != MAGIC {
                return Err(Error::Invalid);
            }
            let (version, features) = (r.u16()?, r.u32()?);
            Control::Hello { version, features, name: name(&mut r, MAX_NAME)? }
        }
        WELCOME => {
            let (version, features, auth) = (r.u16()?, r.u32()?, r.u8()?);
            Control::Welcome { version, features, auth, name: name(&mut r, MAX_NAME)? }
        }
        SIGN_IN => {
            let user = name(&mut r, MAX_NAME)?;
            let n = r.u16()? as usize;
            if n > MAX_PASSWORD {
                return Err(Error::TooLong);
            }
            Control::SignIn { user, password: r.bytes(n)? }
        }
        SIGNED_IN => {
            let (result, wait_seconds, max_screens) = (r.u8()?, r.u16()?, r.u8()?);
            if result > result::OFF {
                return Err(Error::Invalid);
            }
            Control::SignedIn { result, wait_seconds, max_screens }
        }
        MONITORS => {
            let count = r.u8()? as usize;
            r.skip(3)?;
            if count == 0 || count > MAX_MONITORS {
                return Err(Error::Invalid);
            }
            let mut list = [Monitor::default(); MAX_MONITORS];
            for m in list.iter_mut().take(count) {
                *m = Monitor {
                    x: r.i32()?,
                    y: r.i32()?,
                    w: r.u16()?,
                    h: r.u16()?,
                    scale: r.u16()?,
                    primary: r.u16()? & 1 != 0,
                };
                r.skip(8)?;
            }
            Control::Monitors { list, count }
        }
        SCREENS => {
            let count = r.u8()? as usize;
            let layout_id = r.u8()?;
            r.skip(2)?;
            if count == 0 || count > MAX_SCREENS {
                return Err(Error::Invalid);
            }
            let mut list = [Screen::default(); MAX_SCREENS];
            for s in list.iter_mut().take(count) {
                let monitor = r.u8()?;
                r.skip(3)?;
                *s = Screen { monitor, x: r.i32()?, y: r.i32()?, w: r.u16()?, h: r.u16()? };
            }
            Control::Screens { layout_id, list, count }
        }
        PING => Control::Ping(r.u64()?),
        PONG => Control::Pong(r.u64()?),
        BYE => {
            let reason = r.u8()?;
            Control::Bye { reason, text: name(&mut r, MAX_BYE_TEXT)? }
        }
        KEYBOARD => {
            let b = r.bytes(4)?;
            Control::Keyboard([b[0], b[1], b[2], b[3]])
        }
        _ => return Ok(None),
    };
    r.end()?;
    Ok(Some(msg))
}

/// Writes the body of `msg`; returns its kind and size.
pub fn write(out: &mut [u8], msg: &Control) -> Result<(u8, usize), Error> {
    let mut w = Writer::new(out);
    let name = |w: &mut Writer, s: &str| -> Result<(), Error> {
        if s.len() > MAX_NAME {
            return Err(Error::TooLong);
        }
        w.u8(s.len() as u8)?;
        w.bytes(s.as_bytes())
    };
    let kind = match *msg {
        Control::Hello { version, features, name: n } => {
            w.bytes(&MAGIC)?;
            w.u16(version)?;
            w.u32(features)?;
            name(&mut w, n)?;
            HELLO
        }
        Control::Welcome { version, features, auth, name: n } => {
            w.u16(version)?;
            w.u32(features)?;
            w.u8(auth)?;
            name(&mut w, n)?;
            WELCOME
        }
        Control::SignIn { user, password } => {
            if password.len() > MAX_PASSWORD {
                return Err(Error::TooLong);
            }
            name(&mut w, user)?;
            w.u16(password.len() as u16)?;
            w.bytes(password)?;
            SIGN_IN
        }
        Control::SignedIn { result, wait_seconds, max_screens } => {
            w.u8(result)?;
            w.u16(wait_seconds)?;
            w.u8(max_screens)?;
            SIGNED_IN
        }
        Control::Monitors { ref list, count } => {
            if count == 0 || count > MAX_MONITORS {
                return Err(Error::Invalid);
            }
            w.u8(count as u8)?;
            w.zeros(3)?;
            for m in &list[..count] {
                w.i32(m.x)?;
                w.i32(m.y)?;
                w.u16(m.w)?;
                w.u16(m.h)?;
                w.u16(m.scale)?;
                w.u16(m.primary as u16)?;
                w.zeros(8)?;
            }
            MONITORS
        }
        Control::Screens { layout_id, ref list, count } => {
            if count == 0 || count > MAX_SCREENS {
                return Err(Error::Invalid);
            }
            w.u8(count as u8)?;
            w.u8(layout_id)?;
            w.zeros(2)?;
            for s in &list[..count] {
                w.u8(s.monitor)?;
                w.zeros(3)?;
                w.i32(s.x)?;
                w.i32(s.y)?;
                w.u16(s.w)?;
                w.u16(s.h)?;
            }
            SCREENS
        }
        Control::Ping(t) => {
            w.u64(t)?;
            PING
        }
        Control::Pong(t) => {
            w.u64(t)?;
            PONG
        }
        Control::Bye { reason, text } => {
            w.u8(reason)?;
            // At most 60 bytes, cut on a character boundary.
            let mut n = text.len().min(MAX_BYE_TEXT);
            while !text.is_char_boundary(n) {
                n -= 1;
            }
            name(&mut w, &text[..n])?;
            BYE
        }
        Control::Keyboard(code) => {
            w.bytes(&code)?;
            KEYBOARD
        }
    };
    if w.len() > cap(kind) {
        return Err(Error::TooLong);
    }
    Ok((kind, w.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round(msg: Control) {
        let mut buf = [0u8; 700];
        let (kind, n) = write(&mut buf, &msg).unwrap();
        assert_eq!(parse(kind, &buf[..n]), Ok(Some(msg)));
        // Every shorter body is refused, never read past its end.
        for cut in 0..n {
            assert!(parse(kind, &buf[..cut]).is_err(), "kind {kind} cut at {cut}");
        }
        // And a longer one.
        assert!(parse(kind, &buf[..n + 1]).is_err() || kind == SIGN_IN && n + 1 > cap(kind));
    }

    #[test]
    fn every_message_round_trips() {
        round(Control::Hello { version: 0, features: 0x2f, name: "PC di Valerio" });
        round(Control::Welcome { version: 0, features: 7, auth: AUTH_PASSWORD, name: "foddios" });
        round(Control::SignIn { user: "valerio", password: "pàssword".as_bytes() });
        round(Control::SignedIn { result: result::WAIT, wait_seconds: 30, max_screens: 5 });
        let mut list = [Monitor::default(); MAX_MONITORS];
        list[0] = Monitor { x: -1920, y: 0, w: 1920, h: 1080, scale: 100, primary: false };
        list[1] = Monitor { x: 0, y: 0, w: 2560, h: 1440, scale: 150, primary: true };
        round(Control::Monitors { list, count: 2 });
        let mut list = [Screen::default(); MAX_SCREENS];
        list[0] = Screen { monitor: 1, x: 1920, y: 0, w: 2560, h: 1440 };
        list[1] = Screen { monitor: 0, x: 0, y: 0, w: 1920, h: 1080 };
        round(Control::Screens { layout_id: 3, list, count: 2 });
        round(Control::Ping(0x0123_4567_89ab_cdef));
        round(Control::Pong(7));
        round(Control::Bye { reason: bye::IDLE, text: "idle for 30 minutes" });
        round(Control::Keyboard(*b"it\0\0"));
    }

    #[test]
    fn bad_messages() {
        // Wrong magic.
        let body = [b'X', b'R', b'D', b'0', 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(parse(HELLO, &body), Err(Error::Invalid));
        // A name that is not UTF-8.
        let body = [b'F', b'R', b'D', b'0', 0, 0, 0, 0, 0, 0, 2, 0xff, 0xfe];
        assert_eq!(parse(HELLO, &body), Err(Error::Invalid));
        // No monitors, too many monitors, an unknown result.
        assert_eq!(parse(MONITORS, &[0, 0, 0, 0]), Err(Error::Invalid));
        assert_eq!(parse(MONITORS, &[17, 0, 0, 0]), Err(Error::Invalid));
        assert_eq!(parse(SIGNED_IN, &[9, 0, 0, 5]), Err(Error::Invalid));
        // Above the cap; an unknown kind is skipped.
        assert_eq!(parse(PING, &[0; 9]), Err(Error::TooLong));
        assert_eq!(parse(200, &[1, 2, 3]), Ok(None));
        // A long reason is cut on a character boundary.
        let mut buf = [0u8; 80];
        let long = "èèèèèèèèèèèèèèèèèèèèèèèèèèèèèèèèèèèèèèèè";
        let (kind, n) = write(&mut buf, &Control::Bye { reason: 1, text: long }).unwrap();
        let Ok(Some(Control::Bye { text, .. })) = parse(kind, &buf[..n]) else { panic!() };
        assert_eq!(text.len(), 60);
    }
}
