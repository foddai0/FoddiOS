//! `containersd`: the container service (ADR-0056, milestone V7).
//!
//! It keeps the image store: it pulls OCI images over HTTPS from
//! registries into `FoddiOS/containers` on the data disk, checking every
//! blob against its digest (`pull.rs`, `store.rs`). It runs containers in
//! the container host, a small Linux virtual machine with our agent
//! (`run.rs`). Programs (the Terminal's `containers` command) use it
//! through the protocol of `libfoddi::containers`; pulls and runs are
//! jobs done by a worker thread (`jobs.rs`), one at a time.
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
mod jobs;
mod pull;
mod run;
mod store;
mod volumes;

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use libfoddi::containers::*;
use libfoddi::fs::{Clients, Mount};
use libfoddi::ipc::{self, Handle, Message, NO_CAP};
use libfoddi::println;
use libfoddi::syscall::{EBUSY, EINVAL, EIO, ENOENT, ENOSYS};

libfoddi::entry!(main);
libfoddi::heap!();

pub const VFS: Handle = 0;
const ENDPOINT: Handle = 1;
const DISK_BUF: u64 = 0x1000_0000;
/// Client buffers: 64 windows of 16 MiB (to 0xc000_0000).
const CLIENTS_BASE: u64 = 0x8000_0000;
const TEST_LIST: &str = "FoddiOS/containers-test";

fn test_list(disk: &mut Mount) -> String {
    let Ok(file) = disk.open(TEST_LIST) else { return String::new() };
    let mut buf = alloc::vec![0u8; file.size.min(4096) as usize];
    let n = disk.read(&file, 0, &mut buf).unwrap_or(0);
    disk.close(file);
    buf.truncate(n);
    String::from_utf8(buf).unwrap_or_default()
}

/// `outer:inner`, with the outer port in the range netd publishes
/// (1024 to 49151: never a system port, never one of NAT's own).
fn port_pair(text: &str) -> Option<(u16, u16)> {
    let (o, i) = text.split_once(':')?;
    let (o, i): (u16, u16) = (o.parse().ok()?, i.parse().ok()?);
    ((1024..49152).contains(&o) && i != 0).then_some((o, i))
}

/// A test list line `run [-p outer:inner | -v name:/path]... <name> [args]`.
fn run_test(disk: &mut Mount, line: &str) {
    let mut words = line.split_whitespace().peekable();
    let mut ports = Vec::new();
    let mut volumes = Vec::new();
    loop {
        match words.peek() {
            Some(&"-p") => {
                words.next();
                match words.next().and_then(port_pair) {
                    Some(p) => ports.push(p),
                    None => return,
                }
            }
            Some(&"-v") => {
                words.next();
                match words.next().and_then(volumes::pair) {
                    Some(v) => volumes.push(v),
                    None => return,
                }
            }
            _ => break,
        }
    }
    let Some(name) = words.next() else { return };
    let args: Vec<String> = words.map(String::from).collect();
    jobs::run_now(disk, jobs::Request::Run(String::from(name), args, ports, volumes));
}

/// The registry host of an image name, without its port.
fn registry_host(name: &str) -> Option<String> {
    foddi_oci::reference::Reference::parse(name)
        .ok()
        .and_then(|r| http::Url::new(r.api_host(), "/"))
        .map(|u| u.host)
}

fn pull_tests(disk: &mut Mount) {
    for line in test_list(disk).lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some(rest) = line.strip_prefix("run ") {
            run_test(disk, rest);
            continue;
        }
        let name = line;
        if !registry_host(name).as_deref().is_some_and(http::is_test_host) {
            println!("containersd: {name}: only test registries are pulled at boot");
            continue;
        }
        jobs::run_now(disk, jobs::Request::Pull(String::from(name)));
        if jobs::last(|o| o.state == JOB_DONE)
            && let Ok(cmd) = pull::command(disk, name)
        {
            println!("containersd: {name} starts with: {cmd}");
        }
    }
}

fn put(buf: &mut [u8], text: &[u8]) -> u64 {
    let n = text.len().min(buf.len());
    buf[..n].copy_from_slice(&text[..n]);
    n as u64
}

fn request_text(buf: &[u8], len: u64) -> Result<&str, i64> {
    let n = len as usize;
    if n > buf.len() {
        return Err(EINVAL);
    }
    core::str::from_utf8(&buf[..n]).map_err(|_| EINVAL)
}

fn answer(
    disk: &mut Option<Mount>,
    clients: &mut Clients,
    badge: u64,
    msg: &Message,
) -> Result<Message, i64> {
    if msg.label == CT_ATTACH {
        if msg.cap == NO_CAP {
            return Err(EINVAL);
        }
        clients.attach(badge, msg.cap as Handle)?;
        return Ok(Message::new(0));
    }
    let buf = clients.buffer(badge).ok_or(EINVAL)?;
    let mut r = Message::new(0);
    match msg.label {
        CT_IMAGES => {
            let d = disk.as_mut().ok_or(EIO)?;
            let mut text = String::new();
            let list = store::images(d);
            for (name, digest) in &list {
                text.push_str(name);
                text.push('\t');
                text.push_str(digest);
                text.push('\n');
            }
            r.data = [list.len() as u64, put(buf, text.as_bytes()), 0, 0, 0, 0];
        }
        CT_VOLUMES => {
            let d = disk.as_mut().ok_or(EIO)?;
            let mut text = String::new();
            let list = volumes::list(d);
            for (name, size) in &list {
                text.push_str(name);
                text.push('\t');
                text.push_str(&size.to_string());
                text.push('\n');
            }
            r.data = [list.len() as u64, put(buf, text.as_bytes()), 0, 0, 0, 0];
        }
        CT_VOLUME_REMOVE => {
            let name = String::from(request_text(buf, msg.data[0])?);
            if jobs::busy() {
                return Err(EBUSY);
            }
            volumes::remove(disk.as_mut().ok_or(EIO)?, &name)?;
        }
        CT_PULL => {
            let name = String::from(request_text(buf, msg.data[0])?);
            let host = registry_host(&name).ok_or(EINVAL)?;
            let d = disk.as_mut().ok_or(EIO)?;
            if jobs::busy() {
                return Err(EBUSY);
            }
            if !store::accepted(d, &host) {
                if msg.data[1] != 1 {
                    let mut n = Message::new(NEEDS_NOTICE as u64);
                    n.data[0] = put(buf, host.as_bytes());
                    return Ok(n);
                }
                store::accept(d, &host)?;
                println!("containersd: the user accepted the notice for {host}");
            }
            println!("containersd: pull of {name} asked for");
            jobs::start(jobs::Request::Pull(name))?;
        }
        CT_RUN => {
            let text = request_text(buf, msg.data[0])?;
            let mut parts = text.split('\0').map(String::from);
            // The first data[1] parts are published ports, `outer:inner`.
            let mut ports = Vec::new();
            for _ in 0..msg.data[1].min(8) {
                ports.push(parts.next().as_deref().and_then(port_pair).ok_or(EINVAL)?);
            }
            // Then data[2] volumes, `name:/path`.
            let mut vols: Vec<(String, String)> = Vec::new();
            if msg.data[1] > 8 || msg.data[2] > volumes::MAX as u64 {
                return Err(EINVAL);
            }
            for _ in 0..msg.data[2] {
                let v = parts.next().as_deref().and_then(volumes::pair).ok_or(EINVAL)?;
                if vols.iter().any(|(n, at)| *n == v.0 || volumes::overlap(at, &v.1)) {
                    return Err(EINVAL);
                }
                vols.push(v);
            }
            let name = parts.next().filter(|n| !n.is_empty()).ok_or(EINVAL)?;
            let args: Vec<String> = parts.collect();
            let d = disk.as_mut().ok_or(EIO)?;
            pull::image(d, &name)?;
            if vols.is_empty() {
                println!(
                    "containersd: run of {name} asked for ({} arguments, {} published ports)",
                    args.len(),
                    ports.len()
                );
            } else {
                println!(
                    "containersd: run of {name} asked for ({} arguments, {} published ports, {} volumes)",
                    args.len(),
                    ports.len(),
                    vols.len()
                );
            }
            jobs::start(jobs::Request::Run(name, args, ports, vols))?;
        }
        CT_JOB => {
            r.data = jobs::last(|o| {
                let n = put(buf, o.message.as_bytes());
                [o.state, o.kind, o.code as u64, o.ran, o.output.len() as u64, n]
            });
            if let Some((_, total)) = disk.as_mut().and_then(|d| run::live_log(d, 0, &mut [])) {
                r.data[4] = total as u64;
            }
        }
        CT_LOG => {
            let at = msg.data[0] as usize;
            // A running container's output is read from its job disk.
            let live = disk.as_mut().and_then(|d| run::live_log(d, at, buf));
            r.data = match live {
                Some((n, total)) => [n as u64, total as u64, 1, 0, 0, 0],
                None => jobs::last(|o| {
                    let from = at.min(o.output.len());
                    [put(buf, &o.output[from..]), o.output.len() as u64, 0, 0, 0, 0]
                }),
            };
        }
        CT_REMOVE => {
            let name = String::from(request_text(buf, msg.data[0])?);
            let full =
                foddi_oci::reference::Reference::parse(&name).map_err(|_| EINVAL)?.to_string();
            if jobs::busy() {
                return Err(EBUSY);
            }
            let d = disk.as_mut().ok_or(EIO)?;
            store::remove_image(d, &full)?;
            let mut keep = Vec::new();
            for (other, _) in store::images(d) {
                if let Ok(img) = pull::image(d, &other) {
                    keep.push(img.manifest_digest.hex());
                    keep.push(img.manifest.config.digest.hex());
                    keep.extend(img.manifest.layers.iter().map(|l| l.digest.hex()));
                }
            }
            let removed = store::collect(d, &keep);
            println!("containersd: removed {full}, {removed} blobs deleted");
            r.data[0] = removed as u64;
        }
        CT_STOP => {
            if !run::stop() {
                return Err(ENOENT);
            }
            println!("containersd: the container was stopped");
        }
        _ => return Err(ENOSYS),
    }
    Ok(r)
}

fn main() -> i32 {
    // Ports an earlier containersd left published (it ended mid-run).
    http::unpublish_all();
    let mut disk = match Mount::connect(VFS, "disk", DISK_BUF) {
        Ok(mut disk) => match store::prepare(&mut disk) {
            Ok(()) => {
                volumes::prepare(&mut disk);
                let n = store::images(&mut disk).len();
                println!("containersd: ready, {n} images in {}", store::ROOT);
                pull_tests(&mut disk);
                Some(disk)
            }
            Err(e) => {
                println!("containersd: cannot prepare {} ({e})", store::ROOT);
                None
            }
        },
        Err(e) => {
            println!("containersd: no disk ({e}), images cannot be stored");
            None
        }
    };
    if !jobs::start_worker() {
        println!("containersd: no worker thread");
        return 1;
    }
    let mut clients = Clients::new(CLIENTS_BASE);
    let mut msg = Message::new(0);
    loop {
        let Ok((token, badge)) = ipc::recv_badged(ENDPOINT, &mut msg) else { return 1 };
        let reply =
            answer(&mut disk, &mut clients, badge, &msg).unwrap_or_else(|e| Message::new(e as u64));
        let _ = ipc::reply(token, &reply);
    }
}
