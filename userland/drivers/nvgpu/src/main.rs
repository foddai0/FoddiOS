//! Driver for NVIDIA GPUs of the Turing generation and later (ADR-0049),
//! written for FoddiOS from NVIDIA's published documentation and register
//! headers.
//!
//! Milestone G1, step 1: the driver identifies the card from its boot
//! registers and logs what it found. It only reads; the screen stays on the
//! firmware framebuffer, which lives in another BAR and keeps working. The
//! GSP boot comes next.
//!
//! No emulator models these cards, so the driver is only checked on real
//! hardware; the chip decoding is tested on the host (`libc/nvgpu`).
//!
//! Capabilities: 0 = the first 64 KiB of BAR0 (device memory). Start
//! arguments: 0 = the size of that window, 1 = the PCI device id, 2 = the
//! PCI address (bus << 8 | device << 3 | function).

#![no_std]
#![no_main]

use core::ptr::read_volatile;
use foddi_nvgpu::{Chip, regs};
use libfoddi::ipc::{self, Handle};
use libfoddi::println;

libfoddi::entry!(main);

const REGS: Handle = 0;
const REGS_ADDR: u64 = 0x1000_0000;

/// Reads the 32-bit register at byte offset `offset` of BAR0.
fn read(offset: u32) -> u32 {
    // SAFETY: REGS_ADDR maps the first window of BAR0 as uncached device
    // memory (mapped in main before any read), and every offset used here is
    // a register below the window's size, aligned to 4 bytes.
    unsafe { read_volatile((REGS_ADDR + offset as u64) as *const u32) }
}

fn main() -> i32 {
    let [size, device, address, _] = libfoddi::start_args();
    let (bus, dev, func) = (address >> 8 & 0xff, address >> 3 & 0x1f, address & 7);
    if size < 0x1000 {
        println!("nvgpu: register window too small");
        return 1;
    }
    if let Err(e) = ipc::mem_map(REGS, REGS_ADDR) {
        println!("nvgpu: cannot map the registers: error {e}");
        return 1;
    }
    let boot0 = read(regs::PMC_BOOT_0);
    let boot42 = read(regs::PMC_BOOT_42);
    let Some(chip) = Chip::decode(boot0, boot42) else {
        println!("nvgpu: {bus:02x}:{dev:02x}.{func} 10de:{device:04x} does not answer");
        return 1;
    };
    let (major, minor) = chip.revision;
    println!(
        "nvgpu: {bus:02x}:{dev:02x}.{func} 10de:{device:04x}: {} ({}), revision {:X}{:X}",
        chip.name().unwrap_or("unknown chip"),
        chip.family.name(),
        major,
        minor
    );
    if !chip.family.has_gsp() {
        println!("nvgpu: cards before Turing are not supported; the screen stays as it is");
        return 0;
    }
    println!("nvgpu: identified; the GSP boot is not written yet, the screen stays as it is");
    0
}
