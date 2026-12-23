//! Acts as another AI program (ADR-0101): talks to `mcpd` over HTTP on
//! the loopback address, as a program would. The boot test puts the keys
//! of an allowed program and of one that may only read the state of the
//! system in `FoddiOS/mcp-test`; without the file (every real system) it
//! does nothing.
//!
//! It lists the tools, reads the system's health, and asks to delete a
//! folder twice: the test presses "Don't allow" first, then "Allow". The
//! folder must still be there after the first answer. Last it asks to move a
//! file with very long names, and the test says no.
//!
//! Capabilities: 0 = the vfs endpoint, 1 = netd.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use libfoddi::fs::Mount;
use libfoddi::ipc::Handle;
use libfoddi::net::{Ipv4, MCP_PORT, Net};
use libfoddi::println;
use libfoddi::syscall;

libfoddi::entry!(main);
libfoddi::heap!();

const VFS: Handle = 0;
const NETD: Handle = 1;
const DISK_BUF: u64 = 0x2000_0000;
const NET_BUF: u64 = 0x4000_0000;
const VICTIM: &str = "docs/Vittima";
const META: &str = r#""_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientInfo":{"name":"mcp-check","version":"1"},"io.modelcontextprotocol/clientCapabilities":{}}"#;

/// Sends one POST and returns the whole answer.
fn post(net: &mut Net, headers: &str, body: &str) -> Option<String> {
    let s = net.tcp_connect(Ipv4::new(127, 0, 0, 1), MCP_PORT).ok()?;
    let head = format!(
        "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{MCP_PORT}\r\nContent-Type: application/json\r\n\
         Accept: application/json, text/event-stream\r\nContent-Length: {}\r\n{headers}\r\n",
        body.len()
    );
    let mut answer = Vec::new();
    let sent = net.tcp_send(s, head.as_bytes()).and_then(|()| net.tcp_send(s, body.as_bytes()));
    if sent.is_ok() {
        let mut buf = [0u8; 4096];
        while let Ok(n @ 1..) = net.tcp_recv(s, &mut buf) {
            answer.extend_from_slice(&buf[..n]);
        }
    }
    net.tcp_close(s);
    String::from_utf8(answer).ok()
}

/// A request of the current revision.
fn ask(net: &mut Net, token: &str, method: &str, name: &str, params: &str) -> String {
    let named = if name.is_empty() { String::new() } else { format!("Mcp-Name: {name}\r\n") };
    let headers = format!(
        "Authorization: Bearer {token}\r\nMCP-Protocol-Version: 2026-07-28\r\n\
         Mcp-Method: {method}\r\n{named}"
    );
    let body =
        format!(r#"{{"jsonrpc":"2.0","id":7,"method":"{method}","params":{{{META}{params}}}}}"#);
    post(net, &headers, &body).unwrap_or_default()
}

fn call(net: &mut Net, token: &str, tool: &str, arguments: &str) -> String {
    let params = format!(r#","name":"{tool}","arguments":{{{arguments}}}"#);
    ask(net, token, "tools/call", tool, &params)
}

fn there(disk: &mut Mount) -> bool {
    disk.open(VICTIM).map(|f| disk.close(f)).is_ok()
}

fn main() -> i32 {
    let Ok(mut disk) = Mount::connect(VFS, "disk", DISK_BUF) else { return 0 };
    let Ok(f) = disk.open("FoddiOS/mcp-test") else { return 0 };
    let mut keys = [0u8; 256];
    let n = disk.read(&f, 0, &mut keys).unwrap_or(0);
    disk.close(f);
    let mut keys = core::str::from_utf8(&keys[..n]).unwrap_or("").lines();
    let (Some(all), Some(system)) = (keys.next(), keys.next()) else {
        println!("mcp-check: FAILED: no keys");
        return 1;
    };
    let Ok(mut net) = Net::connect(NETD, NET_BUF) else {
        println!("mcp-check: FAILED: no network");
        return 1;
    };
    let check = |what: &str, ok: bool, answer: &str| {
        if ok {
            println!("mcp-check: {what}");
        } else {
            println!("mcp-check: FAILED: {what}: {answer}");
        }
    };
    // The server listens a moment after it starts.
    for _ in 0..60 {
        if post(&mut net, "", "{}").is_some_and(|a| !a.is_empty()) {
            break;
        }
        syscall::sleep_ms(1000);
    }

    let refused = |a: &str| a.starts_with("HTTP/1.1 401 ");
    let a = post(&mut net, "", "{}").unwrap_or_default();
    check("a program without a key is refused", refused(&a), &a);
    let other = format!("{}{}", &all[..all.len() - 1], if all.ends_with('0') { '1' } else { '0' });
    let a = ask(&mut net, &other, "tools/list", "", "");
    check("a program that was not allowed is refused", refused(&a), &a);
    let web = format!("Authorization: Bearer {all}\r\nOrigin: http://example.org\r\n");
    let a = post(&mut net, &web, "{}").unwrap_or_default();
    check("a web page is refused", a.starts_with("HTTP/1.1 403 "), &a);

    let a = ask(&mut net, all, "server/discover", "", "");
    check("finds FoddiOS", a.contains(r#""supportedVersions":["2026-07-28""#), &a);
    let a = ask(&mut net, all, "tools/list", "", "");
    let ok = ["delete", "read_file", "system_health", "list_windows"]
        .iter()
        .all(|t| a.contains(&format!(r#"{{"name":"{t}""#)));
    check("lists the tools", ok, &a);
    let a = ask(&mut net, system, "tools/list", "", "");
    let ok = a.contains("system_health") && !a.contains("read_file") && !a.contains("delete");
    check("another program sees only its own tools", ok, &a);

    // A client of an older revision.
    let old = format!("Authorization: Bearer {all}\r\n");
    let hello = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"mcp-check","version":"1"}}}"#;
    let a = post(&mut net, &old, hello).unwrap_or_default();
    let old = format!("{old}MCP-Protocol-Version: 2025-06-18\r\n");
    let list = r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#;
    let b = post(&mut net, &old, list).unwrap_or_default();
    let ok = a.contains(r#""protocolVersion":"2025-06-18""#) && b.contains("system_health");
    check("an older program is served", ok, &a);

    // The test signs in only after this line, so nobody is there yet.
    let locked = |a: &String| a.contains("The computer is locked");
    let a = call(&mut net, all, "system_health", "");
    check("nothing is read before the sign-in", locked(&a), &a);
    let mut a = a;
    for _ in 0..300 {
        if !locked(&a) {
            break;
        }
        syscall::sleep_ms(1000);
        a = call(&mut net, all, "system_health", "");
    }
    check("reads the system's health", a.contains(r#""isError":false"#), &a);
    let a = call(&mut net, all, "read_file", r#""path":"docs/nota.txt""#);
    check("reads a file", a.contains("appunti per il programma"), &a);
    let a = call(&mut net, all, "read_file", r#""path":"FoddiOS/mcp.conf""#);
    check("cannot read the system's folder", a.contains(r#""isError":true"#), &a);
    // It may use the folders docs and Archivio only.
    let a = call(&mut net, all, "read_file", r#""path":"hello.txt""#);
    let b = call(&mut net, all, "write_file", r#""path":"docs2/a.txt","content":"x""#);
    let c = call(&mut net, all, "delete", r#""path":"docs""#);
    let d = call(&mut net, all, "move", r#""from":"docs/nota.txt","to":"nota.txt""#);
    let outside = |a: &String| a.contains("allowed only") && a.contains("Archivio");
    check("cannot leave the folders the user chose", [&a, &b, &c, &d].into_iter().all(outside), &a);
    let a = call(&mut net, system, "read_file", r#""path":"docs/nota.txt""#);
    check("cannot use a tool it was not given", a.contains("-32602"), &a);

    let victim = format!(r#""path":"{VICTIM}""#);
    println!("mcp-check: asks to delete a folder");
    let a = call(&mut net, all, "delete", &victim);
    let ok = a.contains("did not allow") && there(&mut disk);
    check("the user did not allow it and the folder is still there", ok, &a);
    println!("mcp-check: asks once more");
    let a = call(&mut net, all, "delete", &victim);
    let ok = a.contains(r#""isError":false"#) && !there(&mut disk);
    check("the user allowed it and the folder is gone", ok, &a);
    // Names as long as they can be: the card must show them whole.
    let (from, to) =
        (format!("docs/{}", "W".repeat(120)), format!("Archivio/{}", "documenti/".repeat(20)));
    println!("mcp-check: asks with long names");
    let a = call(&mut net, all, "move", &format!(r#""from":"{from}","to":"{to}fine.txt""#));
    check("the user did not allow the long names", a.contains("did not allow"), &a);
    // The test locks the screens while this question is open.
    println!("mcp-check: asks before the lock");
    let a = call(&mut net, all, "create_folder", r#""path":"docs/Bloccata""#);
    let b = call(&mut net, all, "read_file", r#""path":"docs/nota.txt""#);
    let ok = a.contains("did not answer") && locked(&b) && disk.open("docs/Bloccata").is_err();
    check("locking the screens ends the question and stops the reads", ok, &a);
    let mut a = b;
    for _ in 0..300 {
        if !locked(&a) {
            break;
        }
        syscall::sleep_ms(1000);
        a = call(&mut net, all, "read_file", r#""path":"docs/nota.txt""#);
    }
    check("reads again once unlocked", a.contains("appunti per il programma"), &a);
    println!("mcp-check: done");
    0
}
