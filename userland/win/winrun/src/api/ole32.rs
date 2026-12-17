//! OLE32.dll: the COM task allocator (`CoTaskMemAlloc`,
//! `CoTaskMemRealloc`, `CoTaskMemFree`), which shell functions such as
//! `SHGetKnownFolderPath` hand their results in. The COM runtime is in
//! `com.rs`.

#![allow(non_snake_case)]

use super::exports;
use crate::memory::HEAP;

exports! {
    CoTaskMemAlloc, CoTaskMemFree, CoTaskMemRealloc,
}

/// Task memory is winrun's heap, so either side may free it.
pub extern "win64" fn CoTaskMemAlloc(size: usize) -> *mut u8 {
    HEAP.alloc(size.max(1) as u64)
}

pub extern "win64" fn CoTaskMemFree(p: *mut u8) {
    if !p.is_null() {
        HEAP.free(p);
    }
}

pub extern "win64" fn CoTaskMemRealloc(p: *mut u8, size: usize) -> *mut u8 {
    if p.is_null() {
        return CoTaskMemAlloc(size);
    }
    if size == 0 {
        CoTaskMemFree(p);
        return core::ptr::null_mut();
    }
    HEAP.realloc(p, size as u64)
}
