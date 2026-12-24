//! bcrypt.dll (Cryptography API: Next Generation) and the CryptoAPI
//! hashing and random functions of advapi32.dll, written from
//! Microsoft's public documentation of each function over FoddiOS's
//! own cryptography library (`foddi-crypto`).
//!
//! Algorithms: MD5, SHA-1, SHA-256, SHA-384 and SHA-512 (plain, or HMAC
//! with `BCRYPT_ALG_HANDLE_HMAC_FLAG`), AES with 128, 192 or 256-bit keys
//! in CBC, ECB and GCM modes, PBKDF2 over any HMAC, and the system random
//! number generator (the kernel's, through `syscall::random`).
//!
//! Not supported: asymmetric keys (RSA, ECDSA, ECDH), key export, other
//! ciphers, the `BCRYPT_AUTH_MODE_CHAIN_CALLS_FLAG` (GCM data must come
//! in one call) and CryptoAPI keys (`CryptGenKey`, `CryptDeriveKey`,
//! `CryptEncrypt`). The buffers a program passes for hash and key
//! objects are accepted and not used: the state lives in winrun.

#![allow(non_snake_case, clippy::too_many_arguments, clippy::upper_case_acronyms)]

use super::{exports, utf16_to_string, wstr};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use foddi_crypto::aes::{self, Aes};
use foddi_crypto::hash::{Hash, Hmac, Sha256, Sha384, Sha512, pbkdf2};
use foddi_crypto::legacy::{Md5, Sha1};
use libfoddi::syscall;

exports! {
    BCryptCloseAlgorithmProvider, BCryptCreateHash, BCryptDecrypt, BCryptDeriveKeyPBKDF2,
    BCryptDestroyHash, BCryptDestroyKey, BCryptDuplicateHash, BCryptEncrypt, BCryptFinishHash,
    BCryptGenRandom, BCryptGenerateSymmetricKey, BCryptGetProperty, BCryptHash, BCryptHashData,
    BCryptImportKey, BCryptOpenAlgorithmProvider, BCryptSetProperty,
}

type NTSTATUS = u32;
const STATUS_SUCCESS: NTSTATUS = 0;
const STATUS_INVALID_HANDLE: NTSTATUS = 0xC000_0008;
const STATUS_INVALID_PARAMETER: NTSTATUS = 0xC000_000D;
const STATUS_BUFFER_TOO_SMALL: NTSTATUS = 0xC000_0023;
const STATUS_NOT_SUPPORTED: NTSTATUS = 0xC000_00BB;
const STATUS_INVALID_BUFFER_SIZE: NTSTATUS = 0xC000_0206;
const STATUS_NOT_FOUND: NTSTATUS = 0xC000_0225;
const STATUS_AUTH_TAG_MISMATCH: NTSTATUS = 0xC000_A002;

const BCRYPT_ALG_HANDLE_HMAC_FLAG: u32 = 0x8;
const BCRYPT_HASH_REUSABLE_FLAG: u32 = 0x20;
const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x2;
const BCRYPT_BLOCK_PADDING: u32 = 0x1;
const BCRYPT_AUTH_MODE_CHAIN_CALLS_FLAG: u32 = 0x1;
const BCRYPT_KEY_DATA_BLOB_MAGIC: u32 = 0x4d42_444b;

/// The size the program is told to allocate for a hash or key object.
const OBJECT_LENGTH: u32 = 64;

// ---- Algorithms, hashes and keys --------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum HashKind {
    Md5,
    Sha1,
    Sha256,
    Sha384,
    Sha512,
}

impl HashKind {
    fn from_name(name: &str) -> Option<HashKind> {
        Some(match name.to_ascii_uppercase().as_str() {
            "MD5" => HashKind::Md5,
            "SHA1" => HashKind::Sha1,
            "SHA256" => HashKind::Sha256,
            "SHA384" => HashKind::Sha384,
            "SHA512" => HashKind::Sha512,
            _ => return None,
        })
    }

    pub fn out(self) -> usize {
        match self {
            HashKind::Md5 => 16,
            HashKind::Sha1 => 20,
            HashKind::Sha256 => 32,
            HashKind::Sha384 => 48,
            HashKind::Sha512 => 64,
        }
    }

    fn block(self) -> usize {
        match self {
            HashKind::Sha384 | HashKind::Sha512 => 128,
            _ => 64,
        }
    }

    fn name(self) -> &'static str {
        match self {
            HashKind::Md5 => "MD5",
            HashKind::Sha1 => "SHA1",
            HashKind::Sha256 => "SHA256",
            HashKind::Sha384 => "SHA384",
            HashKind::Sha512 => "SHA512",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Cbc,
    Ecb,
    Gcm,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Mode::Cbc => "ChainingModeCBC",
            Mode::Ecb => "ChainingModeECB",
            Mode::Gcm => "ChainingModeGCM",
        }
    }

    fn from_name(name: &str) -> Option<Mode> {
        Some(match name {
            "ChainingModeCBC" => Mode::Cbc,
            "ChainingModeECB" => Mode::Ecb,
            "ChainingModeGCM" => Mode::Gcm,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy)]
enum Alg {
    Hash { kind: HashKind, hmac: bool },
    Aes { mode: Mode },
    Rng,
}

/// A running hash or HMAC.
#[derive(Clone)]
enum State {
    Md5(Md5),
    Sha1(Sha1),
    Sha256(Sha256),
    Sha384(Sha384),
    Sha512(Sha512),
    HMd5(Hmac<Md5>),
    HSha1(Hmac<Sha1>),
    HSha256(Hmac<Sha256>),
    HSha384(Hmac<Sha384>),
    HSha512(Hmac<Sha512>),
}

impl State {
    fn new(kind: HashKind, key: Option<&[u8]>) -> State {
        match (kind, key) {
            (HashKind::Md5, None) => State::Md5(Md5::new()),
            (HashKind::Sha1, None) => State::Sha1(Sha1::new()),
            (HashKind::Sha256, None) => State::Sha256(Sha256::new()),
            (HashKind::Sha384, None) => State::Sha384(Sha384::new()),
            (HashKind::Sha512, None) => State::Sha512(Sha512::new()),
            (HashKind::Md5, Some(k)) => State::HMd5(Hmac::new(k)),
            (HashKind::Sha1, Some(k)) => State::HSha1(Hmac::new(k)),
            (HashKind::Sha256, Some(k)) => State::HSha256(Hmac::new(k)),
            (HashKind::Sha384, Some(k)) => State::HSha384(Hmac::new(k)),
            (HashKind::Sha512, Some(k)) => State::HSha512(Hmac::new(k)),
        }
    }

    fn update(&mut self, data: &[u8]) {
        match self {
            State::Md5(h) => h.update(data),
            State::Sha1(h) => h.update(data),
            State::Sha256(h) => h.update(data),
            State::Sha384(h) => h.update(data),
            State::Sha512(h) => h.update(data),
            State::HMd5(h) => h.update(data),
            State::HSha1(h) => h.update(data),
            State::HSha256(h) => h.update(data),
            State::HSha384(h) => h.update(data),
            State::HSha512(h) => h.update(data),
        }
    }

    fn finish(self, out: &mut [u8]) {
        match self {
            State::Md5(h) => h.finish(out),
            State::Sha1(h) => h.finish(out),
            State::Sha256(h) => h.finish(out),
            State::Sha384(h) => h.finish(out),
            State::Sha512(h) => h.finish(out),
            State::HMd5(h) => h.finish(out),
            State::HSha1(h) => h.finish(out),
            State::HSha256(h) => h.finish(out),
            State::HSha384(h) => h.finish(out),
            State::HSha512(h) => h.finish(out),
        }
    }
}

/// A hash object: its algorithm, its HMAC key (kept to start again after
/// `BCryptFinishHash`) and its state.
#[derive(Clone)]
pub struct HashObj {
    kind: HashKind,
    key: Option<Vec<u8>>,
    state: State,
    /// The CryptoAPI value once `CryptGetHashParam(HP_HASHVAL)` read it.
    done: Option<Vec<u8>>,
}

impl HashObj {
    pub fn new(kind: HashKind, key: Option<&[u8]>) -> HashObj {
        HashObj { kind, key: key.map(<[u8]>::to_vec), state: State::new(kind, key), done: None }
    }

    pub fn update(&mut self, data: &[u8]) {
        self.state.update(data);
    }

    /// The digest; the object starts again with the same key.
    pub fn finish(&mut self) -> Vec<u8> {
        let fresh = State::new(self.kind, self.key.as_deref());
        let mut out = alloc::vec![0u8; self.kind.out()];
        core::mem::replace(&mut self.state, fresh).finish(&mut out);
        out
    }
}

impl Drop for HashObj {
    fn drop(&mut self) {
        if let Some(k) = &mut self.key {
            foddi_crypto::wipe(k);
        }
    }
}

/// A symmetric key. The key bytes are kept for GCM, whose functions take
/// them directly.
struct KeyObj {
    aes: Aes,
    secret: Vec<u8>,
    mode: Mode,
    /// The CBC chaining value when the program passes no IV.
    iv: [u8; 16],
}

impl Drop for KeyObj {
    fn drop(&mut self) {
        foddi_crypto::wipe(&mut self.secret);
    }
}

enum Object {
    Alg(Alg),
    Hash(Box<HashObj>),
    Key(Box<KeyObj>),
}

// ---- Handles ----------------------------------------------------------------

/// Handles are pointer-sized values far from anything a program maps.
const HANDLE_BASE: u64 = 0xB_0000_0000;

struct Table(UnsafeCell<Vec<Option<Object>>>);
// SAFETY: winrun runs one Windows thread at a time under its lock, and
// no function here calls out (and so unlocks) while it uses the table.
unsafe impl Sync for Table {}
static HANDLES: Table = Table(UnsafeCell::new(Vec::new()));

fn table() -> &'static mut Vec<Option<Object>> {
    // SAFETY: under the winrun lock (see `Table`).
    unsafe { &mut *HANDLES.0.get() }
}

fn insert(o: Object) -> u64 {
    let t = table();
    let i = match t.iter().position(Option::is_none) {
        Some(i) => i,
        None => {
            t.push(None);
            t.len() - 1
        }
    };
    t[i] = Some(o);
    HANDLE_BASE + 16 * i as u64
}

fn slot(h: u64) -> Option<&'static mut Option<Object>> {
    let i = h.checked_sub(HANDLE_BASE)?;
    if !i.is_multiple_of(16) {
        return None;
    }
    table().get_mut((i / 16) as usize)
}

fn get(h: u64) -> Option<&'static mut Object> {
    slot(h)?.as_mut()
}

fn remove(h: u64) -> Option<Object> {
    slot(h)?.take()
}

/// The algorithm behind a handle, including the pseudo-handles of
/// Windows 10 (`BCRYPT_SHA256_ALG_HANDLE` and the others).
fn alg(h: u64) -> Option<Alg> {
    let hash = |kind, hmac| Some(Alg::Hash { kind, hmac });
    match h {
        0x21 => hash(HashKind::Md5, false),
        0x31 => hash(HashKind::Sha1, false),
        0x41 => hash(HashKind::Sha256, false),
        0x51 => hash(HashKind::Sha384, false),
        0x61 => hash(HashKind::Sha512, false),
        0x81 => Some(Alg::Rng),
        0x91 => hash(HashKind::Md5, true),
        0xa1 => hash(HashKind::Sha1, true),
        0xb1 => hash(HashKind::Sha256, true),
        0xc1 => hash(HashKind::Sha384, true),
        0xd1 => hash(HashKind::Sha512, true),
        _ => match get(h)? {
            Object::Alg(a) => Some(*a),
            _ => None,
        },
    }
}

// ---- Buffers ----------------------------------------------------------------

/// `len` bytes at `p` (none when `p` is null).
fn input<'a>(p: *const u8, len: u32) -> &'a [u8] {
    if p.is_null() || len == 0 {
        return &[];
    }
    // SAFETY: the program passes a buffer of `len` bytes.
    unsafe { core::slice::from_raw_parts(p, len as usize) }
}

fn output<'a>(p: *mut u8, len: u32) -> &'a mut [u8] {
    if p.is_null() || len == 0 {
        return &mut [];
    }
    // SAFETY: the program passes a buffer of `len` bytes.
    unsafe { core::slice::from_raw_parts_mut(p, len as usize) }
}

fn put32(p: *mut u32, v: u32) {
    if !p.is_null() {
        // SAFETY: a ULONG the program passes.
        unsafe { p.write_unaligned(v) };
    }
}

fn put_handle(p: *mut u64, v: u64) {
    if !p.is_null() {
        // SAFETY: a handle the program passes.
        unsafe { p.write_unaligned(v) };
    }
}

fn wide(p: *const u16) -> String {
    // SAFETY: a NUL-terminated string of the program.
    utf16_to_string(unsafe { wstr(p) })
}

// ---- Algorithm providers ----------------------------------------------------

extern "win64" fn BCryptOpenAlgorithmProvider(
    handle: *mut u64,
    id: *const u16,
    _implementation: *const u16,
    flags: u32,
) -> NTSTATUS {
    if handle.is_null() || id.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let name = wide(id);
    let hmac = flags & BCRYPT_ALG_HANDLE_HMAC_FLAG != 0;
    let a = if let Some(kind) = HashKind::from_name(&name) {
        Alg::Hash { kind, hmac }
    } else {
        match (name.to_ascii_uppercase().as_str(), hmac) {
            ("AES", false) => Alg::Aes { mode: Mode::Cbc },
            ("RNG", false) => Alg::Rng,
            _ => return STATUS_NOT_FOUND,
        }
    };
    put_handle(handle, insert(Object::Alg(a)));
    STATUS_SUCCESS
}

extern "win64" fn BCryptCloseAlgorithmProvider(h: u64, _flags: u32) -> NTSTATUS {
    match get(h) {
        Some(Object::Alg(_)) => {
            remove(h);
            STATUS_SUCCESS
        }
        _ => STATUS_INVALID_HANDLE,
    }
}

extern "win64" fn BCryptGenRandom(h: u64, buf: *mut u8, len: u32, flags: u32) -> NTSTATUS {
    let ok = if h == 0 {
        flags & BCRYPT_USE_SYSTEM_PREFERRED_RNG != 0
    } else {
        matches!(alg(h), Some(Alg::Rng))
    };
    if !ok {
        return STATUS_INVALID_HANDLE;
    }
    if buf.is_null() && len != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    syscall::random(output(buf, len));
    STATUS_SUCCESS
}

// ---- Properties ---------------------------------------------------------------

/// A property value, as the bytes `BCryptGetProperty` copies out.
fn property(h: u64, name: &str) -> Result<Vec<u8>, NTSTATUS> {
    let dword = |v: u32| Ok(v.to_le_bytes().to_vec());
    let text = |s: &str| {
        Ok(s.encode_utf16().chain(Some(0)).flat_map(u16::to_le_bytes).collect::<Vec<u8>>())
    };
    let lengths = |min: u32, max: u32, inc: u32| {
        let mut v = Vec::with_capacity(12);
        for x in [min, max, inc] {
            v.extend_from_slice(&x.to_le_bytes());
        }
        Ok(v)
    };
    // Hash objects and keys answer for their algorithm, plus their own.
    let (a, key) = match get(h) {
        Some(Object::Hash(o)) => (Alg::Hash { kind: o.kind, hmac: o.key.is_some() }, None),
        Some(Object::Key(k)) => (Alg::Aes { mode: k.mode }, Some(k.secret.len())),
        _ => (alg(h).ok_or(STATUS_INVALID_HANDLE)?, None),
    };
    match (a, name) {
        (Alg::Hash { kind, .. }, "AlgorithmName") => text(kind.name()),
        (Alg::Hash { kind, .. }, "HashDigestLength") => dword(kind.out() as u32),
        (Alg::Hash { kind, .. }, "HashBlockLength") => dword(kind.block() as u32),
        (Alg::Hash { .. } | Alg::Aes { .. }, "ObjectLength") => dword(OBJECT_LENGTH),
        (Alg::Aes { .. }, "AlgorithmName") => text("AES"),
        (Alg::Aes { .. }, "BlockLength") => dword(16),
        (Alg::Aes { .. }, "KeyLengths") => lengths(128, 256, 64),
        (Alg::Aes { mode }, "ChainingMode") => text(mode.name()),
        (Alg::Aes { mode: Mode::Gcm }, "AuthTagLength") => lengths(12, 16, 1),
        (Alg::Aes { .. }, "KeyLength") if key.is_some() => dword(8 * key.unwrap_or(0) as u32),
        (Alg::Rng, "AlgorithmName") => text("RNG"),
        _ => Err(STATUS_NOT_SUPPORTED),
    }
}

extern "win64" fn BCryptGetProperty(
    h: u64,
    name: *const u16,
    out: *mut u8,
    size: u32,
    result: *mut u32,
    _flags: u32,
) -> NTSTATUS {
    if name.is_null() || result.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let value = match property(h, &wide(name)) {
        Ok(v) => v,
        Err(e) => return e,
    };
    put32(result, value.len() as u32);
    if out.is_null() {
        return STATUS_SUCCESS;
    }
    if (size as usize) < value.len() {
        return STATUS_BUFFER_TOO_SMALL;
    }
    output(out, size)[..value.len()].copy_from_slice(&value);
    STATUS_SUCCESS
}

extern "win64" fn BCryptSetProperty(
    h: u64,
    name: *const u16,
    value: *const u8,
    size: u32,
    _flags: u32,
) -> NTSTATUS {
    if name.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if wide(name) != "ChainingMode" {
        return STATUS_NOT_SUPPORTED;
    }
    let units: Vec<u16> = input(value, size)
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|&u| u != 0)
        .collect();
    let Some(mode) = Mode::from_name(&String::from_utf16_lossy(&units)) else {
        return STATUS_NOT_SUPPORTED;
    };
    match get(h) {
        Some(Object::Alg(Alg::Aes { mode: m })) => *m = mode,
        Some(Object::Key(k)) => k.mode = mode,
        _ => return STATUS_INVALID_HANDLE,
    }
    STATUS_SUCCESS
}

// ---- Hashes ---------------------------------------------------------------------

fn hash_alg(h: u64) -> Option<(HashKind, bool)> {
    match alg(h)? {
        Alg::Hash { kind, hmac } => Some((kind, hmac)),
        _ => None,
    }
}

extern "win64" fn BCryptCreateHash(
    h: u64,
    hash: *mut u64,
    _object: *mut u8,
    _object_size: u32,
    secret: *const u8,
    secret_size: u32,
    flags: u32,
) -> NTSTATUS {
    let Some((kind, hmac)) = hash_alg(h) else { return STATUS_INVALID_HANDLE };
    if hash.is_null() || flags & !BCRYPT_HASH_REUSABLE_FLAG != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    let key = hmac.then(|| input(secret, secret_size));
    put_handle(hash, insert(Object::Hash(Box::new(HashObj::new(kind, key)))));
    STATUS_SUCCESS
}

fn hash_obj(h: u64) -> Option<&'static mut HashObj> {
    match get(h)? {
        Object::Hash(o) => Some(o),
        _ => None,
    }
}

extern "win64" fn BCryptHashData(h: u64, data: *const u8, size: u32, _flags: u32) -> NTSTATUS {
    let Some(o) = hash_obj(h) else { return STATUS_INVALID_HANDLE };
    if data.is_null() && size != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    o.update(input(data, size));
    STATUS_SUCCESS
}

extern "win64" fn BCryptFinishHash(h: u64, out: *mut u8, size: u32, _flags: u32) -> NTSTATUS {
    let Some(o) = hash_obj(h) else { return STATUS_INVALID_HANDLE };
    if out.is_null() || size as usize != o.kind.out() {
        return STATUS_INVALID_PARAMETER;
    }
    output(out, size).copy_from_slice(&o.finish());
    STATUS_SUCCESS
}

extern "win64" fn BCryptDuplicateHash(
    h: u64,
    copy: *mut u64,
    _object: *mut u8,
    _object_size: u32,
    _flags: u32,
) -> NTSTATUS {
    let Some(o) = hash_obj(h) else { return STATUS_INVALID_HANDLE };
    if copy.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let dup = Box::new(o.clone());
    put_handle(copy, insert(Object::Hash(dup)));
    STATUS_SUCCESS
}

extern "win64" fn BCryptDestroyHash(h: u64) -> NTSTATUS {
    if hash_obj(h).is_none() {
        return STATUS_INVALID_HANDLE;
    }
    remove(h);
    STATUS_SUCCESS
}

/// The one-call hash (Windows 10).
extern "win64" fn BCryptHash(
    h: u64,
    secret: *const u8,
    secret_size: u32,
    data: *const u8,
    size: u32,
    out: *mut u8,
    out_size: u32,
) -> NTSTATUS {
    let Some((kind, hmac)) = hash_alg(h) else { return STATUS_INVALID_HANDLE };
    if out.is_null() || out_size as usize != kind.out() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut o = HashObj::new(kind, hmac.then(|| input(secret, secret_size)));
    o.update(input(data, size));
    output(out, out_size).copy_from_slice(&o.finish());
    STATUS_SUCCESS
}

extern "win64" fn BCryptDeriveKeyPBKDF2(
    prf: u64,
    password: *const u8,
    password_size: u32,
    salt: *const u8,
    salt_size: u32,
    iterations: u64,
    out: *mut u8,
    out_size: u32,
    _flags: u32,
) -> NTSTATUS {
    let Some((kind, true)) = hash_alg(prf) else { return STATUS_INVALID_HANDLE };
    if iterations == 0 || iterations > u32::MAX as u64 || out.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let (p, s, n) = (input(password, password_size), input(salt, salt_size), iterations as u32);
    let o = output(out, out_size);
    match kind {
        HashKind::Md5 => pbkdf2::<Md5>(p, s, n, o),
        HashKind::Sha1 => pbkdf2::<Sha1>(p, s, n, o),
        HashKind::Sha256 => pbkdf2::<Sha256>(p, s, n, o),
        HashKind::Sha384 => pbkdf2::<Sha384>(p, s, n, o),
        HashKind::Sha512 => pbkdf2::<Sha512>(p, s, n, o),
    }
    STATUS_SUCCESS
}

// ---- Symmetric keys ---------------------------------------------------------------

fn new_key(h: u64, secret: &[u8]) -> Result<u64, NTSTATUS> {
    let Some(Alg::Aes { mode }) = alg(h) else { return Err(STATUS_INVALID_HANDLE) };
    if ![16, 24, 32].contains(&secret.len()) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let k = KeyObj { aes: Aes::new(secret), secret: secret.to_vec(), mode, iv: [0; 16] };
    Ok(insert(Object::Key(Box::new(k))))
}

extern "win64" fn BCryptGenerateSymmetricKey(
    h: u64,
    key: *mut u64,
    _object: *mut u8,
    _object_size: u32,
    secret: *const u8,
    secret_size: u32,
    _flags: u32,
) -> NTSTATUS {
    if key.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    match new_key(h, input(secret, secret_size)) {
        Ok(k) => {
            put_handle(key, k);
            STATUS_SUCCESS
        }
        Err(e) => e,
    }
}

/// Imports a `BCRYPT_KEY_DATA_BLOB` (a header, then the key bytes).
extern "win64" fn BCryptImportKey(
    h: u64,
    _import_key: u64,
    blob_type: *const u16,
    key: *mut u64,
    _object: *mut u8,
    _object_size: u32,
    blob: *const u8,
    blob_size: u32,
    _flags: u32,
) -> NTSTATUS {
    if key.is_null() || blob_type.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if wide(blob_type) != "KeyDataBlob" {
        return STATUS_NOT_SUPPORTED;
    }
    let b = input(blob, blob_size);
    let word = |i: usize| b.get(i..i + 4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]));
    let (Some(magic), Some(1), Some(len)) = (word(0), word(4), word(8)) else {
        return STATUS_INVALID_PARAMETER;
    };
    if magic != BCRYPT_KEY_DATA_BLOB_MAGIC || b.len() != 12 + len as usize {
        return STATUS_INVALID_PARAMETER;
    }
    match new_key(h, &b[12..]) {
        Ok(k) => {
            put_handle(key, k);
            STATUS_SUCCESS
        }
        Err(e) => e,
    }
}

extern "win64" fn BCryptDestroyKey(h: u64) -> NTSTATUS {
    match get(h) {
        Some(Object::Key(_)) => {
            remove(h);
            STATUS_SUCCESS
        }
        _ => STATUS_INVALID_HANDLE,
    }
}

/// `BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO`, the GCM parameters.
struct AuthInfo {
    nonce: &'static [u8],
    aad: &'static [u8],
    tag: &'static mut [u8],
    flags: u32,
}

fn auth_info(p: *const u8) -> Result<AuthInfo, NTSTATUS> {
    if p.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    // SAFETY: the program passes the 88-byte structure.
    let (size, ptr_at, u32_at) = unsafe {
        (
            (p as *const u32).read_unaligned(),
            |o: usize| (p.add(o) as *const u64).read_unaligned() as *mut u8,
            |o: usize| (p.add(o) as *const u32).read_unaligned(),
        )
    };
    if size < 88 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let tag_len = u32_at(48);
    let tag = output(ptr_at(40), tag_len);
    if !(12..=16).contains(&tag.len()) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    Ok(AuthInfo {
        nonce: input(ptr_at(8), u32_at(16)),
        aad: input(ptr_at(24), u32_at(32)),
        tag,
        flags: u32_at(80),
    })
}

/// What one encrypt or decrypt call does.
struct Cipher<'a> {
    key: &'a mut KeyObj,
    data: &'a [u8],
    info: *const u8,
    iv: &'a mut [u8],
    out: *mut u8,
    out_size: u32,
    result: *mut u32,
    pad: bool,
}

fn crypt(c: Cipher, encrypt: bool) -> NTSTATUS {
    let Cipher { key, data, info, iv, out, out_size, result, pad } = c;
    if key.mode == Mode::Gcm {
        let a = match auth_info(info) {
            Ok(a) => a,
            Err(e) => return e,
        };
        if a.flags & BCRYPT_AUTH_MODE_CHAIN_CALLS_FLAG != 0 {
            return STATUS_NOT_SUPPORTED;
        }
        let Ok(nonce) = <[u8; 12]>::try_from(a.nonce) else {
            return STATUS_INVALID_PARAMETER;
        };
        put32(result, data.len() as u32);
        if out.is_null() {
            return STATUS_SUCCESS;
        }
        if (out_size as usize) < data.len() {
            return STATUS_BUFFER_TOO_SMALL;
        }
        let mut buf = data.to_vec();
        if encrypt {
            let tag = aes::seal(&key.secret, &nonce, a.aad, &mut buf);
            let n = a.tag.len();
            a.tag.copy_from_slice(&tag[..n]);
        } else if !aes::open(&key.secret, &nonce, a.aad, &mut buf, a.tag) {
            return STATUS_AUTH_TAG_MISMATCH;
        }
        output(out, out_size)[..buf.len()].copy_from_slice(&buf);
        return STATUS_SUCCESS;
    }
    // CBC and ECB.
    let cbc = key.mode == Mode::Cbc;
    if cbc && !iv.is_empty() && iv.len() != 16 {
        return STATUS_INVALID_PARAMETER;
    }
    let size = if encrypt && pad { (data.len() / 16 + 1) * 16 } else { data.len() };
    if !data.len().is_multiple_of(16) && !(encrypt && pad) {
        return STATUS_INVALID_BUFFER_SIZE;
    }
    if out.is_null() {
        put32(result, size as u32);
        return STATUS_SUCCESS;
    }
    if (out_size as usize) < size && !(pad && !encrypt) {
        put32(result, size as u32);
        return STATUS_BUFFER_TOO_SMALL;
    }
    let mut buf = data.to_vec();
    if encrypt && pad {
        let n = size - data.len();
        buf.resize(size, n as u8);
    }
    let mut chain = [0u8; 16];
    if cbc {
        chain.copy_from_slice(if iv.is_empty() { &key.iv } else { iv });
    }
    for block in buf.chunks_exact_mut(16) {
        let b: &mut [u8; 16] = block.try_into().expect("16-byte chunk");
        if encrypt {
            if cbc {
                b.iter_mut().zip(&chain).for_each(|(x, c)| *x ^= c);
            }
            key.aes.encrypt_block(b);
            chain = *b;
        } else {
            let saved = *b;
            key.aes.decrypt_block(b);
            if cbc {
                b.iter_mut().zip(&chain).for_each(|(x, c)| *x ^= c);
            }
            chain = saved;
        }
    }
    if cbc {
        if iv.is_empty() {
            key.iv = chain;
        } else {
            iv.copy_from_slice(&chain);
        }
    }
    if pad && !encrypt {
        let n = buf.last().copied().unwrap_or(0) as usize;
        if n == 0
            || n > 16
            || n > buf.len()
            || buf[buf.len() - n..].iter().any(|&x| x as usize != n)
        {
            return STATUS_INVALID_PARAMETER;
        }
        buf.truncate(buf.len() - n);
        if (out_size as usize) < buf.len() {
            put32(result, buf.len() as u32);
            return STATUS_BUFFER_TOO_SMALL;
        }
    }
    output(out, out_size)[..buf.len()].copy_from_slice(&buf);
    put32(result, buf.len() as u32);
    STATUS_SUCCESS
}

fn cipher_call(
    h: u64,
    data: *const u8,
    size: u32,
    info: *const u8,
    iv: *mut u8,
    iv_size: u32,
    out: *mut u8,
    out_size: u32,
    result: *mut u32,
    flags: u32,
    encrypt: bool,
) -> NTSTATUS {
    let Some(Object::Key(key)) = get(h) else { return STATUS_INVALID_HANDLE };
    if result.is_null() || (data.is_null() && size != 0) {
        return STATUS_INVALID_PARAMETER;
    }
    let c = Cipher {
        key,
        data: input(data, size),
        info,
        iv: output(iv, iv_size),
        out,
        out_size,
        result,
        pad: flags & BCRYPT_BLOCK_PADDING != 0,
    };
    crypt(c, encrypt)
}

extern "win64" fn BCryptEncrypt(
    h: u64,
    data: *const u8,
    size: u32,
    info: *const u8,
    iv: *mut u8,
    iv_size: u32,
    out: *mut u8,
    out_size: u32,
    result: *mut u32,
    flags: u32,
) -> NTSTATUS {
    cipher_call(h, data, size, info, iv, iv_size, out, out_size, result, flags, true)
}

extern "win64" fn BCryptDecrypt(
    h: u64,
    data: *const u8,
    size: u32,
    info: *const u8,
    iv: *mut u8,
    iv_size: u32,
    out: *mut u8,
    out_size: u32,
    result: *mut u32,
    flags: u32,
) -> NTSTATUS {
    cipher_call(h, data, size, info, iv, iv_size, out, out_size, result, flags, false)
}

// ---- CryptoAPI (advapi32.dll) ---------------------------------------------------------

/// The CryptoAPI functions of advapi32.dll: providers are a formality
/// (every `CryptAcquireContext` gets the same one), hashes share the
/// objects above.
pub mod advapi {
    use super::*;
    use crate::process::set_last_error;

    exports! {
        CryptAcquireContextA, CryptAcquireContextW, CryptCreateHash, CryptDestroyHash,
        CryptDuplicateHash, CryptGenRandom, CryptGetHashParam, CryptHashData,
        CryptReleaseContext, SystemFunction036,
    }

    type BOOL = i32;
    const TRUE: BOOL = 1;
    const FALSE: BOOL = 0;

    const ERROR_INVALID_PARAMETER: u32 = 87;
    const ERROR_MORE_DATA: u32 = 234;
    const NTE_BAD_HASH: u32 = 0x8009_0002;
    const NTE_BAD_KEY: u32 = 0x8009_0003;
    const NTE_BAD_ALGID: u32 = 0x8009_0008;
    const NTE_BAD_TYPE: u32 = 0x8009_000A;
    const NTE_BAD_HASH_STATE: u32 = 0x8009_000C;
    const NTE_BAD_UID: u32 = 0x8009_0001;

    /// The one cryptographic provider handle.
    const PROVIDER: u64 = HANDLE_BASE - 16;

    const HP_ALGID: u32 = 1;
    const HP_HASHVAL: u32 = 2;
    const HP_HASHSIZE: u32 = 4;

    fn fail(code: u32) -> BOOL {
        set_last_error(code);
        FALSE
    }

    fn acquire(prov: *mut u64) -> BOOL {
        if prov.is_null() {
            return fail(ERROR_INVALID_PARAMETER);
        }
        put_handle(prov, PROVIDER);
        TRUE
    }

    extern "win64" fn CryptAcquireContextA(
        prov: *mut u64,
        _container: *const u8,
        _provider: *const u8,
        _kind: u32,
        _flags: u32,
    ) -> BOOL {
        acquire(prov)
    }

    extern "win64" fn CryptAcquireContextW(
        prov: *mut u64,
        _container: *const u16,
        _provider: *const u16,
        _kind: u32,
        _flags: u32,
    ) -> BOOL {
        acquire(prov)
    }

    extern "win64" fn CryptReleaseContext(prov: u64, _flags: u32) -> BOOL {
        if prov != PROVIDER {
            return fail(NTE_BAD_UID);
        }
        TRUE
    }

    extern "win64" fn CryptGenRandom(prov: u64, len: u32, buf: *mut u8) -> BOOL {
        if prov != PROVIDER {
            return fail(NTE_BAD_UID);
        }
        if buf.is_null() && len != 0 {
            return fail(ERROR_INVALID_PARAMETER);
        }
        syscall::random(output(buf, len));
        TRUE
    }

    /// `RtlGenRandom`, which advapi32 exports under this name.
    extern "win64" fn SystemFunction036(buf: *mut u8, len: u32) -> u8 {
        syscall::random(output(buf, len));
        1
    }

    fn algid(kind: HashKind) -> u32 {
        match kind {
            HashKind::Md5 => 0x8003,
            HashKind::Sha1 => 0x8004,
            HashKind::Sha256 => 0x800c,
            HashKind::Sha384 => 0x800d,
            HashKind::Sha512 => 0x800e,
        }
    }

    extern "win64" fn CryptCreateHash(
        prov: u64,
        id: u32,
        key: u64,
        _flags: u32,
        hash: *mut u64,
    ) -> BOOL {
        if prov != PROVIDER {
            return fail(NTE_BAD_UID);
        }
        if key != 0 {
            return fail(NTE_BAD_KEY);
        }
        let kind = match id {
            0x8003 => HashKind::Md5,
            0x8004 => HashKind::Sha1,
            0x800c => HashKind::Sha256,
            0x800d => HashKind::Sha384,
            0x800e => HashKind::Sha512,
            _ => return fail(NTE_BAD_ALGID),
        };
        if hash.is_null() {
            return fail(ERROR_INVALID_PARAMETER);
        }
        put_handle(hash, insert(Object::Hash(Box::new(HashObj::new(kind, None)))));
        TRUE
    }

    extern "win64" fn CryptHashData(h: u64, data: *const u8, len: u32, _flags: u32) -> BOOL {
        let Some(o) = hash_obj(h) else { return fail(NTE_BAD_HASH) };
        if o.done.is_some() {
            return fail(NTE_BAD_HASH_STATE);
        }
        o.update(input(data, len));
        TRUE
    }

    extern "win64" fn CryptGetHashParam(
        h: u64,
        param: u32,
        data: *mut u8,
        len: *mut u32,
        _flags: u32,
    ) -> BOOL {
        let Some(o) = hash_obj(h) else { return fail(NTE_BAD_HASH) };
        if len.is_null() {
            return fail(ERROR_INVALID_PARAMETER);
        }
        let value = match param {
            HP_ALGID => algid(o.kind).to_le_bytes().to_vec(),
            HP_HASHSIZE => (o.kind.out() as u32).to_le_bytes().to_vec(),
            HP_HASHVAL => {
                if o.done.is_none() {
                    o.done = Some(o.finish());
                }
                o.done.clone().unwrap_or_default()
            }
            _ => return fail(NTE_BAD_TYPE),
        };
        // SAFETY: a DWORD the program passes.
        let room = unsafe { len.read_unaligned() } as usize;
        put32(len, value.len() as u32);
        if data.is_null() {
            return TRUE;
        }
        if room < value.len() {
            return fail(ERROR_MORE_DATA);
        }
        output(data, value.len() as u32).copy_from_slice(&value);
        TRUE
    }

    extern "win64" fn CryptDuplicateHash(
        h: u64,
        _reserved: *mut u32,
        _flags: u32,
        copy: *mut u64,
    ) -> BOOL {
        let Some(o) = hash_obj(h) else { return fail(NTE_BAD_HASH) };
        if copy.is_null() {
            return fail(ERROR_INVALID_PARAMETER);
        }
        let dup = Box::new(o.clone());
        put_handle(copy, insert(Object::Hash(dup)));
        TRUE
    }

    extern "win64" fn CryptDestroyHash(h: u64) -> BOOL {
        if hash_obj(h).is_none() {
            return fail(NTE_BAD_HASH);
        }
        remove(h);
        TRUE
    }
}

/// BCRYPTPRIMITIVES.dll: `ProcessPrng`, the process's random number
/// generator, which newer programs (Chromium) take from it directly.
pub mod primitives {
    use super::*;

    exports! { ProcessPrng }

    /// Fills `len` bytes at `buf` with random bytes. Documented never to
    /// fail: it always returns TRUE.
    extern "win64" fn ProcessPrng(buf: *mut u8, len: usize) -> i32 {
        let mut done = 0;
        while done < len {
            let n = (len - done).min(1 << 20);
            // SAFETY: `buf + done` lies within the program's `len` bytes.
            syscall::random(output(unsafe { buf.add(done) }, n as u32));
            done += n;
        }
        1
    }
}
