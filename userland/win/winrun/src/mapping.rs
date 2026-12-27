//! File mappings (`CreateFileMapping`, `MapViewOfFile`), from Microsoft's
//! public documentation of memory-mapped files.
//!
//! A mapping is one kernel memory object of the mapping's size. Each view
//! maps the whole object at an address of its own in the `VIEWS` window
//! and points into it at the view's offset, so all views of a mapping see
//! the same memory. A mapping of a file is filled from the file when it is
//! made; what a writable view changes is written back to the file when the
//! view is flushed (`FlushViewOfFile`) or unmapped, when the mapping goes
//! away, and before the file is read with `ReadFile`; `WriteFile` updates
//! the mappings of the file it writes. That keeps a program's own views and
//! file reads coherent, which is what Windows guarantees within a process.
//! Mappings without a file ("backed by the paging file") start zeroed.
//! Named mappings are shared with other processes through `winobj`
//! (`named`): the memory object goes to the server, and a process that
//! opens the name maps the same object. Only the process that made a file
//! mapping writes it back to the file.

use crate::files;
use crate::layout::{GRANULE, VIEWS, VIEWS_LIMIT, page_up};
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use libfoddi::ipc::{self, Handle};

/// What a mapping is for: its pages' protection.
#[derive(Clone, Copy, PartialEq)]
pub enum Access {
    Read,
    Write,
    /// Writable views that are not written back (`PAGE_WRITECOPY` and
    /// `FILE_MAP_COPY`).
    Copy,
}

pub struct Mapping {
    pub mem: Handle,
    pub size: u64,
    pub access: Access,
    /// The file it maps: its full Windows path.
    pub file: Option<String>,
    pub name: Option<String>,
    pub executable: bool,
    /// Its id in `winobj` when other processes can open it by name.
    pub shared: Option<u64>,
}

impl Drop for Mapping {
    fn drop(&mut self) {
        let _ = ipc::cap_close(self.mem);
        if let Some(id) = self.shared {
            crate::named::close(id);
        }
    }
}

/// A view: where the object is mapped, the address given to the program,
/// its length and whether it writes back.
struct View {
    mapping: Arc<Mapping>,
    base: u64,
    offset: u64,
    len: u64,
    writes_back: bool,
}

struct State {
    views: Vec<View>,
    /// Every mapping still alive, to find those of a file or a name.
    all: Vec<Weak<Mapping>>,
    next: u64,
    /// Where the window for views starts and ends.
    start: u64,
    limit: u64,
    free: Vec<(u64, u64)>,
}

struct Shared(UnsafeCell<State>);

// SAFETY: only used under the winrun lock.
unsafe impl Sync for Shared {}

static STATE: Shared = Shared(UnsafeCell::new(State {
    views: Vec::new(),
    all: Vec::new(),
    next: VIEWS,
    start: VIEWS,
    limit: VIEWS_LIMIT,
    free: Vec::new(),
}));

fn state() -> &'static mut State {
    // SAFETY: under the winrun lock; no reference is kept across calls.
    unsafe { &mut *STATE.0.get() }
}

/// Makes a mapping of `size` bytes, filled from `file` (a full Windows
/// path, read from its start) when there is one.
pub fn create(
    file: Option<String>,
    size: u64,
    access: Access,
    executable: bool,
    name: Option<String>,
) -> Result<Arc<Mapping>, u32> {
    let mem =
        ipc::mem_create(page_up(size.max(1))).map_err(|_| crate::api::error::NOT_ENOUGH_MEMORY)?;
    let m = Mapping { mem, size, access, file, name, executable, shared: None };
    if let Some(path) = &m.file {
        load(&m, path, 0, size)?;
    }
    Ok(register(m))
}

/// A mapping over a memory object another process passed on (ADR-0129):
/// no file, no name, never written back.
pub fn adopt(mem: Handle, size: u64, access: Access, executable: bool) -> Arc<Mapping> {
    register(Mapping { mem, size, access, file: None, name: None, executable, shared: None })
}

/// Another object for the memory of `m` that only maps for reading: a
/// read-only duplicate of a section handle.
pub fn read_only_copy(m: &Mapping) -> Result<Arc<Mapping>, u32> {
    let mem = ipc::cap_dup(m.mem, u32::MAX).map_err(|_| crate::api::error::NOT_ENOUGH_MEMORY)?;
    Ok(register(Mapping {
        mem,
        size: m.size,
        access: Access::Read,
        file: m.file.clone(),
        name: None,
        executable: m.executable,
        shared: None,
    }))
}

fn register(m: Mapping) -> Arc<Mapping> {
    let m = Arc::new(m);
    let s = state();
    s.all.retain(|w| w.strong_count() > 0);
    s.all.push(Arc::downgrade(&m));
    m
}

/// Makes the mapping `m` known to other processes by its name. When the
/// name is taken by a mapping of another process already, that one is
/// returned instead, with `true`. On failure `m` comes back with the
/// error, still usable inside this process.
pub fn share(m: Arc<Mapping>) -> Result<(Arc<Mapping>, bool), (u32, Arc<Mapping>)> {
    let Some(name) = m.name.clone() else { return Ok((m, false)) };
    let found = match crate::named::create(
        libfoddi::winobj::KIND_MAPPING,
        &name,
        [m.size, 0, 0],
        Some(m.mem),
    ) {
        Ok(f) => f,
        Err(e) => return Err((named_error(e), m)),
    };
    if !found.existed {
        // Nobody else holds `m` yet (just made), so it can be changed;
        // `create` registered it, and the new one replaces it there.
        return match Arc::try_unwrap(m) {
            Ok(mut m) => {
                m.shared = Some(found.id);
                Ok((register(m), false))
            }
            Err(m) => {
                crate::named::close(found.id);
                Err((crate::api::error::INVALID_PARAMETER, m))
            }
        };
    }
    let Some(mem) = found.mem else {
        crate::named::close(found.id);
        return Err((crate::api::error::INVALID_PARAMETER, m));
    };
    let other = Mapping {
        mem,
        size: found.size,
        access: m.access,
        file: None,
        name: Some(name),
        executable: m.executable,
        shared: Some(found.id),
    };
    Ok((register(other), true))
}

/// The mapping another process (or this one) shared as `name`.
pub fn open_shared(name: &str, access: Access) -> Result<Arc<Mapping>, u32> {
    let found = crate::named::open(libfoddi::winobj::KIND_MAPPING, name).map_err(named_error)?;
    let mem = found.mem.ok_or(crate::api::error::INVALID_PARAMETER)?;
    Ok(register(Mapping {
        mem,
        size: found.size,
        access,
        file: None,
        name: Some(name.into()),
        executable: false,
        shared: Some(found.id),
    }))
}

fn named_error(e: i64) -> u32 {
    match e {
        libfoddi::syscall::ENOENT => files::werr::FILE_NOT_FOUND,
        libfoddi::syscall::EBADF => files::werr::INVALID_HANDLE,
        _ => crate::api::error::NOT_ENOUGH_MEMORY,
    }
}

/// The live mapping named `name`.
pub fn find(name: &str) -> Option<Arc<Mapping>> {
    state()
        .all
        .iter()
        .filter_map(Weak::upgrade)
        // Object names are case-sensitive on Windows.
        .find(|m| m.name.as_deref() == Some(name))
}

/// Runs `f` with the object mapped at a scratch address.
fn with_scratch<T>(m: &Mapping, f: impl FnOnce(u64) -> T) -> Result<T, u32> {
    let size = page_up(m.size.max(1));
    let at = take_space(size).ok_or(crate::api::error::NOT_ENOUGH_MEMORY)?;
    if ipc::mem_map(m.mem, at).is_err() {
        give_back(at, size);
        return Err(crate::api::error::NOT_ENOUGH_MEMORY);
    }
    let r = f(at);
    let _ = ipc::mem_unmap(at);
    give_back(at, size);
    Ok(r)
}

/// Reads bytes `[from, to)` of the file into the mapping.
fn load(m: &Mapping, path: &str, from: u64, to: u64) -> Result<(), u32> {
    let (h, _) = files::open(path, true, false, files::OPEN_EXISTING)?;
    let r = with_scratch(m, |at| {
        let f = files::file(h).unwrap();
        f.pos = from;
        let len = (to.min(m.size) - from.min(to)) as usize;
        // SAFETY: inside the scratch mapping of the object.
        let buf = unsafe { core::slice::from_raw_parts_mut((at + from) as *mut u8, len) };
        let mut done = 0;
        while done < len {
            match f.read(&mut buf[done..]) {
                Ok(0) | Err(_) => break,
                Ok(n) => done += n,
            }
        }
    });
    files::close(h);
    r
}

/// Writes bytes `[from, to)` of the mapping back to its file, not past
/// the file's end (a mapping larger than its file does not grow it here;
/// `CreateFileMapping` grew it already).
fn store(m: &Mapping, from: u64, to: u64) -> Result<(), u32> {
    let Some(path) = &m.file else { return Ok(()) };
    let (h, _) = files::open(path, false, true, files::OPEN_EXISTING)?;
    let size = files::file(h).map_or(0, |f| f.info.size);
    let to = to.min(size).min(m.size);
    let r = with_scratch(m, |at| {
        if from >= to {
            return Ok(());
        }
        let f = files::file(h).unwrap();
        f.pos = from;
        // SAFETY: inside the scratch mapping of the object.
        let data =
            unsafe { core::slice::from_raw_parts((at + from) as *const u8, (to - from) as usize) };
        f.write(data).map(|_| ())
    });
    files::close(h);
    r?
}

/// Makes later views come from `[base, limit)` (below 4 GiB for a 32-bit
/// program). Called before the program's views exist. Space in the old
/// window, such as that of the image winrun read before, is not reused.
pub fn move_low(base: u64, limit: u64) {
    let s = state();
    s.next = base;
    s.start = base;
    s.limit = limit;
    s.free.clear();
}

/// Address space for a view (whole granules).
pub(crate) fn take_space(size: u64) -> Option<u64> {
    let size = size.checked_add(GRANULE - 1)? & !(GRANULE - 1);
    let s = state();
    if let Some(i) = s.free.iter().position(|&(_, n)| n >= size) {
        let (base, n) = s.free[i];
        if n == size {
            s.free.remove(i);
        } else {
            s.free[i] = (base + size, n - size);
        }
        return Some(base);
    }
    if s.next.checked_add(size)? > s.limit {
        return None;
    }
    let base = s.next;
    s.next += size;
    Some(base)
}

pub(crate) fn give_back(base: u64, size: u64) {
    let size = (size + GRANULE - 1) & !(GRANULE - 1);
    let s = state();
    // Space outside the window (from before `move_low`) stays unused.
    if base >= s.start && base < s.limit {
        s.free.push((base, size));
    }
}

/// Maps a view of `len` bytes (0: to the end) from `offset`; returns the
/// address the program uses. `write`: the view may be written.
pub fn map_view(
    m: &Arc<Mapping>,
    offset: u64,
    len: u64,
    write: bool,
    copy: bool,
) -> Result<u64, u32> {
    use crate::files::werr as error;
    if offset > m.size || !offset.is_multiple_of(GRANULE) {
        return Err(error::INVALID_PARAMETER);
    }
    let len = if len == 0 { m.size - offset } else { len };
    if offset + len > m.size {
        return Err(error::ACCESS_DENIED);
    }
    if write && m.access == Access::Read {
        return Err(error::ACCESS_DENIED);
    }
    // A copy-on-write view gets memory of its own, a copy of the mapping
    // as it is now: what the program writes there stays private.
    let copy = write && (copy || m.access == Access::Copy);
    let private;
    let m = if copy {
        private = private_copy(m)?;
        &private
    } else {
        m
    };
    let size = page_up(m.size.max(1));
    let base = take_space(size).ok_or(crate::api::error::NOT_ENOUGH_MEMORY)?;
    let flags = if m.executable && !write {
        ipc::MAP_EXECUTE
    } else if write {
        0
    } else {
        ipc::MAP_READ_ONLY
    };
    if ipc::mem_map_with(m.mem, base, flags).is_err() {
        give_back(base, size);
        return Err(crate::api::error::NOT_ENOUGH_MEMORY);
    }
    let writes_back = write && !copy && m.access == Access::Write && m.file.is_some();
    state().views.push(View { mapping: m.clone(), base, offset, len, writes_back });
    Ok(base + offset)
}

/// A new object with the contents of `m`, for a copy-on-write view.
fn private_copy(m: &Mapping) -> Result<Arc<Mapping>, u32> {
    let size = page_up(m.size.max(1));
    let mem = ipc::mem_create(size).map_err(|_| crate::api::error::NOT_ENOUGH_MEMORY)?;
    let copy = Arc::new(Mapping {
        mem,
        size: m.size,
        access: Access::Write,
        file: None,
        name: None,
        executable: m.executable,
        shared: None,
    });
    with_scratch(m, |from| {
        with_scratch(&copy, |to| {
            // SAFETY: both objects are mapped at the scratch addresses, `size`
            // bytes each.
            unsafe {
                core::ptr::copy_nonoverlapping(from as *const u8, to as *mut u8, size as usize)
            };
        })
    })??;
    Ok(copy)
}

fn view_index(addr: u64) -> Option<usize> {
    state()
        .views
        .iter()
        .position(|v| addr >= v.base + v.offset && addr < v.base + v.offset + v.len.max(1))
}

/// Unmaps the view that contains `addr`, writing it back first.
pub fn unmap_view(addr: u64) -> bool {
    let Some(i) = view_index(addr) else { return false };
    let v = state().views.remove(i);
    if v.writes_back {
        let _ = store(&v.mapping, v.offset, v.offset + v.len);
    }
    let _ = ipc::mem_unmap(v.base);
    give_back(v.base, page_up(v.mapping.size.max(1)));
    true
}

/// Writes back `len` bytes (0: the rest of the view) from `addr`.
pub fn flush_view(addr: u64, len: u64) -> bool {
    let Some(i) = view_index(addr) else { return false };
    let v = &state().views[i];
    let from = addr - v.base;
    let end = v.offset + v.len;
    let to = if len == 0 { end } else { (from + len).min(end) };
    if v.writes_back {
        let m = v.mapping.clone();
        return store(&m, from, to).is_ok();
    }
    true
}

/// The mapping and range of the view at `addr`: (allocation base, view
/// length, writable), for `VirtualQuery`.
pub fn query(addr: u64) -> Option<(u64, u64, bool)> {
    let v = &state().views[view_index(addr)?];
    Some((v.base + v.offset, v.len, v.mapping.access != Access::Read))
}

/// Before the file at `path` is read: what its writable views changed
/// goes to the file.
pub fn before_read(path: &str) {
    let s = state();
    for i in 0..s.views.len() {
        let v = &s.views[i];
        if v.writes_back && v.mapping.file.as_deref().is_some_and(|f| f.eq_ignore_ascii_case(path))
        {
            let (m, from, to) = (v.mapping.clone(), v.offset, v.offset + v.len);
            let _ = store(&m, from, to);
        }
    }
}

/// After `[from, to)` of the file at `path` was written: its mappings see
/// the new bytes.
pub fn after_write(path: &str, from: u64, to: u64) {
    let maps: Vec<Arc<Mapping>> = state()
        .all
        .iter()
        .filter_map(Weak::upgrade)
        .filter(|m| m.file.as_deref().is_some_and(|f| f.eq_ignore_ascii_case(path)))
        .collect();
    for m in maps {
        let _ = load(&m, path, from.min(m.size), to.min(m.size));
    }
}

/// How much of the file at `path` its live mappings cover (0: none). The
/// file cannot be cut below that, as on Windows.
pub fn mapped_size(path: &str) -> u64 {
    state()
        .all
        .iter()
        .filter_map(Weak::upgrade)
        .filter(|m| m.file.as_deref().is_some_and(|f| f.eq_ignore_ascii_case(path)))
        .map(|m| m.size)
        .max()
        .unwrap_or(0)
}

/// Whether any mapping is alive: the file hooks have nothing to do
/// otherwise.
pub fn active() -> bool {
    let s = state();
    s.all.retain(|w| w.strong_count() > 0);
    !s.all.is_empty()
}
