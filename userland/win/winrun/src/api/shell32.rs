//! SHELL32.dll: what console and desktop programs need of the Windows
//! shell, from Microsoft's public documentation: `CommandLineToArgvW`
//! here, the known folders in `folders.rs`; file operations come with day
//! 18 of the Windows plan (ADR-0040).

#![allow(non_snake_case)]

use super::{exports, wstr};
use crate::memory::HEAP;
use alloc::vec::Vec;

exports! {
    CommandLineToArgvW,
}

/// Splits a command line the way `CommandLineToArgvW` documents it.
///
/// The first argument is the program name: up to the next quote when it
/// starts with one, else up to the first space or tab, with no other
/// processing. Later arguments are separated by spaces and tabs outside
/// quotes; `2n` backslashes before a quote become `n` backslashes and the
/// quote starts or ends a quoted part, `2n + 1` backslashes before a quote
/// become `n` backslashes and a literal quote, other backslashes are kept;
/// inside a quoted part `""` is a literal quote.
pub fn split(line: &[u16]) -> Vec<Vec<u16>> {
    const QUOTE: u16 = b'"' as u16;
    const BACKSLASH: u16 = b'\\' as u16;
    let space = |c: u16| c == b' ' as u16 || c == b'\t' as u16;
    let mut args = Vec::new();
    let mut i = 0;
    // The program name.
    let mut first = Vec::new();
    if line.first() == Some(&QUOTE) {
        i = 1;
        while i < line.len() && line[i] != QUOTE {
            first.push(line[i]);
            i += 1;
        }
        i += 1;
    } else {
        while i < line.len() && !space(line[i]) {
            first.push(line[i]);
            i += 1;
        }
    }
    args.push(first);
    loop {
        while i < line.len() && space(line[i]) {
            i += 1;
        }
        if i >= line.len() {
            return args;
        }
        let mut arg = Vec::new();
        let mut quoted = false;
        while i < line.len() && (quoted || !space(line[i])) {
            match line[i] {
                BACKSLASH => {
                    let start = i;
                    while i < line.len() && line[i] == BACKSLASH {
                        i += 1;
                    }
                    let n = i - start;
                    if i < line.len() && line[i] == QUOTE {
                        arg.extend(core::iter::repeat_n(BACKSLASH, n / 2));
                        if n % 2 == 1 {
                            arg.push(QUOTE);
                            i += 1;
                        }
                    } else {
                        arg.extend(core::iter::repeat_n(BACKSLASH, n));
                    }
                }
                QUOTE => {
                    if quoted && line.get(i + 1) == Some(&QUOTE) {
                        arg.push(QUOTE);
                        i += 2;
                    } else {
                        quoted = !quoted;
                        i += 1;
                    }
                }
                c => {
                    arg.push(c);
                    i += 1;
                }
            }
        }
        args.push(arg);
    }
}

/// The arguments of `line` in one block the program frees with
/// `LocalFree`: the pointer array (with a final null), then the strings.
/// An empty line gives the program's path alone.
extern "win64" fn CommandLineToArgvW(line: *const u16, count: *mut i32) -> *mut u64 {
    // SAFETY: the program passes a NUL-terminated string or null.
    let text = unsafe { wstr(line) };
    let args = if text.is_empty() {
        alloc::vec![crate::process::get().path.encode_utf16().collect()]
    } else {
        split(text)
    };
    let table = (args.len() + 1) * 8;
    let chars: usize = args.iter().map(|a| a.len() + 1).sum();
    let block = HEAP.alloc((table + chars * 2) as u64);
    if block.is_null() {
        crate::process::set_last_error(super::error::NOT_ENOUGH_MEMORY);
        return core::ptr::null_mut();
    }
    let ptrs = block as *mut u64;
    // SAFETY: the block holds the table and every string with its NUL.
    unsafe {
        let mut at = block.add(table) as *mut u16;
        for (k, a) in args.iter().enumerate() {
            ptrs.add(k).write(at as u64);
            core::ptr::copy_nonoverlapping(a.as_ptr(), at, a.len());
            at.add(a.len()).write(0);
            at = at.add(a.len() + 1);
        }
        ptrs.add(args.len()).write(0);
        if !count.is_null() {
            count.write_unaligned(args.len() as i32);
        }
    }
    ptrs
}
