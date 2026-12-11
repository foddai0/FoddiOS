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
//! holding the program path (UTF-8), whose length is start argument 0.
//! Without a path, winrun runs the demo program `/boot/hello.exe`.

#![no_std]
#![no_main]

extern crate alloc;

mod api;
mod console;
mod layout;
mod loader;
mod memory;
mod process;

use alloc::string::String;
use alloc::vec::Vec;
use layout::*;
use libfoddi::fs::Mount;
use libfoddi::ipc::{self, Handle};
use libfoddi::println;

libfoddi::entry!(main);

const VFS: Handle = 0;
const PATH_MEMORY: Handle = 1;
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

/// The path as the program sees it: the disk is drive C:, the system
/// image drive Z:.
fn windows_path(mount: &str, file: &str) -> String {
    let drive = if mount == "disk" { "C:\\" } else { "Z:\\" };
    let mut s = String::from(drive);
    if mount != "disk" {
        s.push_str(mount);
        s.push('\\');
    }
    s.extend(file.chars().map(|c| if c == '/' { '\\' } else { c }));
    s
}

fn read_file(mount: &str, file: &str) -> Result<Vec<u8>, String> {
    let mut m = Mount::connect(VFS, mount, FS_BUFFER)
        .map_err(|e| alloc::format!("cannot reach /{mount} ({e})"))?;
    let info = m.open(file).map_err(|e| alloc::format!("cannot open the file ({e})"))?;
    if info.is_dir || info.size > MAX_FILE {
        return Err("not a program file".into());
    }
    let mut data = alloc::vec![0u8; info.size as usize];
    let mut done = 0usize;
    while done < data.len() {
        match m.read(&info, done as u64, &mut data[done..]) {
            Ok(0) => break,
            Ok(n) => done += n,
            Err(e) => return Err(alloc::format!("read error ({e})")),
        }
    }
    m.close(info);
    data.truncate(done);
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
    let data = match read_file(mount, file) {
        Ok(d) => d,
        Err(e) => {
            println!("winrun: {path}: {e}");
            return 2;
        }
    };
    process::init(name, &windows_path(mount, file));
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
    if let Err(e) = memory::map_fresh(STACK_TOP - loaded.stack_size, loaded.stack_size, 0, None)
        .and_then(|_| process::setup_environment(loaded.stack_size))
    {
        println!("winrun: {path}: out of memory ({e})");
        return 3;
    }
    println!("winrun: running {name}");
    run(loaded.entry)
}

/// Called when the program's entry point returns: its result is the exit
/// code, as with `ExitProcess`.
extern "win64" fn entry_returned(code: u32) -> ! {
    process::exit(code)
}

/// Switches to the program's stack and calls its entry point with the
/// Windows x64 calling convention (16-byte aligned stack before the call,
/// 32 bytes of shadow space).
fn run(entry: u64) -> ! {
    // SAFETY: the stack below STACK_TOP is mapped, the image is loaded and
    // GS points at the TEB. Neither function returns.
    unsafe {
        core::arch::asm!(
            "mov rsp, {stack}",
            "sub rsp, 32",
            "call {entry}",
            "mov ecx, eax",
            "call {done}",
            "ud2",
            stack = in(reg) STACK_TOP,
            entry = in(reg) entry,
            done = in(reg) entry_returned as *const () as u64,
            options(noreturn),
        )
    }
}
