//! The program's own image file, kept in memory for its children.
//!
//! A browser starts many processes that all run its own executable (the
//! renderers, the GPU process, the utilities), and reading a 250 MB file
//! from the disk again for each costs seconds. A process whose image is
//! large keeps the file's contents in memory objects; when it starts a
//! child that runs the same file, unchanged since, it hands the child
//! copies of them at the set-up gate (`control::OP_IMAGE`), and the child
//! loads from those instead of the disk.

use alloc::string::String;
use alloc::vec::Vec;
use core::cell::UnsafeCell;

use libfoddi::ipc::{self, Handle};

use crate::files;
use crate::mapping;

/// Images at least this large are kept for children: smaller ones read
/// quickly enough, and keeping them would only hold memory.
const KEEP_FROM: u64 = 16 << 20;
/// The size of each memory object (the kernel's largest).
pub const CHUNK: u64 = 16 << 20;

struct Image {
    /// Its full Windows path, lower case; empty for one the parent gave
    /// before this process knew its own path.
    path: String,
    size: u64,
    modified: u32,
    /// The memory objects, `CHUNK` bytes each but the last.
    chunks: Vec<Handle>,
}

impl Drop for Image {
    fn drop(&mut self) {
        for &c in &self.chunks {
            let _ = ipc::cap_close(c);
        }
    }
}

struct Slot(UnsafeCell<Option<Image>>);

// SAFETY: set at start-up before other threads run, then read while
// holding the winrun lock (CreateProcess).
unsafe impl Sync for Slot {}

static IMAGE: Slot = Slot(UnsafeCell::new(None));

fn slot() -> &'static mut Option<Image> {
    // SAFETY: see `Slot`.
    unsafe { &mut *IMAGE.0.get() }
}

fn key(path: &str) -> String {
    files::full_path(path).unwrap_or_else(|_| path.into()).to_ascii_lowercase()
}

/// The child's side of `OP_IMAGE`: chunk `index` of the parent's copy of
/// the file this process runs, which is `size` bytes long.
pub fn given(mem: Handle, index: u64, size: u64) -> Result<(), u32> {
    let image = slot().get_or_insert_with(|| Image {
        path: String::new(),
        size,
        modified: 0,
        chunks: Vec::new(),
    });
    if !image.path.is_empty() || image.size != size || image.chunks.len() as u64 != index {
        let _ = ipc::cap_close(mem);
        return Err(crate::api::error::INVALID_PARAMETER);
    }
    image.chunks.push(mem);
    Ok(())
}

/// The memory objects and size to hand a child that runs `path`, if this
/// process keeps that file and it has not changed.
pub fn for_child(path: &str) -> Option<(&'static [Handle], u64)> {
    let image = slot().as_ref()?;
    if image.path.is_empty() || image.path != key(path) {
        return None;
    }
    let (_, size, modified, _) = files::stat(path).ok()?;
    (size == image.size && modified == image.modified).then_some((&image.chunks, image.size))
}

/// Reads the program file at `path` and passes its contents to `use_it`:
/// from the copy the parent gave when it is whole and the same size, else
/// from the disk.
pub fn read<T>(path: &str, max: u64, use_it: impl FnOnce(&[u8]) -> T) -> Result<T, String> {
    let (is_dir, size, modified, _) =
        files::stat(path).map_err(|e| alloc::format!("cannot find the file (error {e})"))?;
    if is_dir {
        return Err("it is a folder".into());
    }
    if size > max {
        return Err("file too large".into());
    }
    let count = size.div_ceil(CHUNK).max(1);
    let given = slot()
        .take()
        .filter(|i| i.path.is_empty() && i.size == size && i.chunks.len() as u64 == count);
    let from_disk = given.is_none();
    let mut image = match given {
        Some(i) => i,
        None => {
            let mut i = Image { path: String::new(), size, modified, chunks: Vec::new() };
            for n in 0..count {
                let len = (size - n * CHUNK).clamp(1, CHUNK);
                let mem = ipc::mem_create(len.next_multiple_of(4096))
                    .map_err(|e| alloc::format!("out of memory for the file ({e})"))?;
                i.chunks.push(mem);
            }
            i
        }
    };
    let span = count * CHUNK;
    let at =
        mapping::take_space(span).ok_or_else(|| String::from("no address space for the file"))?;
    let mut mapped = 0;
    let mut result = Ok(());
    for (n, &mem) in image.chunks.iter().enumerate() {
        if ipc::mem_map(mem, at + n as u64 * CHUNK).is_err() {
            result = Err(String::from("cannot map the file"));
            break;
        }
        mapped += 1;
    }
    if result.is_ok() && from_disk {
        // SAFETY: the chunks are mapped one after the other from `at`,
        // writable, `size` bytes at least.
        let buf = unsafe { core::slice::from_raw_parts_mut(at as *mut u8, size as usize) };
        result = fill(path, buf);
    }
    let out = result.map(|()| {
        // SAFETY: as above; nothing writes to it while `use_it` runs.
        use_it(unsafe { core::slice::from_raw_parts(at as *const u8, size as usize) })
    });
    for n in 0..mapped {
        let _ = ipc::mem_unmap(at + n * CHUNK);
    }
    mapping::give_back(at, span);
    if out.is_ok() && size >= KEEP_FROM {
        image.path = key(path);
        image.modified = modified;
        *slot() = Some(image);
    }
    out
}

/// Reads the whole file at `path` into `buf`.
fn fill(path: &str, buf: &mut [u8]) -> Result<(), String> {
    let (h, _) = files::open(path, true, false, files::OPEN_EXISTING)
        .map_err(|e| alloc::format!("cannot open the file (error {e})"))?;
    let f = files::file(h).unwrap();
    let mut done = 0;
    let mut result = Ok(());
    while done < buf.len() {
        match f.read(&mut buf[done..]) {
            Ok(0) => {
                result = Err(String::from("the file ended early"));
                break;
            }
            Ok(n) => done += n,
            Err(e) => {
                result = Err(alloc::format!("read error {e}"));
                break;
            }
        }
    }
    files::close(h);
    result
}
