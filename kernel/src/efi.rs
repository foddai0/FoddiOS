//! The UEFI firmware's boot entries, written from the UEFI specification
//! 2.10 (chapters 3 "Boot Manager", 7.2 "Memory Allocation Services" and
//! 8.2 "Variable Services"), for installing next to another system
//! (ADR-0098).
//!
//! Only the boot manager's variables can be reached (`Boot####`,
//! `BootOrder`, `BootCurrent`), and writing follows rules that no caller
//! can get around:
//!
//! - a `Boot####` entry is written or deleted only if it does not exist
//!   yet or is FoddiOS's own (its description is "FoddiOS");
//! - a new `BootOrder` must keep every entry of the old one, except
//!   FoddiOS's own.
//!
//! The firmware runs with interrupts off, in an address space of its own:
//! the shared kernel half plus the regions the firmware marked for runtime
//! use, at their physical addresses. If its code raises an exception, the
//! call ends with an error ([`recover`]) and the firmware is not called
//! again until the next start.

use crate::arch::fpu::FpuState;
use crate::arch::interrupts::InterruptFrame;
use crate::boot;
use crate::mm::paging::{self, Flags};
use crate::mm::{PAGE_SIZE, align_down, align_up, frame, phys_to_virt};
use crate::sync::SpinLock;
use crate::syscall::{EINVAL, EIO, ENODEV, ENOENT, ENOSPC, ENOSYS, EPERM};
use alloc::vec::Vec;
use core::arch::global_asm;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Variable ids: 0..=0xffff is `Boot####`, then these.
pub const BOOT_ORDER: u64 = 0x1_0000;
pub const BOOT_CURRENT: u64 = 0x1_0001;
/// Longest value read or written.
pub const MAX_VALUE: usize = PAGE_SIZE as usize;

/// The description that marks a boot entry as ours.
const OUR_NAME: &str = "FoddiOS";

const SYSTEM_TABLE_SIGNATURE: u64 = 0x5453_5953_2049_4249; // "IBI SYST"
const RUNTIME_SIGNATURE: u64 = 0x5652_4553_544e_5552; // "RUNTSERV"
/// Offsets in the EFI system table and in the runtime services table.
const SYSTEM_RUNTIME: u64 = 88;
const RUNTIME_GET_VARIABLE: u64 = 72;
const RUNTIME_SET_VARIABLE: u64 = 88;
/// `EFI_GLOBAL_VARIABLE`, 8BE4DF61-93CA-11D2-AA0D-00E098032B8C.
const GLOBAL_VARIABLE: [u8; 16] = [
    0x61, 0xdf, 0xe4, 0x8b, 0xca, 0x93, 0xd2, 0x11, 0xaa, 0x0d, 0x00, 0xe0, 0x98, 0x03, 0x2b, 0x8c,
];
/// Non-volatile, boot service and runtime access.
const ATTRIBUTES: u64 = 7;

/// Memory descriptor fields: `EFI_MEMORY_RUNTIME`, `EFI_MEMORY_WB`.
const MEMORY_RUNTIME: u64 = 1 << 63;
const MEMORY_WRITE_BACK: u64 = 1 << 3;
const TYPE_RUNTIME_CODE: u32 = 5;
/// The most memory mapped for the firmware (some machines mark their
/// whole PCI configuration window as runtime memory).
const MAX_MAPPED: u64 = 1 << 30;

#[derive(Clone, Copy)]
struct Region {
    kind: u32,
    start: u64,
    pages: u64,
    attributes: u64,
}

enum State {
    Bios,
    /// UEFI, but its runtime services cannot be used.
    Unusable,
    /// Not called yet: the runtime services table and the regions to map.
    Known(u64, Vec<Region>),
    Ready(Services),
}

#[derive(Clone, Copy)]
struct Services {
    root: u64,
    table: u64,
    /// Two pages, at the same address for us and the firmware: the small
    /// arguments and the value.
    args: u64,
    value: u64,
}

static STATE: SpinLock<State> = SpinLock::new(State::Bios);

pub enum Firmware {
    Bios,
    Uefi { regions: usize },
    NoServices,
}

/// Looks at what the bootloader says about the firmware. Nothing is
/// called or mapped until a program asks for a variable.
pub fn init() -> Firmware {
    let Some(table) = boot::EFI_SYSTEM_TABLE.response() else { return Firmware::Bios };
    let mut state = STATE.lock();
    *state = State::Unusable;
    let Some(map) = boot::EFI_MEMORY_MAP.response() else { return Firmware::NoServices };
    let read = |at: u64| -> Option<u64> {
        paging::translate(at)?;
        // SAFETY: the address is mapped; the system table is plain data.
        Some(unsafe { core::ptr::read_unaligned(at as *const u64) })
    };
    if read(table.address) != Some(SYSTEM_TABLE_SIGNATURE) || map.descriptor_size < 40 {
        return Firmware::NoServices;
    }
    let Some(runtime) = read(table.address + SYSTEM_RUNTIME).filter(|&r| r != 0) else {
        return Firmware::NoServices;
    };
    // SAFETY: the bootloader provides `size` bytes of descriptors.
    let bytes = unsafe { core::slice::from_raw_parts(map.address, map.size as usize) };
    let word = |d: &[u8], at: usize| u64::from_le_bytes(d[at..at + 8].try_into().unwrap());
    let regions: Vec<Region> = bytes
        .chunks_exact(map.descriptor_size as usize)
        .map(|d| Region {
            kind: word(d, 0) as u32,
            start: word(d, 8),
            pages: word(d, 24),
            attributes: word(d, 32),
        })
        .filter(|r| r.attributes & MEMORY_RUNTIME != 0)
        .collect();
    let inside = |r: &Region| {
        r.pages
            .checked_mul(PAGE_SIZE)
            .and_then(|n| r.start.checked_add(n))
            .is_some_and(|end| (r.start..end).contains(&runtime))
    };
    if !regions.iter().any(inside) {
        return Firmware::NoServices;
    }
    let count = regions.len();
    *state = State::Known(runtime, regions);
    Firmware::Uefi { regions: count }
}

/// Builds the firmware's address space.
fn prepare(table: u64, regions: &[Region]) -> Option<Services> {
    let total = regions.iter().try_fold(0u64, |n, r| n.checked_add(r.pages))?;
    if total > MAX_MAPPED / PAGE_SIZE {
        return None;
    }
    let root = paging::new_root()?;
    for r in regions {
        let start = align_down(r.start, PAGE_SIZE);
        let end = align_up(r.start + r.pages * PAGE_SIZE, PAGE_SIZE);
        // Physical addresses must fit in the lower half.
        if end > 1 << 47 {
            return None;
        }
        let flags = if r.attributes & MEMORY_WRITE_BACK == 0 {
            Flags::MMIO
        } else if r.kind == TYPE_RUNTIME_CODE {
            Flags::PRESENT.union(Flags::WRITABLE)
        } else {
            Flags::KERNEL_DATA
        };
        let mut page = start;
        while page < end {
            match paging::map_in(root, page, page, flags) {
                Ok(()) | Err(paging::MapError::AlreadyMapped) => {}
                Err(_) => return None,
            }
            page += PAGE_SIZE;
        }
    }
    let (args, value) = (frame::alloc_zeroed()?, frame::alloc_zeroed()?);
    for page in [args, value] {
        paging::map_in(root, page, page, Flags::KERNEL_DATA).ok()?;
    }
    Some(Services { root, table, args, value })
}

global_asm!(
    // efi_enter(function: rdi, arguments: rsi) -> rax: calls the function
    // with five arguments in the Microsoft x64 convention, which UEFI uses.
    ".global efi_enter",
    "efi_enter:",
    "push rbp",
    "push rbx",
    "push r12",
    "push r13",
    "push r14",
    "push r15",
    "mov [rip + {stack}], rsp",
    "mov rbp, rsp",
    "and rsp, -16",
    "sub rsp, 48",
    "mov rax, rdi",
    "mov r10, rsi",
    "mov rcx, [r10]",
    "mov rdx, [r10 + 8]",
    "mov r8, [r10 + 16]",
    "mov r9, [r10 + 24]",
    "mov r11, [r10 + 32]",
    "mov [rsp + 32], r11",
    "cld",
    "call rax",
    "mov rsp, rbp",
    "2:",
    "cld",
    "pop r15",
    "pop r14",
    "pop r13",
    "pop r12",
    "pop rbx",
    "pop rbp",
    "ret",
    // An exception in the function continues here, with RSP as saved.
    ".global efi_fault",
    "efi_fault:",
    "mov rax, -1",
    "jmp 2b",
    stack = sym STACK,
);

unsafe extern "C" {
    fn efi_enter(function: u64, arguments: *const [u64; 5]) -> u64;
    fn efi_fault();
}

static STACK: AtomicU64 = AtomicU64::new(0);
/// A firmware call is running.
static ACTIVE: AtomicBool = AtomicBool::new(false);
/// What `efi_enter` returns after an exception; no EFI status has all bits
/// set.
const FAULTED: u64 = u64::MAX;

/// Called for exceptions in kernel mode: ends a running firmware call.
/// Returns false if there is none, or if the exception is not the code's
/// own fault (NMI, double fault, machine check).
pub fn recover(frame: &mut InterruptFrame) -> bool {
    if frame.cs & 3 != 0
        || matches!(frame.vector, 2 | 8 | 18)
        || !ACTIVE.swap(false, Ordering::Relaxed)
    {
        return false;
    }
    crate::serial_println!(
        "efi: exception {} in the firmware at {:#x}, call ended",
        frame.vector,
        frame.rip
    );
    frame.rip = efi_fault as *const () as u64;
    frame.rsp = STACK.load(Ordering::Relaxed);
    // Interrupts, single stepping and the direction flag off.
    frame.rflags &= !0x700;
    true
}

/// Runs `function` in the address space `root`. Returns `None` if it
/// raised an exception.
///
/// # Safety
/// `function` must be code that follows the Microsoft x64 calling
/// convention and may be called with `arguments`; `root` must map the
/// kernel half as every address space does.
unsafe fn call(root: u64, function: u64, arguments: &[u64; 5]) -> Option<u64> {
    let mut user = FpuState::new();
    let clean = FpuState::new();
    crate::arch::context::without_interrupts(|| {
        user.save();
        clean.restore();
        let before = paging::active_root();
        ACTIVE.store(true, Ordering::Relaxed);
        // SAFETY: the kernel half (this code, the stack, `arguments`) is
        // the same in both address spaces, and interrupts are off, so no
        // other thread runs in the firmware's one; the rest is guaranteed
        // by the caller.
        let status = unsafe {
            paging::switch_root(root);
            let status = efi_enter(function, arguments);
            // Firmware must not turn interrupts on; do not depend on it.
            core::arch::asm!("cli", options(nomem, nostack));
            paging::switch_root(before);
            status
        };
        ACTIVE.store(false, Ordering::Relaxed);
        user.restore();
        (status != FAULTED).then_some(status)
    })
}

/// Checks [`recover`]: a function that is only an invalid instruction.
pub fn fault_test() -> bool {
    extern "C" fn invalid() {
        // SAFETY: raises an invalid-opcode exception, which is the point.
        unsafe { core::arch::asm!("ud2") };
    }
    // SAFETY: the function takes no arguments; its exception is caught.
    unsafe { call(paging::active_root(), invalid as *const () as u64, &[0; 5]) }.is_none()
}

/// Reads one word of the runtime services table, in the firmware's
/// address space (the bootloader's direct map may not cover it).
fn table_word(s: &Services, offset: u64) -> u64 {
    crate::arch::context::without_interrupts(|| {
        let before = paging::active_root();
        // SAFETY: `init` checked that the table lies in a runtime region,
        // which `prepare` mapped; interrupts are off while the firmware's
        // address space is loaded.
        unsafe {
            paging::switch_root(s.root);
            let word = core::ptr::read_unaligned((s.table + offset) as *const u64);
            paging::switch_root(before);
            word
        }
    })
}

fn services(state: &mut State) -> Result<Services, i64> {
    match state {
        State::Bios => return Err(ENODEV),
        State::Unusable => return Err(ENOSYS),
        State::Ready(s) => return Ok(*s),
        State::Known(table, regions) => {
            let ready = prepare(*table, regions)
                .filter(|s| table_word(s, 0) == RUNTIME_SIGNATURE)
                .filter(|s| table_word(s, RUNTIME_GET_VARIABLE) != 0)
                .filter(|s| table_word(s, RUNTIME_SET_VARIABLE) != 0);
            *state = ready.map_or(State::Unusable, State::Ready);
        }
    }
    match state {
        State::Ready(s) => Ok(*s),
        _ => Err(ENOSYS),
    }
}

/// The variable's name in UTF-16, with the final zero.
fn name_of(id: u64) -> Result<Vec<u16>, i64> {
    let text = match id {
        0..=0xffff => alloc::format!("Boot{id:04X}"),
        BOOT_ORDER => "BootOrder".into(),
        BOOT_CURRENT => "BootCurrent".into(),
        _ => return Err(EINVAL),
    };
    Ok(text.encode_utf16().chain([0]).collect())
}

/// Where the arguments sit in the `args` page.
const ARG_GUID: u64 = 64;
const ARG_ATTRIBUTES: u64 = 80;
const ARG_SIZE: u64 = 88;

/// Writes `bytes` at offset `at` of a page from `prepare`.
fn put(page: u64, at: u64, bytes: &[u8]) {
    assert!(at as usize + bytes.len() <= PAGE_SIZE as usize);
    // SAFETY: the page is ours, a whole frame in the direct map, and the
    // state lock is held.
    unsafe {
        core::ptr::copy_nonoverlapping(
            bytes.as_ptr(),
            (phys_to_virt(page) + at) as *mut u8,
            bytes.len(),
        )
    };
}

fn put_name(s: &Services, id: u64) -> Result<(), i64> {
    for (i, unit) in name_of(id)?.iter().enumerate() {
        put(s.args, i as u64 * 2, &unit.to_le_bytes());
    }
    put(s.args, ARG_GUID, &GLOBAL_VARIABLE);
    Ok(())
}

/// Calls a runtime service and turns its status into an error code.
fn run(state: &mut State, s: &Services, service: u64, arguments: [u64; 5]) -> Result<(), i64> {
    let function = table_word(s, service);
    // SAFETY: the function comes from the firmware's runtime services
    // table and gets the arguments the specification gives it, all in
    // pages mapped for it.
    let status = unsafe { call(s.root, function, &arguments) };
    let Some(status) = status else {
        *state = State::Unusable;
        return Err(EIO);
    };
    const ERROR: u64 = 1 << 63;
    match status {
        0 => Ok(()),
        s if s & ERROR == 0 => Ok(()), // a warning
        s => Err(match s & !ERROR {
            2 => EINVAL,
            3 => ENOSYS,
            5 | 9 => ENOSPC,
            8 | 26 => EPERM,
            14 => ENOENT,
            _ => EIO,
        }),
    }
}

fn read(state: &mut State, id: u64) -> Result<Vec<u8>, i64> {
    let s = services(state)?;
    put_name(&s, id)?;
    put(s.args, ARG_SIZE, &(MAX_VALUE as u64).to_le_bytes());
    let (name, guid) = (s.args, s.args + ARG_GUID);
    let arguments = [name, guid, s.args + ARG_ATTRIBUTES, s.args + ARG_SIZE, s.value];
    run(state, &s, RUNTIME_GET_VARIABLE, arguments)?;
    // SAFETY: both pages are ours and mapped in the direct map; the
    // firmware is done with them.
    let value = unsafe {
        let size = core::ptr::read((phys_to_virt(s.args) + ARG_SIZE) as *const u64) as usize;
        core::slice::from_raw_parts(phys_to_virt(s.value) as *const u8, size.min(MAX_VALUE))
    };
    Ok(value.to_vec())
}

fn write(state: &mut State, id: u64, value: &[u8]) -> Result<(), i64> {
    let s = services(state)?;
    put_name(&s, id)?;
    put(s.value, 0, value);
    let arguments = [s.args, s.args + ARG_GUID, ATTRIBUTES, value.len() as u64, s.value];
    run(state, &s, RUNTIME_SET_VARIABLE, arguments)
}

/// Whether a `Boot####` value (attributes, path length, description...)
/// is FoddiOS's own.
fn is_ours(value: &[u8]) -> bool {
    let name = OUR_NAME.encode_utf16().chain([0]).flat_map(u16::to_le_bytes);
    let len = (OUR_NAME.len() + 1) * 2;
    value.get(6..6 + len).is_some_and(|d| d.iter().copied().eq(name))
}

fn units(value: &[u8]) -> Vec<u16> {
    value.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect()
}

/// Reads a boot variable. `ENODEV` on a BIOS machine, `ENOSYS` when the
/// firmware's services cannot be used, `ENOENT` when it does not exist.
pub fn get(id: u64) -> Result<Vec<u8>, i64> {
    read(&mut STATE.lock(), id)
}

/// Writes a boot variable (an empty `Boot####` value deletes it), within
/// the rules at the top of this file.
pub fn set(id: u64, value: &[u8]) -> Result<(), i64> {
    let state = &mut *STATE.lock();
    if value.len() > MAX_VALUE {
        return Err(EINVAL);
    }
    let old = match read(state, id) {
        Ok(v) => Some(v),
        Err(ENOENT) => None,
        Err(e) => return Err(e),
    };
    match id {
        0..=0xffff => {
            if old.is_some_and(|v| !is_ours(&v)) || !(value.is_empty() || is_ours(value)) {
                return Err(EPERM);
            }
        }
        BOOT_ORDER => {
            let new = units(value);
            let repeated = new.iter().enumerate().any(|(i, n)| new[..i].contains(n));
            if value.is_empty() || !value.len().is_multiple_of(2) || repeated {
                return Err(EINVAL);
            }
            for n in units(&old.unwrap_or_default()) {
                if new.contains(&n) {
                    continue;
                }
                match read(state, n as u64) {
                    Ok(v) if is_ours(&v) => {}
                    // An entry of the order that no longer exists.
                    Err(ENOENT) => {}
                    Ok(_) => return Err(EPERM),
                    Err(e) => return Err(e),
                }
            }
        }
        _ => return Err(EPERM),
    }
    write(state, id, value)
}
