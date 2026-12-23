//! The Input Method Manager (imm32.dll): input contexts, their
//! association with windows, open and conversion status, composition and
//! candidate windows, and composition strings with the `WM_IME_*`
//! messages, written from Microsoft's public documentation of IMM32
//! (day 39 of the Windows plan, ADR-0126).
//!
//! FoddiOS has no input method editor yet: Italian and English are typed
//! straight from the keyboard. The contexts are real, so programs that
//! use IMM32 for their text input (Chromium, editors, games) find what
//! they expect. A program can set a composition string and complete it
//! (`ImmSetCompositionString`, `ImmNotifyIME`), which sends the same
//! messages an IME would: `WM_IME_STARTCOMPOSITION`, `WM_IME_COMPOSITION`
//! and `WM_IME_ENDCOMPOSITION`. `DefWindowProc` turns the result into
//! `WM_IME_CHAR` and `WM_CHAR` (see `user32.rs`).

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::exports;
use crate::user;
use alloc::vec::Vec;
use core::cell::UnsafeCell;

type BOOL = i32;
const TRUE: BOOL = 1;
const FALSE: BOOL = 0;

exports! {
    ImmAssociateContext, ImmAssociateContextEx, ImmCreateContext, ImmDestroyContext,
    ImmDisableIME, ImmDisableTextFrameService, ImmGetCandidateWindow, ImmGetCompositionStringA,
    ImmGetCompositionStringW, ImmGetCompositionWindow, ImmGetContext, ImmGetConversionStatus,
    ImmGetDefaultIMEWnd, ImmGetOpenStatus, ImmGetProperty, ImmGetVirtualKey, ImmIsIME,
    ImmNotifyIME, ImmReleaseContext, ImmSetCandidateWindow, ImmSetCompositionFontW,
    ImmSetCompositionStringW, ImmSetCompositionWindow, ImmSetConversionStatus, ImmSetOpenStatus,
}

pub const WM_IME_STARTCOMPOSITION: u32 = 0x010d;
pub const WM_IME_ENDCOMPOSITION: u32 = 0x010e;
pub const WM_IME_COMPOSITION: u32 = 0x010f;
pub const WM_IME_SETCONTEXT: u32 = 0x0281;
pub const WM_IME_NOTIFY: u32 = 0x0282;
pub const WM_IME_CHAR: u32 = 0x0286;

const GCS_COMPSTR: u32 = 0x0008;
pub const GCS_RESULTSTR: u32 = 0x0800;
const SCS_SETSTR: u32 = 0x0009;
const NI_COMPOSITIONSTR: u32 = 0x0015;
const CPS_COMPLETE: u32 = 0x0001;
const CPS_CANCEL: u32 = 0x0004;
const IMN_SETOPENSTATUS: u64 = 0x0008;
const IMN_SETCONVERSIONMODE: u64 = 0x0006;
const IACE_CHILDREN: u32 = 1;
const IACE_DEFAULT: u32 = 0x10;
const IACE_IGNORENOCONTEXT: u32 = 0x20;

/// An input context.
struct Context {
    handle: u64,
    open: bool,
    conversion: u32,
    sentence: u32,
    /// The text being composed, and the last result.
    composition: Vec<u16>,
    result: Vec<u16>,
    /// `COMPOSITIONFORM` and the four `CANDIDATEFORM`s, as the program set them.
    form: [u8; 28],
    candidates: [[u8; 32]; 4],
}

struct State {
    contexts: Vec<Context>,
    /// (window, context): 0 for a window with IME disabled.
    windows: Vec<(u64, u64)>,
    next: u64,
}

struct Global(UnsafeCell<State>);

// SAFETY: only touched while holding the winrun lock.
unsafe impl Sync for Global {}

static STATE: Global =
    Global(UnsafeCell::new(State { contexts: Vec::new(), windows: Vec::new(), next: 0x1_0000 }));

fn state() -> &'static mut State {
    // SAFETY: see `Global`; callers do not keep the reference across a
    // call out of winrun.
    unsafe { &mut *STATE.0.get() }
}

fn new_context() -> u64 {
    let s = state();
    s.next += 4;
    let handle = s.next;
    s.contexts.push(Context {
        handle,
        open: false,
        conversion: 0,
        sentence: 0,
        composition: Vec::new(),
        result: Vec::new(),
        form: [0; 28],
        candidates: [[0; 32]; 4],
    });
    handle
}

fn context(h: u64) -> Option<&'static mut Context> {
    state().contexts.iter_mut().find(|c| c.handle == h)
}

/// The default context, shared by the windows of the process.
fn default_context() -> u64 {
    let s = state();
    match s.contexts.first() {
        Some(c) => c.handle,
        None => {
            let h = new_context();
            // Keep the default first.
            let s = state();
            let c = s.contexts.pop().expect("just made");
            s.contexts.insert(0, c);
            h
        }
    }
}

/// The context of window `w`.
pub fn context_of(w: u64) -> u64 {
    if !user::is_window(w) {
        return 0;
    }
    match state().windows.iter().find(|(h, _)| *h == w) {
        Some(&(_, c)) => c,
        None => default_context(),
    }
}

/// The window an input context sends its messages to: the window with
/// the focus, if the context is its own.
fn window_of(c: u64) -> u64 {
    let f = user::focus();
    if f != 0 && context_of(f) == c { f } else { 0 }
}

/// The result string of the context of window `w`, for `DefWindowProc`.
pub fn result_of(w: u64) -> Vec<u16> {
    context(context_of(w)).map_or(Vec::new(), |c| c.result.clone())
}

extern "win64" fn ImmGetContext(w: u64) -> u64 {
    context_of(w)
}

extern "win64" fn ImmReleaseContext(_w: u64, _c: u64) -> BOOL {
    TRUE
}

extern "win64" fn ImmCreateContext() -> u64 {
    default_context();
    new_context()
}

extern "win64" fn ImmDestroyContext(c: u64) -> BOOL {
    let s = state();
    if s.contexts.first().is_some_and(|d| d.handle == c) {
        return FALSE;
    }
    let before = s.contexts.len();
    s.contexts.retain(|x| x.handle != c);
    s.windows.retain(|(_, x)| *x != c);
    (s.contexts.len() < before) as BOOL
}

fn associate(w: u64, c: u64) {
    let s = state();
    s.windows.retain(|(h, _)| *h != w);
    s.windows.push((w, c));
}

extern "win64" fn ImmAssociateContext(w: u64, c: u64) -> u64 {
    if !user::is_window(w) {
        return 0;
    }
    let old = context_of(w);
    associate(w, c);
    old
}

extern "win64" fn ImmAssociateContextEx(w: u64, c: u64, flags: u32) -> BOOL {
    if !user::is_window(w) {
        return FALSE;
    }
    let mut list = Vec::from([w]);
    if flags & IACE_CHILDREN != 0 {
        let mut i = 0;
        while i < list.len() {
            let more = user::children(list[i]);
            list.extend(more);
            i += 1;
        }
    }
    for h in list {
        if flags & IACE_DEFAULT != 0 {
            state().windows.retain(|(x, _)| *x != h);
        } else if flags & IACE_IGNORENOCONTEXT != 0 && context_of(h) == 0 {
            continue;
        } else {
            associate(h, c);
        }
    }
    TRUE
}

extern "win64" fn ImmDisableIME(_thread: u32) -> BOOL {
    TRUE
}

extern "win64" fn ImmDisableTextFrameService(_thread: u32) -> BOOL {
    TRUE
}

/// No IME window: FoddiOS has no IME user interface yet.
extern "win64" fn ImmGetDefaultIMEWnd(_w: u64) -> u64 {
    0
}

/// No keyboard layout of FoddiOS is an IME.
extern "win64" fn ImmIsIME(_hkl: u64) -> BOOL {
    FALSE
}

extern "win64" fn ImmGetProperty(_hkl: u64, _index: u32) -> u32 {
    0
}

/// `VK_PROCESSKEY` keys come only from an IME: there are none.
extern "win64" fn ImmGetVirtualKey(_w: u64) -> u32 {
    0
}

fn notify(c: u64, wparam: u64) {
    let w = window_of(c);
    if w != 0 {
        let u = user::window(w).is_some_and(|x| x.unicode);
        user::send(w, WM_IME_NOTIFY, wparam, 0, u);
    }
}

extern "win64" fn ImmGetOpenStatus(c: u64) -> BOOL {
    context(c).is_some_and(|x| x.open) as BOOL
}

extern "win64" fn ImmSetOpenStatus(c: u64, open: BOOL) -> BOOL {
    let Some(x) = context(c) else { return FALSE };
    let changed = x.open != (open != 0);
    x.open = open != 0;
    if changed {
        notify(c, IMN_SETOPENSTATUS);
    }
    TRUE
}

extern "win64" fn ImmGetConversionStatus(c: u64, conversion: *mut u32, sentence: *mut u32) -> BOOL {
    let Some(x) = context(c) else { return FALSE };
    for (p, v) in [(conversion, x.conversion), (sentence, x.sentence)] {
        if !p.is_null() {
            // SAFETY: an output the program passed.
            unsafe { p.write_unaligned(v) };
        }
    }
    TRUE
}

extern "win64" fn ImmSetConversionStatus(c: u64, conversion: u32, sentence: u32) -> BOOL {
    let Some(x) = context(c) else { return FALSE };
    x.conversion = conversion;
    x.sentence = sentence;
    notify(c, IMN_SETCONVERSIONMODE);
    TRUE
}

fn copy_in<const N: usize>(p: *const u8) -> Option<[u8; N]> {
    // SAFETY: a structure of N bytes the program passed.
    (!p.is_null()).then(|| unsafe { p.cast::<[u8; N]>().read_unaligned() })
}

fn copy_out<const N: usize>(p: *mut u8, v: &[u8; N]) -> BOOL {
    if p.is_null() {
        return FALSE;
    }
    // SAFETY: room for the structure the program passed.
    unsafe { p.cast::<[u8; N]>().write_unaligned(*v) };
    TRUE
}

/// `COMPOSITIONFORM`: style, current position, area (28 bytes).
extern "win64" fn ImmSetCompositionWindow(c: u64, form: *const u8) -> BOOL {
    let (Some(x), Some(f)) = (context(c), copy_in::<28>(form)) else { return FALSE };
    x.form = f;
    TRUE
}

extern "win64" fn ImmGetCompositionWindow(c: u64, form: *mut u8) -> BOOL {
    context(c).map_or(FALSE, |x| copy_out(form, &x.form))
}

/// `CANDIDATEFORM`: index, style, current position, area (32 bytes).
extern "win64" fn ImmSetCandidateWindow(c: u64, form: *const u8) -> BOOL {
    let (Some(x), Some(f)) = (context(c), copy_in::<32>(form)) else { return FALSE };
    let i = u32::from_le_bytes([f[0], f[1], f[2], f[3]]) as usize;
    if i >= 4 {
        return FALSE;
    }
    x.candidates[i] = f;
    TRUE
}

extern "win64" fn ImmGetCandidateWindow(c: u64, index: u32, form: *mut u8) -> BOOL {
    match context(c) {
        Some(x) if (index as usize) < 4 && x.candidates[index as usize][4..8] != [0; 4] => {
            copy_out(form, &x.candidates[index as usize])
        }
        _ => FALSE,
    }
}

extern "win64" fn ImmSetCompositionFontW(c: u64, _font: *const u8) -> BOOL {
    context(c).is_some() as BOOL
}

/// `ImmGetCompositionString`: the bytes the string needs, or copies it.
fn get_string(c: u64, index: u32, out: *mut u8, size: u32, unicode: bool) -> i32 {
    const IMM_ERROR_GENERAL: i32 = -2;
    let Some(x) = context(c) else { return IMM_ERROR_GENERAL };
    let s = match index {
        GCS_COMPSTR => &x.composition,
        GCS_RESULTSTR => &x.result,
        _ => return 0,
    };
    let bytes: Vec<u8> = if unicode {
        s.iter().flat_map(|u| u.to_le_bytes()).collect()
    } else {
        // Code page 1252 keeps Latin-1 characters; others become '?'.
        s.iter().map(|&u| if u < 0x100 { u as u8 } else { b'?' }).collect()
    };
    if size == 0 || out.is_null() {
        return bytes.len() as i32;
    }
    let n = bytes.len().min(size as usize);
    // SAFETY: the program passed room for `size` bytes.
    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), out, n) };
    n as i32
}

extern "win64" fn ImmGetCompositionStringW(c: u64, index: u32, out: *mut u8, size: u32) -> i32 {
    get_string(c, index, out, size, true)
}

extern "win64" fn ImmGetCompositionStringA(c: u64, index: u32, out: *mut u8, size: u32) -> i32 {
    get_string(c, index, out, size, false)
}

/// Sends a message about the composition to the context's window.
fn tell(c: u64, message: u32, wparam: u64, lparam: u64) {
    let w = window_of(c);
    if w != 0 {
        let u = user::window(w).is_some_and(|x| x.unicode);
        user::send(w, message, wparam, lparam, u);
    }
}

extern "win64" fn ImmSetCompositionStringW(
    c: u64,
    index: u32,
    comp: *const u16,
    len: u32,
    _read: *const u8,
    _rlen: u32,
) -> BOOL {
    if index != SCS_SETSTR {
        return FALSE;
    }
    let Some(x) = context(c) else { return FALSE };
    let units = if comp.is_null() || len == 0 {
        Vec::new()
    } else {
        // SAFETY: `len` bytes of UTF-16 text, as documented.
        unsafe { core::slice::from_raw_parts(comp, len as usize / 2) }.to_vec()
    };
    let started = !x.composition.is_empty();
    x.composition = units;
    let first = x.composition.first().copied().unwrap_or(0) as u64;
    if !started {
        tell(c, WM_IME_STARTCOMPOSITION, 0, 0);
    }
    tell(c, WM_IME_COMPOSITION, first, GCS_COMPSTR as u64);
    TRUE
}

/// `ImmNotifyIME(context, NI_COMPOSITIONSTR, CPS_COMPLETE or CPS_CANCEL)`:
/// the composition becomes the result, or is dropped.
extern "win64" fn ImmNotifyIME(c: u64, action: u32, index: u32, _value: u32) -> BOOL {
    if action != NI_COMPOSITIONSTR {
        return context(c).is_some() as BOOL;
    }
    let Some(x) = context(c) else { return FALSE };
    let text = core::mem::take(&mut x.composition);
    match index {
        CPS_COMPLETE if !text.is_empty() => {
            let first = text[0] as u64;
            x.result = text;
            tell(c, WM_IME_COMPOSITION, first, GCS_RESULTSTR as u64);
            tell(c, WM_IME_ENDCOMPOSITION, 0, 0);
        }
        CPS_CANCEL | CPS_COMPLETE => {
            tell(c, WM_IME_COMPOSITION, 0, 0);
            tell(c, WM_IME_ENDCOMPOSITION, 0, 0);
        }
        _ => return FALSE,
    }
    TRUE
}
