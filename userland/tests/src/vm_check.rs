//! A minimal virtual machine monitor that checks the hypervisor core
//! (boot image `vmtest`, ADR-0015). Handle 0: the hypervisor capability.
//!
//! It runs two tiny guests in one VM with 2 MiB of memory:
//! 1. a 32-bit guest with paging that prints a message on its serial port
//!    (port 0x3f8, one exit per character) and halts;
//! 2. a 64-bit guest, entered directly in long mode with its own page
//!    tables, that writes to a device register (an MMIO exit the monitor
//!    decodes), prints on the serial port, asks CPUID (answered by the
//!    monitor), spins long enough for host timer interrupts to arrive, and
//!    halts.
//!
//! 3. a 64-bit guest that single-steps one instruction: its debug
//!    exception, which the kernel intercepts, must come back to it;
//! 4. with Intel VT-x, a real-mode guest that changes the CR0 bits of which
//!    it only has a copy.
//!
//! It also checks that a notification stops a running guest and that an
//! inconsistent guest state fails cleanly instead of harming the host.
//!
//! The first three use paging: QEMU before 9.2 does not apply nested paging to
//! guests that run without paging (real mode), so such guests cannot be
//! checked under the QEMU of the CI (see ADR-0015).

#![no_std]
#![no_main]

use libfoddi::ipc::{self, Handle};
use libfoddi::vm::{self, Run, Segment, exit, reg, seg};
use libfoddi::{println, syscall};

libfoddi::entry!(main);

const HYPERVISOR: Handle = 0;
/// Where the monitor maps the guest's memory in its own address space.
const GUEST_RAM_AT: u64 = 0x10_0000_0000;
const GUEST_RAM: u64 = 2 << 20;
const SERIAL: u64 = 0x3f8;
/// The 64-bit guest's device register (not backed by memory: MMIO).
const DEVICE_REG: u64 = 0x3fe0_0000;

/// 32-bit code at 0x1000: print the string at 0x1100, then HLT.
const PROTECTED_MODE_CODE: &[u8] = &[
    0xba, 0xf8, 0x03, 0x00, 0x00, // mov edx, 0x3f8
    0xbe, 0x00, 0x11, 0x00, 0x00, // mov esi, 0x1100
    0xac, // l: lodsb
    0x84, 0xc0, // test al, al
    0x74, 0x03, // jz done
    0xee, // out dx, al
    0xeb, 0xf8, // jmp l
    0xf4, // done: hlt
];
const MESSAGE: &[u8] = b"Hello from a virtual machine\0";

/// Iterations of the 64-bit guest's busy loop.
const SPIN: u32 = 40_000_000;

fn long_mode_code() -> [u8; 37] {
    let n = SPIN.to_le_bytes();
    [
        0xbf, 0x00, 0x00, 0xe0, 0x3f, // mov edi, 0x3fe00000
        0xb8, 0xcd, 0xab, 0x34, 0x12, // mov eax, 0x1234abcd
        0x89, 0x07, // mov [rdi], eax          (MMIO write)
        0x66, 0xba, 0xf8, 0x03, // mov dx, 0x3f8
        0xb0, b'O', 0xee, // mov al, 'O'; out dx, al
        0x31, 0xc0, // xor eax, eax
        0x0f, 0xa2, // cpuid
        0x66, 0xba, 0xf8, 0x03, // mov dx, 0x3f8 (cpuid wrote edx)
        0x88, 0xd8, // mov al, bl
        0xee, // out dx, al
        0xb9, n[0], n[1], n[2], n[3], // mov ecx, SPIN
        0xff, 0xc9, // dec ecx  (then jnz, hlt below)
    ]
}
const LONG_MODE_TAIL: &[u8] = &[0x75, 0xfc, 0xf4]; // jnz dec; hlt

/// 64-bit code at 0x3000: load the IDT, set the trap flag for one
/// instruction. The HLT is only reached without a debug exception.
const STEP_CODE: &[u8] = &[
    0x0f, 0x01, 0x1c, 0x25, 0x00, 0x31, 0x00, 0x00, // lidt [0x3100]
    0x68, 0x02, 0x01, 0x00, 0x00, // push 0x102 (TF)
    0x9d, // popfq
    0x90, // nop
    0xf4, // hlt
];
/// Its debug exception handler at 0x3080: print DR6.BS as a digit.
const STEP_HANDLER: &[u8] = &[
    0x0f, 0x21, 0xf0, // mov rax, dr6
    0xc1, 0xe8, 0x0e, // shr eax, 14
    0x24, 0x01, // and al, 1
    0x04, b'0', // add al, '0'
    0x66, 0xba, 0xf8, 0x03, // mov dx, 0x3f8
    0xee, // out dx, al
    0xf4, // hlt
];
const STEP_HANDLER_AT: u64 = 0x3080;

/// Real-mode code at 0x4000: print 'R', set CR0.CD, NW and NE, read them
/// back and print 'Y' if they are all there.
const REAL_MODE_CODE: &[u8] = &[
    0xba, 0xf8, 0x03, // mov dx, 0x3f8
    0xb0, b'R', 0xee, // mov al, 'R'; out dx, al
    0x0f, 0x20, 0xc0, // mov eax, cr0
    0x66, 0x0d, 0x20, 0x00, 0x00, 0x60, // or eax, 0x60000020
    0x0f, 0x22, 0xc0, // mov cr0, eax
    0x0f, 0x20, 0xc1, // mov ecx, cr0
    0x66, 0x39, 0xc8, // cmp eax, ecx
    0xb0, b'N', // mov al, 'N'
    0x75, 0x02, // jne +2
    0xb0, b'Y', // mov al, 'Y'
    0xee, 0xf4, // out dx, al; hlt
];

fn check(ok: bool, what: &str) -> bool {
    if ok {
        println!("vm-check: ok: {what}");
    } else {
        println!("vm-check: FAILED: {what}");
    }
    ok
}

fn ram() -> &'static mut [u8] {
    // SAFETY: the guest memory object is mapped at GUEST_RAM_AT for the
    // whole life of the program; the guest only runs inside vcpu_run, so
    // the monitor and the guest never touch it at the same time.
    unsafe { core::slice::from_raw_parts_mut(GUEST_RAM_AT as *mut u8, GUEST_RAM as usize) }
}

/// Runs a vCPU until HLT, handling serial output, CPUID and the device
/// register. Returns the serial output, the device writes and the host
/// interrupts seen.
struct Outcome {
    serial: [u8; 64],
    serial_len: usize,
    device_writes: u32,
    device_value: u32,
    host_interrupts: u64,
    end: u64,
}

fn run_until_halt(vcpu: Handle, run: &mut Run) -> Outcome {
    let mut out = Outcome {
        serial: [0; 64],
        serial_len: 0,
        device_writes: 0,
        device_value: 0,
        host_interrupts: 0,
        end: 0,
    };
    for _ in 0..1000 {
        if let Err(e) = vm::vcpu_run(vcpu, run, None) {
            println!("vm-check: vcpu_run failed ({e})");
            out.end = exit::FAILED;
            return out;
        }
        out.host_interrupts += run.host_interrupts;
        match run.reason {
            exit::IO => {
                let port = run.info[0] & 0xffff;
                let is_in = run.info[0] >> 24 & 1 != 0;
                if port == SERIAL && !is_in && out.serial_len < out.serial.len() {
                    out.serial[out.serial_len] = run.gprs[reg::RAX] as u8;
                    out.serial_len += 1;
                }
                run.rip = run.next_rip;
            }
            exit::MMIO => {
                // Decode the one instruction this guest uses for MMIO,
                // `mov [rdi], eax` (89 07), from guest memory (the guest's
                // addresses are identity-mapped).
                let rip = run.rip as usize;
                let write = run.info[1] & 2 != 0;
                if run.info[0] == DEVICE_REG && write && ram()[rip..rip + 2] == [0x89, 0x07] {
                    out.device_writes += 1;
                    out.device_value = run.gprs[reg::RAX] as u32;
                    run.rip += 2;
                } else {
                    println!(
                        "vm-check: unexpected MMIO at {:#x} (rip {:#x})",
                        run.info[0], run.rip
                    );
                    out.end = exit::MMIO;
                    return out;
                }
            }
            exit::CPUID => {
                // Vendor "FoddiOS VM  " for leaf 0.
                run.gprs[reg::RAX] = 0;
                run.gprs[reg::RBX] = u32::from_le_bytes(*b"Fodd") as u64;
                run.gprs[reg::RDX] = u32::from_le_bytes(*b"iOS ") as u64;
                run.gprs[reg::RCX] = u32::from_le_bytes(*b"VM  ") as u64;
                run.rip = if run.next_rip != 0 { run.next_rip } else { run.rip + 2 };
            }
            reason => {
                if reason != exit::HLT {
                    println!(
                        "vm-check: exit {reason} (hardware code {:#x}, info {:#x} {:#x}) at rip {:#x}",
                        run.hw_code, run.info[0], run.info[1], run.rip
                    );
                }
                out.end = reason;
                return out;
            }
        }
    }
    out
}

fn main() -> i32 {
    let info = vm::hv_info();
    println!(
        "vm-check: hardware: SVM {}, VMX {}, usable {}, next-RIP {}, decode assists {}",
        info & vm::INFO_SVM != 0,
        info & vm::INFO_VMX != 0,
        info & vm::INFO_USABLE != 0,
        info & vm::INFO_NRIP != 0,
        info & vm::INFO_DECODE_ASSISTS != 0
    );
    if info & vm::INFO_USABLE == 0 {
        println!("vm-check: FAILED: no usable hardware virtualization");
        return 1;
    }
    let mut all_ok = true;
    all_ok &=
        check(vm::vm_create(HYPERVISOR + 7).is_err(), "no VM without the hypervisor capability");

    let vmh = vm::vm_create(HYPERVISOR).expect("vm_create");
    let mem = ipc::mem_create(GUEST_RAM).expect("mem_create");
    ipc::mem_map(mem, GUEST_RAM_AT).expect("mem_map");
    vm::vm_map(vmh, mem, 0, 0).expect("vm_map");
    all_ok &= check(vm::vm_map(vmh, mem, 0x1001, 0).is_err(), "unaligned guest address refused");

    // Guest 1: 32-bit protected mode, one 4 MiB page (page directory at
    // 0x20000) identity-mapping the start of memory.
    let ram = ram();
    ram[0x1000..0x1000 + PROTECTED_MODE_CODE.len()].copy_from_slice(PROTECTED_MODE_CODE);
    ram[0x1100..0x1100 + MESSAGE.len()].copy_from_slice(MESSAGE);
    ram[0x20000..0x20004].copy_from_slice(&0x83u32.to_le_bytes());
    let cpu0 = vm::vcpu_create(vmh).expect("vcpu_create");
    let mut s = vm::vcpu_get_state(cpu0).expect("vcpu_get_state");
    all_ok &= check(s.segments[seg::CS].base == 0xffff_0000, "reset state: CS base FFFF0000");
    s.cr0 = 0x8000_0011; // PG, ET, PE
    s.cr3 = 0x20000;
    s.cr4 = 0x10; // PSE
    s.segments[seg::CS] = Segment::new(0x08, 0xc9b, 0xffff_ffff, 0);
    for i in [seg::DS, seg::ES, seg::SS, seg::FS, seg::GS] {
        s.segments[i] = Segment::new(0x10, 0xc93, 0xffff_ffff, 0);
    }
    s.segments[seg::TR] = Segment::new(0x18, 0x8b, 0x67, 0);
    vm::vcpu_set_state(cpu0, &s).expect("vcpu_set_state");
    let mut run = Run { rip: 0x1000, rflags: 2, ..Run::default() };
    let out = run_until_halt(cpu0, &mut run);
    let text = core::str::from_utf8(&out.serial[..out.serial_len]).unwrap_or("?");
    println!("vm-check: 32-bit guest says: {text}");
    all_ok &= check(out.end == exit::HLT, "32-bit guest halted");
    all_ok &= check(text == "Hello from a virtual machine", "32-bit guest printed its message");

    // Guest 2: 64-bit long mode. Page tables at 0x10000: PML4 -> PDPT ->
    // one page directory of 2 MiB pages identity-mapping the first GiB.
    let put = |ram: &mut [u8], at: usize, v: u64| ram[at..at + 8].copy_from_slice(&v.to_le_bytes());
    put(ram, 0x10000, 0x11000 | 3);
    put(ram, 0x11000, 0x12000 | 3);
    for i in 0..512u64 {
        put(ram, 0x12000 + 8 * i as usize, (i << 21) | 0x83);
    }
    let code = long_mode_code();
    ram[0x2000..0x2000 + code.len()].copy_from_slice(&code);
    ram[0x2000 + code.len()..0x2000 + code.len() + LONG_MODE_TAIL.len()]
        .copy_from_slice(LONG_MODE_TAIL);
    let cpu1 = vm::vcpu_create(vmh).expect("vcpu_create");
    let mut s = vm::vcpu_get_state(cpu1).expect("vcpu_get_state");
    s.cr0 = 0x8001_0031; // PG, WP, NE, ET, PE
    s.cr3 = 0x10000;
    s.cr4 = 0x20; // PAE
    s.efer = 0x500; // LME, LMA
    s.segments[seg::CS] = Segment::new(0x08, 0xa9b, 0xffff_ffff, 0); // 64-bit code
    for i in [seg::DS, seg::ES, seg::SS, seg::FS, seg::GS] {
        s.segments[i] = Segment::new(0x10, 0xc93, 0xffff_ffff, 0);
    }
    s.segments[seg::TR] = Segment::new(0x18, 0x8b, 0x67, 0);
    s.segments[seg::LDTR] = Segment::new(0, 0x82, 0, 0);
    vm::vcpu_set_state(cpu1, &s).expect("vcpu_set_state");

    // First a run with a pending stop notification: it must come back
    // early, at the first host interrupt.
    let stop = ipc::notify_create().expect("notify_create");
    ipc::notify_signal(stop, 0x4).expect("notify_signal");
    let mut run = Run { rip: 0x2000, rflags: 2, ..Run::default() };
    run.gprs[reg::RSP] = 0x8000;
    vm::vcpu_run(cpu1, &mut run, Some(stop)).expect("vcpu_run");
    // The first exit is the MMIO write; handle it and run with the stop
    // notification until the guest is interrupted in its loop.
    let mut notified = false;
    let mut serial = [0u8; 4];
    let mut serial_len = 0;
    for _ in 0..10 {
        match run.reason {
            exit::NOTIFIED => {
                notified = run.info[0] == 0x4;
                break;
            }
            exit::MMIO => run.rip += 2,
            exit::IO => {
                if serial_len < serial.len() {
                    serial[serial_len] = run.gprs[reg::RAX] as u8;
                    serial_len += 1;
                }
                run.rip = run.next_rip;
            }
            exit::CPUID => {
                run.gprs[reg::RBX] = u32::from_le_bytes(*b"Fodd") as u64;
                run.rip += 2;
            }
            _ => break,
        }
        vm::vcpu_run(cpu1, &mut run, Some(stop)).expect("vcpu_run");
    }
    all_ok &= check(notified, "a notification stops a running guest");
    let _ = &serial[..serial_len];

    // Then run the same guest from the start to its HLT.
    vm::vcpu_set_state(cpu1, &s).expect("vcpu_set_state");
    let mut run = Run { rip: 0x2000, rflags: 2, ..Run::default() };
    run.gprs[reg::RSP] = 0x8000;
    let start = syscall::uptime_ms();
    let out = run_until_halt(cpu1, &mut run);
    let ms = syscall::uptime_ms() - start;
    let text = core::str::from_utf8(&out.serial[..out.serial_len]).unwrap_or("?");
    println!(
        "vm-check: 64-bit guest: serial \"{text}\", device register {:#x}, {SPIN} loop iterations in {ms} ms with {} host interrupts",
        out.device_value, out.host_interrupts
    );
    all_ok &= check(out.end == exit::HLT, "64-bit guest halted");
    all_ok &= check(text == "OF", "64-bit guest printed 'O' and the CPUID vendor's first letter");
    all_ok &= check(
        out.device_writes == 1 && out.device_value == 0x1234_abcd,
        "64-bit guest wrote its device register (MMIO)",
    );
    all_ok &= check(out.host_interrupts > 0, "host timer interrupts kept running during the guest");
    all_ok &= check(run.gprs[reg::RCX] == 0, "guest registers came back (rcx counted down to 0)");

    // Guest 3: the same page tables, a GDT and an IDT of its own.
    ram[0x3000..0x3000 + STEP_CODE.len()].copy_from_slice(STEP_CODE);
    let handler = STEP_HANDLER_AT as usize;
    ram[handler..handler + STEP_HANDLER.len()].copy_from_slice(STEP_HANDLER);
    ram[0x3100..0x3102].copy_from_slice(&0x1fu16.to_le_bytes()); // two gates
    put(ram, 0x3102, 0x3200);
    put(ram, 0x3210, 0x8e00 << 32 | 0x08 << 16 | STEP_HANDLER_AT);
    put(ram, 0x3218, 0);
    put(ram, 0x3300, 0);
    put(ram, 0x3308, 0x00af_9b00_0000_ffff); // 64-bit code
    let mut step = s;
    step.gdtr_base = 0x3300;
    step.gdtr_limit = 0xf;
    vm::vcpu_set_state(cpu1, &step).expect("vcpu_set_state");
    let mut run = Run { rip: 0x3000, rflags: 2, ..Run::default() };
    run.gprs[reg::RSP] = 0x8000;
    let out = run_until_halt(cpu1, &mut run);
    all_ok &= check(
        out.end == exit::HLT && &out.serial[..out.serial_len] == b"1",
        "a debug exception goes to the guest's handler",
    );

    if info & vm::INFO_VMX != 0 {
        ram[0x4000..0x4000 + REAL_MODE_CODE.len()].copy_from_slice(REAL_MODE_CODE);
        let cpu2 = vm::vcpu_create(vmh).expect("vcpu_create");
        let mut real = vm::vcpu_get_state(cpu2).expect("vcpu_get_state");
        real.segments[seg::CS] = Segment::new(0x400, 0x9b, 0xffff, 0x4000);
        real.cr0 &= !(0b11 << 29);
        vm::vcpu_set_state(cpu2, &real).expect("vcpu_set_state");
        let mut run = Run { rflags: 2, ..Run::default() };
        let out = run_until_halt(cpu2, &mut run);
        let cr0 = vm::vcpu_get_state(cpu2).expect("vcpu_get_state").cr0;
        all_ok &= check(
            out.end == exit::HLT && &out.serial[..out.serial_len] == b"RY",
            "a real-mode guest changes CR0 and reads it back",
        );
        all_ok &= check(cr0 == 0x6000_0030, "the monitor sees the CR0 the guest wrote");
    }

    // An impossible state (CR0.NW without CR0.CD) must fail the entry.
    let mut bad = s;
    bad.cr0 |= 1 << 29;
    vm::vcpu_set_state(cpu1, &bad).expect("vcpu_set_state");
    let mut run = Run { rip: 0x2000, rflags: 2, ..Run::default() };
    vm::vcpu_run(cpu1, &mut run, None).expect("vcpu_run");
    if run.reason != exit::FAILED {
        println!("vm-check: inconsistent state gave exit {} ({:#x})", run.reason, run.hw_code);
    }
    all_ok &= check(run.reason == exit::FAILED, "an inconsistent guest state is refused");

    if all_ok {
        println!("vm-check: all virtualization checks passed");
        0
    } else {
        println!("vm-check: some virtualization checks FAILED");
        1
    }
}
