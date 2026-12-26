//! The state of the running Windows program: its image, environment
//! blocks, console and the objects behind its handles.

use crate::console::Console;
use crate::layout::*;
use crate::memory::{ImagePages, Virtual, map_fresh};
use crate::threads::current_teb;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use libfoddi::{println, syscall};

/// Offsets in the thread environment block (x64 layout, as documented for
/// `NT_TIB` and `TEB`).
pub mod teb {
    pub const STACK_BASE: u64 = 0x08;
    pub const STACK_LIMIT: u64 = 0x10;
    pub const SELF: u64 = 0x30;
    pub const PROCESS_ID: u64 = 0x40;
    pub const THREAD_ID: u64 = 0x48;
    pub const TLS_POINTER: u64 = 0x58;
    pub const PEB: u64 = 0x60;
    pub const LAST_ERROR: u64 = 0x68;
    pub const TLS_SLOTS: u64 = 0x1480;
    pub const TLS_SLOT_COUNT: usize = 64;
    /// Not part of the Windows layout: the address of winrun's record for
    /// the thread (`threads::Thread`), in the unused end of the TEB pages.
    pub const WINRUN: u64 = 0x1f00;
    /// Not part of the Windows layout either: the thread's 32-bit TEB, in
    /// a 32-bit program (`win32`).
    pub const WINRUN32: u64 = 0x1f08;
}

/// Offsets in the process environment block.
pub mod peb {
    pub const IMAGE_BASE: u64 = 0x10;
    pub const PROCESS_PARAMETERS: u64 = 0x20;
    pub const PROCESS_HEAP: u64 = 0x30;
    /// Where the process parameters themselves are, in the PEB's page
    /// (after the PEB's 0x7c8 bytes).
    pub const PARAMETERS_AT: u64 = 0x800;
    /// `LoaderLock`: a pointer to the loader's critical section.
    pub const LOADER_LOCK: u64 = 0x110;
    /// Where that critical section is, in the PEB's page (after the
    /// parameters' 0x440 bytes).
    pub const LOADER_LOCK_AT: u64 = 0xf00;
}

/// Handle of the one process heap (`GetProcessHeap`).
pub const PROCESS_HEAP: u64 = 0x0000_0000_4845_4150;
/// Handles of the standard devices.
pub const STDIN: u64 = 0x10;
pub const STDOUT: u64 = 0x14;
pub const STDERR: u64 = 0x18;
/// `GetCurrentProcess` and `GetCurrentThread` pseudo handles.
pub const CURRENT_PROCESS: u64 = u64::MAX;
pub const CURRENT_THREAD: u64 = u64::MAX - 1;

/// What the parent asked of the program's window (`STARTUPINFO`).
#[derive(Default, Clone)]
pub struct Startup {
    pub flags: u32,
    pub show: u16,
    pub title: Option<String>,
    /// `lpDesktop`: "station\desktop" or "desktop" (ADR-0131).
    pub desktop: Option<String>,
    /// The token the parent started the program with, encoded
    /// (`security::Token::encode`).
    pub token: Option<String>,
}

/// When winrun started, in milliseconds since boot (the process's
/// creation time for `NtQueryInformationProcess` and friends).
pub static STARTED_MS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

pub struct Process {
    /// File name of the program ("hello.exe").
    pub name: String,
    /// Its path as Windows programs see it.
    pub path: String,
    pub image_base: u64,
    pub image_size: u64,
    /// The image's exception table (`.pdata`): offset and size.
    pub exception_table: (u32, u32),
    pub console: Console,
    pub virt: Virtual,
    pub image_pages: ImagePages,
    pub tls_used: [bool; teb::TLS_SLOT_COUNT],
    /// Command line, NUL-terminated, in ANSI (UTF-8) and UTF-16.
    pub command_line: Vec<u8>,
    pub command_line_w: Vec<u16>,
    /// Imports FoddiOS does not provide: (DLL, function), by stub index.
    pub missing: Vec<(String, String)>,
    /// The initial contents of each module's static TLS block, by TLS
    /// index (the program's and its DLLs'; see `threads::add_tls_module`).
    pub tls_templates: Vec<Vec<u8>>,
    /// Default stack size of a thread (the image's stack reserve).
    pub stack_size: u64,
    /// TLS callbacks, called before the entry point.
    pub tls_callbacks: Vec<u64>,
    pub entry: u64,
    /// Current directory (Windows form, "C:\\" style).
    pub cwd: String,
    /// Filesystem connections by mount name.
    pub mounts: Vec<(String, libfoddi::fs::Mount)>,
    /// Objects behind file and search handles.
    pub handles: Vec<Option<crate::files::Object>>,
    /// The handles a child process inherits (`bInheritHandle`,
    /// `SetHandleInformation`), ADR-0129.
    pub inheritable: Vec<u64>,
    /// Access masks of handles duplicated with an explicit access
    /// (`DuplicateHandle`), for `NtQueryObject`: (handle, mask).
    pub access: Vec<(u64, u32)>,
    /// DLL files loaded (`modules`), and those whose `DllMain` still has to
    /// be called, dependencies first.
    pub dlls: Vec<crate::modules::Module>,
    pub dll_order: Vec<usize>,
    /// Standard input, output and error when they are not the console:
    /// a file or pipe handle (`SetStdHandle`, or passed on by the parent).
    pub std: [Option<u64>; 3],
    /// Pipe handles that carry the parent's console (output and error),
    /// so that console functions such as `WriteConsoleW` accept them.
    pub console_out: Option<u64>,
    pub console_err: Option<u64>,
    pub startup: Startup,
}

struct Global(UnsafeCell<Option<Process>>);

// SAFETY: only touched while holding the winrun lock (`threads`), or
// before the program has a second thread.
unsafe impl Sync for Global {}

static PROCESS: Global = Global(UnsafeCell::new(None));

/// The running program's state.
pub fn get() -> &'static mut Process {
    // SAFETY: set once by `init` before any Win32 call. Callers hold the
    // winrun lock; API functions take the reference only for the duration
    // of a call and never keep it across a callback into the program.
    unsafe { (*PROCESS.0.get()).as_mut().expect("process not set up") }
}

/// `command_line` is the one `CreateProcess` passed; without it, the
/// program's name.
pub fn init(name: &str, path: &str, cwd: &str, command_line: Option<&str>) {
    let mut console = Console::new(name);
    console.set_prefix(name);
    let line = command_line.unwrap_or(name);
    let mut command_line: Vec<u8> = Vec::new();
    command_line.extend_from_slice(line.as_bytes());
    let command_line_w: Vec<u16> = line.encode_utf16().chain(Some(0)).collect();
    command_line.push(0);
    let p = Process {
        name: name.into(),
        path: path.into(),
        image_base: 0,
        image_size: 0,
        exception_table: (0, 0),
        console,
        virt: Virtual::new(),
        image_pages: ImagePages::new(),
        tls_used: [false; teb::TLS_SLOT_COUNT],
        command_line,
        command_line_w,
        missing: Vec::new(),
        tls_templates: Vec::new(),
        stack_size: 1 << 20,
        tls_callbacks: Vec::new(),
        entry: 0,
        cwd: String::from(cwd),
        mounts: Vec::new(),
        handles: Vec::new(),
        inheritable: Vec::new(),
        access: Vec::new(),
        std: [None; 3],
        console_out: None,
        console_err: None,
        startup: Startup::default(),
        dlls: Vec::new(),
        dll_order: Vec::new(),
    };
    // SAFETY: called once, before anything reads it.
    unsafe { *PROCESS.0.get() = Some(p) };
}

fn write64(addr: u64, value: u64) {
    // SAFETY: only used on the mapped TEB and PEB pages.
    unsafe { (addr as *mut u64).write(value) };
}

fn read64(addr: u64) -> u64 {
    // SAFETY: only used on the mapped TEB and PEB pages.
    unsafe { (addr as *const u64).read() }
}

/// Maps the first thread's TEB and the PEB and points GS at the TEB.
/// Done first: everything else may set the thread's last error.
pub fn early_environment() -> Result<(), i64> {
    map_fresh(TEB, TEB_SIZE, 0, None)?;
    map_fresh(PEB, PAGE, 0, None)?;
    write64(PEB + peb::PROCESS_HEAP, PROCESS_HEAP);
    // RTL_USER_PROCESS_PARAMETERS: only its sizes and flags (normalized,
    // so its pointers would be addresses), which C runtimes read. The
    // strings stay empty: programs get them from GetCommandLine and
    // friends.
    let params = PEB + peb::PARAMETERS_AT;
    // SAFETY: the PEB page was just mapped; the parameters fit in it.
    unsafe {
        (params as *mut u32).write(0x440);
        ((params + 4) as *mut u32).write(0x440);
        ((params + 8) as *mut u32).write(1);
    }
    write64(PEB + peb::PROCESS_PARAMETERS, params);
    // The loader lock, as an RTL_CRITICAL_SECTION nobody owns (LockCount
    // -1 at offset 8, OwningThread 0 at 0x10): programs (Crashpad) read
    // its owner to know whether they run inside DllMain. winrun's loader
    // has a lock of its own.
    let lock = PEB + peb::LOADER_LOCK_AT;
    // SAFETY: the PEB page was just mapped; the 40 bytes fit in it.
    unsafe { ((lock + 8) as *mut i32).write(-1) };
    write64(PEB + peb::LOADER_LOCK, lock);
    crate::api::map_module_headers()?;
    crate::threads::init_main()
}

/// Completes the TEB and PEB once the program is loaded.
pub fn setup_environment(stack_size: u64) {
    get().stack_size = stack_size;
    write64(PEB + peb::IMAGE_BASE, get().image_base);
    crate::threads::finish_main(stack_size);
}

pub fn set_last_error(code: u32) {
    // SAFETY: the running thread's TEB.
    unsafe { ((current_teb() + teb::LAST_ERROR) as *mut u32).write(code) };
}

pub fn last_error() -> u32 {
    // SAFETY: as above.
    unsafe { ((current_teb() + teb::LAST_ERROR) as *const u32).read() }
}

pub fn tls_get(slot: usize) -> u64 {
    read64(current_teb() + teb::TLS_SLOTS + slot as u64 * 8)
}

pub fn tls_set(slot: usize, value: u64) {
    write64(current_teb() + teb::TLS_SLOTS + slot as u64 * 8, value);
}

/// Ends the program: flushes its output and reports the exit code. Any
/// other thread stops at its next call into winrun, and for good when the
/// process exits.
pub fn exit(code: u32) -> ! {
    crate::threads::ensure_locked();
    crate::api::procapi::drain_console(None);
    let p = get();
    p.console.finish();
    // Pipe ends close, so the processes at their other ends see it.
    for h in p.handles.iter_mut() {
        if matches!(h, Some(crate::files::Object::Pipe(_))) {
            *h = None;
        }
    }
    println!("winrun: {} exited with code {}", p.name, code);
    crate::files::detach_all();
    if let Some(w) = crate::window::get() {
        w.ended(&mut p.console.screen, code);
    }
    syscall::exit(code as i32)
}

/// Writes to standard output (1) or error (2): the console, or the file or
/// pipe they were redirected to. False when that fails.
pub fn std_write(which: usize, bytes: &[u8]) -> bool {
    use crate::files::Object;
    let p = get();
    let Some(h) = p.std[which] else {
        p.console.write(bytes);
        return true;
    };
    match crate::files::get(h) {
        Some(Object::Pipe(e)) => e.write(bytes).is_ok(),
        Some(Object::File(f)) => f.write(bytes).is_ok(),
        _ => false,
    }
}

/// Reads standard input: the console, or the file or pipe it was
/// redirected to. 0 at the end of the input.
pub fn std_read(out: &mut [u8]) -> usize {
    use crate::files::Object;
    let p = get();
    let Some(h) = p.std[0] else { return p.console.read(out) };
    match crate::files::get(h) {
        Some(Object::Pipe(e)) => e.read(out).unwrap_or(0),
        Some(Object::File(f)) => f.read(out).unwrap_or(0),
        _ => 0,
    }
}
