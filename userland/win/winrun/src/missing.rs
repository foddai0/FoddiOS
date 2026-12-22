//! The missing-function report (ADR-0087): when a program calls a function
//! FoddiOS does not provide, winrun tells the user in a dialog, in their
//! language, and appends a line to `C:\FoddiOS\winrun-missing.log`, so
//! the user can see which functions real programs need (and share it with
//! FoddiOS's developers, or let Claude read it, if they choose); it never
//! leaves the machine by itself. The program then ends, as it cannot go on.
//!
//! The log holds the time, the program's file name and the functions; no
//! paths, arguments or contents. Besides the call that ended a program,
//! it lists, once, the imports each loaded program or DLL file lacks
//! (ADR-0097), which Claude can read through a tool when the user asks.

use crate::{api, files, process, user};
use alloc::format;
use alloc::string::String;
use libfoddi::println;

/// Where the report goes (on the disk, drive C:).
pub const LOG: &str = "C:\\FoddiOS\\winrun-missing.log";
/// The same on the disk's mount.
const LOG_DIR: &str = "FoddiOS";
const LOG_FILE: &str = "FoddiOS/winrun-missing.log";
/// Past this size the log starts over, so it cannot fill the disk.
const LOG_MAX: u64 = 64 << 10;
/// The most other missing imports named on one line.
const OTHERS_MAX: usize = 16;

/// Reports the call of `function` ("DLL!name") by the running program:
/// writes the log line and, on the desktop, shows the dialog until the
/// user closes it. The caller then ends the program.
pub fn report(function: &str) {
    let p = process::get();
    let name = p.name.clone();
    // The other imports the program has that FoddiOS does not provide.
    let mut others = String::new();
    let mut count = 0;
    for (dll, f) in p.missing.iter() {
        let full = format!("{dll}!{f}");
        if full == function {
            continue;
        }
        if count < OTHERS_MAX {
            others.push_str(if count == 0 { "; also not provided: " } else { ", " });
            others.push_str(&full);
        }
        count += 1;
    }
    if count > OTHERS_MAX {
        others.push_str(&format!(" and {} more", count - OTHERS_MAX));
    }
    let line = format!("{} {name} called {function}{others}\r\n", timestamp());
    match append(line.as_bytes()) {
        Ok(()) => println!("winrun: {name}: missing function written to {LOG}"),
        Err(e) => println!("winrun: {name}: cannot write {LOG}: error {e}"),
    }
    let console = crate::window::get().is_some();
    if console || user::has_display() {
        let lang = foddi_locale::Lang::from_index(libfoddi::start_args()[1] & 0xff);
        let mut buf = [0u8; 256];
        let head = foddi_locale::tr_fmt(lang, "winrun.missing.text", &name, &mut buf);
        let text = format!(
            "{head}\n\n{} {function}\n\n{}",
            foddi_locale::tr(lang, "winrun.missing.function"),
            foddi_locale::tr(lang, "winrun.missing.report"),
        );
        println!("winrun: {name}: showing the missing-function dialog");
        let title = foddi_locale::tr(lang, "winrun.missing.title");
        match crate::window::get() {
            Some(w) => w.dialog(title, &text),
            None => {
                api::user32::message_box(0, &text, title, 0x10);
            }
        }
        println!("winrun: {name}: missing-function dialog closed");
    }
}

/// The most missing imports named on a load line.
const LACKS_MAX: usize = 48;

/// Notes in the log, when a program or DLL file is loaded, the imports
/// `missing` ("DLL!name") that FoddiOS does not provide (ADR-0097), so the
/// report lists what a program lacks even if it never calls them. A line
/// already in the log for the same file and imports is not written again.
pub fn note_load(name: &str, missing: &[String]) {
    if missing.is_empty() {
        return;
    }
    let mut list = String::new();
    for (i, f) in missing.iter().take(LACKS_MAX).enumerate() {
        if i > 0 {
            list.push_str(", ");
        }
        list.push_str(f);
    }
    if missing.len() > LACKS_MAX {
        list.push_str(&format!(" and {} more", missing.len() - LACKS_MAX));
    }
    let n = missing.len();
    let what = format!(" {name} lacks {n} import{}: {list}\r\n", if n == 1 { "" } else { "s" });
    // A program that never uses the disk should not keep a client slot of
    // its server for the whole run.
    let had_disk = files::is_mounted("disk");
    if logged(what.as_bytes()) {
        println!("winrun: {name}: missing imports already in {LOG}");
    } else {
        let line = format!("{}{what}", timestamp());
        match append(line.as_bytes()) {
            Ok(()) => println!("winrun: {name}: missing imports written to {LOG}"),
            Err(e) => println!("winrun: {name}: cannot write {LOG}: error {e}"),
        }
    }
    if !had_disk {
        files::unmount_last("disk");
    }
}

/// Whether a line of the log ends with `tail` (time stamps aside).
fn logged(tail: &[u8]) -> bool {
    let Ok(m) = files::mount("disk") else { return false };
    let Ok(f) = m.open(LOG_FILE) else { return false };
    let mut text = alloc::vec![0u8; f.size.min(LOG_MAX + 4096) as usize];
    let mut n = 0;
    while n < text.len() {
        match m.read(&f, n as u64, &mut text[n..]) {
            Ok(0) | Err(_) => break,
            Ok(got) => n += got,
        }
    }
    m.close(f);
    text[..n].windows(tail.len()).any(|w| w == tail)
}

/// Local time as "YYYY-MM-DD HH:MM:SS".
fn timestamp() -> String {
    match api::timeapi::split(api::timeapi::local_now()) {
        Some(t) => format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            t.year, t.month, t.day, t.hour, t.minute, t.second
        ),
        None => String::from("0000-00-00 00:00:00"),
    }
}

/// Appends to the log, making the folder if needed; a log past `LOG_MAX`
/// bytes starts over. Written by winrun itself straight to the disk:
/// Windows programs cannot open files in `C:\FoddiOS` (`files::resolve`),
/// this one included.
fn append(bytes: &[u8]) -> Result<(), i64> {
    let m = files::mount("disk").map_err(|e| e as i64)?;
    if let Ok(dir) = m.create(LOG_DIR, true) {
        m.close(dir);
    }
    let mut f = match m.open(LOG_FILE) {
        Ok(f) => f,
        Err(libfoddi::syscall::ENOENT) => m.create(LOG_FILE, false)?,
        Err(e) => return Err(e),
    };
    let result = if f.size > LOG_MAX {
        m.truncate(&mut f, 0).and_then(|_| m.write_all(&mut f, 0, bytes))
    } else {
        let end = f.size;
        m.write_all(&mut f, end, bytes)
    };
    m.close(f);
    result
}
