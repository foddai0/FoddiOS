//! Network check: waits for DHCP, pings the gateway, resolves names with
//! DNS and fetches a page over TCP.
//!
//! Capabilities: 0 = netd endpoint. Start argument 0 = 1 runs the local
//! checks against helper servers on the QEMU host (`tools/nethelper.py`):
//! DNS on 10.0.2.2:5353 and HTTP on 10.0.2.2:8080. Without it, the check
//! tries the real internet (example.com) and only reports what happens.

#![no_std]
#![no_main]

use libfoddi::ipc::Handle;
use libfoddi::net::{Ipv4, Net};
use libfoddi::println;
use libfoddi::syscall::sleep_ms;

libfoddi::entry!(main);

const NETD: Handle = 0;
const HOST: Ipv4 = Ipv4::new(10, 0, 2, 2);

/// Fetches `path` from `ip:port` over HTTP/1.0 and prints the status line
/// and up to three lines of the body.
fn http_get(net: &mut Net, ip: Ipv4, port: u16, host: &str, label: &str) -> Result<(), i64> {
    let sock = net.tcp_connect(ip, port)?;
    println!("net-check: {label}: connected to {ip}:{port}");
    let mut request = [0u8; 128];
    let mut n = 0;
    for part in ["GET / HTTP/1.0\r\nHost: ", host, "\r\nUser-Agent: FoddiOS\r\n\r\n"] {
        request[n..n + part.len()].copy_from_slice(part.as_bytes());
        n += part.len();
    }
    net.tcp_send(sock, &request[..n])?;
    let mut page = [0u8; 4096];
    let mut len = 0;
    loop {
        let got = net.tcp_recv(sock, &mut page[len..])?;
        if got == 0 || len + got == page.len() {
            len += got;
            break;
        }
        len += got;
    }
    net.tcp_close(sock);
    let text = core::str::from_utf8(&page[..len]).unwrap_or("");
    let mut lines = text.lines();
    println!("net-check: {label}: {}", lines.next().unwrap_or("(empty reply)"));
    // Body: after the empty line ending the headers.
    let body = text.split("\r\n\r\n").nth(1).unwrap_or("");
    for line in body.lines().filter(|l| !l.trim().is_empty()).take(3) {
        println!("net-check: {label}: body: {}", line.trim());
    }
    println!("net-check: {label}: {len} bytes received");
    Ok(())
}

fn main() -> i32 {
    let local = libfoddi::start_args()[0] == 1;
    let mut net = match Net::connect(NETD, 0x1000_0000) {
        Ok(n) => n,
        Err(e) => {
            println!("net-check: cannot reach netd: error {e}");
            return 1;
        }
    };
    let mut config = None;
    for _ in 0..100 {
        if let Ok(Some(c)) = net.config() {
            config = Some(c);
            break;
        }
        sleep_ms(100);
    }
    let Some(config) = config else {
        println!("net-check: no address from DHCP");
        return 1;
    };
    println!("net-check: address {} gateway {} DNS {}", config.address, config.gateway, config.dns);

    for _ in 0..3 {
        match net.ping(config.gateway) {
            Ok(ms) => println!("net-check: ping {}: reply in {ms} ms", config.gateway),
            Err(e) => println!("net-check: ping {}: error {e}", config.gateway),
        }
    }

    if local {
        match net.resolve("foddios.test", Some((HOST, 5353))) {
            Ok(ip) => println!("net-check: foddios.test is {ip}"),
            Err(e) => println!("net-check: cannot resolve foddios.test: error {e}"),
        }
        if let Err(e) = http_get(&mut net, HOST, 8080, "foddios.test", "local") {
            println!("net-check: local: HTTP failed: error {e}");
        }
    } else {
        match net.resolve("example.com", None) {
            Ok(ip) => {
                println!("net-check: example.com is {ip}");
                if let Err(e) = http_get(&mut net, ip, 80, "example.com", "internet") {
                    println!("net-check: internet: HTTP failed: error {e}");
                }
            }
            Err(e) => println!("net-check: cannot resolve example.com: error {e}"),
        }
    }
    println!("net-check: done");
    0
}
