//! Runs the TLS 1.3 server on a local socket and talks to it with
//! OpenSSL (`openssl s_client`) and Python's `ssl` module: X25519 and
//! P-256, ChaCha20-Poly1305 and AES-128-GCM, a request and an echoed
//! answer larger than one record.

use foddi_tls::cert::{self, Params};
use foddi_tls::server::{Identity, Server};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

fn random(out: &mut [u8]) {
    let mut f = std::fs::File::open("/dev/urandom").unwrap();
    f.read_exact(out).unwrap();
}

fn identity() -> (Vec<u8>, [u8; 32]) {
    let mut key = [0u8; 32];
    loop {
        random(&mut key);
        if foddi_crypto::p256::valid_secret(&key) {
            break;
        }
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
    let params = Params {
        name: "FoddiOS test",
        ips: &[[127, 0, 0, 1]],
        dns: &["localhost"],
        not_before: now - 86_400,
        days: 30,
        serial: [7; 16],
    };
    let mut out = [0u8; 1024];
    let n = cert::self_signed(&key, &params, &mut out).unwrap();
    (out[..n].to_vec(), key)
}

/// Serves one connection: answers every line with "echo: " + the line,
/// and "big" with 40000 bytes.
fn serve(mut sock: TcpStream, id: &Identity) {
    let mut conn = Box::new(Server::new());
    let mut line = Vec::new();
    loop {
        let out = conn.output().to_vec();
        if !out.is_empty() {
            sock.write_all(&out).unwrap();
            conn.sent(out.len());
        }
        if conn.is_closed() {
            return;
        }
        let space = conn.input_space();
        let n = match sock.read(space) {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        conn.received(n);
        if conn.process(id, random).is_err() {
            let out = conn.output().to_vec();
            let _ = sock.write_all(&out);
            return;
        }
        let mut buf = [0u8; 4096];
        loop {
            let n = conn.read(&mut buf);
            if n == 0 {
                break;
            }
            line.extend_from_slice(&buf[..n]);
            let _ = conn.process(id, random);
        }
        while let Some(end) = line.iter().position(|&b| b == b'\n') {
            let text: Vec<u8> = line.drain(..=end).collect();
            let answer = if text.starts_with(b"big") {
                let mut a = vec![b'x'; 40_000];
                a.push(b'\n');
                a
            } else {
                [b"echo: ".as_slice(), &text].concat()
            };
            let mut done = 0;
            while done < answer.len() {
                done += conn.write(&answer[done..]);
                let out = conn.output().to_vec();
                sock.write_all(&out).unwrap();
                conn.sent(out.len());
            }
        }
    }
}

fn start(id: &'static Identity<'static>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for sock in listener.incoming().flatten() {
            std::thread::spawn(move || serve(sock, id));
        }
    });
    port
}

fn leak_identity() -> &'static Identity<'static> {
    let (cert, key) = identity();
    let cert: &'static [u8] = Box::leak(cert.into_boxed_slice());
    Box::leak(Box::new(Identity { cert, key }))
}

#[test]
fn openssl_clients() {
    if Command::new("openssl").arg("version").output().is_err() {
        eprintln!("openssl not found, skipping");
        return;
    }
    let id = leak_identity();
    let port = start(id);
    for (suite, group) in [
        ("TLS_CHACHA20_POLY1305_SHA256", "X25519"),
        ("TLS_AES_128_GCM_SHA256", "P-256"),
        ("TLS_AES_128_GCM_SHA256:TLS_CHACHA20_POLY1305_SHA256", "X25519"),
    ] {
        let mut child = Command::new("openssl")
            .args(["s_client", "-quiet", "-no_ign_eof", "-tls1_3", "-connect"])
            .arg(format!("127.0.0.1:{port}"))
            .args(["-ciphersuites", suite, "-groups", group, "-alpn", "http/1.1"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.as_mut().unwrap().write_all(b"hello\nbig\n").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1500));
        drop(child.stdin.take());
        let out = child.wait_with_output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            text.starts_with("echo: hello\n"),
            "{suite} {group}: {text:.200} {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(text.contains(&"x".repeat(40_000)), "{suite} {group}: {} bytes", text.len());
    }
}

#[test]
fn python_client_checks_the_certificate() {
    let id = leak_identity();
    let port = start(id);
    let path = std::env::temp_dir().join(format!("foddi-server-{port}.der"));
    std::fs::write(&path, id.cert).unwrap();
    let script = format!(
        "import ssl, socket\n\
         pem = ssl.DER_cert_to_PEM_cert(open('{}','rb').read())\n\
         ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)\n\
         ctx.load_verify_locations(cadata=pem)\n\
         ctx.set_alpn_protocols(['http/1.1'])\n\
         s = ctx.wrap_socket(socket.create_connection(('127.0.0.1', {port})), server_hostname='localhost')\n\
         s.sendall(b'ping\\n')\n\
         print(s.version(), s.cipher()[0], s.selected_alpn_protocol(), s.recv(100).decode().strip())\n\
         s.close()",
        path.display()
    );
    let out = Command::new("python3").arg("-c").arg(&script).output();
    let Ok(out) = out else {
        eprintln!("python3 not found, skipping");
        return;
    };
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(text.contains("TLSv1.3"), "{text}");
    assert!(text.contains("http/1.1"), "{text}");
    assert!(text.contains("echo: ping"), "{text}");
}
