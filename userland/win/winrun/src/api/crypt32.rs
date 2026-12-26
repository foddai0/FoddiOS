//! crypt32.dll: certificate stores and contexts, chain building and the
//! base and SSL chain policies, Base64 and hex text, and the Data
//! Protection API (DPAPI), written from Microsoft's public documentation
//! of each function over FoddiOS's own X.509 code (`foddi-tls`).
//!
//! Stores are in memory. The system store "ROOT" holds the root
//! certificates FoddiOS ships (the same ones its own TLS client trusts);
//! a certificate a program adds to it is trusted by that program until it
//! exits. Other system stores ("MY", "CA"...) start empty.
//!
//! Chains are built from the certificate's store and the additional store
//! to a trusted root. A chain that ends at FoddiOS's test root (the one
//! made at build time, ADR-0030) is reported with
//! `CERT_TRUST_IS_UNTRUSTED_ROOT`, and the SSL policy accepts it only for
//! a server name under `.test`, as winrun's HTTP client does (ADR-0040).
//!
//! DPAPI (`CryptProtectData`) encrypts with AES-256-GCM under a key
//! derived from a random per-user secret in the user's registry hive (or
//! a per-machine one), see ADR-0013. Not supported: revocation checks,
//! certificate trust lists, `CertFindCertificateInStore`, and stores on
//! disk or in the registry.

#![allow(non_snake_case, clippy::too_many_arguments, clippy::upper_case_acronyms)]

use super::{cstr, exports, utf16_to_string, wstr};
use crate::process::set_last_error;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use foddi_crypto::aes;
use foddi_crypto::hash::{Hash, Hmac, Sha256};
use foddi_tls::Error;
use foddi_tls::der::{self, Der};
use foddi_tls::x509::{self, Certificate};
use libfoddi::syscall;

exports! {
    CertAddCertificateContextToStore, CertAddEncodedCertificateToStore, CertCloseStore,
    CertCreateCertificateContext, CertDuplicateCertificateContext, CertEnumCertificatesInStore,
    CertFreeCertificateChain, CertFreeCertificateContext, CertGetCertificateChain,
    CertGetNameStringA, CertGetNameStringW, CertOpenStore, CertOpenSystemStoreA,
    CertOpenSystemStoreW, CertVerifyCertificateChainPolicy, CryptBinaryToStringA,
    CryptBinaryToStringW, CryptProtectData, CryptProtectMemory, CryptStringToBinaryA,
    CryptStringToBinaryW, CryptUnprotectData, CryptUnprotectMemory, CertAddStoreToCollection,
    CertControlStore, CertFindCertificateInStore, CertGetEnhancedKeyUsage,
    CertCompareCertificateName, CertFindChainInStore, CertGetCertificateContextProperty,
    CertGetIntendedKeyUsage, CertVerifyTimeValidity, CryptAcquireCertificatePrivateKey,
    CryptMsgClose, CryptMsgGetParam, CryptQueryObject, CryptVerifyCertificateSignatureEx,
}

type BOOL = i32;
const TRUE: BOOL = 1;
const FALSE: BOOL = 0;

const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_INVALID_DATA: u32 = 13;
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_MORE_DATA: u32 = 234;
const CRYPT_E_NOT_FOUND: u32 = 0x8009_2004;
const CRYPT_E_EXISTS: u32 = 0x8009_2005;
const CRYPT_E_ASN1_BADTAG: u32 = 0x8009_310B;

const X509_ASN_ENCODING: u32 = 0x1;
const PKCS_7_ASN_ENCODING: u32 = 0x1_0000;

fn fail<T>(code: u32, v: T) -> T {
    set_last_error(code);
    v
}

fn input<'a>(p: *const u8, len: u32) -> &'a [u8] {
    if p.is_null() || len == 0 {
        return &[];
    }
    // SAFETY: the program passes a buffer of `len` bytes.
    unsafe { core::slice::from_raw_parts(p, len as usize) }
}

fn put32(p: *mut u32, v: u32) {
    if !p.is_null() {
        // SAFETY: a DWORD the program passes.
        unsafe { p.write_unaligned(v) };
    }
}

fn read32(p: *const u32) -> u32 {
    // SAFETY: a DWORD the program passes (checked non-null by callers).
    unsafe { p.read_unaligned() }
}

/// Seconds since 1970 to a FILETIME.
fn filetime(unix: i64) -> u64 {
    (super::timeapi::EPOCH_1601 as i64 + unix.max(-11_644_473_600) * 10_000_000) as u64
}

fn now() -> i64 {
    (syscall::time_now_ms() / 1000) as i64
}

/// Everything winrun keeps per process here, under the winrun lock.
struct Globals {
    certs: Vec<*mut Cert>,
    stores: Vec<*mut Store>,
    chains: Vec<*mut Chain>,
    /// Roots a program added to the "ROOT" system store.
    added_roots: Vec<u8>,
    /// The key of `CryptProtectMemory`, made on first use.
    memory_key: Option<[u8; 32]>,
}

struct Shared(UnsafeCell<Globals>);
// SAFETY: winrun runs one Windows thread at a time under its lock, and
// nothing here calls out (and so unlocks) while it holds a reference.
unsafe impl Sync for Shared {}
static GLOBALS: Shared = Shared(UnsafeCell::new(Globals {
    certs: Vec::new(),
    stores: Vec::new(),
    chains: Vec::new(),
    added_roots: Vec::new(),
    memory_key: None,
}));

fn globals() -> &'static mut Globals {
    // SAFETY: under the winrun lock (see `Shared`).
    unsafe { &mut *GLOBALS.0.get() }
}

// ---- Certificate contexts ---------------------------------------------------------

#[repr(C)]
struct Blob {
    len: u32,
    data: *const u8,
}

#[repr(C)]
struct AlgorithmId {
    oid: *const u8,
    params: Blob,
}

#[repr(C)]
struct BitBlob {
    len: u32,
    data: *const u8,
    unused_bits: u32,
}

/// `CERT_INFO` (208 bytes).
#[repr(C)]
struct CertInfo {
    version: u32,
    serial: Blob,
    signature_algorithm: AlgorithmId,
    issuer: Blob,
    not_before: u64,
    not_after: u64,
    subject: Blob,
    key_algorithm: AlgorithmId,
    key: BitBlob,
    issuer_unique_id: BitBlob,
    subject_unique_id: BitBlob,
    extension_count: u32,
    extensions: *const u8,
}

/// `CERT_CONTEXT` (40 bytes), first in [`Cert`] so that a context pointer
/// is a pointer to its `Cert`.
#[repr(C)]
struct CertContext {
    encoding: u32,
    encoded: *const u8,
    encoded_len: u32,
    info: *const CertInfo,
    store: u64,
}

#[repr(C)]
struct Cert {
    ctx: CertContext,
    info: CertInfo,
    der: Vec<u8>,
    /// The serial number little-endian, as `CERT_INFO` has it.
    serial: Vec<u8>,
    refs: u32,
}

/// A new context (one reference) for a certificate, or `None` when it
/// does not parse.
fn new_cert(der_bytes: &[u8], store: u64) -> Option<*mut Cert> {
    let parsed = Certificate::parse(der_bytes).ok()?;
    let (not_before, not_after) = (parsed.not_before, parsed.not_after);
    let mut serial = der::unsigned(parsed.serial).to_vec();
    serial.reverse();
    let null_blob = || Blob { len: 0, data: core::ptr::null() };
    let no_alg = || AlgorithmId { oid: core::ptr::null(), params: null_blob() };
    let no_bits = || BitBlob { len: 0, data: core::ptr::null(), unused_bits: 0 };
    let mut c = Box::new(Cert {
        ctx: CertContext {
            encoding: X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
            encoded: core::ptr::null(),
            encoded_len: der_bytes.len() as u32,
            info: core::ptr::null(),
            store,
        },
        info: CertInfo {
            version: 2,
            serial: null_blob(),
            signature_algorithm: no_alg(),
            issuer: null_blob(),
            not_before: filetime(not_before),
            not_after: filetime(not_after),
            subject: null_blob(),
            key_algorithm: no_alg(),
            key: no_bits(),
            issuer_unique_id: no_bits(),
            subject_unique_id: no_bits(),
            extension_count: 0,
            extensions: core::ptr::null(),
        },
        der: der_bytes.to_vec(),
        serial,
        refs: 1,
    });
    // The names point into the box's own copy of the encoding.
    let base = c.der.as_ptr();
    let at = |part: &[u8]| (part.as_ptr() as usize - der_bytes.as_ptr() as usize, part.len());
    let (issuer_at, issuer_len) = at(parsed.issuer);
    let (subject_at, subject_len) = at(parsed.subject);
    // SAFETY: the offsets are within `der_bytes`, of which `c.der` is a copy.
    let (issuer, subject) = unsafe { (base.add(issuer_at), base.add(subject_at)) };
    c.info.issuer = Blob { len: issuer_len as u32, data: issuer };
    c.info.subject = Blob { len: subject_len as u32, data: subject };
    c.info.serial = Blob { len: c.serial.len() as u32, data: c.serial.as_ptr() };
    c.ctx.encoded = base;
    let p = Box::into_raw(c);
    // SAFETY: `p` was just made from a box and is valid.
    unsafe { (*p).ctx.info = &(*p).info };
    globals().certs.push(p);
    Some(p)
}

/// The `Cert` behind a context pointer winrun handed out.
fn cert(ctx: u64) -> Option<&'static mut Cert> {
    let p = ctx as *mut Cert;
    if ctx == 0 || !globals().certs.contains(&p) {
        return None;
    }
    // SAFETY: a live context from `new_cert` (it is in the list).
    Some(unsafe { &mut *p })
}

fn dup(c: &mut Cert) -> u64 {
    c.refs += 1;
    c as *mut Cert as u64
}

fn release(ctx: u64) -> bool {
    let Some(c) = cert(ctx) else { return false };
    c.refs -= 1;
    if c.refs == 0 {
        let p = ctx as *mut Cert;
        globals().certs.retain(|&x| x != p);
        // SAFETY: the last reference: made by `Box::into_raw`, now unlisted.
        drop(unsafe { Box::from_raw(p) });
    }
    true
}

extern "win64" fn CertCreateCertificateContext(encoding: u32, data: *const u8, len: u32) -> u64 {
    if encoding & X509_ASN_ENCODING == 0 {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    match new_cert(input(data, len), 0) {
        Some(p) => p as u64,
        None => fail(CRYPT_E_ASN1_BADTAG, 0),
    }
}

extern "win64" fn CertDuplicateCertificateContext(ctx: u64) -> u64 {
    match cert(ctx) {
        Some(c) => dup(c),
        None => 0,
    }
}

extern "win64" fn CertFreeCertificateContext(ctx: u64) -> BOOL {
    if ctx != 0 {
        release(ctx);
    }
    TRUE
}

// ---- Names ---------------------------------------------------------------------------

const OID_CN: &[u8] = &[0x55, 0x04, 0x03];
const OID_O: &[u8] = &[0x55, 0x04, 0x0a];
const OID_OU: &[u8] = &[0x55, 0x04, 0x0b];

/// A directory string's text.
fn name_text(tag: u8, value: &[u8]) -> String {
    if tag == 0x1e {
        let units: Vec<u16> =
            value.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(value).into_owned()
    }
}

/// The value of the first attribute `oid` in a Name.
fn attribute(name: &[u8], oid: &[u8]) -> Option<String> {
    let mut rdns = Der::new(Der::new(name).expect(der::SEQUENCE).ok()?);
    while let Ok(set) = rdns.expect(der::SET) {
        let mut atvs = Der::new(set);
        while let Ok(atv) = atvs.expect(der::SEQUENCE) {
            let mut a = Der::new(atv);
            if a.expect(der::OID).ok()? == oid {
                let v = a.read().ok()?;
                return Some(name_text(v.tag, v.value));
            }
        }
    }
    None
}

/// Dotted text ("2.5.4.3") to an OID's encoded contents.
fn oid_bytes(text: &str) -> Option<Vec<u8>> {
    let arcs: Vec<u64> = text.split('.').map(|a| a.parse().ok()).collect::<Option<_>>()?;
    if arcs.len() < 2 || arcs[0] > 2 {
        return None;
    }
    let mut out = Vec::new();
    for &arc in core::iter::once(&(arcs[0] * 40 + arcs[1])).chain(&arcs[2..]) {
        let mut groups = Vec::new();
        let mut v = arc;
        loop {
            groups.push((v & 0x7f) as u8);
            v >>= 7;
            if v == 0 {
                break;
            }
        }
        for (j, g) in groups.iter().rev().enumerate() {
            out.push(if j + 1 < groups.len() { g | 0x80 } else { *g });
        }
    }
    Some(out)
}

const CERT_NAME_ATTR_TYPE: u32 = 3;
const CERT_NAME_SIMPLE_DISPLAY_TYPE: u32 = 4;
const CERT_NAME_FRIENDLY_DISPLAY_TYPE: u32 = 5;
const CERT_NAME_DNS_TYPE: u32 = 6;
const CERT_NAME_ISSUER_FLAG: u32 = 1;

fn display_name(c: &Cert, kind: u32, flags: u32, para: u64) -> String {
    let Ok(p) = Certificate::parse(&c.der) else { return String::new() };
    let name = if flags & CERT_NAME_ISSUER_FLAG != 0 { p.issuer } else { p.subject };
    match kind {
        CERT_NAME_ATTR_TYPE => {
            // SAFETY: the program passes the attribute's OID as ANSI text.
            let oid = String::from_utf8_lossy(unsafe { cstr(para as *const u8) }).into_owned();
            oid_bytes(&oid).and_then(|o| attribute(name, &o)).unwrap_or_default()
        }
        CERT_NAME_SIMPLE_DISPLAY_TYPE | CERT_NAME_FRIENDLY_DISPLAY_TYPE => attribute(name, OID_CN)
            .or_else(|| attribute(name, OID_OU))
            .or_else(|| attribute(name, OID_O))
            .unwrap_or_default(),
        CERT_NAME_DNS_TYPE if flags & CERT_NAME_ISSUER_FLAG == 0 => {
            let mut d = Der::new(p.alt_names.unwrap_or(&[]));
            while let Ok(e) = d.read() {
                if e.tag == 0x82 {
                    return String::from_utf8_lossy(e.value).into_owned();
                }
            }
            attribute(name, OID_CN).unwrap_or_default()
        }
        _ => String::new(),
    }
}

/// Copies `text` and its zero into `out` (`size` characters); returns the
/// characters written, or needed when `out` is null, counting the zero.
fn give_name(text: &str, out: *mut u8, size: u32, wide: bool) -> u32 {
    let units: Vec<u16> =
        if wide { text.encode_utf16().collect() } else { text.bytes().map(u16::from).collect() };
    let need = units.len() as u32 + 1;
    if out.is_null() || size == 0 {
        return need;
    }
    let n = (units.len()).min(size as usize - 1);
    for (i, &u) in units[..n].iter().chain(Some(&0)).enumerate() {
        // SAFETY: `size` characters fit in the buffer; `n + 1 <= size`.
        unsafe {
            if wide {
                (out as *mut u16).add(i).write_unaligned(u);
            } else {
                out.add(i).write(u as u8);
            }
        }
    }
    n as u32 + 1
}

extern "win64" fn CertGetNameStringW(
    ctx: u64,
    kind: u32,
    flags: u32,
    para: u64,
    out: *mut u16,
    size: u32,
) -> u32 {
    let text = cert(ctx).map(|c| display_name(c, kind, flags, para)).unwrap_or_default();
    give_name(&text, out as *mut u8, size, true)
}

extern "win64" fn CertGetNameStringA(
    ctx: u64,
    kind: u32,
    flags: u32,
    para: u64,
    out: *mut u8,
    size: u32,
) -> u32 {
    let text = cert(ctx).map(|c| display_name(c, kind, flags, para)).unwrap_or_default();
    give_name(&text, out, size, false)
}

// ---- Stores -----------------------------------------------------------------------------

struct Store {
    certs: Vec<u64>,
    /// The "ROOT" system store, whose additions are trusted roots.
    root: bool,
    refs: u32,
}

fn store(h: u64) -> Option<&'static mut Store> {
    let p = h as *mut Store;
    if h == 0 || !globals().stores.contains(&p) {
        return None;
    }
    // SAFETY: a live store from `new_store` (it is in the list).
    Some(unsafe { &mut *p })
}

fn new_store(name: Option<&str>) -> u64 {
    let root = name.is_some_and(|n| n.eq_ignore_ascii_case("ROOT"));
    let p = Box::into_raw(Box::new(Store { certs: Vec::new(), root, refs: 1 }));
    globals().stores.push(p);
    let h = p as u64;
    if root {
        let mut list = Vec::new();
        for der_bytes in x509::each_cert(x509::ROOTS) {
            if let Some(c) = new_cert(der_bytes, h) {
                list.push(c as u64);
            }
        }
        let added = globals().added_roots.clone();
        for der_bytes in x509::each_cert(&added) {
            if let Some(c) = new_cert(der_bytes, h) {
                list.push(c as u64);
            }
        }
        // SAFETY: `p` is the live store just made.
        unsafe { (*p).certs = list };
    }
    h
}

const CERT_STORE_PROV_MEMORY: u64 = 2;
const CERT_STORE_PROV_SYSTEM_A: u64 = 9;
const CERT_STORE_PROV_SYSTEM_W: u64 = 10;

extern "win64" fn CertOpenStore(
    provider: u64,
    _encoding: u32,
    _prov: u64,
    _flags: u32,
    para: u64,
) -> u64 {
    match provider {
        CERT_STORE_PROV_MEMORY => new_store(None),
        // SAFETY: the system store's name, as the program passes it.
        CERT_STORE_PROV_SYSTEM_A => {
            new_store(Some(&String::from_utf8_lossy(unsafe { cstr(para as *const u8) })))
        }
        // SAFETY: as above, in UTF-16.
        CERT_STORE_PROV_SYSTEM_W => {
            new_store(Some(&utf16_to_string(unsafe { wstr(para as *const u16) })))
        }
        _ => fail(CRYPT_E_NOT_FOUND, 0),
    }
}

extern "win64" fn CertOpenSystemStoreA(_prov: u64, name: *const u8) -> u64 {
    // SAFETY: a NUL-terminated name of the program.
    new_store(Some(&String::from_utf8_lossy(unsafe { cstr(name) })))
}

extern "win64" fn CertOpenSystemStoreW(_prov: u64, name: *const u16) -> u64 {
    // SAFETY: a NUL-terminated name of the program.
    new_store(Some(&utf16_to_string(unsafe { wstr(name) })))
}

extern "win64" fn CertCloseStore(h: u64, _flags: u32) -> BOOL {
    let Some(s) = store(h) else {
        return if h == 0 { TRUE } else { fail(ERROR_INVALID_HANDLE, FALSE) };
    };
    s.refs -= 1;
    if s.refs == 0 {
        let p = h as *mut Store;
        globals().stores.retain(|&x| x != p);
        // SAFETY: the last reference: made by `Box::into_raw`, now unlisted.
        let s = unsafe { Box::from_raw(p) };
        for c in s.certs {
            if let Some(c) = cert(c) {
                c.ctx.store = 0;
            }
            release(c);
        }
    }
    TRUE
}

const CERT_STORE_ADD_NEW: u32 = 1;
const CERT_STORE_ADD_USE_EXISTING: u32 = 2;
const CERT_STORE_ADD_REPLACE_EXISTING: u32 = 3;
const CERT_STORE_ADD_ALWAYS: u32 = 4;

fn add(h: u64, der_bytes: &[u8], disposition: u32, out: *mut u64) -> BOOL {
    let Some(s) = store(h) else { return fail(ERROR_INVALID_HANDLE, FALSE) };
    let existing = s.certs.iter().position(|&c| cert(c).is_some_and(|c| c.der == der_bytes));
    let give = |c: u64| {
        if !out.is_null() {
            let d = cert(c).map(dup).unwrap_or(0);
            // SAFETY: the program's PCCERT_CONTEXT out-pointer.
            unsafe { out.write_unaligned(d) };
        }
        TRUE
    };
    match (existing, disposition) {
        (Some(_), CERT_STORE_ADD_NEW) => return fail(CRYPT_E_EXISTS, FALSE),
        (Some(i), CERT_STORE_ADD_USE_EXISTING) => return give(s.certs[i]),
        (_, CERT_STORE_ADD_NEW | CERT_STORE_ADD_USE_EXISTING) => {}
        (_, CERT_STORE_ADD_REPLACE_EXISTING | CERT_STORE_ADD_ALWAYS) => {}
        _ => return fail(ERROR_INVALID_PARAMETER, FALSE),
    }
    let Some(c) = new_cert(der_bytes, h) else { return fail(CRYPT_E_ASN1_BADTAG, FALSE) };
    if let (Some(i), CERT_STORE_ADD_REPLACE_EXISTING) = (existing, disposition) {
        let old = s.certs.remove(i);
        release(old);
    }
    s.certs.push(c as u64);
    if s.root && existing.is_none() {
        globals().added_roots.extend_from_slice(der_bytes);
    }
    give(c as u64)
}

extern "win64" fn CertAddEncodedCertificateToStore(
    h: u64,
    _encoding: u32,
    data: *const u8,
    len: u32,
    disposition: u32,
    out: *mut u64,
) -> BOOL {
    add(h, input(data, len), disposition, out)
}

extern "win64" fn CertAddCertificateContextToStore(
    h: u64,
    ctx: u64,
    disposition: u32,
    out: *mut u64,
) -> BOOL {
    let Some(c) = cert(ctx) else { return fail(ERROR_INVALID_PARAMETER, FALSE) };
    let der_bytes = c.der.clone();
    add(h, &der_bytes, disposition, out)
}

/// The next certificate after `prev` (the first when `prev` is null); the
/// reference to `prev` is released, as Windows does.
extern "win64" fn CertEnumCertificatesInStore(h: u64, prev: u64) -> u64 {
    let Some(s) = store(h) else { return fail(ERROR_INVALID_HANDLE, 0) };
    let next = if prev == 0 {
        0
    } else {
        match s.certs.iter().position(|&c| c == prev) {
            Some(i) => i + 1,
            None => s.certs.len(),
        }
    };
    if prev != 0 {
        release(prev);
    }
    match s.certs.get(next).and_then(|&c| cert(c)) {
        Some(c) => dup(c),
        None => fail(CRYPT_E_NOT_FOUND, 0),
    }
}

// ---- Chains --------------------------------------------------------------------------------

const CERT_TRUST_IS_NOT_TIME_VALID: u32 = 0x1;
const CERT_TRUST_IS_NOT_VALID_FOR_USAGE: u32 = 0x10;
const CERT_TRUST_IS_UNTRUSTED_ROOT: u32 = 0x20;
const CERT_TRUST_INVALID_BASIC_CONSTRAINTS: u32 = 0x400;
const CERT_TRUST_IS_PARTIAL_CHAIN: u32 = 0x1_0000;
const CERT_TRUST_IS_SELF_SIGNED: u32 = 0x8;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct TrustStatus {
    error: u32,
    info: u32,
}

/// `CERT_CHAIN_CONTEXT` (72 bytes), first in [`Chain`].
#[repr(C)]
struct ChainContext {
    size: u32,
    trust: TrustStatus,
    chain_count: u32,
    chains: *const *const SimpleChain,
    lower_count: u32,
    lower: *const u8,
    has_freshness: BOOL,
    freshness: u32,
    create_flags: u32,
    chain_id: [u8; 16],
}

/// `CERT_SIMPLE_CHAIN` (40 bytes).
#[repr(C)]
struct SimpleChain {
    size: u32,
    trust: TrustStatus,
    element_count: u32,
    elements: *const *const ChainElement,
    trust_list: *const u8,
    has_freshness: BOOL,
    freshness: u32,
}

/// `CERT_CHAIN_ELEMENT` (56 bytes).
#[repr(C)]
struct ChainElement {
    size: u32,
    cert: u64,
    trust: TrustStatus,
    revocation: *const u8,
    issuance_usage: *const u8,
    application_usage: *const u8,
    extended_error: *const u16,
}

#[repr(C)]
struct Chain {
    ctx: ChainContext,
    simple: SimpleChain,
    simple_ptr: *const SimpleChain,
    elements: Vec<ChainElement>,
    element_ptrs: Vec<*const ChainElement>,
    /// The chain ends at FoddiOS's test root.
    test_root: bool,
}

fn chain(h: u64) -> Option<&'static mut Chain> {
    let p = h as *mut Chain;
    if h == 0 || !globals().chains.contains(&p) {
        return None;
    }
    // SAFETY: a live chain from `CertGetCertificateChain` (in the list).
    Some(unsafe { &mut *p })
}

extern "win64" fn CertGetCertificateChain(
    _engine: u64,
    ctx: u64,
    time: *const u64,
    additional: u64,
    _para: *const u8,
    _flags: u32,
    _reserved: u64,
    out: *mut u64,
) -> BOOL {
    let Some(leaf) = cert(ctx) else { return fail(ERROR_INVALID_PARAMETER, FALSE) };
    if out.is_null() {
        return fail(ERROR_INVALID_PARAMETER, FALSE);
    }
    let when = if time.is_null() {
        now()
    } else {
        // SAFETY: a FILETIME the program passes.
        let ft = unsafe { time.read_unaligned() } as i64;
        (ft - super::timeapi::EPOCH_1601 as i64) / 10_000_000
    };
    // The candidates: the leaf, then its store's and the additional
    // store's certificates.
    let mut contexts: Vec<u64> = alloc::vec![ctx];
    for s in [leaf.ctx.store, additional] {
        if let Some(s) = store(s) {
            for &c in &s.certs {
                if !contexts.contains(&c) && contexts.len() < x509::MAX_CHAIN {
                    contexts.push(c);
                }
            }
        }
    }
    let ders: Vec<Vec<u8>> =
        contexts.iter().map(|&c| cert(c).map(|c| c.der.clone()).unwrap_or_default()).collect();
    let refs: Vec<&[u8]> = ders.iter().map(Vec::as_slice).collect();
    let mut error = 0;
    if let Ok(p) = Certificate::parse(&ders[0]) {
        if p.check_time(when).is_err() {
            error |= CERT_TRUST_IS_NOT_TIME_VALID;
        }
        if !p.server_auth {
            error |= CERT_TRUST_IS_NOT_VALID_FOR_USAGE;
        }
    }
    let added = globals().added_roots.clone();
    let mut test_root = false;
    let mut found = x509::build_path(&refs, when, x509::ROOTS);
    if matches!(found, Err(Error::UnknownIssuer)) && !added.is_empty() {
        found = x509::build_path(&refs, when, &added);
    }
    if matches!(found, Err(Error::UnknownIssuer)) {
        found = x509::build_path(&refs, when, super::inet::TEST_ROOT);
        test_root = found.is_ok();
    }
    let mut members: Vec<u64> = Vec::new();
    match &found {
        Ok(path) => {
            for &i in &path.order[..path.len] {
                members.push(contexts[i]);
            }
            // The root: the leaf itself when it is self-signed, else a context
            // of its own.
            let top = *path.order[..path.len].last().unwrap_or(&0);
            if path.root != ders[top].as_slice()
                && let Some(r) = new_cert(path.root, 0)
            {
                members.push(r as u64 | 1 << 63);
            }
            if test_root {
                error |= CERT_TRUST_IS_UNTRUSTED_ROOT;
            }
        }
        Err(Error::Expired) => {
            members.push(ctx);
            error |= CERT_TRUST_IS_NOT_TIME_VALID | CERT_TRUST_IS_PARTIAL_CHAIN;
        }
        Err(Error::NotCa) => {
            members.push(ctx);
            error |= CERT_TRUST_INVALID_BASIC_CONSTRAINTS | CERT_TRUST_IS_PARTIAL_CHAIN;
        }
        Err(_) => {
            members.push(ctx);
            error |= CERT_TRUST_IS_PARTIAL_CHAIN;
        }
    }
    let count = members.len();
    let elements: Vec<ChainElement> = members
        .iter()
        .enumerate()
        .map(|(i, &m)| {
            // Contexts made here already hold their one reference (bit 63).
            let c = if m & 1 << 63 != 0 { m & !(1 << 63) } else { cert(m).map(dup).unwrap_or(0) };
            let mut trust = TrustStatus::default();
            if i == 0 {
                trust.error =
                    error & (CERT_TRUST_IS_NOT_TIME_VALID | CERT_TRUST_IS_NOT_VALID_FOR_USAGE);
            }
            if i + 1 == count && found.is_ok() {
                trust.info = CERT_TRUST_IS_SELF_SIGNED;
                trust.error |= error & CERT_TRUST_IS_UNTRUSTED_ROOT;
            }
            ChainElement {
                size: 56,
                cert: c,
                trust,
                revocation: core::ptr::null(),
                issuance_usage: core::ptr::null(),
                application_usage: core::ptr::null(),
                extended_error: core::ptr::null(),
            }
        })
        .collect();
    let trust = TrustStatus { error, info: 0 };
    let mut id = [0u8; 16];
    syscall::random(&mut id);
    let mut b = Box::new(Chain {
        ctx: ChainContext {
            size: 72,
            trust,
            chain_count: 1,
            chains: core::ptr::null(),
            lower_count: 0,
            lower: core::ptr::null(),
            has_freshness: FALSE,
            freshness: 0,
            create_flags: 0,
            chain_id: id,
        },
        simple: SimpleChain {
            size: 40,
            trust,
            element_count: count as u32,
            elements: core::ptr::null(),
            trust_list: core::ptr::null(),
            has_freshness: FALSE,
            freshness: 0,
        },
        simple_ptr: core::ptr::null(),
        elements,
        element_ptrs: Vec::new(),
        test_root,
    });
    b.element_ptrs = b.elements.iter().map(|e| e as *const ChainElement).collect();
    b.simple.elements = b.element_ptrs.as_ptr();
    b.simple_ptr = &b.simple;
    b.ctx.chains = &b.simple_ptr;
    let p = Box::into_raw(b);
    globals().chains.push(p);
    // SAFETY: the program's PCCERT_CHAIN_CONTEXT out-pointer.
    unsafe { out.write_unaligned(p as u64) };
    TRUE
}

extern "win64" fn CertFreeCertificateChain(h: u64) {
    if chain(h).is_none() {
        return;
    }
    let p = h as *mut Chain;
    globals().chains.retain(|&x| x != p);
    // SAFETY: a chain made by `Box::into_raw`, now unlisted.
    let c = unsafe { Box::from_raw(p) };
    for e in &c.elements {
        release(e.cert);
    }
}

const CERT_CHAIN_POLICY_BASE: u64 = 1;
const CERT_CHAIN_POLICY_SSL: u64 = 4;
const CERT_E_EXPIRED: u32 = 0x800B_0101;
const CERT_E_UNTRUSTEDROOT: u32 = 0x800B_0109;
const CERT_E_CHAINING: u32 = 0x800B_010A;
const CERT_E_CN_NO_MATCH: u32 = 0x800B_010F;
const CERT_E_WRONG_USAGE: u32 = 0x800B_0110;
const TRUST_E_BASIC_CONSTRAINTS: u32 = 0x8009_6019;
const IGNORE_NOT_TIME_VALID: u32 = 0x7;
const ALLOW_UNKNOWN_CA: u32 = 0x10;
const IGNORE_WRONG_USAGE: u32 = 0x20;
const SECURITY_FLAG_IGNORE_UNKNOWN_CA: u32 = 0x100;
const SECURITY_FLAG_IGNORE_WRONG_USAGE: u32 = 0x200;
const SECURITY_FLAG_IGNORE_CERT_CN_INVALID: u32 = 0x1000;
const SECURITY_FLAG_IGNORE_CERT_DATE_INVALID: u32 = 0x2000;
const AUTHTYPE_CLIENT: u32 = 1;

/// The policy verdict: the error and the element it is about.
fn verdict(c: &Chain, policy: u64, para: *const u8) -> (u32, i32) {
    let (mut flags, mut extra) = (0u32, core::ptr::null::<u8>());
    if !para.is_null() {
        // SAFETY: CERT_CHAIN_POLICY_PARA: cbSize, dwFlags, pvExtraPolicyPara.
        unsafe {
            flags = (para.add(4) as *const u32).read_unaligned();
            extra = (para.add(8) as *const u64).read_unaligned() as *const u8;
        }
    }
    let (mut checks, mut auth, mut server) = (0u32, 0u32, None);
    if policy == CERT_CHAIN_POLICY_SSL && !extra.is_null() {
        // SAFETY: SSL_EXTRA_CERT_CHAIN_POLICY_PARA: cbSize, dwAuthType,
        // fdwChecks, pwszServerName.
        unsafe {
            auth = (extra.add(4) as *const u32).read_unaligned();
            checks = (extra.add(8) as *const u32).read_unaligned();
            let name = (extra.add(16) as *const u64).read_unaligned() as *const u16;
            if !name.is_null() {
                server = Some(utf16_to_string(wstr(name)));
            }
        }
    }
    let ssl = policy == CERT_CHAIN_POLICY_SSL;
    let mut error = c.ctx.trust.error;
    // The test root stands for `.test` servers only.
    if c.test_root && ssl && server.as_deref().is_some_and(super::inet::is_test_host) {
        error &= !CERT_TRUST_IS_UNTRUSTED_ROOT;
    }
    let last = c.elements.len() as i32 - 1;
    if error & CERT_TRUST_INVALID_BASIC_CONSTRAINTS != 0 {
        return (TRUST_E_BASIC_CONSTRAINTS, 0);
    }
    let unknown_ok =
        flags & ALLOW_UNKNOWN_CA != 0 || (ssl && checks & SECURITY_FLAG_IGNORE_UNKNOWN_CA != 0);
    if error & CERT_TRUST_IS_PARTIAL_CHAIN != 0 && !unknown_ok {
        return (CERT_E_CHAINING, last);
    }
    if error & CERT_TRUST_IS_UNTRUSTED_ROOT != 0 && !unknown_ok {
        return (CERT_E_UNTRUSTEDROOT, last);
    }
    let time_ok = flags & IGNORE_NOT_TIME_VALID == IGNORE_NOT_TIME_VALID
        || (ssl && checks & SECURITY_FLAG_IGNORE_CERT_DATE_INVALID != 0);
    if error & CERT_TRUST_IS_NOT_TIME_VALID != 0 && !time_ok {
        return (CERT_E_EXPIRED, 0);
    }
    if ssl {
        let usage_ok =
            flags & IGNORE_WRONG_USAGE != 0 || checks & SECURITY_FLAG_IGNORE_WRONG_USAGE != 0;
        if auth != AUTHTYPE_CLIENT && error & CERT_TRUST_IS_NOT_VALID_FOR_USAGE != 0 && !usage_ok {
            return (CERT_E_WRONG_USAGE, 0);
        }
        if let Some(name) = server
            && checks & SECURITY_FLAG_IGNORE_CERT_CN_INVALID == 0
        {
            let leaf = c.elements.first().and_then(|e| cert(e.cert));
            let matches = leaf
                .is_some_and(|l| Certificate::parse(&l.der).is_ok_and(|p| p.matches_host(&name)));
            if !matches {
                return (CERT_E_CN_NO_MATCH, 0);
            }
        }
    }
    (0, -1)
}

extern "win64" fn CertVerifyCertificateChainPolicy(
    policy: u64,
    h: u64,
    para: *const u8,
    status: *mut u8,
) -> BOOL {
    let Some(c) = chain(h) else { return fail(ERROR_INVALID_PARAMETER, FALSE) };
    if status.is_null() {
        return fail(ERROR_INVALID_PARAMETER, FALSE);
    }
    if policy != CERT_CHAIN_POLICY_BASE && policy != CERT_CHAIN_POLICY_SSL {
        return fail(CRYPT_E_NOT_FOUND, FALSE);
    }
    let (error, element) = verdict(c, policy, para);
    // SAFETY: CERT_CHAIN_POLICY_STATUS: cbSize, dwError, lChainIndex,
    // lElementIndex.
    unsafe {
        (status.add(4) as *mut u32).write_unaligned(error);
        (status.add(8) as *mut i32).write_unaligned(if error == 0 { -1 } else { 0 });
        (status.add(12) as *mut i32).write_unaligned(element);
    }
    TRUE
}

// ---- Base64 and hex ----------------------------------------------------------------------

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn b64_encode(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        for i in 0..4 {
            out.push(if i <= chunk.len() { B64[(n >> (18 - 6 * i) & 63) as usize] } else { b'=' });
        }
    }
    out
}

fn b64_decode(text: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let (mut acc, mut bits, mut pad) = (0u32, 0, 0);
    for &ch in text {
        let v = match ch {
            b'A'..=b'Z' => ch - b'A',
            b'a'..=b'z' => ch - b'a' + 26,
            b'0'..=b'9' => ch - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => {
                pad += 1;
                continue;
            }
            b' ' | b'\t' | b'\r' | b'\n' => continue,
            _ => return None,
        };
        if pad > 0 {
            return None;
        }
        acc = acc << 6 | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    (pad <= 2).then_some(out)
}

fn hex_decode(text: &[u8]) -> Option<Vec<u8>> {
    let digits: Vec<u8> = text
        .iter()
        .filter(|c| !c.is_ascii_whitespace())
        .map(|&c| (c as char).to_digit(16).map(|d| d as u8))
        .collect::<Option<_>>()?;
    if !digits.len().is_multiple_of(2) {
        return None;
    }
    Some(digits.chunks(2).map(|p| p[0] << 4 | p[1]).collect())
}

const CRYPT_STRING_BASE64HEADER: u32 = 0;
const CRYPT_STRING_BASE64: u32 = 1;
const CRYPT_STRING_BINARY: u32 = 2;
const CRYPT_STRING_BASE64REQUESTHEADER: u32 = 3;
const CRYPT_STRING_HEX: u32 = 4;
const CRYPT_STRING_BASE64_ANY: u32 = 6;
const CRYPT_STRING_ANY: u32 = 7;
const CRYPT_STRING_HEX_ANY: u32 = 8;
const CRYPT_STRING_BASE64X509CRLHEADER: u32 = 9;
const CRYPT_STRING_HEXRAW: u32 = 0xc;
const CRYPT_STRING_NOCRLF: u32 = 0x4000_0000;
const CRYPT_STRING_NOCR: u32 = 0x8000_0000;

/// The Base64 between a `-----BEGIN ...-----` line and its END line.
fn between_headers(text: &[u8]) -> Option<&[u8]> {
    let s = core::str::from_utf8(text).ok()?;
    let begin = s.find("-----BEGIN ")?;
    let body = begin + s[begin..].find('\n')? + 1;
    let end = body + s[body..].find("-----END ")?;
    Some(&text[body..end])
}

fn decode(text: &[u8], format: u32) -> Option<(Vec<u8>, u32)> {
    let try_all = |order: &[u32]| order.iter().find_map(|&f| decode(text, f));
    match format {
        CRYPT_STRING_BASE64HEADER
        | CRYPT_STRING_BASE64REQUESTHEADER
        | CRYPT_STRING_BASE64X509CRLHEADER => Some((b64_decode(between_headers(text)?)?, format)),
        CRYPT_STRING_BASE64 => Some((b64_decode(text)?, format)),
        CRYPT_STRING_BINARY => Some((text.to_vec(), format)),
        CRYPT_STRING_HEX | CRYPT_STRING_HEXRAW => Some((hex_decode(text)?, format)),
        CRYPT_STRING_BASE64_ANY => try_all(&[CRYPT_STRING_BASE64HEADER, CRYPT_STRING_BASE64]),
        CRYPT_STRING_HEX_ANY => try_all(&[CRYPT_STRING_HEX]),
        CRYPT_STRING_ANY => {
            try_all(&[CRYPT_STRING_BASE64HEADER, CRYPT_STRING_BASE64, CRYPT_STRING_BINARY])
        }
        _ => None,
    }
}

fn string_to_binary(text: &[u8], flags: u32, out: *mut u8, size: *mut u32, used: *mut u32) -> BOOL {
    if size.is_null() {
        return fail(ERROR_INVALID_PARAMETER, FALSE);
    }
    let Some((data, format)) = decode(text, flags) else {
        return fail(ERROR_INVALID_DATA, FALSE);
    };
    put32(used, format);
    let room = read32(size) as usize;
    put32(size, data.len() as u32);
    if out.is_null() {
        return TRUE;
    }
    if room < data.len() {
        return fail(ERROR_MORE_DATA, FALSE);
    }
    // SAFETY: the program's buffer holds `room >= data.len()` bytes.
    unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), out, data.len()) };
    TRUE
}

extern "win64" fn CryptStringToBinaryA(
    text: *const u8,
    len: u32,
    flags: u32,
    out: *mut u8,
    size: *mut u32,
    skip: *mut u32,
    used: *mut u32,
) -> BOOL {
    if text.is_null() {
        return fail(ERROR_INVALID_PARAMETER, FALSE);
    }
    // SAFETY: `len` bytes, or a NUL-terminated string when `len` is 0.
    let t = if len == 0 { unsafe { cstr(text) } } else { input(text, len) };
    put32(skip, 0);
    string_to_binary(t, flags, out, size, used)
}

extern "win64" fn CryptStringToBinaryW(
    text: *const u16,
    len: u32,
    flags: u32,
    out: *mut u8,
    size: *mut u32,
    skip: *mut u32,
    used: *mut u32,
) -> BOOL {
    if text.is_null() {
        return fail(ERROR_INVALID_PARAMETER, FALSE);
    }
    let units = if len == 0 {
        // SAFETY: a NUL-terminated string of the program.
        unsafe { wstr(text) }
    } else {
        // SAFETY: the program passes `len` characters.
        unsafe { core::slice::from_raw_parts(text, len as usize) }
    };
    let bytes: Vec<u8> = units.iter().map(|&u| if u < 0x80 { u as u8 } else { 0xff }).collect();
    put32(skip, 0);
    string_to_binary(&bytes, flags, out, size, used)
}

fn encode(data: &[u8], flags: u32) -> Option<String> {
    let eol = if flags & CRYPT_STRING_NOCRLF != 0 {
        ""
    } else if flags & CRYPT_STRING_NOCR != 0 {
        "\n"
    } else {
        "\r\n"
    };
    let lines = |text: &[u8], width: usize| {
        let mut s = String::new();
        for line in text.chunks(width) {
            s.push_str(core::str::from_utf8(line).unwrap_or(""));
            s.push_str(eol);
        }
        s
    };
    match flags & 0xffff {
        CRYPT_STRING_BASE64HEADER => Some(alloc::format!(
            "-----BEGIN CERTIFICATE-----{eol}{}-----END CERTIFICATE-----{eol}",
            lines(&b64_encode(data), 64)
        )),
        CRYPT_STRING_BASE64 => Some(lines(&b64_encode(data), 64)),
        CRYPT_STRING_HEXRAW => {
            let mut s: String = data.iter().map(|b| alloc::format!("{b:02x}")).collect();
            s.push_str(eol);
            Some(s)
        }
        CRYPT_STRING_HEX => {
            let mut s = String::new();
            for line in data.chunks(16) {
                let words: Vec<String> = line.iter().map(|b| alloc::format!("{b:02x}")).collect();
                s.push_str(&words.join(" "));
                s.push_str(eol);
            }
            Some(s)
        }
        _ => None,
    }
}

fn binary_to_string(data: &[u8], flags: u32, out: *mut u8, size: *mut u32, wide: bool) -> BOOL {
    if size.is_null() {
        return fail(ERROR_INVALID_PARAMETER, FALSE);
    }
    let Some(text) = encode(data, flags) else { return fail(ERROR_INVALID_PARAMETER, FALSE) };
    let n = text.len();
    if out.is_null() {
        put32(size, n as u32 + 1);
        return TRUE;
    }
    if (read32(size) as usize) < n + 1 {
        put32(size, n as u32 + 1);
        return fail(ERROR_MORE_DATA, FALSE);
    }
    for (i, b) in text.bytes().chain(Some(0)).enumerate() {
        // SAFETY: the program's buffer holds at least `n + 1` characters.
        unsafe {
            if wide {
                (out as *mut u16).add(i).write_unaligned(b as u16);
            } else {
                out.add(i).write(b);
            }
        }
    }
    put32(size, n as u32);
    TRUE
}

extern "win64" fn CryptBinaryToStringA(
    data: *const u8,
    len: u32,
    flags: u32,
    out: *mut u8,
    size: *mut u32,
) -> BOOL {
    binary_to_string(input(data, len), flags, out, size, false)
}

extern "win64" fn CryptBinaryToStringW(
    data: *const u8,
    len: u32,
    flags: u32,
    out: *mut u16,
    size: *mut u32,
) -> BOOL {
    binary_to_string(input(data, len), flags, out as *mut u8, size, true)
}

// ---- DPAPI -----------------------------------------------------------------------------------

const CRYPTPROTECT_LOCAL_MACHINE: u32 = 0x4;
const MAGIC: &[u8; 4] = b"FDP1";

/// The secret behind the keys: 32 random bytes made on first use and
/// kept in the registry, under the user's hive (or the machine's), so a
/// program's DPAPI use adds no folders to the disk.
fn secret(machine: bool) -> Option<[u8; 32]> {
    use crate::registry::{self, Hive, REG_BINARY, Value};
    let hive = if machine { Hive::LocalMachine } else { Hive::CurrentUser };
    let path = registry::split("Software\\FoddiOS\\DPAPI");
    // Read or made under the registry's lock, so two processes agree.
    registry::change(hive, &path, true, |k| {
        if let Some(v) = k.value("Secret")
            && let Ok(s) = <[u8; 32]>::try_from(v.data.as_slice())
        {
            return Ok(s);
        }
        let mut s = [0u8; 32];
        syscall::random(&mut s);
        k.values.retain(|v| !v.name.eq_ignore_ascii_case("Secret"));
        k.values.push(Value { name: "Secret".into(), kind: REG_BINARY, data: s.to_vec() });
        Ok(s)
    })
    .ok()
}

/// The AES-256 key for one blob: the secret, bound to the entropy.
fn blob_key(machine: bool, entropy: &[u8]) -> Option<[u8; 32]> {
    let mut s = secret(machine)?;
    let mut digest = [0u8; 32];
    Sha256::digest(entropy, &mut digest);
    let mut mac = Hmac::<Sha256>::new(&s);
    mac.update(b"FoddiOS DPAPI v1");
    mac.update(&digest);
    let mut key = [0u8; 32];
    mac.finish(&mut key);
    foddi_crypto::wipe(&mut s);
    Some(key)
}

/// A DATA_BLOB the program passes: its bytes.
fn data_blob<'a>(p: *const u8) -> Option<&'a [u8]> {
    if p.is_null() {
        return None;
    }
    // SAFETY: DATA_BLOB: cbData, then pbData at offset 8.
    let (len, data) = unsafe {
        ((p as *const u32).read_unaligned(), (p.add(8) as *const u64).read_unaligned() as *const u8)
    };
    Some(input(data, len))
}

/// Copies `bytes` into a `LocalAlloc` block the program frees.
fn local_copy(bytes: &[u8]) -> Option<*mut u8> {
    let p = super::kernel32::LocalAlloc(0, bytes.len().max(1));
    if p.is_null() {
        return None;
    }
    // SAFETY: a fresh block of at least `bytes.len()` bytes.
    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len()) };
    Some(p)
}

fn put_blob(out: *mut u8, bytes: &[u8]) -> BOOL {
    let Some(p) = local_copy(bytes) else { return fail(ERROR_NOT_ENOUGH_MEMORY, FALSE) };
    // SAFETY: the program's DATA_BLOB out-structure.
    unsafe {
        (out as *mut u32).write_unaligned(bytes.len() as u32);
        (out.add(8) as *mut u64).write_unaligned(p as u64);
    }
    TRUE
}

extern "win64" fn CryptProtectData(
    data: *const u8,
    description: *const u16,
    entropy: *const u8,
    _reserved: u64,
    _prompt: *const u8,
    flags: u32,
    out: *mut u8,
) -> BOOL {
    let Some(plain) = data_blob(data) else { return fail(ERROR_INVALID_PARAMETER, FALSE) };
    if out.is_null() {
        return fail(ERROR_INVALID_PARAMETER, FALSE);
    }
    let machine = flags & CRYPTPROTECT_LOCAL_MACHINE != 0;
    let Some(mut key) = blob_key(machine, data_blob(entropy).unwrap_or(&[])) else {
        return fail(ERROR_INVALID_DATA, FALSE);
    };
    // SAFETY: null or a NUL-terminated string of the program.
    let desc: Vec<u8> = unsafe { wstr(description) }.iter().flat_map(|u| u.to_le_bytes()).collect();
    let mut nonce = [0u8; 12];
    syscall::random(&mut nonce);
    let mut blob = Vec::with_capacity(28 + desc.len() + plain.len() + 16);
    blob.extend_from_slice(MAGIC);
    blob.extend_from_slice(&u32::from(machine).to_le_bytes());
    blob.extend_from_slice(&nonce);
    blob.extend_from_slice(&(desc.len() as u32).to_le_bytes());
    blob.extend_from_slice(&desc);
    let head = blob.len();
    blob.extend_from_slice(plain);
    let (aad, body) = blob.split_at_mut(head);
    let tag = aes::seal(&key, &nonce, aad, body);
    foddi_crypto::wipe(&mut key);
    blob.extend_from_slice(&tag);
    put_blob(out, &blob)
}

extern "win64" fn CryptUnprotectData(
    data: *const u8,
    description: *mut u64,
    entropy: *const u8,
    _reserved: u64,
    _prompt: *const u8,
    _flags: u32,
    out: *mut u8,
) -> BOOL {
    let Some(blob) = data_blob(data) else { return fail(ERROR_INVALID_PARAMETER, FALSE) };
    if out.is_null() {
        return fail(ERROR_INVALID_PARAMETER, FALSE);
    }
    let word = |i: usize| blob.get(i..i + 4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]));
    let (Some(machine), Some(desc_len)) = (word(4), word(20)) else {
        return fail(ERROR_INVALID_DATA, FALSE);
    };
    let head = 24 + desc_len as usize;
    if &blob[..4] != MAGIC || machine > 1 || blob.len() < head + 16 {
        return fail(ERROR_INVALID_DATA, FALSE);
    }
    let Some(mut key) = blob_key(machine == 1, data_blob(entropy).unwrap_or(&[])) else {
        return fail(ERROR_INVALID_DATA, FALSE);
    };
    let nonce: [u8; 12] = blob[8..20].try_into().unwrap_or([0; 12]);
    let (aad, rest) = blob.split_at(head);
    let (cipher, tag) = rest.split_at(rest.len() - 16);
    let mut plain = cipher.to_vec();
    let ok = aes::open(&key, &nonce, aad, &mut plain, tag);
    foddi_crypto::wipe(&mut key);
    if !ok {
        return fail(ERROR_INVALID_DATA, FALSE);
    }
    if !description.is_null() {
        let mut d: Vec<u8> = aad[24..].to_vec();
        d.extend_from_slice(&[0, 0]);
        let Some(p) = local_copy(&d) else { return fail(ERROR_NOT_ENOUGH_MEMORY, FALSE) };
        // SAFETY: the program's LPWSTR out-pointer.
        unsafe { description.write_unaligned(p as u64) };
    }
    let r = put_blob(out, &plain);
    foddi_crypto::wipe(&mut plain);
    r
}

/// `CryptProtectMemory`: AES-256-CBC (zero IV) under a key made for this
/// process; the size must be a multiple of 16
/// (`CRYPTPROTECTMEMORY_BLOCK_SIZE`).
fn protect_memory(data: *mut u8, len: u32, encrypt: bool) -> BOOL {
    if data.is_null() || !len.is_multiple_of(16) {
        return fail(ERROR_INVALID_PARAMETER, FALSE);
    }
    let g = globals();
    let key = *g.memory_key.get_or_insert_with(|| {
        let mut k = [0u8; 32];
        syscall::random(&mut k);
        k
    });
    let cipher = aes::Aes::new(&key);
    // SAFETY: the program passes `len` bytes of its memory.
    let buf = unsafe { core::slice::from_raw_parts_mut(data, len as usize) };
    let mut chain = [0u8; 16];
    for block in buf.chunks_exact_mut(16) {
        let b: &mut [u8; 16] = block.try_into().expect("16-byte chunk");
        if encrypt {
            b.iter_mut().zip(&chain).for_each(|(x, c)| *x ^= c);
            cipher.encrypt_block(b);
            chain = *b;
        } else {
            let saved = *b;
            cipher.decrypt_block(b);
            b.iter_mut().zip(&chain).for_each(|(x, c)| *x ^= c);
            chain = saved;
        }
    }
    TRUE
}

extern "win64" fn CryptProtectMemory(data: *mut u8, len: u32, _flags: u32) -> BOOL {
    protect_memory(data, len, true)
}

extern "win64" fn CryptUnprotectMemory(data: *mut u8, len: u32, _flags: u32) -> BOOL {
    protect_memory(data, len, false)
}

// ---- Collections, store control, searching ------------------------------------

const ERROR_NOT_SUPPORTED_CRYPT: u32 = 50;

/// Collection stores are not provided: a program then opens the stores
/// one by one.
extern "win64" fn CertAddStoreToCollection(
    _collection: u64,
    _sibling: u64,
    _flags: u32,
    _priority: u32,
) -> BOOL {
    super::kernel32::fail(ERROR_NOT_SUPPORTED_CRYPT, 0)
}

/// Store change notifications and resynchronising are not provided.
extern "win64" fn CertControlStore(_store: u64, _flags: u32, _control: u32, _param: u64) -> BOOL {
    super::kernel32::fail(ERROR_NOT_SUPPORTED_CRYPT, 0)
}

/// Searching by criteria is not provided yet: nothing is found (programs
/// enumerate the store with CertEnumCertificatesInStore instead).
extern "win64" fn CertFindCertificateInStore(
    _store: u64,
    _encoding: u32,
    _flags: u32,
    _find_type: u32,
    _para: u64,
    _previous: u64,
) -> u64 {
    super::kernel32::fail(CRYPT_E_NOT_FOUND, 0)
}

/// No certificate carries enhanced key usage properties here.
extern "win64" fn CertGetEnhancedKeyUsage(
    _cert: u64,
    _flags: u32,
    _usage: u64,
    _size: *mut u32,
) -> BOOL {
    super::kernel32::fail(CRYPT_E_NOT_FOUND, 0)
}

const CRYPT_E_NO_MATCH: u32 = 0x8009_2009;
const CRYPT_E_NO_KEY_PROPERTY: u32 = 0x8009_200B;
const NTE_BAD_SIGNATURE: u32 = 0x8009_0006;

/// Two encoded names are the same when their encodings are equal, which
/// is how certificate issuers and subjects are matched here.
extern "win64" fn CertCompareCertificateName(
    _encoding: u32,
    a: *const Blob,
    b: *const Blob,
) -> BOOL {
    if a.is_null() || b.is_null() {
        return fail(ERROR_INVALID_PARAMETER, FALSE);
    }
    // SAFETY: the program passes two CERT_NAME_BLOBs.
    let (a, b) = unsafe { (&*a, &*b) };
    (input(a.data, a.len) == input(b.data, b.len)) as BOOL
}

/// Client certificate chains are not searched: there are no private keys
/// in the stores.
extern "win64" fn CertFindChainInStore(
    _store: u64,
    _encoding: u32,
    _flags: u32,
    _find_type: u32,
    _para: u64,
    _previous: u64,
) -> u64 {
    fail(CRYPT_E_NOT_FOUND, 0)
}

/// Certificates carry no extended properties here (friendly names, key
/// links, hashes are not stored).
extern "win64" fn CertGetCertificateContextProperty(
    _cert: u64,
    _id: u32,
    _data: u64,
    _size: *mut u32,
) -> BOOL {
    fail(CRYPT_E_NOT_FOUND, FALSE)
}

/// The key usage extension is not decoded: report that the certificate has
/// none, which means any usage (FALSE with last error 0).
extern "win64" fn CertGetIntendedKeyUsage(
    _encoding: u32,
    _info: u64,
    usage: *mut u8,
    len: u32,
) -> BOOL {
    if !usage.is_null() && len > 0 {
        // SAFETY: the program's buffer of `len` bytes.
        unsafe { core::ptr::write_bytes(usage, 0, len as usize) };
    }
    fail(0, FALSE)
}

/// -1 before the certificate's validity, 1 after it, 0 within.
extern "win64" fn CertVerifyTimeValidity(time: *const u64, info: *const CertInfo) -> i32 {
    if info.is_null() {
        return 0;
    }
    let t = if time.is_null() {
        filetime(now())
    } else {
        // SAFETY: the program passes a FILETIME.
        unsafe { time.read_unaligned() }
    };
    // SAFETY: the program passes a CERT_INFO.
    let info = unsafe { &*info };
    if t < info.not_before {
        -1
    } else if t > info.not_after {
        1
    } else {
        0
    }
}

/// No certificate has a private key in winrun's stores.
extern "win64" fn CryptAcquireCertificatePrivateKey(
    _cert: u64,
    _flags: u32,
    _para: u64,
    _key: *mut u64,
    _spec: *mut u32,
    _free: *mut BOOL,
) -> BOOL {
    fail(CRYPT_E_NO_KEY_PROPERTY, FALSE)
}

/// Cryptographic messages are never opened (`CryptQueryObject` finds
/// none), so there is nothing to close or read.
extern "win64" fn CryptMsgClose(_msg: u64) -> BOOL {
    TRUE
}

extern "win64" fn CryptMsgGetParam(
    _msg: u64,
    _kind: u32,
    _index: u32,
    _data: u64,
    _size: *mut u32,
) -> BOOL {
    fail(ERROR_INVALID_HANDLE, FALSE)
}

/// Reading signed files and messages (Authenticode) is not provided.
extern "win64" fn CryptQueryObject(
    _object_type: u32,
    _object: u64,
    _content_flags: u32,
    _format_flags: u32,
    _flags: u32,
    _encoding: *mut u32,
    _content: *mut u32,
    _format: *mut u32,
    _store: *mut u64,
    _msg: *mut u64,
    _context: *mut u64,
) -> BOOL {
    fail(CRYPT_E_NO_MATCH, FALSE)
}

/// Signatures are checked when chains are built (`CertGetCertificateChain`);
/// this separate check is not provided and reports a bad signature.
extern "win64" fn CryptVerifyCertificateSignatureEx(
    _prov: u64,
    _encoding: u32,
    _subject_type: u32,
    _subject: u64,
    _issuer_type: u32,
    _issuer: u64,
    _flags: u32,
    _extra: u64,
) -> BOOL {
    fail(NTE_BAD_SIGNATURE, FALSE)
}
