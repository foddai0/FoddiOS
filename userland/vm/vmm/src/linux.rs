//! Linux direct boot: loads a bzImage and an initramfs into guest memory
//! and fills the "zero page" (`struct boot_params`), as a boot loader does
//! with the 64-bit entry of the Linux x86 boot protocol (Documentation/
//! arch/x86/boot.rst and zero-page.rst, protocol 2.12 or later).
//!
//! The guest starts in 64-bit mode at the protected-mode kernel's address
//! plus 0x200, with RSI pointing to the zero page, interrupts off, the
//! first GiB identity-mapped and a GDT whose selectors 0x10 and 0x18 are
//! flat code and data segments.

use crate::guest::Memory;
use libfoddi::fs::{FileInfo, Mount};

/// Where the boot pieces go in low guest memory (page tables are at
/// 0x1000-0x3fff, see `guest`).
pub const GDT: u64 = 0x5000;
pub const ZERO_PAGE: u64 = 0x7000;
const CMDLINE: u64 = 0x8000;
const CMDLINE_MAX: usize = 2048;
/// The kernel's default load address when it gives none.
const DEFAULT_LOAD: u64 = 0x100_0000;
pub const CODE_SELECTOR: u16 = 0x10;
pub const DATA_SELECTOR: u16 = 0x18;
pub const TSS_SELECTOR: u16 = 0x20;

/// The guest's screen as the boot loader reports it (a VESA linear frame
/// buffer, 32 bits per pixel, XRGB).
pub struct Screen {
    pub base: u64,
    pub width: u16,
    pub height: u16,
    pub size: u64,
}

pub struct Boot {
    pub entry: u64,
    pub kernel_end: u64,
}

/// Reads `len` bytes of `file` from `offset` into guest memory at `gpa`.
pub fn read_into(
    mount: &mut Mount,
    file: &FileInfo,
    offset: u64,
    mem: &mut Memory,
    gpa: u64,
    len: usize,
) -> Result<(), &'static str> {
    let dst = mem.slice_mut(gpa as usize, len).ok_or("file does not fit in guest memory")?;
    let mut done = 0;
    while done < len {
        let n =
            mount.read(file, offset + done as u64, &mut dst[done..]).map_err(|_| "read error")?;
        if n == 0 {
            return Err("short read");
        }
        done += n;
    }
    Ok(())
}

fn put(mem: &mut Memory, at: u64, bytes: &[u8]) {
    if let Some(s) = mem.slice_mut(at as usize, bytes.len()) {
        s.copy_from_slice(bytes);
    }
}

/// Loads the bzImage `kernel` and returns its entry point. The zero page
/// gets a copy of the kernel's setup header.
pub fn load_kernel(
    mount: &mut Mount,
    kernel: &FileInfo,
    mem: &mut Memory,
) -> Result<Boot, &'static str> {
    // The setup header lies in the first two sectors.
    let mut head = [0u8; 1024];
    let n = mount.read(kernel, 0, &mut head).map_err(|_| "cannot read the kernel")?;
    if n < 1024 || &head[0x202..0x206] != b"HdrS" {
        return Err("not a Linux kernel (bzImage)");
    }
    let r16 = |o: usize| u16::from_le_bytes([head[o], head[o + 1]]);
    let r32 = |o: usize| u32::from_le_bytes(head[o..o + 4].try_into().unwrap());
    let version = r16(0x206);
    let xloadflags = r16(0x236);
    if version < 0x020c || xloadflags & 1 == 0 {
        return Err("the kernel has no 64-bit entry (boot protocol 2.12+)");
    }
    let setup_sects = match head[0x1f1] {
        0 => 4,
        s => s as u64,
    };
    let setup_size = (setup_sects + 1) * 512;
    if kernel.size <= setup_size {
        return Err("kernel file too small");
    }
    let pref = u64::from_le_bytes(head[0x258..0x260].try_into().unwrap());
    let load = if pref >= 0x10_0000 && pref.is_multiple_of(4096) { pref } else { DEFAULT_LOAD };
    let init_size = r32(0x260) as u64;
    let body = kernel.size - setup_size;
    let kernel_end = load + body.max(init_size);
    if kernel_end as usize > mem.len() {
        return Err("not enough guest memory for the kernel");
    }
    read_into(mount, kernel, setup_size, mem, load, body as usize)?;

    // The zero page: the setup header goes to its place (0x1f1 to the end
    // given by the jump at 0x200), the rest starts zeroed.
    if let Some(z) = mem.slice_mut(ZERO_PAGE as usize, 4096) {
        z.fill(0);
    }
    let header_end = (0x202 + head[0x201] as usize).min(head.len());
    put(mem, ZERO_PAGE + 0x1f1, &head[0x1f1..header_end]);
    let zp = ZERO_PAGE;
    put(mem, zp + 0x210, &[0xff]); // type_of_loader: undefined
    let loadflags = head[0x211] | 1; // LOADED_HIGH
    put(mem, zp + 0x211, &[loadflags & !(1 << 5)]); // QUIET_FLAG off
    put(mem, zp + 0x214, &(load as u32).to_le_bytes()); // code32_start
    Ok(Boot { entry: load + 0x200, kernel_end })
}

/// Loads the initramfs `file` as high as it may go (below the kernel's
/// initrd_addr_max and the top of RAM) and records it in the zero page.
pub fn load_initrd(
    mount: &mut Mount,
    file: &FileInfo,
    mem: &mut Memory,
    boot: &Boot,
) -> Result<(), &'static str> {
    let max = mem.read32(ZERO_PAGE + 0x22c).ok_or("zero page")? as u64;
    let top = (mem.len() as u64).min(max.saturating_add(1));
    let size = file.size;
    let at = top.checked_sub(size).ok_or("initramfs too large")? & !0xfff;
    if at < boot.kernel_end {
        return Err("not enough guest memory for the initramfs");
    }
    read_into(mount, file, 0, mem, at, size as usize)?;
    put(mem, ZERO_PAGE + 0x218, &(at as u32).to_le_bytes());
    put(mem, ZERO_PAGE + 0x21c, &(size as u32).to_le_bytes());
    Ok(())
}

/// Writes the command line, the memory map and the screen into the zero
/// page, and the GDT the 64-bit entry wants.
pub fn finish(mem: &mut Memory, cmdline: &[u8], screen: &Screen) {
    let limit = mem.read32(ZERO_PAGE + 0x238).unwrap_or(255) as usize;
    let n = cmdline.len().min(limit).min(CMDLINE_MAX - 1);
    put(mem, CMDLINE, &cmdline[..n]);
    put(mem, CMDLINE + n as u64, &[0]);
    put(mem, ZERO_PAGE + 0x228, &(CMDLINE as u32).to_le_bytes());

    put(mem, ZERO_PAGE + 0x70, &crate::acpi::RSDP.to_le_bytes()); // acpi_rsdp_addr

    // E820 map: conventional memory below the EBDA, the BIOS area
    // (with the ACPI tables) reserved, then everything from 1 MiB.
    let ram = mem.len() as u64;
    let map: [(u64, u64, u32); 3] =
        [(0, 0x9_fc00, 1), (0x9_fc00, 0x10_0000 - 0x9_fc00, 2), (0x10_0000, ram - 0x10_0000, 1)];
    for (i, &(addr, size, kind)) in map.iter().enumerate() {
        let e = ZERO_PAGE + 0x2d0 + 20 * i as u64;
        put(mem, e, &addr.to_le_bytes());
        put(mem, e + 8, &size.to_le_bytes());
        put(mem, e + 16, &kind.to_le_bytes());
    }
    put(mem, ZERO_PAGE + 0x1e8, &[map.len() as u8]);
    put(mem, ZERO_PAGE + 0x1e0, &(((ram - 0x10_0000) / 1024) as u32).to_le_bytes()); // alt_mem_k

    // struct screen_info at offset 0: a VESA linear frame buffer.
    let s = ZERO_PAGE;
    let pitch = screen.width as u32 * 4;
    put(mem, s + 0x0f, &[0x23]); // orig_video_isVGA: VIDEO_TYPE_VLFB
    put(mem, s + 0x12, &screen.width.to_le_bytes());
    put(mem, s + 0x14, &screen.height.to_le_bytes());
    put(mem, s + 0x16, &32u16.to_le_bytes()); // lfb_depth
    put(mem, s + 0x18, &(screen.base as u32).to_le_bytes());
    put(mem, s + 0x1c, &((screen.size >> 16) as u32).to_le_bytes()); // in 64 KiB units
    put(mem, s + 0x24, &(pitch as u16).to_le_bytes());
    // Red 8 bits at 16, green at 8, blue at 0, reserved at 24.
    put(mem, s + 0x26, &[8, 16, 8, 8, 8, 0, 8, 24]);
    put(mem, s + 0x32, &1u16.to_le_bytes()); // pages

    // GDT: null, null, 0x10 64-bit code, 0x18 data, 0x20 the TSS.
    let gdt: [u64; 6] =
        [0, 0, 0x00af_9a00_0000_ffff, 0x00cf_9200_0000_ffff, 0x0000_8b00_0000_0067, 0];
    for (i, d) in gdt.iter().enumerate() {
        put(mem, GDT + 8 * i as u64, &d.to_le_bytes());
    }
}
