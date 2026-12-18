//! The window, its form and the session.
//!
//! Two threads. The window's thread owns everything on the screen. The
//! connection's thread owns the protocol client: it reads frames, copies
//! what changed into a picture both share, and tells the window which
//! area to draw; the window sends it keys, pointer positions and new
//! sizes through a channel. The window never waits for the network.

use crate::keys;
use crate::known::{self, Known};
use crate::text::{Lang, T, grouped, text};
use crate::win32::*;
use foddi_frd::control::Monitor;
use foddi_frd::layout::{MAX_SIDE, MIN_SIDE};
use foddi_frd_client::{Client, Error, Event, SignIn, button, lock};
use foddi_tls::tls::Transport;
use std::cell::RefCell;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The connection asks whether to trust a fingerprint: `wParam` 1 if it
/// differs from the one remembered, `lParam` a `*const String`. Answer 1
/// for yes. Sent, not posted: the connection waits for the user.
const WM_TRUST: u32 = WM_APP + 1;
/// How the connection goes: `wParam` a `status` code, `lParam` seconds
/// for `WAIT`.
const WM_STATUS: u32 = WM_APP + 2;
/// An area of the picture changed: `wParam` x and y, `lParam` width and
/// height, 16 bits each.
const WM_FRAME: u32 = WM_APP + 3;

mod status {
    pub const CONNECTED: usize = 0;
    pub const NO_CONNECTION: usize = 1;
    pub const WRONG: usize = 2;
    pub const WAIT: usize = 3;
    pub const IN_USE: usize = 4;
    pub const OFF: usize = 5;
    pub const ENDED: usize = 6;
    pub const LOST: usize = 7;
    pub const REFUSED: usize = 8;
    pub const OTHER_VERSION: usize = 9;
}

/// The id of the Connect button; 1 is also what Enter sends in a form.
const ID_CONNECT: usize = 1;
const FORM_WIDTH: i32 = 360;

/// What the window tells the connection.
enum Input {
    Key { usage: u16, down: bool, locks: u8 },
    Pointer { x: u16, y: u16, buttons: u8 },
    Wheel { dy: i16, dx: i16 },
    Resize { w: u16, h: u16 },
    ReleaseAll,
    Leave,
}

/// The picture of the screen, shared by the two threads.
#[derive(Default)]
struct Shared {
    w: u16,
    h: u16,
    pixels: Vec<u32>,
}

struct Session {
    input: Sender<Input>,
    shared: Arc<Mutex<Shared>>,
    /// Signed in: the window shows the desktop, not the form.
    active: bool,
    /// The user is dragging the window's border: the new size is sent
    /// when they let go.
    sizing: bool,
    /// The size last asked for.
    size: (u16, u16),
}

#[derive(Default)]
struct Ui {
    lang: Option<Lang>,
    labels: [HWND; 3],
    fields: [HWND; 3],
    connect: HWND,
    status: HWND,
    session: Option<Session>,
}

thread_local! {
    /// The window thread's state. Never borrowed across a call that can
    /// send this window a message (the window procedure runs again
    /// inside such calls).
    static UI: RefCell<Ui> = RefCell::new(Ui::default());
}

fn ui<R>(f: impl FnOnce(&mut Ui) -> R) -> R {
    UI.with(|u| f(&mut u.borrow_mut()))
}

fn lang() -> Lang {
    ui(|u| u.lang).unwrap_or(Lang::En)
}

fn low(v: isize) -> i32 {
    (v & 0xffff) as u16 as i16 as i32
}

fn high(v: isize) -> i32 {
    ((v >> 16) & 0xffff) as u16 as i16 as i32
}

fn client_size(hwnd: HWND) -> (i32, i32) {
    let mut r = RECT::default();
    // SAFETY: `r` is a valid place for the rectangle.
    unsafe { GetClientRect(hwnd, &mut r) };
    (r.right - r.left, r.bottom - r.top)
}

/// The size of the screen to ask for, for a window area of this size.
fn screen_size((w, h): (i32, i32)) -> (u16, u16) {
    let side = |v: i32| v.clamp(MIN_SIDE as i32, MAX_SIDE as i32) as u16;
    (side(w), side(h))
}

fn set_text(hwnd: HWND, s: &str) {
    let w = wide(s);
    // SAFETY: `w` is a zero-terminated UTF-16 string.
    unsafe { SetWindowTextW(hwnd, w.as_ptr()) };
}

fn get_text(hwnd: HWND) -> String {
    // SAFETY: the buffer has room for the length asked for and the zero.
    unsafe {
        let n = GetWindowTextLengthW(hwnd).max(0) as usize;
        let mut buf = vec![0u16; n + 1];
        let got = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32).max(0) as usize;
        String::from_utf16_lossy(&buf[..got.min(n)])
    }
}

// ---- the form ---------------------------------------------------------------

fn child(parent: HWND, class: &str, label: &str, style: u32, ex: u32, id: usize) -> HWND {
    let (class, label) = (wide(class), wide(label));
    // SAFETY: the strings are zero-terminated and outlive the call; the
    // parent is this thread's window.
    unsafe {
        let h = CreateWindowExW(
            ex,
            class.as_ptr(),
            label.as_ptr(),
            WS_CHILD | WS_VISIBLE | style,
            0,
            0,
            10,
            10,
            parent,
            id as HANDLE,
            GetModuleHandleW(core::ptr::null()),
            core::ptr::null(),
        );
        SendMessageW(h, WM_SETFONT, GetStockObject(DEFAULT_GUI_FONT) as usize, 1);
        h
    }
}

fn create_form(hwnd: HWND) {
    let l = lang();
    let labels =
        [T::Address, T::User, T::Password].map(|t| child(hwnd, "STATIC", text(l, t), 0, 0, 0));
    let edit = WS_TABSTOP | ES_AUTOHSCROLL;
    let fields = [
        child(hwnd, "EDIT", "", edit, WS_EX_CLIENTEDGE, 0),
        child(hwnd, "EDIT", "admin", edit, WS_EX_CLIENTEDGE, 0),
        child(hwnd, "EDIT", "", edit | ES_PASSWORD, WS_EX_CLIENTEDGE, 0),
    ];
    let connect =
        child(hwnd, "BUTTON", text(l, T::Connect), WS_TABSTOP | BS_DEFPUSHBUTTON, 0, ID_CONNECT);
    let status = child(hwnd, "STATIC", "", 0, 0, 0);
    ui(|u| {
        (u.labels, u.fields, u.connect, u.status) = (labels, fields, connect, status);
    });
    place_form(hwnd);
    // SAFETY: a window of this thread.
    unsafe { SetFocus(fields[0]) };
}

/// Puts the form in the middle of the window.
fn place_form(hwnd: HWND) {
    let (labels, fields, connect, status) = ui(|u| (u.labels, u.fields, u.connect, u.status));
    let (w, h) = client_size(hwnd);
    let x = (w - FORM_WIDTH) / 2;
    let mut y = (h - 300).max(0) / 2;
    let put = |h: HWND, y: i32, height: i32| {
        // SAFETY: a child window of this thread.
        unsafe { MoveWindow(h, x, y, FORM_WIDTH, height, 1) };
    };
    for (label, field) in labels.iter().zip(fields) {
        put(*label, y, 18);
        put(field, y + 20, 24);
        y += 58;
    }
    put(connect, y + 4, 30);
    put(status, y + 48, 72);
}

fn show_form(hwnd: HWND, visible: bool) {
    let (labels, fields, connect, status) = ui(|u| (u.labels, u.fields, u.connect, u.status));
    let cmd = if visible { SW_SHOW } else { SW_HIDE };
    for h in labels.into_iter().chain(fields).chain([connect, status]) {
        // SAFETY: child windows of this thread.
        unsafe { ShowWindow(h, cmd) };
    }
    // SAFETY: as above.
    unsafe {
        SetFocus(if visible { fields[2] } else { hwnd });
        InvalidateRect(hwnd, core::ptr::null(), 1);
    }
}

fn enable_form(enabled: bool) {
    let (fields, connect) = ui(|u| (u.fields, u.connect));
    for h in fields.into_iter().chain([connect]) {
        // SAFETY: child windows of this thread.
        unsafe { EnableWindow(h, enabled as i32) };
    }
}

fn connect(hwnd: HWND) {
    if ui(|u| u.session.is_some()) {
        return;
    }
    let (fields, status) = ui(|u| (u.fields, u.status));
    let [address, user, password] = fields.map(get_text);
    if address.trim().is_empty() || user.is_empty() {
        return;
    }
    set_text(fields[2], "");
    set_text(status, text(lang(), T::Connecting));
    enable_form(false);
    let (input, rx) = mpsc::channel();
    let shared = Arc::new(Mutex::new(Shared::default()));
    let size = screen_size(client_size(hwnd));
    ui(|u| {
        u.session =
            Some(Session { input, shared: shared.clone(), active: false, sizing: false, size });
    });
    // SAFETY: asks for this thread's keyboard layout; no pointers.
    let layout = match unsafe { GetKeyboardLayout(0) } as usize & 0x3ff {
        0x10 => "it",
        _ => "us",
    };
    let job = Job { hwnd, address: known::with_port(&address), user, layout, size };
    std::thread::spawn(move || {
        let code = job.run(password, rx, shared);
        // SAFETY: posting to a window handle is allowed from any thread;
        // a window that is gone makes the call fail, nothing else.
        unsafe { PostMessageW(job.hwnd, WM_STATUS, code.0, code.1) };
    });
}

// ---- the connection's thread ---------------------------------------------------

struct Tcp(TcpStream);

impl Transport for Tcp {
    fn send(&mut self, data: &[u8]) -> Result<(), i64> {
        self.0.write_all(data).map_err(|_| -5)
    }

    fn recv(&mut self, buf: &mut [u8]) -> Result<usize, i64> {
        self.0.read(buf).map_err(|_| -5)
    }
}

fn random(out: &mut [u8]) {
    // SAFETY: the buffer is valid for its length; the system's preferred
    // generator needs no handle.
    let status = unsafe {
        BCryptGenRandom(0, out.as_mut_ptr(), out.len() as u32, BCRYPT_USE_SYSTEM_PREFERRED_RNG)
    };
    // Without random bytes no connection may be made.
    assert!(status >= 0, "no random bytes from the system");
}

/// Where the trusted servers are remembered.
fn known_file() -> Option<std::path::PathBuf> {
    let dir = std::path::PathBuf::from(std::env::var_os("APPDATA")?).join("FoddiOS Remote");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir.join("servers.txt"))
}

/// True when the socket has data (or was closed), waiting for it at most
/// `limit`. With `select`, because a receive that times out leaves a
/// Windows socket in a state its documentation does not define.
fn readable(stream: &TcpStream, limit: Duration) -> bool {
    use std::os::windows::io::AsRawSocket;
    let mut set = FD_SET { fd_count: 1, fd_array: [0; 64] };
    set.fd_array[0] = stream.as_raw_socket() as usize;
    let timeout = TIMEVAL { tv_sec: 0, tv_usec: limit.as_micros().min(999_999) as i32 };
    // SAFETY: the set and the timeout are valid for the call; the other
    // sets are not asked for.
    unsafe { select(0, &mut set, core::ptr::null_mut(), core::ptr::null_mut(), &timeout) > 0 }
}

struct Job {
    hwnd: HWND,
    address: String,
    user: String,
    layout: &'static str,
    size: (u16, u16),
}

impl Job {
    /// Asks the user, on the window's thread, whether to trust the
    /// server; remembers a yes.
    fn trust(&self, fingerprint: &[u8; 32]) -> bool {
        let hex: String = fingerprint.iter().map(|b| format!("{b:02x}")).collect();
        let file = known_file();
        let list = file.as_ref().and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_default();
        let changed = match known::look_up(&list, &self.address, &hex) {
            Known::Same => return true,
            Known::New => 0,
            Known::Changed => 1,
        };
        // SAFETY: `hex` lives until SendMessageW returns, which is after
        // the window's thread has used it.
        let yes =
            unsafe { SendMessageW(self.hwnd, WM_TRUST, changed, &hex as *const String as isize) };
        if yes == 1
            && let Some(f) = file
        {
            let _ = std::fs::write(f, known::remember(&list, &self.address, &hex));
        }
        yes == 1
    }

    /// Runs the connection until it ends; returns the status to show.
    /// The password is dropped once the server has answered the sign-in.
    fn run(
        &self,
        password: String,
        rx: Receiver<Input>,
        shared: Arc<Mutex<Shared>>,
    ) -> (usize, isize) {
        let failed = (status::NO_CONNECTION, 0);
        let Some(stream) = self
            .address
            .to_socket_addrs()
            .ok()
            .and_then(|mut a| a.next())
            .and_then(|a| TcpStream::connect_timeout(&a, Duration::from_secs(8)).ok())
        else {
            return failed;
        };
        let _ = stream.set_nodelay(true);
        let Ok(watch) = stream.try_clone() else { return failed };
        let pin = |f: &[u8; 32]| self.trust(f);
        let mut c = match Client::connect(Tcp(stream), random, &pin, &computer_name()) {
            Ok(c) => c,
            Err(Error::Tls(foddi_tls::Error::UnknownIssuer)) => return (status::REFUSED, 0),
            Err(Error::Version(_)) => return (status::OTHER_VERSION, 0),
            Err(_) => return failed,
        };
        let answer = c.sign_in(&self.user, password.as_bytes());
        drop(password);
        match answer {
            Ok(SignIn::Welcome { .. }) => {}
            Ok(SignIn::Wrong) => return (status::WRONG, 0),
            Ok(SignIn::Wait(seconds)) => return (status::WAIT, seconds as isize),
            Ok(SignIn::InUse) => return (status::IN_USE, 0),
            Ok(SignIn::Off) => return (status::OFF, 0),
            Err(_) => return (status::LOST, 0),
        }
        let monitor =
            |(w, h): (u16, u16)| [Monitor { x: 0, y: 0, w, h, scale: 100, primary: true }];
        if c.keyboard(self.layout).is_err() || c.monitors(&monitor(self.size)).is_err() {
            return (status::LOST, 0);
        }
        // SAFETY: as in `connect`.
        unsafe { PostMessageW(self.hwnd, WM_STATUS, status::CONNECTED, 0) };
        loop {
            // What the window asked for goes out first.
            loop {
                let sent = match rx.try_recv() {
                    Ok(Input::Key { usage, down, locks }) => c.key(usage, down, locks),
                    Ok(Input::Pointer { x, y, buttons }) => c.pointer(0, x, y, buttons),
                    Ok(Input::Wheel { dy, dx }) => c.wheel(0, dy, dx),
                    Ok(Input::Resize { w, h }) => c.monitors(&monitor((w, h))),
                    Ok(Input::ReleaseAll) => c.release_all(),
                    Ok(Input::Leave) | Err(TryRecvError::Disconnected) => {
                        c.leave();
                        return (status::ENDED, 0);
                    }
                    Err(TryRecvError::Empty) => break,
                };
                if sent.is_err() {
                    return (status::LOST, 0);
                }
            }
            if !c.waiting() && !readable(&watch, Duration::from_millis(4)) {
                continue;
            }
            match c.step() {
                Ok(Event::Layout) => {
                    if let (Some(s), Ok(mut p)) = (c.screen(0), shared.lock()) {
                        (p.w, p.h) = (s.picture.width(), s.picture.height());
                        p.pixels = vec![0; p.w as usize * p.h as usize];
                    }
                }
                Ok(Event::Frame { screen: 0, changed }) => {
                    let (Some(s), Ok(mut p)) = (c.screen(0), shared.lock()) else { continue };
                    let stride = s.picture.width() as usize;
                    if p.pixels.len() != s.picture.pixels().len() {
                        continue;
                    }
                    for row in changed.y as usize..(changed.y + changed.h) as usize {
                        let at = row * stride + changed.x as usize;
                        let run = at..at + changed.w as usize;
                        p.pixels[run.clone()].copy_from_slice(&s.picture.pixels()[run]);
                    }
                    drop(p);
                    let at = changed.x as usize | (changed.y as usize) << 16;
                    let size = changed.w as isize | (changed.h as isize) << 16;
                    // SAFETY: as in `connect`.
                    unsafe { PostMessageW(self.hwnd, WM_FRAME, at, size) };
                }
                Ok(Event::Bye(_)) => return (status::ENDED, 0),
                Ok(_) => {}
                Err(_) => return (status::LOST, 0),
            }
        }
    }
}

/// This computer's name, shown on the FoddiOS machine.
fn computer_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows".into())
}

// ---- the session, on the window's thread ---------------------------------------

fn send(input: Input) {
    ui(|u| {
        if let Some(s) = u.session.as_ref().filter(|s| s.active) {
            let _ = s.input.send(input);
        }
    });
}

fn active() -> bool {
    ui(|u| u.session.as_ref().is_some_and(|s| s.active))
}

/// Asks for a screen as large as the window, if that changed.
fn resize(hwnd: HWND) {
    let size = screen_size(client_size(hwnd));
    ui(|u| {
        if let Some(s) = u.session.as_mut().filter(|s| s.active && !s.sizing && s.size != size) {
            s.size = size;
            let _ = s.input.send(Input::Resize { w: size.0, h: size.1 });
        }
    });
}

fn locks() -> u8 {
    // SAFETY: reads the state of three keys; no pointers.
    let on = |key| unsafe { GetKeyState(key) } & 1 != 0;
    (if on(VK_CAPITAL) { lock::CAPS } else { 0 })
        | (if on(VK_NUMLOCK) { lock::NUM } else { 0 })
        | (if on(VK_SCROLL) { lock::SCROLL } else { 0 })
}

fn paint(hwnd: HWND) {
    let shared = ui(|u| u.session.as_ref().map(|s| s.shared.clone()));
    // SAFETY: the paint structure is valid for BeginPaint and EndPaint;
    // the picture's pixels are `w * h` 32-bit values, which is what the
    // header says, and stay locked while the system reads them.
    unsafe {
        let mut ps: PAINTSTRUCT = core::mem::zeroed();
        let hdc = BeginPaint(hwnd, &mut ps);
        let (cw, ch) = client_size(hwnd);
        let (mut pw, mut ph) = (0, 0);
        if let Some(Ok(p)) = shared.as_ref().map(|s| s.lock())
            && p.w > 0
            && p.pixels.len() == p.w as usize * p.h as usize
        {
            (pw, ph) = (p.w as i32, p.h as i32);
            let header = BITMAPINFOHEADER {
                biSize: core::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: pw,
                // Negative: the first row is the top one.
                biHeight: -ph,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: 0,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            };
            SetDIBitsToDevice(
                hdc,
                0,
                0,
                pw as u32,
                ph as u32,
                0,
                0,
                0,
                ph as u32,
                p.pixels.as_ptr().cast(),
                &header,
                DIB_RGB_COLORS,
            );
        }
        // What the picture does not cover (while a new size is on its way).
        let black = GetStockObject(BLACK_BRUSH);
        if pw < cw {
            FillRect(hdc, &RECT { left: pw, top: 0, right: cw, bottom: ch }, black);
        }
        if ph < ch {
            FillRect(hdc, &RECT { left: 0, top: ph, right: pw.min(cw), bottom: ch }, black);
        }
        EndPaint(hwnd, &ps);
    }
}

fn pointer(hwnd: HWND, w: WPARAM, l: LPARAM) {
    let mut buttons = 0;
    for (flag, bit) in [
        (MK_LBUTTON, button::LEFT),
        (MK_RBUTTON, button::RIGHT),
        (MK_MBUTTON, button::MIDDLE),
        (MK_XBUTTON1, button::BACK),
        (MK_XBUTTON2, button::FORWARD),
    ] {
        if w & flag != 0 {
            buttons |= bit;
        }
    }
    // While a button is down the pointer stays ours outside the window.
    // SAFETY: a window of this thread.
    unsafe {
        if buttons != 0 {
            SetCapture(hwnd);
        } else {
            ReleaseCapture();
        }
    }
    let size = ui(|u| u.session.as_ref().map(|s| s.size)).unwrap_or((1, 1));
    let x = low(l).clamp(0, size.0 as i32 - 1) as u16;
    let y = high(l).clamp(0, size.1 as i32 - 1) as u16;
    send(Input::Pointer { x, y, buttons });
}

/// For the AltGr key Windows reports a left Control first and then the
/// right Alt, in two messages with the same time. The Control is not a
/// key the user pressed: with it, AltGr characters would arrive as
/// Control shortcuts. True when the message being handled is that one.
fn altgr_follows(hwnd: HWND) -> bool {
    let mut next = MSG::default();
    // SAFETY: `next` is a valid place for a message; nothing is removed
    // from the queue.
    unsafe {
        PeekMessageW(&mut next, hwnd, WM_KEYDOWN, WM_SYSKEYUP, 0) != 0
            && next.wParam == VK_MENU
            && next.lParam >> 24 & 1 != 0
            && next.time == GetMessageTime() as u32
    }
}

/// A session message; `None` leaves it to the system.
fn session_message(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
    match msg {
        WM_PAINT => paint(hwnd),
        WM_ERASEBKGND => return Some(1),
        WM_FRAME => {
            let (x, y) = ((w & 0xffff) as i32, (w >> 16 & 0xffff) as i32);
            let (cw, ch) = ((l & 0xffff) as i32, (l >> 16 & 0xffff) as i32);
            let r = RECT { left: x, top: y, right: x + cw, bottom: y + ch };
            // SAFETY: `r` is valid for the call.
            unsafe { InvalidateRect(hwnd, &r, 0) };
        }
        WM_MOUSEMOVE..=WM_XBUTTONUP if msg != WM_MOUSEWHEEL => pointer(hwnd, w, l),
        // Windows counts a turn away from the user as positive; the
        // protocol counts towards the user.
        WM_MOUSEWHEEL => {
            send(Input::Wheel { dy: (high(w as isize) as i16).saturating_neg(), dx: 0 })
        }
        WM_MOUSEHWHEEL => send(Input::Wheel { dy: 0, dx: high(w as isize) as i16 }),
        WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP => {
            // Alt+F4 stays this window's.
            if msg == WM_SYSKEYDOWN && w == VK_F4 {
                return None;
            }
            let (code, extended) = ((l >> 16 & 0xff) as u8, l >> 24 & 1 != 0);
            if w == VK_CONTROL && !extended && altgr_follows(hwnd) {
                return Some(0);
            }
            if let Some(usage) = keys::usage(code, extended) {
                let down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
                send(Input::Key { usage, down, locks: locks() });
            }
        }
        WM_KILLFOCUS => send(Input::ReleaseAll),
        WM_ENTERSIZEMOVE | WM_EXITSIZEMOVE => {
            ui(|u| {
                if let Some(s) = u.session.as_mut() {
                    s.sizing = msg == WM_ENTERSIZEMOVE;
                }
            });
            resize(hwnd);
        }
        WM_SIZE if w != SIZE_MINIMIZED => resize(hwnd),
        _ => return None,
    }
    Some(0)
}

/// The connection reported `code`: the desktop, or the form with a line
/// that says why not.
fn on_status(hwnd: HWND, code: usize, extra: isize) {
    if code == status::CONNECTED {
        ui(|u| {
            if let Some(s) = u.session.as_mut() {
                s.active = true;
            }
        });
        show_form(hwnd, false);
        return;
    }
    let was_active = active();
    ui(|u| u.session = None);
    let l = lang();
    let line = match code {
        status::WRONG => text(l, T::Wrong).into(),
        status::WAIT => format!("{} {extra}", text(l, T::Wait)),
        status::IN_USE => text(l, T::InUse).into(),
        status::OFF => text(l, T::Off).into(),
        status::ENDED => text(l, T::Ended).into(),
        status::LOST => text(l, T::Lost).into(),
        status::REFUSED => text(l, T::Refused).into(),
        status::OTHER_VERSION => text(l, T::OtherVersion).into(),
        _ => String::from(text(l, T::NoConnection)),
    };
    set_text(ui(|u| u.status), &line);
    enable_form(true);
    if was_active {
        // SAFETY: no pointers.
        unsafe { ReleaseCapture() };
    }
    show_form(hwnd, true);
    place_form(hwnd);
}

fn on_trust(hwnd: HWND, changed: bool, fingerprint: &str) -> bool {
    let l = lang();
    let question = text(l, if changed { T::TrustChanged } else { T::TrustNew });
    let (body, title) =
        (wide(&question.replace("{}", &grouped(fingerprint))), wide(text(l, T::Title)));
    // "No" is the answer of a key pressed without reading.
    let kind = MB_YESNO | MB_DEFBUTTON2 | if changed { MB_ICONWARNING } else { MB_ICONQUESTION };
    // SAFETY: zero-terminated strings that outlive the call.
    unsafe { MessageBoxW(hwnd, body.as_ptr(), title.as_ptr(), kind) == IDYES }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_TRUST => {
            // SAFETY: the sender keeps the string alive until this
            // returns (see `Job::trust`).
            let fingerprint = unsafe { &*(l as *const String) };
            return on_trust(hwnd, w == 1, fingerprint) as LRESULT;
        }
        WM_STATUS => {
            on_status(hwnd, w, l);
            return 0;
        }
        WM_CLOSE => {
            send(Input::Leave);
            // SAFETY: this thread's window.
            unsafe { DestroyWindow(hwnd) };
            return 0;
        }
        WM_DESTROY => {
            // SAFETY: no pointers.
            unsafe { PostQuitMessage(0) };
            return 0;
        }
        WM_GETMINMAXINFO => {
            // Room for the smallest screen the server makes, and the form.
            let mut r = RECT { left: 0, top: 0, right: 480, bottom: 360 };
            // SAFETY: `r` is valid; for this message `l` points to the
            // system's MINMAXINFO.
            unsafe {
                AdjustWindowRectEx(&mut r, WS_OVERLAPPEDWINDOW, 0, 0);
                (*(l as *mut MINMAXINFO)).ptMinTrackSize =
                    POINT { x: r.right - r.left, y: r.bottom - r.top };
            }
            return 0;
        }
        _ => {}
    }
    if active() {
        if let Some(result) = session_message(hwnd, msg, w, l) {
            return result;
        }
    } else {
        match msg {
            WM_COMMAND if w & 0xffff == ID_CONNECT && w >> 16 == BN_CLICKED => {
                connect(hwnd);
                return 0;
            }
            WM_SIZE if ui(|u| u.connect) != 0 => place_form(hwnd),
            _ => {}
        }
    }
    // SAFETY: the arguments are the ones this procedure was given.
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

pub fn run() {
    // SAFETY: asks for the language of the user's interface; no pointers.
    let italian = unsafe { GetUserDefaultUILanguage() } & 0x3ff == 0x10;
    ui(|u| u.lang = Some(if italian { Lang::It } else { Lang::En }));
    let (class, title) = (wide("FoddiOSRemote"), wide(text(lang(), T::Title)));
    // SAFETY: the class and the strings it points to live until the
    // message loop ends; the window procedure has the required signature.
    unsafe {
        let instance = GetModuleHandleW(core::ptr::null());
        let wc = WNDCLASSEXW {
            cbSize: core::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(window_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: instance,
            hIcon: 0,
            hCursor: LoadCursorW(0, IDC_ARROW),
            hbrBackground: COLOR_WINDOW + 1,
            lpszMenuName: core::ptr::null(),
            lpszClassName: class.as_ptr(),
            hIconSm: 0,
        };
        if RegisterClassExW(&wc) == 0 {
            return;
        }
        let hwnd = CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1280,
            800,
            0,
            0,
            instance,
            core::ptr::null(),
        );
        if hwnd == 0 {
            return;
        }
        create_form(hwnd);
        ShowWindow(hwnd, SW_SHOW);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, 0, 0, 0) > 0 {
            // In the form Tab and Enter work as in a dialog; in a
            // session every key goes to the FoddiOS machine, as a
            // position: no translation to characters here.
            if !active() {
                if IsDialogMessageW(hwnd, &mut msg) == 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            } else {
                DispatchMessageW(&msg);
            }
        }
    }
}
