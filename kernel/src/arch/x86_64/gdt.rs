//! Global Descriptor Table and Task State Segment.
//!
//! In long mode segmentation is mostly disabled, but the CPU still needs:
//! - code/data descriptors for ring 0 and ring 3 (the layout below is the
//!   one required by `syscall`/`sysret`, used from M5);
//! - a TSS, which holds the stack used when entering ring 0 from ring 3 and
//!   the Interrupt Stack Table (IST) used for the double-fault handler.

use core::arch::asm;
use core::mem::size_of;

pub const KERNEL_CODE: u16 = 0x08;
pub const KERNEL_DATA: u16 = 0x10;
pub const USER_DATA: u16 = 0x18 | 3;
pub const USER_CODE: u16 = 0x20 | 3;
pub const TSS_SELECTOR: u16 = 0x28;
/// Ring-3 32-bit code (compatibility mode), for 32-bit Windows programs:
/// user code enters it with a far jump or return and leaves it the same
/// way back to [`USER_CODE`] (ADR-0081). Its data and stack use
/// [`USER_DATA`], whose flat 4 GiB descriptor also serves 32-bit code.
pub const USER_CODE32: u16 = 0x38 | 3;
// The descriptor is the GDT's eighth entry (`GDT[7]`).
const _: () = assert!(USER_CODE32 as usize >> 3 == 7);

/// IST slot (1-based, as used in IDT entries) for the double-fault handler.
pub const DOUBLE_FAULT_IST: u8 = 1;
/// IST slot for the page-fault handler, so that a kernel stack overflow
/// (a fault on the guard page) can still be reported.
pub const PAGE_FAULT_IST: u8 = 2;
/// IST slot for the NMI (the thread dump request, see `diag`): an NMI can
/// arrive in the first instructions of `syscall_entry`, while RSP still
/// holds the user stack.
pub const NMI_IST: u8 = 3;

const STACK_SIZE: usize = 16 * 1024;

#[repr(C, align(16))]
struct Stack([u8; STACK_SIZE]);

static mut DOUBLE_FAULT_STACK: Stack = Stack([0; STACK_SIZE]);
static mut PAGE_FAULT_STACK: Stack = Stack([0; STACK_SIZE]);
static mut NMI_STACK: Stack = Stack([0; STACK_SIZE]);

/// 64-bit Task State Segment (Intel SDM vol. 3, section 8.7).
#[repr(C, packed(4))]
pub struct Tss {
    _reserved0: u32,
    /// Stack pointers loaded when switching to ring 0/1/2.
    pub rsp: [u64; 3],
    _reserved1: u64,
    /// Interrupt Stack Table: IST1..IST7.
    pub ist: [u64; 7],
    _reserved2: u64,
    _reserved3: u16,
    pub iomap_base: u16,
}

static mut TSS: Tss = Tss {
    _reserved0: 0,
    rsp: [0; 3],
    _reserved1: 0,
    ist: [0; 7],
    _reserved2: 0,
    _reserved3: 0,
    iomap_base: size_of::<Tss>() as u16,
};

/// Null, kernel code, kernel data, user data, user code, TSS (two slots),
/// 32-bit user code.
static mut GDT: [u64; 8] = [
    0,
    0x00af_9a00_0000_ffff, // Kernel code: present, ring 0, executable, long mode.
    0x00cf_9200_0000_ffff, // Kernel data: present, ring 0, writable.
    0x00cf_f200_0000_ffff, // User data: present, ring 3, writable.
    0x00af_fa00_0000_ffff, // User code: present, ring 3, executable, long mode.
    0,                     // TSS low (filled in at runtime).
    0,                     // TSS high.
    0x00cf_fa00_0000_ffff, // User code, 32-bit: present, ring 3, executable, D=1, 4 GiB.
];

#[repr(C, packed)]
struct DescriptorPointer {
    limit: u16,
    base: u64,
}

/// Loads the GDT and TSS and reloads every segment register.
/// Must be called once, early, on the bootstrap CPU.
pub fn init() {
    // SAFETY: called once during single-threaded early boot, before any
    // interrupt can observe the half-initialized tables; the three stacks
    // are statics used only as this CPU's IST stacks.
    unsafe {
        let tops = [
            (&raw const DOUBLE_FAULT_STACK as u64) + STACK_SIZE as u64,
            (&raw const PAGE_FAULT_STACK as u64) + STACK_SIZE as u64,
            (&raw const NMI_STACK as u64) + STACK_SIZE as u64,
        ];
        load(&raw mut GDT, &raw mut TSS, tops);
    }
}

/// Gives an application processor (ADR-0141) a GDT and a TSS of its own,
/// with its own interrupt stacks, and loads them. A TSS can be loaded on
/// only one CPU (`ltr` marks it busy), so the tables are copied, not
/// shared. They live as long as the kernel.
pub fn init_ap() {
    use alloc::boxed::Box;
    let stack = || Box::leak(Box::new(Stack([0; STACK_SIZE]))) as *mut Stack as u64;
    let tops = [stack(), stack(), stack()].map(|base| base + STACK_SIZE as u64);
    // SAFETY: reading the GDT's code and data descriptors, which no one
    // writes after `init`; slots 5 and 6 are overwritten in the copy.
    let gdt = Box::leak(Box::new(unsafe { GDT }));
    let tss = Box::leak(Box::new(Tss {
        _reserved0: 0,
        rsp: [0; 3],
        _reserved1: 0,
        ist: [0; 7],
        _reserved2: 0,
        _reserved3: 0,
        iomap_base: size_of::<Tss>() as u16,
    }));
    // SAFETY: both tables and the stacks were just allocated for this CPU
    // alone and are never freed; interrupts are off on the CPU calling this.
    unsafe { load(gdt, tss, tops) };
}

/// Points `tss` at the interrupt stacks `tops` (double fault, page fault,
/// NMI), puts its descriptor into `gdt`, then loads both on this CPU.
///
/// # Safety
/// `gdt` and `tss` must stay valid and unused by any other CPU for as long
/// as this CPU runs, and interrupts must be off.
unsafe fn load(gdt: *mut [u64; 8], tss: *mut Tss, tops: [u64; 3]) {
    // SAFETY: the caller hands over both tables for this CPU.
    unsafe {
        (*tss).ist[(DOUBLE_FAULT_IST - 1) as usize] = tops[0];
        (*tss).ist[(PAGE_FAULT_IST - 1) as usize] = tops[1];
        (*tss).ist[(NMI_IST - 1) as usize] = tops[2];

        let base = tss as u64;
        let limit = (size_of::<Tss>() - 1) as u64;
        let low = (limit & 0xffff)
            | ((base & 0xff_ffff) << 16)
            | (0x89 << 40)
            | (((limit >> 16) & 0xf) << 48)
            | (((base >> 24) & 0xff) << 56);
        let high = base >> 32;
        (*gdt)[5] = low;
        (*gdt)[6] = high;

        let ptr = DescriptorPointer { limit: (size_of::<[u64; 8]>() - 1) as u16, base: gdt as u64 };
        asm!(
            "lgdt [{ptr}]",
            "push {code}",
            "lea {tmp}, [rip + 2f]",
            "push {tmp}",
            "retfq",
            "2:",
            "mov ds, {data:x}",
            "mov es, {data:x}",
            "mov ss, {data:x}",
            "xor {tmp:e}, {tmp:e}",
            "mov fs, {tmp:x}",
            "mov gs, {tmp:x}",
            "ltr {tss:x}",
            ptr = in(reg) &ptr,
            code = in(reg) KERNEL_CODE as u64,
            data = in(reg) KERNEL_DATA as u64,
            tss = in(reg) TSS_SELECTOR as u64,
            tmp = out(reg) _,
        );
    }
}

pub fn tss_base() -> u64 {
    &raw const TSS as u64
}

/// Sets the stack used when an interrupt arrives in ring 3.
pub fn set_rsp0(top: u64) {
    // SAFETY: single CPU; the CPU only reads RSP0 on a privilege change.
    unsafe {
        let tss = &raw mut TSS;
        (*tss).rsp[0] = top;
    }
}
