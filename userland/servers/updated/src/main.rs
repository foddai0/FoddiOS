//! `updated`: keeps an installed FoddiOS up to date (ADR-0018).
//!
//! At start it settles a trial boot: when the system runs a slot that was
//! just updated, the boot loader is first pointed back at the old slot,
//! and only after the system has run for a while is the new slot made
//! permanent; when the system runs the old slot after an update (the new
//! one did not start), the update is marked failed. Then, once the
//! network is up and every few hours, it fetches the signed manifest from
//! the update server; a newer version is downloaded into the other slot,
//! checked (size, SHA-256, Ed25519 signature of the manifest) and made the
//! slot to boot next, on trial. The machine never restarts by itself: the
//! user restarts from Settings when it suits them. Only when automatic
//! restarts are turned on (`night` in `/system/foddios/restart`, for
//! servers) does it restart at night, 03:00-04:59 local time; the boot
//! tests restart at once.
//!
//! The server is `https://host[:port]/path` (one line) in
//! `/system/foddios/server`, which overrides the built-in address in
//! `/boot/update-server` (set when the image is built, `make
//! UPDATE_URL=...`, and carried by every update); `<path>/manifest` and
//! the package file named in it are fetched from there.
//!
//! Settings asks it for the status, to check now and to restart into a
//! waiting update (`libfoddi::update`).
//!
//! Capabilities: 0 = vfs (SEND), 1 = netd (client badge), 2 = power,
//! 3 = its endpoint (RECV), 4 = init's supervisor endpoint (SEND), to
//! restart services from an update (ADR-0053).
//! Start arguments: 0 = the running slot (1 A, 2 B; 0 live: nothing to
//! do), 1 = 1 under the boot tests (`updatetest` on the kernel command
//! line: the test server and the test key, short delays).

#![no_std]
#![no_main]

use core::fmt::Write;

use foddi_crypto::hash::{Hash, Sha256};
use foddi_slots::{Buf, LIMINE_CONF_PATH, STATE_PATH, Slot, State, Version};
use foddi_tls::http::Streaming;
use foddi_tls::tls::{Buffers, Client, Config, Transport};
use foddi_tls::x509;
use foddi_update::{Manifest, RELEASE_KEY, TEST_KEY, TarMember};
use libfoddi::fs::{FileInfo, Mount};
use libfoddi::ipc::{self, Handle, Message};
use libfoddi::net::{Ipv4, Net};
use libfoddi::syscall::{self, EINVAL, EIO, ENOENT};
use libfoddi::update::{
    State as UpdateState, Status, UPDATE_APP_INFO, UPDATE_AUTO_RESTART, UPDATE_CHECK,
    UPDATE_RESTART, UPDATE_STATUS, UPDATE_WATCH,
};
use libfoddi::{println, system};

mod apps;
mod live;

libfoddi::entry!(main);

const VFS: Handle = 0;
const NETD: Handle = 1;
const POWER: Handle = 2;
const ENDPOINT: Handle = 3;
const SUPERVISOR: Handle = 4;

const SYS_BUF: u64 = 0x1000_0000;
const BOOT_BUF: u64 = 0x1100_0000;
const NET_BUF: u64 = 0x1200_0000;

const SERVER_PATH: &str = "/foddios/server";
/// `night`: restart into a waiting update at night by itself.
const RESTART_PATH: &str = "/foddios/restart";
static TEST_ROOT: &[u8] = include_bytes!("../../../../build/test-keys/root.der");

/// Delays, in milliseconds: (confirm a trial boot, check again, retry
/// after an error).
const REAL_DELAYS: (u64, u64, u64) = (120_000, 6 * 3_600_000, 1_800_000);
const TEST_DELAYS: (u64, u64, u64) = (5_000, 3_600_000, 3_000);

/// Where updates come from.
struct Server {
    host: Buf<128>,
    port: u16,
    /// Path of the folder holding the manifest, without a trailing '/'.
    path: Buf<128>,
    dns: Option<(Ipv4, u16)>,
    roots: &'static [u8],
}

impl Server {
    /// Parses `https://host[:port]/path`.
    fn parse(url: &str) -> Option<Server> {
        let rest = url.trim().strip_prefix("https://")?;
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        let (host, port) = match authority.rsplit_once(':') {
            Some((h, p)) => (h, p.parse().ok()?),
            None => (authority, 443),
        };
        if host.is_empty() {
            return None;
        }
        let mut s = Server {
            host: Buf::default(),
            port,
            path: Buf::default(),
            dns: None,
            roots: x509::ROOTS,
        };
        s.host.write_str(host).ok()?;
        let path = path.trim_end_matches('/');
        if !path.is_empty() {
            write!(s.path, "/{path}").ok()?;
        }
        Some(s)
    }

    fn test() -> Server {
        Server::for_test(Server::parse("https://foddios.test:8449/stable").unwrap())
    }

    fn for_test(mut s: Server) -> Server {
        s.dns = Some((Ipv4::new(10, 0, 2, 2), 5353));
        s.roots = TEST_ROOT;
        s
    }
}

static mut NET: Option<Net> = None;
static mut TLS: Buffers = Buffers::new();
static mut STREAM: Streaming = Streaming::new();
static mut CHUNK: [u8; 32 * 1024] = [0; 32 * 1024];

fn net() -> Result<&'static mut Net, i64> {
    // SAFETY: one thread; NET is only touched here and each caller uses the
    // reference for one call at a time.
    let slot = unsafe { &mut *core::ptr::addr_of_mut!(NET) };
    if slot.is_none() {
        *slot = Some(Net::connect(NETD, NET_BUF)?);
    }
    Ok(slot.as_mut().unwrap())
}

struct Tcp {
    socket: u64,
}

impl Transport for Tcp {
    fn send(&mut self, data: &[u8]) -> Result<(), i64> {
        net()?.tcp_send(self.socket, data)
    }

    fn recv(&mut self, buf: &mut [u8]) -> Result<usize, i64> {
        net()?.tcp_recv(self.socket, buf)
    }
}

impl Drop for Tcp {
    fn drop(&mut self) {
        if let Ok(n) = net() {
            n.tcp_close(self.socket);
        }
    }
}

/// Where one request goes: `https://host[:port]<path>`, the path with
/// its query (the download addresses GitHub redirects to are long).
struct Target {
    host: Buf<128>,
    port: u16,
    path: Buf<2048>,
}

impl Target {
    const EMPTY: Target = Target {
        host: Buf { bytes: [0; 128], len: 0 },
        port: 443,
        path: Buf { bytes: [0; 2048], len: 0 },
    };

    /// Becomes the absolute `https://` address `url`.
    fn set_url(&mut self, url: &str) -> Option<()> {
        let rest = url.trim().strip_prefix("https://")?;
        let cut = rest.find(['/', '?']).unwrap_or(rest.len());
        let (authority, path) = rest.split_at(cut);
        let (host, port) = match authority.rsplit_once(':') {
            Some((h, p)) => (h, p.parse().ok()?),
            None => (authority, 443),
        };
        if host.is_empty() || host.contains('@') {
            return None;
        }
        self.host.len = 0;
        self.host.write_str(host).ok()?;
        self.port = port;
        self.path.len = 0;
        if !path.starts_with('/') {
            self.path.write_str("/").ok()?;
        }
        self.path.write_str(path).ok()
    }

    /// Follows a redirect to an absolute `https://` address, or to a path
    /// on the same server. Plain `http://` is refused.
    fn follow(&mut self, location: &str) -> Option<()> {
        let location = location.trim();
        if location.starts_with("https://") {
            return self.set_url(location);
        }
        if !location.starts_with('/') || location.starts_with("//") {
            return None;
        }
        self.path.len = 0;
        self.path.write_str(location).ok()
    }
}

static mut TARGET: Target = Target::EMPTY;
static mut MANIFEST_TEXT: Buf<2048> = Buf { bytes: [0; 2048], len: 0 };

/// Redirects followed per request (GitHub's `releases/latest/download`
/// takes two: to the newest release, then to the file's storage).
const MAX_REDIRECTS: usize = 5;

/// Starts a GET of `<server path>/<name>`, following redirects, and hands
/// the body, piece by piece, to `sink`. Returns the number of bytes.
fn fetch(
    server: &Server,
    name: &str,
    mut sink: impl FnMut(&[u8]) -> Result<(), i64>,
) -> Result<u64, i64> {
    // SAFETY: one thread, and one request at a time (fetch is not
    // reentrant). The 2 KiB target stays off the 64 KiB stack.
    let target = unsafe { &mut *core::ptr::addr_of_mut!(TARGET) };
    target.host.len = 0;
    target.path.len = 0;
    target.port = server.port;
    target.host.write_str(server.host.as_str()).map_err(|_| EINVAL)?;
    write!(target.path, "{}/{name}", server.path.as_str()).map_err(|_| EINVAL)?;
    let mut redirects = 0;
    loop {
        if let Some(n) = get(server, target, &mut sink)? {
            return Ok(n);
        }
        redirects += 1;
        if redirects > MAX_REDIRECTS {
            println!("updated: too many redirects for {name}");
            return Err(EIO);
        }
    }
}

/// One GET of `target`: the body goes to `sink` and its length comes
/// back, or, on a redirect, `target` becomes its destination and `None`
/// comes back.
fn get(
    server: &Server,
    target: &mut Target,
    sink: &mut impl FnMut(&[u8]) -> Result<(), i64>,
) -> Result<Option<u64>, i64> {
    let host = target.host.as_str();
    let ip = net()?.resolve(host, server.dns)?;
    let socket = net()?.tcp_connect(ip, target.port)?;
    let cfg = Config {
        host,
        now: (syscall::time_now_ms() / 1000) as i64,
        random: syscall::random,
        roots: server.roots,
        alpn: Some(b"http/1.1"),
        pin: None,
    };
    // SAFETY: one thread and one connection at a time.
    let (bufs, stream, chunk) = unsafe {
        (
            &mut *core::ptr::addr_of_mut!(TLS),
            &mut *core::ptr::addr_of_mut!(STREAM),
            &mut *core::ptr::addr_of_mut!(CHUNK),
        )
    };
    let mut tls = Client::connect(Tcp { socket }, bufs, &cfg).map_err(|e| {
        println!("updated: cannot connect to {host}: {e}");
        EIO
    })?;
    let path = target.path.as_str();
    // The log names the file, not the (long, signed) query of a download.
    let shown = path.split('?').next().unwrap_or(path);
    stream.begin(&mut tls, "GET", host, path, &[], &[]).map_err(|e| {
        println!("updated: request for {shown} failed: {e}");
        EIO
    })?;
    if matches!(stream.status, 301 | 302 | 303 | 307 | 308) {
        let mut from = Buf::<128>::default();
        let _ = write!(from, "{host}{shown}");
        tls.close();
        let next = stream.header("location").and_then(|l| target.follow(l));
        return match next {
            Some(()) => {
                println!("updated: {} redirects to {}", from.as_str(), target.host.as_str());
                Ok(None)
            }
            None => {
                println!("updated: {} gave an unusable redirect", from.as_str());
                Err(EIO)
            }
        };
    }
    if stream.status != 200 {
        println!("updated: {host}{shown} answered HTTP {}", stream.status);
        tls.close();
        return Err(if stream.status == 404 { ENOENT } else { EIO });
    }
    let mut total = 0u64;
    loop {
        let n = stream.read(&mut tls, chunk).map_err(|e| {
            println!("updated: download of {shown} failed: {e}");
            EIO
        })?;
        if n == 0 {
            break;
        }
        sink(&chunk[..n])?;
        total += n as u64;
    }
    tls.close();
    Ok(Some(total))
}

/// Opens `path` empty (creating it if needed).
fn open_empty(m: &mut Mount, path: &str) -> Result<FileInfo, i64> {
    match m.open(path) {
        Ok(mut f) => {
            m.truncate(&mut f, 0)?;
            Ok(f)
        }
        Err(ENOENT) => m.create(path, false),
        Err(e) => Err(e),
    }
}

fn read_text<const N: usize>(m: &mut Mount, path: &str) -> Result<Buf<N>, i64> {
    let f = m.open(path)?;
    let mut b = Buf::<N>::default();
    let n = m.read(&f, 0, &mut b.bytes)?;
    m.close(f);
    b.len = n;
    Ok(b)
}

fn save_state(sys: &mut Mount, state: &State, boot_first: Slot) -> Result<(), i64> {
    let mut text = Buf::<1024>::default();
    state.write(&mut text).map_err(|_| EIO)?;
    sys.save(STATE_PATH, text.as_bytes())?;
    let mut conf = Buf::<2048>::default();
    state.write_limine_conf(boot_first, &mut conf).map_err(|_| EIO)?;
    sys.save(LIMINE_CONF_PATH, conf.as_bytes())
}

/// Settles a trial boot (see the top of the file). Returns true when
/// this boot is on trial and must be confirmed later ([`confirm_trial`]).
fn settle_trial(
    sys: &mut Mount,
    state: &mut State,
    running: Slot,
    delays: (u64, u64, u64),
) -> Result<bool, i64> {
    if !state.trial {
        return Ok(false);
    }
    if running == state.current {
        // Until this boot is confirmed, a restart goes back to the old slot.
        save_state(sys, state, running.other())?;
        let v = state.version(running).copied();
        println!(
            "updated: trial boot of slot {} ({}), confirming in {} s",
            running.letter(),
            v.as_ref().map_or("?", |v| v.name()),
            delays.0 / 1000
        );
        Ok(true)
    } else {
        // The new slot did not start: the machine came back to this one.
        let bad = state.version(state.current).map_or(0, |v| v.build);
        println!(
            "updated: the update in slot {} did not start; back on slot {}",
            state.current.letter(),
            running.letter()
        );
        state.failed = bad;
        state.current = running;
        state.trial = false;
        save_state(sys, state, running)?;
        Ok(false)
    }
}

/// Makes the slot of a trial boot permanent.
fn confirm_trial(sys: &mut Mount, state: &mut State, running: Slot) -> Result<(), i64> {
    state.trial = false;
    save_state(sys, state, running)?;
    println!("updated: slot {} confirmed", running.letter());
    Ok(())
}

/// Finds the `foddios-kernel` member of the package just written to
/// `pkg` and copies it to `kernel`.
fn extract_kernel(sys: &mut Mount, pkg: &FileInfo, kernel: &str) -> Result<u64, i64> {
    // SAFETY: one thread; the download that used CHUNK is over.
    let chunk = unsafe { &mut *core::ptr::addr_of_mut!(CHUNK) };
    let mut at = 0u64;
    let member = loop {
        let mut header = [0u8; 512];
        if sys.read(pkg, at, &mut header)? != 512 {
            return Err(EIO);
        }
        let m = TarMember::parse(&header).ok_or(EIO)?;
        if m.name() == b"foddios-kernel" {
            break m;
        }
        at += m.next;
    };
    let mut out = open_empty(sys, kernel)?;
    let mut done = 0u64;
    while done < member.size {
        let want = ((member.size - done) as usize).min(chunk.len());
        let n = sys.read(pkg, at + 512 + done, &mut chunk[..want])?;
        if n == 0 {
            return Err(EIO);
        }
        sys.write_all(&mut out, done, &chunk[..n])?;
        done += n as u64;
    }
    sys.close(out);
    Ok(done)
}

enum Outcome {
    UpToDate,
    /// Installed into the other slot; restart to use it.
    Installed(Version),
    /// Installed into the other slot and already applied: the changes
    /// needed no restart (ADR-0053).
    AppliedLive(Version),
}

/// One check: manifest, then (when newer) download and install.
fn check(
    sys: &mut Mount,
    state: &mut State,
    running: Slot,
    current: &Version,
    server: &Server,
    keys: &[[u8; 32]],
    bundled: &mut [Option<apps::Bundled>; apps::MAX],
) -> Result<Outcome, i64> {
    // SAFETY: one thread; check is not reentrant. Kept off the stack.
    let text = unsafe { &mut *core::ptr::addr_of_mut!(MANIFEST_TEXT) };
    text.len = 0;
    fetch(server, "manifest", |data| {
        text.write_str(core::str::from_utf8(data).map_err(|_| EINVAL)?).map_err(|_| EINVAL)
    })?;
    let m = match Manifest::parse(text.as_bytes(), keys) {
        Ok(m) => m,
        Err(e) => {
            println!("updated: manifest refused: {e:?}");
            return Err(EINVAL);
        }
    };
    if m.version.build <= current.build || m.version.build == state.failed {
        println!(
            "updated: up to date ({} {}; server has {})",
            current.name(),
            current.build,
            m.version.build
        );
        // The system stays; its bundled apps may still have news (ADR-0052).
        let n = apps::update(sys, bundled, current.build, server, &m)?;
        if n > 0 {
            println!("updated: {n} app(s) updated");
        }
        return Ok(Outcome::UpToDate);
    }
    let target = running.other();
    println!(
        "updated: downloading {} {} into slot {}",
        m.version.name(),
        m.version.build,
        target.letter()
    );
    // The other slot stops being bootable while it is rewritten.
    state.set_version(target, None);
    state.current = running;
    state.trial = false;
    save_state(sys, state, running)?;

    let mut path = Buf::<64>::default();
    let _ = write!(path, "{}/initrd.tar", target.dir());
    let mut pkg = open_empty(sys, path.as_str())?;
    let mut hash = Sha256::new();
    let mut offset = 0u64;
    let got = fetch(server, m.file(), |data| {
        if offset + data.len() as u64 > m.size {
            return Err(EIO);
        }
        hash.update(data);
        sys.write_all(&mut pkg, offset, data)?;
        offset += data.len() as u64;
        Ok(())
    })?;
    let mut digest = [0u8; 32];
    hash.finish(&mut digest);
    if got != m.size || digest != m.sha256 {
        println!(
            "updated: package refused: {got} bytes, checksum {}",
            if digest == m.sha256 { "ok" } else { "wrong" }
        );
        sys.close(pkg);
        return Err(EIO);
    }
    println!("updated: package verified ({got} bytes, SHA-256 and signature ok)");
    let mut kpath = Buf::<64>::default();
    let _ = write!(kpath, "{}/kernel", target.dir());
    let kernel = extract_kernel(sys, &pkg, kpath.as_str())?;
    sys.close(pkg);
    let mut vpath = Buf::<64>::default();
    let _ = write!(vpath, "{}/version", target.dir());
    let mut vline = Buf::<64>::default();
    let _ = writeln!(vline, "{}", m.version);
    sys.save(vpath.as_str(), vline.as_bytes())?;
    state.set_version(target, Some(m.version));
    state.current = target;
    state.trial = true;
    save_state(sys, state, target)?;
    println!(
        "updated: installed {} {} into slot {} (kernel {kernel} bytes); it starts at the next restart",
        m.version.name(),
        m.version.build,
        target.letter()
    );
    // What can change now, without a restart (ADR-0053)?
    let mut names = [""; apps::MAX];
    let mut n = 0;
    for b in bundled.iter().flatten() {
        names[n] = b.id.as_str();
        n += 1;
    }
    let plan = match live::compare(sys, running, target, &names[..n]) {
        Ok(plan) => plan,
        Err(e) => {
            println!("updated: cannot compare the new system with this one: error {e}");
            return Ok(Outcome::Installed(m.version));
        }
    };
    live::report(&plan);
    if !plan.live() {
        return Ok(Outcome::Installed(m.version));
    }
    match live::apply(sys, &plan, target, &m.version, SUPERVISOR) {
        Ok(()) => {
            println!("updated: {} {} applied without a restart", m.version.name(), m.version.build);
            Ok(Outcome::AppliedLive(m.version))
        }
        Err(_) => {
            println!("updated: some changes wait for the next restart");
            Ok(Outcome::Installed(m.version))
        }
    }
}

/// True once DHCP has given an address.
fn network_up() -> bool {
    net().and_then(|n| n.config()).is_ok_and(|c| c.is_some())
}

/// The notification bit of the service's timer.
const TICK: u64 = 1;

/// The service on an installed system.
struct Updater {
    sys: Mount,
    state: State,
    running: Slot,
    current: Version,
    server: Option<Server>,
    keys: &'static [[u8; 32]],
    bundled: [Option<apps::Bundled>; apps::MAX],
    test: bool,
    delays: (u64, u64, u64),
    status: Status,
    /// Uptime (ms) of the next check; `None` when there is nothing to check.
    next_check: Option<u64>,
    /// Uptime (ms) at which a trial boot is confirmed.
    confirm_at: Option<u64>,
}

impl Updater {
    /// Checks for an update now (the network must be up).
    fn run_check(&mut self) {
        let Some(server) = self.server.as_ref() else { return };
        let now = syscall::uptime_ms();
        let result = check(
            &mut self.sys,
            &mut self.state,
            self.running,
            &self.current,
            server,
            self.keys,
            &mut self.bundled,
        );
        self.status.checked_ms = syscall::time_now_ms();
        match result {
            Ok(Outcome::UpToDate) => {
                self.status.state = UpdateState::UpToDate;
                self.next_check = Some(now + self.delays.1);
            }
            Ok(Outcome::AppliedLive(v)) => {
                // Running the new version now; checks go on as usual.
                self.current = v;
                self.status.state = UpdateState::UpToDate;
                self.status.set_running(v.build, v.name());
                self.status.applied_live = true;
                self.next_check = Some(now + self.delays.1);
                if self.test {
                    // The boot test goes on with the new slot.
                    println!("updated: restarting into the update");
                    system::restart(POWER);
                }
            }
            Ok(Outcome::Installed(v)) => {
                self.status.state = UpdateState::Pending;
                self.status.set_pending(v.build, v.name());
                self.next_check = None;
                if self.test {
                    println!("updated: restarting into the update");
                    system::restart(POWER);
                }
            }
            Err(e) => {
                println!(
                    "updated: check failed: error {e}; trying again in {} s",
                    self.delays.2 / 1000
                );
                self.status.state = UpdateState::Failed;
                self.next_check = Some(now + self.delays.2);
            }
        }
    }

    /// Does what is due and returns how long to sleep (ms).
    fn tick(&mut self) -> u64 {
        let now = syscall::uptime_ms();
        if self.confirm_at.is_some_and(|t| now >= t) {
            self.confirm_at = None;
            if let Err(e) = confirm_trial(&mut self.sys, &mut self.state, self.running) {
                println!("updated: cannot confirm the trial boot: error {e}");
            }
        }
        if self.status.state == UpdateState::Pending && self.status.auto_restart {
            let hour = foddi_locale::time::local(syscall::time_zone(), syscall::time_now_ms()).hour;
            if (3..5).contains(&hour) {
                println!("updated: restarting into the update ({hour}:00)");
                system::restart(POWER);
            }
        } else if self.confirm_at.is_none() && self.next_check.is_some_and(|t| now >= t) {
            // Checks wait for the trial boot's confirmation and the network.
            if network_up() {
                self.run_check();
            } else {
                self.next_check = Some(now + if now < 120_000 { 1_000 } else { 10_000 });
            }
        }
        let mut wake = now + 60_000;
        for t in [self.confirm_at, self.next_check].into_iter().flatten() {
            wake = wake.min(t);
        }
        wake.saturating_sub(syscall::uptime_ms()).max(10)
    }

    /// Answers a request from Settings; returns the reply label.
    fn request(&mut self, label: u64, msg_on: bool) -> i64 {
        match label {
            UPDATE_STATUS => 0,
            UPDATE_CHECK => {
                println!("updated: check asked by the user");
                if self.status.state != UpdateState::Pending && self.confirm_at.is_none() {
                    self.run_check();
                }
                0
            }
            UPDATE_AUTO_RESTART => {
                let on = msg_on;
                let text: &[u8] = if on { b"night\n" } else { b"ask\n" };
                match self.sys.save(RESTART_PATH, text) {
                    Ok(()) => {
                        self.status.auto_restart = on;
                        println!(
                            "updated: restart into updates {}",
                            if on { "at night by itself" } else { "when the user asks" }
                        );
                        0
                    }
                    Err(e) => e,
                }
            }
            UPDATE_RESTART if self.status.state == UpdateState::Pending => {
                println!("updated: restarting into the update (asked by the user)");
                system::restart(POWER)
            }
            _ => EINVAL,
        }
    }

    /// Bundled app number `index` for Settings (`UPDATE_APP_INFO`).
    fn app_info(&self, index: u64, msg: &mut Message) -> i64 {
        let Some(b) = self.bundled.iter().flatten().nth(index as usize) else { return ENOENT };
        let (name, build, installed) = match b.installed {
            Some(v) => (name_word(v.name()), v.build, 1),
            None => (name_word(b.builtin.as_str()), self.current.build, 0),
        };
        let id = b.id.as_bytes();
        let mut idw = [0u8; 16];
        idw[..id.len()].copy_from_slice(id);
        msg.data = [
            u64::from_le_bytes(idw[..8].try_into().unwrap()),
            u64::from_le_bytes(idw[8..].try_into().unwrap()),
            build,
            name,
            installed,
            0,
        ];
        0
    }
}

/// A version name in 8 bytes, zero padded (as in [`Status`]).
fn name_word(name: &str) -> u64 {
    let mut b = [0u8; 8];
    let n = name.len().min(8);
    b[..n].copy_from_slice(&name.as_bytes()[..n]);
    u64::from_le_bytes(b)
}

/// Sets up the service on an installed system; `None` (after logging
/// why) when there is nothing to keep up to date.
fn installed(
    slot: u64,
    test: bool,
    current: Option<Version>,
    built_in: Option<Server>,
    boot: Option<&mut Mount>,
    status: &mut Status,
) -> Option<Updater> {
    let running = match slot {
        1 => Slot::A,
        2 => Slot::B,
        _ => {
            println!("updated: running live, nothing to update");
            return None;
        }
    };
    let delays = if test { TEST_DELAYS } else { REAL_DELAYS };
    status.state = UpdateState::Failed;
    let mut sys = match Mount::connect(VFS, "system", SYS_BUF) {
        Ok(m) => m,
        Err(e) => {
            println!("updated: no boot partition: error {e}");
            return None;
        }
    };
    let Some(current) = current else {
        println!("updated: no version in /boot");
        return None;
    };
    status.state = UpdateState::NoServer;
    let mut state =
        match read_text::<1024>(&mut sys, STATE_PATH).ok().and_then(|b| State::parse(b.as_str())) {
            Some(s) => s,
            None => {
                println!("updated: no slot state on the boot partition");
                status.state = UpdateState::Failed;
                return None;
            }
        };
    println!(
        "updated: running {} {} from slot {}",
        current.name(),
        current.build,
        running.letter()
    );
    let confirm_at = match settle_trial(&mut sys, &mut state, running, delays) {
        Ok(true) => Some(syscall::uptime_ms() + delays.0),
        Ok(false) => None,
        Err(e) => {
            println!("updated: cannot record the trial boot: error {e}");
            None
        }
    };
    let configured = read_text::<256>(&mut sys, SERVER_PATH).ok();
    // `off` in /system/foddios/server turns every check off (ADR-0077).
    let off = configured.as_ref().is_some_and(|b| b.as_str().trim() == "off");
    let server = if off {
        println!("updated: updates turned off in /system{SERVER_PATH}");
        None
    } else {
        configured.and_then(|b| Server::parse(b.as_str())).or(built_in)
    };
    // The boot tests reach their server through the test DNS server and
    // trust the test root, whatever address is configured.
    let server = if test && !off {
        Some(server.map_or_else(Server::test, Server::for_test))
    } else {
        server
    };
    match &server {
        Some(s) => {
            println!("updated: update server {}:{}{}", s.host.as_str(), s.port, s.path.as_str());
            status.state = UpdateState::NotChecked;
        }
        None => println!(
            "updated: no update server set (/system{SERVER_PATH} or /boot/update-server); not checking"
        ),
    }
    let keys: &'static [[u8; 32]] = if test { &[RELEASE_KEY, TEST_KEY] } else { &[RELEASE_KEY] };
    let next_check = server.as_ref().map(|_| 0);
    live::tidy(&mut sys, current.build);
    let bundled = apps::load(boot, Some(&mut sys), current.build);
    status.auto_restart =
        read_text::<16>(&mut sys, RESTART_PATH).is_ok_and(|b| b.as_str().trim() == "night");
    if status.auto_restart {
        println!("updated: restarts into updates at night by itself");
    }
    for b in bundled.iter().flatten() {
        match b.installed {
            Some(v) => {
                println!("updated: app {} {} {} (installed)", b.id.as_str(), v.name(), v.build)
            }
            None => println!("updated: app {} {} (built in)", b.id.as_str(), b.builtin.as_str()),
        }
    }
    Some(Updater {
        sys,
        state,
        running,
        current,
        server,
        keys,
        bundled,
        test,
        delays,
        status: *status,
        next_check,
        confirm_at,
    })
}

fn main() -> i32 {
    let [slot, test, ..] = libfoddi::start_args();
    // The running version (live as well) and the built-in update server.
    let mut boot = Mount::connect(VFS, "boot", BOOT_BUF).ok();
    let current = boot
        .as_mut()
        .and_then(|b| read_text::<128>(b, "version").ok())
        .and_then(|b| Version::parse(b.as_str().trim()));
    let built_in = boot
        .as_mut()
        .and_then(|b| read_text::<256>(b, "update-server").ok())
        .and_then(|b| Server::parse(b.as_str()));
    let mut status = match &current {
        Some(v) => Status::new(UpdateState::Live, v.build, v.name()),
        None => Status::new(UpdateState::Live, 0, "?"),
    };
    let mut updater = installed(slot, test != 0, current, built_in, boot.as_mut(), &mut status);

    let timer = ipc::notify_create().and_then(|n| ipc::notify_bind(ENDPOINT, n).map(|_| n));
    let Ok(timer) = timer else {
        println!("updated: cannot set up the timer");
        return 1;
    };
    if let Some(u) = updater.as_mut() {
        let _ = ipc::notify_after(timer, TICK, u.tick());
    }
    // The shell's notification centre, told when the state changes.
    let mut watcher: Option<(Handle, u64)> = None;
    let state_of = |u: &Option<Updater>| u.as_ref().map(|u| u.status.state);
    let mut msg = Message::new(0);
    loop {
        let Ok(token) = ipc::recv(ENDPOINT, &mut msg) else { return 1 };
        let before = state_of(&updater);
        if msg.label == ipc::NOTIFICATION {
            if let Some(u) = updater.as_mut() {
                let _ = ipc::notify_after(timer, TICK, u.tick());
            }
            if let Some((n, bits)) = watcher.filter(|_| state_of(&updater) != before) {
                let _ = ipc::notify_signal(n, bits);
            }
            continue;
        }
        if msg.label == UPDATE_APP_INFO {
            // The live system runs only its built-in apps.
            let mut reply = Message::new(0);
            let label = match updater.as_ref() {
                Some(u) => u.app_info(msg.data[0], &mut reply),
                None => ENOENT,
            };
            reply.label = label as u64;
            let _ = ipc::reply(token, &reply);
            continue;
        }
        let label = match updater.as_mut() {
            _ if msg.label == UPDATE_WATCH => {
                if msg.cap == ipc::NO_CAP {
                    EINVAL
                } else {
                    if let Some((old, _)) = watcher.replace((msg.cap as Handle, msg.data[0])) {
                        let _ = ipc::cap_close(old);
                    }
                    0
                }
            }
            Some(u) => u.request(msg.label, msg.data[0] == 1),
            None if msg.label == UPDATE_STATUS || msg.label == UPDATE_CHECK => 0,
            None => EINVAL,
        };
        let mut reply = Message::new(label as u64);
        updater.as_ref().map_or(status, |u| u.status).encode(&mut reply);
        let _ = ipc::reply(token, &reply);
        if let Some((n, bits)) = watcher.filter(|_| state_of(&updater) != before) {
            let _ = ipc::notify_signal(n, bits);
        }
    }
}
