//! `ct-hello`: the program of the test image `test/hello` (ADR-0056). It
//! prints what it sees from inside a container, so the boot test can
//! check the namespaces, the arguments, the environment and the layers.
//! `--ticks=N` then prints a line every half second, `--exit=N` sets the
//! exit code.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use linux_rt::sys::*;
use linux_rt::{Start, println};

linux_rt::entry!(main);

fn read_file(path: &str) -> Option<String> {
    let fd = openat(AT_FDCWD, path, O_RDONLY, 0).ok()?;
    let mut out = Vec::new();
    let mut buf = [0u8; 512];
    while let Ok(n @ 1..) = read(fd, &mut buf) {
        out.extend_from_slice(&buf[..n]);
    }
    close(fd);
    String::from_utf8(out).ok()
}

fn main(start: Start) -> i32 {
    println!("Hello from a container");
    println!("hello: pid {}", getpid());
    let host = read_file("/proc/sys/kernel/hostname").unwrap_or_default();
    println!("hello: hostname {}", host.trim_end());
    println!("hello: user {}", getuid());
    println!("hello: args {}", start.args[1..].join(" "));
    if let Some(v) = start.env.iter().find_map(|e| e.strip_prefix("GREETING=")) {
        println!("hello: env GREETING={v}");
    }
    match read_file("/app/greeting") {
        Some(g) => println!("hello: greeting {}", g.trim_end()),
        None => println!("hello: no greeting"),
    }
    // The lower layer's file that the upper layer whites out.
    let removed = lmode(AT_FDCWD, "/etc/os-release").is_err();
    println!("hello: whiteout {}", if removed { "applied" } else { "missing" });
    let cwd_ok = lmode(AT_FDCWD, "greeting").is_ok();
    println!("hello: workdir {}", if cwd_ok { "ok" } else { "wrong" });
    // --ticks=N: one line every half second, N times (the live console
    // and background tests).
    let ticks: u32 = start
        .args
        .iter()
        .find_map(|a| a.strip_prefix("--ticks="))
        .and_then(|n| n.parse().ok())
        .unwrap_or(0);
    for i in 1..=ticks {
        sleep_ms(500);
        println!("hello: tick {i} of {ticks}");
    }
    // --serve[=PORT] (8080 by default): answer one TCP connection with a
    // line, then end (the published-port test).
    let serve = start.args.iter().find_map(|a| match a.as_str() {
        "--serve" => Some(8080),
        a => a.strip_prefix("--serve=").and_then(|p| p.parse().ok()),
    });
    if let Some(port) = serve {
        match tcp_listen(port) {
            Ok(l) => {
                println!("hello: listening on port {port}");
                match accept(l) {
                    Ok(c) => {
                        let _ =
                            linux_rt::write_all(c, b"Hello from a container over the network\n");
                        close(c);
                        println!("hello: answered a connection");
                    }
                    Err(e) => println!("hello: accept failed ({e})"),
                }
                close(l);
            }
            Err(e) => println!("hello: cannot listen on port {port} ({e})"),
        }
    }
    start
        .args
        .iter()
        .find_map(|a| a.strip_prefix("--exit="))
        .and_then(|c| c.parse().ok())
        .unwrap_or(0)
}
