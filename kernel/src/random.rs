//! Kernel random number generator, for keys and nonces (TLS).
//!
//! Entropy comes from the CPU's random number instructions when it has
//! them (RDSEED, RDRAND), from timing jitter measured at boot with the
//! time-stamp counter, from the real-time clock and from the arrival times
//! of interrupts. Everything is hashed with SHA-256 into a 256-bit key.
//! Output is the ChaCha20 key stream of that key; after every request the
//! key is replaced with fresh key stream ("fast key erasure"), so a later
//! compromise of the kernel does not reveal earlier output.

use crate::sync::SpinLock;
use core::arch::asm;
use core::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use foddi_crypto::chacha::chacha20_block;
use foddi_crypto::hash::{Hash, Sha256};

/// Interrupt timings not yet mixed into the key.
static EVENTS: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];
static EVENT_COUNT: AtomicU64 = AtomicU64::new(0);

/// The current key.
static KEY: SpinLock<[u8; 32]> = SpinLock::new([0; 32]);
/// Bit 0: RDRAND available; bit 1: RDSEED available.
static FEATURES: AtomicU8 = AtomicU8::new(0);

/// Largest request served at once.
pub const MAX_REQUEST: usize = 256;

fn rdtsc() -> u64 {
    let lo: u32;
    let hi: u32;
    // SAFETY: RDTSC only reads the time-stamp counter; every x86_64 CPU
    // has it and it has no side effects.
    unsafe { asm!("rdtsc", out("eax") lo, out("edx") hi, options(nomem, nostack)) };
    (hi as u64) << 32 | lo as u64
}

/// CPUID leaf 1 ECX bit 30 (RDRAND) and leaf 7 EBX bit 18 (RDSEED).
fn cpu_features() -> (bool, bool) {
    let leaf1 = core::arch::x86_64::__cpuid(1);
    let max = core::arch::x86_64::__cpuid(0).eax;
    let rdseed = max >= 7 && core::arch::x86_64::__cpuid_count(7, 0).ebx & (1 << 18) != 0;
    (leaf1.ecx & (1 << 30) != 0, rdseed)
}

/// One value from RDSEED (`seed`) or RDRAND, retrying a few times.
fn hw_random(seed: bool) -> Option<u64> {
    for _ in 0..16 {
        let value: u64;
        let ok: u8;
        // SAFETY: only called after CPUID reported the instruction; it
        // writes a register and the carry flag and touches no memory.
        unsafe {
            if seed {
                asm!("rdseed {v}", "setc {ok}", v = out(reg) value, ok = out(reg_byte) ok, options(nomem, nostack));
            } else {
                asm!("rdrand {v}", "setc {ok}", v = out(reg) value, ok = out(reg_byte) ok, options(nomem, nostack));
            }
        }
        if ok == 1 {
            return Some(value);
        }
        core::hint::spin_loop();
    }
    None
}

/// Records the time an interrupt arrived. Called from interrupt handlers:
/// lock free and cheap.
pub fn add_interrupt(vector: u64) {
    let n = EVENT_COUNT.fetch_add(1, Ordering::Relaxed);
    let slot = &EVENTS[(n % 8) as usize];
    let t = rdtsc() ^ vector.rotate_left(56);
    slot.fetch_xor(t.rotate_left((n % 61) as u32), Ordering::Relaxed);
}

/// Gathers boot entropy. Returns a description of the sources for the
/// boot log.
pub fn init(clock: u64) -> &'static str {
    let mut h = Sha256::new();
    h.update(b"FoddiOS random seed");
    h.update(&clock.to_le_bytes());
    let (rdrand, rdseed) = cpu_features();
    FEATURES.store(rdrand as u8 | (rdseed as u8) << 1, Ordering::Relaxed);
    if rdseed || rdrand {
        for _ in 0..32 {
            if let Some(v) = hw_random(rdseed) {
                h.update(&v.to_le_bytes());
            }
        }
    }
    // Timing jitter: the time a small amount of memory work takes varies
    // with caches, pipelines and (under emulation) the host. Each sample
    // adds a little; many samples are hashed.
    let mut scratch = [0u64; 64];
    let mut last = rdtsc();
    for i in 0..4096u64 {
        let idx = (last as usize ^ i as usize) % scratch.len();
        scratch[idx] = scratch[idx].wrapping_mul(6364136223846793005).wrapping_add(last);
        let now = rdtsc();
        h.update(&(now.wrapping_sub(last)).to_le_bytes()[..2]);
        last = now;
    }
    h.update(&core::hint::black_box(scratch[0]).to_le_bytes());
    let mut key = KEY.lock();
    h.update(&*key);
    h.finish(&mut *key);
    match (rdseed, rdrand) {
        (true, _) => "RDSEED, timing jitter",
        (false, true) => "RDRAND, timing jitter",
        _ => "timing jitter (no RDRAND)",
    }
}

/// Fills `out` (at most `MAX_REQUEST` bytes) with random bytes.
pub fn fill(out: &mut [u8]) {
    let mut key = KEY.lock();
    // Mix in the interrupts seen since the last request.
    let mut h = Sha256::new();
    h.update(&*key);
    for e in &EVENTS {
        h.update(&e.swap(0, Ordering::Relaxed).to_le_bytes());
    }
    h.update(&rdtsc().to_le_bytes());
    let features = FEATURES.load(Ordering::Relaxed);
    if features != 0 {
        if let Some(v) = hw_random(features & 2 != 0) {
            h.update(&v.to_le_bytes());
        }
    }
    h.finish(&mut *key);

    let nonce = [0u8; 12];
    let mut block = [0u8; 64];
    // Block 0 gives the next key; blocks 1.. give the output.
    chacha20_block(&key, 0, &nonce, &mut block);
    let mut next = [0u8; 32];
    next.copy_from_slice(&block[..32]);
    for (i, chunk) in out.chunks_mut(64).enumerate() {
        chacha20_block(&key, 1 + i as u32, &nonce, &mut block);
        chunk.copy_from_slice(&block[..chunk.len()]);
    }
    *key = next;
    foddi_crypto::wipe(&mut block);
    foddi_crypto::wipe(&mut next);
}

