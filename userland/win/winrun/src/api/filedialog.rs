//! The Common Item Dialog: `IFileOpenDialog` and `IFileSaveDialog`
//! (CLSID_FileOpenDialog, CLSID_FileSaveDialog), with the `IShellItem`
//! and `IShellItemArray` objects they answer with, and
//! `SHCreateItemFromParsingName`. Written from Microsoft's public
//! documentation of these interfaces.
//!
//! The dialog itself is the one of `GetOpenFileName` (`comdlg32::pick`):
//! the interfaces only collect what the program sets (file types, folder,
//! file name, options, title) and give the chosen file back as a shell
//! item. Shell items here are file-system paths; there are no virtual
//! folders. Event sinks (`Advise`) are accepted but not called.
#![allow(non_snake_case)]

use super::com::{
    E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, Guid, HRESULT, IID_IUNKNOWN, S_OK,
    VTable, give_string, guarded, read_guid, wide_arg,
};
use super::comdlg32::{self, Request};
use super::exports;
use crate::files;
use crate::threads::call_out;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

exports! {
    SHCreateItemFromParsingName,
}

const S_FALSE: HRESULT = 1;
const E_NOTIMPL: HRESULT = 0x8000_4001_u32 as i32;
const E_FAIL: HRESULT = 0x8000_4005_u32 as i32;
const E_UNEXPECTED: HRESULT = 0x8000_ffff_u32 as i32;
/// HRESULT_FROM_WIN32(ERROR_CANCELLED): the user closed the dialog.
const CANCELLED: HRESULT = 0x8007_04c7_u32 as i32;
/// HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND).
const NOT_FOUND: HRESULT = 0x8007_0002_u32 as i32;

pub const CLSID_FILEOPENDIALOG: Guid =
    Guid::new(0xdc1c_5a9c, 0xe88a, 0x4dde, [0xa5, 0xa1, 0x60, 0xf8, 0x2a, 0x20, 0xae, 0xf7]);
pub const CLSID_FILESAVEDIALOG: Guid =
    Guid::new(0xc0b4_e2f3, 0xba21, 0x4773, [0x8d, 0xba, 0x33, 0x5e, 0xc9, 0x46, 0xeb, 0x8b]);
const IID_IMODALWINDOW: Guid =
    Guid::new(0xb4db_1657, 0x70d7, 0x485e, [0x8e, 0x3e, 0x6f, 0xcb, 0x5a, 0x5c, 0x18, 0x02]);
const IID_IFILEDIALOG: Guid =
    Guid::new(0x42f8_5136, 0xdb7e, 0x439c, [0x85, 0xf1, 0xe4, 0x07, 0x5d, 0x13, 0x5f, 0xc8]);
const IID_IFILEOPENDIALOG: Guid =
    Guid::new(0xd57c_7288, 0xd4ad, 0x4768, [0xbe, 0x02, 0x9d, 0x96, 0x95, 0x32, 0xd9, 0x60]);
const IID_IFILESAVEDIALOG: Guid =
    Guid::new(0x84bc_cd23, 0x5fde, 0x4cdb, [0xae, 0xa4, 0xaf, 0x64, 0xb8, 0x3d, 0x78, 0xab]);
const IID_ISHELLITEM: Guid =
    Guid::new(0x4382_6d1e, 0xe718, 0x42ee, [0xbc, 0x55, 0xa1, 0xe2, 0x61, 0xc3, 0x7b, 0xfe]);
const IID_ISHELLITEMARRAY: Guid =
    Guid::new(0xb63e_a76d, 0x1f85, 0x456f, [0xa1, 0x9c, 0x48, 0x15, 0x9e, 0xfa, 0x85, 0x8b]);

// FILEOPENDIALOGOPTIONS; the file checks share their values with OFN_*.
const FOS_OVERWRITEPROMPT: u32 = 0x2;
const FOS_NOCHANGEDIR: u32 = 0x8;
const FOS_PICKFOLDERS: u32 = 0x20;
const FOS_PATHMUSTEXIST: u32 = 0x800;
const FOS_FILEMUSTEXIST: u32 = 0x1000;
const FOS_NOREADONLYRETURN: u32 = 0x8000;

// SIGDN values that name an item inside its folder; the others give the
// full path.
const SIGDN_NORMALDISPLAY: u32 = 0;
const SIGDN_PARENTRELATIVEPARSING: u32 = 0x8001_8001;
const SIGDN_PARENTRELATIVEEDITING: u32 = 0x8003_1001;
const SIGDN_PARENTRELATIVEFORADDRESSBAR: u32 = 0x8007_c001;
const SIGDN_PARENTRELATIVE: u32 = 0x8008_0001;
const SIGDN_PARENTRELATIVEFORUI: u32 = 0x8009_4001;

const SFGAO_FOLDER: u32 = 0x2000_0000;
const SFGAO_FILESYSTEM: u32 = 0x4000_0000;
const SFGAO_STREAM: u32 = 0x0040_0000;

/// Writes an interface pointer (or 0) for the program.
pub(super) fn put(out: *mut u64, v: u64) {
    // SAFETY: the program passed a pointer to an interface pointer.
    unsafe { out.write_unaligned(v) };
}

pub(super) fn put32(out: *mut u32, v: u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    // SAFETY: the program passed a pointer to a DWORD.
    unsafe { out.write_unaligned(v) };
    S_OK
}

/// A COM object of this module: its vtable, its count and its data.
#[repr(C)]
pub(super) struct Object<T> {
    vtable: *const (),
    pub(super) refs: u32,
    pub(super) data: T,
}

pub(super) fn new_object<T>(vtable: *const (), data: T) -> u64 {
    Box::into_raw(Box::new(Object { vtable, refs: 1, data })) as u64
}

/// The object behind an interface pointer of ours.
///
/// # Safety
/// `this` came from `new_object::<T>` and has not been freed.
pub(super) unsafe fn object<'a, T>(this: u64) -> &'a mut Object<T> {
    // SAFETY: as the caller promises; the winrun lock is held.
    unsafe { &mut *(this as *mut Object<T>) }
}

pub(super) fn add_ref_of<T>(this: u64) -> u32 {
    guarded(|| {
        // SAFETY: `this` is one of our objects of type T.
        let o = unsafe { object::<T>(this) };
        o.refs += 1;
        o.refs
    })
}

pub(super) fn release_of<T>(this: u64) -> u32 {
    guarded(|| {
        // SAFETY: `this` is one of our objects of type T.
        let o = unsafe { object::<T>(this) };
        o.refs -= 1;
        let left = o.refs;
        if left == 0 {
            // SAFETY: made by Box::into_raw in `new_object`; no
            // reference is left.
            drop(unsafe { Box::from_raw(this as *mut Object<T>) });
        }
        left
    })
}

/// QueryInterface over the IIDs an object answers to.
pub(super) fn query_of<T>(this: u64, own: &[Guid], iid: *const Guid, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let ok = read_guid(iid).is_some_and(|g| g == IID_IUNKNOWN || own.contains(&g));
    if !ok {
        put(out, 0);
        return E_NOINTERFACE;
    }
    add_ref_of::<T>(this);
    put(out, this);
    S_OK
}

fn name_of(path: &str) -> &str {
    match path.rfind('\\') {
        Some(i) if i + 1 < path.len() => &path[i + 1..],
        _ => path,
    }
}

fn parent_of(path: &str) -> Option<&str> {
    match path.rfind('\\') {
        Some(i) if i + 1 == path.len() => None, // a drive's root, "C:\"
        Some(2) => Some(&path[..3]),
        Some(i) => Some(&path[..i]),
        None => None,
    }
}

// ---- IShellItem -----------------------------------------------------------------------

struct Item {
    path: String,
}

fn new_item(path: String) -> u64 {
    new_object(&ITEM_VTABLE as *const VTable<8> as *const (), Item { path })
}

fn item_path(this: u64) -> String {
    // SAFETY: an IShellItem of ours.
    unsafe { object::<Item>(this).data.path.clone() }
}

extern "win64" fn item_query(this: u64, iid: *const Guid, out: *mut u64) -> HRESULT {
    query_of::<Item>(this, &[IID_ISHELLITEM], iid, out)
}

extern "win64" fn item_add_ref(this: u64) -> u32 {
    add_ref_of::<Item>(this)
}

extern "win64" fn item_release(this: u64) -> u32 {
    release_of::<Item>(this)
}

extern "win64" fn item_bind(_this: u64, _bc: u64, _bhid: u64, _iid: u64, out: *mut u64) -> HRESULT {
    if !out.is_null() {
        put(out, 0);
    }
    E_NOTIMPL
}

extern "win64" fn item_parent(this: u64, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    guarded(|| match parent_of(&item_path(this)) {
        Some(p) => {
            put(out, new_item(p.into()));
            S_OK
        }
        None => {
            put(out, 0);
            E_FAIL
        }
    })
}

extern "win64" fn item_display_name(this: u64, sigdn: u32, out: *mut *mut u16) -> HRESULT {
    guarded(|| {
        let path = item_path(this);
        let text = match sigdn {
            SIGDN_NORMALDISPLAY
            | SIGDN_PARENTRELATIVEPARSING
            | SIGDN_PARENTRELATIVEEDITING
            | SIGDN_PARENTRELATIVEFORADDRESSBAR
            | SIGDN_PARENTRELATIVE
            | SIGDN_PARENTRELATIVEFORUI => name_of(&path),
            _ => &path,
        };
        give_string(text, out)
    })
}

extern "win64" fn item_attributes(this: u64, mask: u32, out: *mut u32) -> HRESULT {
    guarded(|| {
        let folder = matches!(files::stat(&item_path(this)), Ok((true, ..)));
        let all = SFGAO_FILESYSTEM | if folder { SFGAO_FOLDER } else { SFGAO_STREAM };
        let got = all & mask;
        let hr = put32(out, got);
        if hr < 0 {
            hr
        } else if got == mask {
            S_OK
        } else {
            S_FALSE
        }
    })
}

/// `Compare`: S_OK when both name the same path (case does not matter).
extern "win64" fn item_compare(this: u64, other: u64, _hint: u32, order: *mut i32) -> HRESULT {
    if other == 0 || order.is_null() {
        return E_INVALIDARG;
    }
    let theirs = display_path(other);
    guarded(|| {
        let mine = item_path(this).to_ascii_lowercase();
        let theirs = theirs.unwrap_or_default().to_ascii_lowercase();
        let o = match mine.cmp(&theirs) {
            core::cmp::Ordering::Less => -1,
            core::cmp::Ordering::Equal => 0,
            core::cmp::Ordering::Greater => 1,
        };
        // SAFETY: the program passed a pointer to an int.
        unsafe { order.write_unaligned(o) };
        if o == 0 { S_OK } else { S_FALSE }
    })
}

static ITEM_VTABLE: VTable<8> = VTable([
    item_query as *const (),
    item_add_ref as *const (),
    item_release as *const (),
    item_bind as *const (),
    item_parent as *const (),
    item_display_name as *const (),
    item_attributes as *const (),
    item_compare as *const (),
]);

/// The file-system path of any IShellItem, ours or the program's, from
/// its `GetDisplayName(SIGDN_FILESYSPATH)`. Called without the lock.
fn display_path(item: u64) -> Option<String> {
    if item == 0 {
        return None;
    }
    type DisplayNameFn = extern "win64" fn(u64, u32, *mut *mut u16) -> HRESULT;
    // SAFETY: an IShellItem: method 5 is GetDisplayName.
    let f: DisplayNameFn =
        unsafe { core::mem::transmute(((item as *const *const u64).read()).add(5).read()) };
    let mut p: *mut u16 = core::ptr::null_mut();
    // `call_out` gives the lock up around the call, so it is taken first.
    let hr = guarded(|| call_out(|| f(item, 0x8005_8000, &mut p))); // SIGDN_FILESYSPATH
    if hr < 0 || p.is_null() {
        return None;
    }
    let s = wide_arg(p);
    guarded(|| super::ole32::CoTaskMemFree(p as *mut u8));
    s
}

/// `SHCreateItemFromParsingName`: an item for a file or folder that
/// exists.
extern "win64" fn SHCreateItemFromParsingName(
    name: *const u16,
    _bc: u64,
    iid: *const Guid,
    out: *mut u64,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    put(out, 0);
    let Some(name) = wide_arg(name) else { return E_INVALIDARG };
    guarded(|| {
        let Ok(path) = files::full_path(&name) else { return E_INVALIDARG };
        if files::stat(&path).is_err() {
            return NOT_FOUND;
        }
        let item = new_item(path);
        let hr = item_query(item, iid, out);
        item_release(item);
        hr
    })
}

// ---- IShellItemArray -----------------------------------------------------------------

struct Items {
    paths: Vec<String>,
}

extern "win64" fn array_query(this: u64, iid: *const Guid, out: *mut u64) -> HRESULT {
    query_of::<Items>(this, &[IID_ISHELLITEMARRAY], iid, out)
}

extern "win64" fn array_add_ref(this: u64) -> u32 {
    add_ref_of::<Items>(this)
}

extern "win64" fn array_release(this: u64) -> u32 {
    release_of::<Items>(this)
}

extern "win64" fn array_not_impl(_this: u64, _a: u64, _b: u64, out: *mut u64) -> HRESULT {
    if !out.is_null() {
        put(out, 0);
    }
    E_NOTIMPL
}

extern "win64" fn array_attributes(_this: u64, _flags: u32, _mask: u32, _out: *mut u32) -> HRESULT {
    E_NOTIMPL
}

extern "win64" fn array_count(this: u64, out: *mut u32) -> HRESULT {
    // SAFETY: an IShellItemArray of ours.
    guarded(|| put32(out, unsafe { object::<Items>(this) }.data.paths.len() as u32))
}

extern "win64" fn array_item(this: u64, i: u32, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    guarded(|| {
        // SAFETY: an IShellItemArray of ours.
        let paths = &unsafe { object::<Items>(this) }.data.paths;
        match paths.get(i as usize) {
            Some(p) => {
                put(out, new_item(p.clone()));
                S_OK
            }
            None => {
                put(out, 0);
                E_INVALIDARG
            }
        }
    })
}

extern "win64" fn array_enum(_this: u64, out: *mut u64) -> HRESULT {
    if !out.is_null() {
        put(out, 0);
    }
    E_NOTIMPL
}

static ARRAY_VTABLE: VTable<10> = VTable([
    array_query as *const (),
    array_add_ref as *const (),
    array_release as *const (),
    array_not_impl as *const (), // BindToHandler
    array_not_impl as *const (), // GetPropertyStore
    array_not_impl as *const (), // GetPropertyDescriptionList
    array_attributes as *const (),
    array_count as *const (),
    array_item as *const (),
    array_enum as *const (),
]);

// ---- IFileDialog -----------------------------------------------------------------------

struct Dialog {
    save: bool,
    options: u32,
    filters: Vec<(String, Vec<String>)>,
    filter_index: u32,
    folder: Option<String>,
    default_folder: Option<String>,
    file_name: String,
    title: String,
    def_ext: String,
    result: Option<String>,
}

fn dialog<'a>(this: u64) -> &'a mut Dialog {
    // SAFETY: an IFileDialog of ours; the winrun lock is held.
    unsafe { &mut object::<Dialog>(this).data }
}

pub fn make_open(iid: *const Guid, out: *mut u64) -> HRESULT {
    make(false, iid, out)
}

pub fn make_save(iid: *const Guid, out: *mut u64) -> HRESULT {
    make(true, iid, out)
}

fn make(save: bool, iid: *const Guid, out: *mut u64) -> HRESULT {
    let options = if save {
        FOS_OVERWRITEPROMPT | FOS_NOREADONLYRETURN | FOS_PATHMUSTEXIST | FOS_NOCHANGEDIR
    } else {
        FOS_PATHMUSTEXIST | FOS_FILEMUSTEXIST | FOS_NOCHANGEDIR
    };
    let d = Dialog {
        save,
        options,
        filters: Vec::new(),
        filter_index: 1,
        folder: None,
        default_folder: None,
        file_name: String::new(),
        title: String::new(),
        def_ext: String::new(),
        result: None,
    };
    let vtable = if save {
        &SAVE_VTABLE as *const VTable<32> as *const ()
    } else {
        &OPEN_VTABLE as *const VTable<29> as *const ()
    };
    let this = new_object(vtable, d);
    if this == 0 {
        return E_OUTOFMEMORY;
    }
    let hr = dlg_query(this, iid, out);
    release_of::<Dialog>(this);
    hr
}

extern "win64" fn dlg_query(this: u64, iid: *const Guid, out: *mut u64) -> HRESULT {
    let own = if guarded(|| dialog(this).save) { IID_IFILESAVEDIALOG } else { IID_IFILEOPENDIALOG };
    query_of::<Dialog>(this, &[IID_IMODALWINDOW, IID_IFILEDIALOG, own], iid, out)
}

extern "win64" fn dlg_add_ref(this: u64) -> u32 {
    add_ref_of::<Dialog>(this)
}

extern "win64" fn dlg_release(this: u64) -> u32 {
    release_of::<Dialog>(this)
}

/// `IModalWindow::Show`: S_OK with a result, or ERROR_CANCELLED.
extern "win64" fn dlg_show(this: u64, owner: u64) -> HRESULT {
    guarded(|| {
        let d = dialog(this);
        if d.options & FOS_PICKFOLDERS != 0 {
            // Folders are picked by name: the folder set, else the
            // default one, as without a display.
            let chosen = d.folder.clone().or_else(|| d.default_folder.clone());
            libfoddi::println!(
                "winrun: {} folder dialog: {}",
                crate::process::get().name,
                chosen.as_deref().unwrap_or("cancelled")
            );
            d.result = chosen;
            return if d.result.is_some() { S_OK } else { CANCELLED };
        }
        let req = Request {
            owner,
            filters: d.filters.clone(),
            filter_index: d.filter_index as usize,
            file: d.file_name.clone(),
            initial_dir: d.folder.clone().or_else(|| d.default_folder.clone()).unwrap_or_default(),
            title: d.title.clone(),
            flags: d.options & (FOS_OVERWRITEPROMPT | FOS_PATHMUSTEXIST | FOS_FILEMUSTEXIST),
            def_ext: d.def_ext.clone(),
        };
        let save = d.save;
        let chosen = comdlg32::pick(&req, save);
        let d = dialog(this);
        match chosen {
            Some((path, filter)) => {
                d.file_name = name_of(&path).into();
                d.folder = parent_of(&path).map(String::from);
                if filter > 0 {
                    d.filter_index = filter as u32;
                }
                d.result = Some(path);
                S_OK
            }
            None => {
                d.result = None;
                CANCELLED
            }
        }
    })
}

/// `SetFileTypes`: COMDLG_FILTERSPEC records (a name and a pattern list
/// such as "*.txt;*.md").
extern "win64" fn dlg_set_file_types(this: u64, count: u32, specs: u64) -> HRESULT {
    if count > 0 && specs == 0 {
        return E_INVALIDARG;
    }
    guarded(|| {
        let mut list = Vec::new();
        for i in 0..count as u64 {
            // SAFETY: the program passed `count` records of two pointers.
            let (name, spec) = unsafe {
                let r = (specs + i * 16) as *const u64;
                (r.read_unaligned(), r.add(1).read_unaligned())
            };
            let name = wide_arg(name as *const u16).unwrap_or_default();
            let spec = wide_arg(spec as *const u16).unwrap_or_default();
            list.push((name, spec.split(';').map(|s| String::from(s.trim())).collect()));
        }
        dialog(this).filters = list;
        S_OK
    })
}

extern "win64" fn dlg_set_type_index(this: u64, i: u32) -> HRESULT {
    guarded(|| dialog(this).filter_index = i.max(1));
    S_OK
}

extern "win64" fn dlg_get_type_index(this: u64, out: *mut u32) -> HRESULT {
    guarded(|| put32(out, dialog(this).filter_index))
}

extern "win64" fn dlg_advise(_this: u64, sink: u64, cookie: *mut u32) -> HRESULT {
    if sink == 0 {
        return E_INVALIDARG;
    }
    put32(cookie, 1)
}

extern "win64" fn dlg_unadvise(_this: u64, _cookie: u32) -> HRESULT {
    S_OK
}

extern "win64" fn dlg_set_options(this: u64, options: u32) -> HRESULT {
    guarded(|| dialog(this).options = options);
    S_OK
}

extern "win64" fn dlg_get_options(this: u64, out: *mut u32) -> HRESULT {
    guarded(|| put32(out, dialog(this).options))
}

extern "win64" fn dlg_set_default_folder(this: u64, item: u64) -> HRESULT {
    let Some(path) = display_path(item) else { return E_INVALIDARG };
    guarded(|| dialog(this).default_folder = Some(path));
    S_OK
}

extern "win64" fn dlg_set_folder(this: u64, item: u64) -> HRESULT {
    let Some(path) = display_path(item) else { return E_INVALIDARG };
    guarded(|| dialog(this).folder = Some(path));
    S_OK
}

extern "win64" fn dlg_get_folder(this: u64, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    guarded(|| {
        let d = dialog(this);
        let folder = d
            .folder
            .clone()
            .or_else(|| d.default_folder.clone())
            .unwrap_or_else(|| crate::process::get().cwd.clone());
        put(out, new_item(folder));
        S_OK
    })
}

extern "win64" fn dlg_get_selection(_this: u64, out: *mut u64) -> HRESULT {
    if !out.is_null() {
        put(out, 0);
    }
    E_FAIL
}

extern "win64" fn dlg_set_file_name(this: u64, name: *const u16) -> HRESULT {
    let name = wide_arg(name).unwrap_or_default();
    guarded(|| dialog(this).file_name = name);
    S_OK
}

extern "win64" fn dlg_get_file_name(this: u64, out: *mut *mut u16) -> HRESULT {
    guarded(|| {
        let name = dialog(this).file_name.clone();
        give_string(&name, out)
    })
}

extern "win64" fn dlg_set_title(this: u64, title: *const u16) -> HRESULT {
    let title = wide_arg(title).unwrap_or_default();
    guarded(|| dialog(this).title = title);
    S_OK
}

/// Labels the standard dialog does not change (OK button, file name).
extern "win64" fn dlg_set_label(_this: u64, _text: *const u16) -> HRESULT {
    S_OK
}

extern "win64" fn dlg_get_result(this: u64, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    guarded(|| match dialog(this).result.clone() {
        Some(p) => {
            put(out, new_item(p));
            S_OK
        }
        None => {
            put(out, 0);
            E_UNEXPECTED
        }
    })
}

extern "win64" fn dlg_add_place(_this: u64, _item: u64, _where: u32) -> HRESULT {
    S_OK
}

extern "win64" fn dlg_set_default_ext(this: u64, ext: *const u16) -> HRESULT {
    let ext = wide_arg(ext).unwrap_or_default();
    guarded(|| dialog(this).def_ext = ext);
    S_OK
}

extern "win64" fn dlg_close(_this: u64, _hr: HRESULT) -> HRESULT {
    S_OK
}

extern "win64" fn dlg_set_client_guid(_this: u64, _guid: *const Guid) -> HRESULT {
    S_OK
}

extern "win64" fn dlg_clear_client_data(_this: u64) -> HRESULT {
    S_OK
}

extern "win64" fn dlg_set_filter(_this: u64, _filter: u64) -> HRESULT {
    S_OK
}

/// `IFileOpenDialog::GetResults`: the chosen file as an array of one.
extern "win64" fn dlg_get_results(this: u64, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    guarded(|| match dialog(this).result.clone() {
        Some(p) => {
            put(
                out,
                new_object(
                    &ARRAY_VTABLE as *const VTable<10> as *const (),
                    Items { paths: alloc::vec![p] },
                ),
            );
            S_OK
        }
        None => {
            put(out, 0);
            E_UNEXPECTED
        }
    })
}

/// `IFileSaveDialog::SetSaveAsItem`: proposes the item's folder and name.
extern "win64" fn dlg_set_save_as_item(this: u64, item: u64) -> HRESULT {
    let Some(path) = display_path(item) else { return E_INVALIDARG };
    guarded(|| {
        let d = dialog(this);
        d.file_name = name_of(&path).into();
        d.folder = parent_of(&path).map(String::from);
    });
    S_OK
}

/// Property stores of the save dialog: not kept.
extern "win64" fn dlg_properties(_this: u64, _a: u64) -> HRESULT {
    S_OK
}

extern "win64" fn dlg_collected_properties(_this: u64, _list: u64, _append: i32) -> HRESULT {
    S_OK
}

extern "win64" fn dlg_get_properties(_this: u64, out: *mut u64) -> HRESULT {
    if !out.is_null() {
        put(out, 0);
    }
    E_NOTIMPL
}

extern "win64" fn dlg_apply_properties(
    _this: u64,
    _item: u64,
    _store: u64,
    _hwnd: u64,
    _sink: u64,
) -> HRESULT {
    E_NOTIMPL
}

/// The methods of IUnknown, IModalWindow and IFileDialog, in order.
macro_rules! file_dialog_methods {
    ($($more:expr),*) => {
        [
            dlg_query as *const (),
            dlg_add_ref as *const (),
            dlg_release as *const (),
            dlg_show as *const (),
            dlg_set_file_types as *const (),
            dlg_set_type_index as *const (),
            dlg_get_type_index as *const (),
            dlg_advise as *const (),
            dlg_unadvise as *const (),
            dlg_set_options as *const (),
            dlg_get_options as *const (),
            dlg_set_default_folder as *const (),
            dlg_set_folder as *const (),
            dlg_get_folder as *const (),
            dlg_get_selection as *const (),
            dlg_set_file_name as *const (),
            dlg_get_file_name as *const (),
            dlg_set_title as *const (),
            dlg_set_label as *const (), // SetOkButtonLabel
            dlg_set_label as *const (), // SetFileNameLabel
            dlg_get_result as *const (),
            dlg_add_place as *const (),
            dlg_set_default_ext as *const (),
            dlg_close as *const (),
            dlg_set_client_guid as *const (),
            dlg_clear_client_data as *const (),
            dlg_set_filter as *const (),
            $($more),*
        ]
    };
}

static OPEN_VTABLE: VTable<29> = VTable(file_dialog_methods!(
    dlg_get_results as *const (),
    dlg_get_selection as *const () // GetSelectedItems
));

static SAVE_VTABLE: VTable<32> = VTable(file_dialog_methods!(
    dlg_set_save_as_item as *const (),
    dlg_properties as *const (), // SetProperties
    dlg_collected_properties as *const (),
    dlg_get_properties as *const (),
    dlg_apply_properties as *const ()
));
