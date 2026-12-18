//! The environment variables of the Windows program.
//!
//! Every process has its own list of `NAME=value` pairs; names compare
//! without regard to case, as on Windows. A program started from the
//! desktop gets the variables a Windows user session has (`defaults`); a
//! program started by another one with `CreateProcess` gets the parent's
//! list, or the block the parent passed (`lpEnvironment`), through its
//! launch block.
//!
//! The C runtimes keep `environ` arrays built from this list; they are
//! rebuilt when it changes (see [`generation`]).

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::UnsafeCell;

/// The list, in the order the variables were defined.
struct State {
    vars: Vec<(String, String)>,
    generation: u64,
}

struct Shared(UnsafeCell<State>);

// SAFETY: only touched under the winrun lock.
unsafe impl Sync for Shared {}

static STATE: Shared = Shared(UnsafeCell::new(State { vars: Vec::new(), generation: 0 }));

fn state() -> &'static mut State {
    // SAFETY: callers hold the winrun lock and keep no reference across a
    // call into the program.
    unsafe { &mut *STATE.0.get() }
}

/// The name Windows programs see for the user: the one chosen at setup
/// (`C:\FoddiOS\profile`), without characters a folder name cannot have.
pub fn user_name() -> String {
    let text = crate::files::read_all("C:\\FoddiOS\\profile").unwrap_or_default();
    let text = String::from_utf8_lossy(&text);
    let name: String = text
        .lines()
        .find_map(|l| l.strip_prefix("name="))
        .unwrap_or("")
        .chars()
        .filter(|c| !c.is_control() && !"\\/:*?\"<>|".contains(*c))
        .collect();
    let name = name.trim().trim_end_matches('.');
    if name.is_empty() { "User".into() } else { name.into() }
}

/// The computer's name.
pub const COMPUTER_NAME: &str = "FODDIOS";

/// The variables of a new user session.
pub fn defaults() -> Vec<(String, String)> {
    let user = user_name();
    let profile = alloc::format!("C:\\Users\\{user}");
    let local = alloc::format!("{profile}\\AppData\\Local");
    let temp = alloc::format!("{local}\\Temp");
    let list: [(&str, String); 27] = [
        ("ALLUSERSPROFILE", "C:\\ProgramData".into()),
        ("APPDATA", alloc::format!("{profile}\\AppData\\Roaming")),
        ("CommonProgramFiles", "C:\\Program Files\\Common Files".into()),
        ("COMPUTERNAME", COMPUTER_NAME.into()),
        ("ComSpec", "C:\\Windows\\System32\\cmd.exe".into()),
        ("HOMEDRIVE", "C:".into()),
        ("HOMEPATH", alloc::format!("\\Users\\{user}")),
        ("LOCALAPPDATA", local.clone()),
        ("NUMBER_OF_PROCESSORS", alloc::format!("{}", crate::api::sysinfo::processors())),
        ("OS", "Windows_NT".into()),
        ("Path", "C:\\Windows\\System32;C:\\Windows;Z:\\".into()),
        ("PATHEXT", ".COM;.EXE;.BAT;.CMD".into()),
        ("PROCESSOR_ARCHITECTURE", "AMD64".into()),
        ("PROCESSOR_IDENTIFIER", "Intel64 Family 6 Model 0 Stepping 0, GenuineIntel".into()),
        ("PROCESSOR_LEVEL", "6".into()),
        ("ProgramData", "C:\\ProgramData".into()),
        ("ProgramFiles", "C:\\Program Files".into()),
        ("ProgramFiles(x86)", "C:\\Program Files (x86)".into()),
        ("ProgramW6432", "C:\\Program Files".into()),
        ("PUBLIC", "C:\\Users\\Public".into()),
        ("SystemDrive", "C:".into()),
        ("SystemRoot", "C:\\Windows".into()),
        ("TEMP", temp.clone()),
        ("TMP", temp),
        ("USERDOMAIN", COMPUTER_NAME.into()),
        ("USERNAME", user),
        ("USERPROFILE", profile),
    ];
    let mut vars: Vec<(String, String)> =
        list.into_iter().map(|(n, v)| (n.to_string(), v)).collect();
    vars.push(("windir".into(), "C:\\Windows".into()));
    vars
}

/// Sets the list at start-up: the parent's, or the defaults.
pub fn init(from_parent: Option<Vec<(String, String)>>) {
    let s = state();
    s.vars = from_parent.unwrap_or_else(defaults);
    s.generation += 1;
}

fn position(name: &str) -> Option<usize> {
    state().vars.iter().position(|(n, _)| n.eq_ignore_ascii_case(name))
}

/// The value of a variable.
pub fn get(name: &str) -> Option<String> {
    position(name).map(|i| state().vars[i].1.clone())
}

/// Sets (`Some`) or removes (`None`) a variable. Names are not empty and
/// have no `=` after their first character (Windows keeps a few names
/// starting with `=` for drive directories).
pub fn set(name: &str, value: Option<&str>) -> bool {
    if name.is_empty() || name[1..].contains('=') {
        return false;
    }
    let s = state();
    match (position(name), value) {
        (Some(i), Some(v)) => s.vars[i].1 = v.into(),
        (Some(i), None) => {
            s.vars.remove(i);
        }
        (None, Some(v)) => s.vars.push((name.into(), v.into())),
        (None, None) => return true,
    }
    s.generation += 1;
    true
}

/// Changes with every change to the list.
pub fn generation() -> u64 {
    state().generation
}

/// Replaces the list (`SetEnvironmentStrings`).
pub fn replace(vars: Vec<(String, String)>) {
    let s = state();
    s.vars = vars;
    s.generation += 1;
}

/// The variables as `NAME=value` strings, sorted by name as Windows
/// keeps its environment blocks.
pub fn strings() -> Vec<String> {
    let mut v: Vec<String> = state().vars.iter().map(|(n, v)| alloc::format!("{n}={v}")).collect();
    v.sort_by_key(|s| s.to_ascii_uppercase());
    v
}

/// Parses `NAME=value` strings (an environment block or a launch block);
/// a string whose `=` is missing is dropped.
pub fn parse<'a>(items: impl Iterator<Item = &'a str>) -> Vec<(String, String)> {
    let mut vars: Vec<(String, String)> = Vec::new();
    for item in items {
        // A name may start with '=' ("=C:=C:\\dir").
        let Some(eq) = item.char_indices().skip(1).find(|&(_, c)| c == '=').map(|(i, _)| i) else {
            continue;
        };
        let (name, value) = (&item[..eq], &item[eq + 1..]);
        if let Some(e) = vars.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case(name)) {
            e.1 = value.into();
        } else {
            vars.push((name.into(), value.into()));
        }
    }
    vars
}

/// Replaces each `%NAME%` by the variable's value; unknown names and a
/// lone `%` stay as they are (`ExpandEnvironmentStrings`).
pub fn expand(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) => {
                let name = &after[..end];
                match (!name.is_empty()).then(|| get(name)).flatten() {
                    Some(v) => {
                        out.push_str(&v);
                        rest = &after[end + 1..];
                    }
                    None => {
                        // Not a variable: keep the first '%' and look again
                        // from the second one.
                        out.push('%');
                        out.push_str(name);
                        rest = &after[end..];
                    }
                }
            }
            None => {
                out.push_str(&rest[start..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}
