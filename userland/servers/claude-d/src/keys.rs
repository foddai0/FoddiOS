//! The agents' keys on the disk: the encrypted store of ADR-0064.
//!
//! `FoddiOS/agent-keys.bin` holds every key sealed under the device key
//! (`FoddiOS/device-key`, 32 random bytes made at the first use); slot 0
//! is Claude's. A key found as plain text (`FoddiOS/claude-key` from
//! before the store, or `FoddiOS/agent-keys/N` put there by hand) is
//! taken into the store at start and its file removed. Keys are never
//! logged.

use core::fmt::Write;

use foddi_agents::keys::{DEVICE_KEY, KEY_MAX, STORE_MAX, Store};
use foddi_agents::route::PROVIDERS;
use libfoddi::fs::Mount;
use libfoddi::println;
use libfoddi::syscall::{self, EINVAL, ENODEV, ENOENT};

use crate::tools::Out;
use crate::{account, ensure_dir, wipe};

const STORE_PATH: &str = "FoddiOS/agent-keys.bin";
const DEVICE_PATH: &str = "FoddiOS/device-key";
/// The Claude key as text, as it was kept before the store.
const OLD_CLAUDE_PATH: &str = "FoddiOS/claude-key";
const PLAIN_DIR: &str = "FoddiOS/agent-keys";
/// Claude's slot.
pub const CLAUDE: u8 = 0;

static mut STORE: Store = Store::new();
static mut DEVICE: Option<[u8; DEVICE_KEY]> = None;

fn store() -> &'static mut Store {
    // SAFETY: one thread; each caller uses the reference for one call.
    unsafe { &mut *core::ptr::addr_of_mut!(STORE) }
}

/// The device key: read from the disk, or made and saved now. `None`
/// when it can be neither read nor saved (no disk): keys then live in
/// memory only.
fn device(disk: &mut Mount) -> Option<&'static [u8; DEVICE_KEY]> {
    // SAFETY: one thread; the key is written once, here.
    let slot = unsafe { &mut *core::ptr::addr_of_mut!(DEVICE) };
    if slot.is_none() {
        let mut key = [0u8; DEVICE_KEY + 1];
        let n = account::read_file(disk, DEVICE_PATH, &mut key);
        if n != DEVICE_KEY {
            if n != 0 {
                println!("claude-d: the device key is damaged: saved keys cannot be read");
                return None;
            }
            syscall::random(&mut key[..DEVICE_KEY]);
            match ensure_dir(disk).and_then(|()| disk.save(DEVICE_PATH, &key[..DEVICE_KEY])) {
                Ok(()) => {}
                // Without a disk the keys work until the next start.
                Err(ENODEV) => {}
                Err(e) => {
                    println!("claude-d: cannot save the device key: error {e}");
                    return None;
                }
            }
        }
        let mut k = [0u8; DEVICE_KEY];
        k.copy_from_slice(&key[..DEVICE_KEY]);
        wipe(&mut key);
        *slot = Some(k);
    }
    slot.as_ref()
}

fn save(disk: &mut Mount) -> Result<(), i64> {
    match ensure_dir(disk).and_then(|()| disk.save(STORE_PATH, store().as_bytes())) {
        Ok(()) => Ok(()),
        Err(ENODEV) => Err(ENODEV),
        Err(e) => {
            println!("claude-d: cannot save the key store: error {e}");
            Err(e)
        }
    }
}

/// Loads the store and takes in the keys found as plain text.
pub fn load(disk: &mut Mount) {
    let mut bytes = [0u8; STORE_MAX + 1];
    let n = account::read_file(disk, STORE_PATH, &mut bytes);
    if n > 0 {
        match Store::load(&bytes[..n]) {
            Some(s) => *store() = s,
            None => println!("claude-d: the key store is damaged: enter the keys again"),
        }
    }
    let mut taken = 0;
    for slot in 0..PROVIDERS as u8 {
        let mut path = [0u8; 40];
        let mut p = Out { buf: &mut path, len: 0 };
        if slot == CLAUDE {
            let _ = write!(p, "{OLD_CLAUDE_PATH}");
        } else {
            let _ = write!(p, "{PLAIN_DIR}/{slot}");
        }
        let plen = p.len;
        let path = core::str::from_utf8(&path[..plen]).unwrap_or("");
        let mut key = [0u8; KEY_MAX + 1];
        let mut n = account::read_file(disk, path, &mut key);
        while n > 0 && key[n - 1].is_ascii_whitespace() {
            n -= 1;
        }
        if n > 0 && n <= KEY_MAX && set_quiet(disk, slot, &key[..n]).is_ok() {
            // The store has it now: the text file goes. (Its blocks are
            // freed, not overwritten: see ADR-0064.)
            match disk.remove(path) {
                Ok(()) => taken += 1,
                Err(e) => println!("claude-d: cannot remove {path}: error {e}"),
            }
        }
        wipe(&mut key);
    }
    if taken > 0 {
        println!("claude-d: {taken} key(s) found as text moved into the encrypted store");
    }
}

fn set_quiet(disk: &mut Mount, slot: u8, key: &[u8]) -> Result<(), i64> {
    let Some(dev) = device(disk) else { return Err(ENODEV) };
    let mut nonce = [0u8; 12];
    syscall::random(&mut nonce);
    if !store().set(dev, slot, key, nonce) {
        return Err(EINVAL);
    }
    save(disk)
}

/// Keeps the key of an agent. `Err(ENODEV)` means it is kept in memory
/// only (no disk) and works until the next start.
pub fn set(disk: &mut Mount, slot: u8, key: &[u8]) -> Result<(), i64> {
    set_quiet(disk, slot, key)
}

/// Forgets the key of an agent.
pub fn remove(disk: &mut Mount, slot: u8) -> Result<(), i64> {
    if !store().remove(slot) {
        return Ok(());
    }
    match save(disk) {
        Ok(()) | Err(ENODEV) | Err(ENOENT) => Ok(()),
        Err(e) => Err(e),
    }
}

/// Whether an agent has a key in the store.
pub fn has(slot: u8) -> bool {
    store().has(slot)
}

/// Opens the key of an agent into `out`; its length, 0 when there is
/// none. The caller wipes `out` after use.
pub fn get(disk: &mut Mount, slot: u8, out: &mut [u8]) -> usize {
    if !store().has(slot) {
        return 0;
    }
    let Some(dev) = device(disk) else { return 0 };
    match store().get(dev, slot, out) {
        Some(n) => n,
        None => {
            println!("claude-d: the key of agent {slot} cannot be opened: enter it again");
            0
        }
    }
}
