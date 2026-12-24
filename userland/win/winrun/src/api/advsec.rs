//! ADVAPI32.dll (and KernelBase): SIDs, access tokens and privileges,
//! from Microsoft's public documentation of each function and of the
//! `TOKEN_*` and `SID_AND_ATTRIBUTES` structures (ADR-0131). What a
//! token is in winrun is described in `crate::security`.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::error;
use super::exports;
use super::kernel32::{LocalAlloc, fail, store};
use super::{cstr, utf16_to_string, wstr};
use crate::files::{self, Object};
use crate::process::{CURRENT_PROCESS, CURRENT_THREAD, set_last_error};
use crate::security::{self as sec, Sid, Token};
use crate::sync::{Kind, Waitable};
use crate::threads;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

type BOOL = i32;
const TRUE: BOOL = 1;
const FALSE: BOOL = 0;

exports! {
    AdjustTokenPrivileges, AllocateAndInitializeSid, CheckTokenMembership,
    ConvertSidToStringSidA, ConvertSidToStringSidW, ConvertStringSidToSidA,
    ConvertStringSidToSidW, CopySid, CreateRestrictedToken, CreateWellKnownSid,
    DuplicateToken, DuplicateTokenEx, EqualSid, FreeSid, GetLengthSid, GetSidIdentifierAuthority,
    GetSidLengthRequired, GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation,
    ImpersonateLoggedOnUser, ImpersonateSelf, InitializeSid, IsTokenRestricted, IsValidSid,
    IsWellKnownSid, LookupAccountSidW, LookupPrivilegeNameW, LookupPrivilegeValueA,
    LookupPrivilegeValueW, OpenProcessToken, OpenThreadToken, RevertToSelf, SetThreadToken,
    SetTokenInformation,
}

const ERROR_NO_TOKEN: u32 = 1008;
const ERROR_NOT_ALL_ASSIGNED: u32 = 1300;
const ERROR_NONE_MAPPED: u32 = 1332;
const ERROR_NO_SUCH_PRIVILEGE: u32 = 1313;
const ERROR_PRIVILEGE_NOT_HELD: u32 = 1314;
const ERROR_NO_SUCH_LOGON_SESSION: u32 = 1312;
const ERROR_INVALID_SID: u32 = 1337;

/// Pseudo-handles of `GetCurrentProcessToken`, `GetCurrentThreadToken`
/// and `GetCurrentThreadEffectiveToken`.
const CURRENT_PROCESS_TOKEN: u64 = -4i64 as u64;
const CURRENT_THREAD_TOKEN: u64 = -5i64 as u64;
const CURRENT_THREAD_EFFECTIVE_TOKEN: u64 = -6i64 as u64;

/// The token object behind a handle.
pub(super) fn token(handle: u64) -> Option<Arc<Waitable>> {
    match handle {
        CURRENT_PROCESS_TOKEN => Some(sec::process_token()),
        CURRENT_THREAD_TOKEN => sec::thread_token(threads::current_id()),
        CURRENT_THREAD_EFFECTIVE_TOKEN => Some(sec::effective(threads::current_id())),
        _ => match files::get(handle)? {
            Object::Waitable(w) if matches!(w.kind(), Kind::Token(_)) => Some(w.clone()),
            _ => None,
        },
    }
}

fn copy_of(handle: u64) -> Option<Token> {
    let w = token(handle)?;
    sec::with(&w, |t| t.clone())
}

fn new_token(t: Token) -> u64 {
    files::insert(Object::Waitable(Arc::new(Waitable::new(Kind::Token(alloc::boxed::Box::new(t))))))
}

fn put_handle(out: *mut u64, v: u64) -> BOOL {
    if out.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    // SAFETY: the program passed a pointer to a HANDLE.
    unsafe { out.write_unaligned(v) };
    set_last_error(0);
    TRUE
}

// ---- SIDs -----------------------------------------------------------------

/// A SID in a block of the process heap (freed with `FreeSid` or
/// `LocalFree`).
fn heap_sid(s: &[u8]) -> *mut u8 {
    let p = LocalAlloc(0, s.len());
    if !p.is_null() {
        // SAFETY: a fresh block of `s.len()` bytes.
        unsafe { core::ptr::copy_nonoverlapping(s.as_ptr(), p, s.len()) };
    }
    p
}

#[allow(clippy::too_many_arguments)]
extern "win64" fn AllocateAndInitializeSid(
    authority: *const u8,
    count: u8,
    s0: u32,
    s1: u32,
    s2: u32,
    s3: u32,
    s4: u32,
    s5: u32,
    s6: u32,
    s7: u32,
    out: *mut *mut u8,
) -> BOOL {
    if authority.is_null() || out.is_null() || count > 8 {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    let mut a = [0u8; 8];
    // SAFETY: a SID_IDENTIFIER_AUTHORITY is 6 bytes.
    unsafe { core::ptr::copy_nonoverlapping(authority, a.as_mut_ptr().add(2), 6) };
    let subs = [s0, s1, s2, s3, s4, s5, s6, s7];
    let p = heap_sid(&sec::sid(u64::from_be_bytes(a), &subs[..count as usize]));
    if p.is_null() {
        return fail(error::NOT_ENOUGH_MEMORY, FALSE);
    }
    // SAFETY: checked above.
    unsafe { out.write_unaligned(p) };
    TRUE
}

extern "win64" fn FreeSid(p: *mut u8) -> *mut u8 {
    super::kernel32::LocalFree(p)
}

extern "win64" fn GetSidLengthRequired(count: u8) -> u32 {
    8 + 4 * count as u32
}

extern "win64" fn InitializeSid(p: *mut u8, authority: *const u8, count: u8) -> BOOL {
    if p.is_null() || authority.is_null() || count > 15 {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    // SAFETY: the program passes room for a SID of `count` sub-authorities
    // and a 6-byte authority.
    unsafe {
        *p = 1;
        *p.add(1) = count;
        core::ptr::copy_nonoverlapping(authority, p.add(2), 6);
    }
    TRUE
}

extern "win64" fn IsValidSid(p: *const u8) -> BOOL {
    // SAFETY: the program's SID or null.
    unsafe { sec::sid_len(p) }.is_some() as BOOL
}

extern "win64" fn GetLengthSid(p: *const u8) -> u32 {
    // SAFETY: as above.
    unsafe { sec::sid_len(p) }.unwrap_or(0) as u32
}

extern "win64" fn GetSidSubAuthorityCount(p: *mut u8) -> *mut u8 {
    p.wrapping_add(1)
}

extern "win64" fn GetSidIdentifierAuthority(p: *mut u8) -> *mut u8 {
    p.wrapping_add(2)
}

extern "win64" fn GetSidSubAuthority(p: *mut u8, i: u32) -> *mut u32 {
    p.wrapping_add(8 + 4 * i as usize) as *mut u32
}

extern "win64" fn EqualSid(a: *const u8, b: *const u8) -> BOOL {
    // SAFETY: the program's SIDs.
    let (a, b) = unsafe { (sec::read_sid(a), sec::read_sid(b)) };
    set_last_error(0);
    (a.is_some() && a == b) as BOOL
}

extern "win64" fn CopySid(len: u32, dst: *mut u8, src: *const u8) -> BOOL {
    // SAFETY: the program's SID.
    let Some(s) = (unsafe { sec::read_sid(src) }) else { return fail(ERROR_INVALID_SID, FALSE) };
    if dst.is_null() || (len as usize) < s.len() {
        return fail(error::INSUFFICIENT_BUFFER, FALSE);
    }
    // SAFETY: `len` bytes of room, checked.
    unsafe { core::ptr::copy_nonoverlapping(s.as_ptr(), dst, s.len()) };
    TRUE
}

/// `WELL_KNOWN_SID_TYPE` values winrun knows.
fn well_known(kind: u32) -> Option<Sid> {
    Some(match kind {
        0 => sec::sid(0, &[0]),
        1 => sec::sid(1, &[0]),
        2 => sec::sid(2, &[0]),
        3 => sec::sid(3, &[0]),
        7 => sec::sid(5, &[]),
        9 => sec::sid(5, &[2]),
        11 => sec::sid(5, &[4]),
        12 => sec::sid(5, &[6]),
        13 => sec::sid(5, &[7]),
        16 => sec::sid(5, &[10]),
        17 => sec::sid(5, &[11]),
        18 => sec::sid(5, &[12]),
        22 => sec::sid(5, &[18]),
        23 => sec::sid(5, &[19]),
        24 => sec::sid(5, &[20]),
        25 => sec::sid(5, &[32]),
        26 => sec::sid(5, &[32, 544]),
        27 => sec::sid(5, &[32, 545]),
        28 => sec::sid(5, &[32, 546]),
        54 => sec::sid(5, &[15]),
        65 => sec::sid(16, &[0]),
        66 => sec::sid(16, &[0x1000]),
        67 => sec::sid(16, &[0x2000]),
        68 => sec::sid(16, &[0x3000]),
        69 => sec::sid(16, &[0x4000]),
        70 => sec::sid(5, &[33]),
        79 => sec::sid(16, &[0x2100]),
        80 => sec::sid(2, &[0]),
        81 => sec::sid(2, &[1]),
        84 => sec::sid(15, &[2, 1]),
        _ => return None,
    })
}

extern "win64" fn CreateWellKnownSid(
    kind: u32,
    _domain: *const u8,
    out: *mut u8,
    size: *mut u32,
) -> BOOL {
    let Some(s) = well_known(kind) else { return fail(error::INVALID_PARAMETER, FALSE) };
    if size.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    // SAFETY: the program passes its buffer's size.
    let have = unsafe { size.read_unaligned() } as usize;
    store(size, s.len() as u32);
    if out.is_null() || have < s.len() {
        return fail(error::INSUFFICIENT_BUFFER, FALSE);
    }
    // SAFETY: checked above.
    unsafe { core::ptr::copy_nonoverlapping(s.as_ptr(), out, s.len()) };
    TRUE
}

extern "win64" fn IsWellKnownSid(p: *const u8, kind: u32) -> BOOL {
    // SAFETY: the program's SID.
    let s = unsafe { sec::read_sid(p) };
    (s.is_some() && s == well_known(kind)) as BOOL
}

fn sid_string(p: *const u8) -> Option<String> {
    // SAFETY: the program's SID.
    unsafe { sec::read_sid(p) }.map(|s| sec::to_string(&s))
}

extern "win64" fn ConvertSidToStringSidW(p: *const u8, out: *mut *mut u16) -> BOOL {
    let Some(text) = sid_string(p) else { return fail(ERROR_INVALID_SID, FALSE) };
    let w: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    let block = LocalAlloc(0, w.len() * 2) as *mut u16;
    if block.is_null() || out.is_null() {
        return fail(error::NOT_ENOUGH_MEMORY, FALSE);
    }
    // SAFETY: a fresh block of `w.len()` units; `out` checked.
    unsafe {
        core::ptr::copy_nonoverlapping(w.as_ptr(), block, w.len());
        out.write_unaligned(block);
    }
    TRUE
}

extern "win64" fn ConvertSidToStringSidA(p: *const u8, out: *mut *mut u8) -> BOOL {
    let Some(text) = sid_string(p) else { return fail(ERROR_INVALID_SID, FALSE) };
    let block = LocalAlloc(0, text.len() + 1);
    if block.is_null() || out.is_null() {
        return fail(error::NOT_ENOUGH_MEMORY, FALSE);
    }
    // SAFETY: a fresh block of `text.len() + 1` bytes; `out` checked.
    unsafe {
        core::ptr::copy_nonoverlapping(text.as_ptr(), block, text.len());
        *block.add(text.len()) = 0;
        out.write_unaligned(block);
    }
    TRUE
}

fn string_to_sid(text: &str, out: *mut *mut u8) -> BOOL {
    let Some(s) = sec::parse(text) else { return fail(ERROR_INVALID_SID, FALSE) };
    let p = heap_sid(&s);
    if p.is_null() || out.is_null() {
        return fail(error::NOT_ENOUGH_MEMORY, FALSE);
    }
    // SAFETY: checked above.
    unsafe { out.write_unaligned(p) };
    TRUE
}

extern "win64" fn ConvertStringSidToSidW(text: *const u16, out: *mut *mut u8) -> BOOL {
    // SAFETY: the program's string.
    string_to_sid(&utf16_to_string(unsafe { wstr(text) }), out)
}

extern "win64" fn ConvertStringSidToSidA(text: *const u8, out: *mut *mut u8) -> BOOL {
    // SAFETY: the program's string.
    string_to_sid(&String::from_utf8_lossy(unsafe { cstr(text) }), out)
}

/// The account name and domain of a SID, and its `SID_NAME_USE`.
fn account(s: &[u8]) -> Option<(String, &'static str, u32)> {
    let text = sec::to_string(s);
    let named = |n: &str, d: &'static str, u: u32| Some((String::from(n), d, u));
    match text.as_str() {
        _ if *s == *sec::user_sid() => Some((crate::env::user_name(), "FODDIOS", 1)),
        _ if *s == *sec::primary_group() => named("None", "FODDIOS", 2),
        "S-1-1-0" => named("Everyone", "", 5),
        "S-1-2-0" => named("LOCAL", "", 5),
        "S-1-2-1" => named("CONSOLE LOGON", "", 5),
        "S-1-5-4" => named("INTERACTIVE", "NT AUTHORITY", 5),
        "S-1-5-11" => named("Authenticated Users", "NT AUTHORITY", 5),
        "S-1-5-12" => named("RESTRICTED", "NT AUTHORITY", 5),
        "S-1-5-15" => named("This Organization", "NT AUTHORITY", 5),
        "S-1-5-18" => named("SYSTEM", "NT AUTHORITY", 5),
        "S-1-5-32-544" => named("Administrators", "BUILTIN", 4),
        "S-1-5-32-545" => named("Users", "BUILTIN", 4),
        "S-1-16-4096" => named("Low Mandatory Level", "Mandatory Label", 10),
        "S-1-16-8192" => named("Medium Mandatory Level", "Mandatory Label", 10),
        "S-1-16-12288" => named("High Mandatory Level", "Mandatory Label", 10),
        _ => None,
    }
}

/// Copies `text` and its NUL into a buffer of `*size` characters;
/// `*size` becomes the length without the NUL, or the size needed.
fn answer_w(text: &str, buf: *mut u16, size: *mut u32) -> bool {
    let w: Vec<u16> = text.encode_utf16().collect();
    // SAFETY: the program passes its buffer's size.
    let have = if size.is_null() { 0 } else { unsafe { size.read_unaligned() } } as usize;
    if buf.is_null() || have <= w.len() {
        store(size, w.len() as u32 + 1);
        return false;
    }
    // SAFETY: room for `w.len() + 1` units, checked.
    unsafe {
        core::ptr::copy_nonoverlapping(w.as_ptr(), buf, w.len());
        *buf.add(w.len()) = 0;
    }
    store(size, w.len() as u32);
    true
}

extern "win64" fn LookupAccountSidW(
    _system: *const u16,
    p: *const u8,
    name: *mut u16,
    name_size: *mut u32,
    domain: *mut u16,
    domain_size: *mut u32,
    usage: *mut u32,
) -> BOOL {
    // SAFETY: the program's SID.
    let Some(s) = (unsafe { sec::read_sid(p) }) else { return fail(ERROR_INVALID_SID, FALSE) };
    let Some((n, d, u)) = account(&s) else { return fail(ERROR_NONE_MAPPED, FALSE) };
    let a = answer_w(&n, name, name_size);
    let b = answer_w(d, domain, domain_size);
    if !(a && b) {
        return fail(error::INSUFFICIENT_BUFFER, FALSE);
    }
    store(usage, u);
    TRUE
}

// ---- Privileges -------------------------------------------------------------

fn privilege_value(name: &str, luid: *mut u64) -> BOOL {
    match sec::PRIVILEGES.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)) {
        Some(&(_, v)) if !luid.is_null() => {
            // SAFETY: the program passes a LUID.
            unsafe { luid.write_unaligned(v as u64) };
            TRUE
        }
        Some(_) => fail(error::INVALID_PARAMETER, FALSE),
        None => fail(ERROR_NO_SUCH_PRIVILEGE, FALSE),
    }
}

extern "win64" fn LookupPrivilegeValueW(
    _system: *const u16,
    name: *const u16,
    luid: *mut u64,
) -> BOOL {
    // SAFETY: the program's string.
    privilege_value(&utf16_to_string(unsafe { wstr(name) }), luid)
}

extern "win64" fn LookupPrivilegeValueA(
    _system: *const u8,
    name: *const u8,
    luid: *mut u64,
) -> BOOL {
    // SAFETY: the program's string.
    privilege_value(&String::from_utf8_lossy(unsafe { cstr(name) }), luid)
}

extern "win64" fn LookupPrivilegeNameW(
    _system: *const u16,
    luid: *const u64,
    name: *mut u16,
    size: *mut u32,
) -> BOOL {
    if luid.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    // SAFETY: the program's LUID.
    let v = unsafe { luid.read_unaligned() };
    let Some(&(n, _)) = sec::PRIVILEGES.iter().find(|(_, l)| *l as u64 == v) else {
        return fail(ERROR_NO_SUCH_PRIVILEGE, FALSE);
    };
    if answer_w(n, name, size) { TRUE } else { fail(error::INSUFFICIENT_BUFFER, FALSE) }
}

/// `TOKEN_PRIVILEGES` at `p`: (LUID, attributes) pairs.
fn read_privileges(p: *const u8) -> Vec<(u32, u32)> {
    if p.is_null() {
        return Vec::new();
    }
    // SAFETY: a TOKEN_PRIVILEGES from the program: a count, then 12-byte
    // LUID_AND_ATTRIBUTES.
    unsafe {
        let n = (p as *const u32).read_unaligned().min(64) as usize;
        (0..n)
            .map(|i| {
                let e = p.add(4 + 12 * i);
                ((e as *const u32).read_unaligned(), (e.add(8) as *const u32).read_unaligned())
            })
            .collect()
    }
}

extern "win64" fn AdjustTokenPrivileges(
    handle: u64,
    disable_all: BOOL,
    new: *const u8,
    _len: u32,
    _previous: *mut u8,
    _returned: *mut u32,
) -> BOOL {
    let Some(w) = token(handle) else { return fail(error::INVALID_HANDLE, FALSE) };
    let asked = read_privileges(new);
    let all_held = sec::with(&w, |t| {
        let mut all = true;
        if disable_all != 0 {
            for p in &mut t.privileges {
                p.1 &= !sec::PRIVILEGE_ENABLED;
            }
            return true;
        }
        for (luid, attr) in asked {
            match t.privileges.iter().position(|p| p.0 == luid) {
                Some(i) if attr & sec::PRIVILEGE_REMOVED != 0 => {
                    t.privileges.remove(i);
                }
                Some(i) => {
                    let p = &mut t.privileges[i];
                    p.1 = (p.1 & !sec::PRIVILEGE_ENABLED) | (attr & sec::PRIVILEGE_ENABLED);
                }
                None => all = false,
            }
        }
        all
    })
    .unwrap_or(false);
    // The call succeeds either way; the error says whether all were held.
    set_last_error(if all_held { 0 } else { ERROR_NOT_ALL_ASSIGNED });
    TRUE
}

// ---- Tokens ---------------------------------------------------------------

pub(super) extern "win64" fn OpenProcessToken(process: u64, _access: u32, out: *mut u64) -> BOOL {
    let w = if process == CURRENT_PROCESS {
        sec::process_token()
    } else if super::synch::object(process)
        .is_some_and(|o| matches!(o.kind(), Kind::Process { .. }))
    {
        // Another process: winrun does not know its token; it is a copy
        // of the standard one.
        Arc::new(Waitable::new(Kind::Token(alloc::boxed::Box::new(Token::standard()))))
    } else {
        return fail(error::INVALID_HANDLE, FALSE);
    };
    put_handle(out, files::insert(Object::Waitable(w)))
}

pub(super) extern "win64" fn OpenThreadToken(
    thread: u64,
    _access: u32,
    _as_self: BOOL,
    out: *mut u64,
) -> BOOL {
    let id = if thread == CURRENT_THREAD {
        threads::current_id()
    } else {
        match super::synch::object(thread).map(|o| match *o.kind() {
            Kind::Thread { id, .. } => Some(Ok(id)),
            Kind::Process { pid, .. } => Some(Err(pid)),
            _ => None,
        }) {
            Some(Some(Ok(id))) => id,
            // A child's main thread: the token this process gave it.
            Some(Some(Err(pid))) => {
                return match crate::control::main_token(pid) {
                    Some(w) => put_handle(out, files::insert(Object::Waitable(w))),
                    None => fail(ERROR_NO_TOKEN, FALSE),
                };
            }
            _ => return fail(error::INVALID_HANDLE, FALSE),
        }
    };
    match sec::thread_token(id) {
        Some(w) => put_handle(out, files::insert(Object::Waitable(w))),
        None => fail(ERROR_NO_TOKEN, FALSE),
    }
}

extern "win64" fn SetThreadToken(thread: *const u64, handle: u64) -> BOOL {
    let id = if thread.is_null() {
        threads::current_id()
    } else {
        // SAFETY: the program passes a pointer to a thread handle.
        let h = unsafe { thread.read_unaligned() };
        match super::synch::object(h).map(|o| match *o.kind() {
            Kind::Thread { id, .. } => Some(Ok(id)),
            // The main thread of a child (its thread handle stands for
            // the process): the child takes the token over its control
            // channel (ADR-0129), as Chromium's sandbox sets it.
            Kind::Process { pid, .. } => Some(Err(pid)),
            _ => None,
        }) {
            Some(Some(Ok(id))) => id,
            Some(Some(Err(pid))) => {
                if !super::synch::child_alive(h, pid) {
                    return fail(error::ACCESS_DENIED, FALSE);
                }
                let token = if handle == 0 {
                    None
                } else {
                    match copy_of(handle) {
                        Some(t) => Some(t),
                        None => return fail(error::INVALID_HANDLE, FALSE),
                    }
                };
                return match crate::control::thread_token(pid, token) {
                    Ok(()) => TRUE,
                    Err(e) => fail(e, FALSE),
                };
            }
            _ => return fail(error::INVALID_HANDLE, FALSE),
        }
    };
    if handle == 0 {
        sec::set_thread_token(id, None);
        return TRUE;
    }
    let Some(t) = copy_of(handle) else { return fail(error::INVALID_HANDLE, FALSE) };
    // A thread impersonates through a token object of its own.
    sec::set_thread_token(id, Some(sec::impersonation(t)));
    TRUE
}

extern "win64" fn ImpersonateLoggedOnUser(handle: u64) -> BOOL {
    SetThreadToken(core::ptr::null(), handle)
}

extern "win64" fn ImpersonateSelf(level: u32) -> BOOL {
    let Some(t) = copy_of(CURRENT_PROCESS_TOKEN) else { return FALSE };
    let imp = Token { primary: false, level, ..t };
    sec::set_thread_token(
        threads::current_id(),
        Some(Arc::new(Waitable::new(Kind::Token(alloc::boxed::Box::new(imp))))),
    );
    TRUE
}

extern "win64" fn RevertToSelf() -> BOOL {
    sec::set_thread_token(threads::current_id(), None);
    TRUE
}

/// `TokenPrimary`, `TokenImpersonation`.
const TOKEN_PRIMARY: u32 = 1;

pub(super) extern "win64" fn DuplicateTokenEx(
    handle: u64,
    _access: u32,
    _attributes: *const u8,
    level: u32,
    kind: u32,
    out: *mut u64,
) -> BOOL {
    let Some(t) = copy_of(handle) else { return fail(error::INVALID_HANDLE, FALSE) };
    let copy = Token { primary: kind == TOKEN_PRIMARY, level, id: sec::new_id(), ..t };
    put_handle(out, new_token(copy))
}

extern "win64" fn DuplicateToken(handle: u64, level: u32, out: *mut u64) -> BOOL {
    DuplicateTokenEx(handle, 0, core::ptr::null(), level, 2, out)
}

/// `SID_AND_ATTRIBUTES` arrays from the program.
fn read_groups(p: *const u8, n: u32) -> Vec<(Sid, u32)> {
    if p.is_null() {
        return Vec::new();
    }
    (0..n.min(64) as usize)
        .filter_map(|i| {
            // SAFETY: an array of n 16-byte SID_AND_ATTRIBUTES.
            unsafe {
                let e = p.add(16 * i);
                let s = sec::read_sid((e as *const *const u8).read_unaligned())?;
                Some((s, (e.add(8) as *const u32).read_unaligned()))
            }
        })
        .collect()
}

/// `DISABLE_MAX_PRIVILEGE`.
const DISABLE_MAX_PRIVILEGE: u32 = 0x1;

#[allow(clippy::too_many_arguments)]
extern "win64" fn CreateRestrictedToken(
    handle: u64,
    flags: u32,
    disable_count: u32,
    disable: *const u8,
    delete_count: u32,
    delete: *const u8,
    restrict_count: u32,
    restrict: *const u8,
    out: *mut u64,
) -> BOOL {
    let Some(mut t) = copy_of(handle) else { return fail(error::INVALID_HANDLE, FALSE) };
    for (s, _) in read_groups(disable, disable_count) {
        if t.user.0 == s {
            t.user.1 |= sec::GROUP_DENY_ONLY;
        }
        if let Some(g) = t.groups.iter_mut().find(|g| g.0 == s) {
            g.1 = sec::GROUP_DENY_ONLY | (g.1 & sec::GROUP_LOGON_ID);
        }
    }
    if flags & DISABLE_MAX_PRIVILEGE != 0 {
        t.privileges.retain(|p| p.0 == sec::CHANGE_NOTIFY);
    }
    if delete_count > 0 && !delete.is_null() {
        // A LUID_AND_ATTRIBUTES array without the count in front.
        for i in 0..delete_count.min(64) as usize {
            // SAFETY: an array of 12-byte LUID_AND_ATTRIBUTES.
            let luid = unsafe { (delete.add(12 * i) as *const u32).read_unaligned() };
            t.privileges.retain(|p| p.0 != luid);
        }
    }
    for g in read_groups(restrict, restrict_count) {
        if !t.restricted.iter().any(|r| r.0 == g.0) {
            t.restricted.push((g.0, sec::GROUP_ENABLED_ALL));
        }
    }
    t.flags |= flags & sec::WRITE_RESTRICTED;
    t.primary = true;
    t.id = sec::new_id();
    put_handle(out, new_token(t))
}

extern "win64" fn IsTokenRestricted(handle: u64) -> BOOL {
    match copy_of(handle) {
        Some(t) => {
            set_last_error(0);
            (!t.restricted.is_empty()) as BOOL
        }
        None => fail(error::INVALID_HANDLE, FALSE),
    }
}

extern "win64" fn CheckTokenMembership(handle: u64, p: *const u8, member: *mut BOOL) -> BOOL {
    let w = if handle == 0 { Some(sec::effective(threads::current_id())) } else { token(handle) };
    let Some(t) = w.and_then(|w| sec::with(&w, |t| t.clone())) else {
        return fail(error::INVALID_HANDLE, FALSE);
    };
    // SAFETY: the program's SID.
    let Some(s) = (unsafe { sec::read_sid(p) }) else { return fail(ERROR_INVALID_SID, FALSE) };
    if member.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    // SAFETY: checked above.
    unsafe { member.write_unaligned(t.has(&s) as BOOL) };
    TRUE
}

/// What `GetTokenInformation` writes: a fixed part, then SIDs and lists
/// that the fixed part points at.
struct Answer {
    head: Vec<u8>,
    tail: Vec<u8>,
    /// Offsets in `head` that get the address of an offset in `tail`.
    fixups: Vec<(usize, usize)>,
}

impl Answer {
    fn new() -> Answer {
        Answer { head: Vec::new(), tail: Vec::new(), fixups: Vec::new() }
    }

    fn u32(&mut self, v: u32) {
        self.head.extend_from_slice(&v.to_le_bytes());
    }

    fn u64(&mut self, v: u64) {
        self.head.extend_from_slice(&v.to_le_bytes());
    }

    /// A pointer to `data`, kept after the fixed part (8-byte aligned).
    fn pointer(&mut self, data: &[u8]) {
        while !self.tail.len().is_multiple_of(8) {
            self.tail.push(0);
        }
        self.fixups.push((self.head.len(), self.tail.len()));
        self.u64(0);
        self.tail.extend_from_slice(data);
    }

    /// One `SID_AND_ATTRIBUTES`.
    fn group(&mut self, s: &[u8], attributes: u32) {
        self.pointer(s);
        self.u32(attributes);
        self.u32(0);
    }

    /// A `TOKEN_GROUPS`.
    fn groups(&mut self, list: &[(Sid, u32)]) {
        self.u32(list.len() as u32);
        self.u32(0);
        for (s, a) in list {
            self.group(s, *a);
        }
    }

    fn len(&self) -> usize {
        let head = (self.head.len() + 7) & !7;
        if self.tail.is_empty() { self.head.len() } else { head + self.tail.len() }
    }

    fn write(&self, out: *mut u8) {
        let head = (self.head.len() + 7) & !7;
        // SAFETY: the caller checked that `out` holds `len()` bytes.
        unsafe {
            core::ptr::copy_nonoverlapping(self.head.as_ptr(), out, self.head.len());
            core::ptr::copy_nonoverlapping(self.tail.as_ptr(), out.add(head), self.tail.len());
            for &(at, to) in &self.fixups {
                (out.add(at) as *mut u64).write_unaligned(out.add(head + to) as u64);
            }
        }
    }
}

/// A default DACL: all access for the user and for SYSTEM.
pub(super) fn default_dacl(t: &Token) -> Vec<u8> {
    let system = sec::sid(5, &[18]);
    let mut aces = Vec::new();
    for s in [&t.user.0, &system] {
        let size = 8 + s.len();
        aces.extend_from_slice(&[0, 0]); // ACCESS_ALLOWED_ACE_TYPE, no flags
        aces.extend_from_slice(&(size as u16).to_le_bytes());
        aces.extend_from_slice(&0x1000_0000u32.to_le_bytes()); // GENERIC_ALL
        aces.extend_from_slice(s);
    }
    let mut acl = alloc::vec![2, 0];
    acl.extend_from_slice(&((8 + aces.len()) as u16).to_le_bytes());
    acl.extend_from_slice(&2u16.to_le_bytes());
    acl.extend_from_slice(&0u16.to_le_bytes());
    acl.extend_from_slice(&aces);
    acl
}

/// The answer for information class `class`.
fn information(t: &Token, class: u32) -> Result<Answer, u32> {
    let mut a = Answer::new();
    match class {
        1 => a.group(&t.user.0, t.user.1),
        2 => a.groups(&t.groups),
        3 => {
            a.u32(t.privileges.len() as u32);
            for (luid, attr) in &t.privileges {
                a.u32(*luid);
                a.u32(0);
                a.u32(*attr);
            }
        }
        4 => a.pointer(&t.user.0),
        5 => a.pointer(&sec::primary_group()),
        6 => a.pointer(&default_dacl(t)),
        7 => {
            a.head.extend_from_slice(b"winrun\0\0");
            a.u64(0x3e7);
        }
        8 => a.u32(if t.primary { 1 } else { 2 }),
        9 if !t.primary => a.u32(t.level),
        9 => return Err(error::INVALID_PARAMETER),
        10 => {
            a.u64(t.id);
            a.u64(0x3e7a1);
            a.u64(i64::MAX as u64);
            a.u32(if t.primary { 1 } else { 2 });
            a.u32(t.level);
            a.u32(4096);
            a.u32(4096);
            a.u32(t.groups.len() as u32);
            a.u32(t.privileges.len() as u32);
            a.u64(t.id);
        }
        11 => a.groups(&t.restricted),
        12 => a.u32(1),
        18 => a.u32(1), // TokenElevationTypeDefault
        19 => return Err(ERROR_NO_SUCH_LOGON_SESSION),
        20 | 23 | 24 | 26 | 29 | 32 => a.u32(0),
        21 => a.u32((!t.restricted.is_empty() || t.integrity < sec::INTEGRITY_MEDIUM) as u32),
        25 => a.group(
            &sec::sid(16, &[t.integrity]),
            sec::GROUP_INTEGRITY | sec::GROUP_INTEGRITY_ENABLED,
        ),
        27 => a.u32(t.policy),
        28 => a.groups(&[(sec::logon_sid(), sec::GROUP_ENABLED_ALL | sec::GROUP_LOGON_ID)]),
        31 => a.u64(0),
        _ => return Err(error::INVALID_PARAMETER),
    }
    Ok(a)
}

pub(super) fn query(
    handle: u64,
    class: u32,
    out: *mut u8,
    len: u32,
    returned: *mut u32,
) -> Result<(), u32> {
    let t = copy_of(handle).ok_or(error::INVALID_HANDLE)?;
    let a = information(&t, class)?;
    store(returned, a.len() as u32);
    if out.is_null() || (len as usize) < a.len() {
        return Err(error::INSUFFICIENT_BUFFER);
    }
    a.write(out);
    Ok(())
}

extern "win64" fn GetTokenInformation(
    handle: u64,
    class: u32,
    out: *mut u8,
    len: u32,
    returned: *mut u32,
) -> BOOL {
    match query(handle, class, out, len, returned) {
        Ok(()) => {
            set_last_error(0);
            TRUE
        }
        Err(e) => fail(e, FALSE),
    }
}

pub(super) fn set(handle: u64, class: u32, info: *const u8, len: u32) -> Result<(), u32> {
    let w = token(handle).ok_or(error::INVALID_HANDLE)?;
    match class {
        // TokenIntegrityLevel: a TOKEN_MANDATORY_LABEL; only lower.
        25 if len >= 16 && !info.is_null() => {
            // SAFETY: the program's TOKEN_MANDATORY_LABEL and its SID.
            let s = unsafe { sec::read_sid((info as *const *const u8).read_unaligned()) }
                .ok_or(ERROR_INVALID_SID)?;
            let level = sec::rid(&s);
            sec::with(&w, |t| {
                if level > t.integrity {
                    return Err(ERROR_PRIVILEGE_NOT_HELD);
                }
                t.integrity = level;
                Ok(())
            })
            .unwrap_or(Err(error::INVALID_HANDLE))
        }
        // TokenDefaultDacl, TokenOwner, TokenPrimaryGroup: accepted and
        // not kept, as nothing checks them.
        4..=6 => Ok(()),
        12 | 27 => Err(ERROR_PRIVILEGE_NOT_HELD),
        _ => Err(error::INVALID_PARAMETER),
    }
}

extern "win64" fn SetTokenInformation(handle: u64, class: u32, info: *const u8, len: u32) -> BOOL {
    match set(handle, class, info, len) {
        Ok(()) => TRUE,
        Err(e) => fail(e, FALSE),
    }
}

/// The token a child started with `CreateProcessAsUser` gets, encoded.
pub(super) fn for_child(handle: u64) -> Option<String> {
    copy_of(handle).map(|t| t.encode())
}
