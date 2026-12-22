//! System information in KERNEL32.dll: processors and their caches,
//! memory, the computer's names and the Windows directories, from
//! Microsoft's public documentation (day 9 of the Windows plan, ADR-0040).
//!
//! The numbers come from the kernel (`system::info`: memory, processors
//! online) and from the processor itself (CPUID cache leaves). FoddiOS
//! has one processor group and one NUMA node, and reports each processor
//! as a core of its own: the kernel does not tell hyper-threads apart.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::envapi::{Unit, answer};
use super::kernel32::fail;
use super::{error, exports};
use crate::env;
use alloc::string::String;
use alloc::vec::Vec;
use libfoddi::system;

type BOOL = i32;
const TRUE: BOOL = 1;
const FALSE: BOOL = 0;

exports! {
    GetActiveProcessorCount, GetActiveProcessorGroupCount, GetComputerNameExA,
    GetComputerNameExW, GetCurrentProcessorNumber, GetLogicalProcessorInformation,
    GetLogicalProcessorInformationEx, GetMaximumProcessorCount, GetMaximumProcessorGroupCount,
    GetNumaHighestNodeNumber, GetPhysicallyInstalledSystemMemory, GetSystemDirectoryA,
    GetSystemDirectoryW, GetSystemWindowsDirectoryA, GetSystemWindowsDirectoryW,
    GetSystemWow64DirectoryA, GetSystemWow64DirectoryW, GetWindowsDirectoryA,
    GetWindowsDirectoryW, GlobalMemoryStatus, GlobalMemoryStatusEx,
}

pub const WINDOWS_DIR: &str = "C:\\Windows";
pub const SYSTEM_DIR: &str = "C:\\Windows\\System32";

/// The processors programs may use (at least one, at most 64: one group).
pub fn processors() -> u32 {
    (system::info().cpus_online as u32).clamp(1, 64)
}

fn all_mask() -> u64 {
    let n = processors();
    if n == 64 { u64::MAX } else { (1u64 << n) - 1 }
}

// ---- Processors ----------------------------------------------------------------

const ALL_PROCESSOR_GROUPS: u16 = 0xffff;

extern "win64" fn GetActiveProcessorCount(group: u16) -> u32 {
    if group == 0 || group == ALL_PROCESSOR_GROUPS { processors() } else { 0 }
}

extern "win64" fn GetMaximumProcessorCount(group: u16) -> u32 {
    GetActiveProcessorCount(group)
}

extern "win64" fn GetActiveProcessorGroupCount() -> u16 {
    1
}

extern "win64" fn GetMaximumProcessorGroupCount() -> u16 {
    1
}

/// Threads are not told which processor runs them; 0 is always a valid
/// answer.
extern "win64" fn GetCurrentProcessorNumber() -> u32 {
    0
}

extern "win64" fn GetNumaHighestNodeNumber(out: *mut u32) -> BOOL {
    if out.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    // SAFETY: the program passed a pointer to a ULONG.
    unsafe { out.write_unaligned(0) };
    TRUE
}

/// One cache: level, ways, line size, size in bytes, type (0 unified, 1
/// instruction, 2 data), and how many processors share it.
#[derive(Clone, Copy)]
struct Cache {
    level: u8,
    ways: u8,
    line: u16,
    size: u32,
    kind: u32,
    shared_by: u32,
}

/// The caches CPUID describes (leaf 4 on Intel, 0x8000001D on AMD; both
/// use the same layout), or typical ones when it does not.
fn caches() -> Vec<Cache> {
    use core::arch::x86_64::{__cpuid, __cpuid_count};
    // CPUID exists on every x86-64 processor and only reads.
    let ext_max = __cpuid(0x8000_0000).eax;
    let amd_topology = ext_max >= 0x8000_0001 && __cpuid(0x8000_0001).ecx & (1 << 22) != 0;
    let max = __cpuid(0).eax;
    let leaf = if system::info().vendor() == "GenuineIntel" && max >= 4 {
        Some(4)
    } else if amd_topology && ext_max >= 0x8000_001d {
        Some(0x8000_001d)
    } else {
        None
    };
    let mut out = Vec::new();
    if let Some(leaf) = leaf {
        for i in 0..8 {
            let r = __cpuid_count(leaf, i);
            let kind = r.eax & 0x1f;
            if kind == 0 {
                break;
            }
            let ways = (r.ebx >> 22) + 1;
            let partitions = ((r.ebx >> 12) & 0x3ff) + 1;
            let line = (r.ebx & 0xfff) + 1;
            let sets = r.ecx + 1;
            out.push(Cache {
                level: ((r.eax >> 5) & 7) as u8,
                ways: ways.min(255) as u8,
                line: line as u16,
                size: ways * partitions * line * sets,
                // CPUID: 1 data, 2 instruction, 3 unified.
                kind: match kind {
                    1 => 2,
                    2 => 1,
                    _ => 0,
                },
                shared_by: ((r.eax >> 14) & 0xfff) + 1,
            });
        }
    }
    if out.is_empty() {
        let c = |level, ways, size, kind, shared_by| Cache {
            level,
            ways,
            line: 64,
            size,
            kind,
            shared_by,
        };
        out = alloc::vec![
            c(1, 8, 32 << 10, 2, 1),
            c(1, 8, 32 << 10, 1, 1),
            c(2, 8, 512 << 10, 0, 1),
            c(3, 16, 8 << 20, 0, 64),
        ];
    }
    out
}

/// The processors a cache shared by `shared_by` processors covers, for a
/// cache next to processor `cpu`.
fn cache_mask(cpu: u32, shared_by: u32) -> u64 {
    let all = all_mask();
    if shared_by >= processors() {
        return all;
    }
    let size = shared_by.max(1);
    let first = cpu / size * size;
    let bits = if size >= 64 { u64::MAX } else { (1u64 << size) - 1 };
    (bits << first) & all
}

/// What `GetLogicalProcessorInformation(Ex)` lists: (relationship, mask,
/// cache) for each core, cache, the package and the NUMA node.
fn relations() -> Vec<(u32, u64, Option<Cache>)> {
    const CORE: u32 = 0;
    const NUMA: u32 = 1;
    const CACHE: u32 = 2;
    const PACKAGE: u32 = 3;
    let n = processors();
    let caches = caches();
    let mut out = Vec::new();
    for cpu in 0..n {
        out.push((CORE, 1u64 << cpu, None));
        for c in caches.iter().filter(|c| c.shared_by < n) {
            let mask = cache_mask(cpu, c.shared_by);
            // A shared cache is listed once, by its first processor.
            if mask.trailing_zeros() == cpu {
                out.push((CACHE, mask, Some(*c)));
            }
        }
    }
    for c in caches.iter().filter(|c| c.shared_by >= n) {
        out.push((CACHE, all_mask(), Some(*c)));
    }
    out.push((PACKAGE, all_mask(), None));
    out.push((NUMA, all_mask(), None));
    out
}

/// Copies `entries` to the program's buffer of `*len` bytes, or reports
/// the size needed.
fn give(entries: &[u8], buf: *mut u8, len: *mut u32) -> BOOL {
    if len.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    // SAFETY: the program passed a pointer to a DWORD.
    let have = unsafe { len.read_unaligned() } as usize;
    // SAFETY: as above.
    unsafe { len.write_unaligned(entries.len() as u32) };
    if buf.is_null() || have < entries.len() {
        return fail(error::INSUFFICIENT_BUFFER, FALSE);
    }
    // SAFETY: the program passed a buffer of `have` bytes.
    unsafe { core::ptr::copy_nonoverlapping(entries.as_ptr(), buf, entries.len()) };
    TRUE
}

fn cache_bytes(c: &Cache) -> [u8; 12] {
    let mut b = [0u8; 12];
    b[0] = c.level;
    b[1] = c.ways;
    b[2..4].copy_from_slice(&c.line.to_le_bytes());
    b[4..8].copy_from_slice(&c.size.to_le_bytes());
    b[8..12].copy_from_slice(&c.kind.to_le_bytes());
    b
}

/// SYSTEM_LOGICAL_PROCESSOR_INFORMATION entries of 32 bytes: the mask,
/// the relationship and a 16-byte union (core flags, node number or a
/// CACHE_DESCRIPTOR).
pub(super) extern "win64" fn GetLogicalProcessorInformation(buf: *mut u8, len: *mut u32) -> BOOL {
    let mut out = Vec::new();
    for (rel, mask, cache) in relations() {
        let mut e = [0u8; 32];
        e[0..8].copy_from_slice(&mask.to_le_bytes());
        e[8..12].copy_from_slice(&rel.to_le_bytes());
        if let Some(c) = cache {
            e[16..28].copy_from_slice(&cache_bytes(&c));
        }
        out.extend_from_slice(&e);
    }
    give(&out, buf, len)
}

/// A GROUP_AFFINITY for group 0.
fn affinity(mask: u64) -> [u8; 16] {
    let mut b = [0u8; 16];
    b[..8].copy_from_slice(&mask.to_le_bytes());
    b
}

/// SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX: relationship and size, then
/// PROCESSOR_RELATIONSHIP (cores, packages), NUMA_NODE_RELATIONSHIP,
/// CACHE_RELATIONSHIP or GROUP_RELATIONSHIP.
extern "win64" fn GetLogicalProcessorInformationEx(want: u32, buf: *mut u8, len: *mut u32) -> BOOL {
    const RELATION_GROUP: u32 = 4;
    const RELATION_ALL: u32 = 0xffff;
    let mut list = relations();
    list.push((RELATION_GROUP, all_mask(), None));
    let mut out = Vec::new();
    for (rel, mask, cache) in list {
        if want != RELATION_ALL && want != rel {
            continue;
        }
        let mut body = Vec::new();
        match rel {
            // Flags, efficiency class, 20 reserved, group count, affinity.
            0 | 3 => {
                body.extend_from_slice(&[0u8; 22]);
                body.extend_from_slice(&1u16.to_le_bytes());
                body.extend_from_slice(&affinity(mask));
            }
            // Node number, 18 reserved, group count, affinity.
            1 => {
                body.extend_from_slice(&[0u8; 22]);
                body.extend_from_slice(&1u16.to_le_bytes());
                body.extend_from_slice(&affinity(mask));
            }
            2 => {
                body.extend_from_slice(&cache_bytes(&cache.unwrap()));
                body.extend_from_slice(&[0u8; 18]);
                body.extend_from_slice(&1u16.to_le_bytes());
                body.extend_from_slice(&affinity(mask));
            }
            // Maximum and active group counts, 20 reserved, then one
            // PROCESSOR_GROUP_INFO: maximum and active processors, 38
            // reserved, the active mask.
            _ => {
                let n = processors() as u8;
                body.extend_from_slice(&1u16.to_le_bytes());
                body.extend_from_slice(&1u16.to_le_bytes());
                body.extend_from_slice(&[0u8; 20]);
                body.extend_from_slice(&[n, n]);
                body.extend_from_slice(&[0u8; 38]);
                body.extend_from_slice(&mask.to_le_bytes());
            }
        }
        out.extend_from_slice(&rel.to_le_bytes());
        out.extend_from_slice(&(8 + body.len() as u32).to_le_bytes());
        out.extend_from_slice(&body);
    }
    give(&out, buf, len)
}

// ---- Memory ------------------------------------------------------------------

/// The user address space programs get (as `GetSystemInfo` reports it).
const USER_SPACE: u64 = 0x7fff_fffe_ffff - 0x1_0000 + 1;

/// MEMORYSTATUSEX: there is no page file, so the commit limit is the
/// physical memory.
fn memory_status() -> [u64; 7] {
    let info = system::info();
    let total = info.total_ram;
    let free = info.free_ram.min(total);
    [
        total,
        free,
        total,
        free,
        USER_SPACE,
        USER_SPACE - crate::process::get().virt.reserved().min(USER_SPACE),
        0,
    ]
}

extern "win64" fn GlobalMemoryStatusEx(out: *mut u8) -> BOOL {
    if out.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    // SAFETY: the program passed a MEMORYSTATUSEX whose first field is its
    // size (64 bytes).
    if unsafe { (out as *const u32).read_unaligned() } != 64 {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    let m = memory_status();
    let load = (m[1] * 100).checked_div(m[0]).map_or(0, |free| (100 - free) as u32);
    // SAFETY: as above.
    unsafe {
        (out.add(4) as *mut u32).write_unaligned(load);
        for (i, v) in m.iter().enumerate() {
            (out.add(8 + i * 8) as *mut u64).write_unaligned(*v);
        }
    }
    TRUE
}

/// MEMORYSTATUS: the same numbers as SIZE_T values, after the length and
/// the load (two DWORDs).
extern "win64" fn GlobalMemoryStatus(out: *mut u8) {
    if out.is_null() {
        return;
    }
    let m = memory_status();
    let load = (m[1] * 100).checked_div(m[0]).map_or(0, |free| (100 - free) as u32);
    // SAFETY: the program passed a MEMORYSTATUS (56 bytes).
    unsafe {
        (out as *mut u32).write_unaligned(56);
        (out.add(4) as *mut u32).write_unaligned(load);
        for (i, v) in m.iter().take(6).enumerate() {
            (out.add(8 + i * 8) as *mut u64).write_unaligned(*v);
        }
    }
}

/// In kilobytes.
extern "win64" fn GetPhysicallyInstalledSystemMemory(out: *mut u64) -> BOOL {
    if out.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    // SAFETY: the program passed a pointer to a ULONGLONG.
    unsafe { out.write_unaligned(system::info().total_ram / 1024) };
    TRUE
}

// ---- Names and directories ---------------------------------------------------

/// The computer's name in each COMPUTER_NAME_FORMAT: NetBIOS names in
/// capitals, the DNS host name in lower case, no DNS domain.
fn computer_name(format: u32) -> Option<String> {
    match format {
        0 | 4 => Some(env::COMPUTER_NAME.into()),
        1 | 3 | 5 | 7 => Some(env::COMPUTER_NAME.to_ascii_lowercase()),
        2 | 6 => Some(String::new()),
        _ => None,
    }
}

fn computer_name_ex<T: Unit>(format: u32, buf: *mut T, size: *mut u32) -> BOOL {
    let Some(name) = computer_name(format).filter(|_| !size.is_null()) else {
        return fail(error::INVALID_PARAMETER, FALSE);
    };
    // SAFETY: the program passed a pointer to the size of its buffer.
    let have = unsafe { size.read_unaligned() };
    let n = answer(&name, buf, have);
    let fits = n as usize == T::encode(&name).len() && !buf.is_null();
    // SAFETY: as above.
    unsafe { size.write_unaligned(n) };
    if fits { TRUE } else { fail(error::MORE_DATA, FALSE) }
}

extern "win64" fn GetComputerNameExA(format: u32, buf: *mut u8, size: *mut u32) -> BOOL {
    computer_name_ex(format, buf, size)
}

extern "win64" fn GetComputerNameExW(format: u32, buf: *mut u16, size: *mut u32) -> BOOL {
    computer_name_ex(format, buf, size)
}

extern "win64" fn GetWindowsDirectoryA(buf: *mut u8, size: u32) -> u32 {
    answer(WINDOWS_DIR, buf, size)
}

extern "win64" fn GetWindowsDirectoryW(buf: *mut u16, size: u32) -> u32 {
    answer(WINDOWS_DIR, buf, size)
}

extern "win64" fn GetSystemWindowsDirectoryA(buf: *mut u8, size: u32) -> u32 {
    answer(WINDOWS_DIR, buf, size)
}

extern "win64" fn GetSystemWindowsDirectoryW(buf: *mut u16, size: u32) -> u32 {
    answer(WINDOWS_DIR, buf, size)
}

extern "win64" fn GetSystemDirectoryA(buf: *mut u8, size: u32) -> u32 {
    answer(SYSTEM_DIR, buf, size)
}

extern "win64" fn GetSystemDirectoryW(buf: *mut u16, size: u32) -> u32 {
    answer(SYSTEM_DIR, buf, size)
}

/// There are no 32-bit programs, so there is no SysWOW64.
extern "win64" fn GetSystemWow64DirectoryA(_buf: *mut u8, _size: u32) -> u32 {
    fail(error::CALL_NOT_IMPLEMENTED, 0)
}

extern "win64" fn GetSystemWow64DirectoryW(_buf: *mut u16, _size: u32) -> u32 {
    fail(error::CALL_NOT_IMPLEMENTED, 0)
}
