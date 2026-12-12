//! DLL files: loading them from disk, finding their exports, and telling
//! them about the process and its threads (`DllMain`).
//!
//! A DLL that FoddiOS provides itself (kernel32, msvcrt, ...; see `api`)
//! always wins. Any other DLL a program imports or loads with
//! `LoadLibrary` is looked for as a file: in the program's directory, then
//! in the current directory. It is mapped like the program (`loader`), its
//! own imports are resolved the same way, and it stays loaded until the
//! process ends (`FreeLibrary` does nothing).

use crate::files;
use crate::memory::ImagePages;
use crate::process;
use crate::threads;
use alloc::string::String;
use alloc::vec::Vec;
use foddi_pe::{self as pe, ImportName};
use libfoddi::println;

pub struct Module {
    /// File name in lower case ("mathlib.dll").
    pub name: String,
    /// Path as Windows programs see it.
    pub path: String,
    pub base: u64,
    pub size: u64,
    /// The image's exception table (`.pdata`): offset and size.
    pub exceptions: (u32, u32),
    pub pages: ImagePages,
    /// `DllMain`, or 0.
    pub entry: u64,
    pub tls_callbacks: Vec<u64>,
    /// `DllMain(DLL_PROCESS_ATTACH)` was called.
    pub attached: bool,
    /// `DisableThreadLibraryCalls` was called.
    pub no_thread_calls: bool,
}

/// An image in memory: the program's or a DLL's.
pub struct ImageRef {
    pub base: u64,
    pub exceptions: (u32, u32),
    pub pages: &'static mut ImagePages,
}

/// The image (program or DLL) that contains `addr`.
pub fn image_at(addr: u64) -> Option<ImageRef> {
    let p = process::get();
    if addr >= p.image_base && addr < p.image_base + p.image_size {
        return Some(ImageRef {
            base: p.image_base,
            exceptions: p.exception_table,
            pages: &mut p.image_pages,
        });
    }
    let m = p.dlls.iter_mut().find(|m| addr >= m.base && addr < m.base + m.size)?;
    Some(ImageRef { base: m.base, exceptions: m.exceptions, pages: &mut m.pages })
}

/// The DLL whose module handle (base address) is `handle`.
pub fn by_handle(handle: u64) -> Option<&'static mut Module> {
    process::get().dlls.iter_mut().find(|m| m.base == handle)
}

/// "C:\x\Lib" or "lib" -> "lib.dll"; "lib.so" stays as it is.
fn file_name(name: &str) -> String {
    let file = name.rsplit(['\\', '/']).next().unwrap_or(name);
    let mut lower = file.to_ascii_lowercase();
    if !lower.contains('.') {
        lower.push_str(".dll");
    }
    lower
}

/// A loaded DLL by name (with or without directory and ".dll").
pub fn find(name: &[u8]) -> Option<usize> {
    let name = file_name(&String::from_utf8_lossy(name));
    process::get().dlls.iter().position(|m| m.name == name)
}

/// Where the DLL file `name` is: the name as given if it has a directory,
/// else in the program's directory or the current directory.
fn locate(name: &str) -> Option<String> {
    let exists = |path: &str| matches!(files::stat(path), Ok((false, ..)));
    let mut name = String::from(name);
    if !name.rsplit(['\\', '/']).next()?.contains('.') {
        name.push_str(".dll");
    }
    if name.contains(['\\', '/', ':']) {
        return exists(&name).then(|| files::full_path(&name).ok()).flatten();
    }
    let p = process::get();
    let dir = p.path.rsplit_once('\\').map_or("", |(d, _)| d);
    for candidate in [alloc::format!("{dir}\\{name}"), name.clone()] {
        if exists(&candidate) {
            return files::full_path(&candidate).ok();
        }
    }
    None
}

/// Loads a DLL file and its own imports (once); returns its index. Does
/// not call `DllMain`: see [`attach_new`].
pub fn load(name: &[u8]) -> Result<usize, u32> {
    if let Some(i) = find(name) {
        return Ok(i);
    }
    let name = String::from_utf8_lossy(name).into_owned();
    let Some(path) = locate(&name) else { return Err(crate::api::error::MOD_NOT_FOUND) };
    let data = files::read_all(&path)?;
    crate::loader::load_dll(&data, &file_name(&name), &path).map_err(|e| {
        println!("winrun: {}: {path}: {e}", process::get().name);
        193 // ERROR_BAD_EXE_FORMAT
    })
}

/// The address of an export of DLL `index`, following forwarders.
pub fn export(index: usize, name: ImportName) -> Option<u64> {
    let m = &process::get().dlls[index];
    export_of(m.base, m.size, name, 0)
}

/// An export of the image at `base` (the program or a DLL).
pub fn export_of(base: u64, size: u64, name: ImportName, depth: u32) -> Option<u64> {
    // SAFETY: the whole image is mapped (readable) once loaded.
    let image = unsafe { core::slice::from_raw_parts(base as *const u8, size as usize) };
    let img = pe::Image::parse(image).ok()?;
    let dir = img.directory(pe::DIR_EXPORT);
    if dir.size == 0 {
        return None;
    }
    let exports = pe::Exports::parse(image, dir).ok()?;
    let found = match name {
        ImportName::Name { name, .. } => exports.by_name(name).ok()??,
        ImportName::Ordinal(n) => exports.by_ordinal(n).ok()??,
    };
    match found {
        pe::Export::Rva(rva) => Some(base + rva as u64),
        // "OTHER.Function" or "OTHER.#12".
        pe::Export::Forward(to) if depth < 8 => {
            let dot = to.iter().rposition(|&c| c == b'.')?;
            let (dll, function) = (&to[..dot], &to[dot + 1..]);
            let target = match function.strip_prefix(b"#") {
                Some(n) => ImportName::Ordinal(core::str::from_utf8(n).ok()?.parse().ok()?),
                None => ImportName::Name { hint: 0, name: function },
            };
            if crate::api::find(dll).is_some() {
                return crate::api::resolve(dll, target);
            }
            let i = load(dll).ok()?;
            let m = &process::get().dlls[i];
            export_of(m.base, m.size, target, depth + 1)
        }
        pe::Export::Forward(_) => None,
    }
}

/// An import from a DLL file (loaded if needed).
pub fn import(dll: &[u8], name: ImportName) -> Option<u64> {
    let i = load(dll).ok()?;
    export(i, name)
}

/// Calls into the program's code: without the winrun lock.
fn call_program(f: impl FnOnce()) {
    if threads::locked_by_me() {
        threads::call_out(f);
    } else {
        f();
    }
}

/// Calls a DLL's TLS callbacks and `DllMain` with `reason`.
fn notify(index: usize, reason: u32) -> bool {
    let m = &process::get().dlls[index];
    let (base, entry, callbacks) = (m.base, m.entry, m.tls_callbacks.clone());
    for f in callbacks {
        // SAFETY: a TLS callback of the DLL, called as Windows does.
        let f: extern "win64" fn(u64, u32, u64) = unsafe { core::mem::transmute(f) };
        call_program(|| f(base, reason, 0));
    }
    if entry == 0 {
        return true;
    }
    // SAFETY: the DLL's entry point, `DllMain(instance, reason, reserved)`.
    let f: extern "win64" fn(u64, u32, u64) -> i32 = unsafe { core::mem::transmute(entry) };
    let mut ok = 0;
    call_program(|| ok = f(base, reason, 0));
    ok != 0
}

/// Calls `DllMain(DLL_PROCESS_ATTACH)` of the DLLs loaded since the last
/// call, dependencies first. False if one of them refused.
pub fn attach_new() -> bool {
    let mut ok = true;
    let order = core::mem::take(&mut process::get().dll_order);
    for i in order {
        if process::get().dlls[i].attached {
            continue;
        }
        process::get().dlls[i].attached = true;
        if !notify(i, 1) {
            println!("winrun: {}: DllMain refused to load", process::get().dlls[i].name);
            ok = false;
        }
    }
    ok
}

/// A thread starts (2) or ends (3): tells the DLLs that want to know.
pub fn thread_event(reason: u32) {
    let n = process::get().dlls.len();
    for k in 0..n {
        let i = if reason == 3 { n - 1 - k } else { k };
        let m = &process::get().dlls[i];
        if m.attached && !m.no_thread_calls {
            notify(i, reason);
        }
    }
}
