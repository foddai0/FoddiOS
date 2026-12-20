//! Driver for NVIDIA GPUs of the Turing generation and later (ADR-0049),
//! written for FoddiOS from NVIDIA's published documentation and register
//! headers.
//!
//! Milestone G1. The driver identifies the card from its boot registers,
//! then serves Settings (`libfoddi::gpu`): the card needs NVIDIA's GSP
//! firmware, which FoddiOS does not ship. When the user asks, the driver
//! downloads the licence the firmware comes with (pinned to one
//! linux-firmware commit, checked by size and SHA-256) for Settings to
//! show; only after the user accepts that exact text does it download the
//! four firmware files for the chip into memory, refusing any file whose
//! size or SHA-256 differs from `foddi_nvgpu::firmware`. Nothing is
//! written to disk. The GSP boot that uses the files comes next; until
//! then the screen stays on the firmware framebuffer, which lives in
//! another BAR and keeps working.
//!
//! No emulator models these cards. Under the network boot test devmgr
//! starts the driver without a card: it then stands in for a GA104 and
//! downloads the stand-in files of `tools/nvgen/mktestfw.py` from the
//! test server, so the licence and download steps are checked by booting;
//! the chip decoding is tested on the host (`libc/nvgpu`).
//!
//! Capabilities: 0 = netd, 1 = its endpoint (RECV), 2 = the first 64 KiB
//! of BAR0 (device memory; absent under the test). Start arguments: 0 =
//! the size of that window, 1 = the PCI device id, 2 = the PCI address
//! (bus << 8 | device << 3 | function), 3 = 1 under the network boot test.
//!
//! Two threads: the main thread answers requests at once; a worker does
//! the downloads. They share only the atomics and buffers below.

#![no_std]
#![no_main]

use core::fmt::Write;
use core::ptr::read_volatile;
use core::sync::atomic::{AtomicI64, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use foddi_crypto::hash::{Hash, Sha256};
use foddi_nvgpu::firmware::{self, File, Manifest};
use foddi_nvgpu::{Chip, regs};
use foddi_tls::http::Streaming;
use foddi_tls::tls::{Buffers, Client, Config, Transport};
use foddi_tls::x509;
use libfoddi::gpu::{self, LICENCE_MAX, State, Status, digest_words};
use libfoddi::ipc::{self, Handle, Message, NO_CAP};
use libfoddi::net::{Ipv4, Net};
use libfoddi::println;
use libfoddi::syscall::{self, EAGAIN, EBUSY, EINVAL, EIO, ENODEV, ENOMEM, ETIMEDOUT};

libfoddi::entry!(main);

const NETD: Handle = 0;
const ENDPOINT: Handle = 1;
const REGS: Handle = 2;

const REGS_ADDR: u64 = 0x1000_0000;
const NET_BUF: u64 = 0x1100_0000;
/// Where a client's licence buffer is mapped while it is filled.
const CLIENT_BUF: u64 = 0x1200_0000;
const WORKER_STACK: u64 = 0x1300_0000;
const WORKER_STACK_SIZE: u64 = 256 * 1024;
/// The firmware files, one after another (each at a page boundary), in
/// memory objects of [`PIECE`] bytes mapped back to back from here.
const FIRMWARE: u64 = 0x4000_0000;
/// The largest memory object the kernel makes.
const PIECE: u64 = 16 << 20;

static TEST_MANIFEST: &str = include_str!("../../../../build/nvgpu-test/manifest");
static TEST_ROOT: &[u8] = include_bytes!("../../../../build/test-keys/root.der");

/// Reads the 32-bit register at byte offset `offset` of BAR0.
fn read(offset: u32) -> u32 {
    // SAFETY: REGS_ADDR maps the first window of BAR0 as uncached device
    // memory (mapped in main before any read), and every offset used here is
    // a register below the window's size, aligned to 4 bytes.
    unsafe { read_volatile((REGS_ADDR + offset as u64) as *const u32) }
}

/// Where the files come from.
#[derive(Clone, Copy)]
struct Server {
    host: &'static str,
    port: u16,
    /// The boot tests' DNS server; `None`: the network's.
    dns: Option<(Ipv4, u16)>,
    roots: &'static [u8],
}

const REAL_SERVER: Server =
    Server { host: firmware::HOST, port: 443, dns: None, roots: x509::ROOTS };
const TEST_SERVER: Server = Server {
    host: "foddios.test",
    port: 8450,
    dns: Some((Ipv4::new(10, 0, 2, 2), 5353)),
    roots: TEST_ROOT,
};

// Shared between the threads.

static STATE: AtomicU64 = AtomicU64::new(0);
static DONE: AtomicU64 = AtomicU64::new(0);
static TOTAL: AtomicU64 = AtomicU64::new(0);
static ERROR: AtomicI64 = AtomicI64::new(0);
static BOOT0: AtomicU32 = AtomicU32::new(0);
static BOOT42: AtomicU32 = AtomicU32::new(0);
/// The length of the verified licence text in LICENCE (0: none yet). The
/// worker writes the text, then this (Release); the main thread reads
/// this (Acquire), then the text. The worker never rewrites a verified
/// text: it only fetches the licence while this is 0.
static LICENCE_LEN: AtomicUsize = AtomicUsize::new(0);
static mut LICENCE: [u8; LICENCE_MAX] = [0; LICENCE_MAX];
/// What the main thread asked the worker for (ASK_* bits).
static ASK: AtomicU32 = AtomicU32::new(0);
const ASK_LICENCE: u32 = 1;
const ASK_FIRMWARE: u32 = 2;
/// The worker sleeps on this futex word; the main thread bumps it.
static WAKE: AtomicU32 = AtomicU32::new(0);
/// Set by main before the worker starts, read-only afterwards.
static mut SETUP: Option<(Manifest, Server)> = None;

fn set_state(s: State) {
    STATE.store(s.code(), Ordering::Release);
}

fn state() -> State {
    State::from_code(STATE.load(Ordering::Acquire))
}

fn status() -> Status {
    Status {
        state: state(),
        done: DONE.load(Ordering::Relaxed),
        total: TOTAL.load(Ordering::Relaxed),
        error: ERROR.load(Ordering::Relaxed),
        boot0: BOOT0.load(Ordering::Relaxed),
        boot42: BOOT42.load(Ordering::Relaxed),
    }
}

fn ask(what: u32) {
    ASK.fetch_or(what, Ordering::AcqRel);
    WAKE.fetch_add(1, Ordering::Release);
    syscall::futex_wake(WAKE.as_ptr(), 1);
}

fn setup() -> (Manifest, Server) {
    // SAFETY: written once in main before the worker thread starts and
    // never again; both threads only read it.
    unsafe { (*core::ptr::addr_of!(SETUP)).expect("nvgpu: setup") }
}

// The worker's network side (only the worker touches these).

static mut NET: Option<Net> = None;
static mut TLS: Buffers = Buffers::new();
static mut STREAM: Streaming = Streaming::new();
static mut CHUNK: [u8; 32 * 1024] = [0; 32 * 1024];

fn net() -> Result<&'static mut Net, i64> {
    // SAFETY: only the worker thread calls this, and each caller uses the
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

/// Waits up to a minute for an address from DHCP.
fn wait_for_network() -> Result<(), i64> {
    for _ in 0..120 {
        if net().and_then(|n| n.config()).is_ok_and(|c| c.is_some()) {
            return Ok(());
        }
        syscall::sleep_ms(500);
    }
    println!("nvgpu: no network");
    Err(ETIMEDOUT)
}

/// Downloads `file` and hands it to `sink` piece by piece (at most
/// `file.size` bytes in all). Ok only when the whole file arrived with the
/// expected size and SHA-256.
fn fetch(server: &Server, file: &File, mut sink: impl FnMut(u64, &[u8])) -> Result<(), i64> {
    let ip = net()?.resolve(server.host, server.dns)?;
    let socket = net()?.tcp_connect(ip, server.port)?;
    let cfg = Config {
        host: server.host,
        now: (syscall::time_now_ms() / 1000) as i64,
        random: syscall::random,
        roots: server.roots,
        alpn: Some(b"http/1.1"),
        pin: None,
    };
    // SAFETY: only the worker thread downloads, one file at a time.
    let (bufs, stream, chunk) = unsafe {
        (
            &mut *core::ptr::addr_of_mut!(TLS),
            &mut *core::ptr::addr_of_mut!(STREAM),
            &mut *core::ptr::addr_of_mut!(CHUNK),
        )
    };
    let mut tls = Client::connect(Tcp { socket }, bufs, &cfg).map_err(|e| {
        println!("nvgpu: cannot connect to {}: {e}", server.host);
        EIO
    })?;
    let mut path = Buf::default();
    write!(path, "{}{}/{}", firmware::RAW_PATH, firmware::SOURCE_COMMIT, file.path)
        .map_err(|_| EINVAL)?;
    *stream = Streaming::start(
        &mut tls,
        "GET",
        server.host,
        path.as_str(),
        &[("User-Agent", "FoddiOS-nvgpu")],
        &[],
    )
    .map_err(|e| {
        println!("nvgpu: request for {} failed: {e}", file.path);
        EIO
    })?;
    if stream.status != 200 {
        println!("nvgpu: {} answered HTTP {}", file.path, stream.status);
        tls.close();
        return Err(EIO);
    }
    let mut hash = Sha256::new();
    let mut got = 0u64;
    loop {
        let n = stream.read(&mut tls, chunk).map_err(|e| {
            println!("nvgpu: download of {} failed: {e}", file.path);
            EIO
        })?;
        if n == 0 {
            break;
        }
        if got + n as u64 > file.size {
            println!("nvgpu: {} refused: larger than {} bytes", file.path, file.size);
            tls.close();
            return Err(EIO);
        }
        hash.update(&chunk[..n]);
        sink(got, &chunk[..n]);
        got += n as u64;
    }
    tls.close();
    let mut digest = [0u8; 32];
    hash.finish(&mut digest);
    if got != file.size || digest != file.sha256 {
        println!(
            "nvgpu: {} refused: {got} bytes, checksum {}",
            file.path,
            if digest == file.sha256 { "ok" } else { "wrong" }
        );
        return Err(EIO);
    }
    Ok(())
}

/// A path or line of at most 256 bytes.
struct Buf {
    bytes: [u8; 256],
    len: usize,
}

impl Default for Buf {
    fn default() -> Buf {
        Buf { bytes: [0; 256], len: 0 }
    }
}

impl Buf {
    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }
}

impl Write for Buf {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let end = self.len + s.len();
        if end > self.bytes.len() {
            return Err(core::fmt::Error);
        }
        self.bytes[self.len..end].copy_from_slice(s.as_bytes());
        self.len = end;
        Ok(())
    }
}

fn fetch_licence(m: &Manifest, server: &Server) -> Result<usize, i64> {
    wait_for_network()?;
    if m.licence.size > LICENCE_MAX as u64 {
        return Err(EINVAL);
    }
    // SAFETY: LICENCE_LEN is 0, so the main thread does not read the
    // buffer; only this thread writes it.
    let text = unsafe { &mut *core::ptr::addr_of_mut!(LICENCE) };
    fetch(server, &m.licence, |at, data| {
        text[at as usize..at as usize + data.len()].copy_from_slice(data);
    })?;
    Ok(m.licence.size as usize)
}

/// Where each firmware file is in memory, once downloaded: offsets from
/// [`FIRMWARE`] (for the GSP boot).
struct Store {
    mapped: u64,
    offsets: [u64; 4],
}

impl Store {
    /// Maps memory until `bytes` fit.
    fn reserve(&mut self, bytes: u64) -> Result<(), i64> {
        while self.mapped < bytes {
            let mem = ipc::mem_create(PIECE)?;
            ipc::mem_map(mem, FIRMWARE + self.mapped)?;
            // The mapping keeps the memory.
            let _ = ipc::cap_close(mem);
            self.mapped += PIECE;
        }
        Ok(())
    }

    fn download(&mut self, m: &Manifest, server: &Server) -> Result<u64, i64> {
        let page = |n: u64| n.div_ceil(4096) * 4096;
        let total: u64 = m.files.iter().map(|f| f.size).sum();
        let room: u64 = m.files.iter().map(|f| page(f.size)).sum();
        TOTAL.store(total, Ordering::Relaxed);
        DONE.store(0, Ordering::Relaxed);
        self.reserve(room).map_err(|e| {
            println!("nvgpu: not enough memory for the firmware ({room} bytes)");
            if e == ENOMEM { e } else { ENOMEM }
        })?;
        wait_for_network()?;
        let mut at = 0u64;
        for (i, f) in m.files.iter().enumerate() {
            let before = DONE.load(Ordering::Relaxed);
            // SAFETY: [FIRMWARE, FIRMWARE + mapped) is mapped writable by
            // reserve and used only by this thread; the file fits in
            // page(f.size) bytes from `at`, inside `room`.
            let dest = unsafe {
                core::slice::from_raw_parts_mut((FIRMWARE + at) as *mut u8, f.size as usize)
            };
            let got = fetch(server, f, |off, data| {
                dest[off as usize..off as usize + data.len()].copy_from_slice(data);
                DONE.store(before + off + data.len() as u64, Ordering::Relaxed);
            });
            if let Err(e) = got {
                DONE.store(before, Ordering::Relaxed);
                return Err(e);
            }
            self.offsets[i] = at;
            println!("nvgpu: {} verified ({} bytes)", f.path, f.size);
            at += page(f.size);
        }
        Ok(total)
    }
}

/// The worker thread: downloads what the main thread asks for.
extern "C" fn worker(_arg: u64) -> ! {
    let (m, server) = setup();
    let mut store = Store { mapped: 0, offsets: [0; 4] };
    loop {
        let seen = WAKE.load(Ordering::Acquire);
        let asked = ASK.swap(0, Ordering::AcqRel);
        if asked & ASK_LICENCE != 0 && LICENCE_LEN.load(Ordering::Acquire) == 0 {
            match fetch_licence(&m, &server) {
                Ok(n) => {
                    LICENCE_LEN.store(n, Ordering::Release);
                    ERROR.store(0, Ordering::Relaxed);
                    println!(
                        "nvgpu: licence downloaded ({n} bytes, verified); waiting for the answer"
                    );
                    set_state(State::Licence);
                }
                Err(e) => {
                    println!("nvgpu: cannot download the licence: error {e}");
                    ERROR.store(e, Ordering::Relaxed);
                    set_state(State::Failed);
                }
            }
        }
        if asked & ASK_FIRMWARE != 0 {
            match store.download(&m, &server) {
                Ok(total) => {
                    ERROR.store(0, Ordering::Relaxed);
                    println!(
                        "nvgpu: firmware {} downloaded and verified ({total} bytes in {} files)",
                        firmware::VERSION,
                        m.files.len()
                    );
                    set_state(State::Ready);
                }
                Err(e) => {
                    println!("nvgpu: firmware download failed: error {e}");
                    ERROR.store(e, Ordering::Relaxed);
                    set_state(State::Failed);
                }
            }
        }
        syscall::futex_wait(WAKE.as_ptr(), seen, syscall::FOREVER);
    }
}

/// Answers one request; returns the reply label.
fn request(msg: &Message, reply: &mut Message) -> i64 {
    if msg.label == gpu::GPU_STATUS {
        return 0;
    }
    let (m, server) = setup();
    let s = state();
    let busy = matches!(s, State::FetchingLicence | State::Downloading);
    match msg.label {
        gpu::GPU_FETCH_LICENCE => {
            if s == State::Unsupported {
                return ENODEV;
            }
            if busy {
                return EBUSY;
            }
            if LICENCE_LEN.load(Ordering::Acquire) == 0 {
                println!("nvgpu: downloading the firmware licence from {}", server.host);
                set_state(State::FetchingLicence);
                ask(ASK_LICENCE);
            } else if !matches!(s, State::Ready) {
                set_state(State::Licence);
            }
            0
        }
        gpu::GPU_READ_LICENCE => {
            let len = LICENCE_LEN.load(Ordering::Acquire);
            if msg.cap == NO_CAP {
                return EINVAL;
            }
            let mem = msg.cap as Handle;
            let r = if len == 0 {
                EAGAIN
            } else {
                match ipc::mem_map(mem, CLIENT_BUF) {
                    Ok(size) if size >= len as u64 => {
                        // SAFETY: the client's object is mapped at
                        // CLIENT_BUF with at least `len` bytes; LICENCE
                        // holds a verified text of `len` bytes that is
                        // never written again (LICENCE_LEN is set).
                        unsafe {
                            let text = &*core::ptr::addr_of!(LICENCE);
                            core::ptr::copy_nonoverlapping(
                                text.as_ptr(),
                                CLIENT_BUF as *mut u8,
                                len,
                            );
                        }
                        let _ = ipc::mem_unmap(CLIENT_BUF);
                        reply.data[0] = len as u64;
                        0
                    }
                    Ok(_) => {
                        let _ = ipc::mem_unmap(CLIENT_BUF);
                        EINVAL
                    }
                    Err(e) => e,
                }
            };
            let _ = ipc::cap_close(mem);
            r
        }
        gpu::GPU_ACCEPT => {
            if busy {
                return EBUSY;
            }
            if s == State::Ready {
                return 0;
            }
            let shown = &msg.data[..4];
            if LICENCE_LEN.load(Ordering::Acquire) == 0 || shown != digest_words(&m.licence.sha256)
            {
                println!("nvgpu: acceptance refused: not the licence that was downloaded");
                return EINVAL;
            }
            let total: u64 = m.files.iter().map(|f| f.size).sum();
            println!(
                "nvgpu: licence accepted; downloading firmware {} ({total} bytes) from {}",
                firmware::VERSION,
                server.host
            );
            set_state(State::Downloading);
            ask(ASK_FIRMWARE);
            0
        }
        gpu::GPU_DECLINE => {
            if busy {
                return EBUSY;
            }
            if s != State::Ready {
                println!("nvgpu: licence declined; no firmware downloaded");
                set_state(State::Declined);
            }
            0
        }
        _ => EINVAL,
    }
}

/// Identifies the card. Returns the chip, or `None` (after logging why)
/// when the driver has nothing to do.
fn identify(size: u64, device: u64, address: u64) -> Option<Chip> {
    let (bus, dev, func) = (address >> 8 & 0xff, address >> 3 & 0x1f, address & 7);
    if size < 0x1000 {
        println!("nvgpu: register window too small");
        return None;
    }
    if let Err(e) = ipc::mem_map(REGS, REGS_ADDR) {
        println!("nvgpu: cannot map the registers: error {e}");
        return None;
    }
    let boot0 = read(regs::PMC_BOOT_0);
    let boot42 = read(regs::PMC_BOOT_42);
    let Some(chip) = Chip::decode(boot0, boot42) else {
        println!("nvgpu: {bus:02x}:{dev:02x}.{func} 10de:{device:04x} does not answer");
        return None;
    };
    BOOT0.store(boot0, Ordering::Relaxed);
    BOOT42.store(boot42, Ordering::Relaxed);
    let (major, minor) = chip.revision;
    println!(
        "nvgpu: {bus:02x}:{dev:02x}.{func} 10de:{device:04x}: {} ({}), revision {:X}{:X}",
        chip.name().unwrap_or("unknown chip"),
        chip.family.name(),
        major,
        minor
    );
    if !chip.family.has_gsp() {
        println!("nvgpu: cards before Turing are not supported; the screen stays as it is");
        return None;
    }
    Some(chip)
}

fn main() -> i32 {
    let [size, device, address, test] = libfoddi::start_args();
    // Release images (ADR-0050) never use the test server and root.
    let test = test == 1 && option_env!("FODDIOS_RELEASE").is_none();
    let chip = if test {
        // A GA104's PMC_BOOT_42: architecture 0x17, implementation 4.
        let boot42 = 0x17 << 24 | 4 << 20;
        BOOT42.store(boot42, Ordering::Relaxed);
        println!(
            "nvgpu: boot test: no card, standing in for a GA104 with the test firmware server"
        );
        Chip::decode(0, boot42)
    } else {
        identify(size, device, address)
    };
    let Some(chip) = chip else { return 0 };
    let manifest = if test { Manifest::parse(TEST_MANIFEST) } else { Manifest::for_chip(&chip) };
    match manifest {
        Some(m) => {
            let server = if test { TEST_SERVER } else { REAL_SERVER };
            // SAFETY: the worker thread does not exist yet; nothing else
            // reads SETUP before this write.
            unsafe { *core::ptr::addr_of_mut!(SETUP) = Some((m, server)) };
            // Settings tells the user how much accepting downloads.
            TOTAL.store(m.files.iter().map(|f| f.size).sum(), Ordering::Relaxed);
            set_state(State::NeedsLicence);
            let started = ipc::mem_create(WORKER_STACK_SIZE)
                .and_then(|mem| ipc::mem_map(mem, WORKER_STACK).map(|_| mem))
                .map(|mem| {
                    let _ = ipc::cap_close(mem);
                    // As after a call: the stack pointer is 8 below a
                    // multiple of 16.
                    let top = WORKER_STACK + WORKER_STACK_SIZE - 8;
                    syscall::thread_create(worker as *const () as u64, top, 0) > 0
                });
            if started != Ok(true) {
                println!("nvgpu: no worker thread");
                return 1;
            }
            println!(
                "nvgpu: needs NVIDIA's GSP firmware {}; Settings asks before anything is downloaded",
                firmware::VERSION
            );
        }
        None => {
            println!("nvgpu: no firmware set for this chip yet; the screen stays as it is");
            set_state(State::Unsupported);
        }
    }
    let mut msg = Message::new(0);
    loop {
        let Ok(token) = ipc::recv(ENDPOINT, &mut msg) else { return 1 };
        let mut reply = Message::new(0);
        let label = if state() == State::Unsupported && msg.label != gpu::GPU_STATUS {
            if msg.cap != NO_CAP {
                let _ = ipc::cap_close(msg.cap as Handle);
            }
            ENODEV
        } else {
            request(&msg, &mut reply)
        };
        let data0 = reply.data[0];
        status().encode(&mut reply);
        if msg.label == gpu::GPU_READ_LICENCE {
            reply.data[0] = data0;
        }
        reply.label = label as u64;
        let _ = ipc::reply(token, &reply);
    }
}
