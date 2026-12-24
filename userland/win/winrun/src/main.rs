//! winrun: the FoddiOS Windows subsystem.
//!
//! Runs an unmodified Windows x86-64 program (.exe) natively, without CPU
//! emulation: it loads the PE image into this process, points its imports
//! at FoddiOS's own implementations of the Windows DLLs (`api/`), sets up
//! the thread and process environment blocks, and jumps to the entry point.
//! Everything here is written from Microsoft's public documentation of the
//! PE format and the Win32 API; see ADR-0013.
//!
//! Capabilities: 0 = the vfs endpoint; 1 (optional) = a memory object
//! holding the launch block (the program path, UTF-8, and optionally its
//! command line and current directory; see `launch_block`), whose length
//! is start argument 0;
//! 2 (optional) = a display server endpoint: console programs then get a
//! console window (the shell starts programs this way). Start argument 1
//! is the interface language, argument 2 is 1 when capability 2 is given,
//! argument 3 tells which standard handles are pipes passed on as the next
//! capabilities (see `api::procapi::adopt_std_handles`). Without a path, winrun runs the demo
//! program `/boot/hello.exe`.

#![no_std]
#![no_main]

extern crate alloc;

mod aio;
mod api;
mod cc32;
mod clipboard;
mod comctl;
mod console;
mod control;
mod controls;
mod cxx32;
mod env;
mod files;
mod gdi;
mod gui32;
mod icons;
mod input;
mod jobs;
mod layout;
mod lists;
mod loader;
mod mapping;
mod memory;
mod menus;
mod missing;
mod modules;
mod named;
mod npipe;
mod pipe;
mod process;
mod raster;
mod registry;
mod resources;
mod screen;
mod scroll;
mod security;
mod seh32;
mod sync;
mod text;
mod threads;
mod user;
mod win32;
mod window;
mod winpos;

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use layout::*;
use libfoddi::ipc::{self, Handle};
use libfoddi::println;

libfoddi::entry!(main);

pub const VFS: Handle = 0;
const PATH_MEMORY: Handle = 1;
pub const DISPLAY: Handle = 2;
/// The shell (`libfoddi::shell`, apps' badge), right after the display
/// when bit 63 of start argument 3 is set: ShellExecute opens documents
/// and folders through it.
pub const SHELL: Handle = 3;
pub const SHELL_FLAG: u64 = 1 << 63;
/// netd (a badge of its own), right after the shell (or the display) when
/// bit 62 of start argument 3 is set: Windows Sockets use it.
pub const NET_FLAG: u64 = 1 << 62;

/// audiod (a badge of its own), right after netd (or what comes before
/// it) when bit 61 of start argument 3 is set: winmm and WASAPI use it.
pub const AUDIO_FLAG: u64 = 1 << 61;

/// The netd capability, when the parent gave one.
pub fn net_cap() -> Option<Handle> {
    let start = libfoddi::start_args();
    (start[3] & NET_FLAG != 0)
        .then(|| DISPLAY + (start[2] == 1) as Handle + (start[3] & SHELL_FLAG != 0) as Handle)
}

/// The audiod capability, when the parent gave one.
pub fn audio_cap() -> Option<Handle> {
    let start = libfoddi::start_args();
    (start[3] & AUDIO_FLAG != 0).then(|| {
        DISPLAY
            + (start[2] == 1) as Handle
            + (start[3] & SHELL_FLAG != 0) as Handle
            + (start[3] & NET_FLAG != 0) as Handle
    })
}
/// Where the path object is mapped.
const PATH_BUFFER: u64 = 0x7e10_0000_0000;
const DEFAULT_PATH: &str = "/boot/hello.exe";
const MAX_FILE: u64 = 256 << 20;
/// The largest launch block: a path, a 32767-character command line
/// (UTF-8) and a directory.
const MAX_LAUNCH: u64 = 128 << 10;

/// What to run, from the launch block: a memory object (capability 1)
/// whose length is start argument 0. It holds the program's FoddiOS path,
/// optionally followed by a NUL, the command line, another NUL and the
/// current directory (`CreateProcess` passes all three), then more
/// NUL-separated parts, each starting with a tag:
///
/// - `env` starts the environment; each `env=NAME=value` part adds a
///   variable (without `env`, the program gets the default variables);
/// - `flags=N`, `show=N`, `title=T`, `desktop=D`: `STARTUPINFO` fields;
/// - `token=T`: the token the program runs with (ADR-0131);
/// - `stdfile=I|R|W|POS|PATH`: standard handle I (0 input, 1 output,
///   2 error) is the file at PATH, opened for reading (R = 1) and/or
///   writing (W = 1) at position POS.
///
/// Without a launch block, winrun runs the demo program.
struct Launch {
    path: String,
    command_line: Option<String>,
    cwd: Option<String>,
    env: Option<Vec<(String, String)>>,
    startup: process::Startup,
    std_files: Vec<(usize, bool, bool, u64, String)>,
}

fn launch_block() -> Launch {
    let len = libfoddi::start_args()[0];
    let none = Launch {
        path: DEFAULT_PATH.into(),
        command_line: None,
        cwd: None,
        env: None,
        startup: process::Startup::default(),
        std_files: Vec::new(),
    };
    if len == 0 || len > MAX_LAUNCH || ipc::mem_map(PATH_MEMORY, PATH_BUFFER).is_err() {
        return none;
    }
    // SAFETY: the object is mapped there and at least `len` bytes long
    // (whoever sent it rounded it up to whole pages).
    let bytes = unsafe { core::slice::from_raw_parts(PATH_BUFFER as *const u8, len as usize) };
    let mut parts = bytes.split(|&b| b == 0).map(|p| String::from_utf8_lossy(p).into_owned());
    let path = parts.next().unwrap_or_default();
    let command_line = parts.next();
    let cwd = parts.next().filter(|c| !c.is_empty());
    let mut launch = Launch { path, command_line, cwd, ..none };
    let mut vars = Vec::new();
    for part in parts {
        if part == "env" {
            launch.env = Some(Vec::new());
        } else if let Some(v) = part.strip_prefix("env=") {
            vars.push(v.to_string());
        } else if let Some(n) = part.strip_prefix("flags=") {
            launch.startup.flags = n.parse().unwrap_or(0);
        } else if let Some(n) = part.strip_prefix("show=") {
            launch.startup.show = n.parse().unwrap_or(0);
        } else if let Some(t) = part.strip_prefix("title=") {
            launch.startup.title = Some(t.into());
        } else if let Some(d) = part.strip_prefix("desktop=") {
            launch.startup.desktop = Some(d.into());
        } else if let Some(t) = part.strip_prefix("token=") {
            launch.startup.token = Some(t.into());
        } else if let Some(f) = part.strip_prefix("stdfile=") {
            let mut it = f.splitn(5, '|');
            let mut num = || it.next().and_then(|x| x.parse::<u64>().ok());
            if let (Some(i @ 0..=2), Some(r), Some(w), Some(pos)) = (num(), num(), num(), num())
                && let Some(path) = it.next()
            {
                launch.std_files.push((i as usize, r == 1, w == 1, pos, path.into()));
            }
        }
    }
    if launch.env.is_some() {
        launch.env = Some(env::parse(vars.iter().map(|v| v.as_str())));
    }
    launch
}

/// Splits "/disk/Programs/x.exe" into the mount ("disk") and the path in
/// it ("Programs/x.exe").
fn split_path(path: &str) -> Option<(&str, &str)> {
    let rest = path.strip_prefix('/')?;
    let (mount, file) = rest.split_once('/')?;
    Some((mount, file))
}

/// Reads the whole program file through its mount.
fn read_file(path: &str) -> Result<Vec<u8>, String> {
    let r = files::resolve(path).map_err(|e| alloc::format!("cannot find the file (error {e})"))?;
    let (handle, _) = files::open(path, true, false, files::OPEN_EXISTING)
        .map_err(|e| alloc::format!("cannot open the file (error {e})"))?;
    let _ = r;
    let f = files::file(handle).unwrap();
    if f.info.size > MAX_FILE {
        return Err("file too large".into());
    }
    let mut data = alloc::vec![0u8; f.info.size as usize];
    let n = f.read(&mut data).map_err(|e| alloc::format!("read error {e}"))?;
    data.truncate(n);
    files::close(handle);
    Ok(data)
}

fn main() -> i32 {
    // Start-up time (ADR-0087): from here to the program's entry point.
    let t0 = libfoddi::syscall::uptime_ms();
    process::STARTED_MS.store(t0, core::sync::atomic::Ordering::Relaxed);
    let launch = launch_block();
    let path = launch.path;
    let Some((mount, file)) = split_path(&path) else {
        println!("winrun: bad path {path}");
        return 2;
    };
    let name = file.rsplit('/').next().unwrap_or(file);
    // A Chromium-style child says what it is (`--type=renderer`).
    let role = launch
        .command_line
        .as_deref()
        .and_then(|c| c.split_whitespace().find_map(|a| a.strip_prefix("--type=")))
        .map(|t| alloc::format!(" ({t})"))
        .unwrap_or_default();
    println!("winrun: starting {path}{role} as process {}", libfoddi::syscall::getpid());
    let win_path = files::windows_path(mount, file);
    let cwd = win_path.rsplit_once('\\').map_or("C:\\", |(d, _)| d);
    let cwd = if cwd.len() == 2 { alloc::format!("{cwd}\\") } else { cwd.into() };
    let cwd = launch.cwd.unwrap_or(cwd);
    process::init(name, &win_path, &cwd, launch.command_line.as_deref());
    // Standard handles passed on by the parent follow the launch block and
    // the display capability.
    let start = libfoddi::start_args();
    let shell = (start[3] & SHELL_FLAG != 0) as Handle;
    let net = (start[3] & NET_FLAG != 0) as Handle;
    let audio = (start[3] & AUDIO_FLAG != 0) as Handle;
    let control = (start[3] & control::CONTROL_FLAG != 0) as Handle;
    if let Err(e) = process::early_environment() {
        println!("winrun: {path}: out of memory ({e})");
        return 3;
    }
    // The parent's set-up (handles it passes on, views it maps), before
    // this process opens handles of its own (its standard pipes too), so
    // inherited handles keep their values (ADR-0129).
    control::gate();
    // Standard handles the parent passed as pipes take free values after
    // the inherited ones are in place.
    api::procapi::adopt_std_handles(
        start[3] & !(SHELL_FLAG | NET_FLAG | AUDIO_FLAG | control::CONTROL_FLAG),
        DISPLAY + (start[2] == 1) as Handle + shell + net + audio + control,
    );
    api::msvcrt::init();
    // The rest of the launch block needs the TEB (last errors) and files.
    // The token and desktop the parent gave (ADR-0131).
    if let Some(t) = &launch.startup.token {
        match security::Token::decode(t) {
            Some(token) => security::start_with(token),
            None => println!("winrun: {name}: the token from the parent could not be read"),
        }
    }
    if let Some(d) = &launch.startup.desktop {
        api::winsta::start_on(d);
    }
    process::get().startup = launch.startup;
    env::init(launch.env);
    for (i, read, write, pos, file) in launch.std_files {
        match files::open(&file, read, write, files::OPEN_EXISTING) {
            Ok((h, _)) => {
                if let Some(f) = files::file(h) {
                    f.pos = pos;
                }
                process::get().std[i] = Some(h);
            }
            Err(e) => {
                println!("winrun: {name}: cannot open its standard handle {file} (error {e})")
            }
        }
    }
    let t_setup = libfoddi::syscall::uptime_ms();
    let data = match read_file(&win_path) {
        Ok(d) => d,
        Err(e) => {
            println!("winrun: {path}: {e}");
            return 2;
        }
    };
    let t_read = libfoddi::syscall::uptime_ms();
    let loaded = match loader::load(&data) {
        Ok(l) => l,
        Err(e) => {
            println!("winrun: {path}: {e}");
            return 3;
        }
    };
    drop(data);
    let t_loaded = libfoddi::syscall::uptime_ms();
    // A 32-bit program's stack must be below 4 GiB.
    let top = if loaded.pe32 { win32::STACK_TOP } else { STACK_TOP };
    if let Err(e) = memory::map_fresh(top - loaded.stack_size, loaded.stack_size, 0, None) {
        println!("winrun: {path}: out of memory ({e})");
        return 3;
    }
    process::setup_environment(loaded.stack_size);
    let args = libfoddi::start_args();
    if !loaded.gui && args[2] == 1 {
        let lang = foddi_locale::Lang::from_index(args[1] & 0xff);
        if let Err(e) = window::open(DISPLAY, lang, name, &mut process::get().console.screen) {
            println!("winrun: no console window: error {e}");
        }
    }
    api::seh::catch_cpu_exceptions();
    let p = process::get();
    p.entry = loaded.entry;
    p.tls_callbacks = loaded.tls_callbacks;
    let t_end = libfoddi::syscall::uptime_ms();
    println!(
        "winrun: {name} started in {} ms (set-up {} ms, reading {} ms, loading {} ms, the rest {} ms)",
        t_end - t0,
        t_setup - t0,
        t_read - t_setup,
        t_loaded - t_read,
        t_end - t_loaded
    );
    println!("winrun: running {name}");
    if loaded.pe32 {
        win32::run(p.entry, loaded.stack_size)
    }
    run()
}

/// Runs on the program's stack: the DLLs' `DllMain`, the program's TLS
/// callbacks (DLL_PROCESS_ATTACH),
/// then the entry point, whose result is the exit code, as with
/// `ExitProcess`. The program's code runs without the winrun lock (see
/// `threads`); there is only this thread until the program starts more.
extern "win64" fn start() -> ! {
    let p = process::get();
    let (base, callbacks, entry) = (p.image_base, p.tls_callbacks.clone(), p.entry);
    // The parent may still set this process up while it runs.
    control::keep_serving();
    // The DLLs it imports first (`DllMain`), as the Windows loader does.
    if !modules::attach_new() {
        process::exit(0xc000_0142) // STATUS_DLL_INIT_FAILED
    }
    for f in callbacks {
        // SAFETY: a callback of the program, called as Windows does.
        let f: extern "win64" fn(u64, u32, u64) = unsafe { core::mem::transmute(f) };
        f(base, 1, 0);
    }
    // SAFETY: the program's entry point takes no arguments we rely on.
    let entry: extern "win64" fn() -> u32 = unsafe { core::mem::transmute(entry) };
    process::exit(entry())
}

/// Switches to the program's stack and calls `start` with the
/// Windows x64 calling convention (16-byte aligned stack before the call,
/// 32 bytes of shadow space).
fn run() -> ! {
    // SAFETY: the stack below STACK_TOP is mapped, the image is loaded and
    // GS points at the TEB. `start` does not return.
    unsafe {
        core::arch::asm!(
            "mov rsp, {stack}",
            "sub rsp, 32",
            "call {start}",
            "ud2",
            stack = in(reg) STACK_TOP,
            start = in(reg) start as *const () as u64,
            options(noreturn),
        )
    }
}
