//! AMD-V (Secure Virtual Machine) backend.
//!
//! Written from the AMD64 Architecture Programmer's Manual, volume 2,
//! chapter 15 ("Secure Virtual Machine") and appendix B (VMCB layout).
//!
//! The world switch (`foddi_svm_run`) saves the host state that VMRUN does
//! not save with VMSAVE, loads the guest's with VMLOAD, swaps the general
//! purpose registers that the VMCB does not hold, and runs the guest with
//! the global interrupt flag clear and the host interrupt flag set: a host
//! interrupt then ends the guest's turn (the INTR intercept) and is taken
//! by the host as soon as STGI and STI allow it.

use super::{Backend, Gprs, RUN_WORDS, VcpuInner, exit, run, state};
use crate::mm::{frame, phys_to_virt};
use crate::sync::SpinLock;
use core::arch::{asm, global_asm, x86_64::__cpuid};

const MSR_EFER: u32 = 0xc000_0080;
const MSR_VM_CR: u32 = 0xc001_0114;
const MSR_VM_HSAVE_PA: u32 = 0xc001_0117;
const EFER_SVME: u64 = 1 << 12;
const VM_CR_SVMDIS: u64 = 1 << 4;

// VMCB control area (APM vol. 2, table B-1).
const INTERCEPT_EXCEPTIONS: usize = 0x008;
const INTERCEPT_MISC1: usize = 0x00c;
const INTERCEPT_MISC2: usize = 0x010;
const IOPM_BASE: usize = 0x040;
const MSRPM_BASE: usize = 0x048;
const GUEST_ASID: usize = 0x058;
const TLB_CONTROL: usize = 0x05c;
const VINTR: usize = 0x060;
const INTERRUPT_SHADOW: usize = 0x068;
const EXIT_CODE: usize = 0x070;
const EXIT_INFO1: usize = 0x078;
const EXIT_INFO2: usize = 0x080;
const EXIT_INT_INFO: usize = 0x088;
const NP_ENABLE: usize = 0x090;
const EVENT_INJ: usize = 0x0a8;
const N_CR3: usize = 0x0b0;
const VMCB_CLEAN: usize = 0x0c0;
const NEXT_RIP: usize = 0x0c8;
const INSN_LEN: usize = 0x0d0;
const INSN_BYTES: usize = 0x0d1;

// VMCB state save area (table B-2), offsets from the start of the VMCB.
const SEG_ES: usize = 0x400;
const SEG_GDTR: usize = 0x460;
const SEG_LDTR: usize = 0x470;
const SEG_IDTR: usize = 0x480;
const SEG_TR: usize = 0x490;
const CPL: usize = 0x4cb;
const EFER: usize = 0x4d0;
const CR4: usize = 0x548;
const CR3: usize = 0x550;
const CR0: usize = 0x558;
const DR7: usize = 0x560;
const DR6: usize = 0x568;
const RFLAGS: usize = 0x570;
const RIP: usize = 0x578;
const RSP: usize = 0x5d8;
const RAX: usize = 0x5f8;
const CR2: usize = 0x640;
const G_PAT: usize = 0x668;

/// Segment registers in the order of the state record: ES, CS, SS, DS, FS,
/// GS, LDTR, TR.
const SEGMENTS: [usize; 8] = [SEG_ES, 0x410, 0x420, 0x430, 0x440, 0x450, SEG_LDTR, SEG_TR];

// Intercept bits (table B-1, vectors 3 and 4).
const I_INTR: u32 = 1 << 0;
const I_NMI: u32 = 1 << 1;
const I_VINTR: u32 = 1 << 4;
const I_CPUID: u32 = 1 << 18;
const I_INVD: u32 = 1 << 22;
const I_PAUSE: u32 = 1 << 23;
const I_HLT: u32 = 1 << 24;
const I_INVLPGA: u32 = 1 << 26;
const I_IOIO: u32 = 1 << 27;
const I_MSR: u32 = 1 << 28;
const I_SHUTDOWN: u32 = 1 << 31;
const I2_VMRUN: u32 = 1 << 0;
const I2_VMMCALL: u32 = 1 << 1;
const I2_VMLOAD: u32 = 1 << 2;
const I2_VMSAVE: u32 = 1 << 3;
const I2_STGI: u32 = 1 << 4;
const I2_CLGI: u32 = 1 << 5;
const I2_SKINIT: u32 = 1 << 6;
const I2_XSETBV: u32 = 1 << 13;
/// Machine checks in the guest exit to the host (vector 18).
const EXCEPTION_MC: u32 = 1 << 18;
/// Debug and alignment check exceptions exit too, and go back to the guest:
/// their delivery can raise them again without end, which would keep the
/// host's interrupts out (CVE-2015-5307, CVE-2015-8104).
const EXCEPTION_DB: u32 = 1 << 1;
const EXCEPTION_AC: u32 = 1 << 17;

// Exit codes (appendix C).
const VMEXIT_DB: u64 = 0x41;
const VMEXIT_AC: u64 = 0x51;
const VMEXIT_VINTR: u64 = 0x64;
const VMEXIT_INTR: u64 = 0x60;
const VMEXIT_NMI: u64 = 0x61;
const VMEXIT_CPUID: u64 = 0x72;
const VMEXIT_PAUSE: u64 = 0x77;
const VMEXIT_HLT: u64 = 0x78;
const VMEXIT_IOIO: u64 = 0x7b;
const VMEXIT_MSR: u64 = 0x7c;
const VMEXIT_SHUTDOWN: u64 = 0x7f;
const VMEXIT_VMMCALL: u64 = 0x81;
const VMEXIT_NPF: u64 = 0x400;
const VMEXIT_INVALID: u64 = u64::MAX;

/// Per-CPU frames: the host save area named by VM_HSAVE_PA and the page
/// VMSAVE/VMLOAD keep the rest of the host state in. One CPU for now.
static HOST: SpinLock<(u64, u64)> = SpinLock::new((0, 0));

fn rdmsr(msr: u32) -> u64 {
    let (lo, hi): (u32, u32);
    // SAFETY: only called for MSRs that exist on CPUs with SVM.
    unsafe { asm!("rdmsr", in("ecx") msr, out("eax") lo, out("edx") hi, options(nomem, nostack)) };
    (hi as u64) << 32 | lo as u64
}

fn wrmsr(msr: u32, value: u64) {
    // SAFETY: only called for SVM MSRs with values the manual allows.
    unsafe {
        asm!("wrmsr", in("ecx") msr, in("eax") value as u32, in("edx") (value >> 32) as u32,
            options(nostack))
    };
}

pub fn detect() -> Backend {
    let max_ext = __cpuid(0x8000_0000).eax;
    let svm = max_ext >= 0x8000_0001 && __cpuid(0x8000_0001).ecx & (1 << 2) != 0;
    if !svm {
        return Backend::None;
    }
    // Leaf 0x8000000A exists on every CPU with SVM.
    let nested_paging = max_ext >= 0x8000_000a && __cpuid(0x8000_000a).edx & 1 != 0;
    if !nested_paging || rdmsr(MSR_VM_CR) & VM_CR_SVMDIS != 0 {
        return Backend::SvmUnusable;
    }
    Backend::Svm
}

/// Number of address space IDs, next-RIP saving, decode assists.
pub fn features() -> (u32, bool, bool) {
    // Only called when SVM is present.
    let leaf = __cpuid(0x8000_000a);
    (leaf.ebx, leaf.edx & (1 << 3) != 0, leaf.edx & (1 << 7) != 0)
}

/// Sets EFER.SVME and gives the CPU its host save area.
pub fn enable() {
    let hsave = frame::alloc_zeroed().expect("out of memory for the SVM host save area");
    let vmsave = frame::alloc_zeroed().expect("out of memory for the SVM host state");
    wrmsr(MSR_EFER, rdmsr(MSR_EFER) | EFER_SVME);
    wrmsr(MSR_VM_HSAVE_PA, hsave);
    *HOST.lock() = (hsave, vmsave);
    set_ids(features().0);
}

fn at<T>(vmcb: u64, offset: usize) -> *mut T {
    (phys_to_virt(vmcb) + offset as u64) as *mut T
}

fn r64(vmcb: u64, offset: usize) -> u64 {
    // SAFETY: `vmcb` is a VMCB frame owned by a vCPU; offsets are inside it.
    unsafe { at::<u64>(vmcb, offset).read_volatile() }
}

fn w64(vmcb: u64, offset: usize, value: u64) {
    // SAFETY: as for `r64`.
    unsafe { at::<u64>(vmcb, offset).write_volatile(value) }
}

fn w32(vmcb: u64, offset: usize, value: u32) {
    // SAFETY: as for `r64`.
    unsafe { at::<u32>(vmcb, offset).write_volatile(value) }
}

fn r32(vmcb: u64, offset: usize) -> u32 {
    // SAFETY: as for `r64`.
    unsafe { at::<u32>(vmcb, offset).read_volatile() }
}

fn w8(vmcb: u64, offset: usize, value: u8) {
    // SAFETY: as for `r64`.
    unsafe { at::<u8>(vmcb, offset).write_volatile(value) }
}

fn r8(vmcb: u64, offset: usize) -> u8 {
    // SAFETY: as for `r64`.
    unsafe { at::<u8>(vmcb, offset).read_volatile() }
}

/// Writes a segment register: selector, packed attributes, limit, base.
fn set_segment(vmcb: u64, offset: usize, selector: u16, attrib: u16, limit: u32, base: u64) {
    w64(vmcb, offset, selector as u64 | (attrib as u64) << 16 | (limit as u64) << 32);
    w64(vmcb, offset + 8, base);
}

/// Lets the guest read and write `msr` without an exit. The MSR
/// permission map has two bits per MSR (read, write) in three 2 KiB
/// ranges: 0-0x1fff, 0xc0000000-0xc0001fff, 0xc0010000-0xc0011fff (APM
/// vol. 2, 15.11).
pub fn pass_msr(msrpm: u64, msr: u32) {
    let (range, index) = match msr {
        0..=0x1fff => (0, msr),
        0xc000_0000..=0xc000_1fff => (1, msr - 0xc000_0000),
        0xc001_0000..=0xc001_1fff => (2, msr - 0xc001_0000),
        _ => return,
    };
    let bit = range * 0x800 * 8 + index as usize * 2;
    // SAFETY: `msrpm` is the VM's 8 KiB permission map, reached through
    // the direct map; the byte is inside its first 6 KiB.
    unsafe {
        let byte = (phys_to_virt(msrpm) as *mut u8).add(bit / 8);
        byte.write_volatile(byte.read_volatile() & !(3 << (bit % 8)));
    }
}

/// Fills a new VMCB: intercepts, nested paging, and the processor state
/// after reset (real mode, CS:IP = F000:FFF0 with base FFFF0000).
pub fn init_vmcb(vmcb: u64, npt_root: u64, iopm: u64, msrpm: u64) {
    w32(vmcb, INTERCEPT_EXCEPTIONS, EXCEPTION_MC | EXCEPTION_DB | EXCEPTION_AC);
    w32(
        vmcb,
        INTERCEPT_MISC1,
        I_INTR | I_NMI | I_CPUID | I_INVD | I_HLT | I_INVLPGA | I_IOIO | I_MSR | I_SHUTDOWN,
    );
    w32(
        vmcb,
        INTERCEPT_MISC2,
        I2_VMRUN | I2_VMMCALL | I2_VMLOAD | I2_VMSAVE | I2_STGI | I2_CLGI | I2_SKINIT | I2_XSETBV,
    );
    w64(vmcb, IOPM_BASE, iopm);
    w64(vmcb, MSRPM_BASE, msrpm);
    // `run` replaces it before the first entry (see `Asid`); 0 is the host's.
    w32(vmcb, GUEST_ASID, 1);
    // V_INTR_MASKING: the guest's IF masks only virtual interrupts; host
    // interrupts still end the guest's turn.
    w64(vmcb, VINTR, 1 << 24);
    w64(vmcb, NP_ENABLE, 1);
    w64(vmcb, N_CR3, npt_root);

    set_segment(vmcb, 0x410, 0xf000, 0x9b, 0xffff, 0xffff_0000);
    for off in [SEG_ES, 0x420, 0x430, 0x440, 0x450] {
        set_segment(vmcb, off, 0, 0x93, 0xffff, 0);
    }
    set_segment(vmcb, SEG_GDTR, 0, 0, 0xffff, 0);
    set_segment(vmcb, SEG_IDTR, 0, 0, 0xffff, 0);
    set_segment(vmcb, SEG_LDTR, 0, 0x82, 0xffff, 0);
    set_segment(vmcb, SEG_TR, 0, 0x8b, 0xffff, 0);
    w64(vmcb, CR0, 0x6000_0010);
    w64(vmcb, EFER, EFER_SVME);
    w64(vmcb, DR6, 0xffff_0ff0);
    w64(vmcb, DR7, 0x400);
    w64(vmcb, RFLAGS, 2);
    w64(vmcb, RIP, 0xfff0);
    w64(vmcb, G_PAT, 0x0007_0406_0007_0406);
}

pub fn get_state(vmcb: u64) -> [u64; state::WORDS] {
    let mut s = [0; state::WORDS];
    s[state::CR0] = r64(vmcb, CR0);
    s[state::CR2] = r64(vmcb, CR2);
    s[state::CR3] = r64(vmcb, CR3);
    s[state::CR4] = r64(vmcb, CR4);
    s[state::EFER] = r64(vmcb, EFER) & !EFER_SVME;
    for (i, &off) in SEGMENTS.iter().enumerate() {
        s[state::SEGMENTS + 2 * i] = r64(vmcb, off);
        s[state::SEGMENTS + 2 * i + 1] = r64(vmcb, off + 8);
    }
    s[state::GDTR_BASE] = r64(vmcb, SEG_GDTR + 8);
    s[state::GDTR_LIMIT] = r32(vmcb, SEG_GDTR + 4) as u64;
    s[state::IDTR_BASE] = r64(vmcb, SEG_IDTR + 8);
    s[state::IDTR_LIMIT] = r32(vmcb, SEG_IDTR + 4) as u64;
    s[state::DR7] = r64(vmcb, DR7);
    s[state::PAT] = r64(vmcb, G_PAT);
    s
}

pub fn set_state(vmcb: u64, s: &[u64; state::WORDS]) -> bool {
    if s[state::EFER] & !super::EFER_GUEST_BITS != 0 {
        return false;
    }
    // Anything else VMRUN checks itself (APM 15.5.1): an inconsistent state
    // ends the run with VMEXIT_INVALID, never in the host.
    w64(vmcb, CR0, s[state::CR0]);
    w64(vmcb, CR2, s[state::CR2]);
    w64(vmcb, CR3, s[state::CR3]);
    w64(vmcb, CR4, s[state::CR4]);
    w64(vmcb, EFER, s[state::EFER] | EFER_SVME);
    for (i, &off) in SEGMENTS.iter().enumerate() {
        w64(vmcb, off, s[state::SEGMENTS + 2 * i]);
        w64(vmcb, off + 8, s[state::SEGMENTS + 2 * i + 1]);
    }
    // The current privilege level is SS.DPL (APM 15.5.1).
    let ss_attrib = (s[state::SEGMENTS + 4] >> 16) as u16;
    w8(vmcb, CPL, ((ss_attrib >> 5) & 3) as u8);
    set_segment(vmcb, SEG_GDTR, 0, 0, s[state::GDTR_LIMIT] as u32, s[state::GDTR_BASE]);
    set_segment(vmcb, SEG_IDTR, 0, 0, s[state::IDTR_LIMIT] as u32, s[state::IDTR_BASE]);
    w64(vmcb, DR7, s[state::DR7] | 0x400);
    w64(vmcb, G_PAT, s[state::PAT]);
    true
}

/// The address space ID a virtual CPU's TLB entries are tagged with, so
/// that switching between guests and the host keeps them. Each virtual CPU
/// has its own: two of one machine may have the same guest page tables in
/// different states. IDs are handed out in order; when they run out the
/// whole TLB is flushed and a new generation starts from the first one, and
/// every virtual CPU takes a new ID on its next entry.
#[derive(Clone, Copy, Default)]
pub struct Asid {
    /// 0: none yet, or taken away by [`Asid::forget`].
    generation: u64,
    id: u32,
}

/// The current generation, the next free ID, and the first ID that does
/// not exist (0 until `enable` reads it).
static ASIDS: SpinLock<(u64, u32, u32)> = SpinLock::new((1, 1, 0));

/// Tells how many IDs the processor has. VT-x calls them virtual processor
/// IDs and uses them the same way.
pub fn set_ids(count: u32) {
    ASIDS.lock().2 = count;
}

impl Asid {
    /// Makes the next entry start with no TLB entries: the page tables'
    /// address or the paging mode was changed behind the guest's back.
    pub fn forget(&mut self) {
        self.generation = 0;
    }

    /// The ID to enter with, and whether the whole TLB must be flushed.
    pub fn take(&mut self) -> (u32, bool) {
        let mut a = ASIDS.lock();
        if self.generation == a.0 {
            return (self.id, false);
        }
        let wrapped = a.1 >= a.2;
        if wrapped {
            a.0 += 1;
            a.1 = 1;
        }
        *self = Asid { generation: a.0, id: a.1 };
        a.1 += 1;
        (self.id, wrapped)
    }
}

unsafe extern "C" {
    /// Runs the guest once (see the assembly below).
    fn foddi_svm_run(vmcb: u64, gprs: *mut Gprs, host_save: u64);
}

// rdi = VMCB physical address, rsi = guest registers, rdx = physical page
// for the host state VMSAVE keeps (FS, GS, TR, LDTR, KernelGSBase, STAR,
// LSTAR, CSTAR, SFMASK, SYSENTER MSRs). Called with interrupts disabled.
global_asm!(
    ".global foddi_svm_run",
    "foddi_svm_run:",
    "push rbp",
    "push rbx",
    "push r12",
    "push r13",
    "push r14",
    "push r15",
    "push rdx",
    "push rsi",
    "push rdi",
    "clgi",
    "mov rax, rdx",
    "vmsave rax",
    "mov rax, rdi",
    "vmload rax",
    "mov rcx, [rsi + 8]",
    "mov rdx, [rsi + 16]",
    "mov rbx, [rsi + 24]",
    "mov rbp, [rsi + 40]",
    "mov rdi, [rsi + 56]",
    "mov r8, [rsi + 64]",
    "mov r9, [rsi + 72]",
    "mov r10, [rsi + 80]",
    "mov r11, [rsi + 88]",
    "mov r12, [rsi + 96]",
    "mov r13, [rsi + 104]",
    "mov r14, [rsi + 112]",
    "mov r15, [rsi + 120]",
    "mov rsi, [rsi + 48]",
    // GIF is clear: IF=1 only lets a host interrupt end the guest's turn.
    "sti",
    "vmrun rax",
    // #VMEXIT restored the host RSP, RIP and RAX (the VMCB address).
    "cli",
    "mov rax, [rsp + 8]",
    "mov [rax + 8], rcx",
    "mov [rax + 16], rdx",
    "mov [rax + 24], rbx",
    "mov [rax + 40], rbp",
    "mov [rax + 48], rsi",
    "mov [rax + 56], rdi",
    "mov [rax + 64], r8",
    "mov [rax + 72], r9",
    "mov [rax + 80], r10",
    "mov [rax + 88], r11",
    "mov [rax + 96], r12",
    "mov [rax + 104], r13",
    "mov [rax + 112], r14",
    "mov [rax + 120], r15",
    "mov rax, [rsp]",
    "vmsave rax",
    "mov rax, [rsp + 16]",
    "vmload rax",
    "stgi",
    "add rsp, 24",
    "pop r15",
    "pop r14",
    "pop r13",
    "pop r12",
    "pop rbx",
    "pop rbp",
    "ret",
);

/// Runs the guest until an exit for the monitor (see `Vcpu::run`).
/// `shared`: its machine has other virtual CPUs.
pub fn run(
    vmcb: u64,
    inner: &mut VcpuInner,
    regs: &mut [u64; RUN_WORDS],
    stop: Option<&crate::ipc::Notification>,
    shared: bool,
    host_interrupts: &mut u64,
) -> Result<(), ()> {
    let host_save = HOST.lock().1;
    w64(vmcb, RAX, inner.gprs.0[0]);
    w64(vmcb, RSP, inner.gprs.0[4]);
    w64(vmcb, RIP, regs[run::RIP]);
    w64(vmcb, RFLAGS, regs[run::RFLAGS] | 2);
    if regs[run::INJECT] & (1 << 31) != 0 && r64(vmcb, EVENT_INJ) & (1 << 31) == 0 {
        // Reserved bits (12-30) must be zero.
        w64(vmcb, EVENT_INJ, regs[run::INJECT] & !0x7fff_f000);
    }
    let mut misc1 = r32(vmcb, INTERCEPT_MISC1) & !(I_VINTR | I_PAUSE);
    if shared {
        // A processor that spins waits for another one, which may need this
        // CPU to get there.
        misc1 |= I_PAUSE;
    }
    let mut vintr = r64(vmcb, VINTR) & !(1 << 8 | 1 << 20 | 0xf << 16);
    if regs[run::REQUEST] & 1 != 0 {
        // Ask for an exit once the guest can take an interrupt: a virtual
        // interrupt request with the VINTR intercept (APM 15.21.4).
        misc1 |= I_VINTR;
        vintr |= 1 << 8 | 1 << 20 | 0xf << 16;
    }
    w32(vmcb, INTERCEPT_MISC1, misc1);
    w64(vmcb, VINTR, vintr);
    w32(vmcb, VMCB_CLEAN, 0);

    let code = loop {
        crate::arch::context::without_interrupts(|| {
            // Other guests may have run since the last turn and used up the
            // IDs, so ask every time.
            let (asid, flush) = inner.asid.take();
            w32(vmcb, GUEST_ASID, asid);
            w8(vmcb, TLB_CONTROL, flush as u8);
            inner.host_fpu.save();
            inner.fpu.restore();
            // SAFETY: the VMCB is a valid, owned frame set up by `init_vmcb`;
            // SVM is enabled on this CPU and the host save pages exist.
            // Interrupts are off, so nothing runs between the world switches.
            unsafe { foddi_svm_run(vmcb, &mut inner.gprs, host_save) };
            inner.fpu.save();
            inner.host_fpu.restore();
        });
        let code = r64(vmcb, EXIT_CODE);
        // An event interrupted by the exit is delivered again next time.
        let int_info = r64(vmcb, EXIT_INT_INFO);
        if int_info & (1 << 31) != 0 {
            w64(vmcb, EVENT_INJ, int_info);
        }
        match code {
            VMEXIT_INTR | VMEXIT_NMI => {
                // The host interrupt was taken when interrupts came back on.
                *host_interrupts += 1;
                if crate::sched::current_killed() {
                    // The thread ends on its way out of the system call.
                    regs[run::INFO0] = 0;
                    break VMEXIT_INTR;
                }
                if let Some(n) = stop {
                    let bits = n.take();
                    if bits != 0 {
                        regs[run::INFO0] = bits;
                        break code;
                    }
                }
            }
            VMEXIT_PAUSE => {
                let next = r64(vmcb, NEXT_RIP);
                w64(vmcb, RIP, if next != 0 { next } else { r64(vmcb, RIP) + 2 });
                w64(vmcb, INTERRUPT_SHADOW, 0);
                crate::sched::yield_now();
                if let Some(n) = stop {
                    let bits = n.take();
                    if bits != 0 {
                        regs[run::INFO0] = bits;
                        break VMEXIT_INTR;
                    }
                }
            }
            // DR6 and DR7 already have what the guest's handler looks at.
            // An event whose delivery this interrupted is dropped: only a
            // guest that does this to itself on purpose gets here.
            VMEXIT_DB => w64(vmcb, EVENT_INJ, 1 << 31 | 3 << 8 | 1),
            VMEXIT_AC => w64(vmcb, EVENT_INJ, 1 << 31 | 1 << 11 | 3 << 8 | 17),
            _ => break code,
        }
    };

    let info1 = r64(vmcb, EXIT_INFO1);
    let info2 = r64(vmcb, EXIT_INFO2);
    let rip = r64(vmcb, RIP);
    let nrip = r64(vmcb, NEXT_RIP);
    inner.gprs.0[0] = r64(vmcb, RAX);
    inner.gprs.0[4] = r64(vmcb, RSP);
    regs[run::RIP] = rip;
    let rflags = r64(vmcb, RFLAGS);
    regs[run::RFLAGS] = rflags;
    regs[run::HW_CODE] = code;
    regs[run::NEXT_RIP] = nrip;
    regs[run::INSN] = 0;
    regs[run::INSN + 1] = 0;
    regs[run::GUEST_INT_STATE] = (rflags >> 9) & 1
        | (r64(vmcb, INTERRUPT_SHADOW) & 1) << 1
        | (r64(vmcb, EVENT_INJ) >> 31 & 1) << 2;
    let reason = match code {
        VMEXIT_INTR | VMEXIT_NMI => exit::NOTIFIED,
        VMEXIT_IOIO => {
            // EXITINFO1: bit 0 IN, 2 string, 3 rep, 4-6 operand size, 16-31 port.
            let size = (info1 >> 4) & 7;
            let size = if size & 1 != 0 {
                1
            } else if size & 2 != 0 {
                2
            } else {
                4
            };
            regs[run::INFO0] = (info1 >> 16) & 0xffff
                | size << 16
                | (info1 & 1) << 24
                | ((info1 >> 2) & 1) << 25
                | ((info1 >> 3) & 1) << 26;
            regs[run::NEXT_RIP] = info2;
            exit::IO
        }
        VMEXIT_NPF => {
            regs[run::INFO0] = info2;
            regs[run::INFO1] = info1;
            let len = (r8(vmcb, INSN_LEN) & 0xf) as usize;
            let mut bytes = [0u8; 16];
            for (i, b) in bytes.iter_mut().enumerate().take(len) {
                *b = r8(vmcb, INSN_BYTES + i);
            }
            regs[run::INFO2] = len as u64;
            regs[run::INSN] = u64::from_le_bytes(bytes[..8].try_into().unwrap());
            regs[run::INSN + 1] = u64::from_le_bytes(bytes[8..].try_into().unwrap());
            exit::MMIO
        }
        VMEXIT_HLT => exit::HLT,
        VMEXIT_CPUID => exit::CPUID,
        VMEXIT_MSR => {
            if info1 & 1 != 0 {
                exit::MSR_WRITE
            } else {
                exit::MSR_READ
            }
        }
        VMEXIT_SHUTDOWN => {
            // The monitor only learns that the guest is gone; the state it
            // stopped in goes to the kernel log, for the bug report.
            crate::log::warn(format_args!(
                "Virtualization: guest triple fault at rip {rip:#x} rsp {:#x} cr0 {:#x} cr2 {:#x} \
                 cr3 {:#x} cr4 {:#x} efer {:#x} idt {:#x}/{:#x} cs {:#x}/{:#x} event {:#x}",
                r64(vmcb, RSP),
                r64(vmcb, CR0),
                r64(vmcb, CR2),
                r64(vmcb, CR3),
                r64(vmcb, CR4),
                r64(vmcb, EFER),
                r64(vmcb, SEG_IDTR + 8),
                r32(vmcb, SEG_IDTR + 4),
                r64(vmcb, SEG_ES + 0x10) & 0xffff,
                r64(vmcb, SEG_ES + 0x10) >> 16 & 0xffff,
                r64(vmcb, EVENT_INJ),
            ));
            exit::SHUTDOWN
        }
        VMEXIT_VMMCALL => exit::VMMCALL,
        VMEXIT_VINTR => {
            // Withdraw the virtual interrupt request.
            w32(vmcb, INTERCEPT_MISC1, r32(vmcb, INTERCEPT_MISC1) & !I_VINTR);
            w64(vmcb, VINTR, r64(vmcb, VINTR) & !(1 << 8 | 1 << 20 | 0xf << 16));
            exit::INTERRUPT_WINDOW
        }
        // Some implementations (QEMU) store -1 in the low 32 bits only.
        VMEXIT_INVALID | 0xffff_ffff => exit::FAILED,
        _ => {
            regs[run::INFO0] = info1;
            regs[run::INFO1] = info2;
            exit::UNKNOWN
        }
    };
    regs[run::REASON] = reason;
    Ok(())
}
