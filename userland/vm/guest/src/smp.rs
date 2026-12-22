//! The test of a machine with several processors: starts the others, sends
//! interrupts between them and takes one from the local APIC's timer, with
//! nothing but the local APIC (Intel SDM volume 3A, chapter 11).
//!
//! The monitor starts this guest's processors in 64-bit mode with the
//! first one's page tables (a real machine starts them in real mode).

use core::arch::{asm, global_asm, x86_64::__cpuid};
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

const APIC: u64 = 0xfee0_0000;
const ID: u64 = 0x20;
const EOI: u64 = 0xb0;
const SPURIOUS: u64 = 0xf0;
const COMMAND: u64 = 0x300;
const COMMAND_HIGH: u64 = 0x310;
const TIMER: u64 = 0x320;
const TIMER_COUNT: u64 = 0x380;
const TIMER_DIVIDE: u64 = 0x3e0;

/// "All but this processor" in the command register.
const OTHERS: u32 = 3 << 18;
const INIT: u32 = 5 << 8 | 1 << 14;
const STARTUP: u32 = 6 << 8;

const V_TIMER: u8 = 0x40;
const V_PING: u8 = 0x41;
const V_PONG: u8 = 0x42;
const V_STOP: u8 = 0x43;

/// Where the other processors start: a page below 1 MiB.
const START_PAGE: u64 = 0x8000;
const MAX: usize = 4;
const STACK: usize = 16384;
/// Additions each processor makes to `SHARED`.
const ADDITIONS: u32 = 20_000;

static ONLINE: AtomicU32 = AtomicU32::new(0);
static PONGS: AtomicU32 = AtomicU32::new(0);
static TICKS: AtomicU32 = AtomicU32::new(0);
static ADDED: AtomicU32 = AtomicU32::new(0);
static LOCK: AtomicBool = AtomicBool::new(false);
/// Changed without an atomic addition, only under `LOCK`.
static mut SHARED: u32 = 0;

#[repr(C, align(16))]
struct Stacks([[u8; STACK]; MAX]);
#[unsafe(no_mangle)]
static mut GUEST_STACKS: Stacks = Stacks([[0; STACK]; MAX]);
#[unsafe(no_mangle)]
static GUEST_NEXT_CPU: AtomicU32 = AtomicU32::new(1);

/// Null, 64-bit code and data.
static GDT: [u64; 3] = [0, 0x00af_9b00_0000_ffff, 0x00cf_9300_0000_ffff];
static mut IDT: [[u64; 2]; 256] = [[0; 2]; 256];

#[repr(C, packed)]
struct Pointer {
    limit: u16,
    base: u64,
}

// The code copied to START_PAGE: it only jumps to `guest_cpu_start`, which
// takes a stack of its own and calls `other`.
global_asm!(
    ".global guest_trampoline",
    ".global guest_trampoline_end",
    "guest_trampoline:",
    "movabs rax, offset guest_cpu_start",
    "jmp rax",
    "guest_trampoline_end:",
    "guest_cpu_start:",
    "mov eax, 1",
    "lock xadd [rip + GUEST_NEXT_CPU], eax",
    "cmp eax, {max}",
    "jae 2f",
    "inc eax",
    "imul rax, rax, {stack}",
    "lea rsp, [rip + GUEST_STACKS]",
    "add rsp, rax",
    "call {other}",
    "2: cli",
    "hlt",
    "jmp 2b",
    max = const MAX,
    stack = const STACK,
    other = sym other,
);

unsafe extern "C" {
    static guest_trampoline: u8;
    static guest_trampoline_end: u8;
}

// An interrupt handler for each vector used: saves the registers a C
// function may change, and calls `interrupt` with the vector.
global_asm!(
    ".macro entry name, vector",
    ".global \\name",
    "\\name:",
    "push rax",
    "push rcx",
    "push rdx",
    "push rsi",
    "push rdi",
    "push r8",
    "push r9",
    "push r10",
    "push r11",
    "mov edi, \\vector",
    "cld",
    "call {interrupt}",
    "pop r11",
    "pop r10",
    "pop r9",
    "pop r8",
    "pop rdi",
    "pop rsi",
    "pop rdx",
    "pop rcx",
    "pop rax",
    "iretq",
    ".endm",
    "entry guest_v_timer, 0x40",
    "entry guest_v_ping, 0x41",
    "entry guest_v_pong, 0x42",
    "entry guest_v_stop, 0x43",
    interrupt = sym interrupt,
);

unsafe extern "C" {
    fn guest_v_timer();
    fn guest_v_ping();
    fn guest_v_pong();
    fn guest_v_stop();
}

fn read(register: u64) -> u32 {
    // SAFETY: the local APIC's page is mapped (`guest::map_screen` in the
    // monitor maps the whole GiB) and its registers only affect the guest.
    unsafe { read_volatile((APIC + register) as *const u32) }
}

fn write(register: u64, v: u32) {
    // SAFETY: as for `read`.
    unsafe { write_volatile((APIC + register) as *mut u32, v) };
}

extern "C" fn interrupt(vector: u32) {
    match vector as u8 {
        V_TIMER => {
            TICKS.fetch_add(1, Ordering::SeqCst);
        }
        V_PING => {
            // Answer the first processor.
            write(COMMAND_HIGH, 0);
            write(COMMAND, V_PONG as u32);
        }
        V_PONG => {
            PONGS.fetch_add(1, Ordering::SeqCst);
        }
        V_STOP => super::halt(),
        _ => {}
    }
    write(EOI, 0);
}

/// Loads the descriptor tables and turns this processor's APIC on.
fn set_up() {
    let gdt = Pointer { limit: 23, base: &raw const GDT as u64 };
    let idt = Pointer { limit: 4095, base: &raw const IDT as u64 };
    // SAFETY: both tables are static and complete; the far return loads
    // the code segment the interrupt gates use.
    unsafe {
        asm!(
            "lgdt [{gdt}]",
            "lidt [{idt}]",
            "push 8",
            "lea {t}, [rip + 2f]",
            "push {t}",
            "retfq",
            "2:",
            "mov {t:e}, 16",
            "mov ss, {t:e}",
            "mov ds, {t:e}",
            "mov es, {t:e}",
            gdt = in(reg) &gdt,
            idt = in(reg) &idt,
            t = out(reg) _,
        );
    }
    write(SPURIOUS, 0x1ff);
}

fn enable_interrupts() {
    // SAFETY: the interrupt table is loaded (`set_up`).
    unsafe { asm!("sti", options(nomem, nostack)) };
}

/// Sleeps until an interrupt.
fn sleep() {
    // SAFETY: interrupts are on, so one ends the wait. STI delays them by
    // one instruction, so none is lost between the caller's check and HLT
    // only if the caller turned them off first (`wait_for`).
    unsafe { asm!("sti", "hlt", options(nomem, nostack)) };
}

/// Halts until `word` reaches `n`, which an interrupt handler counts.
fn wait_for(word: &AtomicU32, n: u32) {
    loop {
        // SAFETY: interrupts come back on right below.
        unsafe { asm!("cli", options(nomem, nostack)) };
        if word.load(Ordering::SeqCst) >= n {
            enable_interrupts();
            return;
        }
        sleep();
    }
}

/// Adds to `SHARED` in turns with the other processors.
fn add() {
    for _ in 0..ADDITIONS {
        while LOCK.swap(true, Ordering::Acquire) {
            core::hint::spin_loop();
        }
        // SAFETY: only read and written while holding LOCK.
        unsafe { write_volatile(&raw mut SHARED, read_volatile(&raw const SHARED) + 1) };
        LOCK.store(false, Ordering::Release);
    }
    ADDED.fetch_add(1, Ordering::SeqCst);
}

/// What the processors other than the first do.
extern "C" fn other() -> ! {
    set_up();
    enable_interrupts();
    ONLINE.fetch_add(1, Ordering::SeqCst);
    add();
    loop {
        sleep();
    }
}

/// Runs the test on the first processor, if the machine has APICs.
pub fn run() {
    if __cpuid(1).edx & 1 << 9 == 0 {
        return;
    }
    for (vector, handler) in [
        (V_TIMER, guest_v_timer as unsafe extern "C" fn()),
        (V_PING, guest_v_ping),
        (V_PONG, guest_v_pong),
        (V_STOP, guest_v_stop),
    ] {
        let at = handler as usize as u64;
        // An interrupt gate (AMD64 APM volume 2, 4.8.4) to segment 8.
        let low = at & 0xffff | 8 << 16 | 0x8e00 << 32 | (at >> 16 & 0xffff) << 48;
        // SAFETY: interrupts are off and the other processors not started.
        unsafe { IDT[vector as usize] = [low, at >> 32] };
    }
    set_up();
    // SAFETY: START_PAGE is free, identity-mapped memory below 1 MiB, and
    // the trampoline is shorter than a page.
    unsafe {
        let from = &raw const guest_trampoline;
        let len = (&raw const guest_trampoline_end).offset_from(from) as usize;
        core::ptr::copy_nonoverlapping(from, START_PAGE as *mut u8, len);
    }
    write(COMMAND, OTHERS | INIT);
    write(COMMAND, OTHERS | STARTUP | (START_PAGE >> 12) as u32);
    // They are all on their way: wait until no new one comes for a second.
    let mut online = 0;
    let mut end = super::rdtsc() + 10 * super::SECOND;
    while super::rdtsc() < end {
        let now = ONLINE.load(Ordering::SeqCst);
        if now != online {
            online = now;
            end = super::rdtsc() + super::SECOND;
        }
        core::hint::spin_loop();
    }
    println!("guest: {} processors, this one is number {}", online + 1, read(ID) >> 24);

    add();
    while ADDED.load(Ordering::SeqCst) < online + 1 {
        core::hint::spin_loop();
    }
    // SAFETY: every processor is done adding.
    let total = unsafe { read_volatile(&raw const SHARED) };
    let right = total == ADDITIONS * (online + 1);
    println!("guest: counted to {total} together: {}", if right { "right" } else { "WRONG" });

    enable_interrupts();
    write(COMMAND, OTHERS | V_PING as u32);
    wait_for(&PONGS, online);
    println!("guest: {online} processor(s) answered an interrupt");

    // Ten ticks of 10 ms (the monitor's timer runs at 100 MHz).
    let start = super::rdtsc();
    write(TIMER_DIVIDE, 0xb); // by 1
    write(TIMER, 1 << 17 | V_TIMER as u32);
    write(TIMER_COUNT, 1_000_000);
    wait_for(&TICKS, 10);
    write(TIMER_COUNT, 0);
    println!(
        "guest: 10 timer interrupts in {} million cycles",
        (super::rdtsc() - start) / 1_000_000
    );

    write(COMMAND, OTHERS | V_STOP as u32);
    // SAFETY: the rest of the guest runs without interrupts.
    unsafe { asm!("cli", options(nomem, nostack)) };
}
