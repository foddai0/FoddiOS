//! The input channel: keys, text, pointer and wheel from the client.

use crate::Error;
use crate::wire::{Reader, Writer};

pub const KEY: u8 = 1;
pub const TEXT: u8 = 2;
pub const POINTER: u8 = 3;
pub const WHEEL: u8 = 4;
pub const RELEASE_ALL: u8 = 5;

/// Lock bits of `KEY`.
pub mod lock {
    pub const CAPS: u8 = 1 << 0;
    pub const NUM: u8 = 1 << 1;
    pub const SCROLL: u8 = 1 << 2;
}

/// Button bits of `POINTER`.
pub mod button {
    pub const LEFT: u8 = 1 << 0;
    pub const RIGHT: u8 = 1 << 1;
    pub const MIDDLE: u8 = 1 << 2;
    pub const BACK: u8 = 1 << 3;
    pub const FORWARD: u8 = 1 << 4;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Input<'a> {
    /// A key by position (a usage of the USB HID keyboard page).
    Key {
        usage: u16,
        down: bool,
        locks: u8,
    },
    Text(&'a str),
    /// The pointer on `screen`, in that screen's pixels.
    Pointer {
        screen: u8,
        buttons: u8,
        x: u16,
        y: u16,
    },
    /// Wheel movement in 1/120 of a notch: `dy` positive towards the
    /// user, `dx` positive to the right.
    Wheel {
        screen: u8,
        dy: i16,
        dx: i16,
    },
    ReleaseAll,
}

pub const fn cap(kind: u8) -> usize {
    match kind {
        KEY => 4,
        TEXT => 64,
        POINTER => 12,
        WHEEL => 8,
        _ => 0,
    }
}

/// Parses the body of input message `kind`. `Ok(None)`: unknown, skip.
pub fn parse(kind: u8, body: &[u8]) -> Result<Option<Input<'_>>, Error> {
    if kind == RELEASE_ALL {
        return if body.is_empty() { Ok(Some(Input::ReleaseAll)) } else { Err(Error::TooLong) };
    }
    if cap(kind) == 0 {
        return Ok(None);
    }
    if body.len() > cap(kind) {
        return Err(Error::TooLong);
    }
    let mut r = Reader::new(body);
    let msg = match kind {
        KEY => {
            let usage = r.u16()?;
            let down = match r.u8()? {
                0 => false,
                1 => true,
                _ => return Err(Error::Invalid),
            };
            Input::Key { usage, down, locks: r.u8()? & 7 }
        }
        TEXT => Input::Text(r.text(body.len())?),
        POINTER => {
            let (screen, buttons, x, y) = (r.u8()?, r.u8()?, r.u16()?, r.u16()?);
            r.skip(6)?;
            Input::Pointer { screen, buttons: buttons & 0x1f, x, y }
        }
        WHEEL => {
            let screen = r.u8()?;
            r.skip(3)?;
            Input::Wheel { screen, dy: r.i16()?, dx: r.i16()? }
        }
        _ => return Ok(None),
    };
    r.end()?;
    Ok(Some(msg))
}

/// Writes the body of `msg`; returns its kind and size.
pub fn write(out: &mut [u8], msg: &Input) -> Result<(u8, usize), Error> {
    let mut w = Writer::new(out);
    let kind = match *msg {
        Input::Key { usage, down, locks } => {
            w.u16(usage)?;
            w.u8(down as u8)?;
            w.u8(locks & 7)?;
            KEY
        }
        Input::Text(s) => {
            if s.len() > cap(TEXT) {
                return Err(Error::TooLong);
            }
            w.bytes(s.as_bytes())?;
            TEXT
        }
        Input::Pointer { screen, buttons, x, y } => {
            w.u8(screen)?;
            w.u8(buttons)?;
            w.u16(x)?;
            w.u16(y)?;
            w.zeros(6)?;
            POINTER
        }
        Input::Wheel { screen, dy, dx } => {
            w.u8(screen)?;
            w.zeros(3)?;
            w.u16(dy as u16)?;
            w.u16(dx as u16)?;
            WHEEL
        }
        Input::ReleaseAll => RELEASE_ALL,
    };
    Ok((kind, w.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let all = [
            Input::Key { usage: 4, down: true, locks: lock::CAPS },
            Input::Key { usage: 0xe1, down: false, locks: 0 },
            Input::Text("perché"),
            Input::Pointer { screen: 2, buttons: button::LEFT | button::BACK, x: 400, y: 300 },
            Input::Wheel { screen: 0, dy: -120, dx: 30 },
            Input::ReleaseAll,
        ];
        for msg in all {
            let mut buf = [0u8; 80];
            let (kind, n) = write(&mut buf, &msg).unwrap();
            assert_eq!(parse(kind, &buf[..n]), Ok(Some(msg)));
            if !matches!(msg, Input::Text(_) | Input::ReleaseAll) {
                for cut in 0..n {
                    assert!(parse(kind, &buf[..cut]).is_err());
                }
            }
        }
    }

    #[test]
    fn bad_input() {
        assert_eq!(parse(KEY, &[4, 0, 2, 0]), Err(Error::Invalid));
        assert_eq!(parse(KEY, &[4, 0, 1, 0, 0]), Err(Error::TooLong));
        assert_eq!(parse(TEXT, &[0xff]), Err(Error::Invalid));
        assert_eq!(parse(RELEASE_ALL, &[1]), Err(Error::TooLong));
        assert_eq!(parse(99, &[1]), Ok(None));
    }
}
