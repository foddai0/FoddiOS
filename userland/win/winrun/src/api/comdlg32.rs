//! COMDLG32.dll: the Open and Save As dialogs, from Microsoft's public
//! documentation of `GetOpenFileName`, `GetSaveFileName` and
//! `OPENFILENAME`.
//!
//! On the display the dialog is made in code from the standard controls:
//! the current folder, a list of its folders and of the files that match
//! the chosen filter, a file name field and the filter list, labelled in
//! the user's language. Without a display (programs started by init,
//! tests) it is answered at once: Save As accepts the name the program
//! proposed, Open accepts it if the file exists; otherwise the dialog is
//! cancelled. Either way the answer is written to the log.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::exports;
use crate::controls;
use crate::files;
use crate::lists;
use crate::process;
use crate::user::{self, read_text, wm};
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use foddi_gfx::Rect;
use foddi_locale::{Lang, tr};
use libfoddi::println;

exports! {
    ChooseColorA, ChooseColorW, ChooseFontA, ChooseFontW, CommDlgExtendedError, GetFileTitleA,
    GetFileTitleW, GetOpenFileNameA, GetOpenFileNameW, GetSaveFileNameA, GetSaveFileNameW,
    PrintDlgA, PrintDlgW,
}

type BOOL = i32;
const TRUE: BOOL = 1;
const FALSE: BOOL = 0;

const OFN_OVERWRITEPROMPT: u32 = 0x2;
const OFN_PATHMUSTEXIST: u32 = 0x800;
const OFN_FILEMUSTEXIST: u32 = 0x1000;
const FNERR_BUFFERTOOSMALL: u32 = 0x3003;

// Control ids of the dialog.
const ID_LIST: u64 = 0x460;
const ID_NAME: u64 = 0x480;
const ID_TYPES: u64 = 0x470;
const ID_FOLDER: u64 = 0x440;
const ID_UP: u64 = 0x4a0;

/// The program's `OPENFILENAME`, read.
struct Request {
    owner: u64,
    filters: Vec<(String, Vec<String>)>,
    filter_index: usize,
    file: String,
    initial_dir: String,
    title: String,
    flags: u32,
    def_ext: String,
}

/// An open dialog's state.
struct Dlg {
    folder: String,
    filters: Vec<(String, Vec<String>)>,
    filter: usize,
    save: bool,
    flags: u32,
    def_ext: String,
    lang: Lang,
    /// What the list shows: (folder?, name).
    entries: Vec<(bool, String)>,
    result: Option<String>,
}

struct State {
    error: u32,
    dialogs: BTreeMap<u64, Dlg>,
}

struct Global(UnsafeCell<State>);

// SAFETY: only touched while holding the winrun lock.
unsafe impl Sync for Global {}

static STATE: Global = Global(UnsafeCell::new(State { error: 0, dialogs: BTreeMap::new() }));

fn state() -> &'static mut State {
    // SAFETY: see `Global`; no caller keeps the reference across a call
    // into the program.
    unsafe { &mut *STATE.0.get() }
}

fn rd32(p: u64, off: u64) -> u32 {
    // SAFETY: inside the program's OPENFILENAME.
    unsafe { ((p + off) as *const u32).read_unaligned() }
}

fn rd64(p: u64, off: u64) -> u64 {
    // SAFETY: as above.
    unsafe { ((p + off) as *const u64).read_unaligned() }
}

fn wr16(p: u64, off: u64, v: u16) {
    // SAFETY: as above.
    unsafe { ((p + off) as *mut u16).write_unaligned(v) }
}

fn wr32(p: u64, off: u64, v: u32) {
    // SAFETY: as above.
    unsafe { ((p + off) as *mut u32).write_unaligned(v) }
}

/// A list of NUL-terminated strings ending with an empty one.
fn read_multi(p: u64, unicode: bool) -> Vec<String> {
    let mut out = Vec::new();
    if p == 0 {
        return out;
    }
    let mut at = p;
    loop {
        let s = read_text(at, unicode);
        if s.is_empty() {
            return out;
        }
        at += user::encode(&s, unicode).len() as u64;
        out.push(s);
    }
}

fn read_request(p: u64, unicode: bool) -> Request {
    let text = |off: u64| {
        let a = rd64(p, off);
        if a == 0 { String::new() } else { read_text(a, unicode) }
    };
    let parts = read_multi(rd64(p, 24), unicode);
    let filters = parts
        .chunks(2)
        .filter(|c| c.len() == 2)
        .map(|c| (c[0].clone(), c[1].split(';').map(|s| String::from(s.trim())).collect()))
        .collect();
    Request {
        owner: rd64(p, 8),
        filters,
        filter_index: rd32(p, 44) as usize,
        file: text(48),
        initial_dir: text(80),
        title: text(88),
        flags: rd32(p, 96),
        def_ext: text(104),
    }
}

/// Writes the chosen path back into the program's `OPENFILENAME`.
fn answer(p: u64, unicode: bool, path: &str, filter: usize) -> BOOL {
    let buf = rd64(p, 48);
    let cap = rd32(p, 56) as usize;
    let need = user::text_len(path, unicode) + 1;
    if buf == 0 || cap < need {
        if buf != 0 && cap >= 2 {
            // The size needed, in the first two bytes.
            wr16(buf, 0, need as u16);
        }
        state().error = FNERR_BUFFERTOOSMALL;
        return FALSE;
    }
    user::write_text(path, buf, cap, unicode);
    let name_at = path.rfind('\\').map_or(0, |i| i + 1);
    let name = &path[name_at..];
    let offset = user::text_len(&path[..name_at], unicode);
    let ext = name.rfind('.').map_or(0, |i| offset + user::text_len(&name[..i + 1], unicode));
    wr16(p, 100, offset as u16);
    wr16(p, 102, ext as u16);
    let title = rd64(p, 64);
    if title != 0 {
        user::write_text(name, title, rd32(p, 72) as usize, unicode);
    }
    if filter > 0 {
        wr32(p, 44, filter as u32);
    }
    state().error = 0;
    TRUE
}

/// The folder part of a full path ("C:\a\b.txt" -> "C:\a").
fn parent(path: &str) -> &str {
    match path.rfind('\\') {
        Some(2) => &path[..3],
        Some(i) => &path[..i],
        None => path,
    }
}

fn join(folder: &str, name: &str) -> String {
    if folder.ends_with('\\') { format!("{folder}{name}") } else { format!("{folder}\\{name}") }
}

/// `name` as a full path: absolute, or inside `folder`.
fn full(folder: &str, name: &str) -> Option<String> {
    let path = if name.contains(':') || name.starts_with('\\') {
        String::from(name)
    } else {
        join(folder, name)
    };
    files::full_path(&path).ok()
}

fn is_dir(path: &str) -> bool {
    matches!(files::stat(path), Ok((true, ..)))
}

fn exists(path: &str) -> bool {
    files::stat(path).is_ok()
}

/// Adds the default extension to a name without one.
fn with_ext(path: String, def_ext: &str) -> String {
    let name = &path[path.rfind('\\').map_or(0, |i| i + 1)..];
    if def_ext.is_empty() || name.contains('.') {
        path
    } else {
        format!("{path}.{}", def_ext.trim_start_matches('.'))
    }
}

fn file_dialog(p: u64, unicode: bool, save: bool) -> BOOL {
    if p == 0 {
        return FALSE;
    }
    let req = read_request(p, unicode);
    let cwd = process::get().cwd.clone();
    // The folder of the proposed file, else the initial folder, else the
    // current one.
    let start = if req.file.contains('\\')
        && let Some(f) = full(&cwd, &req.file)
    {
        String::from(parent(&f))
    } else if !req.initial_dir.is_empty() {
        full(&cwd, &req.initial_dir).unwrap_or(cwd.clone())
    } else {
        cwd.clone()
    };
    let name = process::get().name.clone();
    let lang = Lang::from_index(libfoddi::start_args()[1] & 0xff);
    let title = if req.title.is_empty() {
        String::from(tr(lang, if save { "winrun.save_as" } else { "winrun.open" }))
    } else {
        req.title.clone()
    };
    let chosen = if user::has_display() {
        run_dialog(&req, &start, &title, save, lang)
    } else {
        // Headless: the name the program proposed, when it is usable.
        let proposed = (!req.file.is_empty()).then(|| full(&start, &req.file)).flatten();
        proposed
            .map(|p| with_ext(p, &req.def_ext))
            .filter(|p| save || exists(p))
            .map(|p| (p, req.filter_index))
    };
    match chosen {
        Some((path, filter)) => {
            println!("winrun: {name} file dialog '{title}': {path}");
            answer(p, unicode, &path, filter)
        }
        None => {
            println!("winrun: {name} file dialog '{title}': cancelled");
            state().error = 0;
            FALSE
        }
    }
}

// ---- The dialog on the display -------------------------------------------------

fn run_dialog(
    req: &Request,
    start: &str,
    title: &str,
    save: bool,
    lang: Lang,
) -> Option<(String, usize)> {
    let (cw, ch) = (520, 388);
    let h = controls::code_dialog(req.owner, title, cw, ch, dialog_proc as *const () as u64);
    if h == 0 {
        return None;
    }
    let filters = if req.filters.is_empty() {
        alloc::vec![(String::from(tr(lang, "winrun.all_files")), alloc::vec![String::from("*")])]
    } else {
        req.filters.clone()
    };
    let filter = req.filter_index.clamp(1, filters.len());
    let initial_name: String = req.file.rsplit('\\').next().unwrap_or("").into();
    state().dialogs.insert(
        h,
        Dlg {
            folder: start.into(),
            filters: filters.clone(),
            filter,
            save,
            flags: req.flags,
            def_ext: req.def_ext.clone(),
            lang,
            entries: Vec::new(),
            result: None,
        },
    );
    let add = |class: &str, text: &str, style: u32, id: u64, r: Rect| {
        controls::add_control(h, class, text, style, id, r)
    };
    let tab = controls::WS_TABSTOP;
    add("Static", tr(lang, "winrun.look_in"), 0, 0xffff, Rect::new(12, 16, 90, 20));
    add("Static", "", 0, ID_FOLDER, Rect::new(104, 16, 310, 20));
    add("Button", tr(lang, "winrun.up"), tab, ID_UP, Rect::new(422, 10, 86, 28));
    let list = add(
        "ListBox",
        "",
        tab | 0x1 | 0x0080_0000 | crate::scroll::WS_VSCROLL,
        ID_LIST,
        Rect::new(12, 46, 496, 222),
    );
    add("Static", tr(lang, "winrun.file_name"), 0, 0xffff, Rect::new(12, 286, 92, 20));
    let edit =
        add("Edit", &initial_name, tab | 0x0080_0000 | 0x80, ID_NAME, Rect::new(108, 282, 400, 26));
    add("Static", tr(lang, "winrun.files_of_type"), 0, 0xffff, Rect::new(12, 322, 92, 20));
    let types = add("ComboBox", "", tab | 0x3, ID_TYPES, Rect::new(108, 318, 400, 200));
    for (label, _) in &filters {
        let buf = user::encode(label, true);
        user::send(types, lists::CB_ADDSTRING, 0, buf.as_ptr() as u64, true);
    }
    user::send(types, lists::CB_SETCURSEL, filter as u64 - 1, 0, true);
    let ok = tr(lang, if save { "winrun.save" } else { "winrun.open" });
    add("Button", ok, tab | 0x1, controls::IDOK, Rect::new(326, 352, 88, 28));
    add("Button", tr(lang, "winrun.cancel"), tab, controls::IDCANCEL, Rect::new(420, 352, 88, 28));
    refresh(h);
    user::set_focus(if initial_name_is_empty(edit) { list } else { edit });
    controls::run_modal(h);
    let result = state().dialogs.remove(&h).and_then(|d| d.result.map(|r| (r, d.filter)));
    user::destroy(h);
    result
}

fn initial_name_is_empty(edit: u64) -> bool {
    user::window(edit).is_none_or(|w| w.text.is_empty())
}

fn dlg(h: u64) -> Option<&'static mut Dlg> {
    state().dialogs.get_mut(&h)
}

fn item(h: u64, id: u64) -> u64 {
    user::children(h)
        .into_iter()
        .find(|&c| user::window(c).is_some_and(|w| w.id == id))
        .unwrap_or(0)
}

fn set_text(h: u64, s: &str) {
    let buf = user::encode(s, true);
    user::send(h, wm::SETTEXT, 0, buf.as_ptr() as u64, true);
}

/// Lists the current folder again: folders first, then matching files.
fn refresh(h: u64) {
    let Some(d) = dlg(h) else { return };
    let folder = d.folder.clone();
    let patterns = d.filters.get(d.filter - 1).map(|f| f.1.clone()).unwrap_or_default();
    let mut found = files::list(&folder, "*").unwrap_or_default();
    found.sort_by_key(|e| e.name.to_lowercase());
    let mut entries: Vec<(bool, String)> = Vec::new();
    if folder.len() > 3 {
        entries.push((true, String::from("..")));
    }
    entries.extend(found.iter().filter(|e| e.is_dir).map(|e| (true, e.name.clone())));
    entries.extend(
        found
            .iter()
            .filter(|e| !e.is_dir)
            .filter(|e| patterns.iter().any(|p| files::wildcard(p.as_bytes(), e.name.as_bytes())))
            .map(|e| (false, e.name.clone())),
    );
    // The drives, to move between them.
    for drive in ["C:", "Z:"] {
        if !folder.starts_with(drive) {
            entries.push((true, String::from(drive)));
        }
    }
    let list = item(h, ID_LIST);
    user::send(list, lists::LB_RESETCONTENT, 0, 0, true);
    for (dir, name) in &entries {
        let shown = if *dir { format!("[{name}]") } else { name.clone() };
        let buf = user::encode(&shown, true);
        user::send(list, lists::LB_ADDSTRING, 0, buf.as_ptr() as u64, true);
    }
    set_text(item(h, ID_FOLDER), &folder);
    if let Some(d) = dlg(h) {
        d.entries = entries;
    }
}

fn navigate(h: u64, to: String) {
    if let Some(d) = dlg(h) {
        d.folder = to;
    }
    refresh(h);
}

/// Opens list entry `i`: a folder or drive is entered, a file chosen.
fn open_entry(h: u64, i: usize) {
    let Some(d) = dlg(h) else { return };
    let Some((dir, name)) = d.entries.get(i).cloned() else { return };
    let folder = d.folder.clone();
    if !dir {
        accept(h, &name);
    } else if name == ".." {
        navigate(h, parent(&folder).into());
    } else if name.len() == 2 && name.ends_with(':') {
        navigate(h, format!("{name}\\"));
    } else {
        navigate(h, join(&folder, &name));
    }
}

/// The user chose `name` (typed or picked): a folder is entered, a
/// pattern filters the list, a file ends the dialog if it may.
fn accept(h: u64, name: &str) {
    let Some(d) = dlg(h) else { return };
    let name = name.trim();
    if name.is_empty() {
        return;
    }
    let (folder, save, flags, lang) = (d.folder.clone(), d.save, d.flags, d.lang);
    if name.contains('*') || name.contains('?') {
        d.filters.push((String::from(name), alloc::vec![String::from(name)]));
        d.filter = d.filters.len();
        refresh(h);
        return;
    }
    let Some(path) = full(&folder, name) else { return };
    if is_dir(&path) {
        set_text(item(h, ID_NAME), "");
        navigate(h, path);
        return;
    }
    let path = with_ext(path, &d.def_ext);
    let caption = user::window(h).map_or(String::new(), |w| w.text.clone());
    if !save && flags & OFN_FILEMUSTEXIST != 0 && !exists(&path) {
        let text = tr(lang, "winrun.file_not_found").replace("{}", &path);
        super::user32::message_box(h, &text, &caption, 0x30);
        return;
    }
    if (save || flags & OFN_PATHMUSTEXIST != 0) && !is_dir(parent(&path)) {
        let text = tr(lang, "winrun.path_not_found").replace("{}", parent(&path));
        super::user32::message_box(h, &text, &caption, 0x30);
        return;
    }
    if save && flags & OFN_OVERWRITEPROMPT != 0 && exists(&path) {
        let text = tr(lang, "winrun.replace_file").replace("{}", &path);
        // MB_YESNO | MB_ICONWARNING; IDYES is 6.
        if super::user32::message_box(h, &text, &caption, 0x34) != 6 {
            return;
        }
    }
    if let Some(d) = dlg(h) {
        d.result = Some(path);
    }
    controls::end_dialog(h, 1);
}

extern "win64" fn dialog_proc(h: u64, msg: u32, wparam: u64, lparam: u64) -> i64 {
    let _ = lparam;
    if msg != wm::COMMAND {
        return 0;
    }
    let (id, code) = (wparam & 0xffff, (wparam >> 16) as u32);
    match (id, code) {
        (controls::IDCANCEL, _) => {
            controls::end_dialog(h, 0);
        }
        (controls::IDOK, _) => {
            let name = user::window(item(h, ID_NAME)).map_or(String::new(), |w| w.text.clone());
            if name.trim().is_empty() {
                // Enter on the list opens the selected entry.
                let sel = user::send(item(h, ID_LIST), lists::LB_GETCURSEL, 0, 0, true);
                if sel >= 0 {
                    open_entry(h, sel as usize);
                }
            } else {
                accept(h, &name);
            }
        }
        (ID_UP, _) => {
            if let Some(d) = dlg(h) {
                let to = String::from(parent(&d.folder));
                navigate(h, to);
            }
        }
        (ID_LIST, 1) => {
            // LBN_SELCHANGE: a file's name goes into the name field.
            let sel = user::send(item(h, ID_LIST), lists::LB_GETCURSEL, 0, 0, true);
            if let Some((false, name)) = dlg(h).and_then(|d| d.entries.get(sel as usize).cloned()) {
                set_text(item(h, ID_NAME), &name);
            }
        }
        (ID_LIST, 2) => {
            // LBN_DBLCLK
            let sel = user::send(item(h, ID_LIST), lists::LB_GETCURSEL, 0, 0, true);
            if sel >= 0 {
                open_entry(h, sel as usize);
            }
        }
        (ID_TYPES, 1) => {
            // CBN_SELCHANGE
            let sel = user::send(item(h, ID_TYPES), lists::CB_GETCURSEL, 0, 0, true);
            if let Some(d) = dlg(h)
                && sel >= 0
            {
                d.filter = sel as usize + 1;
            }
            refresh(h);
        }
        _ => return 0,
    }
    1
}

// ---- Exports -------------------------------------------------------------------

extern "win64" fn GetOpenFileNameW(p: u64) -> BOOL {
    file_dialog(p, true, false)
}

extern "win64" fn GetOpenFileNameA(p: u64) -> BOOL {
    file_dialog(p, false, false)
}

extern "win64" fn GetSaveFileNameW(p: u64) -> BOOL {
    file_dialog(p, true, true)
}

extern "win64" fn GetSaveFileNameA(p: u64) -> BOOL {
    file_dialog(p, false, true)
}

extern "win64" fn CommDlgExtendedError() -> u32 {
    state().error
}

/// `GetFileTitle`: the name part of a path.
fn file_title(path: u64, buf: u64, cap: u16, unicode: bool) -> i16 {
    let p = read_text(path, unicode);
    let name = p.rsplit(['\\', '/']).next().unwrap_or("");
    let need = user::text_len(name, unicode) + 1;
    if buf == 0 || (cap as usize) < need {
        return need as i16;
    }
    user::write_text(name, buf, cap as usize, unicode);
    0
}

extern "win64" fn GetFileTitleW(path: u64, buf: u64, cap: u16) -> i16 {
    file_title(path, buf, cap, true)
}

extern "win64" fn GetFileTitleA(path: u64, buf: u64, cap: u16) -> i16 {
    file_title(path, buf, cap, false)
}

/// The colour, font and print dialogs are not there yet: cancelled.
extern "win64" fn ChooseColorW(_p: u64) -> BOOL {
    println!("winrun: {} colour dialog: cancelled", process::get().name);
    state().error = 0;
    FALSE
}

extern "win64" fn ChooseColorA(p: u64) -> BOOL {
    ChooseColorW(p)
}

extern "win64" fn ChooseFontW(_p: u64) -> BOOL {
    println!("winrun: {} font dialog: cancelled", process::get().name);
    state().error = 0;
    FALSE
}

extern "win64" fn ChooseFontA(p: u64) -> BOOL {
    ChooseFontW(p)
}

extern "win64" fn PrintDlgW(_p: u64) -> BOOL {
    println!("winrun: {} print dialog: cancelled", process::get().name);
    state().error = 0;
    FALSE
}

extern "win64" fn PrintDlgA(p: u64) -> BOOL {
    PrintDlgW(p)
}
