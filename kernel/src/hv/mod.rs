//! Hypervisor core: hardware virtualization for virtual machines.
//!
//! The kernel keeps only what must run in ring 0 (ADR-0015): it switches the
//! CPU between the host and a guest, owns the guest-physical address space
//! (nested page tables built from memory objects) and hands every exit it
//! does not handle itself to the user program that runs the virtual CPU,
//! the virtual machine monitor. Devices (serial port, disks, network cards,
//! the screen) are emulated there, outside the kernel.
//!
//! Objects, each behind a capability:
//! - [`Vm`]: one guest-physical address space;
//! - [`Vcpu`]: one virtual processor of a VM.
//!
//! There are two backends behind the same interface: AMD-V (SVM, `svm.rs`),
//! written from the AMD64 Architecture Programmer's Manual, volume 2,
//! chapter 15, and Intel VT-x (VMX, `vmx.rs`), written from the Intel
//! Software Developer's Manual, volume 3.

mod svm;
mod vmx;

use crate::log;
use crate::mm::paging::{self, Flags};
use crate::mm::{PAGE_SIZE, frame};
use crate::sync::SpinLock;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// Hardware support found at boot.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    None,
    /// AMD-V with nested paging, enabled on this CPU.
    Svm,
    /// Intel VT-x with extended page tables, enabled on this CPU.
    Vmx,
    /// Intel VT-x without what `vmx.rs` needs, or turned off by the firmware.
    VmxUnusable,
    /// AMD-V without nested paging, or turned off by the firmware.
    SvmUnusable,
}

static BACKEND: SpinLock<Backend> = SpinLock::new(Backend::None);

/// Feature bits returned by `hv_info` (see `docs/abi/syscalls.md`).
pub const INFO_SVM: u64 = 1 << 0;
pub const INFO_VMX: u64 = 1 << 1;
pub const INFO_USABLE: u64 = 1 << 2;
pub const INFO_NRIP: u64 = 1 << 3;
pub const INFO_DECODE_ASSISTS: u64 = 1 << 4;

/// Detects hardware virtualization and enables it on this CPU.
pub fn init() {
    let mut backend = svm::detect();
    // CPUID leaf 1, ECX bit 5: VMX.
    if backend == Backend::None && core::arch::x86_64::__cpuid(1).ecx & (1 << 5) != 0 {
        backend = vmx::detect();
        if backend == Backend::Vmx && !vmx::enable() {
            backend = Backend::VmxUnusable;
        }
    }
    *BACKEND.lock() = backend;
    match backend {
        Backend::Svm => {
            svm::enable();
            let (asids, nrip, decode) = svm::features();
            log::ok(format_args!(
                "Virtualization: AMD-V with nested paging ({asids} ASIDs{}{})",
                if nrip { ", next-RIP" } else { "" },
                if decode { ", decode assists" } else { "" }
            ));
        }
        Backend::Vmx => {
            let (vpids, flush, clear) = vmx::features();
            log::ok(format_args!(
                "Virtualization: Intel VT-x with extended page tables ({vpids} VPIDs{}{})",
                if flush { ", L1 cache flushes" } else { "" },
                if clear { ", buffer clearing" } else { "" }
            ));
        }
        Backend::VmxUnusable => log::warn(format_args!(
            "Virtualization: Intel VT-x found but unusable (too old or disabled by firmware)"
        )),
        Backend::SvmUnusable => log::warn(format_args!(
            "Virtualization: AMD-V found but unusable (no nested paging or disabled by firmware)"
        )),
        Backend::None => log::ok(format_args!("Virtualization: no hardware support")),
    }
}

pub fn backend() -> Backend {
    *BACKEND.lock()
}

/// Whether virtual machines can be made.
pub fn usable() -> bool {
    matches!(backend(), Backend::Svm | Backend::Vmx)
}

/// Turns hardware virtualization off, right before the machine restarts.
/// Call with interrupts off; no guest runs after it.
pub fn off() {
    vmx::off();
}

pub fn info() -> u64 {
    match backend() {
        Backend::Svm => {
            let (_, nrip, decode) = svm::features();
            INFO_SVM
                | INFO_USABLE
                | if nrip { INFO_NRIP } else { 0 }
                | if decode { INFO_DECODE_ASSISTS } else { 0 }
        }
        Backend::SvmUnusable => INFO_SVM,
        Backend::Vmx => INFO_VMX | INFO_USABLE | INFO_NRIP,
        Backend::VmxUnusable => INFO_VMX,
        Backend::None => 0,
    }
}

/// Highest guest-physical address a VM may map (exclusive): 512 GiB, the
/// first entry of the nested PML4.
pub const MAX_GPA: u64 = 1 << 39;

/// `vm_map` flags (low bits of the guest-physical address).
pub const MAP_READ_ONLY: u64 = 1 << 0;

/// MSRs the guest reads and writes directly, without an exit: they only
/// hold guest state, which the processor keeps in the VMCB (EFER, PAT as
/// the guest's PAT under nested paging) or which VMLOAD/VMSAVE switch with
/// the guest (the segment bases and the system call MSRs). A guest kernel
/// writes them all the time, and none of them reaches the host.
const GUEST_MSRS: &[u32] = &[
    0x174,       // SYSENTER_CS
    0x175,       // SYSENTER_ESP
    0x176,       // SYSENTER_EIP
    0x277,       // PAT
    0xc000_0080, // EFER
    0xc000_0081, // STAR
    0xc000_0082, // LSTAR
    0xc000_0083, // CSTAR
    0xc000_0084, // SFMASK
    0xc000_0100, // FS base
    0xc000_0101, // GS base
    0xc000_0102, // kernel GS base
];

/// EFER bits a guest may set: SCE, LME, LMA, NXE.
const EFER_GUEST_BITS: u64 = 1 | 1 << 8 | 1 << 10 | 1 << 11;

/// A guest-physical address space.
pub struct Vm {
    /// Root of the nested page tables (AMD-V: same format as host page
    /// tables; VT-x: extended page tables).
    npt_root: u64,
    /// Memory objects mapped into the guest: they stay alive with the VM.
    memory: SpinLock<Vec<Arc<crate::mm::memobj::MemoryObject>>>,
    /// I/O permission map (12 KiB) and MSR permission map (8 KiB): every
    /// port and MSR access exits, so the monitor sees them all. VT-x needs
    /// no I/O map (0) and a smaller MSR map (4 KiB).
    iopm: u64,
    msrpm: u64,
    /// How many virtual CPUs were made for it.
    cpus: AtomicUsize,
}

impl Vm {
    pub fn new() -> Option<Vm> {
        match backend() {
            Backend::Svm => {}
            Backend::Vmx => return Vm::new_vmx(),
            _ => return None,
        }
        let npt_root = frame::alloc_zeroed()?;
        let iopm = frame::alloc_contiguous_zeroed(3);
        let msrpm = frame::alloc_contiguous_zeroed(2);
        let (Some(iopm), Some(msrpm)) = (iopm, msrpm) else {
            // SAFETY: frames just allocated and not shared.
            unsafe {
                frame::free(npt_root);
                for (base, n) in [(iopm, 3), (msrpm, 2)] {
                    if let Some(b) = base {
                        for i in 0..n {
                            frame::free(b + i * PAGE_SIZE);
                        }
                    }
                }
            }
            return None;
        };
        // SAFETY: the maps are freshly allocated frames reached through the
        // direct map; setting every bit intercepts every port and MSR.
        unsafe {
            core::ptr::write_bytes(crate::mm::phys_to_virt(iopm) as *mut u8, 0xff, 3 * 4096);
            core::ptr::write_bytes(crate::mm::phys_to_virt(msrpm) as *mut u8, 0xff, 2 * 4096);
        }
        for &msr in GUEST_MSRS {
            svm::pass_msr(msrpm, msr);
        }
        Some(Vm {
            npt_root,
            memory: SpinLock::new(Vec::new()),
            iopm,
            msrpm,
            cpus: AtomicUsize::new(0),
        })
    }

    fn new_vmx() -> Option<Vm> {
        let npt_root = vmx::new_root()?;
        let Some(msrpm) = frame::alloc() else {
            // SAFETY: just allocated and not shared.
            unsafe { frame::free(npt_root) };
            return None;
        };
        // SAFETY: a frame just allocated, reached through the direct map;
        // setting every bit makes every MSR access exit.
        unsafe { core::ptr::write_bytes(crate::mm::phys_to_virt(msrpm) as *mut u8, 0xff, 4096) };
        for &msr in GUEST_MSRS {
            vmx::pass_msr(msrpm, msr);
        }
        Some(Vm {
            npt_root,
            memory: SpinLock::new(Vec::new()),
            iopm: 0,
            msrpm,
            cpus: AtomicUsize::new(0),
        })
    }

    /// Maps a whole memory object at guest-physical `gpa` (page-aligned).
    pub fn map(&self, obj: Arc<crate::mm::memobj::MemoryObject>, gpa: u64, flags: u64) -> bool {
        let size = obj.size();
        if !gpa.is_multiple_of(PAGE_SIZE) || gpa.checked_add(size).is_none_or(|end| end > MAX_GPA) {
            return false;
        }
        // Nested page table accesses count as user accesses (APM 15.25.5).
        let mut leaf = Flags::USER.union(Flags::SHARED);
        let writable = flags & MAP_READ_ONLY == 0;
        if writable {
            leaf = leaf.union(Flags::WRITABLE);
        }
        let mut done = 0;
        while done < size {
            let phys = obj.phys_at(done).expect("offset inside the object");
            let mapped = match backend() {
                Backend::Vmx => vmx::map(self.npt_root, gpa + done, phys, writable),
                _ => paging::map_in(self.npt_root, gpa + done, phys, leaf).is_ok(),
            };
            if !mapped {
                // Leave the pages mapped so far: the object stays referenced
                // below, so they never point to freed memory.
                self.memory.lock().push(obj);
                return false;
            }
            done += PAGE_SIZE;
        }
        self.memory.lock().push(obj);
        true
    }
}

impl Drop for Vm {
    fn drop(&mut self) {
        if backend() == Backend::Vmx {
            // SAFETY: no vCPU references the VM any more (each holds an
            // Arc); the tables' leaves stay with their memory objects.
            unsafe {
                vmx::free_root(self.npt_root);
                frame::free(self.msrpm);
            }
            return;
        }
        // SAFETY: no vCPU references the VM any more (each holds an Arc), so
        // the nested tables are not in use; leaf frames are marked shared
        // and stay with their memory objects.
        unsafe {
            paging::free_root(self.npt_root);
            for i in 0..3 {
                frame::free(self.iopm + i * PAGE_SIZE);
            }
            for i in 0..2 {
                frame::free(self.msrpm + i * PAGE_SIZE);
            }
        }
    }
}

/// Guest general-purpose registers in `vcpu_run`'s order: rax, rcx, rdx,
/// rbx, rsp, rbp, rsi, rdi, r8-r15 (rsp, and with AMD-V rax, live in the
/// VMCB or VMCS while the guest runs; the switch code ignores those slots).
#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct Gprs(pub [u64; 16]);

/// Number of 64-bit words in the run record shared with user space.
pub const RUN_WORDS: usize = 32;

/// Generic exit reasons (independent of SVM or VMX).
pub mod exit {
    pub const IO: u64 = 1;
    pub const MMIO: u64 = 2;
    pub const HLT: u64 = 3;
    pub const SHUTDOWN: u64 = 4;
    pub const CPUID: u64 = 5;
    pub const MSR_READ: u64 = 6;
    pub const MSR_WRITE: u64 = 7;
    pub const NOTIFIED: u64 = 8;
    pub const VMMCALL: u64 = 9;
    pub const INTERRUPT_WINDOW: u64 = 10;
    pub const FAILED: u64 = 0xfe;
    pub const UNKNOWN: u64 = 0xff;
}

/// Layout of the run record (word indices).
pub mod run {
    pub const GPRS: usize = 0;
    pub const RIP: usize = 16;
    pub const RFLAGS: usize = 17;
    pub const REASON: usize = 18;
    pub const INFO0: usize = 19;
    pub const INFO1: usize = 20;
    pub const INFO2: usize = 21;
    pub const HW_CODE: usize = 22;
    pub const NEXT_RIP: usize = 23;
    /// 16 instruction bytes (decode assists), words 24-25.
    pub const INSN: usize = 24;
    /// In: event to inject (bit 31 valid, bits 0-7 vector, 8-10 type, bit 11
    /// error code valid, error code in bits 32-63).
    pub const INJECT: usize = 26;
    /// In: request flags (bit 0: exit as soon as the guest can take an
    /// interrupt).
    pub const REQUEST: usize = 27;
    /// Out: host interrupts taken while the guest ran in this call.
    pub const HOST_INTERRUPTS: usize = 28;
    /// Out: guest interrupt flag and interrupt shadow (bit 0 IF, bit 1 shadow).
    pub const GUEST_INT_STATE: usize = 29;
}

/// Layout of the system state record of `vcpu_state` (word indices).
/// Segment registers take two words each: selector | attributes << 16 |
/// limit << 32, then the base. Attributes use the packed format of the
/// AMD64 VMCB (descriptor bits 40-47 in bits 0-7, bits 52-55 in 8-11).
pub mod state {
    pub const CR0: usize = 0;
    pub const CR2: usize = 1;
    pub const CR3: usize = 2;
    pub const CR4: usize = 3;
    pub const EFER: usize = 4;
    /// ES, CS, SS, DS, FS, GS, LDTR, TR: words 5-20.
    pub const SEGMENTS: usize = 5;
    pub const GDTR_BASE: usize = 21;
    pub const GDTR_LIMIT: usize = 22;
    pub const IDTR_BASE: usize = 23;
    pub const IDTR_LIMIT: usize = 24;
    pub const DR7: usize = 25;
    pub const PAT: usize = 26;
    pub const WORDS: usize = 32;
}

/// A virtual processor.
pub struct Vcpu {
    /// Keeps the VM (its nested tables and permission maps) alive.
    vm: Arc<Vm>,
    /// The frame of the VMCB (AMD-V) or VMCS (VT-x).
    vmcb: u64,
    /// Guest registers not kept there, and the guest x87/SSE state.
    /// Only touched by the thread that holds `running`.
    inner: core::cell::UnsafeCell<VcpuInner>,
    running: AtomicBool,
}

struct VcpuInner {
    gprs: Gprs,
    fpu: alloc::boxed::Box<crate::arch::fpu::FpuState>,
    /// Where the host's x87/SSE registers wait while the guest's are loaded.
    host_fpu: alloc::boxed::Box<crate::arch::fpu::FpuState>,
    /// The TLB tag (VT-x: the virtual processor ID).
    asid: svm::Asid,
    /// Only used with VT-x.
    vmx: vmx::Extra,
}

// SAFETY: `inner` is only accessed by the thread that set `running`.
unsafe impl Sync for Vcpu {}
// SAFETY: as above; the VMCB frame is owned by the vCPU.
unsafe impl Send for Vcpu {}

impl Vcpu {
    pub fn new(vm: Arc<Vm>) -> Option<Vcpu> {
        let vmcb = frame::alloc_zeroed()?;
        let mut extra = vmx::Extra::default();
        if backend() == Backend::Vmx {
            let Some(made) = vmx::init(vmcb, vm.npt_root, vm.msrpm) else {
                // SAFETY: just allocated; the VMCS was never loaded.
                unsafe { frame::free(vmcb) };
                return None;
            };
            extra = made;
        } else {
            svm::init_vmcb(vmcb, vm.npt_root, vm.iopm, vm.msrpm);
        }
        vm.cpus.fetch_add(1, Ordering::Relaxed);
        Some(Vcpu {
            vm,
            vmcb,
            inner: core::cell::UnsafeCell::new(VcpuInner {
                gprs: Gprs::default(),
                fpu: crate::arch::fpu::FpuState::new(),
                host_fpu: crate::arch::fpu::FpuState::new(),
                asid: svm::Asid::default(),
                vmx: extra,
            }),
            running: AtomicBool::new(false),
        })
    }

    /// Claims the vCPU for the calling thread.
    fn claim(&self) -> Option<VcpuGuard<'_>> {
        if self.running.swap(true, Ordering::Acquire) {
            return None;
        }
        Some(VcpuGuard(self))
    }

    /// Runs the guest until an exit the monitor must handle. `regs` is the
    /// run record (in: registers and requests; out: registers and exit).
    /// `stop` is polled after host interrupts: when it has pending bits the
    /// call returns with [`exit::NOTIFIED`].
    pub fn run(
        &self,
        regs: &mut [u64; RUN_WORDS],
        stop: Option<&crate::ipc::Notification>,
    ) -> Result<(), ()> {
        let guard = self.claim().ok_or(())?;
        // SAFETY: the guard gives this thread exclusive access.
        let inner = unsafe { &mut *guard.0.inner.get() };
        inner.gprs.0.copy_from_slice(&regs[run::GPRS..run::GPRS + 16]);
        let mut host_interrupts = 0;
        let shared = self.vm.cpus.load(Ordering::Relaxed) > 1;
        let run = if backend() == Backend::Vmx { vmx::run } else { svm::run };
        let outcome = run(self.vmcb, inner, regs, stop, shared, &mut host_interrupts);
        regs[run::GPRS..run::GPRS + 16].copy_from_slice(&inner.gprs.0);
        regs[run::HOST_INTERRUPTS] = host_interrupts;
        outcome
    }

    pub fn get_state(&self) -> Option<[u64; state::WORDS]> {
        let guard = self.claim()?;
        if backend() == Backend::Vmx {
            // SAFETY: the guard gives this thread exclusive access.
            return Some(vmx::get_state(self.vmcb, unsafe { &(*guard.0.inner.get()).vmx }));
        }
        Some(svm::get_state(self.vmcb))
    }

    pub fn set_state(&self, s: &[u64; state::WORDS]) -> bool {
        let Some(guard) = self.claim() else { return false };
        // SAFETY: the guard gives this thread exclusive access.
        let inner = unsafe { &mut *guard.0.inner.get() };
        inner.asid.forget();
        if backend() == Backend::Vmx {
            return vmx::set_state(self.vmcb, &mut inner.vmx, s);
        }
        svm::set_state(self.vmcb, s)
    }
}

struct VcpuGuard<'a>(&'a Vcpu);

impl Drop for VcpuGuard<'_> {
    fn drop(&mut self) {
        self.0.running.store(false, Ordering::Release);
    }
}

impl Drop for Vcpu {
    fn drop(&mut self) {
        if backend() == Backend::Vmx {
            vmx::drop_vcpu(self.vmcb, &self.inner.get_mut().vmx);
        }
        // SAFETY: the vCPU is gone, so nothing runs on its VMCB.
        unsafe { frame::free(self.vmcb) };
    }
}
