//! The printf family's formatting, written from the C standard and
//! Microsoft's format specification documentation, plus the entry stubs
//! that turn a variadic Windows x64 call into a pointer to its arguments.
//!
//! Variadic calls in the Windows x64 convention: the first four arguments
//! travel in RCX, RDX, R8 and R9 (floating-point ones in both the integer
//! and the XMM register), the rest on the stack, and the caller always
//! reserves 32 bytes of "home" space for the four registers. Storing the
//! registers in their home slots therefore lays out every argument as an
//! array of 8-byte slots, which is exactly a Windows `va_list`.

use alloc::vec::Vec;
use core::fmt::Write;

/// A Windows `va_list`: a pointer to consecutive argument slots, 8 bytes
/// each for x64 programs. For 32-bit programs ([`VaList::new32`]) the
/// slots are 4 bytes, and 64-bit integers and doubles take two.
pub struct VaList {
    at: *const u8,
    slot: usize,
}

impl VaList {
    /// The arguments at `p`, as the running program lays them out: in
    /// 8-byte slots, or in 4-byte ones for a 32-bit program.
    pub fn new(p: *const u64) -> VaList {
        if crate::win32::active() {
            return VaList::new32(p as *const u32);
        }
        VaList { at: p as *const u8, slot: 8 }
    }

    /// The arguments of a 32-bit program, on its stack.
    pub fn new32(p: *const u32) -> VaList {
        VaList { at: p as *const u8, slot: 4 }
    }

    /// The size of an `int`, pointer or `size_t` argument slot.
    pub fn word(&self) -> usize {
        self.slot
    }

    fn take(&mut self, n: usize) -> u64 {
        // SAFETY: the program passed as many arguments as its format needs;
        // reading past them is the program's error, as on Windows.
        let v = unsafe {
            if n == 8 {
                (self.at as *const u64).read_unaligned()
            } else {
                (self.at as *const u32).read_unaligned() as u64
            }
        };
        // SAFETY: stays within (or one past) the argument area.
        self.at = unsafe { self.at.add(n) };
        v
    }

    /// An `int`, pointer or `size_t` argument.
    pub fn next(&mut self) -> u64 {
        self.take(self.slot)
    }

    /// A 64-bit integer argument.
    pub fn next_wide(&mut self) -> u64 {
        self.take(8)
    }

    pub fn next_f64(&mut self) -> f64 {
        f64::from_bits(self.take(8))
    }
}

/// Generates an exported variadic function: it stores the four argument
/// registers in their home slots and calls `$imp` with the fixed arguments
/// and a pointer to the first variadic one.
macro_rules! variadic {
    ($name:ident, 1, $imp:path) => { variadic!(@emit $name, "lea rdx, [rsp + 16]", $imp); };
    ($name:ident, 2, $imp:path) => { variadic!(@emit $name, "lea r8, [rsp + 24]", $imp); };
    ($name:ident, 3, $imp:path) => { variadic!(@emit $name, "lea r9, [rsp + 32]", $imp); };
    (@emit $name:ident, $lea:literal, $imp:path) => {
        unsafe extern "win64" {
            pub fn $name();
        }
        core::arch::global_asm!(
            concat!(".global ", stringify!($name)),
            concat!(stringify!($name), ":"),
            "mov [rsp + 8], rcx",
            "mov [rsp + 16], rdx",
            "mov [rsp + 24], r8",
            "mov [rsp + 32], r9",
            $lea,
            "sub rsp, 40",
            "call {imp}",
            "add rsp, 40",
            "ret",
            imp = sym $imp,
        );
    };
}
pub(crate) use variadic;

#[derive(Default, Clone, Copy)]
struct Spec {
    left: bool,
    plus: bool,
    space: bool,
    alt: bool,
    zero: bool,
    width: usize,
    precision: Option<usize>,
}

/// Output with a count of the bytes produced.
struct Out<'a> {
    sink: &'a mut dyn FnMut(&[u8]),
    count: usize,
}

impl Out<'_> {
    fn put(&mut self, b: &[u8]) {
        (self.sink)(b);
        self.count += b.len();
    }

    fn pad(&mut self, c: u8, n: usize) {
        for _ in 0..n {
            self.put(&[c]);
        }
    }

    /// Writes `prefix` (sign or 0x) and `body` padded to the width.
    fn field(&mut self, s: &Spec, prefix: &[u8], body: &[u8], zero_ok: bool) {
        let len = prefix.len() + body.len();
        let fill = s.width.saturating_sub(len);
        if s.left {
            self.put(prefix);
            self.put(body);
            self.pad(b' ', fill);
        } else if s.zero && zero_ok {
            self.put(prefix);
            self.pad(b'0', fill);
            self.put(body);
        } else {
            self.pad(b' ', fill);
            self.put(prefix);
            self.put(body);
        }
    }
}

/// A small fixed buffer implementing `fmt::Write`.
struct Buf {
    b: [u8; 400],
    n: usize,
}

impl Buf {
    fn new() -> Buf {
        Buf { b: [0; 400], n: 0 }
    }
    fn bytes(&self) -> &[u8] {
        &self.b[..self.n]
    }
}

impl Write for Buf {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let room = self.b.len() - self.n;
        let n = s.len().min(room);
        self.b[self.n..self.n + n].copy_from_slice(&s.as_bytes()[..n]);
        self.n += n;
        Ok(())
    }
}

fn digits(mut v: u64, base: u64, upper: bool, out: &mut [u8; 24]) -> usize {
    let set = if upper { b"0123456789ABCDEF" } else { b"0123456789abcdef" };
    let mut i = out.len();
    loop {
        i -= 1;
        out[i] = set[(v % base) as usize];
        v /= base;
        if v == 0 {
            break;
        }
    }
    let n = out.len() - i;
    out.copy_within(i.., 0);
    n
}

/// C-style exponent form of `v` with `p` fraction digits ("1.500000e+02").
fn exp_form(v: f64, p: usize, upper: bool) -> Buf {
    let mut raw = Buf::new();
    let _ = write!(raw, "{:.*e}", p, v);
    let text = raw.bytes();
    let e = text.iter().position(|&c| c == b'e').unwrap_or(text.len());
    let mut out = Buf::new();
    let _ = out.write_str(core::str::from_utf8(&text[..e]).unwrap_or("0"));
    let exp: i32 = core::str::from_utf8(&text[(e + 1).min(text.len())..])
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let _ = write!(
        out,
        "{}{}{:02}",
        if upper { 'E' } else { 'e' },
        if exp < 0 { '-' } else { '+' },
        exp.unsigned_abs()
    );
    out
}

fn strip_zeros(b: &mut Buf) {
    let text = b.bytes();
    let Some(dot) = text.iter().position(|&c| c == b'.') else { return };
    let exp = text.iter().position(|&c| c == b'e' || c == b'E').unwrap_or(text.len());
    let mut end = exp;
    while end > dot + 1 && text[end - 1] == b'0' {
        end -= 1;
    }
    if end == dot + 1 {
        end = dot;
    }
    let tail: Vec<u8> = text[exp..].to_vec();
    b.n = end;
    b.b[end..end + tail.len()].copy_from_slice(&tail);
    b.n += tail.len();
}

fn float(o: &mut Out, s: &Spec, conv: u8, v: f64) {
    let upper = conv.is_ascii_uppercase();
    let sign: &[u8] = if v.is_sign_negative() && !v.is_nan() {
        b"-"
    } else if s.plus {
        b"+"
    } else if s.space {
        b" "
    } else {
        b""
    };
    let a = v.abs();
    if !a.is_finite() {
        let t: &[u8] = match (a.is_nan(), upper) {
            (true, false) => b"nan",
            (true, true) => b"NAN",
            (false, false) => b"inf",
            (false, true) => b"INF",
        };
        o.field(s, sign, t, false);
        return;
    }
    let p = s.precision.unwrap_or(6);
    let mut body = match conv.to_ascii_lowercase() {
        b'f' => {
            let mut b = Buf::new();
            let _ = write!(b, "{:.*}", p, a);
            if s.alt && p == 0 {
                let _ = b.write_str(".");
            }
            b
        }
        b'e' => exp_form(a, p, upper),
        _ => {
            // %g: the shorter of %e and %f, as C defines it.
            let p = p.max(1);
            let x = if a == 0.0 {
                0
            } else {
                let e = exp_form(a, p - 1, false);
                let t = e.bytes();
                let at = t.iter().position(|&c| c == b'e').unwrap_or(0);
                core::str::from_utf8(&t[at + 1..])
                    .ok()
                    .and_then(|s| s.parse::<i32>().ok())
                    .unwrap_or(0)
            };
            let mut b = if (x as i64) < p as i64 && x >= -4 {
                let mut b = Buf::new();
                let _ = write!(b, "{:.*}", (p as i64 - 1 - x as i64) as usize, a);
                b
            } else {
                exp_form(a, p - 1, upper)
            };
            if !s.alt {
                strip_zeros(&mut b);
            }
            b
        }
    };
    // The decimal point of the C runtime's LC_NUMERIC locale.
    let point = super::nls::c_decimal_point();
    if point != b'.' {
        let n = body.n;
        for c in &mut body.b[..n] {
            if *c == b'.' {
                *c = point;
            }
        }
    }
    o.field(s, sign, body.bytes(), true);
}

/// Formats `fmt` with `args`, sending the bytes to `sink`; returns the
/// number of bytes produced.
///
/// # Safety
/// `fmt` is a NUL-terminated string and `args` holds the arguments it names.
pub unsafe fn format(fmt: *const u8, args: &mut VaList, sink: &mut dyn FnMut(&[u8])) -> usize {
    // SAFETY: the caller promises a NUL-terminated format string.
    let f = unsafe { super::cstr(fmt) };
    let mut o = Out { sink, count: 0 };
    let mut i = 0;
    while i < f.len() {
        let start = i;
        while i < f.len() && f[i] != b'%' {
            i += 1;
        }
        if i > start {
            o.put(&f[start..i]);
        }
        if i >= f.len() {
            break;
        }
        i += 1;
        let mut s = Spec::default();
        while i < f.len() {
            match f[i] {
                b'-' => s.left = true,
                b'+' => s.plus = true,
                b' ' => s.space = true,
                b'#' => s.alt = true,
                b'0' => s.zero = true,
                _ => break,
            }
            i += 1;
        }
        if i < f.len() && f[i] == b'*' {
            let w = args.next() as i32;
            if w < 0 {
                s.left = true;
            }
            s.width = w.unsigned_abs() as usize;
            i += 1;
        } else {
            while i < f.len() && f[i].is_ascii_digit() {
                s.width = s.width * 10 + (f[i] - b'0') as usize;
                i += 1;
            }
        }
        if i < f.len() && f[i] == b'.' {
            i += 1;
            if i < f.len() && f[i] == b'*' {
                let p = args.next() as i32;
                s.precision = (p >= 0).then_some(p as usize);
                i += 1;
            } else {
                let mut p = 0;
                while i < f.len() && f[i].is_ascii_digit() {
                    p = p * 10 + (f[i] - b'0') as usize;
                    i += 1;
                }
                s.precision = Some(p);
            }
        }
        // Length: hh h l ll L I I32 I64 z j t w.
        let mut size = 4; // bytes of an integer argument
        let mut wide = false;
        while let Some(&c) = f.get(i) {
            match c {
                b'h' => {
                    size = if f.get(i + 1) == Some(&b'h') {
                        i += 1;
                        1
                    } else {
                        2
                    }
                }
                b'l' => {
                    if f.get(i + 1) == Some(&b'l') {
                        i += 1;
                        size = 8;
                    } else {
                        // `long` is 32 bits on Windows; %ls and %lc are wide.
                        wide = true;
                    }
                }
                b'w' => wide = true,
                b'L' | b'q' | b'j' => size = 8,
                b'z' | b't' => size = args.word(),
                b'I' => {
                    if f[i + 1..].starts_with(b"64") {
                        i += 2;
                        size = 8;
                    } else if f[i + 1..].starts_with(b"32") {
                        i += 2;
                        size = 4;
                    } else {
                        size = args.word();
                    }
                }
                _ => break,
            }
            i += 1;
        }
        let Some(&conv) = f.get(i) else { break };
        i += 1;
        let mut d = [0u8; 24];
        match conv {
            b'd' | b'i' => {
                let raw = if size == 8 { args.next_wide() } else { args.next() };
                let v: i64 = match size {
                    1 => raw as i8 as i64,
                    2 => raw as i16 as i64,
                    4 => raw as i32 as i64,
                    _ => raw as i64,
                };
                let mut n = digits(v.unsigned_abs(), 10, false, &mut d);
                let sign: &[u8] = if v < 0 {
                    b"-"
                } else if s.plus {
                    b"+"
                } else if s.space {
                    b" "
                } else {
                    b""
                };
                let body = precise(&mut d, &mut n, s.precision);
                o.field(&s, sign, body, s.precision.is_none());
            }
            b'u' | b'x' | b'X' | b'o' => {
                let raw = if size == 8 { args.next_wide() } else { args.next() };
                let v = match size {
                    1 => raw as u8 as u64,
                    2 => raw as u16 as u64,
                    4 => raw as u32 as u64,
                    _ => raw,
                };
                let base = match conv {
                    b'u' => 10,
                    b'o' => 8,
                    _ => 16,
                };
                let mut n = digits(v, base, conv == b'X', &mut d);
                let prefix: &[u8] = match (s.alt && v != 0, conv) {
                    (true, b'x') => b"0x",
                    (true, b'X') => b"0X",
                    (true, b'o') => b"0",
                    _ => b"",
                };
                let body = precise(&mut d, &mut n, s.precision);
                o.field(&s, prefix, body, s.precision.is_none());
            }
            b'p' => {
                let v = args.next();
                let n = digits(v, 16, true, &mut d);
                let mut b = [b'0'; 16];
                b[16 - n..].copy_from_slice(&d[..n]);
                // Two digits per byte of a pointer: 16, or 8 in 32-bit code.
                let width = (args.word() * 2).max(n);
                o.field(&s, b"", &b[16 - width..], false);
            }
            b'c' | b'C' => {
                let v = args.next();
                let mut b = [0u8; 4];
                let bytes: &[u8] = if wide || conv == b'C' {
                    char::from_u32(v as u16 as u32).unwrap_or('?').encode_utf8(&mut b).as_bytes()
                } else {
                    b[0] = v as u8;
                    &b[..1]
                };
                o.field(&s, b"", bytes, false);
            }
            b's' | b'S' => {
                let p = args.next();
                if wide || conv == b'S' {
                    let text = if p == 0 {
                        alloc::string::String::from("(null)")
                    } else {
                        // SAFETY: a NUL-terminated UTF-16 string.
                        let w = unsafe { super::wstr(p as *const u16) };
                        let w = &w[..s.precision.map_or(w.len(), |m| m.min(w.len()))];
                        super::utf16_to_string(w)
                    };
                    o.field(&s, b"", text.as_bytes(), false);
                } else {
                    let text: &[u8] = if p == 0 {
                        b"(null)"
                    } else {
                        // SAFETY: a NUL-terminated string (or `precision` bytes).
                        unsafe { bounded(p as *const u8, s.precision) }
                    };
                    o.field(&s, b"", text, false);
                }
            }
            b'f' | b'F' | b'e' | b'E' | b'g' | b'G' => float(&mut o, &s, conv, args.next_f64()),
            b'a' | b'A' => {
                // Hexadecimal floats: rare; shown in %e form.
                float(&mut o, &s, if conv == b'a' { b'e' } else { b'E' }, args.next_f64())
            }
            b'n' => {
                // Disabled, as in Microsoft's C runtime by default.
                args.next();
            }
            b'%' => o.put(b"%"),
            other => o.put(&[b'%', other]),
        }
    }
    o.count
}

/// Applies an integer precision (minimum digits; ".0" prints nothing for 0).
fn precise<'a>(d: &'a mut [u8; 24], n: &mut usize, precision: Option<usize>) -> &'a [u8] {
    match precision {
        Some(0) if *n == 1 && d[0] == b'0' => &d[..0],
        Some(p) if p > *n && p <= 24 => {
            let pad = p - *n;
            d.copy_within(..*n, pad);
            d[..pad].fill(b'0');
            *n = p;
            &d[..p]
        }
        _ => &d[..*n],
    }
}

/// A string of at most `max` bytes, stopping at a NUL.
///
/// # Safety
/// `p` points at a NUL-terminated string or at least `max` bytes.
unsafe fn bounded<'a>(p: *const u8, max: Option<usize>) -> &'a [u8] {
    let mut n = 0;
    // SAFETY: as the caller promises.
    unsafe {
        while max.is_none_or(|m| n < m) && *p.add(n) != 0 {
            n += 1;
        }
        core::slice::from_raw_parts(p, n)
    }
}
