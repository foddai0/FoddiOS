//! IPC test client. Handle 0: the server's endpoint with SEND rights only.

#![no_std]
#![no_main]

use libfoddi::ipc::{self, Message};
use libfoddi::{println, syscall};

libfoddi::entry!(main);

const ENDPOINT: ipc::Handle = 0;
const SHARED_AT: u64 = 0x5000_0000;
const ROUND_TRIPS: u64 = 1_000_000;

fn check(ok: bool, what: &str) -> bool {
    if !ok {
        println!("ipc-client: FAILED: {what}");
    }
    ok
}

fn main() -> i32 {
    let mut all_ok = true;

    // 1. Many synchronous round trips.
    let start = syscall::uptime_ms();
    let mut msg = Message::new(1);
    for i in 0..ROUND_TRIPS {
        msg.label = 1;
        msg.data[0] = i;
        if ipc::call(ENDPOINT, &mut msg).is_err() || msg.data[0] != i + 1 {
            println!("ipc-client: FAILED: echo {i}");
            return 1;
        }
    }
    let ms = (syscall::uptime_ms() - start).max(1);
    println!(
        "ipc-client: {ROUND_TRIPS} round trips in {ms} ms ({} per second)",
        ROUND_TRIPS * 1000 / ms
    );

    // 2. Shared memory passed as a capability.
    let mem = ipc::mem_create(4096).expect("mem_create");
    ipc::mem_map(mem, SHARED_AT).expect("mem_map");
    // SAFETY: the memory object is mapped at SHARED_AT (4 KiB).
    let page = unsafe { core::slice::from_raw_parts_mut(SHARED_AT as *mut u8, 4096) };
    page[..14].copy_from_slice(b"hello, server!");
    let mut msg = Message::new(2);
    msg.cap = mem as u64;
    all_ok &= check(
        ipc::call(ENDPOINT, &mut msg).is_ok() && msg.label == 0,
        "server saw shared memory",
    );
    all_ok &= check(
        &page[100..114] == b"hello, client!",
        "client saw server's write",
    );

    // 3. A notification passed as a capability and signalled by the server.
    let n = ipc::notify_create().expect("notify_create");
    let mut msg = Message::new(3);
    msg.cap = n as u64;
    all_ok &= check(
        ipc::call(ENDPOINT, &mut msg).is_ok() && msg.label == 0,
        "server signalled",
    );
    all_ok &= check(ipc::notify_wait(n) == Ok(0b101), "notification bits");

    // 4. Rights and handle checks.
    let mut msg = Message::new(1);
    all_ok &= check(
        ipc::recv(ENDPOINT, &mut msg) == Err(syscall::EPERM),
        "recv needs RECV right",
    );
    all_ok &= check(
        ipc::call(77, &mut msg) == Err(syscall::EBADF),
        "invalid handle",
    );
    all_ok &= check(
        ipc::cap_dup(ENDPOINT, 0) == Err(syscall::EPERM),
        "dup needs GRANT right",
    );
    all_ok &= check(
        ipc::call(mem, &mut msg) == Err(syscall::EBADF),
        "memory object is not an endpoint",
    );
    all_ok &= check(
        ipc::mem_map(mem, SHARED_AT) == Err(syscall::EEXIST),
        "no overlapping mappings",
    );
    let copy = ipc::cap_dup(n, ipc::rights::SEND).expect("dup notification");
    all_ok &= check(
        ipc::notify_wait(copy) == Err(syscall::EPERM),
        "dup reduced rights",
    );
    all_ok &= check(
        ipc::cap_close(copy).is_ok() && ipc::cap_close(copy) == Err(syscall::EBADF),
        "close",
    );

    // 5. Stop the server.
    let mut msg = Message::new(99);
    all_ok &= check(ipc::call(ENDPOINT, &mut msg).is_ok(), "stop server");

    if all_ok {
        println!("ipc-client: all IPC checks passed");
        0
    } else {
        1
    }
}
