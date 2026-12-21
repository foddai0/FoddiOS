//! An HD Audio codec as the driver reads it (Intel "High Definition Audio
//! Specification", revision 1.0a, section 7): widgets joined by
//! connection lists. This module finds the paths between pins and
//! converters and decides which pin to use.

/// Widget types (bits 23:20 of the widget capabilities).
pub const W_OUTPUT: u8 = 0;
pub const W_INPUT: u8 = 1;
pub const W_MIXER: u8 = 2;
pub const W_SELECTOR: u8 = 3;
pub const W_PIN: u8 = 4;

pub const MAX_WIDGETS: usize = 96;
pub const MAX_CONN: usize = 8;
pub const MAX_NODES: usize = 6;
/// Outputs (and inputs) kept over all codecs.
pub const MAX_PORTS: usize = 8;

// Pin capabilities.
const PIN_DETECT: u32 = 1 << 2;
const PIN_HEADPHONES: u32 = 1 << 3;
const PIN_OUT: u32 = 1 << 4;
const PIN_IN: u32 = 1 << 5;
const PIN_HDMI: u32 = 1 << 7;
const PIN_DISPLAY_PORT: u32 = 1 << 24;

#[derive(Clone, Copy, Debug)]
pub struct Widget {
    pub nid: u8,
    pub caps: u32,
    pub pin_caps: u32,
    /// The pin's default configuration, set by the board's maker.
    pub config: u32,
    pub conn: [u8; MAX_CONN],
    pub conn_len: u8,
}

impl Widget {
    pub const EMPTY: Widget =
        Widget { nid: 0, caps: 0, pin_caps: 0, config: 0, conn: [0; MAX_CONN], conn_len: 0 };

    pub fn kind(&self) -> u8 {
        (self.caps >> 20 & 0xf) as u8
    }

    /// Default device: 0 line out, 1 speaker, 2 headphones, 8 line in,
    /// 0xa microphone...
    pub fn device(&self) -> u32 {
        self.config >> 20 & 0xf
    }

    /// Something is or can be connected to the pin (port connectivity is
    /// not "none").
    pub fn wired(&self) -> bool {
        self.config >> 30 != 1
    }

    /// Something is soldered to the pin (a laptop's speaker).
    pub fn built_in(&self) -> bool {
        self.config >> 30 == 2
    }

    /// The pin tells whether a plug is in it. Bit 8 of the configuration
    /// says that the board does not wire the detection.
    pub fn detects(&self) -> bool {
        self.pin_caps & PIN_DETECT != 0 && self.config & 1 << 8 == 0 && !self.built_in()
    }

    /// The widget can send unsolicited responses (jack events).
    pub fn can_notify(&self) -> bool {
        self.caps & 1 << 7 != 0
    }

    pub fn digital(&self) -> bool {
        self.caps & 1 << 9 != 0
    }

    pub fn headphone_amp(&self) -> bool {
        self.pin_caps & PIN_HEADPHONES != 0
    }

    pub fn eapd(&self) -> bool {
        self.pin_caps & 1 << 16 != 0
    }

    /// The pin control's microphone bias (VrefEn): 80% where the pin has
    /// it, else 50%, else none.
    pub fn mic_bias(&self) -> u32 {
        let vref = self.pin_caps >> 8 & 0xff;
        if vref & 1 << 4 != 0 {
            0b100
        } else if vref & 1 << 1 != 0 {
            0b001
        } else {
            0
        }
    }
}

/// A path through a codec: `nodes[0]` is the pin (output paths) or the
/// converter (input paths); each node is connected to the next through its
/// connection list entry `index[i]`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Path {
    pub cad: u8,
    pub nodes: [u8; MAX_NODES],
    pub index: [u8; MAX_NODES],
    pub len: usize,
}

impl Path {
    fn from(cad: u8, nid: u8) -> Path {
        let mut p = Path { cad, nodes: [0; MAX_NODES], index: [0; MAX_NODES], len: 1 };
        p.nodes[0] = nid;
        p
    }

    pub fn nodes(&self) -> &[u8] {
        &self.nodes[..self.len]
    }

    pub fn last(&self) -> u8 {
        self.nodes[self.len - 1]
    }
}

/// What a pin is for. The numbers travel in the sound protocols.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Kind {
    LineOut = 1,
    Speaker = 2,
    Headphones = 3,
    /// HDMI or DisplayPort.
    Display = 4,
    LineIn = 5,
    Microphone = 6,
}

impl Kind {
    pub fn from_number(n: u64) -> Option<Kind> {
        [
            Kind::LineOut,
            Kind::Speaker,
            Kind::Headphones,
            Kind::Display,
            Kind::LineIn,
            Kind::Microphone,
        ]
        .into_iter()
        .find(|k| *k as u64 == n)
    }

    pub fn name(self) -> &'static str {
        match self {
            Kind::LineOut => "line out",
            Kind::Speaker => "speaker",
            Kind::Headphones => "headphones",
            Kind::Display => "HDMI/DisplayPort",
            Kind::LineIn => "line in",
            Kind::Microphone => "microphone",
        }
    }
}

/// A place where sound leaves or enters the computer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Port {
    pub path: Path,
    pub kind: Kind,
    pub built_in: bool,
    pub detects: bool,
    /// A plug is in it, for pins that tell (`detects`).
    pub plugged: bool,
}

impl Port {
    /// The pin's widget.
    pub fn pin(&self) -> u8 {
        match self.kind {
            Kind::LineIn | Kind::Microphone => self.path.last(),
            _ => self.path.nodes[0],
        }
    }

    /// A number that names this port as long as the hardware stays the
    /// same; never 0.
    pub fn id(&self) -> u32 {
        1 << 16 | (self.path.cad as u32) << 8 | self.pin() as u32
    }

    /// Known to have nothing in it.
    pub fn empty(&self) -> bool {
        self.detects && !self.plugged
    }

    /// How good a choice the port is when the user made none: what was
    /// just plugged in comes first, then what is built in, then pins that
    /// cannot tell; pins known to be empty come last (something has to be
    /// chosen, and the plug may come later).
    fn rank(&self) -> u32 {
        let plugged = self.detects && self.plugged;
        match (self.kind, self.empty()) {
            (Kind::Headphones, false) => 100 - if plugged { 0 } else { 40 },
            (Kind::LineOut, false) => 90 - if plugged { 0 } else { 5 },
            (Kind::Speaker, false) => 80,
            (Kind::Display, false) => 50,
            (Kind::LineOut, true) => 30,
            (Kind::Speaker, true) => 25,
            (Kind::Headphones, true) => 20,
            (Kind::Display, true) => 10,
            (Kind::Microphone, false) => 100 - if plugged || self.built_in { 0 } else { 40 },
            (Kind::LineIn, false) => 80 - if plugged { 0 } else { 30 },
            (Kind::Microphone, true) => 20,
            (Kind::LineIn, true) => 10,
        }
    }
}

/// The port to use: the one the user chose (`wanted`, a [`Port::id`]) if
/// it is there and not empty, else the best one; the first among equals.
pub fn choose(ports: &[Option<Port>], wanted: u32) -> Option<usize> {
    let all = || ports.iter().enumerate().filter_map(|(i, p)| p.as_ref().map(|p| (i, p)));
    if let Some((i, _)) = all().find(|(_, p)| wanted != 0 && p.id() == wanted && !p.empty()) {
        return Some(i);
    }
    let mut best: Option<(usize, u32)> = None;
    for (i, p) in all() {
        if best.is_none_or(|b| p.rank() > b.1) {
            best = Some((i, p.rank()));
        }
    }
    best.map(|b| b.0)
}

/// Adds `port` to the first free place; false when there is none.
fn add(ports: &mut [Option<Port>], port: Port) -> bool {
    match ports.iter_mut().find(|p| p.is_none()) {
        Some(slot) => {
            *slot = Some(port);
            true
        }
        None => false,
    }
}

/// The widgets of a codec's audio function group.
pub struct Codec {
    pub cad: u8,
    pub widgets: [Widget; MAX_WIDGETS],
    pub count: usize,
}

impl Codec {
    pub const EMPTY: Codec = Codec { cad: 0, widgets: [Widget::EMPTY; MAX_WIDGETS], count: 0 };

    pub fn all(&self) -> &[Widget] {
        &self.widgets[..self.count]
    }

    pub fn widget(&self, nid: u8) -> Option<&Widget> {
        self.all().iter().find(|w| w.nid == nid)
    }

    /// Adds a widget; false when the table is full.
    pub fn push(&mut self, w: Widget) -> bool {
        let Some(slot) = self.widgets.get_mut(self.count) else { return false };
        *slot = w;
        self.count += 1;
        true
    }

    /// Depth-first search from the end of `path` through mixers and
    /// selectors to a widget that `goal` accepts.
    fn search(&self, path: &mut Path, goal: &dyn Fn(&Widget) -> bool) -> bool {
        let Some(w) = self.widget(path.last()) else { return false };
        if path.len > 1 && goal(w) {
            return true;
        }
        if path.len == MAX_NODES {
            return false;
        }
        for (i, &next) in w.conn[..w.conn_len as usize].iter().enumerate() {
            let Some(nw) = self.widget(next) else { continue };
            if path.nodes().contains(&next)
                || !(goal(nw) || nw.kind() == W_MIXER || nw.kind() == W_SELECTOR)
            {
                continue;
            }
            path.index[path.len - 1] = i as u8;
            path.nodes[path.len] = next;
            path.len += 1;
            if self.search(path, goal) {
                return true;
            }
            path.len -= 1;
        }
        false
    }

    /// Adds the codec's outputs to `ports`: every wired output pin of a
    /// kind we play on with a path to an output converter.
    pub fn outputs(&self, ports: &mut [Option<Port>]) {
        for w in self.all() {
            if w.kind() != W_PIN || w.pin_caps & PIN_OUT == 0 || !w.wired() {
                continue;
            }
            let kind = if w.pin_caps & (PIN_HDMI | PIN_DISPLAY_PORT) != 0 {
                Kind::Display
            } else {
                match w.device() {
                    0 => Kind::LineOut,
                    1 => Kind::Speaker,
                    2 => Kind::Headphones,
                    // Others (S/PDIF, a modem...) are not offered.
                    _ => continue,
                }
            };
            let mut path = Path::from(self.cad, w.nid);
            if self.search(&mut path, &|w| w.kind() == W_OUTPUT) {
                let port = Port {
                    path,
                    kind,
                    built_in: w.built_in(),
                    detects: w.detects(),
                    plugged: false,
                };
                if !add(ports, port) {
                    return;
                }
            }
        }
    }

    /// Adds the codec's inputs to `ports`: every wired line in and
    /// microphone pin that an input converter reaches.
    pub fn inputs(&self, ports: &mut [Option<Port>]) {
        for pin in self.all() {
            if pin.kind() != W_PIN || pin.pin_caps & PIN_IN == 0 || !pin.wired() {
                continue;
            }
            let kind = match pin.device() {
                8 => Kind::LineIn,
                0xa => Kind::Microphone,
                _ => continue,
            };
            let found = self.all().iter().filter(|w| w.kind() == W_INPUT).find_map(|w| {
                let mut path = Path::from(self.cad, w.nid);
                self.search(&mut path, &|w| w.nid == pin.nid).then_some(path)
            });
            if let Some(path) = found {
                let port = Port {
                    path,
                    kind,
                    built_in: pin.built_in(),
                    detects: pin.detects(),
                    plugged: false,
                };
                if !add(ports, port) {
                    return;
                }
            }
        }
    }
}

/// The bytes of an HDMI audio InfoFrame for two channels of PCM (CEA-861:
/// type 84h, version 1, 10 bytes): header, checksum, then the data. All
/// data bytes but the channel count stay 0: "see the stream's header".
pub fn audio_infoframe() -> [u8; 14] {
    let mut f = [0u8; 14];
    f[..3].copy_from_slice(&[0x84, 1, 10]);
    f[4] = 1; // channel count - 1
    f[3] = f.iter().fold(0u8, |sum, b| sum.wrapping_sub(*b));
    f
}

#[cfg(test)]
mod tests {
    use super::*;

    const DETECT: u32 = PIN_DETECT;

    fn w(nid: u8, kind: u8, conn: &[u8]) -> Widget {
        let mut w = Widget { nid, caps: (kind as u32) << 20, ..Widget::EMPTY };
        w.conn[..conn.len()].copy_from_slice(conn);
        w.conn_len = conn.len() as u8;
        w
    }

    /// A pin with `pin_caps`, connectivity (0 jack, 1 none, 2 built in)
    /// and default device.
    fn pin(nid: u8, pin_caps: u32, wired: u32, device: u32, conn: &[u8]) -> Widget {
        Widget { pin_caps, config: wired << 30 | device << 20, ..w(nid, W_PIN, conn) }
    }

    fn codec(cad: u8, widgets: &[Widget]) -> Codec {
        let mut c = Codec { cad, ..Codec::EMPTY };
        for w in widgets {
            assert!(c.push(*w));
        }
        c
    }

    fn ports(f: impl Fn(&mut [Option<Port>])) -> [Option<Port>; MAX_PORTS] {
        let mut p = [None; MAX_PORTS];
        f(&mut p);
        p
    }

    /// A made-up laptop: a speaker and a headphone jack behind mixers, a
    /// built-in microphone and a microphone jack behind one selector.
    fn laptop() -> Codec {
        codec(
            0,
            &[
                w(2, W_OUTPUT, &[]),
                w(3, W_OUTPUT, &[]),
                w(8, W_INPUT, &[0x23]),
                w(0x0c, W_MIXER, &[2]),
                w(0x0d, W_MIXER, &[0x0b, 3]),
                pin(0x12, PIN_IN, 2, 0xa, &[]),
                pin(0x14, PIN_OUT, 2, 1, &[0x0c]),
                pin(0x18, PIN_IN | DETECT, 0, 0xa, &[]),
                pin(0x1a, PIN_IN, 1, 8, &[]),
                pin(0x21, PIN_OUT | PIN_HEADPHONES | DETECT, 0, 2, &[0x0c, 0x0d]),
                w(0x23, W_SELECTOR, &[0x18, 0x12]),
            ],
        )
    }

    #[test]
    fn laptop_paths() {
        let c = laptop();
        let out = ports(|p| c.outputs(p));
        assert_eq!(out.iter().flatten().count(), 2);
        let (spk, hp) = (out[0].unwrap(), out[1].unwrap());
        assert_eq!((spk.kind, spk.path.nodes()), (Kind::Speaker, &[0x14, 0x0c, 2][..]));
        assert_eq!((hp.kind, hp.path.nodes()), (Kind::Headphones, &[0x21, 0x0c, 2][..]));
        let input = ports(|p| c.inputs(p));
        // The unwired line in is left out.
        assert_eq!(input.iter().flatten().count(), 2);
        assert_eq!(input[0].unwrap().path.nodes(), &[8, 0x23, 0x12]);
        assert_eq!(input[0].unwrap().path.index[1], 1);
        assert_eq!(input[1].unwrap().path.nodes(), &[8, 0x23, 0x18]);
        assert_eq!(input[1].unwrap().pin(), 0x18);
    }

    #[test]
    fn headphones_take_over_while_plugged() {
        let mut out = ports(|p| laptop().outputs(p));
        assert_eq!(choose(&out, 0), Some(0));
        out[1].as_mut().unwrap().plugged = true;
        assert_eq!(choose(&out, 0), Some(1));
        // The user's choice wins, unless nothing is plugged into it.
        let (spk, hp) = (out[0].unwrap().id(), out[1].unwrap().id());
        assert_eq!(choose(&out, spk), Some(0));
        out[1].as_mut().unwrap().plugged = false;
        assert_eq!(choose(&out, hp), Some(0));
        // An output that no longer exists.
        assert_eq!(choose(&out, 0x1_0f0f), Some(0));
        assert_eq!(choose(&[], 0), None);
    }

    #[test]
    fn a_desktop_with_only_empty_jacks_still_has_an_output() {
        let c = codec(
            0,
            &[
                w(2, W_OUTPUT, &[]),
                pin(5, PIN_OUT | DETECT, 0, 2, &[2]),
                pin(4, PIN_OUT | DETECT, 0, 0, &[2]),
            ],
        );
        let out = ports(|p| c.outputs(p));
        assert_eq!(out[choose(&out, 0).unwrap()].unwrap().kind, Kind::LineOut);
    }

    #[test]
    fn display_outputs_come_after_analog_ones() {
        let hdmi = codec(
            2,
            &[
                Widget { caps: 1 << 9, ..w(2, W_OUTPUT, &[]) },
                pin(5, PIN_OUT | PIN_HDMI | DETECT, 0, 1, &[2]),
                pin(6, PIN_OUT, 0, 4, &[2]),
            ],
        );
        let mut out = ports(|p| {
            hdmi.outputs(p);
            laptop().outputs(p);
        });
        assert_eq!(out.iter().flatten().count(), 3, "S/PDIF is not offered");
        out[0].as_mut().unwrap().plugged = true;
        assert_eq!(out[0].unwrap().kind, Kind::Display);
        assert_eq!(choose(&out, 0), Some(1));
        assert_eq!(choose(&out, out[0].unwrap().id()), Some(0));
        // On its own, HDMI is the output.
        assert_eq!(choose(&out[..1], 0), Some(0));
    }

    #[test]
    fn qemu_picks_the_first_line_out() {
        let duplex = |cad| {
            codec(
                cad,
                &[
                    w(2, W_OUTPUT, &[]),
                    pin(3, PIN_OUT, 0, 0, &[2]),
                    w(4, W_INPUT, &[5]),
                    pin(5, PIN_IN, 0, 8, &[]),
                ],
            )
        };
        let out = ports(|p| {
            duplex(0).outputs(p);
            duplex(1).outputs(p);
        });
        assert_eq!(choose(&out, 0), Some(0));
        assert_eq!(choose(&out, 0x1_0103), Some(1));
        let input = ports(|p| duplex(1).inputs(p));
        assert_eq!(input[0].unwrap().path.nodes(), &[4, 5]);
    }

    #[test]
    fn microphones_before_line_in() {
        let mut input = ports(|p| laptop().inputs(p));
        assert_eq!(choose(&input, 0), Some(0), "the built-in one: the jack is empty");
        input[0] = None;
        assert_eq!(choose(&input, 0), Some(1), "something has to be chosen");
    }

    #[test]
    fn loops_and_long_chains_end() {
        let c = codec(
            0,
            &[
                w(2, W_MIXER, &[3]),
                w(3, W_MIXER, &[2, 9]),
                pin(4, PIN_OUT, 0, 0, &[2]),
                w(9, W_MIXER, &[3, 77]),
            ],
        );
        assert!(ports(|p| c.outputs(p)).iter().all(Option::is_none));
    }

    #[test]
    fn board_without_wired_detection() {
        let mut p = pin(4, PIN_OUT | DETECT, 0, 0, &[]);
        assert!(p.detects());
        p.config |= 1 << 8;
        assert!(!p.detects());
        assert_eq!(pin(5, PIN_IN | 1 << 12, 0, 0xa, &[]).mic_bias(), 0b100);
        assert_eq!(pin(5, PIN_IN | 1 << 9, 0, 0xa, &[]).mic_bias(), 0b001);
        assert_eq!(pin(5, PIN_IN, 0, 0xa, &[]).mic_bias(), 0);
    }

    #[test]
    fn infoframe_checksum() {
        let f = audio_infoframe();
        assert_eq!(f.iter().fold(0u8, |s, b| s.wrapping_add(*b)), 0);
        assert_eq!(f[3], 0x70);
    }
}
