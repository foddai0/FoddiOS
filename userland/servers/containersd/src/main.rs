//! `containersd`: the container service (ADR-0056, milestone V7).
//!
//! It keeps the image store: it pulls OCI images over HTTPS from
//! registries into `FoddiOS/containers` on the data disk, checking every
//! blob against its digest (`pull.rs`, `store.rs`). It runs containers in
//! the container host, a small Linux virtual machine with our agent
//! (`run.rs`). The Terminal command and the protocol for programs come
//! with the next steps; until then the endpoint answers every request
//! with `ENOSYS`.
//!
//! Tests put a list in `FoddiOS/containers-test`, one line each: an image
//! name on the stand-in registry (`*.foddios.test`) is pulled, and
//! `run <name> [arguments]` runs a pulled image; the results are logged.
//! Other registries are never pulled at boot: a pull from them comes only
//! from the user, after the notice of ADR-0056.
//!
//! Capabilities: 0 = vfs (SEND, GRANT), 1 = its endpoint (RECV), 2 = netd
//! (client badge), 3 = the hypervisor, 4 = netd's switch port for the
//! container host (SEND, GRANT).

#![no_std]
#![no_main]

extern crate alloc;

mod http;
mod pull;
mod run;
mod store;

use alloc::string::String;
use libfoddi::fs::Mount;
use libfoddi::ipc::{self, Handle, Message};
use libfoddi::println;
use libfoddi::syscall::ENOSYS;

libfoddi::entry!(main);
libfoddi::heap!();

pub const VFS: Handle = 0;
const ENDPOINT: Handle = 1;
const DISK_BUF: u64 = 0x1000_0000;
const TEST_LIST: &str = "FoddiOS/containers-test";

fn test_list(disk: &mut Mount) -> String {
    let Ok(file) = disk.open(TEST_LIST) else { return String::new() };
    let mut buf = alloc::vec![0u8; file.size.min(4096) as usize];
    let n = disk.read(&file, 0, &mut buf).unwrap_or(0);
    disk.close(file);
    buf.truncate(n);
    String::from_utf8(buf).unwrap_or_default()
}

fn run_test(disk: &mut Mount, line: &str) {
    let mut words = line.split_whitespace();
    let Some(name) = words.next() else { return };
    let args: alloc::vec::Vec<String> = words.map(String::from).collect();
    match run::run(disk, name, &args) {
        Ok(r) => match r.outcome {
            Some(foddi_ctjob::Outcome::Exited(code)) => {
                println!("containersd: {name} exited with code {code}")
            }
            Some(foddi_ctjob::Outcome::NotStarted(e)) => {
                println!("containersd: {name}: the command could not be started (error {e})")
            }
            Some(foddi_ctjob::Outcome::NotPrepared) => {
                println!("containersd: {name}: the container could not be prepared")
            }
            None => println!(
                "containersd: {name}: the container host stopped without a result (monitor exit {})",
                r.monitor
            ),
        },
        Err(f) => println!("containersd: cannot run {name}: {} ({})", f.why, f.code),
    }
}

fn pull_tests(disk: &mut Mount) {
    for line in test_list(disk).lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some(rest) = line.strip_prefix("run ") {
            run_test(disk, rest);
            continue;
        }
        let name = line;
        // The host without its port.
        let host = foddi_oci::reference::Reference::parse(name)
            .ok()
            .and_then(|r| http::Url::new(r.api_host(), "/"))
            .map(|u| u.host);
        if !host.as_deref().is_some_and(http::is_test_host) {
            println!("containersd: {name}: only test registries are pulled at boot");
            continue;
        }
        match pull::pull(disk, name) {
            Ok(p) => {
                let files = match p.files {
                    Some(n) => alloc::format!("{n} files"),
                    None => String::from("files not counted"),
                };
                println!(
                    "containersd: pulled {} ({} layers, {} reused, {} bytes downloaded, {files}), manifest {}",
                    p.name, p.layers, p.reused, p.downloaded, p.manifest
                );
                if let Ok(cmd) = pull::command(disk, name) {
                    println!("containersd: {name} starts with: {cmd}");
                }
            }
            Err(f) => println!("containersd: refused {name}: {} ({})", f.why, f.code),
        }
    }
}

fn main() -> i32 {
    match Mount::connect(VFS, "disk", DISK_BUF) {
        Ok(mut disk) => match store::prepare(&mut disk) {
            Ok(()) => {
                let n = store::images(&mut disk).len();
                println!("containersd: ready, {n} images in {}", store::ROOT);
                pull_tests(&mut disk);
            }
            Err(e) => println!("containersd: cannot prepare {} ({e})", store::ROOT),
        },
        Err(e) => println!("containersd: no disk ({e}), images cannot be stored"),
    }
    let mut msg = Message::new(0);
    loop {
        let Ok(token) = ipc::recv(ENDPOINT, &mut msg) else { return 1 };
        let _ = ipc::reply(token, &Message::new(ENOSYS as u64));
    }
}
