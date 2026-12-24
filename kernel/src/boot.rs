//! Interface to the Limine boot protocol.
//!
//! Requests are static structures placed in the `.limine_requests*` sections.
//! Before jumping to the kernel the bootloader finds them by their magic IDs
//! and fills in the `response` pointers. Field layouts follow the Limine
//! protocol specification (PROTOCOL.md in the Limine repository).

use core::cell::UnsafeCell;
use core::ffi::{CStr, c_char};

const COMMON_MAGIC: [u64; 2] = [0xc7b1dd30df4c8b88, 0x0a82e883a194f07b];

const fn id(a: u64, b: u64) -> [u64; 4] {
    [COMMON_MAGIC[0], COMMON_MAGIC[1], a, b]
}

/// A request with a response pointer that the bootloader writes.
#[repr(C)]
pub struct Request<R> {
    id: [u64; 4],
    revision: u64,
    response: UnsafeCell<*const R>,
}

// SAFETY: the bootloader writes `response` before the kernel starts; after
// that the field is only read.
unsafe impl<R> Sync for Request<R> {}

impl<R> Request<R> {
    const fn new(id: [u64; 4], revision: u64) -> Self {
        Self { id, revision, response: UnsafeCell::new(core::ptr::null()) }
    }

    /// Returns the bootloader's response, if it answered this request.
    pub fn response(&self) -> Option<&'static R> {
        // SAFETY: the pointer is either null or points to a response that the
        // bootloader placed in memory it keeps reserved for the kernel.
        unsafe { core::ptr::read_volatile(self.response.get()).as_ref() }
    }
}

#[used]
#[unsafe(link_section = ".limine_requests_start")]
static REQUESTS_START: [u64; 4] =
    [0xf6b8f4b39de7d1ae, 0xfab91a6940fcb9cf, 0x785c6ed015d3e316, 0x181e920a7852b9d9];

#[used]
#[unsafe(link_section = ".limine_requests_end")]
static REQUESTS_END: [u64; 2] = [0xadc0e0531bb10d03, 0x9572709f31764c62];

/// Base revision tag: the bootloader sets the third element to 0 if it
/// supports the requested revision.
#[used]
#[unsafe(link_section = ".limine_requests")]
static BASE_REVISION: UnsafeBaseRevision =
    UnsafeBaseRevision(UnsafeCell::new([0xf9562b2d5c95a6c8, 0x6a7b384944536bdc, 6]));

#[repr(transparent)]
struct UnsafeBaseRevision(UnsafeCell<[u64; 3]>);
// SAFETY: written only by the bootloader before the kernel runs.
unsafe impl Sync for UnsafeBaseRevision {}

pub fn base_revision_supported() -> bool {
    // SAFETY: plain read of a static the bootloader may have modified.
    unsafe { core::ptr::read_volatile(&(*BASE_REVISION.0.get())[2]) == 0 }
}

// ---------------------------------------------------------------- Framebuffer

#[repr(C)]
pub struct FramebufferResponse {
    pub revision: u64,
    pub framebuffer_count: u64,
    framebuffers: *const *const Framebuffer,
}

impl FramebufferResponse {
    pub fn framebuffers(&self) -> impl Iterator<Item = &'static Framebuffer> {
        (0..self.framebuffer_count as usize).map(move |i| {
            // SAFETY: the bootloader provides `framebuffer_count` valid pointers.
            unsafe { &**self.framebuffers.add(i) }
        })
    }
}

#[repr(C)]
pub struct Framebuffer {
    pub address: *mut u8,
    pub width: u64,
    pub height: u64,
    pub pitch: u64,
    pub bpp: u16,
    pub memory_model: u8,
    pub red_mask_size: u8,
    pub red_mask_shift: u8,
    pub green_mask_size: u8,
    pub green_mask_shift: u8,
    pub blue_mask_size: u8,
    pub blue_mask_shift: u8,
    _unused: [u8; 7],
    pub edid_size: u64,
    pub edid: *const u8,
}

#[used]
#[unsafe(link_section = ".limine_requests")]
pub static FRAMEBUFFER: Request<FramebufferResponse> =
    Request::new(id(0x9d5827dcd881dd75, 0xa3148604f6fab11b), 0);

// --------------------------------------------------------------- Command line

#[repr(C)]
pub struct CmdlineResponse {
    pub revision: u64,
    cmdline: *const c_char,
}

impl CmdlineResponse {
    pub fn as_str(&self) -> &'static str {
        if self.cmdline.is_null() {
            return "";
        }
        // SAFETY: the bootloader provides a NUL-terminated string.
        unsafe { CStr::from_ptr(self.cmdline) }.to_str().unwrap_or("")
    }
}

#[used]
#[unsafe(link_section = ".limine_requests")]
pub static CMDLINE: Request<CmdlineResponse> =
    Request::new(id(0x4b161536e598651e, 0xb390ad4a2f1f303a), 0);

/// The kernel command line given in `limine.conf`, or "" if none.
pub fn cmdline() -> &'static str {
    CMDLINE.response().map(CmdlineResponse::as_str).unwrap_or("")
}

// ---------------------------------------------------------- Bootloader info

#[repr(C)]
pub struct BootloaderInfoResponse {
    pub revision: u64,
    name: *const c_char,
    version: *const c_char,
}

impl BootloaderInfoResponse {
    pub fn name(&self) -> &'static str {
        // SAFETY: the bootloader provides NUL-terminated strings.
        unsafe { CStr::from_ptr(self.name) }.to_str().unwrap_or("?")
    }
    pub fn version(&self) -> &'static str {
        // SAFETY: the bootloader provides NUL-terminated strings.
        unsafe { CStr::from_ptr(self.version) }.to_str().unwrap_or("?")
    }
}

#[used]
#[unsafe(link_section = ".limine_requests")]
pub static BOOTLOADER_INFO: Request<BootloaderInfoResponse> =
    Request::new(id(0xf55038d8e2a1202f, 0x279426fcf5f59740), 0);

// ------------------------------------------------- Higher-half direct map

#[repr(C)]
pub struct HhdmResponse {
    pub revision: u64,
    /// Virtual address at which physical address 0 is mapped.
    pub offset: u64,
}

#[used]
#[unsafe(link_section = ".limine_requests")]
pub static HHDM: Request<HhdmResponse> =
    Request::new(id(0x48dcf1cb8ad2b852, 0x63984e959a98244b), 0);

// ------------------------------------------------------------- Memory map

/// Memory map entry types (Limine protocol values).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u64)]
#[allow(dead_code)] // All variants exist so that any value from the bootloader is valid.
pub enum MemoryKind {
    Usable = 0,
    Reserved = 1,
    AcpiReclaimable = 2,
    AcpiNvs = 3,
    BadMemory = 4,
    BootloaderReclaimable = 5,
    ExecutableAndModules = 6,
    Framebuffer = 7,
    ReservedMapped = 8,
}

#[repr(C)]
pub struct MemoryMapEntry {
    pub base: u64,
    pub length: u64,
    pub kind: MemoryKind,
}

#[repr(C)]
pub struct MemoryMapResponse {
    pub revision: u64,
    pub entry_count: u64,
    entries: *const *const MemoryMapEntry,
}

impl MemoryMapResponse {
    pub fn entries(&self) -> impl Iterator<Item = &'static MemoryMapEntry> + Clone {
        let entries = self.entries;
        (0..self.entry_count as usize).map(move |i| {
            // SAFETY: the bootloader provides `entry_count` valid pointers.
            unsafe { &**entries.add(i) }
        })
    }
}

#[used]
#[unsafe(link_section = ".limine_requests")]
pub static MEMORY_MAP: Request<MemoryMapResponse> =
    Request::new(id(0x67cf3d9d378a806f, 0xe304acdfc50c3c62), 0);

// ------------------------------------------------------ Executable address

#[repr(C)]
pub struct ExecutableAddressResponse {
    pub revision: u64,
    pub physical_base: u64,
    pub virtual_base: u64,
}

#[used]
#[unsafe(link_section = ".limine_requests")]
pub static EXECUTABLE_ADDRESS: Request<ExecutableAddressResponse> =
    Request::new(id(0x71ba76863cc55f63, 0xb2644a48c516a487), 0);

// ---------------------------------------------------------------- Modules

#[repr(C)]
pub struct Uuid {
    pub a: u32,
    pub b: u16,
    pub c: u16,
    pub d: [u8; 8],
}

/// A file loaded by the bootloader (`limine_file`).
#[repr(C)]
pub struct File {
    pub revision: u64,
    pub address: *const u8,
    pub size: u64,
    path: *const c_char,
    string: *const c_char,
    pub media_type: u32,
    _unused: u32,
    pub tftp_ip: [u8; 4],
    pub tftp_port: u32,
    pub partition_index: u32,
    pub mbr_disk_id: u32,
    pub gpt_disk_uuid: Uuid,
    pub gpt_part_uuid: Uuid,
    pub part_uuid: Uuid,
}

impl File {
    pub fn path(&self) -> &'static str {
        // SAFETY: the bootloader provides a NUL-terminated string.
        unsafe { CStr::from_ptr(self.path) }.to_str().unwrap_or("")
    }

    pub fn data(&self) -> &'static [u8] {
        // SAFETY: the bootloader loaded `size` bytes at `address` (direct map).
        unsafe { core::slice::from_raw_parts(self.address, self.size as usize) }
    }
}

#[repr(C)]
pub struct ModuleResponse {
    pub revision: u64,
    pub module_count: u64,
    modules: *const *const File,
}

impl ModuleResponse {
    pub fn modules(&self) -> impl Iterator<Item = &'static File> {
        let modules = self.modules;
        (0..self.module_count as usize).map(move |i| {
            // SAFETY: the bootloader provides `module_count` valid pointers.
            unsafe { &**modules.add(i) }
        })
    }
}

#[used]
#[unsafe(link_section = ".limine_requests")]
pub static MODULES: Request<ModuleResponse> =
    Request::new(id(0x3e7e279702be32af, 0xca1c4f3bd1280cee), 0);

// ---------------------------------------------------------- Multiprocessor

/// One processor as the bootloader started it (ADR-0141). Application
/// processors wait, parked by the bootloader, until `goto_address` is set.
#[repr(C)]
pub struct MpInfo {
    /// ACPI processor UID (MADT).
    pub processor_id: u32,
    pub lapic_id: u32,
    /// The bootloader's own (it keeps the processor's stack pointer here).
    _reserved: u64,
    /// Written once, atomically, to release the processor: it jumps there
    /// with this structure's address in RDI.
    pub goto_address: core::sync::atomic::AtomicU64,
    pub extra_argument: core::sync::atomic::AtomicU64,
}

#[repr(C)]
pub struct MpResponse {
    pub revision: u64,
    /// Bit 0: the bootloader enabled x2APIC.
    pub flags: u32,
    pub bsp_lapic_id: u32,
    pub cpu_count: u64,
    cpus: *const *const MpInfo,
}

impl MpResponse {
    /// Every processor, the bootstrap one included.
    pub fn cpus(&self) -> impl Iterator<Item = &'static MpInfo> {
        (0..self.cpu_count as usize).map(move |i| {
            // SAFETY: the bootloader provides `cpu_count` valid pointers to
            // structures in memory it keeps reserved for the kernel.
            unsafe { &**self.cpus.add(i) }
        })
    }
}

/// The MP request: a request followed by its flags.
#[repr(C)]
pub struct MpRequest {
    request: Request<MpResponse>,
    /// Bit 0 would ask for x2APIC; left clear, so the Local APICs keep the
    /// mode they have today (the kernel's `x2apic` flag still switches).
    flags: u64,
}

impl MpRequest {
    pub fn response(&self) -> Option<&'static MpResponse> {
        self.request.response()
    }
}

#[used]
#[unsafe(link_section = ".limine_requests")]
pub static MP: MpRequest =
    MpRequest { request: Request::new(id(0x95a67b819a1b857e, 0xa0b61b723b6a73e0), 0), flags: 0 };

// ------------------------------------------------------------------- RSDP

#[repr(C)]
pub struct RsdpResponse {
    pub revision: u64,
    /// Address of the ACPI RSDP (virtual in the direct map for base revision 6).
    pub address: u64,
}

#[used]
#[unsafe(link_section = ".limine_requests")]
pub static RSDP: Request<RsdpResponse> =
    Request::new(id(0xc5e77b6b397e7b43, 0x27637845accdcf3c), 0);

// ---------------------------------------------------------- UEFI firmware

#[repr(C)]
pub struct EfiSystemTableResponse {
    pub revision: u64,
    /// Address of the EFI system table (virtual, in the direct map, for
    /// base revision 6).
    pub address: u64,
}

/// Answered only when the machine started through UEFI.
#[used]
#[unsafe(link_section = ".limine_requests")]
pub static EFI_SYSTEM_TABLE: Request<EfiSystemTableResponse> =
    Request::new(id(0x5ceba5163eaaf6d6, 0x0a6981610cf65fcc), 0);

#[repr(C)]
pub struct EfiMemoryMapResponse {
    pub revision: u64,
    pub address: *const u8,
    pub size: u64,
    pub descriptor_size: u64,
    pub descriptor_version: u64,
}

/// The firmware's own memory map, with the regions its runtime services
/// need.
#[used]
#[unsafe(link_section = ".limine_requests")]
pub static EFI_MEMORY_MAP: Request<EfiMemoryMapResponse> =
    Request::new(id(0x7df62a431d6872d5, 0xa4fcdfb3e57306c8), 0);
