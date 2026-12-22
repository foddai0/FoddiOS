//! The interrupt controllers of a machine with several processors: a local
//! APIC for each one (Intel SDM volume 3A, chapter 11; AMD64 APM volume 2,
//! chapter 16) and an I/O APIC with 24 inputs (Intel 82093AA data sheet).
//!
//! Local APICs are in xAPIC mode at 0xfee00000, the I/O APIC at 0xfec00000.
//! The PICs stay connected to the first processor's LINT0, as on a PC
//! ("virtual wire" mode), until the guest masks it. Not emulated: x2APIC,
//! the TSC-deadline timer, arbitration, error interrupts.

pub const LOCAL: u64 = 0xfee0_0000;
pub const IO: u64 = 0xfec0_0000;
pub const MAX: usize = libfoddi::vmsvc::MAX_CPUS as usize;
/// The clock of the local timers.
const TIMER_HZ: u128 = 100_000_000;

const MASKED: u32 = 1 << 16;
const PERIODIC: u32 = 1 << 17;
const SOFTWARE_ENABLED: u32 = 1 << 8;

// Delivery modes.
const FIXED: u32 = 0;
const LOWEST: u32 = 1;
const NMI: u32 = 4;
const INIT: u32 = 5;
const STARTUP: u32 = 6;
const EXTINT: u32 = 7;

/// Indices in `Local::lvt`: timer, thermal, performance, LINT0, LINT1, error.
const TIMER: usize = 0;
const LINT0: usize = 3;

/// Bits by vector.
type Vectors = [u32; 8];

fn highest(v: &Vectors) -> Option<u8> {
    (0..8).rev().find(|&i| v[i] != 0).map(|i| (i as u32 * 32 + 31 - v[i].leading_zeros()) as u8)
}

fn set(v: &mut Vectors, n: u8, on: bool) {
    let bit = 1 << (n % 32);
    if on {
        v[n as usize / 32] |= bit;
    } else {
        v[n as usize / 32] &= !bit;
    }
}

fn get(v: &Vectors, n: u8) -> bool {
    v[n as usize / 32] >> (n % 32) & 1 != 0
}

/// What another processor asked this one to do.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Start {
    /// Nothing: it runs.
    Running,
    /// INIT: it waits for a start-up interrupt.
    Waiting,
    /// Start-up: begin at this page number.
    At(u8),
}

#[derive(Clone, Copy)]
pub struct Local {
    id: u8,
    spurious: u32,
    task_priority: u32,
    logical: u32,
    format: u32,
    command: [u32; 2],
    lvt: [u32; 6],
    requested: Vectors,
    in_service: Vectors,
    level: Vectors,
    initial: u32,
    divide: u32,
    /// TSC when the timer was started, 0 while it is stopped.
    started: u64,
    /// Periods already signalled.
    signalled: u64,
    pub nmi: bool,
    pub start: Start,
}

impl Local {
    fn new(id: u8) -> Local {
        let mut lvt = [MASKED; 6];
        if id == 0 {
            // As a firmware leaves the first processor: PICs on LINT0, NMI
            // on LINT1.
            lvt[LINT0] = EXTINT << 8;
            lvt[4] = NMI << 8;
        }
        Local {
            id,
            spurious: if id == 0 { SOFTWARE_ENABLED | 0xff } else { 0xff },
            task_priority: 0,
            logical: 0,
            format: u32::MAX,
            command: [0; 2],
            lvt,
            requested: [0; 8],
            in_service: [0; 8],
            level: [0; 8],
            initial: 0,
            divide: 0,
            started: 0,
            signalled: 0,
            nmi: false,
            start: if id == 0 { Start::Running } else { Start::Waiting },
        }
    }

    /// Whether the PICs' interrupts reach this processor.
    pub fn takes_pic(&self) -> bool {
        self.id == 0
            && (self.spurious & SOFTWARE_ENABLED == 0
                || self.lvt[LINT0] & (MASKED | 0x700) == EXTINT << 8)
    }

    fn priority(&self) -> u8 {
        let busy = highest(&self.in_service).unwrap_or(0) & 0xf0;
        (self.task_priority as u8).max(busy)
    }

    /// The interrupt the processor would take now.
    pub fn pending(&self) -> Option<u8> {
        if self.spurious & SOFTWARE_ENABLED == 0 {
            return None;
        }
        highest(&self.requested).filter(|v| v >> 4 > self.priority() >> 4)
    }

    /// Hands interrupt `v` (from `pending`) to the processor.
    pub fn accept(&mut self, v: u8) {
        set(&mut self.requested, v, false);
        set(&mut self.in_service, v, true);
    }

    fn request(&mut self, v: u8, level: bool) {
        set(&mut self.requested, v, true);
        set(&mut self.level, v, level);
    }

    fn divisor(&self) -> u128 {
        let d = self.divide & 3 | self.divide >> 1 & 4;
        if d == 7 { 1 } else { 2 << d }
    }

    /// TSC ticks of `count` timer ticks.
    fn tsc_ticks(&self, count: u64, tsc_hz: u64) -> u64 {
        (count as u128 * self.divisor() * tsc_hz as u128 / TIMER_HZ) as u64
    }

    fn elapsed(&self, now: u64, tsc_hz: u64) -> u64 {
        let tsc = now.saturating_sub(self.started) as u128;
        (tsc * TIMER_HZ / (tsc_hz as u128 * self.divisor())) as u64
    }

    fn count(&self, now: u64, tsc_hz: u64) -> u32 {
        if self.started == 0 || self.initial == 0 {
            return 0;
        }
        let (initial, elapsed) = (self.initial as u64, self.elapsed(now, tsc_hz));
        if self.lvt[TIMER] & PERIODIC != 0 {
            (initial - elapsed % initial) as u32
        } else {
            initial.saturating_sub(elapsed) as u32
        }
    }

    /// Requests the timer's interrupt when it is due. Periods that went by
    /// unseen are merged into one, as with the PIT.
    pub fn poll_timer(&mut self, now: u64, tsc_hz: u64) {
        if self.started == 0 || self.initial == 0 {
            return;
        }
        let periods = self.elapsed(now, tsc_hz) / self.initial as u64;
        if periods <= self.signalled {
            return;
        }
        self.signalled = periods;
        if self.lvt[TIMER] & PERIODIC == 0 {
            self.started = 0;
        }
        if self.lvt[TIMER] & MASKED == 0 {
            self.request(self.lvt[TIMER] as u8, false);
        }
    }

    /// When the timer's next interrupt is due, in TSC ticks.
    pub fn deadline(&self, tsc_hz: u64) -> Option<u64> {
        if self.started == 0 || self.initial == 0 || self.lvt[TIMER] & MASKED != 0 {
            return None;
        }
        let ticks = (self.signalled + 1) * self.initial as u64;
        Some(self.started + self.tsc_ticks(ticks, tsc_hz) + 1)
    }
}

/// An input of the I/O APIC: its redirection entry and its line.
#[derive(Clone, Copy)]
struct Input {
    entry: u64,
    high: bool,
}

const ENTRY_LEVEL: u64 = 1 << 15;
const ENTRY_REMOTE_IRR: u64 = 1 << 14;
const ENTRY_PENDING: u64 = 1 << 12;
const ENTRY_MASKED: u64 = 1 << 16;

pub struct Apics {
    pub local: [Local; MAX],
    pub cpus: usize,
    inputs: [Input; 24],
    select: u8,
    io_id: u32,
    tsc_hz: u64,
    /// Processors with something new to look at (bits by number).
    kicks: u32,
}

impl Apics {
    pub fn new(cpus: usize, tsc_hz: u64) -> Apics {
        Apics {
            local: core::array::from_fn(|i| Local::new(i as u8)),
            cpus: cpus.clamp(1, MAX),
            inputs: [Input { entry: ENTRY_MASKED, high: false }; 24],
            select: 0,
            io_id: 0,
            tsc_hz: tsc_hz.max(1),
            kicks: 0,
        }
    }

    /// Whether the machine has APICs at all: with one processor it only
    /// has the PICs.
    pub fn present(&self) -> bool {
        self.cpus > 1
    }

    pub fn take_kicks(&mut self) -> u32 {
        core::mem::take(&mut self.kicks)
    }

    /// The processors (bits by number) that destination `dest` names.
    fn targets(&self, dest: u8, logical: bool) -> u32 {
        (0..self.cpus)
            .filter(|&i| {
                let l = &self.local[i];
                if !logical {
                    return dest == 0xff || dest == l.id;
                }
                let mine = (l.logical >> 24) as u8;
                if l.format >> 28 == 0xf {
                    mine & dest != 0
                } else {
                    // Clusters: the high half names one (15: all).
                    (dest >> 4 == 0xf || dest >> 4 == mine >> 4) && mine & dest & 0xf != 0
                }
            })
            .fold(0, |set, i| set | 1 << i)
    }

    fn deliver(&mut self, targets: u32, mode: u32, vector: u8, level: bool) {
        let targets = match mode {
            // Lowest priority: any one of them; take the least busy.
            LOWEST => (0..self.cpus)
                .filter(|&i| targets >> i & 1 != 0)
                .min_by_key(|&i| self.local[i].priority())
                .map_or(0, |i| 1 << i),
            _ => targets,
        };
        for i in (0..self.cpus).filter(|&i| targets >> i & 1 != 0) {
            let l = &mut self.local[i];
            match mode {
                FIXED | LOWEST if vector >= 16 => l.request(vector, level),
                NMI => l.nmi = true,
                INIT => {
                    let id = l.id;
                    *l = Local { start: Start::Waiting, spurious: 0xff, ..Local::new(id) };
                }
                STARTUP if l.start == Start::Waiting => l.start = Start::At(vector),
                _ => continue,
            }
            self.kicks |= 1 << i;
        }
    }

    pub fn read_local(&self, cpu: usize, offset: u32, now: u64) -> u32 {
        let l = &self.local[cpu];
        let word = |v: &Vectors| v[(offset >> 4 & 7) as usize];
        match offset & 0xff0 {
            0x020 => (l.id as u32) << 24,
            0x030 => 0x0005_0014, // integrated, six local vectors
            0x080 => l.task_priority,
            0x0a0 => l.priority() as u32,
            0x0d0 => l.logical,
            0x0e0 => l.format,
            0x0f0 => l.spurious,
            0x100..=0x170 => word(&l.in_service),
            0x180..=0x1f0 => word(&l.level),
            0x200..=0x270 => word(&l.requested),
            0x300 => l.command[0],
            0x310 => l.command[1],
            o @ 0x320..=0x370 => l.lvt[((o - 0x320) >> 4) as usize],
            0x380 => l.initial,
            0x390 => l.count(now, self.tsc_hz),
            0x3e0 => l.divide,
            _ => 0,
        }
    }

    pub fn write_local(&mut self, cpu: usize, offset: u32, v: u32, now: u64) {
        let l = &mut self.local[cpu];
        match offset & 0xff0 {
            0x080 => l.task_priority = v & 0xff,
            0x0b0 => {
                if let Some(vector) = highest(&l.in_service) {
                    set(&mut l.in_service, vector, false);
                    if get(&l.level, vector) {
                        self.end_level(vector);
                    }
                }
            }
            0x0d0 => l.logical = v & 0xff00_0000,
            0x0e0 => l.format = v | 0x0fff_ffff,
            0x0f0 => {
                l.spurious = v & 0x1ff;
                if v & SOFTWARE_ENABLED == 0 {
                    l.lvt.iter_mut().for_each(|e| *e |= MASKED);
                }
            }
            0x300 => {
                l.command[0] = v & !(1 << 12); // sent at once
                self.send(cpu, v);
            }
            0x310 => l.command[1] = v & 0xff00_0000,
            o @ 0x320..=0x370 => {
                let off = l.spurious & SOFTWARE_ENABLED == 0;
                l.lvt[((o - 0x320) >> 4) as usize] = v & 0x3_a7ff | if off { MASKED } else { 0 };
            }
            0x380 => {
                l.initial = v;
                l.started = if v == 0 { 0 } else { now.max(1) };
                l.signalled = 0;
            }
            0x3e0 => l.divide = v & 0xb,
            _ => {}
        }
    }

    /// An interprocessor interrupt: the low half of `cpu`'s command
    /// register was written.
    fn send(&mut self, cpu: usize, v: u32) {
        let mode = v >> 8 & 7;
        // The de-assert half of an INIT does nothing on these processors.
        if mode == INIT && v & 1 << 14 == 0 {
            return;
        }
        let all = (1 << self.cpus) - 1;
        let targets = match v >> 18 & 3 {
            0 => self.targets((self.local[cpu].command[1] >> 24) as u8, v & 1 << 11 != 0),
            1 => 1 << cpu,
            2 => all,
            _ => all & !(1 << cpu),
        };
        self.deliver(targets, mode, v as u8, false);
    }

    /// The I/O APIC's register window: `offset` 0 selects, 0x10 is data.
    pub fn read_io(&self, offset: u32) -> u32 {
        match (offset, self.select) {
            (0, s) => s as u32,
            (0x10, 0 | 2) => self.io_id,
            (0x10, 1) => 0x0017_0011, // 24 inputs, version 0x11
            (0x10, s @ 0x10..=0x3f) => {
                (self.inputs[(s as usize - 0x10) / 2].entry >> (32 * (s as u32 & 1))) as u32
            }
            _ => 0,
        }
    }

    pub fn write_io(&mut self, offset: u32, v: u32) {
        match (offset, self.select) {
            (0, _) => self.select = v as u8,
            (0x10, 0) => self.io_id = v & 0x0f00_0000,
            (0x10, s @ 0x10..=0x3f) => {
                let i = (s as usize - 0x10) / 2;
                let e = &mut self.inputs[i].entry;
                if s & 1 == 0 {
                    let kept = ENTRY_REMOTE_IRR | ENTRY_PENDING;
                    *e = *e & (0xffff_ffff << 32 | kept) | v as u64 & 0x1_ffff & !kept;
                    if *e & ENTRY_LEVEL == 0 {
                        *e &= !ENTRY_REMOTE_IRR;
                    }
                } else {
                    *e = *e & 0xffff_ffff | (v as u64) << 32;
                }
                self.check_level(i);
            }
            _ => {}
        }
    }

    fn fire(&mut self, i: usize) {
        let e = self.inputs[i].entry;
        let targets = self.targets((e >> 56) as u8, e >> 11 & 1 != 0);
        self.deliver(targets, e as u32 >> 8 & 7, e as u8, e & ENTRY_LEVEL != 0);
    }

    /// Sends a level-triggered input's interrupt if its line is high and
    /// the last one was handled.
    fn check_level(&mut self, i: usize) {
        let Input { entry, high } = self.inputs[i];
        if high && entry & (ENTRY_LEVEL | ENTRY_MASKED | ENTRY_REMOTE_IRR) == ENTRY_LEVEL {
            self.inputs[i].entry |= ENTRY_REMOTE_IRR;
            self.fire(i);
        }
    }

    /// Input `i`'s line is active or not.
    pub fn set_line(&mut self, i: usize, high: bool) {
        let rising = high && !self.inputs[i].high;
        self.inputs[i].high = high;
        if self.inputs[i].entry & ENTRY_LEVEL != 0 {
            self.check_level(i);
        } else if rising && self.inputs[i].entry & ENTRY_MASKED == 0 {
            self.fire(i);
        }
    }

    pub fn pulse(&mut self, i: usize) {
        self.set_line(i, true);
        self.set_line(i, false);
    }

    /// A processor finished level-triggered interrupt `vector`.
    fn end_level(&mut self, vector: u8) {
        for i in 0..self.inputs.len() {
            let e = &mut self.inputs[i].entry;
            if *e as u8 == vector && *e & ENTRY_REMOTE_IRR != 0 {
                *e &= !ENTRY_REMOTE_IRR;
                self.check_level(i);
            }
        }
    }
}
