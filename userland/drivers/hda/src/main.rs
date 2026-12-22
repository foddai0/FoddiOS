//! Driver for Intel High Definition Audio controllers, written from
//! Intel's public "High Definition Audio Specification" (revision 1.0a):
//! the controller's registers, the command ring (CORB) and response ring
//! (RIRB), the codec verbs and parameters, and the stream descriptors with
//! their buffer descriptor lists. QEMU emulates the ICH6 and ICH9
//! controllers (`intel-hda`, `ich9-intel-hda`) with its `hda-output`,
//! `hda-duplex` and `hda-micro` codecs; real boards have the same
//! controller interface and codecs from Realtek, Conexant, IDT and others.
//!
//! The driver resets the controller, finds the codecs, and in each
//! codec's audio function group looks for paths from output converters to
//! output pins (line out, speaker, headphones, HDMI and DisplayPort) and
//! from input pins (line in, microphone) to input converters, through
//! mixers and selectors if there are any (`foddi_sound::codec`). It powers
//! the path in use up, unmutes it and picks the connections. It then runs
//! one output and one input stream in the device format of
//! `libfoddi::audio` (48 kHz, 16-bit, stereo), each over a cyclic buffer
//! split into parts of about 10 ms.
//!
//! The card interrupts after every part (ADR-0090); the driver then
//! follows its position and signals audiod, which mixes the next part. A
//! slower timer watches over it while a stream runs, and drives the
//! streams alone when no interrupt arrives. When nothing is queued for a
//! while the output stream stops, so an idle machine does not wake up for
//! sound. Pins that sense their plug send an event when it comes or goes:
//! the driver then moves to the best output and input, unless the user
//! chose one.
//!
//! Capabilities: 0 = the registers (BAR0, device memory), 1 = the sound
//! endpoint to serve (receive right), 2 = the interrupt, if start argument
//! 2 is not `IRQ_NONE`. Start arguments: 0 = the size of the register
//! window, 1 = the PCI vendor and device id (for the log), 2 = the
//! interrupt's kind (`device::IRQ_*`).

#![no_std]
#![no_main]

use core::ptr::{read_volatile, write_bytes, write_volatile};
use core::sync::atomic::{Ordering, fence};
use foddi_sound::codec::{
    self, Codec, Kind, MAX_CONN, MAX_PORTS, MAX_WIDGETS, Path, Port, W_INPUT, W_OUTPUT, W_PIN,
    W_SELECTOR, Widget,
};
use libfoddi::audio;
use libfoddi::device::{DeviceIrq, IRQ_NONE};
use libfoddi::fs::Clients;
use libfoddi::ipc::{self, Handle, Message, NO_CAP, NOTIFICATION};
use libfoddi::println;
use libfoddi::syscall::{self, EINVAL, EIO, ENODEV};

libfoddi::entry!(main);

const REGS: Handle = 0;
const ENDPOINT: Handle = 1;
const IRQ: Handle = 2;

const REGS_ADDR: u64 = 0x1000_0000;
const DMA_ADDR: u64 = 0x1100_0000;
const CLIENTS_BASE: u64 = 0x2000_0000;

// Global registers.
const GCAP: usize = 0x00;
const GCTL: usize = 0x08;
const STATESTS: usize = 0x0e;
const INTCTL: usize = 0x20;
const INTSTS: usize = 0x24;
const CORBLBASE: usize = 0x40;
const CORBUBASE: usize = 0x44;
const CORBWP: usize = 0x48;
const CORBRP: usize = 0x4a;
const CORBCTL: usize = 0x4c;
const CORBSIZE: usize = 0x4e;
const RIRBLBASE: usize = 0x50;
const RIRBUBASE: usize = 0x54;
const RIRBWP: usize = 0x58;
const RINTCNT: usize = 0x5a;
const RIRBCTL: usize = 0x5c;
const RIRBSTS: usize = 0x5d;
const RIRBSIZE: usize = 0x5e;

// Stream descriptor registers, from the descriptor's base.
const SD_BASE: usize = 0x80;
const SD_SIZE: usize = 0x20;
const SD_CTL: usize = 0x00;
const SD_CTL_STREAM: usize = 0x02;
const SD_STS: usize = 0x03;
const SD_LPIB: usize = 0x04;
const SD_CBL: usize = 0x08;
const SD_LVI: usize = 0x0c;
const SD_FMT: usize = 0x12;
const SD_BDPL: usize = 0x18;
const SD_BDPU: usize = 0x1c;

const CTL_SRST: u8 = 1 << 0;
const CTL_RUN: u8 = 1 << 1;
/// Interrupt on completion of a part.
const CTL_IOCE: u8 = 1 << 2;
/// Interrupt control and status: any interrupt, controller interrupts
/// (the response ring).
const INT_GLOBAL: u32 = 1 << 31;
const INT_CONTROLLER: u32 = 1 << 30;
/// GCTL: accept unsolicited responses (jack events).
const GCTL_UNSOL: u32 = 1 << 8;

// Verbs (12-bit ones take an 8-bit payload, 4-bit ones a 16-bit one).
const GET_PARAMETER: u32 = 0xf00;
const GET_CONNECTION_ENTRY: u32 = 0xf02;
const GET_CONFIG_DEFAULT: u32 = 0xf1c;
const SET_CONNECTION_SELECT: u32 = 0x701;
const SET_POWER_STATE: u32 = 0x705;
const SET_STREAM_CHANNEL: u32 = 0x706;
const SET_PIN_CONTROL: u32 = 0x707;
const SET_UNSOLICITED: u32 = 0x708;
const GET_PIN_SENSE: u32 = 0xf09;
const SET_PIN_SENSE: u32 = 0x709;
const SET_EAPD: u32 = 0x70c;
const SET_DIGITAL: u32 = 0x70d;
const SET_CHANNEL_COUNT: u32 = 0x72d;
const SET_INFOFRAME_INDEX: u32 = 0x730;
const SET_INFOFRAME_DATA: u32 = 0x731;
const SET_INFOFRAME_SEND: u32 = 0x732;
const SET_FORMAT: u32 = 0x2;
const SET_AMP: u32 = 0x3;

// Parameters.
const P_VENDOR: u32 = 0x00;
const P_NODE_COUNT: u32 = 0x04;
const P_GROUP_TYPE: u32 = 0x05;
const P_WIDGET_CAPS: u32 = 0x09;
const P_PIN_CAPS: u32 = 0x0c;
const P_IN_AMP: u32 = 0x0d;
const P_CONN_LEN: u32 = 0x0e;
const P_OUT_AMP: u32 = 0x12;

/// 48 kHz, 16 bits, 2 channels (stream format: base 48 kHz, multiple and
/// divisor 1, bits per sample 001, channels - 1).
const FORMAT: u16 = 0x0011;
/// Stream tags (1-15) the converters listen to.
const OUT_TAG: u8 = 1;
const IN_TAG: u8 = 2;

// The DMA region.
const CORB_OFF: usize = 0x0000;
const RIRB_OFF: usize = 0x0400;
const OUT_BDL_OFF: usize = 0x0c00;
const IN_BDL_OFF: usize = 0x0e00;
const OUT_RING_OFF: usize = 0x1000;
const OUT_RING: usize = 64 * 1024;
const IN_RING_OFF: usize = OUT_RING_OFF + OUT_RING;
const IN_RING: usize = 32 * 1024;
const DMA_SIZE: usize = IN_RING_OFF + IN_RING;
/// Bytes in each part of the cyclic buffers: one buffer descriptor list
/// entry and one interrupt, every 10.7 ms.
const PART: usize = 2048;
/// Bytes kept free between what the card fetched and what we write: the
/// card reads a little ahead of its position (its FIFO).
const GUARD: usize = 4096;
/// The output stream stops after this long with nothing queued.
const IDLE_MS: u64 = 500;

const POLL: u64 = 1 << 1;
/// The interrupt.
const EVENT_IRQ: u64 = 1 << 2;
/// A plug came or went a moment ago (its contacts have settled).
const JACKS: u64 = 1 << 3;
const JACKS_MS: u64 = 200;
/// The slowest poll of a running stream: well inside the input ring's
/// 170 ms, so its position is never lost.
const MAX_POLL_MS: u64 = 80;
/// Without interrupts the plugs are looked at this often while a stream
/// runs.
const JACK_POLL_MS: u64 = 1000;

struct Hda {
    regs: *mut u8,
    dma: *mut u8,
    dma_phys: u64,
    input_streams: usize,
    corb_entries: usize,
    rirb_entries: usize,
    rirb_read: usize,
    /// The interrupts are on.
    irq: bool,
    /// The codec read last.
    codec: Codec,
    afg_amp_in: u32,
    afg_amp_out: u32,
    /// Where sound can leave and enter, over all codecs, the one of each
    /// in use and the one the user chose (0: none).
    outs: [Option<Port>; MAX_PORTS],
    ins: [Option<Port>; MAX_PORTS],
    out: Option<usize>,
    input: Option<usize>,
    want_out: u32,
    want_in: u32,
    codec_id: u32,
    /// Each codec's vendor and device id.
    vendors: [u32; 16],
    /// A jack event arrived (possibly while waiting for an answer).
    jack_event: bool,
    jacks_checked: u64,
    // Output stream: absolute byte counts since the driver started.
    playing: bool,
    written: u64,
    played: u64,
    /// The absolute position of ring offset 0 in the current run.
    out_base: u64,
    out_lpib: u32,
    idle_since: u64,
    // Input stream.
    capturing: bool,
    captured: u64,
    taken: u64,
    in_base: u64,
    in_lpib: u32,
}

impl Hda {
    fn r8(&self, reg: usize) -> u8 {
        // SAFETY: `reg` is a register offset inside the mapped BAR0 window.
        unsafe { read_volatile(self.regs.add(reg)) }
    }
    fn r16(&self, reg: usize) -> u16 {
        // SAFETY: as in `r8`.
        unsafe { read_volatile(self.regs.add(reg) as *const u16) }
    }
    fn r32(&self, reg: usize) -> u32 {
        // SAFETY: as in `r8`.
        unsafe { read_volatile(self.regs.add(reg) as *const u32) }
    }
    fn w8(&self, reg: usize, v: u8) {
        // SAFETY: as in `r8`.
        unsafe { write_volatile(self.regs.add(reg), v) }
    }
    fn w16(&self, reg: usize, v: u16) {
        // SAFETY: as in `r8`.
        unsafe { write_volatile(self.regs.add(reg) as *mut u16, v) }
    }
    fn w32(&self, reg: usize, v: u32) {
        // SAFETY: as in `r8`.
        unsafe { write_volatile(self.regs.add(reg) as *mut u32, v) }
    }

    fn wait(&self, mut done: impl FnMut(&Hda) -> bool, ms: u64) -> bool {
        let start = syscall::uptime_ms();
        while !done(self) {
            if syscall::uptime_ms() - start > ms {
                return false;
            }
            syscall::yield_now();
        }
        true
    }

    /// Resets the controller and starts the command and response rings.
    /// Returns the codecs that answered (STATESTS bits).
    fn init() -> Result<(Hda, u16), i64> {
        let mem = ipc::mem_create_dma(DMA_SIZE as u64)?;
        ipc::mem_map(mem, DMA_ADDR)?;
        let dma_phys = ipc::mem_phys(mem, 0)?;
        let mut hda = Hda {
            regs: REGS_ADDR as *mut u8,
            dma: DMA_ADDR as *mut u8,
            dma_phys,
            input_streams: 0,
            corb_entries: 0,
            rirb_entries: 0,
            rirb_read: 0,
            irq: false,
            codec: Codec::EMPTY,
            afg_amp_in: 0,
            afg_amp_out: 0,
            outs: [None; MAX_PORTS],
            ins: [None; MAX_PORTS],
            out: None,
            input: None,
            want_out: 0,
            want_in: 0,
            codec_id: 0,
            vendors: [0; 16],
            jack_event: false,
            jacks_checked: 0,
            playing: false,
            written: 0,
            played: 0,
            out_base: 0,
            out_lpib: 0,
            idle_since: 0,
            capturing: false,
            captured: 0,
            taken: 0,
            in_base: 0,
            in_lpib: 0,
        };
        let gcap = hda.r16(GCAP);
        if dma_phys >> 32 != 0 && gcap & 1 == 0 {
            println!("hda: the controller cannot reach memory above 4 GiB");
            return Err(EIO);
        }
        hda.input_streams = (gcap >> 8 & 0xf) as usize;
        let output_streams = (gcap >> 12 & 0xf) as usize;
        if output_streams == 0 {
            println!("hda: the controller has no output stream");
            return Err(ENODEV);
        }
        // Into reset and out again (CRST is bit 0 of GCTL).
        hda.w32(GCTL, hda.r32(GCTL) & !1);
        if !hda.wait(|h| h.r32(GCTL) & 1 == 0, 100) {
            println!("hda: the controller did not enter reset");
            return Err(EIO);
        }
        syscall::sleep_ms(1);
        hda.w32(GCTL, hda.r32(GCTL) | 1);
        if !hda.wait(|h| h.r32(GCTL) & 1 != 0, 100) {
            println!("hda: the controller did not leave reset");
            return Err(EIO);
        }
        // Codecs report themselves within 521 us of the reset's end.
        syscall::sleep_ms(2);
        let codecs = hda.r16(STATESTS) & 0x7fff;
        hda.w16(STATESTS, codecs);
        // Interrupts stay off until everything is set up.
        hda.w32(INTCTL, 0);

        // The command ring: stop it, pick the largest size, reset the
        // read pointer, start it.
        hda.w8(CORBCTL, 0);
        hda.wait(|h| h.r8(CORBCTL) & 2 == 0, 10);
        let caps = hda.r8(CORBSIZE) >> 4;
        let (sel, n) = ring_size(caps);
        hda.w8(CORBSIZE, (hda.r8(CORBSIZE) & !3) | sel);
        hda.corb_entries = n;
        let corb = dma_phys + CORB_OFF as u64;
        hda.w32(CORBLBASE, corb as u32);
        hda.w32(CORBUBASE, (corb >> 32) as u32);
        hda.w16(CORBRP, 1 << 15);
        // Controllers differ in whether the reset bit reads back as set.
        hda.wait(|h| h.r16(CORBRP) & 1 << 15 != 0, 5);
        hda.w16(CORBRP, 0);
        hda.wait(|h| h.r16(CORBRP) & 1 << 15 == 0, 5);
        hda.w16(CORBWP, 0);
        // The response ring.
        hda.w8(RIRBCTL, 0);
        hda.wait(|h| h.r8(RIRBCTL) & 2 == 0, 10);
        let caps = hda.r8(RIRBSIZE) >> 4;
        let (sel, n) = ring_size(caps);
        hda.w8(RIRBSIZE, (hda.r8(RIRBSIZE) & !3) | sel);
        hda.rirb_entries = n;
        let rirb = dma_phys + RIRB_OFF as u64;
        hda.w32(RIRBLBASE, rirb as u32);
        hda.w32(RIRBUBASE, (rirb >> 32) as u32);
        hda.w16(RIRBWP, 1 << 15);
        hda.rirb_read = 0;
        // A response count of 0 means 256: the controller may hold
        // commands back once that many answers wait (RIRBSTS clears it).
        hda.w16(RINTCNT, 0xff);
        hda.w8(RIRBSTS, 0x05);
        hda.w8(CORBCTL, 2);
        hda.w8(RIRBCTL, 2);
        hda.wait(|h| h.r8(CORBCTL) & 2 != 0 && h.r8(RIRBCTL) & 2 != 0, 10);
        Ok((hda, codecs))
    }

    /// Sends one verb and waits for its answer.
    fn command(&mut self, cad: u8, nid: u8, verb: u32) -> Option<u32> {
        let cmd = (cad as u32) << 28 | (nid as u32) << 20 | verb & 0xf_ffff;
        let wp = (self.r16(CORBWP) as usize & 0xff) % self.corb_entries;
        let next = (wp + 1) % self.corb_entries;
        // SAFETY: entry `next` lies in the command ring.
        unsafe { write_volatile((self.dma.add(CORB_OFF) as *mut u32).add(next), cmd) };
        fence(Ordering::SeqCst);
        self.w16(CORBWP, next as u16);
        let start = syscall::uptime_ms();
        loop {
            while let Some((resp, ex)) = self.response() {
                if ex & 0xf == cad as u32 {
                    return Some(resp);
                }
            }
            if syscall::uptime_ms() - start > 50 {
                return None;
            }
            syscall::yield_now();
        }
    }

    /// The next answer in the response ring and its flags. Unsolicited
    /// ones (jack events) are only noted.
    fn response(&mut self) -> Option<(u32, u32)> {
        loop {
            let wp = (self.r16(RIRBWP) as usize & 0xff) % self.rirb_entries;
            if self.rirb_read == wp {
                return None;
            }
            self.rirb_read = (self.rirb_read + 1) % self.rirb_entries;
            fence(Ordering::SeqCst);
            // SAFETY: entry `rirb_read` lies in the response ring.
            let (resp, ex) = unsafe {
                let e = (self.dma.add(RIRB_OFF) as *const u32).add(2 * self.rirb_read);
                (read_volatile(e), read_volatile(e.add(1)))
            };
            self.w8(RIRBSTS, 0x05);
            if ex & 1 << 4 != 0 {
                self.jack_event = true;
                continue;
            }
            return Some((resp, ex));
        }
    }

    fn verb(&mut self, cad: u8, nid: u8, verb: u32, payload: u32) -> Option<u32> {
        self.command(cad, nid, verb << 8 | (payload & 0xff))
    }

    fn verb16(&mut self, cad: u8, nid: u8, verb: u32, payload: u16) -> Option<u32> {
        self.command(cad, nid, verb << 16 | payload as u32)
    }

    fn param(&mut self, cad: u8, nid: u8, p: u32) -> u32 {
        self.verb(cad, nid, GET_PARAMETER, p).unwrap_or(0)
    }

    /// Reads the widgets of codec `cad`'s audio function group. Returns
    /// false when it has none.
    fn read_codec(&mut self, cad: u8) -> bool {
        let count = self.param(cad, 0, P_NODE_COUNT);
        let (first, n) = ((count >> 16 & 0xff) as u8, (count & 0xff) as u8);
        let Some(afg) = (first..first.saturating_add(n))
            .find(|&nid| self.param(cad, nid, P_GROUP_TYPE) & 0xff == 1)
        else {
            return false;
        };
        let _ = self.verb(cad, afg, SET_POWER_STATE, 0);
        self.afg_amp_in = self.param(cad, afg, P_IN_AMP);
        self.afg_amp_out = self.param(cad, afg, P_OUT_AMP);
        let count = self.param(cad, afg, P_NODE_COUNT);
        let (first, n) = ((count >> 16 & 0xff) as u8, (count & 0xff) as u8);
        self.codec.cad = cad;
        self.codec.count = 0;
        for nid in first..first.saturating_add(n) {
            if self.codec.count == MAX_WIDGETS {
                break;
            }
            let caps = self.param(cad, nid, P_WIDGET_CAPS);
            let mut w = Widget { nid, caps, ..Widget::EMPTY };
            if w.kind() == W_PIN {
                w.pin_caps = self.param(cad, nid, P_PIN_CAPS);
                w.config = self.verb(cad, nid, GET_CONFIG_DEFAULT, 0).unwrap_or(0);
            }
            if caps & 1 << 8 != 0 {
                let len = self.param(cad, nid, P_CONN_LEN);
                let long = len & 0x80 != 0;
                let len = (len & 0x7f) as usize;
                let per = if long { 2 } else { 4 };
                let mut i = 0;
                while i < len.min(MAX_CONN) {
                    let v = self.verb(cad, nid, GET_CONNECTION_ENTRY, i as u32).unwrap_or(0);
                    for k in 0..per {
                        if i + k < len.min(MAX_CONN) {
                            // Ranges (bit 7 / 15 of an entry) are rare;
                            // their end node is taken alone.
                            w.conn[i + k] = if long {
                                (v >> (16 * k) & 0xff) as u8
                            } else {
                                (v >> (8 * k) & 0x7f) as u8
                            };
                        }
                    }
                    i += per;
                }
                w.conn_len = len.min(MAX_CONN) as u8;
            }
            self.codec.push(w);
        }
        true
    }

    /// Powers up, unmutes and connects every node of `path`; `output` is
    /// the direction of the sound.
    fn configure(&mut self, path: &Path, output: bool) {
        let cad = path.cad;
        for i in 0..path.len {
            let nid = path.nodes[i];
            let Some(w) = self.codec.widget(nid).copied() else { continue };
            if w.caps & 1 << 10 != 0 {
                let _ = self.verb(cad, nid, SET_POWER_STATE, 0);
            }
            // Which input of this node the path uses (the last node of a
            // path has none).
            let input = (i + 1 < path.len).then_some(path.index[i]);
            if let Some(index) = input {
                let kind = w.kind();
                if (kind == W_SELECTOR || kind == W_PIN || kind == W_INPUT) && w.conn_len > 1 {
                    let _ = self.verb(cad, nid, SET_CONNECTION_SELECT, index as u32);
                }
            }
            // Amplifiers: output amp at 0 dB unmuted, the used input's amp
            // too (both channels: bits 13 and 12).
            if w.caps & 1 << 2 != 0 {
                let gain = self.amp_gain_for(cad, &w, true);
                let _ = self.verb16(cad, nid, SET_AMP, 1 << 15 | 3 << 12 | gain);
            }
            if w.caps & 1 << 1 != 0 {
                let gain = self.amp_gain_for(cad, &w, false);
                let index = input.unwrap_or(0) as u16;
                let _ = self.verb16(cad, nid, SET_AMP, 1 << 14 | 3 << 12 | index << 8 | gain);
            }
            match w.kind() {
                W_PIN if output => {
                    // Output enable, plus the headphone amplifier on
                    // headphone jacks.
                    let hp = w.headphone_amp() && w.device() == 2;
                    let _ = self.verb(cad, nid, SET_PIN_CONTROL, 0x40 | if hp { 0x80 } else { 0 });
                    if w.eapd() {
                        let _ = self.verb(cad, nid, SET_EAPD, 0x02);
                    }
                }
                W_PIN => {
                    // Input enable; a microphone gets its bias voltage.
                    let bias = if w.device() == 0xa { w.mic_bias() } else { 0 };
                    let _ = self.verb(cad, nid, SET_PIN_CONTROL, 0x20 | bias);
                }
                W_OUTPUT | W_INPUT => {
                    let tag = if output { OUT_TAG } else { IN_TAG };
                    let _ = self.verb(cad, nid, SET_STREAM_CHANNEL, (tag as u32) << 4);
                    let _ = self.verb16(cad, nid, SET_FORMAT, FORMAT);
                    if output && w.digital() {
                        let _ = self.verb(cad, nid, SET_DIGITAL, 1);
                        let _ = self.verb(cad, nid, SET_CHANNEL_COUNT, 1);
                    }
                }
                _ => {}
            }
        }
    }

    /// The 0 dB step of an amplifier (its offset), from the widget's own
    /// capabilities or the function group's.
    fn amp_gain_for(&mut self, cad: u8, w: &Widget, output: bool) -> u16 {
        let caps = if w.caps & 1 << 3 != 0 {
            self.param(cad, w.nid, if output { P_OUT_AMP } else { P_IN_AMP })
        } else if output {
            self.afg_amp_out
        } else {
            self.afg_amp_in
        };
        (caps & 0x7f) as u16
    }

    /// The ports of a direction, the one in use and the user's choice.
    fn ports(&self, output: bool) -> (&[Option<Port>; MAX_PORTS], Option<usize>, u32) {
        if output {
            (&self.outs, self.out, self.want_out)
        } else {
            (&self.ins, self.input, self.want_in)
        }
    }

    /// Asks every pin that can tell whether something is plugged in.
    fn sense(&mut self) {
        for output in [true, false] {
            for i in 0..MAX_PORTS {
                let Some(port) = self.ports(output).0[i].filter(|p| p.detects) else { continue };
                let (cad, nid) = (port.path.cad, port.pin());
                // Some pins measure only when told to.
                let _ = self.verb(cad, nid, SET_PIN_SENSE, 0);
                let sense = self.verb(cad, nid, GET_PIN_SENSE, 0).unwrap_or(0);
                let plugged = sense & 1 << 31 != 0;
                if plugged != port.plugged {
                    println!(
                        "hda: codec {cad}: {} on pin {nid} {}",
                        port.kind.name(),
                        if plugged { "plugged in" } else { "empty" }
                    );
                }
                let list = if output { &mut self.outs } else { &mut self.ins };
                list[i] = Some(Port { plugged, ..port });
            }
        }
        self.jacks_checked = syscall::uptime_ms();
    }

    /// Moves each direction to the port it should use now. Returns
    /// whether one changed.
    fn choose_ports(&mut self) -> bool {
        let mut changed = false;
        for output in [true, false] {
            let (ports, now, wanted) = self.ports(output);
            let ports = *ports;
            let next = codec::choose(&ports, wanted);
            if next == now {
                continue;
            }
            changed = true;
            if let Some(old) = now.and_then(|i| ports[i]) {
                self.release(&old, output);
            }
            if output {
                self.out = next;
            } else {
                self.input = next;
            }
            if let Some(port) = next.and_then(|i| ports[i]) {
                self.read_codec(port.path.cad);
                self.configure(&port.path, output);
                if port.kind == Kind::Display {
                    self.send_infoframe(&port);
                }
                if output || self.codec_id == 0 {
                    self.codec_id = self.vendors[port.path.cad as usize & 15];
                }
                let (cad, last, first) = (port.path.cad, port.path.last(), port.path.nodes[0]);
                if output {
                    println!(
                        "hda: codec {cad}: output path pin {first} -> converter {last} ({} nodes), {}",
                        port.path.len,
                        port.kind.name()
                    );
                } else {
                    println!(
                        "hda: codec {cad}: input path pin {last} -> converter {first} ({} nodes), {}",
                        port.path.len,
                        port.kind.name()
                    );
                }
            }
        }
        changed
    }

    /// Silences a port that is no longer used: its pin off, its converter
    /// off the stream.
    fn release(&mut self, port: &Port, output: bool) {
        let cad = port.path.cad;
        let converter = if output { port.path.last() } else { port.path.nodes[0] };
        let _ = self.verb(cad, port.pin(), SET_PIN_CONTROL, 0);
        let _ = self.verb(cad, converter, SET_STREAM_CHANNEL, 0);
    }

    /// Tells an HDMI or DisplayPort screen that two channels of PCM come.
    fn send_infoframe(&mut self, port: &Port) {
        let (cad, nid) = (port.path.cad, port.pin());
        let _ = self.verb(cad, nid, SET_INFOFRAME_INDEX, 0);
        let _ = self.verb(cad, nid, SET_INFOFRAME_SEND, 0);
        for b in codec::audio_infoframe() {
            // The index moves on by itself after each byte.
            let _ = self.verb(cad, nid, SET_INFOFRAME_DATA, b as u32);
        }
        let _ = self.verb(cad, nid, SET_INFOFRAME_INDEX, 0);
        // Send it with every frame.
        let _ = self.verb(cad, nid, SET_INFOFRAME_SEND, 0xc0);
    }

    /// Looks at the plugs again and follows them.
    fn follow_jacks(&mut self) -> bool {
        self.jack_event = false;
        self.sense();
        self.choose_ports()
    }

    fn has_jacks(&self) -> bool {
        self.outs.iter().chain(&self.ins).flatten().any(|p| p.detects)
    }

    /// Turns the card's interrupts on: both streams, the response ring,
    /// and the events of the pins that sense their plug.
    fn enable_interrupts(&mut self) {
        self.w8(RIRBSTS, 0x05);
        let rirb = self.r8(RIRBCTL);
        self.w8(RIRBCTL, rirb | 1);
        self.w32(GCTL, self.r32(GCTL) | GCTL_UNSOL);
        let streams = 1u32 | 1 << self.input_streams;
        self.irq = true;
        self.w32(INTCTL, INT_GLOBAL | INT_CONTROLLER | streams);
    }

    /// Asks codec `cad`, just read, to report plugs coming and going.
    fn watch_jacks(&mut self, cad: u8) {
        for i in 0..self.codec.count {
            let w = self.codec.widgets[i];
            if w.kind() == W_PIN && w.detects() && w.can_notify() {
                let _ = self.verb(cad, w.nid, SET_UNSOLICITED, 0x80 | 1);
            }
        }
    }

    /// Answers the card's interrupt: clears its causes and reads the
    /// response ring. Returns whether there was one.
    fn interrupt(&mut self) -> bool {
        let mut ours = false;
        // A message comes only when the first cause appears: look again
        // until none is left.
        for _ in 0..8 {
            let status = self.r32(INTSTS);
            if status & INT_GLOBAL == 0 || status == u32::MAX {
                break;
            }
            ours = true;
            for output in [true, false] {
                let sd = self.sd(output);
                self.w8(sd + SD_STS, 0x1c);
            }
            self.w8(RIRBSTS, 0x05);
            while self.response().is_some() {}
        }
        ours
    }

    fn sd(&self, output: bool) -> usize {
        SD_BASE + SD_SIZE * if output { self.input_streams } else { 0 }
    }

    /// Resets stream descriptor `sd` and points it at its cyclic buffer.
    fn setup_stream(&self, output: bool) -> bool {
        let sd = self.sd(output);
        let (bdl_off, ring_off, ring, tag) = if output {
            (OUT_BDL_OFF, OUT_RING_OFF, OUT_RING, OUT_TAG)
        } else {
            (IN_BDL_OFF, IN_RING_OFF, IN_RING, IN_TAG)
        };
        self.w8(sd + SD_CTL, 0);
        self.wait(|h| h.r8(sd + SD_CTL) & CTL_RUN == 0, 10);
        self.w8(sd + SD_CTL, CTL_SRST);
        self.wait(|h| h.r8(sd + SD_CTL) & CTL_SRST != 0, 10);
        self.w8(sd + SD_CTL, 0);
        if !self.wait(|h| h.r8(sd + SD_CTL) & CTL_SRST == 0, 10) {
            return false;
        }
        let parts = ring / PART;
        for i in 0..parts {
            // SAFETY: entry i of the list lies in the DMA region.
            unsafe {
                let e = self.dma.add(bdl_off + 16 * i);
                write_volatile(e as *mut u64, self.dma_phys + (ring_off + i * PART) as u64);
                write_volatile(e.add(8) as *mut u32, PART as u32);
                // Bit 0: interrupt when this part is done.
                write_volatile(e.add(12) as *mut u32, 1);
            }
        }
        fence(Ordering::SeqCst);
        let bdl = self.dma_phys + bdl_off as u64;
        self.w32(sd + SD_BDPL, bdl as u32);
        self.w32(sd + SD_BDPU, (bdl >> 32) as u32);
        self.w32(sd + SD_CBL, ring as u32);
        self.w16(sd + SD_LVI, (parts - 1) as u16);
        self.w16(sd + SD_FMT, FORMAT);
        self.w8(sd + SD_CTL_STREAM, tag << 4);
        self.w8(sd + SD_STS, 0x1c);
        true
    }

    fn run(&self, output: bool, on: bool) {
        let sd = self.sd(output);
        let ctl = self.r8(sd + SD_CTL);
        let irq = if self.irq { CTL_IOCE } else { 0 };
        let run = CTL_RUN | CTL_IOCE;
        self.w8(sd + SD_CTL, if on { ctl | CTL_RUN | irq } else { ctl & !run });
        let _ = self.wait(|h| (h.r8(sd + SD_CTL) & CTL_RUN != 0) == on, 10);
    }

    fn out_ring(&self) -> *mut u8 {
        // SAFETY: the ring lies in the DMA region.
        unsafe { self.dma.add(OUT_RING_OFF) }
    }

    /// Copies `pcm` into the output ring after what is queued; returns the
    /// bytes taken. Starts the stream when it is not running.
    fn play(&mut self, pcm: &[u8]) -> usize {
        if self.out.is_none() {
            return 0;
        }
        if !self.playing {
            // SAFETY: the whole ring lies in the DMA region.
            unsafe { write_bytes(self.out_ring(), 0, OUT_RING) };
            if !self.setup_stream(true) {
                println!("hda: the output stream did not reset");
                return 0;
            }
            self.out_base = self.played;
            self.written = self.played;
            self.out_lpib = 0;
        }
        let queued = (self.written - self.played) as usize;
        let free = OUT_RING.saturating_sub(GUARD + queued);
        let n = pcm.len().min(free) / audio::FRAME * audio::FRAME;
        let mut done = 0;
        while done < n {
            let at = ((self.written - self.out_base) as usize) % OUT_RING;
            let k = (n - done).min(OUT_RING - at);
            // SAFETY: at + k <= OUT_RING, inside the ring.
            unsafe {
                core::ptr::copy_nonoverlapping(pcm[done..].as_ptr(), self.out_ring().add(at), k)
            };
            self.written += k as u64;
            done += k;
        }
        fence(Ordering::SeqCst);
        if !self.playing && n > 0 {
            self.run(true, true);
            self.playing = true;
            println!("hda: playback started");
        }
        if n > 0 {
            self.idle_since = syscall::uptime_ms();
        }
        n
    }

    /// Follows the streams' positions: silences what the card played
    /// (so that an underrun plays silence, not old sound), stops the
    /// output stream when idle.
    fn update(&mut self) {
        if self.playing {
            let lpib = self.r32(self.sd(true) + SD_LPIB) % OUT_RING as u32;
            let delta = (lpib as usize + OUT_RING - self.out_lpib as usize) % OUT_RING;
            let from = self.out_lpib as usize;
            self.out_lpib = lpib;
            self.played += delta as u64;
            let mut left = delta;
            let mut at = from;
            while left > 0 {
                let k = left.min(OUT_RING - at);
                // SAFETY: at + k <= OUT_RING, inside the ring.
                unsafe { write_bytes(self.out_ring().add(at), 0, k) };
                left -= k;
                at = (at + k) % OUT_RING;
            }
            if self.written < self.played {
                // Underrun: write again a little ahead of the card.
                self.written = self.played + GUARD as u64 / 2;
            }
            let now = syscall::uptime_ms();
            if self.written <= self.played + GUARD as u64 / 2 && now - self.idle_since > IDLE_MS {
                self.run(true, false);
                self.playing = false;
                self.played = self.written;
                println!("hda: playback stopped ({} frames played)", self.played_frames());
            }
        }
        if self.capturing {
            let lpib = self.r32(self.sd(false) + SD_LPIB) % IN_RING as u32;
            let delta = (lpib as usize + IN_RING - self.in_lpib as usize) % IN_RING;
            self.in_lpib = lpib;
            self.captured += delta as u64;
            // Drop what nobody read in time.
            let keep = (IN_RING - GUARD) as u64;
            if self.captured - self.taken > keep {
                self.taken = self.captured - keep;
            }
        }
    }

    fn played_frames(&self) -> u64 {
        self.played / audio::FRAME as u64
    }

    fn capture(&mut self, on: bool) -> Result<(), i64> {
        if self.input.is_none() {
            return Err(ENODEV);
        }
        if on == self.capturing {
            return Ok(());
        }
        if on {
            if !self.setup_stream(false) {
                println!("hda: the input stream did not reset");
                return Err(EIO);
            }
            self.in_base = self.captured;
            self.taken = self.captured;
            self.in_lpib = 0;
            self.run(false, true);
            println!("hda: capture started");
        } else {
            self.update();
            self.run(false, false);
            println!("hda: capture stopped");
        }
        self.capturing = on;
        Ok(())
    }

    fn record(&mut self, out: &mut [u8]) -> usize {
        let n =
            ((self.captured - self.taken) as usize).min(out.len()) / audio::FRAME * audio::FRAME;
        let mut done = 0;
        while done < n {
            let at = ((self.taken - self.in_base) as usize) % IN_RING;
            let k = (n - done).min(IN_RING - at);
            // SAFETY: at + k <= IN_RING, inside the input ring.
            let src = unsafe { core::slice::from_raw_parts(self.dma.add(IN_RING_OFF + at), k) };
            out[done..done + k].copy_from_slice(src);
            self.taken += k as u64;
            done += k;
        }
        n
    }

    fn active(&self) -> bool {
        self.playing || self.capturing
    }
}

/// Size select and entries of a ring from the size capability bits
/// (bit 2: 256 entries, bit 1: 16, bit 0: 2).
fn ring_size(caps: u8) -> (u8, usize) {
    if caps & 4 != 0 {
        (2, 256)
    } else if caps & 2 != 0 {
        (1, 16)
    } else {
        (0, 2)
    }
}

fn main() -> i32 {
    let [size, id, irq_kind, _] = libfoddi::start_args();
    if let Err(e) = ipc::mem_map(REGS, REGS_ADDR) {
        println!("hda: cannot map the registers ({size} bytes): error {e}");
        return 1;
    }
    let (mut hda, codecs) = match Hda::init() {
        Ok(h) => h,
        Err(e) => {
            println!("hda: initialisation failed: error {e}");
            return 1;
        }
    };
    let gcap = hda.r16(GCAP);
    println!(
        "hda: controller {:04x}:{:04x}, {} output and {} input streams, codecs {codecs:#x}",
        id >> 16,
        id & 0xffff,
        gcap >> 12 & 0xf,
        gcap >> 8 & 0xf
    );
    for cad in 0..15u8 {
        if codecs & 1 << cad == 0 {
            continue;
        }
        let vendor = hda.param(cad, 0, P_VENDOR);
        if !hda.read_codec(cad) {
            println!(
                "hda: codec {cad} ({:04x}:{:04x}) has no audio function",
                vendor >> 16,
                vendor & 0xffff
            );
            continue;
        }
        println!(
            "hda: codec {cad}: {:04x}:{:04x}, {} widgets",
            vendor >> 16,
            vendor & 0xffff,
            hda.codec.count
        );
        hda.vendors[cad as usize] = vendor;
        hda.codec.outputs(&mut hda.outs);
        hda.codec.inputs(&mut hda.ins);
        hda.watch_jacks(cad);
    }
    hda.sense();
    hda.choose_ports();
    if hda.out.is_none() {
        println!("hda: no output path on any codec");
    }
    println!(
        "hda: ready, playback {}, capture {}",
        if hda.out.is_some() { "yes" } else { "no" },
        if hda.input.is_some() { "yes" } else { "no" }
    );

    let events = ipc::notify_create().expect("hda: notification");
    if ipc::notify_bind(ENDPOINT, events).is_err() {
        println!("hda: cannot bind the poll timer");
        return 1;
    }
    let mut irq = DeviceIrq::new("hda", (irq_kind != IRQ_NONE).then_some(IRQ), irq_kind);
    if irq.bind(events, EVENT_IRQ) {
        hda.enable_interrupts();
    }
    let mut armed = false;
    // audiod's notification, the bits for a part played or captured and
    // the bits for a change of the ports.
    let mut watcher: Option<(Handle, u64, u64)> = None;
    let mut clients = Clients::new(CLIENTS_BASE);
    let mut msg = Message::new(0);
    loop {
        let Ok((token, badge)) = ipc::recv_badged(ENDPOINT, &mut msg) else { return 1 };
        if msg.label == NOTIFICATION {
            let bits = msg.data[0];
            if bits & EVENT_IRQ != 0 {
                let ours = hda.interrupt();
                irq.serviced(ours);
            }
            if bits & POLL != 0 {
                armed = false;
                if !irq.working() && syscall::uptime_ms() - hda.jacks_checked > JACK_POLL_MS {
                    hda.jack_event |= hda.has_jacks();
                }
            }
            let part = hda.active();
            let mut ports = false;
            hda.update();
            if bits & JACKS != 0 {
                ports = hda.follow_jacks();
            } else if hda.jack_event {
                hda.jack_event = false;
                let _ = ipc::notify_after(events, JACKS, JACKS_MS);
            }
            if let Some((n, part_bits, port_bits)) = watcher
                && (part || ports)
            {
                let bits = if part { part_bits } else { 0 } | if ports { port_bits } else { 0 };
                let _ = ipc::notify_signal(n, bits);
            }
            if hda.active() && !armed {
                armed = ipc::notify_after(events, POLL, irq.poll_ms().min(MAX_POLL_MS)).is_ok();
            }
            continue;
        }
        let result: Result<[u64; 4], i64> = match msg.label {
            audio::DEV_ATTACH if msg.cap != NO_CAP => {
                clients.attach(badge, msg.cap as Handle).map(|_| [0; 4])
            }
            audio::DEV_INFO => {
                let flags = if hda.out.is_some() { audio::CAN_PLAY } else { 0 }
                    | if hda.input.is_some() { audio::CAN_CAPTURE } else { 0 };
                Ok([audio::RATE as u64, audio::CHANNELS as u64, flags, hda.codec_id as u64])
            }
            audio::DEV_PLAY => match clients.buffer(badge) {
                Some(buf) if (msg.data[0] as usize) <= buf.len() => {
                    hda.update();
                    Ok([hda.play(&buf[..msg.data[0] as usize]) as u64, 0, 0, 0])
                }
                _ => Err(EINVAL),
            },
            audio::DEV_STATE => {
                hda.update();
                let queued = (hda.written - hda.played) as usize;
                let free = if hda.playing {
                    OUT_RING.saturating_sub(GUARD + queued)
                } else {
                    OUT_RING - GUARD
                };
                Ok([free as u64, queued as u64, hda.played_frames(), 0])
            }
            audio::DEV_CAPTURE => hda.capture(msg.data[0] != 0).map(|_| [0; 4]),
            audio::DEV_RECORD => match clients.buffer(badge) {
                Some(buf) => {
                    hda.update();
                    Ok([hda.record(buf) as u64, 0, 0, 0])
                }
                None => Err(EINVAL),
            },
            audio::DEV_WATCH if msg.cap != NO_CAP => {
                let new = (msg.cap as Handle, msg.data[0], msg.data[1]);
                if let Some((old, _, _)) = watcher.replace(new) {
                    let _ = ipc::cap_close(old);
                }
                Ok([0; 4])
            }
            audio::DEV_PORT => {
                let (ports, now, _) = hda.ports(msg.data[1] == audio::PLAYBACK);
                let count = ports.iter().flatten().count() as u64;
                match ports.get(msg.data[0] as usize) {
                    Some(Some(p)) => {
                        let flags = if p.empty() { audio::PORT_EMPTY } else { 0 }
                            | if now == Some(msg.data[0] as usize) {
                                audio::PORT_IN_USE
                            } else {
                                0
                            };
                        Ok([count, p.kind as u64, flags, p.id() as u64])
                    }
                    _ => Ok([count, 0, 0, 0]),
                }
            }
            audio::DEV_USE => {
                if msg.data[1] == audio::PLAYBACK {
                    hda.want_out = msg.data[0] as u32;
                } else {
                    hda.want_in = msg.data[0] as u32;
                }
                hda.choose_ports();
                Ok([0; 4])
            }
            _ => Err(EINVAL),
        };
        let mut reply = Message::new(0);
        match result {
            Ok(v) => reply.data[..4].copy_from_slice(&v),
            Err(e) => reply.label = e as u64,
        }
        let _ = ipc::reply(token, &reply);
        if hda.active() && !armed {
            armed = ipc::notify_after(events, POLL, irq.poll_ms().min(MAX_POLL_MS)).is_ok();
        }
    }
}
