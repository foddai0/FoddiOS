//! Talks to the local TLS test servers of `tools/nethelper.py` from the
//! host: a full TLS 1.3 handshake with certificate checks, then HTTP.

use foddi_tls::Error;
use foddi_tls::http;
use foddi_tls::tls::{Buffers, Client, Config, Transport};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

struct Tcp(TcpStream);

impl Transport for Tcp {
    fn send(&mut self, data: &[u8]) -> Result<(), i64> {
        self.0.write_all(data).map_err(|_| -5)
    }

    fn recv(&mut self, buf: &mut [u8]) -> Result<usize, i64> {
        self.0.read(buf).map_err(|_| -5)
    }
}

fn random(out: &mut [u8]) {
    let mut f = std::fs::File::open("/dev/urandom").unwrap();
    f.read_exact(out).unwrap();
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64
}

struct Helper(Child);

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start_helper() -> Option<Helper> {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tools/nethelper.py");
    let child = Command::new("python3").arg(root).spawn().ok()?;
    let helper = Helper(child);
    for _ in 0..50 {
        if TcpStream::connect("127.0.0.1:8443").is_ok()
            && TcpStream::connect("127.0.0.1:8444").is_ok()
            && TcpStream::connect("127.0.0.1:8446").is_ok()
            && TcpStream::connect("127.0.0.1:8447").is_ok()
            && TcpStream::connect("127.0.0.1:8448").is_ok()
            && TcpStream::connect("127.0.0.1:8451").is_ok()
            && TcpStream::connect("127.0.0.1:8452").is_ok()
        {
            return Some(helper);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    None
}

static TEST_ROOT: &[u8] = include_bytes!("../../../build/test-keys/root.der");

fn get(
    port: u16,
    host: &str,
    path: &str,
    roots: &[u8],
    body: &mut [u8],
) -> Result<http::Response, Error> {
    let tcp = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let mut bufs = Box::new(Buffers::new());
    let cfg = Config { host, now: now(), random, roots, alpn: Some(b"http/1.1"), pin: None };
    let mut tls = Client::connect(Tcp(tcp), &mut bufs, &cfg)?;
    let r = http::request(&mut tls, "GET", host, path, &[], &[], body)?;
    tls.close();
    Ok(r)
}

#[test]
fn handshake_and_http() {
    let Some(_helper) = start_helper() else {
        eprintln!("cannot start tools/nethelper.py: test skipped");
        return;
    };
    let mut body = vec![0u8; 200_000];
    for port in [8443, 8444] {
        let r = get(port, "foddios.test", "/", TEST_ROOT, &mut body).expect("request");
        assert_eq!(r.status, 200);
        assert_eq!(&body[..r.body_len], b"Hello from the host!\nCiao dall'host!\n");

        let r = get(port, "www.foddios.test", "/big", TEST_ROOT, &mut body).expect("big request");
        assert_eq!(r.body_len, 100_000);
        assert!(body[..r.body_len].starts_with(b"line 0 "));
        assert_eq!(&body[99_950..99_959], b"line 1999");

        // Wrong name, unknown root.
        assert_eq!(
            get(port, "other.test", "/", TEST_ROOT, &mut body).unwrap_err(),
            Error::HostMismatch
        );
        assert_eq!(
            get(port, "foddios.test", "/", foddi_tls::x509::ROOTS, &mut body).unwrap_err(),
            Error::UnknownIssuer
        );
    }
    // Trust by fingerprint, without roots, host name or dates: the
    // function sees the certificate's SHA-256 and decides.
    let seen = std::cell::Cell::new([0u8; 32]);
    let pinned = |accept: bool| {
        let pin = |f: &[u8; 32]| {
            seen.set(*f);
            accept
        };
        let tcp = TcpStream::connect(("127.0.0.1", 8443)).unwrap();
        let mut bufs = Box::new(Buffers::new());
        let cfg = Config { host: "", now: 0, random, roots: &[], alpn: None, pin: Some(&pin) };
        Client::connect(Tcp(tcp), &mut bufs, &cfg).map(|mut c| c.close())
    };
    assert_eq!(pinned(true), Ok(()));
    assert_ne!(seen.get(), [0u8; 32]);
    assert_eq!(pinned(false).unwrap_err(), Error::UnknownIssuer);

    // The server on 8446 only speaks TLS_AES_128_GCM_SHA256 with the
    // P-256 key exchange; its status page names the cipher in use.
    let r = get(8446, "foddios.test", "/", TEST_ROOT, &mut body).expect("AES-GCM request");
    assert_eq!(r.status, 200);
    let page = String::from_utf8_lossy(&body[..r.body_len]);
    assert!(page.contains("TLS_AES_128_GCM_SHA256"), "{page}");
    // 8451 only speaks TLS_AES_256_GCM_SHA384 (the SHA-384 key schedule).
    let r = get(8451, "foddios.test", "/", TEST_ROOT, &mut body).expect("AES-256-GCM request");
    let page = String::from_utf8_lossy(&body[..r.body_len]);
    assert!(page.contains("TLS_AES_256_GCM_SHA384"), "{page}");

    // TLS 1.2 only: ECDSA, ChaCha20-Poly1305, X25519 on 8447; RSA with
    // PKCS#1 v1.5 signatures, AES-128-GCM, P-256 on 8448.
    for (port, host, cipher) in [
        (8447, "foddios.test", "ECDHE-ECDSA-CHACHA20-POLY1305"),
        (8448, "www.foddios.test", "ECDHE-RSA-AES128-GCM-SHA256"),
        (8452, "foddios.test", "ECDHE-ECDSA-AES256-GCM-SHA384"),
    ] {
        let r = get(port, host, "/", TEST_ROOT, &mut body).expect("TLS 1.2 request");
        assert_eq!(r.status, 200);
        let page = String::from_utf8_lossy(&body[..r.body_len]);
        assert!(page.contains("TLSv1.2") && page.contains(cipher), "{page}");
        assert_eq!(
            get(port, "foddios.test", "/", foddi_tls::x509::ROOTS, &mut body).unwrap_err(),
            Error::UnknownIssuer
        );
    }
}
