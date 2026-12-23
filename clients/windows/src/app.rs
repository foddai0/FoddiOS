//! The window, its form and the session.
//!
//! In a window the FoddiOS machine gets one screen, as large as the
//! window. In full screen (Ctrl+Alt+Enter, or the window's menu) it gets
//! one screen for each monitor of this computer that is in use, each
//! shown by a window of its own without a border; a small bar at the top
//! edge chooses the monitors and leaves full screen.
//!
//! Two threads. The window's thread owns everything on the screen. The
//! connection's thread owns the protocol client: it reads frames, copies
//! what changed into a picture both share, and tells the window which
//! area to draw; the window sends it keys, pointer positions and new
//! sizes through a channel. The window never waits for the network.

use crate::keys;
use crate::known::{self, Known};
use crate::screens::{self, Display};
use crate::text::{Lang, T, grouped, text};
use crate::win32::*;
use foddi_frd::control::Monitor;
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
/// An area of a picture changed: `wParam` x and y, 16 bits each, then
/// the monitor's number; `lParam` width and height, 16 bits each.
const WM_FRAME: u32 = WM_APP + 3;
/// The server made new screens: every window is drawn again.
const WM_LAYOUT: u32 = WM_APP + 4;
/// A button of the bar was pressed: `wParam` its id. Posted, so that the
/// bar is not rebuilt while it handles its own click.
const WM_BAR: u32 = WM_APP + 5;
/// The server's clipboard text arrived (it waits in `Shared`).
const WM_CLIP: u32 = WM_APP + 6;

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
    pub const LEFT: usize = 10;
}

/// The id of the Connect button; 1 is also what Enter sends in a form.
const ID_CONNECT: usize = 1;
const FORM_WIDTH: i32 = 360;
/// The window menu's entry for full screen (the system keeps the low
/// four bits of such ids for itself).
const ID_FULL: usize = 0x0010;
/// The window menu's "Share the clipboard" entry.
const ID_CLIP: usize = 0x0020;
/// The bar's buttons: a monitor's number is added to the first.
const ID_MONITOR: usize = 100;
const ID_WINDOW: usize = 200;
const ID_MINIMIZE: usize = 201;
const ID_DISCONNECT: usize = 202;

/// What the window tells the connection.
enum Input {
    Key {
        usage: u16,
        down: bool,
        locks: u8,
    },
    /// `monitor` counts in the list last sent.
    Pointer {
        monitor: u8,
        x: u16,
        y: u16,
        buttons: u8,
    },
    Wheel {
        monitor: u8,
        dy: i16,
        dx: i16,
    },
    Monitors(Vec<Monitor>),
    /// The Windows clipboard's text changed.
    Clipboard(String),
    ReleaseAll,
    Leave,
}

/// What one monitor shows.
#[derive(Default)]
struct Shown {
    w: u16,
    h: u16,
    pixels: Vec<u32>,
}

/// The pictures of the screens, shared by the two threads: one for each
/// monitor of the list last sent, in its order.
#[derive(Default)]
struct Shared {
    monitors: Vec<Shown>,
    /// Clipboard text from the server, until the window's thread puts it
    /// on the Windows clipboard.
    clipboard: Option<String>,
}

struct Session {
    input: Sender<Input>,
    shared: Arc<Mutex<Shared>>,
    /// Signed in: the window shows the desktop, not the form.
    active: bool,
    /// The user is dragging the window's border: the new size is sent
    /// when they let go.
    sizing: bool,
    /// The monitors last asked for.
    monitors: Vec<Monitor>,
    /// The monitor the pointer was last on.
    pointer: u8,
    /// The pointer report last sent: monitor, place, buttons.
    sent: (u8, u16, u16, u8),
    /// The Windows clipboard's text was offered when the session began.
    offered: bool,
}

#[derive(Default)]
struct Ui {
    lang: Option<Lang>,
    labels: [HWND; 3],
    fields: [HWND; 3],
    connect: HWND,
    status: HWND,
    session: Option<Session>,
    /// The main window, and its font and dots per inch.
    main: HWND,
    font: HANDLE,
    dpi: i32,
    /// The windows that show screens, one per monitor of the list sent.
    /// The first is the main window.
    views: Vec<HWND>,
    /// Full screen: the monitors in use, one per view, and every monitor
    /// of the computer in the order of the bar's numbers.
    full: bool,
    places: Vec<Display>,
    all: Vec<Display>,
    /// Monitors the user turned off on the bar, by number.
    off: Vec<bool>,
    /// Where the window was before full screen.
    restore: RECT,
    bar: HWND,
    hook: HANDLE,
    /// System keys taken by the hook while down (virtual key codes).
    taken: Vec<u32>,
    /// The main window is told about clipboard changes.
    listening: bool,
    /// The text this program last put on the Windows clipboard: the
    /// change it causes is not sent back to the server.
    clip_put: Option<String>,
    /// The user turned clipboard sharing off in the window menu.
    clip_off: bool,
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

/// The one monitor to ask for in a window: as large as its inside.
fn window_monitor(hwnd: HWND) -> Vec<Monitor> {
    let (w, h) = client_size(hwnd);
    // SAFETY: a window handle; no pointers.
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    vec![Monitor {
        x: 0,
        y: 0,
        w: screens::side(w),
        h: screens::side(h),
        scale: screens::scale(dpi),
        primary: true,
    }]
}

/// `v` pixels of a 96 dots per inch design, on the main window's monitor.
fn scaled(v: i32) -> i32 {
    v * ui(|u| u.dpi).max(96) / 96
}

/// Makes the font for the monitor the main window is on.
fn make_font(hwnd: HWND) {
    let face = wide("Segoe UI");
    // SAFETY: the name is zero-terminated; the old font is no longer
    // selected anywhere once every child has the new one (see callers).
    unsafe {
        let dpi = GetDpiForWindow(hwnd) as i32;
        let font =
            CreateFontW(-(9 * dpi / 72), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 0, 0, face.as_ptr());
        ui(|u| (u.dpi, u.font) = (dpi, font));
    }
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
        SendMessageW(h, WM_SETFONT, ui(|u| u.font) as usize, 1);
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
    let x = (w - scaled(FORM_WIDTH)) / 2;
    let mut y = (h - scaled(300)).max(0) / 2;
    let put = |h: HWND, y: i32, height: i32| {
        // SAFETY: a child window of this thread.
        unsafe { MoveWindow(h, x, y, scaled(FORM_WIDTH), scaled(height), 1) };
    };
    for (label, field) in labels.iter().zip(fields) {
        put(*label, y, 18);
        put(field, y + scaled(20), 24);
        y += scaled(58);
    }
    put(connect, y + scaled(4), 30);
    put(status, y + scaled(48), 72);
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
    let monitors = window_monitor(hwnd);
    ui(|u| {
        u.session = Some(Session {
            input,
            shared: shared.clone(),
            active: false,
            sizing: false,
            monitors: monitors.clone(),
            pointer: 0,
            sent: (0, u16::MAX, u16::MAX, 0),
            offered: false,
        });
    });
    // SAFETY: asks for this thread's keyboard layout; no pointers.
    let layout = match unsafe { GetKeyboardLayout(0) } as usize & 0x3ff {
        0x10 => "it",
        _ => "us",
    };
    let clipboard = !ui(|u| u.clip_off);
    let job = Job { hwnd, address: known::with_port(&address), user, layout, monitors, clipboard };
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
    monitors: Vec<Monitor>,
    /// The clipboard is shared with the server (the window menu's
    /// choice when the connection was made).
    clipboard: bool,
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
        let mut features = foddi_frd_client::FEATURES;
        if !self.clipboard {
            features &= !foddi_frd::feature::CLIPBOARD_TEXT;
        }
        let name = computer_name();
        let mut c = match Client::connect_with(Tcp(stream), random, &pin, &name, features) {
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
        if c.keyboard(self.layout).is_err() || c.monitors(&self.monitors).is_err() {
            return (status::LOST, 0);
        }
        // SAFETY: as in `connect`.
        unsafe { PostMessageW(self.hwnd, WM_STATUS, status::CONNECTED, 0) };
        loop {
            // What the window asked for goes out first.
            loop {
                let sent = match rx.try_recv() {
                    Ok(Input::Key { usage, down, locks }) => c.key(usage, down, locks),
                    // A monitor the server made no screen for (it
                    // makes a limited number) takes no input.
                    Ok(Input::Pointer { monitor, x, y, buttons }) => match screen_of(&c, monitor) {
                        Some(screen) => c.pointer(screen, x, y, buttons),
                        None => Ok(()),
                    },
                    Ok(Input::Wheel { monitor, dy, dx }) => match screen_of(&c, monitor) {
                        Some(screen) => c.wheel(screen, dy, dx),
                        None => Ok(()),
                    },
                    Ok(Input::Monitors(list)) => c.monitors(&list),
                    Ok(Input::Clipboard(text)) => c.set_clipboard(&text),
                    Ok(Input::ReleaseAll) => c.release_all(),
                    Ok(Input::Leave) | Err(TryRecvError::Disconnected) => {
                        c.leave();
                        return (status::LEFT, 0);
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
                    if let Ok(mut p) = shared.lock() {
                        p.monitors.clear();
                        for s in c.screens() {
                            let m = s.place.monitor as usize;
                            if p.monitors.len() <= m {
                                p.monitors.resize_with(m + 1, Shown::default);
                            }
                            let (w, h) = (s.picture.width(), s.picture.height());
                            p.monitors[m] =
                                Shown { w, h, pixels: vec![0; w as usize * h as usize] };
                        }
                    }
                    // SAFETY: as in `connect`.
                    unsafe { PostMessageW(self.hwnd, WM_LAYOUT, 0, 0) };
                }
                Ok(Event::Frame { screen, changed }) => {
                    let (Some(s), Ok(mut p)) = (c.screen(screen), shared.lock()) else { continue };
                    let m = s.place.monitor as usize;
                    let stride = s.picture.width() as usize;
                    let Some(shown) = p.monitors.get_mut(m) else { continue };
                    if shown.pixels.len() != s.picture.pixels().len() {
                        continue;
                    }
                    for row in changed.y as usize..(changed.y + changed.h) as usize {
                        let at = row * stride + changed.x as usize;
                        let run = at..at + changed.w as usize;
                        shown.pixels[run.clone()].copy_from_slice(&s.picture.pixels()[run]);
                    }
                    drop(p);
                    let at = changed.x as usize | (changed.y as usize) << 16 | m << 32;
                    let size = changed.w as isize | (changed.h as isize) << 16;
                    // SAFETY: as in `connect`.
                    unsafe { PostMessageW(self.hwnd, WM_FRAME, at, size) };
                }
                Ok(Event::Clipboard) => {
                    if let Ok(mut p) = shared.lock() {
                        p.clipboard = Some(c.clipboard().into());
                    }
                    // SAFETY: as in `connect`.
                    unsafe { PostMessageW(self.hwnd, WM_CLIP, 0, 0) };
                }
                Ok(Event::Bye(_)) => return (status::ENDED, 0),
                Ok(_) => {}
                Err(_) => return (status::LOST, 0),
            }
        }
    }
}

/// The number of the screen the server made for monitor `monitor`.
fn screen_of(c: &Client<Tcp>, monitor: u8) -> Option<u8> {
    c.screens().iter().position(|s| s.place.monitor == monitor).map(|i| i as u8)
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

/// The text on the Windows clipboard, empty if it holds none.
fn clip_read() -> Option<String> {
    let main = ui(|u| u.main);
    // SAFETY: the clipboard is opened for this thread's window and closed
    // before returning; the memory of its text is locked while it is
    // read, for at most the size Windows gives for it.
    unsafe {
        if OpenClipboard(main) == 0 {
            return None;
        }
        let mem = GetClipboardData(CF_UNICODETEXT);
        let mut text = String::new();
        if mem != 0 {
            let at = GlobalLock(mem) as *const u16;
            if !at.is_null() {
                let wide = core::slice::from_raw_parts(at, GlobalSize(mem) / 2);
                text = crate::clip::to_frd(wide);
                GlobalUnlock(mem);
            }
        }
        CloseClipboard();
        Some(text)
    }
}

/// The Windows clipboard changed: its text goes to the server, unless it
/// is the text that just came from there.
fn clip_changed() {
    if !active() || ui(|u| u.clip_off) {
        return;
    }
    let Some(mut text) = clip_read() else { return };
    // What a password manager marks as not to be watched stays here: the
    // server is told only that the clipboard holds no text for it.
    let private = wide("ExcludeClipboardContentFromMonitorProcessing");
    // SAFETY: `private` is a zero-terminated string valid for the call.
    if unsafe { IsClipboardFormatAvailable(RegisterClipboardFormatW(private.as_ptr())) } != 0 {
        text.clear();
    }
    if ui(|u| u.clip_put.as_deref() == Some(text.as_str())) {
        return;
    }
    ui(|u| u.clip_put = None);
    send(Input::Clipboard(text));
}

/// Puts text from the server on the Windows clipboard.
fn clip_put(text: &str) {
    let text16 = crate::clip::to_windows(text);
    let main = ui(|u| u.main);
    ui(|u| u.clip_put = Some(text.into()));
    // SAFETY: the memory is allocated with room for `text16`, locked while
    // it is filled, and belongs to Windows once SetClipboardData took it;
    // otherwise it is freed here.
    unsafe {
        let mem = GlobalAlloc(GMEM_MOVEABLE, text16.len() * 2);
        if mem == 0 {
            return;
        }
        let at = GlobalLock(mem) as *mut u16;
        if at.is_null() {
            GlobalFree(mem);
            return;
        }
        core::ptr::copy_nonoverlapping(text16.as_ptr(), at, text16.len());
        GlobalUnlock(mem);
        if OpenClipboard(main) == 0 {
            GlobalFree(mem);
            return;
        }
        EmptyClipboard();
        if SetClipboardData(CF_UNICODETEXT, mem) == 0 {
            GlobalFree(mem);
        }
        // Text from the FoddiOS machine is not for Windows's clipboard
        // history or its sync between devices.
        for name in ["CanIncludeInClipboardHistory", "CanUploadToCloudClipboard"] {
            let name = wide(name);
            let format = RegisterClipboardFormatW(name.as_ptr());
            let no = GlobalAlloc(GMEM_MOVEABLE, 4);
            if format == 0 || no == 0 {
                continue;
            }
            let at = GlobalLock(no) as *mut u32;
            if at.is_null() {
                GlobalFree(no);
                continue;
            }
            at.write(0);
            GlobalUnlock(no);
            if SetClipboardData(format, no) == 0 {
                GlobalFree(no);
            }
        }
        CloseClipboard();
    }
}

fn active() -> bool {
    ui(|u| u.session.as_ref().is_some_and(|s| s.active))
}

/// Which monitor of the list sent this window shows.
fn view_of(hwnd: HWND) -> Option<usize> {
    ui(|u| u.views.iter().position(|&v| v == hwnd))
}

/// Asks for `monitors`, if that is not what the server already has.
fn ask(monitors: Vec<Monitor>) {
    ui(|u| {
        if let Some(s) = u.session.as_mut().filter(|s| s.active && s.monitors != monitors) {
            s.monitors = monitors.clone();
            let _ = s.input.send(Input::Monitors(monitors));
        }
    });
}

/// In a window: asks for a screen as large as the window, if that
/// changed and the user is not still dragging the border.
fn resize(hwnd: HWND) {
    let (main, full, sizing) =
        ui(|u| (u.main, u.full, u.session.as_ref().is_some_and(|s| s.sizing)));
    if hwnd == main && !full && !sizing {
        ask(window_monitor(hwnd));
    }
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
    let view = view_of(hwnd).unwrap_or(0);
    // SAFETY: the paint structure is valid for BeginPaint and EndPaint;
    // the picture's pixels are `w * h` 32-bit values, which is what the
    // header says, and stay locked while the system reads them.
    unsafe {
        let mut ps: PAINTSTRUCT = core::mem::zeroed();
        let hdc = BeginPaint(hwnd, &mut ps);
        let (cw, ch) = client_size(hwnd);
        let (mut pw, mut ph) = (0, 0);
        if let Some(Ok(all)) = shared.as_ref().map(|s| s.lock())
            && let Some(p) = all.monitors.get(view)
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
    // Only when that changes: taking or giving back the pointer makes
    // the system report its place again, and doing it for every report
    // would never end.
    // SAFETY: windows of this thread; no pointers.
    unsafe {
        let held = GetCapture() == hwnd;
        if buttons != 0 && !held {
            SetCapture(hwnd);
        } else if buttons == 0 && held {
            ReleaseCapture();
        }
    }
    let (full, places) = ui(|u| (u.full, u.places.clone()));
    let (monitor, x, y) = if full {
        // With a button down the pointer may be on another monitor than
        // this window's (a FoddiOS window dragged from screen to screen):
        // the monitor is found from the place on the Windows desktop.
        let mut p = POINT { x: low(l), y: high(l) };
        // SAFETY: `p` is valid for the call.
        unsafe { ClientToScreen(hwnd, &mut p) };
        let Some(found) = screens::at(&places, p.x, p.y) else { return };
        found
    } else {
        let (w, h) = client_size(hwnd);
        (0, low(l).clamp(0, (w - 1).max(0)) as u16, high(l).clamp(0, (h - 1).max(0)) as u16)
    };
    // The system repeats a place now and then; the server gets it once.
    let now = (monitor as u8, x, y, buttons);
    let new = ui(|u| match u.session.as_mut() {
        Some(s) if s.sent != now => {
            (s.pointer, s.sent) = (now.0, now);
            true
        }
        _ => false,
    });
    if new {
        send(Input::Pointer { monitor: now.0, x, y, buttons });
    }
    if full && y == 0 && buttons == 0 {
        show_bar(monitor);
    }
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
            if let Some(view) = ui(|u| u.views.get(w >> 32).copied()) {
                // SAFETY: `r` is valid for the call.
                unsafe { InvalidateRect(view, &r, 0) };
            }
        }
        WM_LAYOUT => {
            for view in ui(|u| u.views.clone()) {
                // SAFETY: a window of this thread; no rectangle means all.
                unsafe { InvalidateRect(view, core::ptr::null(), 0) };
            }
            // The first screens of a session: what Windows has on its
            // clipboard now can be pasted in FoddiOS.
            let first = ui(|u| {
                u.session.as_mut().is_some_and(|s| !core::mem::replace(&mut s.offered, true))
            });
            if first {
                if !ui(|u| core::mem::replace(&mut u.listening, true)) {
                    // SAFETY: the main window, of this thread.
                    unsafe { AddClipboardFormatListener(ui(|u| u.main)) };
                }
                ui(|u| u.clip_put = None);
                clip_changed();
            }
        }
        WM_CLIPBOARDUPDATE => clip_changed(),
        WM_CLIP => {
            let text = ui(|u| {
                let s = u.session.as_ref()?;
                s.shared.lock().ok()?.clipboard.take()
            });
            if let Some(text) = text
                && !ui(|u| u.clip_off)
            {
                clip_put(&text);
            }
        }
        WM_MOUSEMOVE..=WM_XBUTTONUP if msg != WM_MOUSEWHEEL => pointer(hwnd, w, l),
        // Windows counts a turn away from the user as positive; the
        // protocol counts towards the user.
        WM_MOUSEWHEEL => send(Input::Wheel {
            monitor: pointer_monitor(),
            dy: (high(w as isize) as i16).saturating_neg(),
            dx: 0,
        }),
        WM_MOUSEHWHEEL => {
            send(Input::Wheel { monitor: pointer_monitor(), dy: 0, dx: high(w as isize) as i16 })
        }
        WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP => {
            // In a window Alt+F4 stays this window's; in full screen
            // it closes a window of the FoddiOS machine.
            if msg == WM_SYSKEYDOWN && w == VK_F4 && !ui(|u| u.full) {
                return None;
            }
            // Control, the left Alt and Enter: full screen and back.
            // Not with the right Alt, which is how AltGr arrives.
            // SAFETY: reads the state of keys; no pointers.
            let held = |key| unsafe { GetKeyState(key) } < 0;
            if w == VK_RETURN && held(VK_CONTROL as i32) && held(VK_LMENU) && !held(VK_RMENU) {
                if msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN {
                    send(Input::ReleaseAll);
                    toggle_full();
                }
                return Some(0);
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
        // Not when the keyboard goes to another of this session's
        // windows: keys held across monitors stay held.
        WM_KILLFOCUS => {
            if !ui(|u| u.views.contains(&(w as HWND))) {
                send(Input::ReleaseAll);
            }
        }
        WM_DISPLAYCHANGE if ui(|u| u.full && u.main == hwnd) => {
            ui(|u| u.off.clear());
            enter_full();
        }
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

fn pointer_monitor() -> u8 {
    ui(|u| u.session.as_ref().map_or(0, |s| s.pointer))
}

// ---- full screen ---------------------------------------------------------------

unsafe extern "system" fn add_display(monitor: HANDLE, _: HANDLE, _: *mut RECT, l: LPARAM) -> i32 {
    let mut info =
        MONITORINFO { cbSize: core::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    let (mut dpi, mut dpi_y) = (96u32, 96u32);
    // SAFETY: `info` has its size set and the two numbers are valid
    // places; `l` is the list `displays` passed, alive during the call.
    unsafe {
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return 1;
        }
        if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y) != 0 {
            dpi = 96;
        }
        let r = info.rcMonitor;
        (*(l as *mut Vec<Display>)).push(Display {
            x: r.left,
            y: r.top,
            w: r.right - r.left,
            h: r.bottom - r.top,
            dpi,
            primary: info.dwFlags & MONITORINFOF_PRIMARY != 0,
        });
    }
    1
}

/// This computer's monitors, in the order of the bar's numbers.
fn displays() -> Vec<Display> {
    let mut list: Vec<Display> = Vec::new();
    // SAFETY: the callback gets the list's address and is only called
    // before EnumDisplayMonitors returns.
    unsafe {
        EnumDisplayMonitors(0, core::ptr::null(), Some(add_display), &mut list as *mut _ as isize);
    }
    screens::order(&mut list);
    list
}

fn toggle_full() {
    if ui(|u| u.full) {
        leave_full();
    } else {
        enter_full();
    }
}

/// Goes to full screen, or lays it out again after the monitors in use
/// changed: the main window covers the first monitor, a new window each
/// of the others, and the FoddiOS machine is asked for a screen per
/// monitor.
fn enter_full() {
    if !active() {
        return;
    }
    let all = displays();
    let (main, was_full, off, old) = ui(|u| (u.main, u.full, u.off.clone(), u.views.clone()));
    let places = screens::chosen(&all, &off);
    let Some(first) = places.first().copied() else { return };
    hide_bar();
    for view in old.into_iter().skip(1) {
        // SAFETY: a window this thread made.
        unsafe { DestroyWindow(view) };
    }
    let mut restore = RECT::default();
    // SAFETY: `restore` is a valid place for the rectangle.
    unsafe { GetWindowRect(main, &mut restore) };
    // Set before the window moves: its new size is not a new window size.
    ui(|u| {
        if !was_full {
            u.restore = restore;
        }
        u.full = true;
        u.views = vec![main];
    });
    let (class, title) = (wide("FoddiOSRemoteScreen"), wide(text(lang(), T::Title)));
    let style = WS_POPUP | WS_VISIBLE | WS_CLIPCHILDREN;
    let mut views = vec![main];
    // SAFETY: windows of this thread; the strings are zero-terminated
    // and outlive the calls.
    unsafe {
        SetWindowLongPtrW(main, GWL_STYLE, style as isize);
        SetWindowPos(main, 0, first.x, first.y, first.w, first.h, SWP_NOZORDER | SWP_FRAMECHANGED);
        for d in &places[1..] {
            // Owned by the main window: they stay above it and are
            // minimized with it.
            views.push(CreateWindowExW(
                0,
                class.as_ptr(),
                title.as_ptr(),
                style,
                d.x,
                d.y,
                d.w,
                d.h,
                main,
                0,
                GetModuleHandleW(core::ptr::null()),
                core::ptr::null(),
            ));
        }
        if !was_full {
            let hook = SetWindowsHookExW(
                WH_KEYBOARD_LL,
                Some(key_hook),
                GetModuleHandleW(core::ptr::null()),
                0,
            );
            ui(|u| u.hook = hook);
        }
        SetFocus(main);
    }
    let list = screens::monitors(&places);
    ui(|u| (u.views, u.places, u.all) = (views, places, all));
    make_bar();
    ask(list);
}

/// Back to one window where it was.
fn leave_full() {
    let (main, full, views, hook, restore) =
        ui(|u| (u.main, u.full, u.views.clone(), u.hook, u.restore));
    if !full {
        return;
    }
    hide_bar();
    ui(|u| {
        (u.full, u.hook, u.views) = (false, 0, vec![main]);
        u.places.clear();
        u.taken.clear();
    });
    let r = restore;
    // SAFETY: windows and the hook of this thread.
    unsafe {
        if hook != 0 {
            UnhookWindowsHookEx(hook);
        }
        for view in views.into_iter().skip(1) {
            DestroyWindow(view);
        }
        let style = WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN | WS_VISIBLE;
        SetWindowLongPtrW(main, GWL_STYLE, style as isize);
        SetWindowPos(
            main,
            0,
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            SWP_NOZORDER | SWP_FRAMECHANGED,
        );
        SetFocus(main);
    }
    resize(main);
}

// ---- system keys ------------------------------------------------------------------

/// In full screen the keys Windows keeps for itself (the system key,
/// Alt+Tab, Alt+Esc, Ctrl+Esc) go to the FoddiOS machine. Windows calls
/// this on the window's thread, from its message loop, before it acts on
/// a key; answering 1 means the key is used up.
unsafe extern "system" fn key_hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == 0 {
        // SAFETY: for code 0, `l` points to the system's description of
        // the key, valid during the call.
        let key = unsafe { &*(l as *const KBDLLHOOKSTRUCT) };
        if system_key(key, w == WM_KEYDOWN as usize || w == WM_SYSKEYDOWN as usize) {
            return 1;
        }
    }
    // SAFETY: the arguments are the ones this procedure was given.
    unsafe { CallNextHookEx(0, code, w, l) }
}

/// True when the key was sent to the FoddiOS machine and Windows must
/// not see it.
fn system_key(key: &KBDLLHOOKSTRUCT, down: bool) -> bool {
    // SAFETY: no pointers.
    let front = unsafe { GetForegroundWindow() };
    if !active() || !ui(|u| u.full && u.views.contains(&front)) {
        return false;
    }
    // SAFETY: reads the state of a key; no pointers.
    let held = |vk: i32| unsafe { GetAsyncKeyState(vk) } < 0;
    let take = if down {
        match key.vkCode {
            VK_LWIN | VK_RWIN => true,
            VK_TAB => held(VK_MENU as i32),
            VK_ESCAPE => held(VK_MENU as i32) || held(VK_CONTROL as i32),
            _ => false,
        }
    } else {
        // A key taken when it went down is taken when it comes up.
        ui(|u| u.taken.contains(&key.vkCode))
    };
    if !take {
        return false;
    }
    ui(|u| {
        u.taken.retain(|&k| k != key.vkCode);
        if down {
            u.taken.push(key.vkCode);
        }
    });
    if let Some(usage) = keys::usage(key.scanCode as u8, key.flags & LLKHF_EXTENDED != 0) {
        send(Input::Key { usage, down, locks: locks() });
    }
    true
}

// ---- the bar ------------------------------------------------------------------------

/// Makes the bar for full screen, hidden: a button for each monitor of
/// the computer (pressed in when it is in use), then Window, Minimize
/// and Disconnect.
fn make_bar() {
    let (main, old, all, places) = ui(|u| (u.main, u.bar, u.all.clone(), u.places.clone()));
    let l = lang();
    let class = wide("FoddiOSRemoteBar");
    let pad = scaled(4);
    let (small, large, height) = (scaled(36), scaled(120), scaled(30));
    let width = pad + all.len() as i32 * (small + pad) + 3 * (large + pad);
    // SAFETY: windows of this thread; zero-terminated strings.
    let bar = unsafe {
        if old != 0 {
            DestroyWindow(old);
        }
        // It never takes the keyboard from the session's windows.
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class.as_ptr(),
            core::ptr::null(),
            WS_POPUP | WS_CLIPCHILDREN,
            0,
            0,
            width,
            height + 2 * pad,
            main,
            0,
            GetModuleHandleW(core::ptr::null()),
            core::ptr::null(),
        )
    };
    if bar == 0 {
        return;
    }
    let mut x = pad;
    for (i, d) in all.iter().enumerate() {
        let b = child(
            bar,
            "BUTTON",
            &(i + 1).to_string(),
            BS_AUTOCHECKBOX | BS_PUSHLIKE,
            0,
            ID_MONITOR + i,
        );
        // SAFETY: a child window of this thread.
        unsafe {
            MoveWindow(b, x, pad, small, height, 0);
            SendMessageW(b, BM_SETCHECK, places.contains(d) as usize, 0);
        }
        x += small + pad;
    }
    for (t, id) in
        [(T::Window, ID_WINDOW), (T::Minimize, ID_MINIMIZE), (T::Disconnect, ID_DISCONNECT)]
    {
        let b = child(bar, "BUTTON", text(l, t), 0, 0, id);
        // SAFETY: a child window of this thread.
        unsafe { MoveWindow(b, x, pad, large, height, 0) };
        x += large + pad;
    }
    ui(|u| u.bar = bar);
}

/// Shows the bar at the top of monitor `view`, in the middle.
fn show_bar(view: usize) {
    let (bar, place) = ui(|u| (u.bar, u.places.get(view).copied()));
    let (Some(d), true) = (place, bar != 0) else { return };
    let mut r = RECT::default();
    // SAFETY: a window of this thread; `r` is valid for the call.
    unsafe {
        GetWindowRect(bar, &mut r);
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        SetWindowPos(bar, 0, d.x + (d.w - w) / 2, d.y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
        ShowWindow(bar, SW_SHOWNOACTIVATE);
        SetTimer(bar, 1, 300, 0);
    }
}

fn hide_bar() {
    let bar = ui(|u| u.bar);
    if bar != 0 {
        // SAFETY: a window of this thread.
        unsafe {
            KillTimer(bar, 1);
            ShowWindow(bar, SW_HIDE);
        }
    }
}

unsafe extern "system" fn bar_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND if w >> 16 == BN_CLICKED => {
            // SAFETY: posting to a window of this thread.
            unsafe { PostMessageW(ui(|u| u.main), WM_BAR, w & 0xffff, 0) };
            0
        }
        // The bar goes away once the pointer has left it.
        WM_TIMER => {
            let (mut p, mut r) = (POINT::default(), RECT::default());
            // SAFETY: valid places for the point and the rectangle.
            unsafe {
                GetCursorPos(&mut p);
                GetWindowRect(hwnd, &mut r);
            }
            let near = scaled(24);
            if p.x < r.left - near || p.x >= r.right + near || p.y >= r.bottom + near {
                hide_bar();
            }
            0
        }
        // SAFETY: the arguments are the ones this procedure was given.
        _ => unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
}

/// A button of the bar.
fn on_bar(hwnd: HWND, id: usize) {
    match id {
        ID_WINDOW => leave_full(),
        ID_MINIMIZE => {
            hide_bar();
            // SAFETY: this thread's window.
            unsafe { ShowWindow(hwnd, SW_MINIMIZE) };
        }
        ID_DISCONNECT => send(Input::Leave),
        _ => {
            let n = id.wrapping_sub(ID_MONITOR);
            ui(|u| {
                if n < u.all.len() {
                    // The button turns a monitor in use off, another on.
                    let mut off: Vec<bool> = u.all.iter().map(|d| !u.places.contains(d)).collect();
                    off[n] = !off[n];
                    u.off = off;
                }
            });
            enter_full();
        }
    }
}

/// The windows of the other monitors in full screen.
unsafe extern "system" fn view_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == WM_CLOSE {
        // SAFETY: posting to a window of this thread.
        unsafe { PostMessageW(ui(|u| u.main), WM_CLOSE, 0, 0) };
        return 0;
    }
    if active()
        && let Some(result) = session_message(hwnd, msg, w, l)
    {
        return result;
    }
    // SAFETY: the arguments are the ones this procedure was given.
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

/// The connection reported `code`: the desktop, or the form with a line
/// that says why not.
fn on_status(hwnd: HWND, code: usize, extra: isize) {
    if code != status::CONNECTED {
        leave_full();
    }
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
        status::LEFT => text(l, T::Left).into(),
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
        WM_BAR => {
            on_bar(hwnd, w);
            return 0;
        }
        WM_SYSCOMMAND if w & 0xfff0 == ID_FULL => {
            enter_full();
            return 0;
        }
        WM_SYSCOMMAND if w & 0xfff0 == ID_CLIP => {
            // From now on nothing is offered or put on the Windows
            // clipboard; the next connection does not share at all.
            let off = ui(|u| {
                u.clip_off = !u.clip_off;
                u.clip_put = None;
                u.clip_off
            });
            // SAFETY: the window's own menu.
            unsafe {
                let menu = GetSystemMenu(hwnd, 0);
                CheckMenuItem(menu, ID_CLIP as u32, if off { 0 } else { MF_CHECKED });
            }
            if !off {
                clip_changed();
            }
            return 0;
        }
        WM_DPICHANGED => {
            // The window moved to a monitor with another scale: the
            // system proposes its new place, and the form gets a font
            // of the new size.
            // SAFETY: for this message `l` points to the proposed
            // rectangle; the old font is deleted after every child has
            // the new one.
            unsafe {
                let r = *(l as *const RECT);
                let old = ui(|u| u.font);
                make_font(hwnd);
                let (labels, fields, connect, status, font) =
                    ui(|u| (u.labels, u.fields, u.connect, u.status, u.font));
                for h in labels.into_iter().chain(fields).chain([connect, status]) {
                    SendMessageW(h, WM_SETFONT, font as usize, 1);
                }
                DeleteObject(old);
                if !ui(|u| u.full) {
                    SetWindowPos(
                        hwnd,
                        0,
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
            place_form(hwnd);
            return 0;
        }
        WM_CLOSE => {
            send(Input::Leave);
            // SAFETY: this thread's window.
            unsafe { DestroyWindow(hwnd) };
            return 0;
        }
        WM_DESTROY => {
            let hook = ui(|u| core::mem::take(&mut u.hook));
            // SAFETY: the hook this thread set, if any.
            unsafe {
                if hook != 0 {
                    UnhookWindowsHookEx(hook);
                }
                PostQuitMessage(0)
            };
            return 0;
        }
        WM_GETMINMAXINFO => {
            // Room for the smallest screen the server makes, and the form.
            let mut r = RECT { left: 0, top: 0, right: scaled(480), bottom: scaled(360) };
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
        // Sizes and positions in real pixels on every monitor, whatever
        // its scale: a FoddiOS screen has the monitor's own pixels.
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let instance = GetModuleHandleW(core::ptr::null());
        let (screen, bar) = (wide("FoddiOSRemoteScreen"), wide("FoddiOSRemoteBar"));
        for (name, procedure, brush) in [
            (&screen, view_proc as WNDPROC, GetStockObject(BLACK_BRUSH)),
            (&bar, bar_proc as WNDPROC, COLOR_WINDOW + 1),
        ] {
            let wc = WNDCLASSEXW {
                cbSize: core::mem::size_of::<WNDCLASSEXW>() as u32,
                style: 0,
                lpfnWndProc: Some(procedure),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: instance,
                hIcon: 0,
                hCursor: LoadCursorW(0, IDC_ARROW),
                hbrBackground: brush,
                lpszMenuName: core::ptr::null(),
                lpszClassName: name.as_ptr(),
                hIconSm: 0,
            };
            if RegisterClassExW(&wc) == 0 {
                return;
            }
        }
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
        ui(|u| (u.main, u.views) = (hwnd, vec![hwnd]));
        make_font(hwnd);
        let entry = wide(text(lang(), T::FullScreen));
        let menu = GetSystemMenu(hwnd, 0);
        AppendMenuW(menu, MF_SEPARATOR, 0, core::ptr::null());
        AppendMenuW(menu, MF_STRING, ID_FULL, entry.as_ptr());
        let entry = wide(text(lang(), T::ShareClipboard));
        AppendMenuW(menu, MF_STRING | MF_CHECKED, ID_CLIP, entry.as_ptr());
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
