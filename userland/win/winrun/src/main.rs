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
//! holding the program path (UTF-8), whose length is start argument 0;
//! 2 (optional) = a display server endpoint: console programs then get a
//! console window (the shell starts programs this way). Start argument 1
//! is the interface language, argument 2 is 1 when capability 2 is given. Without a path, winrun runs the demo
//! program `/boot/hello.exe`.

#![no_std]
#![no_main]

extern crate alloc;

mod api;
mod console;
mod files;
mod layout;
mod loader;
mod memory;
mod process;
mod sync;
mod threads;
mod window;

use alloc::string::String;
use alloc::vec::Vec;
use layout::*;
use libfoddi::ipc::{self, Handle};
use libfoddi::println;

libfoddi::entry!(main);

pub const VFS: Handle = 0;
const PATH_MEMORY: Handle = 1;
const DISPLAY: Handle = 2;
/// Where the path object is mapped.
const PATH_BUFFER: u64 = 0x7e10_0000_0000;
const DEFAULT_PATH: &str = "/boot/hello.exe";
const MAX_FILE: u64 = 256 << 20;

/// The program path from the start arguments, or the demo program.
fn program_path() -> String {
    let len = libfoddi::start_args()[0];
    if len == 0 || len > 4096 || ipc::mem_map(PATH_MEMORY, PATH_BUFFER).is_err() {
        return DEFAULT_PATH.into();
    }
    // SAFETY: the object is mapped there and at least one page long.
    let bytes = unsafe { core::slice::from_raw_parts(PATH_BUFFER as *const u8, len as usize) };
    String::from_utf8_lossy(bytes).into_owned()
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
    let path = program_path();
    let Some((mount, file)) = split_path(&path) else {
        println!("winrun: bad path {path}");
        return 2;
    };
    let name = file.rsplit('/').next().unwrap_or(file);
    println!("winrun: starting {path}");
    let win_path = files::windows_path(mount, file);
    let cwd = win_path.rsplit_once('\\').map_or("C:\\", |(d, _)| d);
    let cwd = if cwd.len() == 2 { alloc::format!("{cwd}\\") } else { cwd.into() };
    process::init(name, &win_path, &cwd);
    if let Err(e) = process::early_environment() {
        println!("winrun: {path}: out of memory ({e})");
        return 3;
    }
    api::msvcrt::init();
    let data = match read_file(&win_path) {
        Ok(d) => d,
        Err(e) => {
            println!("winrun: {path}: {e}");
            return 2;
        }
    };
    let loaded = match loader::load(&data) {
        Ok(l) => l,
        Err(e) => {
            println!("winrun: {path}: {e}");
            return 3;
        }
    };
    drop(data);
    if loaded.gui {
        println!("winrun: {name} is a graphical program; windows are not supported yet");
    }
    if let Err(e) = memory::map_fresh(STACK_TOP - loaded.stack_size, loaded.stack_size, 0, None) {
        println!("winrun: {path}: out of memory ({e})");
        return 3;
    }
    process::setup_environment(loaded.stack_size);
    let args = libfoddi::start_args();
    if !loaded.gui && args[2] == 1 {
        let lang = foddi_locale::Lang::from_index(args[1] & 0xff);
        if let Err(e) = window::open(DISPLAY, lang, name) {
            println!("winrun: no console window: error {e}");
        }
    }
    api::seh::catch_cpu_exceptions();
    let p = process::get();
    p.entry = loaded.entry;
    p.tls_callbacks = loaded.tls_callbacks;
    println!("winrun: running {name}");
    run()
}

/// Runs on the program's stack: the TLS callbacks (DLL_PROCESS_ATTACH),
/// then the entry point, whose result is the exit code, as with
/// `ExitProcess`. The program's code runs without the winrun lock (see
/// `threads`); there is only this thread until the program starts more.
extern "win64" fn start() -> ! {
    let p = process::get();
    let (base, callbacks, entry) = (p.image_base, p.tls_callbacks.clone(), p.entry);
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
