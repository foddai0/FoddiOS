//! Checks the NVIDIA driver's licence and firmware download in the
//! network boot test (ADR-0049). devmgr starts the driver without a card
//! then, against the test server of `tools/nethelper.py`, which serves the
//! stand-in files of `tools/nvgen/mktestfw.py` and corrupts the first
//! download of the GSP image.
//!
//! The order matters: nothing may be downloaded before the licence is
//! shown and accepted, a declined or wrong licence downloads nothing, and
//! a corrupted file is refused.
//!
//! Capabilities: 0 = the driver's endpoint (SEND, GRANT: the licence
//! buffer goes with a call).

#![no_std]
#![no_main]

use foddi_crypto::hash::{Hash, Sha256};
use libfoddi::gpu::{Gpu, LICENCE_MAX, State, Status};
use libfoddi::ipc;
use libfoddi::println;
use libfoddi::syscall::{self, EINVAL};

libfoddi::entry!(main);

const DRIVER: ipc::Handle = 0;
const LICENCE_BUF: u64 = 0x6000_0000;

fn fail(what: &str) -> i32 {
    println!("gpu-check: FAILED: {what}");
    1
}

/// Waits (up to two minutes) while the driver is busy.
fn settle(gpu: &Gpu) -> Option<Status> {
    for _ in 0..1200 {
        let s = gpu.status().ok()?;
        if !matches!(s.state, State::FetchingLicence | State::Downloading) {
            return Some(s);
        }
        syscall::sleep_ms(100);
    }
    None
}

fn main() -> i32 {
    let gpu = Gpu::new(DRIVER);
    let Ok(s) = gpu.status() else { return fail("no answer from the driver") };
    if s.state != State::NeedsLicence || s.done != 0 {
        return fail("the driver does not start by waiting for the licence");
    }
    println!("gpu-check: the driver waits for the licence, nothing downloaded");
    if gpu.accept(&[0; 32]) != Err(EINVAL) {
        return fail("accepted before the licence was shown");
    }
    println!("gpu-check: acceptance before the licence was shown refused");

    if gpu.fetch_licence().is_err() {
        return fail("cannot ask for the licence");
    }
    match settle(&gpu) {
        Some(s) if s.state == State::Licence => {}
        _ => return fail("the licence did not arrive"),
    }
    let Ok(mem) = ipc::mem_create(LICENCE_MAX as u64) else { return fail("no memory") };
    if ipc::mem_map(mem, LICENCE_BUF).is_err() {
        return fail("cannot map the buffer");
    }
    let len = match gpu.read_licence(mem) {
        Ok(n) if n <= LICENCE_MAX => n,
        Ok(_) => return fail("licence too long"),
        Err(e) => {
            println!("gpu-check: read error {e}");
            return fail("cannot read the licence");
        }
    };
    // SAFETY: the buffer is mapped at LICENCE_BUF with LICENCE_MAX bytes
    // and the driver wrote `len` <= LICENCE_MAX of them.
    let text = unsafe { core::slice::from_raw_parts(LICENCE_BUF as *const u8, len) };
    if !text.starts_with(b"Stand-in licence for the FoddiOS boot tests.") {
        return fail("not the test licence");
    }
    let mut digest = [0u8; 32];
    let mut h = Sha256::new();
    h.update(text);
    h.finish(&mut digest);
    println!("gpu-check: licence shown ({len} bytes)");

    match gpu.decline() {
        Ok(s) if s.state == State::Declined && s.done == 0 => {}
        _ => return fail("declining did not work"),
    }
    println!("gpu-check: licence declined, nothing downloaded");
    let mut wrong = digest;
    wrong[0] ^= 1;
    if gpu.accept(&wrong) != Err(EINVAL) {
        return fail("a different licence text was accepted");
    }
    println!("gpu-check: acceptance of a different text refused");

    // The test server corrupts the first download of the GSP image.
    if gpu.accept(&digest).is_err() {
        return fail("acceptance refused");
    }
    match settle(&gpu) {
        Some(s) if s.state == State::Failed => {}
        _ => return fail("a corrupted firmware file was not refused"),
    }
    println!("gpu-check: corrupted firmware file refused");
    if gpu.accept(&digest).is_err() {
        return fail("acceptance refused the second time");
    }
    match settle(&gpu) {
        Some(s) if s.state == State::Ready && s.done == s.total && s.total > 0 => {
            println!("gpu-check: firmware downloaded and verified ({} bytes)", s.total);
        }
        _ => return fail("the firmware did not arrive"),
    }
    println!("gpu-check: done");
    0
}
