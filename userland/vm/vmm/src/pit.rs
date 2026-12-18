//! The guest's timer: an 8254 programmable interval timer (ports
//! 0x40-0x43, channel 0 on IRQ 0) and the channel 2 gate and output bits
//! of port 0x61, written from the Intel 8254 data sheet.
//!
//! The counters run from the time-stamp counter, which the guest shares
//! with FoddiOS (no TSC offset), so the guest sees one consistent clock.
//! Channel 0's interrupts are produced when the monitor looks at the time
//! (before each guest entry and when a wake-up timer fires); periods that
//! went by unseen are merged into one interrupt, as an operating system
//! that keeps time with the TSC expects from a busy host.

/// The 8254's input clock.
const PIT_HZ: u128 = 1_193_182;

#[derive(Clone, Copy, Default)]
struct Channel {
    /// Initial count (1-65536); 0 while no count was written.
    reload: u32,
    mode: u8,
    /// 1 low byte, 2 high byte, 3 low then high.
    access: u8,
    write_high: bool,
    read_high: bool,
    low: u8,
    latched: Option<u16>,
    /// TSC when counting started.
    start: u64,
    gate: bool,
    /// Periods (modes 2, 3) or terminal counts (others) already signalled.
    signalled: u64,
}

pub struct Pit {
    tsc_hz: u64,
    channels: [Channel; 3],
    speaker: bool,
    refresh: bool,
}

impl Pit {
    pub fn new(tsc_hz: u64) -> Pit {
        let mut channels = [Channel::default(); 3];
        channels[0].gate = true;
        channels[1].gate = true;
        Pit { tsc_hz: tsc_hz.max(1), channels, speaker: false, refresh: false }
    }

    fn ticks(&self, c: &Channel, now: u64) -> u64 {
        (now.saturating_sub(c.start) as u128 * PIT_HZ / self.tsc_hz as u128) as u64
    }

    fn to_tsc(&self, ticks: u64) -> u64 {
        (ticks as u128 * self.tsc_hz as u128 / PIT_HZ) as u64
    }

    fn periodic(c: &Channel) -> bool {
        c.mode == 2 || c.mode == 3
    }

    fn count(&self, i: usize, now: u64) -> u16 {
        let c = &self.channels[i];
        if c.reload == 0 || !c.gate {
            return c.reload as u16;
        }
        let elapsed = self.ticks(c, now);
        let reload = c.reload as u64;
        if Self::periodic(c) {
            (reload - elapsed % reload) as u16
        } else {
            reload.wrapping_sub(elapsed) as u16
        }
    }

    /// The output of channel 2 (port 0x61 bit 5).
    fn out2(&self, now: u64) -> bool {
        let c = &self.channels[2];
        if c.reload == 0 || !c.gate {
            return c.mode != 0;
        }
        let elapsed = self.ticks(c, now);
        let reload = c.reload as u64;
        match c.mode {
            0 | 1 => elapsed >= reload,
            3 => elapsed % reload < reload.div_ceil(2),
            _ => true,
        }
    }

    /// True when channel 0 produced an interrupt since the last call.
    pub fn poll(&mut self, now: u64) -> bool {
        let c = self.channels[0];
        if c.reload == 0 {
            return false;
        }
        let elapsed = self.ticks(&c, now);
        let done = if Self::periodic(&c) {
            elapsed / c.reload as u64
        } else {
            (elapsed >= c.reload as u64) as u64
        };
        if done > c.signalled {
            self.channels[0].signalled = done;
            return true;
        }
        false
    }

    /// When channel 0 interrupts next (TSC), if it will.
    pub fn deadline(&self) -> Option<u64> {
        let c = &self.channels[0];
        if c.reload == 0 || (!Self::periodic(c) && c.signalled > 0) {
            return None;
        }
        Some(c.start + self.to_tsc((c.signalled + 1) * c.reload as u64))
    }

    pub fn read(&mut self, port: u16, now: u64) -> u8 {
        match port {
            0x40..=0x42 => {
                let i = (port - 0x40) as usize;
                let value = self.channels[i].latched.unwrap_or_else(|| self.count(i, now));
                let c = &mut self.channels[i];
                let high = match c.access {
                    2 => true,
                    3 => {
                        c.read_high = !c.read_high;
                        !c.read_high
                    }
                    _ => false,
                };
                if c.access != 3 || !c.read_high {
                    c.latched = None;
                }
                if high { (value >> 8) as u8 } else { value as u8 }
            }
            0x61 => {
                // Bit 4 toggles like the DRAM refresh signal some delay
                // loops watch.
                self.refresh = !self.refresh;
                self.channels[2].gate as u8
                    | (self.speaker as u8) << 1
                    | (self.refresh as u8) << 4
                    | (self.out2(now) as u8) << 5
            }
            _ => 0xff,
        }
    }

    pub fn write(&mut self, port: u16, v: u8, now: u64) {
        match port {
            0x40..=0x42 => {
                let c = &mut self.channels[(port - 0x40) as usize];
                let value = match c.access {
                    1 => v as u32,
                    2 => (v as u32) << 8,
                    _ => {
                        if !c.write_high {
                            c.low = v;
                            c.write_high = true;
                            return;
                        }
                        c.write_high = false;
                        c.low as u32 | (v as u32) << 8
                    }
                };
                c.reload = if value == 0 { 0x10000 } else { value };
                c.start = now;
                c.signalled = 0;
            }
            0x43 => {
                let select = v >> 6;
                if select == 3 {
                    // Read-back: bit 5 clear latches the selected counts.
                    if v & 0x20 == 0 {
                        for i in 0..3 {
                            if v & (2 << i) != 0 {
                                self.channels[i].latched = Some(self.count(i, now));
                            }
                        }
                    }
                    return;
                }
                let i = select as usize;
                let access = (v >> 4) & 3;
                if access == 0 {
                    if self.channels[i].latched.is_none() {
                        self.channels[i].latched = Some(self.count(i, now));
                        self.channels[i].read_high = false;
                    }
                    return;
                }
                let mode = (v >> 1) & 7;
                let c = &mut self.channels[i];
                c.mode = if mode > 5 { mode - 4 } else { mode };
                c.access = access;
                c.write_high = false;
                c.read_high = false;
                c.latched = None;
                c.reload = 0;
                c.signalled = 0;
            }
            0x61 => {
                let gate = v & 1 != 0;
                let c = &mut self.channels[2];
                if gate && !c.gate {
                    c.start = now;
                }
                c.gate = gate;
                self.speaker = v & 2 != 0;
            }
            _ => {}
        }
    }
}
