//! OLE32.dll: the COM task allocator for now (`CoTaskMemAlloc`,
//! `CoTaskMemRealloc`, `CoTaskMemFree`), which shell functions such as
//! `SHGetKnownFolderPath` hand their results in. The COM runtime itself
//! comes with day 10 of the Windows plan (ADR-0040).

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

extern "win64" fn CoTaskMemRealloc(p: *mut u8, size: usize) -> *mut u8 {
    if p.is_null() {
        return CoTaskMemAlloc(size);
    }
    if size == 0 {
        CoTaskMemFree(p);
        return core::ptr::null_mut();
    }
    HEAP.realloc(p, size as u64)
}
