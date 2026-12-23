//! A FoddiOS Remote Desktop client without a window (ADR-0063).
//!
//! It connects, signs in, asks for one screen per monitor given, receives
//! the pictures until the desktop rests, saves each screen as a PPM file
//! and prints its Adler-32, then leaves. The boot tests compare those
//! checksums with the server's; it is also a small example of a client
//! built on `foddi-frd-client`.
//!
//! ```text
//! frd-headless <address:port> <fingerprint | any> <user> <out-prefix> [<x>,<y>,<w>,<h> ...]
//! ```
//!
//! The password comes from the environment variable `FRD_PASSWORD`, so
//! that it is not in the list of processes. `fingerprint` is the SHA-256
//! of the server's certificate in hexadecimal, as the server shows it;
//! `any` accepts whatever the server presents and prints it (only for a
//! first look: nothing then proves which machine answered). Without
//! monitors, three of 800 x 600 side by side; the first one given is the
//! primary.

use foddi_frd::control::Monitor;
use foddi_frd_client::{Client, Event, SignIn};
use foddi_tls::tls::Transport;
use std::cell::RefCell;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::process::ExitCode;
use std::time::{Duration, Instant};

/// The desktop rests when no frame arrives for this long.
const QUIET: Duration = Duration::from_secs(3);
/// Give up when the screens are not complete after this long.
const LIMIT: Duration = Duration::from_secs(120);

struct Tcp(TcpStream);

impl Transport for Tcp {
    fn send(&mut self, data: &[u8]) -> Result<(), i64> {
        self.0.write_all(data).map_err(|_| -5)
    }

    fn recv(&mut self, buf: &mut [u8]) -> Result<usize, i64> {
        loop {
            match self.0.read(buf) {
                Ok(n) => return Ok(n),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => return Err(-5),
            }
        }
    }
}

fn random(out: &mut [u8]) {
    // The system's generator; without it no connection may be made.
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(out))
        .expect("no random bytes from /dev/urandom");
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Adler-32 (RFC 1950) of the pixels as bytes, as the server's tests
/// compute it.
fn adler32(pixels: &[u32]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for p in pixels {
        for byte in p.to_le_bytes() {
            a += byte as u32;
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    b << 16 | a
}

fn save(path: &str, width: usize, height: usize, pixels: &[u32]) -> std::io::Result<()> {
    let mut data = format!("P6\n{width} {height}\n255\n").into_bytes();
    for p in pixels {
        data.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8]);
    }
    std::fs::write(path, data)
}

fn monitor(text: &str, primary: bool) -> Option<Monitor> {
    let mut n = text.split(',').map(|v| v.parse::<i32>().ok());
    let (x, y, w, h) = (n.next()??, n.next()??, n.next()??, n.next()??);
    Some(Monitor { x, y, w: w.try_into().ok()?, h: h.try_into().ok()?, scale: 100, primary })
}

/// True when the socket has data, waiting for it at most `limit`.
fn readable(stream: &TcpStream, limit: Duration) -> bool {
    let _ = stream.set_read_timeout(Some(limit.max(Duration::from_millis(1))));
    let found = matches!(stream.peek(&mut [0u8; 1]), Ok(n) if n > 0);
    let _ = stream.set_read_timeout(None);
    found
}

fn run(args: &[String]) -> Result<(), String> {
    let [address, fingerprint, user, prefix, rest @ ..] = args else {
        return Err("usage: frd-headless <address:port> <fingerprint | any> <user> <out-prefix> \
                    [<x>,<y>,<w>,<h> ...] (password in FRD_PASSWORD)"
            .into());
    };
    let password = std::env::var("FRD_PASSWORD").map_err(|_| "FRD_PASSWORD is not set")?;
    let monitors: Vec<Monitor> = if rest.is_empty() {
        (0..3)
            .map(|i| Monitor { x: 800 * i, y: 0, w: 800, h: 600, scale: 100, primary: i == 0 })
            .collect()
    } else {
        rest.iter()
            .enumerate()
            .map(|(i, m)| monitor(m, i == 0).ok_or(format!("'{m}' is not x,y,w,h")))
            .collect::<Result<_, _>>()?
    };

    let stream = TcpStream::connect(address).map_err(|e| format!("cannot connect: {e}"))?;
    let _ = stream.set_nodelay(true);
    let watch = stream.try_clone().map_err(|e| e.to_string())?;
    let seen = RefCell::new(String::new());
    let pin = |f: &[u8; 32]| {
        *seen.borrow_mut() = hex(f);
        fingerprint == "any" || fingerprint.eq_ignore_ascii_case(&hex(f))
    };
    // With lossy tiles, so the boot tests run this decoder too: the
    // screens are compared once they rest, when every tile is exact.
    let features = foddi_frd_client::SUPPORTED;
    let mut c =
        Client::connect_with(Tcp(stream), random, &pin, "frd-headless", features).map_err(|e| {
            match seen.borrow().as_str() {
                "" => format!("no connection: {e:?}"),
                f => format!("the server's fingerprint is {f}, not the one given: not connected"),
            }
        })?;
    if fingerprint == "any" {
        eprintln!(
            "frd-headless: warning: fingerprint not checked ('any'): nothing proves which machine answered"
        );
    }
    println!("frd-headless: connected to '{}', fingerprint {}", c.server, seen.borrow());
    match c.sign_in(user, password.as_bytes()).map_err(|e| format!("{e:?}"))? {
        SignIn::Welcome { .. } => {}
        other => return Err(format!("not signed in: {other:?}")),
    }
    c.monitors(&monitors).map_err(|e| format!("{e:?}"))?;

    // Frames until every screen arrived and the desktop rests.
    let start = Instant::now();
    let mut last = Instant::now();
    let mut drawn: Vec<bool> = Vec::new();
    let mut frames = 0u32;
    loop {
        let whole = !drawn.is_empty() && drawn.iter().all(|d| *d);
        if whole && last.elapsed() >= QUIET {
            break;
        }
        if start.elapsed() > LIMIT {
            return Err("the screens did not arrive in time".into());
        }
        if !c.waiting() && !readable(&watch, Duration::from_millis(200)) {
            continue;
        }
        match c.step().map_err(|e| format!("{e:?}"))? {
            Event::Layout => drawn = vec![false; c.screens().len()],
            Event::Frame { screen, .. } => {
                drawn[screen] = true;
                frames += 1;
                last = Instant::now();
            }
            Event::Bye(reason) => {
                return Err(format!("the server ended the session (reason {reason})"));
            }
            Event::None | Event::Clipboard => {}
        }
    }

    // Leave, and draw what was still on its way, so that the pictures
    // are the last ones the server sent.
    c.leave();
    while let Ok(event) = c.step() {
        if matches!(event, Event::Bye(_)) {
            break;
        }
    }
    println!("frd-headless: {frames} frames on {} screen(s)", c.screens().len());
    for (i, s) in c.screens().iter().enumerate() {
        let (w, h) = (s.picture.width() as usize, s.picture.height() as usize);
        let path = format!("{prefix}-{i}.ppm");
        save(&path, w, h, s.picture.pixels()).map_err(|e| format!("cannot write {path}: {e}"))?;
        println!(
            "frd-headless: screen {i} {w}x{h} adler32 {:08x} saved as {path}",
            adler32(s.picture.pixels())
        );
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("frd-headless: {e}");
            ExitCode::FAILURE
        }
    }
}
