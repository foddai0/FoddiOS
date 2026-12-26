//! ADVAPI32.dll: security descriptors, ACLs and their SDDL text form, from
//! Microsoft's public documentation of `SECURITY_DESCRIPTOR`, `ACL`,
//! `ACE_HEADER`, `EXPLICIT_ACCESS_W`, the Security Descriptor Definition
//! Language and of each function (ADR-0133).
//!
//! winrun keeps no security descriptor per object: which program may use
//! what is decided by FoddiOS's own sandbox and by winrun's tokens
//! (ADR-0131). So `GetSecurityInfo` describes every object the same way
//! (owned by the user, all access for the user and SYSTEM, labelled with
//! the process's integrity level), and `SetSecurityInfo` checks the
//! descriptor it is given but keeps nothing. Event tracing (ETW) has no
//! sessions here: events are dropped, as Windows drops them when no
//! session listens.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::error;
use super::exports;
use super::kernel32::{LocalAlloc, fail, store};
use super::{utf16_to_string, wstr};
use crate::security::{self as sec, Sid, Token};
use crate::threads;
use alloc::string::String;
use alloc::vec::Vec;

type BOOL = i32;
const TRUE: BOOL = 1;
const FALSE: BOOL = 0;

exports! {
    AccessCheck, AddAccessAllowedAce, AddAccessAllowedAceEx, AddAccessDeniedAce,
    AddConditionalAce, AddMandatoryAce, BuildExplicitAccessWithNameW, BuildSecurityDescriptorW,
    BuildTrusteeWithSidW, ConvertSecurityDescriptorToStringSecurityDescriptorW,
    ConvertStringSecurityDescriptorToSecurityDescriptorW, DeregisterEventSource, EventActivityIdControl,
    EventEnabled, EventProviderEnabled, EventRegister, EventSetInformation, EventUnregister,
    EventWrite, EventWriteEx, EventWriteTransfer, GetAce, GetAclInformation,
    GetNamedSecurityInfoW, GetSecurityDescriptorControl, GetSecurityDescriptorDacl,
    GetSecurityDescriptorGroup, GetSecurityDescriptorLength, GetSecurityDescriptorOwner,
    GetSecurityDescriptorSacl, GetSecurityInfo, GetTraceEnableFlags, GetTraceEnableLevel,
    GetTraceLoggerHandle, ImpersonateAnonymousToken, InitializeAcl, InitializeSecurityDescriptor,
    IsValidAcl, IsValidSecurityDescriptor, MakeSelfRelativeSD, MapGenericMask,
    RegDisablePredefinedCache, RegNotifyChangeKeyValue, RegisterEventSourceA,
    RegisterEventSourceW, RegisterTraceGuidsW, ReportEventA, ReportEventW, SetEntriesInAclW,
    SetNamedSecurityInfoW, SetSecurityDescriptorDacl, SetSecurityDescriptorGroup,
    SetSecurityDescriptorOwner, SetSecurityDescriptorSacl, SetSecurityInfo, TraceEvent,
    UnregisterTraceGuids,
}

const ERROR_SUCCESS: u32 = 0;
const ERROR_INVALID_ACL: u32 = 1336;
const ERROR_INVALID_SID: u32 = 1337;
const ERROR_INVALID_SECURITY_DESCR: u32 = 1338;
const ERROR_ALLOTTED_SPACE_EXCEEDED: u32 = 1344;
const ERROR_NONE_MAPPED: u32 = 1332;
const ERROR_INVALID_DATATYPE: u32 = 1804;
const ERROR_CALL_NOT_IMPLEMENTED: u32 = 120;

// SECURITY_DESCRIPTOR_CONTROL bits.
const SE_OWNER_DEFAULTED: u16 = 0x0001;
const SE_GROUP_DEFAULTED: u16 = 0x0002;
const SE_DACL_PRESENT: u16 = 0x0004;
const SE_DACL_DEFAULTED: u16 = 0x0008;
const SE_SACL_PRESENT: u16 = 0x0010;
const SE_SACL_DEFAULTED: u16 = 0x0020;
const SE_DACL_AUTO_INHERITED: u16 = 0x0400;
const SE_SACL_AUTO_INHERITED: u16 = 0x0800;
const SE_DACL_PROTECTED: u16 = 0x1000;
const SE_SACL_PROTECTED: u16 = 0x2000;
const SE_SELF_RELATIVE: u16 = 0x8000;

// SECURITY_INFORMATION bits.
const OWNER_SECURITY_INFORMATION: u32 = 0x1;
const GROUP_SECURITY_INFORMATION: u32 = 0x2;
const DACL_SECURITY_INFORMATION: u32 = 0x4;
const SACL_SECURITY_INFORMATION: u32 = 0x8;
const LABEL_SECURITY_INFORMATION: u32 = 0x10;

// ACE types.
const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;
const ACCESS_DENIED_ACE_TYPE: u8 = 1;
const SYSTEM_MANDATORY_LABEL_ACE_TYPE: u8 = 0x11;

// ACE flags.
const OBJECT_INHERIT_ACE: u8 = 0x1;
const CONTAINER_INHERIT_ACE: u8 = 0x2;
const NO_PROPAGATE_INHERIT_ACE: u8 = 0x4;
const INHERIT_ONLY_ACE: u8 = 0x8;
const INHERITED_ACE: u8 = 0x10;

const ACL_REVISION: u8 = 2;
const ACL_REVISION_DS: u8 = 4;
const SDDL_REVISION_1: u32 = 1;

// Access masks.
const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const GENERIC_EXECUTE: u32 = 0x2000_0000;
const GENERIC_ALL: u32 = 0x1000_0000;
const DELETE: u32 = 0x1_0000;
const READ_CONTROL: u32 = 0x2_0000;
const WRITE_DAC: u32 = 0x4_0000;
const WRITE_OWNER: u32 = 0x8_0000;
const FILE_ALL_ACCESS: u32 = 0x1F_01FF;
const FILE_GENERIC_READ: u32 = 0x12_0089;
const FILE_GENERIC_WRITE: u32 = 0x12_0116;
const FILE_GENERIC_EXECUTE: u32 = 0x12_00A0;
const KEY_ALL_ACCESS: u32 = 0xF_003F;
const KEY_READ: u32 = 0x2_0019;
const KEY_WRITE: u32 = 0x2_0006;
const SYSTEM_MANDATORY_LABEL_NO_WRITE_UP: u32 = 0x1;
const SYSTEM_MANDATORY_LABEL_NO_READ_UP: u32 = 0x2;
const SYSTEM_MANDATORY_LABEL_NO_EXECUTE_UP: u32 = 0x4;

/// The size of an absolute SECURITY_DESCRIPTOR on x64.
const SD_ABSOLUTE: usize = 40;
/// The size of a self-relative one's header.
const SD_RELATIVE: usize = 20;

// ---- Reading program memory ---------------------------------------------

fn rd8(p: *const u8, at: usize) -> u8 {
    // SAFETY: callers pass structures the program owns, of at least `at + 1` bytes.
    unsafe { p.add(at).read() }
}

fn rd16(p: *const u8, at: usize) -> u16 {
    // SAFETY: as in `rd8`.
    unsafe { (p.add(at) as *const u16).read_unaligned() }
}

fn rd32(p: *const u8, at: usize) -> u32 {
    // SAFETY: as in `rd8`.
    unsafe { (p.add(at) as *const u32).read_unaligned() }
}

fn rd64(p: *const u8, at: usize) -> u64 {
    // SAFETY: as in `rd8`.
    unsafe { (p.add(at) as *const u64).read_unaligned() }
}

fn wr16(p: *mut u8, at: usize, v: u16) {
    // SAFETY: callers pass structures the program owns, of at least `at + 2` bytes.
    unsafe { (p.add(at) as *mut u16).write_unaligned(v) }
}

fn wr64(p: *mut u8, at: usize, v: u64) {
    // SAFETY: as in `wr16`.
    unsafe { (p.add(at) as *mut u64).write_unaligned(v) }
}

fn put<T>(out: *mut T, v: T) {
    if !out.is_null() {
        // SAFETY: the program passed room for the value.
        unsafe { out.write_unaligned(v) };
    }
}

/// A copy of the program's SID at `p`.
fn read_sid(p: *const u8) -> Option<Sid> {
    if p.is_null() {
        return None;
    }
    // SAFETY: the program passed a SID.
    unsafe { sec::read_sid(p) }
}

/// A copy of the program's ACL at `p` (its whole `AclSize` bytes).
fn read_acl(p: *const u8) -> Option<Vec<u8>> {
    if p.is_null() {
        return None;
    }
    let size = rd16(p, 2) as usize;
    if size < 8 {
        return None;
    }
    // SAFETY: an ACL is `AclSize` bytes long.
    let acl = unsafe { core::slice::from_raw_parts(p, size) }.to_vec();
    valid_acl(&acl).then_some(acl)
}

/// Copies `data` into a fresh LocalAlloc block.
fn local(data: &[u8]) -> *mut u8 {
    let p = LocalAlloc(0, data.len().max(1));
    if !p.is_null() {
        // SAFETY: a fresh block of at least `data.len()` bytes.
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len()) };
    }
    p
}

// ---- ACLs -------------------------------------------------------------------

/// An ACE: its type, flags, access mask and SID (the kinds this module
/// builds; others are kept as raw bytes when copied).
struct Ace {
    kind: u8,
    flags: u8,
    mask: u32,
    sid: Sid,
}

impl Ace {
    fn bytes(&self) -> Vec<u8> {
        let size = 8 + self.sid.len();
        let mut b = Vec::with_capacity(size);
        b.push(self.kind);
        b.push(self.flags);
        b.extend_from_slice(&(size as u16).to_le_bytes());
        b.extend_from_slice(&self.mask.to_le_bytes());
        b.extend_from_slice(&self.sid);
        b
    }
}

/// An ACL with `aces` (each already in its binary form).
fn make_acl(revision: u8, aces: &[Vec<u8>]) -> Vec<u8> {
    let size = 8 + aces.iter().map(Vec::len).sum::<usize>();
    let mut acl = Vec::with_capacity(size);
    acl.extend_from_slice(&[revision, 0]);
    acl.extend_from_slice(&(size as u16).to_le_bytes());
    acl.extend_from_slice(&(aces.len() as u16).to_le_bytes());
    acl.extend_from_slice(&[0, 0]);
    for a in aces {
        acl.extend_from_slice(a);
    }
    acl
}

/// The ACEs of a valid ACL, each as its bytes.
fn aces_of(acl: &[u8]) -> Vec<Vec<u8>> {
    let count = u16::from_le_bytes([acl[4], acl[5]]) as usize;
    let mut out = Vec::with_capacity(count);
    let mut at = 8;
    for _ in 0..count {
        let size = u16::from_le_bytes([acl[at + 2], acl[at + 3]]) as usize;
        out.push(acl[at..at + size].to_vec());
        at += size;
    }
    out
}

/// Whether `acl` is well formed: a known revision and ACEs that fit.
fn valid_acl(acl: &[u8]) -> bool {
    if acl.len() < 8 || !(ACL_REVISION..=ACL_REVISION_DS).contains(&acl[0]) {
        return false;
    }
    let size = u16::from_le_bytes([acl[2], acl[3]]) as usize;
    let count = u16::from_le_bytes([acl[4], acl[5]]) as usize;
    if size > acl.len() {
        return false;
    }
    let mut at = 8;
    for _ in 0..count {
        if at + 4 > size {
            return false;
        }
        let ace = u16::from_le_bytes([acl[at + 2], acl[at + 3]]) as usize;
        if ace < 4 || at + ace > size {
            return false;
        }
        at += ace;
    }
    true
}

/// The bytes an ACL at `p` uses for its ACEs, after the header.
fn acl_used(p: *const u8) -> usize {
    let count = rd16(p, 4) as usize;
    let mut at = 8;
    for _ in 0..count {
        at += rd16(p, at + 2) as usize;
    }
    at
}

extern "win64" fn InitializeAcl(acl: *mut u8, size: u32, revision: u32) -> BOOL {
    if acl.is_null()
        || size < 8
        || !(ACL_REVISION as u32..=ACL_REVISION_DS as u32).contains(&revision)
    {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    // SAFETY: the program's buffer of `size` bytes, at least 8.
    unsafe {
        acl.write(revision as u8);
        acl.add(1).write(0);
    }
    wr16(acl, 2, (size & !3).min(0xFFFF) as u16);
    wr16(acl, 4, 0);
    wr16(acl, 6, 0);
    TRUE
}

extern "win64" fn IsValidAcl(acl: *const u8) -> BOOL {
    BOOL::from(read_acl(acl).is_some())
}

extern "win64" fn GetAce(acl: *const u8, index: u32, out: *mut *mut u8) -> BOOL {
    if acl.is_null() || index >= rd16(acl, 4) as u32 {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    let mut at = 8;
    for _ in 0..index {
        at += rd16(acl, at + 2) as usize;
    }
    // SAFETY: the ACE lies in the program's ACL.
    put(out, unsafe { acl.add(at) } as *mut u8);
    TRUE
}

const ACL_REVISION_INFORMATION: u32 = 1;
const ACL_SIZE_INFORMATION: u32 = 2;

extern "win64" fn GetAclInformation(acl: *const u8, out: *mut u32, len: u32, class: u32) -> BOOL {
    if acl.is_null() || out.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    match class {
        ACL_REVISION_INFORMATION if len >= 4 => store(out, rd8(acl, 0) as u32),
        ACL_SIZE_INFORMATION if len >= 12 => {
            let used = acl_used(acl) as u32;
            let size = rd16(acl, 2) as u32;
            // SAFETY: the program passed 12 bytes (checked).
            unsafe {
                out.write_unaligned(rd16(acl, 4) as u32);
                out.add(1).write_unaligned(used);
                out.add(2).write_unaligned(size.saturating_sub(used));
            }
        }
        ACL_REVISION_INFORMATION | ACL_SIZE_INFORMATION => {
            return fail(error::INSUFFICIENT_BUFFER, FALSE);
        }
        _ => return fail(error::INVALID_PARAMETER, FALSE),
    }
    TRUE
}

/// Appends an ACE to the program's ACL, if it has room.
fn append(acl: *mut u8, revision: u32, ace: Ace) -> BOOL {
    if acl.is_null() || revision < ACL_REVISION as u32 {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    let bytes = ace.bytes();
    let used = acl_used(acl);
    if used + bytes.len() > rd16(acl, 2) as usize {
        return fail(ERROR_ALLOTTED_SPACE_EXCEEDED, FALSE);
    }
    // SAFETY: the ACE fits in the program's ACL (checked above).
    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), acl.add(used), bytes.len()) };
    wr16(acl, 4, rd16(acl, 4) + 1);
    if (revision as u8) > rd8(acl, 0) {
        // SAFETY: the ACL's first byte.
        unsafe { acl.write(revision as u8) };
    }
    TRUE
}

fn sid_or_fail(sid: *const u8) -> Result<Sid, BOOL> {
    read_sid(sid).ok_or_else(|| fail(ERROR_INVALID_SID, FALSE))
}

extern "win64" fn AddAccessAllowedAce(
    acl: *mut u8,
    revision: u32,
    mask: u32,
    sid: *const u8,
) -> BOOL {
    AddAccessAllowedAceEx(acl, revision, 0, mask, sid)
}

extern "win64" fn AddAccessAllowedAceEx(
    acl: *mut u8,
    revision: u32,
    flags: u32,
    mask: u32,
    sid: *const u8,
) -> BOOL {
    match sid_or_fail(sid) {
        Ok(sid) => append(
            acl,
            revision,
            Ace { kind: ACCESS_ALLOWED_ACE_TYPE, flags: flags as u8, mask, sid },
        ),
        Err(e) => e,
    }
}

extern "win64" fn AddAccessDeniedAce(
    acl: *mut u8,
    revision: u32,
    mask: u32,
    sid: *const u8,
) -> BOOL {
    match sid_or_fail(sid) {
        Ok(sid) => append(acl, revision, Ace { kind: ACCESS_DENIED_ACE_TYPE, flags: 0, mask, sid }),
        Err(e) => e,
    }
}

extern "win64" fn AddMandatoryAce(
    acl: *mut u8,
    revision: u32,
    flags: u32,
    policy: u32,
    sid: *const u8,
) -> BOOL {
    match sid_or_fail(sid) {
        Ok(sid) => append(
            acl,
            revision,
            Ace { kind: SYSTEM_MANDATORY_LABEL_ACE_TYPE, flags: flags as u8, mask: policy, sid },
        ),
        Err(e) => e,
    }
}

/// Conditional ACEs (claims expressions) are not kept by winrun.
extern "win64" fn AddConditionalAce(
    _acl: *mut u8,
    _revision: u32,
    _flags: u32,
    _kind: u8,
    _mask: u32,
    _sid: *const u8,
    _condition: *const u16,
    _length: *mut u32,
) -> BOOL {
    fail(error::NOT_SUPPORTED, FALSE)
}

extern "win64" fn MapGenericMask(mask: *mut u32, mapping: *const u32) {
    if mask.is_null() || mapping.is_null() {
        return;
    }
    // SAFETY: the program's mask and its GENERIC_MAPPING (four masks).
    unsafe {
        let mut m = mask.read_unaligned();
        for (i, bit) in
            [GENERIC_READ, GENERIC_WRITE, GENERIC_EXECUTE, GENERIC_ALL].into_iter().enumerate()
        {
            if m & bit != 0 {
                m |= mapping.add(i).read_unaligned();
            }
        }
        mask.write_unaligned(m & !(GENERIC_READ | GENERIC_WRITE | GENERIC_EXECUTE | GENERIC_ALL));
    }
}

// ---- Security descriptors -----------------------------------------------

/// The parts of a security descriptor, owned.
#[derive(Default)]
struct Descriptor {
    control: u16,
    owner: Option<Sid>,
    group: Option<Sid>,
    sacl: Option<Vec<u8>>,
    dacl: Option<Vec<u8>>,
}

impl Descriptor {
    /// Its self-relative form.
    fn relative(&self) -> Vec<u8> {
        let mut out = alloc::vec![0u8; SD_RELATIVE];
        out[0] = 1;
        let mut control = self.control | SE_SELF_RELATIVE;
        control &= !(SE_DACL_PRESENT | SE_SACL_PRESENT);
        let mut offsets = [0u32; 4];
        for (i, part) in [&self.owner, &self.group, &self.sacl, &self.dacl].into_iter().enumerate()
        {
            if let Some(bytes) = part {
                offsets[i] = out.len() as u32;
                out.extend_from_slice(bytes);
            }
        }
        if self.sacl.is_some() {
            control |= SE_SACL_PRESENT;
        }
        if self.dacl.is_some() {
            control |= SE_DACL_PRESENT;
        }
        out[2..4].copy_from_slice(&control.to_le_bytes());
        for (i, o) in offsets.iter().enumerate() {
            out[4 + 4 * i..8 + 4 * i].copy_from_slice(&o.to_le_bytes());
        }
        out
    }

    /// Reads the program's descriptor, absolute or self-relative.
    fn read(sd: *const u8) -> Option<Descriptor> {
        if sd.is_null() || rd8(sd, 0) != 1 {
            return None;
        }
        let control = rd16(sd, 2);
        let part = |i: usize| -> *const u8 {
            if control & SE_SELF_RELATIVE != 0 {
                let off = rd32(sd, 4 + 4 * i) as usize;
                // SAFETY: the offset lies inside the program's descriptor.
                if off == 0 { core::ptr::null() } else { unsafe { sd.add(off) } }
            } else {
                rd64(sd, 8 + 8 * i) as *const u8
            }
        };
        let owner = part(0);
        let group = part(1);
        let sacl = part(2);
        let dacl = part(3);
        let present = |bit: u16, p: *const u8| control & bit != 0 && !p.is_null();
        Some(Descriptor {
            control: control & !SE_SELF_RELATIVE,
            owner: if owner.is_null() { None } else { Some(read_sid(owner)?) },
            group: if group.is_null() { None } else { Some(read_sid(group)?) },
            sacl: if present(SE_SACL_PRESENT, sacl) { Some(read_acl(sacl)?) } else { None },
            dacl: if present(SE_DACL_PRESENT, dacl) { Some(read_acl(dacl)?) } else { None },
        })
    }
}

/// The token whose identity describes this process's objects.
fn token() -> Token {
    let w = sec::effective(threads::current_id());
    sec::with(&w, |t| t.clone()).unwrap_or_else(Token::standard)
}

/// The descriptor every object has in winrun (see the module comment),
/// with the parts `info` asks for.
fn object_descriptor(info: u32) -> Descriptor {
    let t = token();
    let mut d = Descriptor::default();
    if info & OWNER_SECURITY_INFORMATION != 0 {
        d.owner = Some(t.user.0.clone());
    }
    if info & GROUP_SECURITY_INFORMATION != 0 {
        d.group = Some(sec::primary_group());
    }
    if info & DACL_SECURITY_INFORMATION != 0 {
        d.dacl = Some(super::advsec::default_dacl(&t));
    }
    if info & (LABEL_SECURITY_INFORMATION | SACL_SECURITY_INFORMATION) != 0 {
        let label = Ace {
            kind: SYSTEM_MANDATORY_LABEL_ACE_TYPE,
            flags: 0,
            mask: SYSTEM_MANDATORY_LABEL_NO_WRITE_UP,
            sid: sec::sid(16, &[t.integrity]),
        };
        d.sacl = Some(make_acl(ACL_REVISION, &[label.bytes()]));
    }
    d
}

/// Hands a descriptor to the program as one LocalAlloc block, with the
/// pointers to its parts.
fn give(
    d: &Descriptor,
    owner: *mut u64,
    group: *mut u64,
    dacl: *mut u64,
    sacl: *mut u64,
    sd: *mut u64,
) -> u32 {
    let bytes = d.relative();
    let block = local(&bytes);
    if block.is_null() {
        return error::NOT_ENOUGH_MEMORY;
    }
    let at = |i: usize| -> u64 {
        let off = u32::from_le_bytes(bytes[4 + 4 * i..8 + 4 * i].try_into().expect("4 bytes"));
        if off == 0 { 0 } else { block as u64 + off as u64 }
    };
    put(owner, at(0));
    put(group, at(1));
    put(sacl, at(2));
    put(dacl, at(3));
    if sd.is_null() {
        // Windows requires the descriptor's pointer when it returns parts;
        // without it the block would be lost, so it is refused.
        if [owner, group, dacl, sacl].iter().any(|p| !p.is_null()) {
            super::kernel32::LocalFree(block);
            return error::INVALID_PARAMETER;
        }
        super::kernel32::LocalFree(block);
    } else {
        put(sd, block as u64);
    }
    ERROR_SUCCESS
}

#[allow(clippy::too_many_arguments)]
extern "win64" fn GetSecurityInfo(
    handle: u64,
    _kind: u32,
    info: u32,
    owner: *mut u64,
    group: *mut u64,
    dacl: *mut u64,
    sacl: *mut u64,
    sd: *mut u64,
) -> u32 {
    let pseudo = handle >= (-6i64) as u64;
    if handle == 0 || (!pseudo && crate::files::get(handle).is_none()) {
        return error::INVALID_HANDLE;
    }
    give(&object_descriptor(info), owner, group, dacl, sacl, sd)
}

#[allow(clippy::too_many_arguments)]
extern "win64" fn GetNamedSecurityInfoW(
    name: *const u16,
    _kind: u32,
    info: u32,
    owner: *mut u64,
    group: *mut u64,
    dacl: *mut u64,
    sacl: *mut u64,
    sd: *mut u64,
) -> u32 {
    if name.is_null() {
        return error::INVALID_PARAMETER;
    }
    give(&object_descriptor(info), owner, group, dacl, sacl, sd)
}

/// Checks the parts it is given; winrun keeps none (see the module comment).
fn check_parts(owner: *const u8, group: *const u8, dacl: *const u8, sacl: *const u8) -> u32 {
    let sid_ok = |p: *const u8| p.is_null() || read_sid(p).is_some();
    let acl_ok = |p: *const u8| p.is_null() || read_acl(p).is_some();
    if !sid_ok(owner) || !sid_ok(group) {
        return ERROR_INVALID_SID;
    }
    if !acl_ok(dacl) || !acl_ok(sacl) {
        return ERROR_INVALID_ACL;
    }
    ERROR_SUCCESS
}

extern "win64" fn SetSecurityInfo(
    handle: u64,
    _kind: u32,
    _info: u32,
    owner: *const u8,
    group: *const u8,
    dacl: *const u8,
    sacl: *const u8,
) -> u32 {
    let pseudo = handle >= (-6i64) as u64;
    if handle == 0 || (!pseudo && crate::files::get(handle).is_none()) {
        return error::INVALID_HANDLE;
    }
    check_parts(owner, group, dacl, sacl)
}

#[allow(clippy::too_many_arguments)]
extern "win64" fn SetNamedSecurityInfoW(
    name: *const u16,
    _kind: u32,
    _info: u32,
    owner: *const u8,
    group: *const u8,
    dacl: *const u8,
    sacl: *const u8,
) -> u32 {
    if name.is_null() {
        return error::INVALID_PARAMETER;
    }
    check_parts(owner, group, dacl, sacl)
}

extern "win64" fn InitializeSecurityDescriptor(sd: *mut u8, revision: u32) -> BOOL {
    if sd.is_null() || revision != 1 {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    // SAFETY: the program's SECURITY_DESCRIPTOR (40 bytes on x64).
    unsafe { core::ptr::write_bytes(sd, 0, SD_ABSOLUTE) };
    // SAFETY: as above.
    unsafe { sd.write(1) };
    TRUE
}

extern "win64" fn IsValidSecurityDescriptor(sd: *const u8) -> BOOL {
    BOOL::from(Descriptor::read(sd).is_some())
}

extern "win64" fn GetSecurityDescriptorLength(sd: *const u8) -> u32 {
    Descriptor::read(sd).map_or(0, |d| d.relative().len() as u32)
}

extern "win64" fn GetSecurityDescriptorControl(
    sd: *const u8,
    control: *mut u16,
    revision: *mut u32,
) -> BOOL {
    if sd.is_null() {
        return fail(ERROR_INVALID_SECURITY_DESCR, FALSE);
    }
    put(control, rd16(sd, 2));
    put(revision, rd8(sd, 0) as u32);
    TRUE
}

/// The address of part `i` (owner, group, SACL, DACL) of the program's
/// descriptor, or 0.
fn part_at(sd: *const u8, i: usize) -> u64 {
    if rd16(sd, 2) & SE_SELF_RELATIVE != 0 {
        let off = rd32(sd, 4 + 4 * i);
        if off == 0 { 0 } else { sd as u64 + off as u64 }
    } else {
        rd64(sd, 8 + 8 * i)
    }
}

fn get_acl(
    sd: *const u8,
    i: usize,
    bit: u16,
    defaulted_bit: u16,
    present: *mut BOOL,
    acl: *mut u64,
    defaulted: *mut BOOL,
) -> BOOL {
    if sd.is_null() || rd8(sd, 0) != 1 {
        return fail(ERROR_INVALID_SECURITY_DESCR, FALSE);
    }
    let control = rd16(sd, 2);
    let is = control & bit != 0;
    put(present, BOOL::from(is));
    if is {
        put(acl, part_at(sd, i));
        put(defaulted, BOOL::from(control & defaulted_bit != 0));
    }
    TRUE
}

extern "win64" fn GetSecurityDescriptorDacl(
    sd: *const u8,
    present: *mut BOOL,
    acl: *mut u64,
    defaulted: *mut BOOL,
) -> BOOL {
    get_acl(sd, 3, SE_DACL_PRESENT, SE_DACL_DEFAULTED, present, acl, defaulted)
}

extern "win64" fn GetSecurityDescriptorSacl(
    sd: *const u8,
    present: *mut BOOL,
    acl: *mut u64,
    defaulted: *mut BOOL,
) -> BOOL {
    get_acl(sd, 2, SE_SACL_PRESENT, SE_SACL_DEFAULTED, present, acl, defaulted)
}

fn get_sid(
    sd: *const u8,
    i: usize,
    defaulted_bit: u16,
    sid: *mut u64,
    defaulted: *mut BOOL,
) -> BOOL {
    if sd.is_null() || rd8(sd, 0) != 1 {
        return fail(ERROR_INVALID_SECURITY_DESCR, FALSE);
    }
    put(sid, part_at(sd, i));
    put(defaulted, BOOL::from(rd16(sd, 2) & defaulted_bit != 0));
    TRUE
}

extern "win64" fn GetSecurityDescriptorOwner(
    sd: *const u8,
    sid: *mut u64,
    defaulted: *mut BOOL,
) -> BOOL {
    get_sid(sd, 0, SE_OWNER_DEFAULTED, sid, defaulted)
}

extern "win64" fn GetSecurityDescriptorGroup(
    sd: *const u8,
    sid: *mut u64,
    defaulted: *mut BOOL,
) -> BOOL {
    get_sid(sd, 1, SE_GROUP_DEFAULTED, sid, defaulted)
}

/// Sets part `i` of an absolute descriptor; a self-relative one cannot
/// change.
fn set_part(sd: *mut u8, i: usize, value: u64, set: u16, clear: u16) -> BOOL {
    if sd.is_null() || rd8(sd, 0) != 1 || rd16(sd, 2) & SE_SELF_RELATIVE != 0 {
        return fail(ERROR_INVALID_SECURITY_DESCR, FALSE);
    }
    wr64(sd, 8 + 8 * i, value);
    wr16(sd, 2, (rd16(sd, 2) & !clear) | set);
    TRUE
}

extern "win64" fn SetSecurityDescriptorDacl(
    sd: *mut u8,
    present: BOOL,
    acl: u64,
    defaulted: BOOL,
) -> BOOL {
    let set = if present != 0 { SE_DACL_PRESENT } else { 0 }
        | if defaulted != 0 { SE_DACL_DEFAULTED } else { 0 };
    set_part(sd, 3, if present != 0 { acl } else { 0 }, set, SE_DACL_PRESENT | SE_DACL_DEFAULTED)
}

extern "win64" fn SetSecurityDescriptorSacl(
    sd: *mut u8,
    present: BOOL,
    acl: u64,
    defaulted: BOOL,
) -> BOOL {
    let set = if present != 0 { SE_SACL_PRESENT } else { 0 }
        | if defaulted != 0 { SE_SACL_DEFAULTED } else { 0 };
    set_part(sd, 2, if present != 0 { acl } else { 0 }, set, SE_SACL_PRESENT | SE_SACL_DEFAULTED)
}

extern "win64" fn SetSecurityDescriptorOwner(sd: *mut u8, sid: u64, defaulted: BOOL) -> BOOL {
    set_part(sd, 0, sid, if defaulted != 0 { SE_OWNER_DEFAULTED } else { 0 }, SE_OWNER_DEFAULTED)
}

extern "win64" fn SetSecurityDescriptorGroup(sd: *mut u8, sid: u64, defaulted: BOOL) -> BOOL {
    set_part(sd, 1, sid, if defaulted != 0 { SE_GROUP_DEFAULTED } else { 0 }, SE_GROUP_DEFAULTED)
}

extern "win64" fn MakeSelfRelativeSD(sd: *const u8, out: *mut u8, size: *mut u32) -> BOOL {
    let Some(d) = Descriptor::read(sd) else { return fail(ERROR_INVALID_SECURITY_DESCR, FALSE) };
    let bytes = d.relative();
    if size.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    // SAFETY: the program's size.
    let room = unsafe { size.read_unaligned() } as usize;
    store(size, bytes.len() as u32);
    if out.is_null() || room < bytes.len() {
        return fail(error::INSUFFICIENT_BUFFER, FALSE);
    }
    // SAFETY: the program's buffer of `room` bytes, enough (checked).
    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len()) };
    TRUE
}

/// `BuildSecurityDescriptorW`: a new self-relative descriptor from `old`
/// (if any), with the owner and group trustees given and its DACL changed
/// by the access entries, as `SetEntriesInAcl` changes an ACL. Audit
/// entries (the SACL) are not provided. The result is freed with
/// `LocalFree`.
#[allow(clippy::too_many_arguments)]
extern "win64" fn BuildSecurityDescriptorW(
    owner: u64,
    group: u64,
    access_count: u32,
    access: u64,
    audit_count: u32,
    _audit: u64,
    old: u64,
    size: *mut u32,
    out: *mut u64,
) -> u32 {
    if out.is_null() || size.is_null() || (access_count != 0 && access == 0) {
        return error::INVALID_PARAMETER;
    }
    if audit_count != 0 {
        return ERROR_CALL_NOT_IMPLEMENTED;
    }
    let mut d = if old == 0 {
        Descriptor::default()
    } else {
        match Descriptor::read(old as *const u8) {
            Some(d) => d,
            None => return ERROR_INVALID_SECURITY_DESCR,
        }
    };
    // TRUSTEE_W: TrusteeForm at 12, ptstrName at 24.
    for (trustee, part) in [(owner, &mut d.owner), (group, &mut d.group)] {
        if trustee != 0 {
            let t = trustee as *const u8;
            match trustee_sid(rd32(t, 12), rd64(t, 24)) {
                Some(sid) => *part = Some(sid),
                None => return ERROR_NONE_MAPPED,
            }
        }
    }
    if access_count != 0 || d.dacl.is_none() {
        match entries_acl(access_count, access as *const u8, d.dacl.as_deref()) {
            Ok(acl) => d.dacl = Some(acl),
            Err(e) => return e,
        }
    }
    let bytes = d.relative();
    let block = local(&bytes);
    if block.is_null() {
        return error::NOT_ENOUGH_MEMORY;
    }
    put(size, bytes.len() as u32);
    put(out, block as u64);
    ERROR_SUCCESS
}

/// Access checks against a descriptor are not made by winrun (FoddiOS's
/// sandbox decides access): refused, so a program does not trust a
/// made-up answer.
#[allow(clippy::too_many_arguments)]
extern "win64" fn AccessCheck(
    _sd: u64,
    _token: u64,
    _desired: u32,
    _mapping: u64,
    _privileges: u64,
    _privileges_len: *mut u32,
    _granted: *mut u32,
    _status: *mut BOOL,
) -> BOOL {
    fail(ERROR_CALL_NOT_IMPLEMENTED, FALSE)
}

extern "win64" fn ImpersonateAnonymousToken(_thread: u64) -> BOOL {
    fail(error::NOT_SUPPORTED, FALSE)
}

// ---- EXPLICIT_ACCESS_W and trustees -------------------------------------

// EXPLICIT_ACCESS_W on x64: grfAccessPermissions (0), grfAccessMode (4),
// grfInheritance (8), then a TRUSTEE_W at 16: pMultipleTrustee (16),
// MultipleTrusteeOperation (24), TrusteeForm (28), TrusteeType (32),
// ptstrName (40); 48 bytes in all.
const EXPLICIT_ACCESS_SIZE: usize = 48;
const TRUSTEE_IS_SID: u32 = 0;
const TRUSTEE_IS_NAME: u32 = 1;
const GRANT_ACCESS: u32 = 1;
const SET_ACCESS: u32 = 2;
const DENY_ACCESS: u32 = 3;
const REVOKE_ACCESS: u32 = 4;

extern "win64" fn BuildTrusteeWithSidW(trustee: *mut u8, sid: u64) {
    if trustee.is_null() {
        return;
    }
    wr64(trustee, 0, 0);
    // SAFETY: the program's TRUSTEE_W (32 bytes).
    unsafe {
        (trustee.add(8) as *mut u32).write_unaligned(0); // NO_MULTIPLE_TRUSTEE
        (trustee.add(12) as *mut u32).write_unaligned(TRUSTEE_IS_SID);
        (trustee.add(16) as *mut u32).write_unaligned(0); // TRUSTEE_IS_UNKNOWN
    }
    wr64(trustee, 24, sid);
}

extern "win64" fn BuildExplicitAccessWithNameW(
    access: *mut u8,
    name: u64,
    permissions: u32,
    mode: u32,
    inheritance: u32,
) {
    if access.is_null() {
        return;
    }
    // SAFETY: the program's EXPLICIT_ACCESS_W (48 bytes).
    unsafe {
        core::ptr::write_bytes(access, 0, EXPLICIT_ACCESS_SIZE);
        (access as *mut u32).write_unaligned(permissions);
        (access.add(4) as *mut u32).write_unaligned(mode);
        (access.add(8) as *mut u32).write_unaligned(inheritance);
        (access.add(28) as *mut u32).write_unaligned(TRUSTEE_IS_NAME);
    }
    wr64(access, 40, name);
}

/// The SID a trustee names: a SID, or one of the names winrun knows.
fn trustee_sid(form: u32, name: u64) -> Option<Sid> {
    match form {
        TRUSTEE_IS_SID => read_sid(name as *const u8),
        TRUSTEE_IS_NAME if name != 0 => {
            // SAFETY: a NUL-terminated name.
            let text = utf16_to_string(unsafe { wstr(name as *const u16) });
            match text.as_str() {
                "CURRENT_USER" => Some(token().user.0),
                "Everyone" => Some(sec::sid(1, &[0])),
                "SYSTEM" => Some(sec::sid(5, &[18])),
                _ => sec::parse(&text),
            }
        }
        _ => None,
    }
}

extern "win64" fn SetEntriesInAclW(
    count: u32,
    entries: *const u8,
    old: *const u8,
    out: *mut u64,
) -> u32 {
    if out.is_null() || (count != 0 && entries.is_null()) {
        return error::INVALID_PARAMETER;
    }
    let old_acl = if old.is_null() {
        None
    } else {
        match read_acl(old) {
            Some(acl) => Some(acl),
            None => return ERROR_INVALID_ACL,
        }
    };
    let acl = match entries_acl(count, entries, old_acl.as_deref()) {
        Ok(acl) => acl,
        Err(e) => return e,
    };
    let block = local(&acl);
    if block.is_null() {
        return error::NOT_ENOUGH_MEMORY;
    }
    put(out, block as u64);
    ERROR_SUCCESS
}

/// The ACL of `old` (if any) changed by `count` EXPLICIT_ACCESS entries,
/// as `SetEntriesInAcl` makes it.
fn entries_acl(count: u32, entries: *const u8, old: Option<&[u8]>) -> Result<Vec<u8>, u32> {
    let old_aces = old.map(aces_of).unwrap_or_default();
    let mut denied = Vec::new();
    let mut allowed = Vec::new();
    let mut drop: Vec<Sid> = Vec::new();
    for i in 0..count as usize {
        // SAFETY: the program's array of `count` entries.
        let e = unsafe { entries.add(i * EXPLICIT_ACCESS_SIZE) };
        let (mask, mode, inherit) = (rd32(e, 0), rd32(e, 4), rd32(e, 8));
        let Some(sid) = trustee_sid(rd32(e, 28), rd64(e, 40)) else {
            return Err(ERROR_NONE_MAPPED);
        };
        let flags = (inherit as u8)
            & (OBJECT_INHERIT_ACE
                | CONTAINER_INHERIT_ACE
                | NO_PROPAGATE_INHERIT_ACE
                | INHERIT_ONLY_ACE);
        match mode {
            GRANT_ACCESS => {
                allowed.push(Ace { kind: ACCESS_ALLOWED_ACE_TYPE, flags, mask, sid }.bytes())
            }
            SET_ACCESS => {
                drop.push(sid.clone());
                allowed.push(Ace { kind: ACCESS_ALLOWED_ACE_TYPE, flags, mask, sid }.bytes());
            }
            DENY_ACCESS => {
                denied.push(Ace { kind: ACCESS_DENIED_ACE_TYPE, flags, mask, sid }.bytes())
            }
            REVOKE_ACCESS => drop.push(sid),
            _ => return Err(error::INVALID_PARAMETER),
        }
    }
    // Denials first, then the old entries not replaced, then grants.
    let mut aces = denied;
    for a in old_aces {
        let kind = a[0];
        let sid = &a[8.min(a.len())..];
        let replaced = matches!(kind, ACCESS_ALLOWED_ACE_TYPE | ACCESS_DENIED_ACE_TYPE)
            && drop.iter().any(|d| d.as_slice() == sid);
        if !replaced {
            aces.push(a);
        }
    }
    aces.extend(allowed);
    Ok(make_acl(ACL_REVISION, &aces))
}

// ---- SDDL ---------------------------------------------------------------------

/// The access-right codes of SDDL.
const RIGHTS: &[(&str, u32)] = &[
    ("GA", GENERIC_ALL),
    ("GR", GENERIC_READ),
    ("GW", GENERIC_WRITE),
    ("GX", GENERIC_EXECUTE),
    ("RC", READ_CONTROL),
    ("SD", DELETE),
    ("WD", WRITE_DAC),
    ("WO", WRITE_OWNER),
    ("FA", FILE_ALL_ACCESS),
    ("FR", FILE_GENERIC_READ),
    ("FW", FILE_GENERIC_WRITE),
    ("FX", FILE_GENERIC_EXECUTE),
    ("KA", KEY_ALL_ACCESS),
    ("KR", KEY_READ),
    ("KW", KEY_WRITE),
    ("KX", KEY_READ),
    ("NW", SYSTEM_MANDATORY_LABEL_NO_WRITE_UP),
    ("NR", SYSTEM_MANDATORY_LABEL_NO_READ_UP),
    ("NX", SYSTEM_MANDATORY_LABEL_NO_EXECUTE_UP),
];

const ACE_FLAGS: &[(&str, u8)] = &[
    ("CI", CONTAINER_INHERIT_ACE),
    ("OI", OBJECT_INHERIT_ACE),
    ("NP", NO_PROPAGATE_INHERIT_ACE),
    ("IO", INHERIT_ONLY_ACE),
    ("ID", INHERITED_ACE),
];

const ACE_TYPES: &[(&str, u8)] = &[
    ("A", ACCESS_ALLOWED_ACE_TYPE),
    ("D", ACCESS_DENIED_ACE_TYPE),
    ("ML", SYSTEM_MANDATORY_LABEL_ACE_TYPE),
];

/// A SID in SDDL: an alias (with OW and CO for the user) or "S-1-...".
fn sddl_sid(text: &str) -> Option<Sid> {
    match text {
        "OW" | "CO" => Some(token().user.0),
        _ => sec::parse(text),
    }
}

/// Splits `text` into codes of two letters.
fn pairs(text: &str) -> Option<Vec<&str>> {
    if !text.len().is_multiple_of(2) || !text.is_ascii() {
        return None;
    }
    Some((0..text.len()).step_by(2).map(|i| &text[i..i + 2]).collect())
}

/// One ACE: "type;flags;rights;object;inherited object;sid".
fn sddl_ace(text: &str) -> Option<Vec<u8>> {
    let f: Vec<&str> = text.split(';').collect();
    if f.len() != 6 || !f[3].is_empty() || !f[4].is_empty() {
        return None;
    }
    let kind = ACE_TYPES.iter().find(|(n, _)| *n == f[0])?.1;
    let mut flags = 0;
    for p in pairs(f[1])? {
        flags |= ACE_FLAGS.iter().find(|(n, _)| *n == p)?.1;
    }
    let mask = if let Some(hex) = f[2].strip_prefix("0x").or_else(|| f[2].strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).ok()?
    } else {
        let mut m = 0;
        for p in pairs(f[2])? {
            m |= RIGHTS.iter().find(|(n, _)| *n == p)?.1;
        }
        m
    };
    Some(Ace { kind, flags, mask, sid: sddl_sid(f[5])? }.bytes())
}

/// An ACL part: its flags ("P", "AI", "AR") then "(ace)(ace)...".
fn sddl_acl(text: &str) -> Option<(u16, Vec<u8>)> {
    let start = text.find('(').unwrap_or(text.len());
    let (flags, mut rest) = text.split_at(start);
    let mut control = 0;
    let mut f = flags;
    while !f.is_empty() {
        if let Some(r) = f.strip_prefix("P") {
            control |= SE_DACL_PROTECTED;
            f = r;
        } else if let Some(r) = f.strip_prefix("AI") {
            control |= SE_DACL_AUTO_INHERITED;
            f = r;
        } else {
            f = f.strip_prefix("AR")?;
        }
    }
    let mut aces = Vec::new();
    while let Some(r) = rest.strip_prefix('(') {
        let end = r.find(')')?;
        aces.push(sddl_ace(&r[..end])?);
        rest = &r[end + 1..];
    }
    rest.is_empty().then(|| (control, make_acl(ACL_REVISION, &aces)))
}

/// Parses a whole SDDL string: "O:sid G:sid D:acl S:acl", any of them.
fn parse_sddl(text: &str) -> Option<Descriptor> {
    let text: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    let mut d = Descriptor::default();
    // The places where a component starts: a letter and ':' outside ACEs.
    let bytes = text.as_bytes();
    let mut starts = Vec::new();
    let mut depth = 0;
    for i in 0..bytes.len() {
        match bytes[i] {
            b'(' => depth += 1,
            b')' => depth -= 1,
            b'O' | b'G' | b'D' | b'S' if depth == 0 && bytes.get(i + 1) == Some(&b':') => {
                starts.push(i)
            }
            _ => {}
        }
    }
    if starts.first() != Some(&0) {
        return (text.is_empty()).then_some(d);
    }
    for (k, &s) in starts.iter().enumerate() {
        let end = starts.get(k + 1).copied().unwrap_or(text.len());
        let body = &text[s + 2..end];
        match bytes[s] {
            b'O' => d.owner = Some(sddl_sid(body)?),
            b'G' => d.group = Some(sddl_sid(body)?),
            b'D' => {
                let (c, acl) = sddl_acl(body)?;
                d.control |= c;
                d.dacl = Some(acl);
            }
            _ => {
                let (c, acl) = sddl_acl(body)?;
                // The SACL's flags use the SACL bits.
                if c & SE_DACL_PROTECTED != 0 {
                    d.control |= SE_SACL_PROTECTED;
                }
                if c & SE_DACL_AUTO_INHERITED != 0 {
                    d.control |= SE_SACL_AUTO_INHERITED;
                }
                d.sacl = Some(acl);
            }
        }
    }
    Some(d)
}

extern "win64" fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
    text: *const u16,
    revision: u32,
    out: *mut u64,
    size: *mut u32,
) -> BOOL {
    if text.is_null() || out.is_null() || revision != SDDL_REVISION_1 {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    // SAFETY: the program's NUL-terminated string.
    let text = utf16_to_string(unsafe { wstr(text) });
    let Some(d) = parse_sddl(&text) else { return fail(ERROR_INVALID_DATATYPE, FALSE) };
    let bytes = d.relative();
    let block = local(&bytes);
    if block.is_null() {
        return fail(error::NOT_ENOUGH_MEMORY, FALSE);
    }
    put(out, block as u64);
    put(size, bytes.len() as u32);
    TRUE
}

/// Writes an ACL in SDDL.
fn acl_text(acl: &[u8], out: &mut String) {
    for a in aces_of(acl) {
        let kind = ACE_TYPES.iter().find(|(_, k)| *k == a[0]).map_or("?", |(n, _)| *n);
        out.push('(');
        out.push_str(kind);
        out.push(';');
        for (n, f) in ACE_FLAGS {
            if a[1] & f != 0 {
                out.push_str(n);
            }
        }
        let mask = u32::from_le_bytes([a[4], a[5], a[6], a[7]]);
        let _ = core::fmt::Write::write_fmt(out, format_args!(";{mask:#x};;;"));
        out.push_str(&sec::to_string(&a[8..]));
        out.push(')');
    }
}

extern "win64" fn ConvertSecurityDescriptorToStringSecurityDescriptorW(
    sd: *const u8,
    revision: u32,
    info: u32,
    out: *mut *mut u16,
    len: *mut u32,
) -> BOOL {
    if revision != SDDL_REVISION_1 || out.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    let Some(d) = Descriptor::read(sd) else { return fail(ERROR_INVALID_SECURITY_DESCR, FALSE) };
    let mut text = String::new();
    if let (Some(o), true) = (&d.owner, info & OWNER_SECURITY_INFORMATION != 0) {
        text.push_str("O:");
        text.push_str(&sec::to_string(o));
    }
    if let (Some(g), true) = (&d.group, info & GROUP_SECURITY_INFORMATION != 0) {
        text.push_str("G:");
        text.push_str(&sec::to_string(g));
    }
    if let (Some(acl), true) = (&d.dacl, info & DACL_SECURITY_INFORMATION != 0) {
        text.push_str("D:");
        if d.control & SE_DACL_PROTECTED != 0 {
            text.push('P');
        }
        acl_text(acl, &mut text);
    }
    if let (Some(acl), true) =
        (&d.sacl, info & (SACL_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION) != 0)
    {
        text.push_str("S:");
        acl_text(acl, &mut text);
    }
    let w: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    let block = LocalAlloc(0, w.len() * 2) as *mut u16;
    if block.is_null() {
        return fail(error::NOT_ENOUGH_MEMORY, FALSE);
    }
    // SAFETY: a fresh block of `w.len()` units.
    unsafe { core::ptr::copy_nonoverlapping(w.as_ptr(), block, w.len()) };
    put(out, block);
    put(len, w.len() as u32);
    TRUE
}

// ---- Event tracing and the event log ------------------------------------

/// Handles of registered providers and event sources: never 0.
static NEXT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(1);

fn next_handle() -> u64 {
    NEXT.fetch_add(1, core::sync::atomic::Ordering::Relaxed)
}

extern "win64" fn EventRegister(
    _provider: u64,
    _callback: u64,
    _context: u64,
    handle: *mut u64,
) -> u32 {
    put(handle, next_handle());
    ERROR_SUCCESS
}

extern "win64" fn EventUnregister(_handle: u64) -> u32 {
    ERROR_SUCCESS
}

extern "win64" fn EventSetInformation(_handle: u64, _class: u32, _info: u64, _len: u32) -> u32 {
    ERROR_SUCCESS
}

extern "win64" fn EventWrite(_handle: u64, _descriptor: u64, _count: u32, _data: u64) -> u32 {
    ERROR_SUCCESS
}

#[allow(clippy::too_many_arguments)]
extern "win64" fn EventWriteEx(
    _handle: u64,
    _descriptor: u64,
    _filter: u64,
    _flags: u32,
    _activity: u64,
    _related: u64,
    _count: u32,
    _data: u64,
) -> u32 {
    ERROR_SUCCESS
}

extern "win64" fn EventWriteTransfer(
    _handle: u64,
    _descriptor: u64,
    _activity: u64,
    _related: u64,
    _count: u32,
    _data: u64,
) -> u32 {
    ERROR_SUCCESS
}

/// No session listens, so no event is enabled.
extern "win64" fn EventEnabled(_handle: u64, _descriptor: u64) -> u8 {
    0
}

extern "win64" fn EventProviderEnabled(_handle: u64, _level: u8, _keyword: u64) -> u8 {
    0
}

extern "win64" fn EventActivityIdControl(_code: u32, activity: *mut [u8; 16]) -> u32 {
    put(activity, [0; 16]);
    ERROR_SUCCESS
}

#[allow(clippy::too_many_arguments)]
extern "win64" fn RegisterTraceGuidsW(
    _callback: u64,
    _context: u64,
    _guid: u64,
    _count: u32,
    _registrations: u64,
    _resource: u64,
    _resource_name: u64,
    handle: *mut u64,
) -> u32 {
    put(handle, next_handle());
    ERROR_SUCCESS
}

extern "win64" fn UnregisterTraceGuids(_handle: u64) -> u32 {
    ERROR_SUCCESS
}

extern "win64" fn TraceEvent(_session: u64, _header: u64) -> u32 {
    ERROR_SUCCESS
}

/// Only a session's enable callback has a logger handle, and none runs.
extern "win64" fn GetTraceLoggerHandle(_buffer: u64) -> u64 {
    fail(error::INVALID_HANDLE, 0)
}

extern "win64" fn GetTraceEnableFlags(_session: u64) -> u32 {
    0
}

extern "win64" fn GetTraceEnableLevel(_session: u64) -> u8 {
    0
}

extern "win64" fn RegisterEventSourceA(_server: u64, _source: u64) -> u64 {
    next_handle()
}

extern "win64" fn RegisterEventSourceW(_server: u64, _source: u64) -> u64 {
    next_handle()
}

extern "win64" fn DeregisterEventSource(_handle: u64) -> BOOL {
    TRUE
}

/// Writes the event's strings to the system log (FoddiOS's own log takes
/// the place of the Windows event log).
fn report(kind: u16, strings: impl Iterator<Item = String>) {
    let p = crate::process::get();
    for s in strings {
        libfoddi::println!("winrun: {}: event log ({kind:#x}): {s}", p.name);
    }
}

#[allow(clippy::too_many_arguments)]
extern "win64" fn ReportEventA(
    _handle: u64,
    kind: u16,
    _category: u16,
    _id: u32,
    _sid: u64,
    count: u16,
    _data_size: u32,
    strings: *const *const u8,
    _data: u64,
) -> BOOL {
    if !strings.is_null() {
        report(
            kind,
            (0..count as usize).map(|i| {
                // SAFETY: the program's array of `count` strings.
                let s = unsafe { strings.add(i).read_unaligned() };
                // SAFETY: each NUL-terminated.
                String::from_utf8_lossy(unsafe { super::cstr(s) }).into_owned()
            }),
        );
    }
    TRUE
}

#[allow(clippy::too_many_arguments)]
extern "win64" fn ReportEventW(
    _handle: u64,
    kind: u16,
    _category: u16,
    _id: u32,
    _sid: u64,
    count: u16,
    _data_size: u32,
    strings: *const *const u16,
    _data: u64,
) -> BOOL {
    if !strings.is_null() {
        report(
            kind,
            (0..count as usize).map(|i| {
                // SAFETY: the program's array of `count` strings.
                let s = unsafe { strings.add(i).read_unaligned() };
                // SAFETY: each NUL-terminated.
                utf16_to_string(unsafe { wstr(s) })
            }),
        );
    }
    TRUE
}

// ---- Registry extras -------------------------------------------------------

extern "win64" fn RegDisablePredefinedCache() -> u32 {
    ERROR_SUCCESS
}

/// Change notifications are not provided: a program that asks learns so
/// and does not wait for one that never comes.
extern "win64" fn RegNotifyChangeKeyValue(
    _key: u64,
    _subtree: BOOL,
    _filter: u32,
    _event: u64,
    _asynchronous: BOOL,
) -> u32 {
    ERROR_CALL_NOT_IMPLEMENTED
}
