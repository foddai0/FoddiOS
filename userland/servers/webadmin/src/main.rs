//! `webadmin`: the web administration panel of a FoddiOS server.
//!
//! An HTTP/1.1 server (port 80 by default) for administering FoddiOS from
//! another computer's browser: an overview (network, uptime, disk) and the
//! disk's files (browse, download, upload, new folder, delete). The first
//! visit sets the administrator password, which needs the setup code shown
//! on the server's console; later visits sign in with the password.
//!
//! One thread serves up to `MAX_CONNS` connections with `NET_WAIT`. Pages
//! are built whole in the connection's output buffer; downloads and
//! uploads stream through it.
//!
//! Capabilities: 0 = netd (client), 1 = vfs, 2 = storaged. Start argument 0: the TCP
//! port (0 = 80).

#![no_std]
#![no_main]

mod admin;
mod auth;
mod https;
mod pages;

use auth::{Auth, Login};
use core::fmt::Write;
use foddi_http::{self as web, Out};
use foddi_locale::{Lang, tr};
use foddi_tls::server::Server as Tls;
use https::Https;
use libfoddi::fs::{ActingFor, FileInfo, Mount, RIGHT_READ};
use libfoddi::ipc::Handle;
use libfoddi::net::{Ipv4, Net};
use libfoddi::println;
use libfoddi::syscall::{
    self, EACCES, EAGAIN, EEXIST, EIO, ENODEV, ENOENT, ENOTEMPTY, sleep_ms, uptime_ms,
};
use libfoddi::volumes::Volumes;

libfoddi::entry!(main);

const NETD: Handle = 0;
const VFS: Handle = 1;
const STORAGE: Handle = 2;
const NET_BUF: u64 = 0x1000_0000;
const FS_BUF: u64 = 0x2000_0000;

const MAX_CONNS: usize = 8;
const IN_SIZE: usize = 16 * 1024;
const OUT_SIZE: usize = 64 * 1024;
/// Room kept in front of a page for the response head.
const HEAD_ROOM: usize = 1024;
/// Largest form body (sign-in, setup, folder names).
const MAX_FORM: usize = 4096;
/// Connections idle for this long are closed.
const IDLE_MS: u64 = 60_000;
const SESSION_COOKIE: &str = "foddi_session";

/// A mount the panel serves files from.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Place {
    Disk,
    /// Volume `i` of `Server::vols`.
    Vol(usize),
}

/// What a file request is about: the whole disk (`/files/`, for
/// administrators) or a shared folder (`/shares/<name>/`).
struct Target<'a> {
    place: Place,
    /// The folder the URLs start from, without slashes at either end
    /// (empty for the whole disk).
    prefix: &'a str,
    /// The URL of the target's root, without the last slash.
    base: &'a str,
    /// Changes are allowed.
    write: bool,
    /// Whose permissions count; `None` for administrators.
    who: Option<ActingFor>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Phase {
    /// Reading a request head.
    Head,
    /// Writing a request body to `file`.
    Upload,
    /// Sending the response in the output buffer.
    Respond,
    /// Sending `file` after its response head.
    Download,
    /// Sending what is left, then closing.
    Close,
}

struct Conn {
    used: bool,
    socket: u64,
    inbuf: [u8; IN_SIZE],
    in_len: usize,
    out: [u8; OUT_SIZE],
    out_pos: usize,
    out_len: usize,
    phase: Phase,
    keep_alive: bool,
    lang: Lang,
    /// The current request carries a valid session.
    signed_in: bool,
    /// The signed-in user and whether they are an administrator.
    user: Option<usize>,
    admin: bool,
    /// Where an upload or download's `file` is.
    place: Place,
    file: Option<FileInfo>,
    offset: u64,
    remaining: u64,
    /// An upload hit an error: the rest of its body is read and dropped.
    failed: Option<&'static str>,
    last: u64,
    /// HTTPS: the connection's TLS state is `TLS[its index]`.
    tls: bool,
}

impl Conn {
    const fn new() -> Conn {
        Conn {
            used: false,
            socket: 0,
            inbuf: [0; IN_SIZE],
            in_len: 0,
            out: [0; OUT_SIZE],
            out_pos: 0,
            out_len: 0,
            phase: Phase::Head,
            keep_alive: true,
            lang: Lang::English,
            signed_in: false,
            user: None,
            admin: false,
            place: Place::Disk,
            file: None,
            offset: 0,
            remaining: 0,
            failed: None,
            last: 0,
            tls: false,
        }
    }

    fn pending_out(&self) -> bool {
        self.out_pos < self.out_len
    }

    /// Drops the first `n` received bytes.
    fn consume(&mut self, n: usize) {
        self.inbuf.copy_within(n..self.in_len, 0);
        self.in_len -= n;
    }
}

static mut CONNS: [Conn; MAX_CONNS] = [const { Conn::new() }; MAX_CONNS];
static mut TLS: [Tls; MAX_CONNS] = [const { Tls::new() }; MAX_CONNS];

struct Server {
    net: Net,
    disk: Option<Mount>,
    /// Volumes of other disks (`/volN`), shown on the overview.
    vols: Volumes<{ pages::MAX_VOLS }>,
    auth: Auth,
    /// The panel's address, as people type it in a browser.
    url: [u8; 32],
    url_len: usize,
    /// The HTTPS certificate and key, when HTTPS runs.
    https: Option<Https>,
    /// The HTTPS address.
    secure: [u8; 32],
    secure_len: usize,
    /// Plain HTTP only redirects to HTTPS (`FoddiOS/panel`).
    https_only: bool,
}

/// Where the panel tells the machine's own Settings how to reach it:
/// `url=...` and, while no password is set, `setup_code=...`. It is in
/// the system folder, which the panel itself never serves.
const STATUS_FILE: &str = "FoddiOS/server";
/// Networks allowed to mount the disk over NFS (read by nfsd).
const NFS_FILE: &str = "FoddiOS/nfs";
/// The panel's own settings (`https_only=1`).
const PANEL_FILE: &str = "FoddiOS/panel";

/// The fields of a request the handlers need, copied out of the input
/// buffer.
struct Req {
    method: Method,
    path: [u8; 1024],
    path_len: usize,
    query: [u8; 512],
    query_len: usize,
    token: [u8; 64],
    token_len: usize,
    /// The `Origin` header, if any, matches the `Host` header.
    same_origin: bool,
    /// The upload marker header the panel's script sends.
    upload_header: bool,
    download: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Method {
    Get,
    Head,
    Post,
    Put,
    Other,
}

impl Req {
    fn path(&self) -> &str {
        core::str::from_utf8(&self.path[..self.path_len]).unwrap_or("")
    }

    fn query(&self) -> &str {
        core::str::from_utf8(&self.query[..self.query_len]).unwrap_or("")
    }

    fn token(&self) -> Option<&str> {
        (self.token_len > 0).then(|| core::str::from_utf8(&self.token[..self.token_len]).ok())?
    }
}

/// The page body area and the response-head area of a connection.
fn body_out(c: &mut Conn) -> Out<'_> {
    Out::new(&mut c.out[HEAD_ROOM..])
}

/// Puts the response head in front of a body of `body_len` bytes already
/// written at `HEAD_ROOM`.
fn finish(c: &mut Conn, status: u16, ctype: &str, body_len: usize, extra: &str, head_only: bool) {
    let mut h = [0u8; HEAD_ROOM];
    let mut o = Out::new(&mut h);
    let mut headers = [0u8; 512];
    let mut x = Out::new(&mut headers);
    x.str(extra);
    if ctype.starts_with("text/html") {
        x.str(
            "Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; \
             script-src 'unsafe-inline'; connect-src 'self'; form-action 'self'; \
             frame-ancestors 'none'\r\n",
        );
    }
    if !c.keep_alive {
        x.str("Connection: close\r\n");
    }
    let extra = core::str::from_utf8(x.as_bytes()).unwrap_or("");
    web::head(&mut o, status, ctype, body_len as u64, extra);
    let n = o.len;
    c.out[HEAD_ROOM - n..HEAD_ROOM].copy_from_slice(&h[..n]);
    c.out_pos = HEAD_ROOM - n;
    c.out_len = if head_only { HEAD_ROOM } else { HEAD_ROOM + body_len };
    c.phase = Phase::Respond;
}

/// Sends an HTML page built by `build`.
fn page(
    c: &mut Conn,
    status: u16,
    extra: &str,
    head_only: bool,
    build: impl FnOnce(&mut Out, Lang, bool),
) {
    let (lang, signed_in) = (c.lang, c.signed_in);
    let mut o = body_out(c);
    build(&mut o, lang, signed_in);
    let len = if o.overflow { o.len.min(OUT_SIZE - HEAD_ROOM) } else { o.len };
    finish(c, status, "text/html; charset=utf-8", len, extra, head_only);
}

/// A "303 See Other" to `to`.
fn redirect(c: &mut Conn, to: &str, extra: &str) {
    let mut h = [0u8; 600];
    let mut x = Out::new(&mut h);
    x.str("Location: ");
    x.url(to);
    x.str("\r\n");
    x.str(extra);
    let headers = core::str::from_utf8(x.as_bytes()).unwrap_or("");
    let mut copy = [0u8; 600];
    let len = headers.len();
    copy[..len].copy_from_slice(headers.as_bytes());
    let headers = core::str::from_utf8(&copy[..len]).unwrap_or("");
    finish(c, 303, "text/plain", 0, headers, false);
}

/// The locale key describing a file system error.
fn fs_error(e: i64) -> &'static str {
    match e {
        ENOENT => "web.error.not_found",
        ENOTEMPTY => "web.error.not_empty",
        EEXIST => "web.error.exists",
        ENODEV => "web.error.no_disk",
        EACCES => "web.error.no_access",
        _ => "web.error.disk",
    }
}

fn status_of(e: i64) -> u16 {
    match e {
        ENOENT => 404,
        EEXIST | ENOTEMPTY => 409,
        EACCES => 403,
        _ => 500,
    }
}

/// Checks a path below the disk's root: no empty, `.` or `..` parts, no
/// backslashes or control characters, and never the system folder
/// `FoddiOS` (keys and the admin password live there).
fn safe_path(path: &str) -> bool {
    let top = path.split('/').next().unwrap_or("");
    if top.eq_ignore_ascii_case("FoddiOS") {
        return false;
    }
    path.split('/')
        .filter(|p| !p.is_empty())
        .all(|p| p != "." && p != ".." && !p.chars().any(|ch| ch == '\\' || ch.is_control()))
}

impl Server {
    /// Writes `STATUS_FILE`.
    fn publish(&mut self) {
        let Some(disk) = self.disk.as_mut() else { return };
        let mut buf = [0u8; 256];
        let mut o = Out::new(&mut buf);
        o.str("url=");
        o.bytes(&self.url[..self.url_len]);
        o.str("\n");
        if let Some(h) = &self.https {
            o.str("secure=");
            o.bytes(&self.secure[..self.secure_len]);
            o.str("\nfingerprint=");
            let mut f = [0u8; 95];
            h.fingerprint(&mut f);
            o.bytes(&f);
            o.str("\n");
        }
        if !self.auth.has_password() {
            o.str("setup_code=");
            o.str(self.auth.setup_code());
            o.str("\n");
        }
        let n = o.len;
        let _ = disk.create("FoddiOS", true).map(|f| disk.close(f));
        if disk.save(STATUS_FILE, &buf[..n]).is_err() {
            println!("webadmin: cannot write {STATUS_FILE}");
        }
    }

    fn status(&mut self) -> pages::Status {
        let address = match self.net.config() {
            Ok(Some(c)) => Some([c.address, c.gateway, c.dns]),
            _ => None,
        };
        let disk = self.disk.as_mut().is_some_and(|m| m.open("").map(|f| m.close(f)).is_ok());
        let mut nfs = [0u8; 40];
        let mut nfs_len = 0;
        if let Some(m) = self.disk.as_mut()
            && let Ok(f) = m.open(NFS_FILE)
        {
            let mut buf = [0u8; 64];
            let n = m.read(&f, 0, &mut buf).unwrap_or(0);
            m.close(f);
            let text = core::str::from_utf8(&buf[..n]).unwrap_or("");
            if let Some(net) = text.lines().find_map(|l| l.strip_prefix("allow=")) {
                let net = net.trim().as_bytes();
                nfs_len = net.len().min(nfs.len());
                nfs[..nfs_len].copy_from_slice(&net[..nfs_len]);
            }
        }
        let space = self.disk.as_mut().and_then(|m| m.statfs().ok());
        self.vols.refresh(VFS, |_| {});
        let mut vols = [pages::Vol::EMPTY; pages::MAX_VOLS];
        for (i, v) in self.vols.iter_mut() {
            let space = v.mount.statfs().ok();
            vols[i] = pages::Vol::new(v.title(), v.share_name(), space);
        }
        let mut disks = [None; pages::MAX_DISKS];
        let storage = libfoddi::storage::Storage(STORAGE);
        let count = storage.disks().unwrap_or(0).min(pages::MAX_DISKS);
        for (i, row) in disks.iter_mut().enumerate().take(count) {
            *row = storage
                .disk(i)
                .ok()
                .map(|disk| pages::DiskRow { disk, health: storage.health(i).unwrap_or_default() });
        }
        pages::Status {
            address,
            uptime_ms: uptime_ms(),
            disk,
            space,
            local_net: self.local_net(),
            nfs,
            nfs_len,
            vols,
            disks,
            secure: self.https.as_ref().map(|h| {
                let mut f = [0u8; 95];
                h.fingerprint(&mut f);
                let mut url = [0u8; 32];
                url[..self.secure_len].copy_from_slice(&self.secure[..self.secure_len]);
                (url, self.secure_len, f)
            }),
            https_only: self.https_only,
            remote: match self.disk.as_mut() {
                Some(m) => (libfoddi::remote::enabled(m), libfoddi::remote::Status::read(m)),
                None => (false, None),
            },
        }
    }

    /// The machine's own network, as `a.b.c.d/n`.
    fn local_net(&mut self) -> Option<(Ipv4, u32)> {
        let c = self.net.config().ok().flatten()?;
        let bits = c.netmask.0.leading_ones();
        Some((Ipv4(c.address.0 & c.netmask.0), bits))
    }

    /// Turns NFS on for the local network, or off.
    fn sharing(&mut self, c: &mut Conn, body: &str) {
        let mut v = [0u8; 8];
        let on = web::field(body, "nfs", &mut v) == Some("on");
        let net = self.local_net();
        let Some(m) = self.disk.as_mut() else {
            return page(c, 503, "", false, |o, l, s| {
                pages::message(o, l, "web.error.no_disk", "/", s)
            });
        };
        let ok = match (on, net) {
            (true, Some((ip, bits))) => {
                let mut line = [0u8; 40];
                let mut o = Out::new(&mut line);
                let _ = writeln!(o, "allow={ip}/{bits}");
                let n = o.len;
                let _ = m.create("FoddiOS", true).map(|f| m.close(f));
                m.save(NFS_FILE, &line[..n]).is_ok()
            }
            (true, None) => false,
            (false, _) => matches!(m.remove(NFS_FILE), Ok(()) | Err(ENOENT)),
        };
        println!("webadmin: NFS turned {} (saved: {ok})", if on { "on" } else { "off" });
        redirect(c, "/", "");
    }

    /// The Remote desktop card: the switch, or the request to end the
    /// session.
    fn remote(&mut self, c: &mut Conn, body: &str) {
        let mut v = [0u8; 8];
        let Some(m) = self.disk.as_mut() else {
            return page(c, 503, "", false, |o, l, s| {
                pages::message(o, l, "web.error.no_disk", "/", s)
            });
        };
        if web::field(body, "disconnect", &mut v).is_some() {
            let ok = libfoddi::remote::disconnect(m).is_ok();
            println!("webadmin: remote desktop: asked to disconnect (saved: {ok})");
        } else {
            let on = web::field(body, "remote", &mut v) == Some("on");
            let ok = libfoddi::remote::set(m, on).is_ok();
            println!(
                "webadmin: remote desktop turned {} (saved: {ok})",
                if on { "on" } else { "off" }
            );
        }
        redirect(c, "/", "");
    }

    /// The mount behind `place`.
    /// The mount of `place`, for the panel itself: no permissions count
    /// until somebody else is named ([`Mount::act_as`]).
    fn mount(&mut self, place: Place) -> Option<&mut Mount> {
        let m = match place {
            Place::Disk => self.disk.as_mut(),
            Place::Vol(i) => self.vols.get(i).map(|v| &mut v.mount),
        }?;
        m.act_as(None).ok()?;
        Some(m)
    }

    /// Where a share's `on` (`disk` or a volume label) is mounted now.
    fn place_of(&mut self, on: &str) -> Option<Place> {
        if on.eq_ignore_ascii_case("disk") {
            return self.disk.is_some().then_some(Place::Disk);
        }
        self.vols.refresh(VFS, |_| {});
        self.vols
            .iter()
            .find(|(_, v)| {
                v.label().eq_ignore_ascii_case(on) || v.share_name().eq_ignore_ascii_case(on)
            })
            .map(|(i, _)| Place::Vol(i))
    }

    /// Handles one complete request head (and its form body, if any).
    fn handle(&mut self, c: &mut Conn, r: &Req, body: &str) {
        let path = r.path();
        if let Some(disk) = self.disk.as_mut() {
            let _ = disk.act_as(None);
        }
        let user = self.auth.session_user(r.token());
        let signed_in = user.is_some();
        let admin = user.is_some_and(|u| self.auth.is_admin(u));
        c.signed_in = signed_in;
        c.user = user;
        c.admin = admin;
        pages::set_nav_admin(admin);
        let head_only = r.method == Method::Head;
        let get = matches!(r.method, Method::Get | Method::Head);
        if self.https_only && !c.tls && self.https.is_some() {
            return self.send_to_https(c, r, get);
        }
        // Forms must come from the panel's own pages.
        if matches!(r.method, Method::Post | Method::Put) && !r.same_origin {
            return page(c, 403, "", false, |o, l, s| {
                pages::message(o, l, "web.error.forbidden", "/", s)
            });
        }
        match (path, r.method) {
            ("/", _) if get => {
                if !self.auth.has_password() {
                    page(c, 200, "", head_only, |o, l, _s| pages::setup(o, l, None));
                } else if !signed_in {
                    page(c, 200, "", head_only, |o, l, _s| pages::login(o, l, None));
                } else if !admin {
                    redirect(c, "/shares/", "");
                } else {
                    let status = self.status();
                    page(c, 200, "", head_only, |o, l, _s| pages::overview(o, l, &status));
                }
            }
            ("/setup", Method::Post) => self.setup(c, body),
            ("/sharing", Method::Post) if admin => self.sharing(c, body),
            ("/security", Method::Post) if admin => self.security(c, body),
            ("/remote", Method::Post) if admin => self.remote(c, body),
            ("/login", Method::Post) => self.login(c, body),
            ("/password", Method::Post) if signed_in => admin::own_password(self, c, body),
            ("/logout", Method::Post) => {
                self.auth.end_session(r.token());
                let clear =
                    "Set-Cookie: foddi_session=; Path=/; Max-Age=0; HttpOnly; SameSite=Strict\r\n";
                redirect(c, "/", clear);
            }
            (p, _) if p == "/users" || p.starts_with("/users/") => {
                if !admin {
                    return self.refuse(c, signed_in, head_only);
                }
                admin::users(self, c, r, body);
            }
            (p, _) if p == "/manage" || p.starts_with("/manage/") => {
                if !admin {
                    return self.refuse(c, signed_in, head_only);
                }
                admin::shares(self, c, r, p.strip_prefix("/manage").unwrap_or(""), body);
            }
            (p, _) if p == "/files" || p.starts_with("/files/") => {
                if !admin {
                    return self.refuse(c, signed_in, head_only);
                }
                let rel = p.strip_prefix("/files").unwrap_or("").trim_matches('/');
                if !safe_path(rel) {
                    return page(c, 403, "", head_only, |o, l, s| {
                        pages::message(o, l, "web.error.forbidden", "/files/", s)
                    });
                }
                let t = Target {
                    place: Place::Disk,
                    prefix: "",
                    base: "/files",
                    write: true,
                    who: None,
                };
                self.files(c, r, &t, rel, body);
            }
            (p, _) if p == "/shares" || p.starts_with("/shares/") => {
                let Some(user) = user else { return redirect(c, "/", "") };
                let rest = p.strip_prefix("/shares").unwrap_or("").trim_start_matches('/');
                let (name, rel) = rest.split_once('/').unwrap_or((rest, ""));
                if name.is_empty() {
                    let list = admin::share_list(self, user);
                    return page(c, 200, "", head_only, |o, l, _s| pages::shares(o, l, &list));
                }
                self.share_files(c, r, user, name, rel.trim_matches('/'), body);
            }
            _ => page(c, 404, "", head_only, |o, l, s| {
                pages::message(o, l, "web.error.not_found", "/", s)
            }),
        }
    }

    /// Sends a plain HTTP request to the same page over HTTPS. Forms
    /// are refused: their content already crossed the network.
    fn send_to_https(&mut self, c: &mut Conn, r: &Req, get: bool) {
        if !get {
            return page(c, 403, "", false, |o, l, s| {
                pages::message(o, l, "web.error.https_only", "/", s)
            });
        }
        let mut h = [0u8; 1700];
        let mut x = Out::new(&mut h);
        x.str("Location: ");
        x.bytes(&self.secure[..self.secure_len]);
        x.url(r.path());
        let q = r.query();
        if !q.is_empty() && q.bytes().all(|b| b.is_ascii_graphic()) {
            x.str("?");
            x.str(q);
        }
        // No Strict-Transport-Security: with a self-signed certificate it
        // would leave browsers no way past their warning.
        x.str("\r\n");
        let n = if x.overflow { 0 } else { x.len };
        let mut copy = [0u8; 1700];
        copy[..n].copy_from_slice(&h[..n]);
        let extra = core::str::from_utf8(&copy[..n]).unwrap_or("");
        finish(c, 301, "text/plain", 0, extra, false);
    }

    /// Turns "HTTPS only" on or off.
    fn security(&mut self, c: &mut Conn, body: &str) {
        let mut v = [0u8; 8];
        let on = web::field(body, "https_only", &mut v) == Some("on") && self.https.is_some();
        let Some(m) = self.disk.as_mut() else {
            return page(c, 503, "", false, |o, l, s| {
                pages::message(o, l, "web.error.no_disk", "/", s)
            });
        };
        let _ = m.create("FoddiOS", true).map(|f| m.close(f));
        let saved = m.save(PANEL_FILE, if on { b"https_only=1\n" } else { b"https_only=0\n" });
        self.https_only = on;
        println!(
            "webadmin: HTTPS only turned {} (saved: {})",
            if on { "on" } else { "off" },
            saved.is_ok()
        );
        // Over plain HTTP the next page is already the secure one.
        if on && !c.tls {
            let mut h = [0u8; 64];
            let mut x = Out::new(&mut h);
            x.str("Location: ");
            x.bytes(&self.secure[..self.secure_len]);
            x.str("/\r\n");
            let n = x.len;
            let extra = core::str::from_utf8(&h[..n]).unwrap_or("");
            return finish(c, 303, "text/plain", 0, extra, false);
        }
        redirect(c, "/", "");
    }

    /// The answer to a page the user may not see.
    fn refuse(&mut self, c: &mut Conn, signed_in: bool, head_only: bool) {
        if !signed_in {
            return redirect(c, "/", "");
        }
        page(c, 403, "", head_only, |o, l, s| {
            pages::message(o, l, "web.error.forbidden", "/shares/", s)
        })
    }

    /// `/shares/<name>/<rel>`: a shared folder, as far as the user's
    /// access goes.
    fn share_files(
        &mut self,
        c: &mut Conn,
        r: &Req,
        user: usize,
        name: &str,
        rel: &str,
        body: &str,
    ) {
        let head_only = r.method == Method::Head;
        let found = self.auth.accounts.find_share(name);
        let access =
            found.map_or(foddi_accounts::Access::None, |s| self.auth.accounts.access(user, s));
        let (Some(i), true) = (found, access != foddi_accounts::Access::None) else {
            // Shares a user may not use look the same as missing ones.
            return page(c, 404, "", head_only, |o, l, s| {
                pages::message(o, l, "web.error.not_found", "/shares/", s)
            });
        };
        let share = *self.auth.accounts.share(i).unwrap();
        if !safe_path(rel) && !rel.is_empty() {
            return page(c, 403, "", head_only, |o, l, s| {
                pages::message(o, l, "web.error.forbidden", "/shares/", s)
            });
        }
        let Some(place) = self.place_of(share.on.as_str()) else {
            return page(c, 503, "", head_only, |o, l, s| {
                pages::message(o, l, "web.error.no_disk", "/shares/", s)
            });
        };
        let mut base = [0u8; 48];
        let mut b = Out::new(&mut base);
        b.str("/shares/");
        b.url(share.name.as_str());
        let n = b.len;
        let base = core::str::from_utf8(&base[..n]).unwrap_or("/shares");
        let t = Target {
            place,
            prefix: share.path(),
            base,
            write: access == foddi_accounts::Access::Write,
            who: self.identity(user),
        };
        self.files(c, r, &t, rel, body);
    }

    /// Whom the permissions of files see in `user`.
    fn identity(&self, user: usize) -> Option<ActingFor> {
        let accounts = &self.auth.accounts;
        match accounts.user(user) {
            Some(u) if u.admin => None,
            Some(u) => {
                let mut groups = [0; foddi_accounts::MAX_GROUPS];
                Some(ActingFor::new(u.id, accounts.group_ids(u, &mut groups)))
            }
            None => Some(ActingFor::new(foddi_accounts::NOBODY, &[])),
        }
    }

    fn setup(&mut self, c: &mut Conn, body: &str) {
        if self.auth.has_password() {
            return redirect(c, "/", "");
        }
        let (mut a, mut b, mut k) = ([0u8; 256], [0u8; 256], [0u8; 32]);
        let code = web::field(body, "code", &mut k).unwrap_or("");
        let p1 = web::field(body, "password", &mut a).unwrap_or("");
        let p2 = web::field(body, "password2", &mut b).unwrap_or("");
        let error = if !self.auth.setup_code_ok(code) {
            Some("web.setup.bad_code")
        } else {
            password_error(p1, p2)
        };
        if let Some(e) = error {
            println!("webadmin: setup refused ({e})");
            return page(c, 400, "", false, |o, l, _s| pages::setup(o, l, Some(e)));
        }
        let Some(user) = self.auth.create_admin(p1, self.disk.as_mut()) else {
            return page(c, 500, "", false, |o, l, _s| pages::setup(o, l, Some("web.error.disk")));
        };
        println!("webadmin: administrator password set");
        self.publish();
        self.sign_in(c, user);
    }

    fn login(&mut self, c: &mut Conn, body: &str) {
        let (mut a, mut u) = ([0u8; 256], [0u8; 64]);
        let password = web::field(body, "password", &mut a).unwrap_or("");
        let name = web::field(body, "user", &mut u).unwrap_or("");
        match self.auth.login(name, password) {
            Login::Ok(user) => {
                let name = self.auth.accounts.user(user).map_or("", |u| u.name.as_str());
                println!("webadmin: '{name}' signed in");
                self.sign_in(c, user);
            }
            Login::Wrong => {
                println!("webadmin: wrong user name or password");
                page(c, 401, "", false, |o, l, _s| pages::login(o, l, Some("web.login.wrong")))
            }
            Login::Locked => {
                println!("webadmin: sign-in locked after too many wrong passwords");
                page(c, 429, "", false, |o, l, _s| pages::login(o, l, Some("web.login.locked")))
            }
        }
    }

    fn sign_in(&mut self, c: &mut Conn, user: usize) {
        let token = self.auth.new_session(user);
        let mut h = [0u8; 160];
        let mut x = Out::new(&mut h);
        x.str("Set-Cookie: ");
        x.str(SESSION_COOKIE);
        x.str("=");
        x.bytes(&token);
        x.str("; Path=/; HttpOnly; SameSite=Strict");
        if c.tls {
            x.str("; Secure");
        }
        x.str("\r\n");
        let n = x.len;
        let extra = core::str::from_utf8(&h[..n]).unwrap_or("");
        redirect(c, "/", extra);
    }

    fn files(&mut self, c: &mut Conn, r: &Req, t: &Target, rel: &str, body: &str) {
        let head_only = r.method == Method::Head;
        let mut full_buf = [0u8; 1400];
        let full = join(t.prefix, rel, &mut full_buf);
        let Some(disk) = self.mount(t.place).and_then(|m| m.act_as(t.who).ok().map(|_| m)) else {
            return page(c, 503, "", head_only, |o, l, s| {
                pages::message(o, l, "web.error.no_disk", "/", s)
            });
        };
        let mut back = [0u8; 1100];
        let back = parent_url(t.base, rel, &mut back);
        if !t.write && matches!(r.method, Method::Post | Method::Put) {
            return page(c, 403, "", false, |o, l, s| {
                pages::message(o, l, "web.error.read_only", back, s)
            });
        }
        match r.method {
            Method::Get | Method::Head => match disk.open(full) {
                Ok(f) if f.denied & RIGHT_READ != 0 => {
                    disk.close(f);
                    page(c, 403, "", head_only, |o, l, s| {
                        pages::message(o, l, fs_error(EACCES), back, s)
                    })
                }
                Ok(f) if f.is_dir => {
                    listing(c, disk, f, t, rel, head_only);
                    disk.close(f);
                }
                Ok(f) => {
                    let name = rel.rsplit('/').next().unwrap_or("file");
                    let mut h = [0u8; 600];
                    let mut x = Out::new(&mut h);
                    if r.download {
                        x.str("Content-Disposition: attachment; filename*=UTF-8''");
                        x.url(name);
                        x.str("\r\n");
                    }
                    let n = x.len;
                    let extra = core::str::from_utf8(&h[..n]).unwrap_or("");
                    finish(c, 200, web::content_type(name), f.size as usize, extra, true);
                    c.out_len = HEAD_ROOM;
                    if head_only || f.size == 0 {
                        disk.close(f);
                    } else {
                        c.file = Some(f);
                        c.place = t.place;
                        c.offset = 0;
                        c.remaining = f.size;
                        c.phase = Phase::Download;
                    }
                }
                Err(e) => page(c, status_of(e), "", head_only, |o, l, s| {
                    pages::message(o, l, fs_error(e), back, s)
                }),
            },
            Method::Post => {
                let mut v = [0u8; 300];
                let op = web::field(r.query(), "op", &mut v).unwrap_or("");
                let result = match op {
                    "mkdir" => {
                        let mut name_buf = [0u8; 300];
                        let name = web::field(body, "name", &mut name_buf).unwrap_or("").trim();
                        if name.is_empty() || name.contains('/') || !safe_path(name) {
                            Err(-22)
                        } else {
                            let mut path = [0u8; 1600];
                            let path = join(full, name, &mut path);
                            let r = disk.create(path, true).map(|f| disk.close(f));
                            if r.is_ok() {
                                println!("webadmin: created folder '{path}'");
                            }
                            r
                        }
                    }
                    "delete" if !rel.is_empty() => {
                        let r = disk.remove(full);
                        if r.is_ok() {
                            println!("webadmin: deleted '{full}'");
                        }
                        r
                    }
                    _ => Err(-22),
                };
                match result {
                    // After a delete, show the folder that held the item.
                    Ok(()) if op == "delete" => redirect(c, back, ""),
                    Ok(()) => {
                        let mut here = [0u8; 1100];
                        redirect(c, dir_url(t.base, rel, &mut here), "")
                    }
                    Err(-22) => page(c, 400, "", false, |o, l, s| {
                        pages::message(o, l, "web.error.bad_name", back, s)
                    }),
                    Err(e) => page(c, status_of(e), "", false, |o, l, s| {
                        pages::message(o, l, fs_error(e), back, s)
                    }),
                }
            }
            Method::Put => {
                if !r.upload_header || rel.is_empty() {
                    return page(c, 403, "", false, |o, l, s| {
                        pages::message(o, l, "web.error.forbidden", back, s)
                    });
                }
                let file = match disk.create(full, false) {
                    Ok(f) => Ok(f),
                    Err(EEXIST) => disk.open(full).and_then(|mut f| {
                        if f.is_dir {
                            disk.close(f);
                            return Err(EEXIST);
                        }
                        disk.truncate(&mut f, 0).map(|_| f)
                    }),
                    Err(e) => Err(e),
                };
                c.phase = Phase::Upload;
                c.offset = 0;
                c.place = t.place;
                match file {
                    Ok(f) => {
                        c.file = Some(f);
                        c.failed = None;
                    }
                    Err(e) => {
                        c.file = None;
                        c.failed = Some(fs_error(e));
                    }
                }
                println!("webadmin: receiving '{full}' ({} bytes)", c.remaining);
            }
            Method::Other => page(c, 405, "", false, |o, l, s| {
                pages::message(o, l, "web.error.forbidden", back, s)
            }),
        }
    }

    /// Writes received body bytes of an upload; answers when it is all
    /// there.
    fn upload(&mut self, c: &mut Conn) {
        let n = (c.in_len as u64).min(c.remaining) as usize;
        if n > 0 {
            if let (None, Some(mut f), Some(disk)) = (c.failed, c.file, self.mount(c.place)) {
                match disk.write_all(&mut f, c.offset, &c.inbuf[..n]) {
                    Ok(()) => c.file = Some(f),
                    Err(e) => c.failed = Some(fs_error(e)),
                }
            }
            c.offset += n as u64;
            c.remaining -= n as u64;
            c.consume(n);
        }
        if c.remaining > 0 {
            return;
        }
        if let (Some(f), Some(disk)) = (c.file.take(), self.mount(c.place)) {
            disk.close(f);
        }
        match c.failed {
            None => {
                println!("webadmin: upload done ({} bytes)", c.offset);
                let mut o = body_out(c);
                o.str("ok");
                finish(c, 201, "text/plain; charset=utf-8", 2, "", false);
            }
            Some(key) => {
                println!("webadmin: upload failed ({key})");
                page(c, 507, "", false, |o, l, s| pages::message(o, l, key, "/", s));
            }
        }
    }

    /// Refills the output buffer of a download.
    fn download(&mut self, c: &mut Conn) {
        let (Some(f), Some(disk)) = (c.file, self.mount(c.place)) else {
            c.phase = Phase::Close;
            return;
        };
        let want = (c.remaining as usize).min(OUT_SIZE);
        match disk.read(&f, c.offset, &mut c.out[..want]) {
            Ok(n) if n > 0 => {
                c.out_pos = 0;
                c.out_len = n;
                c.offset += n as u64;
                c.remaining -= n as u64;
            }
            // The file shrank or the disk failed: the response cannot be
            // completed, so the connection ends.
            _ => c.remaining = 0,
        }
        if c.remaining == 0 {
            disk.close(f);
            c.file = None;
            c.phase = if c.out_len > c.out_pos { Phase::Respond } else { Phase::Close };
        }
    }

    /// Reads whatever requests the input holds.
    fn pump(&mut self, c: &mut Conn) {
        loop {
            match c.phase {
                Phase::Head if !c.pending_out() => {
                    if !self.next_request(c) {
                        return;
                    }
                }
                Phase::Upload => {
                    self.upload(c);
                    if c.phase == Phase::Upload {
                        return;
                    }
                }
                _ => return,
            }
        }
    }

    /// Parses and handles the next request in the input. Returns false
    /// when more input is needed.
    fn next_request(&mut self, c: &mut Conn) -> bool {
        let parsed = web::parse(&c.inbuf[..c.in_len]);
        let request = match parsed {
            Ok(Some(r)) => r,
            Ok(None) => return false,
            Err(e) => {
                c.keep_alive = false;
                let status = if e == web::Error::TooLarge { 431 } else { 400 };
                c.in_len = 0;
                page(c, status, "", false, |o, l, s| {
                    pages::message(o, l, "web.error.forbidden", "/", s)
                });
                return false;
            }
        };
        let Some(length) = request.content_length() else {
            c.keep_alive = false;
            c.in_len = 0;
            page(c, 400, "", false, |o, l, s| pages::message(o, l, "web.error.forbidden", "/", s));
            return false;
        };
        let mut r = Req {
            method: match request.method {
                "GET" => Method::Get,
                "HEAD" => Method::Head,
                "POST" => Method::Post,
                "PUT" => Method::Put,
                _ => Method::Other,
            },
            path: [0; 1024],
            path_len: 0,
            query: [0; 512],
            query_len: 0,
            token: [0; 64],
            token_len: 0,
            same_origin: true,
            upload_header: request.header("X-Foddi-Upload") == Some("1"),
            download: false,
        };
        r.path_len = web::decode(request.path, false, &mut r.path).map_or(0, |p| p.len());
        let q = request.query.as_bytes();
        if q.len() <= r.query.len() {
            r.query[..q.len()].copy_from_slice(q);
            r.query_len = q.len();
        }
        r.download = request.query.split('&').any(|p| p == "download=1");
        if let Some(t) = request.cookie(SESSION_COOKIE).filter(|t| t.len() <= 64) {
            r.token[..t.len()].copy_from_slice(t.as_bytes());
            r.token_len = t.len();
        }
        if let Some(origin) = request.header("Origin") {
            let host = request.header("Host").unwrap_or("");
            let origin_host = origin.split_once("://").map(|(_, h)| h).unwrap_or("");
            r.same_origin = !host.is_empty() && origin_host == host;
        }
        c.signed_in = false;
        c.lang = if request.prefers_italian() { Lang::Italian } else { Lang::English };
        c.keep_alive = request.keep_alive();
        let head_len = request.head_len;
        let path_ok = r.path_len > 0;
        if r.method == Method::Put {
            // The body streams to the file.
            c.consume(head_len);
            c.remaining = length;
            if path_ok {
                self.handle(c, &r, "");
            } else {
                page(c, 400, "", false, |o, l, s| {
                    pages::message(o, l, "web.error.not_found", "/", s)
                });
            }
            if c.phase != Phase::Upload {
                // Refused before the body: do not try to read it.
                c.keep_alive = false;
                c.in_len = 0;
            }
            return true;
        }
        if length > MAX_FORM as u64 {
            c.keep_alive = false;
            c.in_len = 0;
            page(c, 413, "", false, |o, l, s| pages::message(o, l, "web.error.forbidden", "/", s));
            return false;
        }
        let total = head_len + length as usize;
        if c.in_len < total {
            return false;
        }
        let mut form = [0u8; MAX_FORM];
        form[..length as usize].copy_from_slice(&c.inbuf[head_len..total]);
        c.consume(total);
        let body = core::str::from_utf8(&form[..length as usize]).unwrap_or("");
        if !path_ok {
            page(c, 400, "", false, |o, l, s| pages::message(o, l, "web.error.not_found", "/", s));
            return true;
        }
        self.handle(c, &r, body);
        true
    }
}

/// `<base>/<dir>/` for a folder path.
fn dir_url<'a>(base: &str, rel: &str, buf: &'a mut [u8]) -> &'a str {
    let mut o = Out::new(buf);
    o.str(base);
    o.str("/");
    if !rel.is_empty() {
        o.str(rel);
        o.str("/");
    }
    let n = o.len;
    core::str::from_utf8(&buf[..n]).unwrap_or("/")
}

/// The URL of the folder that holds `rel`.
fn parent_url<'a>(base: &str, rel: &str, buf: &'a mut [u8]) -> &'a str {
    let parent = rel.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
    dir_url(base, if rel.is_empty() { "" } else { parent }, buf)
}

/// `a/b`, or whichever of the two is not empty.
fn join<'a>(a: &str, b: &str, buf: &'a mut [u8]) -> &'a str {
    let mut o = Out::new(buf);
    o.str(a);
    if !a.is_empty() && !b.is_empty() {
        o.str("/");
    }
    o.str(b);
    let n = if o.overflow { 0 } else { o.len };
    core::str::from_utf8(&buf[..n]).unwrap_or("")
}

/// Checks a password and its repetition; the locale key of the problem.
fn password_error(p1: &str, p2: &str) -> Option<&'static str> {
    if p1 != p2 {
        Some("web.setup.mismatch")
    } else if p1.chars().count() < 8 {
        Some("web.setup.short")
    } else {
        None
    }
}

/// The listing page of folder `dir` at `rel` of target `t`.
fn listing(c: &mut Conn, disk: &mut Mount, dir: FileInfo, t: &Target, rel: &str, head_only: bool) {
    use core::fmt::Write;
    let lang = c.lang;
    let on_disk = t.prefix.is_empty();
    let mut o = body_out(c);
    pages::start(&mut o, lang, Some(if on_disk { pages::Tab::Files } else { pages::Tab::Shares }));
    o.str("<main><h1>");
    if on_disk {
        let _ = write!(o, "<a href=\"/files/\">{}</a>", tr(lang, "web.nav.files"));
    } else {
        let _ = write!(o, "<a href=\"/shares/\">{}</a> / <a href=\"", tr(lang, "web.nav.shares"));
        o.str(t.base);
        o.str("/\">");
        o.html(t.base.rsplit('/').next().unwrap_or(""));
        o.str("</a>");
    }
    let mut so_far = 0;
    for part in rel.split('/').filter(|p| !p.is_empty()) {
        so_far += part.len() + usize::from(so_far > 0);
        o.str(" / <a href=\"");
        o.str(t.base);
        o.str("/");
        o.url(&rel[..so_far]);
        o.str("/\">");
        o.html(part);
        o.str("</a>");
    }
    o.str("</h1><div class=\"card\">");
    if !t.write {
        let _ = write!(o, "<p class=\"muted\">{}</p>", tr(lang, "web.files.read_only"));
    }
    if !rel.is_empty() {
        let mut up = [0u8; 1100];
        let up = parent_url(t.base, rel, &mut up);
        o.str("<p><a href=\"");
        o.url(up);
        let _ = write!(o, "\">↑ {}</a></p>", tr(lang, "web.files.up"));
    }
    let _ = write!(
        o,
        "<table><tr><th>{}</th><th class=\"num\">{}</th><th>{}</th><th></th></tr>",
        tr(lang, "web.files.name"),
        tr(lang, "web.files.size"),
        tr(lang, "web.files.modified")
    );
    let mut shown = 0;
    let mut truncated = false;
    // Folders first, then files.
    for folders in [true, false] {
        let mut index = 0;
        while let Ok(Some(e)) = disk.read_dir(&dir, index) {
            index += 1;
            let name = e.name();
            if e.is_dir != folders || name == "." || name == ".." {
                continue;
            }
            if on_disk && rel.is_empty() && name.eq_ignore_ascii_case("FoddiOS") {
                continue;
            }
            // Keep room for the end of the page.
            if o.len + 2048 > OUT_SIZE - HEAD_ROOM - 4096 {
                truncated = true;
                break;
            }
            shown += 1;
            let mut link = [0u8; 1400];
            let mut l = Out::new(&mut link);
            l.str(t.base);
            l.str("/");
            if !rel.is_empty() {
                l.url(rel);
                l.str("/");
            }
            l.url(name);
            if e.is_dir {
                l.str("/");
            }
            let n = l.len;
            let href = core::str::from_utf8(&link[..n]).unwrap_or("/");
            let _ = write!(o, "<tr><td>{}<a href=\"{href}\">", if e.is_dir { "📁 " } else { "" });
            o.html(name);
            o.str("</a></td><td class=\"num\">");
            if e.is_dir {
                o.str(tr(lang, "web.files.folder"));
            } else {
                pages::size(&mut o, lang, e.size);
            }
            o.str("</td><td>");
            pages::date(&mut o, e.modified);
            let action = href.trim_end_matches('/');
            o.str("</td><td class=\"num\">");
            if !e.is_dir {
                let _ = write!(o, "<a href=\"{action}?download=1\">⬇</a> ");
            }
            if t.write {
                let _ = write!(
                    o,
                    "<form class=\"inline\" method=\"post\" action=\"{action}?op=delete\" \
                     onsubmit=\"return confirm(this.dataset.q)\" data-q=\"{}\">\
                     <button class=\"ghost small\">{}</button></form>",
                    tr(lang, "web.files.delete.confirm"),
                    tr(lang, "web.files.delete")
                );
            }
            o.str("</td></tr>");
        }
        if truncated {
            break;
        }
    }
    o.str("</table>");
    if shown == 0 {
        let _ = write!(o, "<p class=\"muted\">{}</p>", tr(lang, "web.files.empty"));
    }
    if truncated {
        let _ = write!(o, "<p class=\"muted\">{}</p>", tr(lang, "web.files.too_many"));
    }
    if t.write {
        let mut here = [0u8; 1100];
        let here = dir_url(t.base, rel, &mut here);
        o.str("<div class=\"row\"><form class=\"inline\" method=\"post\" action=\"");
        o.url(here);
        let _ = write!(
            o,
            "?op=mkdir\"><input name=\"name\" placeholder=\"{}\" required> \
             <button class=\"ghost\">{}</button></form>\
             <form id=\"up\" class=\"inline\"><input type=\"file\" id=\"pick\" multiple required> \
             <button data-busy=\"{}\">{}</button></form></div>",
            tr(lang, "web.files.new_folder"),
            tr(lang, "web.files.create"),
            tr(lang, "web.files.uploading"),
            tr(lang, "web.files.upload")
        );
    }
    o.str("</div></main>");
    if t.write {
        o.str(pages::UPLOAD_SCRIPT);
    }
    pages::end(&mut o);
    let len = o.len.min(OUT_SIZE - HEAD_ROOM);
    finish(c, 200, "text/html; charset=utf-8", len, "", head_only);
}

fn main() -> i32 {
    let port = match libfoddi::start_args()[0] {
        0 => 80,
        p => p as u16,
    };
    let mut net = match Net::connect(NETD, NET_BUF) {
        Ok(n) => n,
        Err(e) => {
            println!("webadmin: cannot reach netd: error {e}");
            return 1;
        }
    };
    // Wait for an address: without one there is nobody to serve.
    let mut address = None;
    for _ in 0..600 {
        match net.config() {
            Ok(Some(c)) => {
                address = Some(c.address);
                break;
            }
            Ok(None) => sleep_ms(100),
            Err(e) => {
                println!("webadmin: no network: error {e}");
                return 0;
            }
        }
    }
    let Some(address) = address else {
        println!("webadmin: no network address, not starting");
        return 0;
    };
    let mut disk = Mount::connect(VFS, "disk", FS_BUF).ok();
    // Off until the user turns on remote administration (ADR-0051); the
    // address left by an earlier run must not show in Settings.
    if !disk.as_mut().is_some_and(libfoddi::sharing::enabled) {
        if let Some(d) = disk.as_mut() {
            let _ = d.remove(STATUS_FILE);
        }
        println!("webadmin: off (remote administration is off in Settings > System)");
        return 0;
    }
    let auth = Auth::load(disk.as_mut());
    let listener = match net.tcp_listen(port) {
        Ok(l) => l,
        Err(e) => {
            println!("webadmin: cannot listen on port {port}: error {e}");
            return 1;
        }
    };
    println!("webadmin: ready at http://{}{}", address, PortSuffix(port));
    // HTTPS on 443 (or start argument 1), with a self-signed certificate.
    let tls_port = match libfoddi::start_args()[1] {
        0 => 443,
        p => p as u16,
    };
    let https = Https::load_or_make(disk.as_mut(), address);
    let secure_listener = match (&https, net.tcp_listen(tls_port)) {
        (Some(h), Ok(l)) => {
            let mut f = [0u8; 95];
            h.fingerprint(&mut f);
            let f = core::str::from_utf8(&f).unwrap_or("");
            println!("webadmin: HTTPS ready at https://{address}{}", TlsPortSuffix(tls_port));
            println!("webadmin: certificate SHA-256 {f}");
            Some(l)
        }
        (None, _) => {
            println!("webadmin: no certificate, HTTPS off");
            None
        }
        (_, Err(e)) => {
            println!("webadmin: cannot listen on port {tls_port}: error {e}");
            None
        }
    };
    let https = if secure_listener.is_some() { https } else { None };
    if !auth.has_password() {
        println!("webadmin: setup code {}", auth.setup_code());
    }
    let vols = Volumes::new(FS_BUF + libfoddi::volumes::WINDOW);
    let mut server = Server {
        net,
        disk,
        vols,
        auth,
        url: [0; 32],
        url_len: 0,
        https,
        secure: [0; 32],
        secure_len: 0,
        https_only: false,
    };
    server.https_only = server.disk.as_mut().is_some_and(|m| {
        let mut buf = [0u8; 128];
        let n = m.read_file(PANEL_FILE, &mut buf).unwrap_or(0);
        core::str::from_utf8(&buf[..n]).is_ok_and(|t| t.lines().any(|l| l.trim() == "https_only=1"))
    });
    {
        use core::fmt::Write;
        let mut text = foddi_locale::Text::<32>::new();
        let _ = write!(text, "http://{}{}", address, PortSuffix(port));
        let url = text.as_str().as_bytes();
        server.url[..url.len()].copy_from_slice(url);
        server.url_len = url.len();
        let mut text = foddi_locale::Text::<32>::new();
        let _ = write!(text, "https://{}{}", address, TlsPortSuffix(tls_port));
        let url = text.as_str().as_bytes();
        server.secure[..url.len()].copy_from_slice(url);
        server.secure_len = url.len();
    }
    server.publish();
    // SAFETY: single-threaded; the only reference to the connections.
    let conns = unsafe { &mut *core::ptr::addr_of_mut!(CONNS) };
    // SAFETY: as above; TLS[i] belongs to CONNS[i].
    let tls = unsafe { &mut *core::ptr::addr_of_mut!(TLS) };
    loop {
        let mut want_write = 0u64;
        for (c, t) in conns.iter().zip(tls.iter()).filter(|(c, _)| c.used) {
            if c.pending_out() || (c.tls && !t.output().is_empty()) {
                want_write |= 1 << c.socket;
            }
        }
        let (readable, writable) = match server.net.wait(want_write, 1000) {
            Ok(r) => r,
            Err(e) => {
                println!("webadmin: wait failed: error {e}");
                sleep_ms(1000);
                continue;
            }
        };
        for (l, secure) in [(Some(listener), false), (secure_listener, true)] {
            let Some(l) = l.filter(|&l| readable & 1 << l != 0) else { continue };
            while let Some(i) = conns.iter().position(|c| !c.used) {
                let c = &mut conns[i];
                match server.net.tcp_accept(l, false) {
                    Ok((socket, _, _)) => {
                        c.tls = secure;
                        tls[i].reset();
                        c.used = true;
                        c.socket = socket;
                        c.in_len = 0;
                        c.out_pos = 0;
                        c.out_len = 0;
                        c.phase = Phase::Head;
                        c.keep_alive = true;
                        c.file = None;
                        c.last = uptime_ms();
                    }
                    Err(EAGAIN) => break,
                    Err(_) => break,
                }
            }
        }
        let now = uptime_ms();
        for (c, t) in conns.iter_mut().zip(tls.iter_mut()).filter(|(c, _)| c.used) {
            let mut t = c.tls.then_some(t);
            let bit = 1u64 << c.socket;
            let mut alive = true;
            if writable & bit != 0 || (!c.pending_out() && c.phase != Phase::Head) {
                alive = flush(&mut server, c, t.as_deref_mut());
            }
            let buffered = t.as_ref().is_some_and(|t| t.has_input());
            if alive && (readable & bit != 0 || buffered) && c.in_len < IN_SIZE {
                match receive(&mut server, c, t.as_deref_mut()) {
                    Ok(0) => alive = false,
                    Ok(n) => {
                        c.in_len += n;
                        c.last = now;
                    }
                    Err(EAGAIN) => {}
                    Err(_) => alive = false,
                }
            }
            if alive {
                server.pump(c);
                // A response may be ready to go out right away.
                if c.pending_out() || c.phase != Phase::Head {
                    alive = flush(&mut server, c, t.as_deref_mut());
                }
            }
            if alive && now.saturating_sub(c.last) > IDLE_MS {
                alive = false;
            }
            if !alive {
                if let (Some(f), Some(disk)) = (c.file.take(), server.mount(c.place)) {
                    disk.close(f);
                }
                if let Some(t) = t {
                    t.close();
                    let _ = send_tls(&mut server.net, c.socket, t);
                }
                server.net.tcp_close(c.socket);
                c.used = false;
            }
        }
    }
}

/// Sends what fits of the output; moves to the next phase when it is all
/// out. Returns false when the connection should close.
fn flush(server: &mut Server, c: &mut Conn, mut t: Option<&mut Tls>) -> bool {
    loop {
        // Encrypted bytes go out before more are made.
        if let Some(t) = t.as_deref_mut() {
            if send_tls(&mut server.net, c.socket, t).is_err() {
                return false;
            }
            if !t.output().is_empty() {
                return true;
            }
        }
        if c.pending_out() {
            match send_some(server, c.socket, t.as_deref_mut(), &c.out[c.out_pos..c.out_len]) {
                Ok(0) => return true,
                Ok(n) => {
                    c.out_pos += n;
                    c.last = uptime_ms();
                }
                Err(_) => return false,
            }
            if c.pending_out() {
                return true;
            }
        }
        match c.phase {
            Phase::Download => {
                server.download(c);
                if c.phase == Phase::Close && !c.pending_out() {
                    return false;
                }
            }
            Phase::Respond => {
                c.phase = if c.keep_alive { Phase::Head } else { Phase::Close };
                c.out_pos = 0;
                c.out_len = 0;
                if c.phase == Phase::Head {
                    server.pump(c);
                    if !c.pending_out() {
                        return true;
                    }
                }
            }
            Phase::Close => return false,
            Phase::Head | Phase::Upload => return true,
        }
    }
}

/// Sends plain bytes: straight to the socket, or encrypted through TLS.
/// Returns how many it took.
fn send_some(
    server: &mut Server,
    socket: u64,
    t: Option<&mut Tls>,
    data: &[u8],
) -> Result<usize, i64> {
    let Some(t) = t else { return server.net.tcp_send_some(socket, data) };
    let n = t.write(data);
    send_tls(&mut server.net, socket, t)?;
    Ok(n)
}

/// Sends what TLS has ready, as far as the socket takes it.
fn send_tls(net: &mut Net, socket: u64, t: &mut Tls) -> Result<(), i64> {
    while !t.output().is_empty() {
        let n = net.tcp_send_some(socket, t.output())?;
        if n == 0 {
            break;
        }
        t.sent(n);
    }
    Ok(())
}

/// Receives into the connection's input: from the socket, or decrypted
/// through TLS (which may first need handshake bytes from the socket).
fn receive(server: &mut Server, c: &mut Conn, t: Option<&mut Tls>) -> Result<usize, i64> {
    let Some(t) = t else { return server.net.tcp_recv_now(c.socket, &mut c.inbuf[c.in_len..]) };
    let Some(https) = server.https.as_ref() else { return Err(EIO) };
    let id = https.identity();
    loop {
        // Records already here first.
        let r = t.process(&id, syscall::random);
        let n = t.read(&mut c.inbuf[c.in_len..]);
        let sent = send_tls(&mut server.net, c.socket, t);
        if r.is_err() {
            return Err(EIO);
        }
        sent?;
        if n > 0 {
            return Ok(n);
        }
        if t.is_closed() {
            return Ok(0);
        }
        let space = t.input_space();
        if space.is_empty() {
            return Err(EAGAIN);
        }
        match server.net.tcp_recv_now(c.socket, space)? {
            0 => return Ok(0),
            got => t.received(got),
        }
    }
}

/// ":port" unless it is 443.
struct TlsPortSuffix(u16);

impl core::fmt::Display for TlsPortSuffix {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        if self.0 == 443 { Ok(()) } else { write!(f, ":{}", self.0) }
    }
}

/// ":port" unless it is 80.
struct PortSuffix(u16);

impl core::fmt::Display for PortSuffix {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        if self.0 == 80 { Ok(()) } else { write!(f, ":{}", self.0) }
    }
}
