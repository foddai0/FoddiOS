//! Sending a message (RFC 5321) with a sign-in (RFC 4954), over a
//! connection that is encrypted from the start (port 465) or becomes so
//! with STARTTLS (RFC 3207, port 587).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use foddi_online::{base64, wipe};

use crate::mime::good_address;
use crate::{Error, Lines, Stream};

pub struct Smtp<S> {
    io: Lines<S>,
    can: Vec<String>,
}

/// A reply's code and text lines.
fn reply<S: Stream>(io: &mut Lines<S>) -> Result<(u16, Vec<String>), Error> {
    let mut out = Vec::new();
    loop {
        let line = io.line()?;
        let code = line
            .get(..3)
            .and_then(|c| core::str::from_utf8(c).ok()?.parse::<u16>().ok())
            .filter(|c| (200..600).contains(c))
            .ok_or(Error::Protocol)?;
        out.push(String::from_utf8_lossy(line.get(4..).unwrap_or(&[])).into_owned());
        if line.get(3) != Some(&b'-') {
            return Ok((code, out));
        }
        if out.len() > 100 {
            return Err(Error::Protocol);
        }
    }
}

fn check(code: u16) -> Result<(), Error> {
    match code {
        200..=399 => Ok(()),
        421 | 450..=452 => Err(Error::Busy),
        530 | 534 | 535 => Err(Error::SignIn),
        552 | 523 => Err(Error::TooBig),
        400..=499 => Err(Error::Busy),
        _ => Err(Error::Denied),
    }
}

/// Before the encryption: asks an open connection to start it. Returns the
/// stream, ready for the TLS handshake.
pub fn start_tls<S: Stream>(stream: S) -> Result<S, Error> {
    let mut io = Lines::new(stream);
    check(reply(&mut io)?.0)?;
    io.send(b"EHLO [127.0.0.1]\r\n")?;
    let (code, can) = reply(&mut io)?;
    check(code)?;
    // Never on without it: the password would go in the clear.
    if !can.iter().any(|c| c.trim().eq_ignore_ascii_case("STARTTLS")) {
        return Err(Error::Tls);
    }
    io.send(b"STARTTLS\r\n")?;
    check(reply(&mut io)?.0)?;
    // Bytes already here were put in by someone before the encryption.
    if io.pending() {
        return Err(Error::Tls);
    }
    Ok(io.stream)
}

impl<S: Stream> Smtp<S> {
    /// Over an encrypted connection; `greeted` after STARTTLS, where the
    /// server does not greet again.
    pub fn connect(stream: S, greeted: bool, user: &str, password: &str) -> Result<Smtp<S>, Error> {
        let mut c = Smtp { io: Lines::new(stream), can: Vec::new() };
        if !greeted {
            check(reply(&mut c.io)?.0)?;
        }
        // This computer's name and address are nobody's business.
        c.can = c.say("EHLO [127.0.0.1]")?.1;
        c.sign_in(user, password)?;
        Ok(c)
    }

    fn say(&mut self, line: &str) -> Result<(u16, Vec<String>), Error> {
        if line.contains(['\r', '\n']) {
            return Err(Error::Protocol);
        }
        let mut out = format!("{line}\r\n");
        let sent = self.io.send(out.as_bytes());
        wipe(&mut out);
        sent?;
        let (code, text) = reply(&mut self.io)?;
        check(code)?;
        Ok((code, text))
    }

    fn sign_in(&mut self, user: &str, password: &str) -> Result<(), Error> {
        if user.contains('\0') || password.contains('\0') {
            return Err(Error::SignIn);
        }
        let ways = self
            .can
            .iter()
            .map(|c| c.to_ascii_uppercase())
            .find(|c| c.starts_with("AUTH ") || c.starts_with("AUTH="))
            .unwrap_or_default();
        let has = |w: &str| ways[..].split([' ', '=']).skip(1).any(|x| x == w);
        let r = if has("PLAIN") {
            let mut both = format!("\0{user}\0{password}");
            let mut line = format!("AUTH PLAIN {}", base64(both.as_bytes()));
            wipe(&mut both);
            let r = self.say(&line);
            wipe(&mut line);
            r
        } else if has("LOGIN") {
            self.say("AUTH LOGIN")?;
            self.say(&base64(user.as_bytes()))?;
            let mut p = base64(password.as_bytes());
            let r = self.say(&p);
            wipe(&mut p);
            r
        } else {
            return Err(Error::Denied);
        };
        match r {
            Ok((235, _)) => Ok(()),
            Ok(_) => Err(Error::Protocol),
            Err(Error::Denied) => Err(Error::SignIn),
            Err(e) => Err(e),
        }
    }

    /// Sends one message. Nobody gets it unless the server takes every
    /// receiver.
    pub fn deliver(&mut self, from: &str, to: &[&str], raw: &[u8]) -> Result<(), Error> {
        if to.is_empty() || !good_address(from) || !to.iter().all(|a| good_address(a)) {
            return Err(Error::NotFound);
        }
        // Addresses outside ASCII need the server's help.
        let wide = !from.is_ascii() || to.iter().any(|a| !a.is_ascii());
        let utf8 = self.can.iter().any(|c| c.trim().eq_ignore_ascii_case("SMTPUTF8"));
        if wide && !utf8 {
            return Err(Error::Denied);
        }
        let more = if wide { " SMTPUTF8" } else { "" };
        self.say(&format!("MAIL FROM:<{from}>{more}"))?;
        for a in to {
            self.say(&format!("RCPT TO:<{a}>"))
                .map_err(|e| if e == Error::Denied { Error::NotFound } else { e })?;
        }
        self.say("DATA")?;
        self.io.send(&stuffed(raw))?;
        check(reply(&mut self.io)?.0)
    }

    pub fn close(mut self) {
        let _ = self.say("QUIT");
    }
}

/// The message as it goes out: line ends CR LF, a dot at the start of a
/// line doubled, and the line with a dot that ends it.
pub fn stuffed(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len() + raw.len() / 40 + 8);
    let body = raw.strip_suffix(b"\n").unwrap_or(raw);
    for line in body.split(|&c| c == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.starts_with(b".") {
            out.push(b'.');
        }
        // A lone CR could pass for a line end (SMTP smuggling).
        out.extend(line.iter().copied().filter(|&c| c != b'\r'));
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b".\r\n");
    out
}
