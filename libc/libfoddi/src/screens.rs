//! The arrangement of the screens on the disk (`FoddiOS/screens`, M28):
//! Settings saves it when the user changes it, the shell puts it back when
//! it starts and when screens of the saved sizes are plugged in again.
//!
//! Format: `ease=on|off`, then a line for each screen, in the display
//! server's order: `screen=<width>x<height> <x>,<y>`, with ` primary` at the
//! end of the main one's.

use core::fmt::{self, Write};

use crate::display::{Display, MAX_OUTPUTS, Output};
use crate::fs::Mount;
use crate::syscall::ENOMEM;

const PATH: &str = "FoddiOS/screens";
const FILE_MAX: usize = 64 * (MAX_OUTPUTS + 1);

type Outputs = [Option<Output>; MAX_OUTPUTS];

struct Buf {
    bytes: [u8; FILE_MAX],
    len: usize,
}

impl Write for Buf {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let end = self.len + s.len();
        self.bytes.get_mut(self.len..end).ok_or(fmt::Error)?.copy_from_slice(s.as_bytes());
        self.len = end;
        Ok(())
    }
}

/// Saves `outputs` as they are.
pub fn save(disk: &mut Mount, outputs: &Outputs) -> Result<(), i64> {
    let mut b = Buf { bytes: [0; FILE_MAX], len: 0 };
    let ease = outputs.iter().flatten().any(|o| o.ease);
    let mut written = writeln!(b, "ease={}", if ease { "on" } else { "off" });
    for o in outputs.iter().flatten() {
        let primary = if o.primary { " primary" } else { "" };
        written = written.and_then(|()| {
            writeln!(b, "screen={}x{} {},{}{primary}", o.width, o.height, o.x, o.y)
        });
    }
    written.map_err(|_| ENOMEM)?;
    disk.save(PATH, &b.bytes[..b.len])
}

/// `outputs` with the saved places, if the file is about the same number of
/// screens with the same sizes.
fn parse(text: &str, outputs: &Outputs) -> Option<Outputs> {
    let pair = |s: &str, by: char| {
        let (a, b) = s.split_once(by)?;
        Some((a.parse::<i32>().ok()?, b.parse::<i32>().ok()?))
    };
    let mut new = *outputs;
    let ease = text.lines().any(|l| l == "ease=on");
    let mut saved = text.lines().filter_map(|l| l.strip_prefix("screen="));
    for o in new.iter_mut().flatten() {
        let mut words = saved.next()?.split(' ');
        if pair(words.next()?, 'x')? != (o.width, o.height) {
            return None;
        }
        (o.x, o.y) = pair(words.next()?, ',')?;
        o.primary = words.next() == Some("primary");
        o.ease = ease;
    }
    (saved.next().is_none() && new.iter().flatten().filter(|o| o.primary).count() == 1)
        .then_some(new)
}

/// Puts the saved arrangement back. Returns true if that changed it.
pub fn restore(d: &mut Display, disk: &mut Mount) -> bool {
    let mut buf = [0u8; FILE_MAX];
    let Ok(n) = disk.read_file(PATH, &mut buf) else { return false };
    let now = d.outputs();
    let Some(new) = core::str::from_utf8(&buf[..n]).ok().and_then(|t| parse(t, &now)) else {
        return false;
    };
    if new == now {
        return false;
    }
    let ease = |o: &Outputs| o.iter().flatten().any(|o| o.ease);
    if ease(&new) != ease(&now) {
        let _ = d.set_pointer_ease(ease(&new));
    }
    d.configure_outputs(&new).is_ok()
}

/// The sizes of the screens, to notice when others are plugged in.
pub fn sizes(outputs: &Outputs) -> [(i32, i32); MAX_OUTPUTS] {
    outputs.map(|o| o.map_or((0, 0), |o| (o.width, o.height)))
}
