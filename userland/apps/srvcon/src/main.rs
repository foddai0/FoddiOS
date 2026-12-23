//! `srvcon`: the screen of a FoddiOS server without a desktop.
//!
//! Started by init instead of the desktop shell when the kernel command
//! line says `server` (the "FoddiOS Server" boot entry). It fills the
//! screen with what someone standing at the machine needs to take it
//! over from another computer: the web panel's addresses (plain and
//! HTTPS, with the certificate's fingerprint), the setup code until an
//! administrator exists, the network share's address, how many users
//! and shared folders there are, the disk's free space and how long the
//! server has been running. It reads `FoddiOS/server` (written by
//! webadmin), `FoddiOS/accounts` and `FoddiOS/profile` (the language)
//! every few seconds; it changes nothing.
//!
//! Capabilities: 0 = display server (the shell's badge), 1 = vfs.

#![no_std]
#![no_main]

use core::fmt::Write;
use foddi_accounts::{Accounts, FILE_MAX};
use foddi_gfx::fonts::Fonts;
use foddi_gfx::ui::{self, color};
use foddi_gfx::{Canvas, Rect};
use foddi_locale::{Lang, Text, tr};
use libfoddi::display::{Display, LAYER_BACKGROUND};
use libfoddi::fs::Mount;
use libfoddi::{println, syscall};

libfoddi::entry!(main);

const DISPLAY: libfoddi::ipc::Handle = 0;
const VFS: libfoddi::ipc::Handle = 1;
const FS_BUF: u64 = 0x2000_0000;
const REFRESH_MS: u64 = 3000;

static mut FILE: [u8; FILE_MAX] = [0; FILE_MAX];

/// What the screen shows, read from the disk.
#[derive(Default)]
struct State {
    lang_it: bool,
    url: Text<40>,
    secure: Text<40>,
    fingerprint: Text<100>,
    setup_code: Text<16>,
    users: usize,
    shares: usize,
    space: Option<(u64, u64)>,
    disk: bool,
    /// FoddiOS Remote Desktop's address while it listens.
    remote: Text<40>,
}

impl State {
    fn lang(&self) -> Lang {
        if self.lang_it { Lang::Italian } else { Lang::English }
    }
}

fn read<'a>(m: &mut Mount, path: &str, buf: &'a mut [u8]) -> &'a str {
    let n = m.read_file(path, buf).unwrap_or(0);
    core::str::from_utf8(&buf[..n]).unwrap_or("")
}

fn load(disk: &mut Option<Mount>) -> State {
    let mut s = State::default();
    if disk.is_none() {
        *disk = Mount::connect(VFS, "disk", FS_BUF).ok();
    }
    let Some(m) = disk.as_mut() else { return s };
    s.disk = true;
    let mut buf = [0u8; 512];
    s.lang_it = read(m, "FoddiOS/profile", &mut buf).lines().any(|l| l.trim() == "lang=it");
    for line in read(m, "FoddiOS/server", &mut buf).lines() {
        let line = line.trim();
        if let Some(v) = line.strip_prefix("url=") {
            let _ = s.url.write_str(v);
        } else if let Some(v) = line.strip_prefix("secure=") {
            let _ = s.secure.write_str(v);
        } else if let Some(v) = line.strip_prefix("fingerprint=") {
            let _ = s.fingerprint.write_str(v);
        } else if let Some(v) = line.strip_prefix("setup_code=") {
            let _ = s.setup_code.write_str(v);
        }
    }
    // SAFETY: srvcon is single-threaded and only uses the buffer here.
    let file = unsafe { &mut *core::ptr::addr_of_mut!(FILE) };
    if let Some(a) = Accounts::parse(read(m, "FoddiOS/accounts", file)) {
        s.users = a.users.iter().flatten().count();
        s.shares = a.shares.iter().flatten().count();
    }
    file.fill(0);
    if libfoddi::remote::enabled(m)
        && let Some(r) = libfoddi::remote::Status::read(m)
        && r.state == libfoddi::remote::State::Listening
    {
        let _ = write!(s.remote, "{}:{}", libfoddi::net::Ipv4(r.address), r.port);
    }
    s.space = m.statfs().ok();
    s
}

/// A size in bytes in the largest unit that keeps it at least 1, with
/// one decimal.
fn gigabytes(t: &mut Text<64>, bytes: u64, it: bool) {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    let mut value = bytes / 100;
    let mut unit = 0;
    while value >= 10_000 && unit + 1 < UNITS.len() {
        value /= 1000;
        unit += 1;
    }
    let sep = if it { ',' } else { '.' };
    let _ = write!(t, "{}{sep}{} {}", value / 10, value % 10, UNITS[unit]);
}

fn draw(c: &mut Canvas, f: &Fonts, w: i32, h: i32, s: &State) {
    let lang = s.lang();
    c.fill_rect(Rect::new(0, 0, w, h), color::canvas());
    let col = (w - 760).max(40) / 2;
    let mut y = (h - 560).max(40) / 2;
    ui::logo(c, &f.medium28, Rect::new(col, y, 56, 56));
    f.medium28.draw(c, col + 76, y + 26, "FoddiOS Server", color::foreground());
    f.regular16.draw(c, col + 76, y + 50, tr(lang, "srvcon.subtitle"), color::muted());
    y += 100;
    let card = Rect::new(col - 24, y - 8, 760 + 48, 0);
    let mut rows: [(&str, Text<64>, bool); 8] = Default::default();
    let mut n = 0;
    let mut row = |label: &'static str, value: &str, strong: bool| {
        let mut t = Text::new();
        let _ = t.write_str(value);
        rows[n] = (tr(lang, label), t, strong);
        n += 1;
    };
    if s.url.as_str().is_empty() {
        row("srvcon.panel", tr(lang, "srvcon.no_network"), false);
    } else {
        row("srvcon.panel", s.url.as_str(), true);
        if !s.secure.as_str().is_empty() {
            row("srvcon.secure", s.secure.as_str(), true);
        }
        let ip = s.url.as_str().trim_start_matches("http://");
        let ip = ip.split(':').next().unwrap_or(ip);
        let mut smb = Text::<64>::new();
        let _ = write!(smb, "\\\\{ip}    smb://{ip}");
        row("srvcon.sharing", smb.as_str(), false);
    }
    // Shown only while it is on: it is turned on in the web panel.
    if !s.remote.as_str().is_empty() {
        row("srvcon.remote", s.remote.as_str(), false);
    }
    if !s.setup_code.as_str().is_empty() {
        row("srvcon.setup_code", s.setup_code.as_str(), true);
    } else if s.users > 0 {
        let mut t = Text::<64>::new();
        let _ = write!(t, "{} · {}", s.users, s.shares);
        row("srvcon.accounts", t.as_str(), false);
    }
    let mut disk = Text::<64>::new();
    match s.space {
        Some((total, free)) => {
            gigabytes(&mut disk, free, s.lang_it);
            let _ = write!(disk, " {} ", tr(lang, "srvcon.free_of"));
            gigabytes(&mut disk, total, s.lang_it);
        }
        None => {
            let _ = disk
                .write_str(tr(lang, if s.disk { "srvcon.disk_error" } else { "srvcon.no_disk" }));
        }
    }
    row("srvcon.disk", disk.as_str(), false);
    let secs = syscall::uptime_ms() / 1000;
    let mut up = Text::<64>::new();
    let _ = write!(up, "{} h {} min", secs / 3600, secs / 60 % 60);
    row("srvcon.uptime", up.as_str(), false);
    let row_h = 46;
    let card = Rect { h: n as i32 * row_h + 16, ..card };
    c.fill_round_rect(card, 16, color::surface());
    for (label, value, strong) in rows.iter().take(n) {
        f.regular16.draw(c, col, y + 28, label, color::muted());
        let font = if *strong { &f.semibold18 } else { &f.regular16 };
        font.draw(c, col + 240, y + 28, value.as_str(), color::foreground());
        y += row_h;
    }
    y += 40;
    let help = if !s.setup_code.as_str().is_empty() { "srvcon.help_setup" } else { "srvcon.help" };
    f.regular16.draw_wrapped(c, col, y + 20, 760, 24, tr(lang, help), color::foreground());
    if !s.fingerprint.as_str().is_empty() {
        y += 24 * f.regular16.line_count(tr(lang, help), 760) + 20;
        f.regular14.draw_wrapped(
            c,
            col,
            y + 20,
            760,
            20,
            tr(lang, "srvcon.fingerprint"),
            color::muted(),
        );
        y += 20 * f.regular14.line_count(tr(lang, "srvcon.fingerprint"), 760) + 4;
        f.regular14.draw(c, col, y + 14, s.fingerprint.as_str(), color::muted());
    }
}

fn main() -> i32 {
    let Ok(mut d) = Display::connect(DISPLAY) else {
        println!("srvcon: no display");
        return 1;
    };
    foddi_gfx::theme::apply(d.appearance);
    let f = Fonts::load();
    let (w, h) = (d.width as i32, d.height as i32);
    let Ok(mut screen) = d.create(w, h, 0, 0, LAYER_BACKGROUND, "") else {
        println!("srvcon: cannot make the screen");
        return 1;
    };
    let mut disk = None;
    let mut shown_code = false;
    println!("srvcon: ready, {w} x {h}");
    loop {
        let s = load(&mut disk);
        {
            let mut c = Canvas::new(screen.pixels(), w, h, w as usize);
            draw(&mut c, &f, w, h, &s);
        }
        let _ = d.present_all(&screen);
        let _ = d.show(&screen, true);
        if !s.setup_code.as_str().is_empty() && !shown_code {
            shown_code = true;
            println!("srvcon: showing the setup code and {}", s.url.as_str());
        } else if s.setup_code.as_str().is_empty() && shown_code {
            shown_code = false;
            println!("srvcon: administrator set, setup code hidden");
        }
        // Input is not used; events are dropped so the ring never fills.
        while d.next_event().is_some() {}
        syscall::sleep_ms(REFRESH_MS);
    }
}
