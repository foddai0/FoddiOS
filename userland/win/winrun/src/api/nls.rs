//! KERNEL32.dll, national language support: locales, comparing and
//! mapping strings, code pages, and date, time, number and currency
//! formats. Written from Microsoft's documentation of each function and of
//! the locale information constants (`LOCALE_*`), with the data of the
//! en-US and it-IT locales as Windows 10 has them (the values its
//! documented `LOCALE_*` defaults show).
//!
//! FoddiOS has two locales, matching its two interface languages. The
//! user's default follows the FoddiOS language; other English and Italian
//! locales (en-GB, it-CH...) are answered by these two, and other
//! languages are not valid locales.
//!
//! The ANSI and OEM code pages stay UTF-8 (`GetACP`), as on Windows set
//! to use UTF-8 everywhere: every `A` function of winrun takes UTF-8. The
//! legacy code pages 1252, 437 and 850 are available for conversions.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::kernel32::fail;
use super::{error, exports};
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};
use foddi_locale::Lang;

type BOOL = i32;
const TRUE: BOOL = 1;
const FALSE: BOOL = 0;

exports! {
    CompareStringA, CompareStringEx, CompareStringOrdinal, CompareStringW, GetCPInfo, GetCPInfoExW,
    GetCurrencyFormatA, GetCurrencyFormatEx, GetCurrencyFormatW, GetDateFormatA, GetDateFormatEx,
    GetDateFormatW, GetLocaleInfoA, GetLocaleInfoEx, GetLocaleInfoW, GetNumberFormatA,
    GetNumberFormatEx, GetNumberFormatW, GetSystemDefaultLCID, GetSystemDefaultLangID,
    GetSystemDefaultLocaleName, GetSystemDefaultUILanguage, GetThreadLocale, GetThreadUILanguage,
    GetTimeFormatA, GetTimeFormatEx, GetTimeFormatW, GetUserDefaultLCID, GetUserDefaultLangID,
    GetUserDefaultLocaleName, GetUserDefaultUILanguage, GetUserPreferredUILanguages,
    IsValidCodePage, IsValidLocale, IsValidLocaleName, LCIDToLocaleName, LCMapStringA,
    LCMapStringEx, LCMapStringW, LocaleNameToLCID, SetThreadLocale, SetThreadUILanguage, lstrcmpA,
    lstrcmpW, lstrcmpiA, lstrcmpiW,
}

// ---- The two locales ---------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
pub enum Locale {
    EnUs,
    ItIt,
}

const LCID_EN_US: u32 = 0x0409;
const LCID_IT_IT: u32 = 0x0410;
const LOCALE_SYSTEM_DEFAULT: u32 = 0x0800;
const LOCALE_USER_DEFAULT: u32 = 0x0400;
const LOCALE_INVARIANT: u32 = 0x007f;
const LOCALE_CUSTOM_DEFAULT: u32 = 0x0c00;
const LOCALE_CUSTOM_UI_DEFAULT: u32 = 0x1400;

/// The FoddiOS language, given to winrun at start.
fn ui_lang() -> Lang {
    Lang::from_index(libfoddi::start_args()[1] & 0xff)
}

fn user_default() -> Locale {
    match ui_lang() {
        Lang::Italian => Locale::ItIt,
        Lang::English => Locale::EnUs,
    }
}

/// `SetThreadLocale` (for the whole process here): 0 when not set.
static THREAD_LOCALE: AtomicU32 = AtomicU32::new(0);
static THREAD_UI_LANGUAGE: AtomicU32 = AtomicU32::new(0);

impl Locale {
    pub fn lcid(self) -> u32 {
        match self {
            Locale::EnUs => LCID_EN_US,
            Locale::ItIt => LCID_IT_IT,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Locale::EnUs => "en-US",
            Locale::ItIt => "it-IT",
        }
    }

    /// A locale identifier: English and Italian ones of any country, the
    /// defaults, and the invariant locale (answered as en-US).
    pub fn from_lcid(lcid: u32) -> Option<Locale> {
        match lcid {
            0
            | LOCALE_USER_DEFAULT
            | LOCALE_SYSTEM_DEFAULT
            | LOCALE_CUSTOM_DEFAULT
            | LOCALE_CUSTOM_UI_DEFAULT => Some(user_default()),
            LOCALE_INVARIANT => Some(Locale::EnUs),
            l => match l & 0x3ff {
                0x09 => Some(Locale::EnUs),
                0x10 => Some(Locale::ItIt),
                _ => None,
            },
        }
    }

    /// A locale name ("en-US", "it", "it_IT"); null means the user's
    /// default, "" the invariant locale.
    pub fn from_name(name: Option<&str>) -> Option<Locale> {
        let Some(name) = name else { return Some(user_default()) };
        if name.is_empty() {
            return Some(Locale::EnUs);
        }
        if name.eq_ignore_ascii_case("!x-sys-default-locale") {
            return Some(user_default());
        }
        let lang = name.split(['-', '_']).next().unwrap_or("");
        if lang.eq_ignore_ascii_case("en") {
            Some(Locale::EnUs)
        } else if lang.eq_ignore_ascii_case("it") {
            Some(Locale::ItIt)
        } else {
            None
        }
    }

    fn it(self) -> bool {
        self == Locale::ItIt
    }
}

const DAYS_EN: [&str; 7] =
    ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
const DAYS_IT: [&str; 7] =
    ["lunedì", "martedì", "mercoledì", "giovedì", "venerdì", "sabato", "domenica"];
const SHORT_DAYS_EN: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const SHORT_DAYS_IT: [&str; 7] = ["lun", "mar", "mer", "gio", "ven", "sab", "dom"];
const MONTHS_EN: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const MONTHS_IT: [&str; 12] = [
    "gennaio",
    "febbraio",
    "marzo",
    "aprile",
    "maggio",
    "giugno",
    "luglio",
    "agosto",
    "settembre",
    "ottobre",
    "novembre",
    "dicembre",
];
const SHORT_MONTHS_EN: [&str; 12] =
    ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const SHORT_MONTHS_IT: [&str; 12] =
    ["gen", "feb", "mar", "apr", "mag", "giu", "lug", "ago", "set", "ott", "nov", "dic"];

/// What `GetLocaleInfo` answers for `lctype` (without its flags).
fn info(l: Locale, lctype: u32) -> Option<String> {
    let it = l.it();
    let pick = |en: &str, itv: &str| Some(String::from(if it { itv } else { en }));
    match lctype {
        0x0001 => pick("0409", "0410"), // LOCALE_ILANGUAGE
        0x0002 | 0x0072 => pick("English (United States)", "Italian (Italy)"), // SLANGUAGE, SENGLISHDISPLAYNAME
        0x0073 => pick("English (United States)", "italiano (Italia)"),        // SNATIVEDISPLAYNAME
        0x0003 => pick("ENU", "ITA"),                                          // SABBREVLANGNAME
        0x0004 => pick("English", "italiano"),                                 // SNATIVELANGNAME
        0x0005 => pick("1", "39"),                                             // ICOUNTRY
        0x0006 => pick("United States", "Italy"),                              // SCOUNTRY
        0x0007 => pick("USA", "ITA"),                                          // SABBREVCTRYNAME
        0x0008 => pick("United States", "Italia"),                             // SNATIVECTRYNAME
        0x0009 => pick("0409", "0410"),                                        // IDEFAULTLANGUAGE
        0x000A => pick("1", "39"),                                             // IDEFAULTCOUNTRY
        0x000B => pick("437", "850"),                                          // IDEFAULTCODEPAGE
        0x000C => pick(",", ";"),                                              // SLIST
        0x000D => pick("1", "0"),                                              // IMEASURE
        0x000E => pick(".", ","),                                              // SDECIMAL
        0x000F => pick(",", "."),                                              // STHOUSAND
        0x0010 | 0x0018 => pick("3;0", "3;0"), // SGROUPING, SMONGROUPING
        0x0011 | 0x0019 => pick("2", "2"),     // IDIGITS, ICURRDIGITS
        0x0012 => pick("1", "1"),              // ILZERO
        0x0013 => pick("0123456789", "0123456789"), // SNATIVEDIGITS
        0x0014 => pick("$", "€"),              // SCURRENCY
        0x0015 => pick("USD", "EUR"),          // SINTLSYMBOL
        0x0016 => pick(".", ","),              // SMONDECIMALSEP
        0x0017 => pick(",", "."),              // SMONTHOUSANDSEP
        0x001A => pick("2", "2"),              // IINTLCURRDIGITS
        0x001B => pick("0", "3"),              // ICURRENCY
        0x001C => pick("1", "8"),              // INEGCURR
        0x001D => pick("/", "/"),              // SDATE
        0x001E => pick(":", ":"),              // STIME
        0x001F => pick("M/d/yyyy", "dd/MM/yyyy"), // SSHORTDATE
        0x0020 => pick("dddd, MMMM d, yyyy", "dddd d MMMM yyyy"), // SLONGDATE
        0x1006 => pick("MMMM yyyy", "MMMM yyyy"), // SYEARMONTH
        0x0021 => pick("0", "1"),              // IDATE
        0x0022 => pick("0", "1"),              // ILDATE
        0x0023 => pick("0", "1"),              // ITIME
        0x1005 => pick("0", "0"),              // ITIMEMARKPOSN
        0x0024 => pick("1", "1"),              // ICENTURY
        0x0025 => pick("0", "1"),              // ITLZERO
        0x0026 => pick("0", "1"),              // IDAYLZERO
        0x0027 => pick("0", "1"),              // IMONLZERO
        0x0028 => pick("AM", ""),              // S1159
        0x0029 => pick("PM", ""),              // S2359
        0x1003 => pick("h:mm:ss tt", "HH:mm:ss"), // STIMEFORMAT
        0x0079 => pick("h:mm tt", "HH:mm"),    // SSHORTTIME
        0x1004 => pick("1252", "1252"),        // IDEFAULTANSICODEPAGE
        0x1011 => pick("10000", "10000"),      // IDEFAULTMACCODEPAGE
        0x100A => pick("1", "9"),              // IPAPERSIZE: letter, A4
        0x100C => pick("6", "0"),              // IFIRSTDAYOFWEEK
        0x100D => pick("0", "2"),              // IFIRSTWEEKOFYEAR
        0x1001 => pick("English", "Italian"),  // SENGLISHLANGUAGENAME
        0x006f => pick("English", "Italian"),  // SLOCALIZEDLANGUAGENAME
        0x1002 => pick("United States", "Italy"), // SENGLISHCOUNTRYNAME
        0x1007 => pick("US Dollar", "Euro"),   // SENGCURRNAME
        0x1008 => pick("US Dollar", "euro"),   // SNATIVECURRNAME
        0x1010 => pick("1", "1"),              // INEGNUMBER
        0x0050 => pick("", ""),                // SPOSITIVESIGN
        0x0051 => pick("-", "-"),              // SNEGATIVESIGN
        0x0059 => pick("en", "it"),            // SISO639LANGNAME
        0x005A => pick("US", "IT"),            // SISO3166CTRYNAME
        0x0067 => pick("eng", "ita"),          // SISO639LANGNAME2
        0x0068 => pick("USA", "ITA"),          // SISO3166CTRYNAME2
        0x005C => pick("en-US", "it-IT"),      // SNAME
        0x006D => pick("en", "it"),            // SPARENT
        0x0074 => pick("NaN", "Non un numero reale"), // SNAN
        0x0075 => pick("Infinity", "+Infinito"), // SPOSINFINITY
        0x0076 => pick("-Infinity", "-Infinito"), // SNEGINFINITY
        0x1009 => pick("1", "1"),              // ICALENDARTYPE: Gregorian
        0x0078 => pick("ddd, MMM d, yyyy", "ddd d MMM yyyy"), // a long date with the day name; no program seen asks for it
        0x002A..=0x0030 => {
            let i = (lctype - 0x2A) as usize;
            pick(DAYS_EN[i], DAYS_IT[i])
        }
        0x0031..=0x0037 => {
            let i = (lctype - 0x31) as usize;
            pick(SHORT_DAYS_EN[i], SHORT_DAYS_IT[i])
        }
        0x0038..=0x0043 => {
            let i = (lctype - 0x38) as usize;
            pick(MONTHS_EN[i], MONTHS_IT[i])
        }
        0x0044..=0x004F => {
            let i = (lctype - 0x44) as usize;
            pick(SHORT_MONTHS_EN[i], SHORT_MONTHS_IT[i])
        }
        _ => None,
    }
}

const LOCALE_RETURN_NUMBER: u32 = 0x2000_0000;
const LOCALE_FLAGS: u32 = 0x8000_0000 | 0x4000_0000 | LOCALE_RETURN_NUMBER | 0x1000_0000;

/// Text out to a buffer of `cap` units, with its NUL: the count written,
/// or with `cap` 0 the count needed. Too small: `ERROR_INSUFFICIENT_BUFFER`.
fn out_text(text: &str, out: u64, cap: i32, wide: bool) -> i32 {
    let units: Vec<u16>;
    let (n, bytes): (usize, &[u8]) = if wide {
        units = text.encode_utf16().collect();
        (units.len(), &[])
    } else {
        units = Vec::new();
        (text.len(), text.as_bytes())
    };
    if cap == 0 {
        return n as i32 + 1;
    }
    if cap < 0 || out == 0 || n + 1 > cap as usize {
        return fail(error::INSUFFICIENT_BUFFER, 0);
    }
    // SAFETY: the program passed room for `cap` units.
    unsafe {
        if wide {
            core::ptr::copy_nonoverlapping(units.as_ptr(), out as *mut u16, n);
            (out as *mut u16).add(n).write_unaligned(0);
        } else {
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), out as *mut u8, n);
            (out as *mut u8).add(n).write(0);
        }
    }
    n as i32 + 1
}

fn locale_info(l: Option<Locale>, lctype: u32, out: u64, cap: i32, wide: bool) -> i32 {
    let Some(l) = l else { return fail(error::INVALID_PARAMETER, 0) };
    let Some(text) = info(l, lctype & !LOCALE_FLAGS) else { return fail(1004, 0) }; // ERROR_INVALID_FLAGS
    if lctype & LOCALE_RETURN_NUMBER != 0 {
        let Ok(n) = text.parse::<u32>() else { return fail(1004, 0) };
        // A DWORD in the buffer: 2 UTF-16 units or 4 bytes.
        let need = if wide { 2 } else { 4 };
        if cap == 0 {
            return need;
        }
        if out == 0 || cap < need {
            return fail(error::INSUFFICIENT_BUFFER, 0);
        }
        // SAFETY: room for a DWORD.
        unsafe { (out as *mut u32).write_unaligned(n) };
        return need;
    }
    out_text(&text, out, cap, wide)
}

fn name_arg(p: u64) -> Option<String> {
    (p != 0).then(|| crate::user::read_text(p, true))
}

extern "win64" fn GetLocaleInfoW(lcid: u32, lctype: u32, out: u64, cap: i32) -> i32 {
    locale_info(Locale::from_lcid(lcid), lctype, out, cap, true)
}

extern "win64" fn GetLocaleInfoA(lcid: u32, lctype: u32, out: u64, cap: i32) -> i32 {
    locale_info(Locale::from_lcid(lcid), lctype, out, cap, false)
}

extern "win64" fn GetLocaleInfoEx(name: u64, lctype: u32, out: u64, cap: i32) -> i32 {
    locale_info(Locale::from_name(name_arg(name).as_deref()), lctype, out, cap, true)
}

extern "win64" fn GetUserDefaultLCID() -> u32 {
    user_default().lcid()
}

extern "win64" fn GetSystemDefaultLCID() -> u32 {
    user_default().lcid()
}

extern "win64" fn GetUserDefaultLangID() -> u16 {
    user_default().lcid() as u16
}

extern "win64" fn GetSystemDefaultLangID() -> u16 {
    user_default().lcid() as u16
}

extern "win64" fn GetUserDefaultUILanguage() -> u16 {
    user_default().lcid() as u16
}

extern "win64" fn GetSystemDefaultUILanguage() -> u16 {
    user_default().lcid() as u16
}

extern "win64" fn GetThreadLocale() -> u32 {
    match THREAD_LOCALE.load(Ordering::Relaxed) {
        0 => user_default().lcid(),
        l => l,
    }
}

extern "win64" fn SetThreadLocale(lcid: u32) -> BOOL {
    match Locale::from_lcid(lcid) {
        Some(l) => {
            THREAD_LOCALE.store(l.lcid(), Ordering::Relaxed);
            TRUE
        }
        None => fail(error::INVALID_PARAMETER, FALSE),
    }
}

extern "win64" fn GetThreadUILanguage() -> u16 {
    match THREAD_UI_LANGUAGE.load(Ordering::Relaxed) {
        0 => user_default().lcid() as u16,
        l => l as u16,
    }
}

/// Returns the language set, or 0 for one that is not available.
extern "win64" fn SetThreadUILanguage(lang: u16) -> u16 {
    if lang == 0 {
        return GetThreadUILanguage();
    }
    match Locale::from_lcid(lang as u32) {
        Some(l) => {
            THREAD_UI_LANGUAGE.store(l.lcid(), Ordering::Relaxed);
            l.lcid() as u16
        }
        None => 0,
    }
}

extern "win64" fn GetUserDefaultLocaleName(out: u64, cap: i32) -> i32 {
    out_text(user_default().name(), out, cap, true)
}

extern "win64" fn GetSystemDefaultLocaleName(out: u64, cap: i32) -> i32 {
    out_text(user_default().name(), out, cap, true)
}

extern "win64" fn LCIDToLocaleName(lcid: u32, out: u64, cap: i32, _flags: u32) -> i32 {
    if lcid == LOCALE_INVARIANT {
        return out_text("", out, cap, true);
    }
    match Locale::from_lcid(lcid) {
        Some(l) => out_text(l.name(), out, cap, true),
        None => fail(error::INVALID_PARAMETER, 0),
    }
}

extern "win64" fn LocaleNameToLCID(name: u64, _flags: u32) -> u32 {
    let name = name_arg(name);
    if name.as_deref() == Some("") {
        return LOCALE_INVARIANT;
    }
    Locale::from_name(name.as_deref())
        .map_or_else(|| fail(error::INVALID_PARAMETER, 0), |l| l.lcid())
}

extern "win64" fn IsValidLocale(lcid: u32, _flags: u32) -> BOOL {
    Locale::from_lcid(lcid).is_some() as BOOL
}

extern "win64" fn IsValidLocaleName(name: u64) -> BOOL {
    (name != 0 && Locale::from_name(name_arg(name).as_deref()).is_some()) as BOOL
}

/// A double-NUL list with the one language of the interface.
pub(super) extern "win64" fn GetUserPreferredUILanguages(
    flags: u32,
    count: *mut u32,
    out: u64,
    cap: *mut u32,
) -> BOOL {
    const MUI_LANGUAGE_ID: u32 = 0x4;
    let l = user_default();
    let text = if flags & MUI_LANGUAGE_ID != 0 {
        alloc::format!("{:04X}", l.lcid())
    } else {
        l.name().into()
    };
    let units: Vec<u16> = text.encode_utf16().chain([0, 0]).collect();
    super::kernel32::store(count, 1);
    if cap.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    // SAFETY: the program passed a pointer to the buffer's size.
    let room = unsafe { cap.read_unaligned() } as usize;
    // SAFETY: as above.
    unsafe { cap.write_unaligned(units.len() as u32) };
    if out == 0 {
        return TRUE;
    }
    if room < units.len() {
        return fail(error::INSUFFICIENT_BUFFER, FALSE);
    }
    // SAFETY: the buffer holds `room` units.
    unsafe { core::ptr::copy_nonoverlapping(units.as_ptr(), out as *mut u16, units.len()) };
    TRUE
}

// ---- Comparing strings --------------------------------------------------------

const NORM_IGNORECASE: u32 = 0x1;
const NORM_IGNORENONSPACE: u32 = 0x2;
const NORM_IGNORESYMBOLS: u32 = 0x4;
const LINGUISTIC_IGNORECASE: u32 = 0x10;
const LINGUISTIC_IGNOREDIACRITIC: u32 = 0x20;
const SORT_STRINGSORT: u32 = 0x1000;
const SORT_DIGITSASNUMBERS: u32 = 0x8;
const CSTR_LESS_THAN: i32 = 1;
const CSTR_EQUAL: i32 = 2;
const CSTR_GREATER_THAN: i32 = 3;

/// The letter a Latin character is made from, and a number for its
/// accent (0 for none), for the letters of Western European languages.
fn base_letter(c: char) -> (char, u8) {
    const TABLE: &[(char, &str)] = &[
        ('a', "àáâãäåā"),
        ('c', "çćč"),
        ('e', "èéêëēė"),
        ('i', "ìíîïī"),
        ('n', "ñń"),
        ('o', "òóôõöøō"),
        ('u', "ùúûüū"),
        ('y', "ýÿ"),
        ('s', "šś"),
        ('z', "žźż"),
    ];
    let lower = c.to_lowercase().next().unwrap_or(c);
    for (base, accented) in TABLE {
        if let Some(i) = accented.chars().position(|a| a == lower) {
            return (*base, i as u8 + 1);
        }
    }
    (lower, 0)
}

/// Whether Windows sorts `c` as a symbol: in a word sort, hyphens and
/// apostrophes weigh nothing; other symbols come before digits and
/// letters.
fn is_symbol(c: char) -> bool {
    !c.is_alphanumeric() && !c.is_whitespace()
}

/// A sort key with three levels, as `LCMapString(LCMAP_SORTKEY)` gives:
/// base characters, then accents, then case (lower before upper), each
/// level ended by 0x01, the key by 0x00. Comparing two keys byte by byte
/// orders the strings as `CompareString` does.
fn sort_key(s: &[u16], flags: u32) -> Vec<u8> {
    let ignore_case = flags & (NORM_IGNORECASE | LINGUISTIC_IGNORECASE) != 0;
    let ignore_accents = flags & (NORM_IGNORENONSPACE | LINGUISTIC_IGNOREDIACRITIC) != 0;
    let word_sort = flags & SORT_STRINGSORT == 0;
    let mut primary = Vec::new();
    let mut accents = Vec::new();
    let mut cases = Vec::new();
    let chars: Vec<char> = core::char::decode_utf16(s.iter().copied())
        .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        i += 1;
        if word_sort && (c == '-' || c == '\'') {
            continue;
        }
        if flags & NORM_IGNORESYMBOLS != 0 && (is_symbol(c) || c.is_whitespace()) {
            continue;
        }
        // Groups: spaces and symbols, digits, letters, then the rest.
        let weight: u32 = if c.is_whitespace() {
            0x0100
        } else if is_symbol(c) {
            0x0200 + (c as u32).min(0xff)
        } else if c.is_ascii_digit() {
            if flags & SORT_DIGITSASNUMBERS != 0 {
                // A run of digits weighs as its number (up to 9 digits).
                let mut n: u32 = c as u32 - '0' as u32;
                while i < chars.len() && chars[i].is_ascii_digit() && n < 100_000_000 {
                    n = n * 10 + (chars[i] as u32 - '0' as u32);
                    i += 1;
                }
                primary.extend_from_slice(&[
                    0x0c,
                    (n >> 24) as u8,
                    (n >> 16) as u8,
                    (n >> 8) as u8,
                    n as u8,
                ]);
                accents.push(2);
                cases.push(2);
                continue;
            }
            0x0c00 + (c as u32 - '0' as u32)
        } else {
            let (base, accent) = base_letter(c);
            accents.push(if ignore_accents { 2 } else { 2 + accent });
            let upper = c.is_uppercase();
            cases.push(if ignore_case || !upper { 2 } else { 3 });
            let w = if base.is_ascii_lowercase() {
                0x1000 + (base as u32 - 'a' as u32) * 8
            } else {
                0x2000 + base as u32
            };
            primary.extend_from_slice(&[(w >> 8) as u8, w as u8]);
            continue;
        };
        primary.extend_from_slice(&[(weight >> 8) as u8, weight as u8]);
        accents.push(2);
        cases.push(2);
    }
    let mut key = primary;
    key.push(1);
    key.extend(accents.iter().rev().skip_while(|&&a| a == 2).collect::<Vec<_>>().into_iter().rev());
    key.push(1);
    key.extend(cases.iter().rev().skip_while(|&&a| a == 2).collect::<Vec<_>>().into_iter().rev());
    key.push(1);
    key.push(0);
    key
}

/// Compares like `CompareString`: 1 less, 2 equal, 3 greater.
pub fn compare(a: &[u16], b: &[u16], flags: u32) -> i32 {
    match sort_key(a, flags).cmp(&sort_key(b, flags)) {
        core::cmp::Ordering::Less => CSTR_LESS_THAN,
        core::cmp::Ordering::Equal => CSTR_EQUAL,
        core::cmp::Ordering::Greater => CSTR_GREATER_THAN,
    }
}

/// A string argument: `len` units, or NUL-terminated when negative.
fn units_arg(p: u64, len: i32) -> Vec<u16> {
    if p == 0 {
        return Vec::new();
    }
    // SAFETY: the program passed `len` units or a NUL-terminated string.
    unsafe {
        if len < 0 {
            super::wstr(p as *const u16).to_vec()
        } else {
            core::slice::from_raw_parts(p as *const u16, len as usize).to_vec()
        }
    }
}

/// A UTF-8 string argument as UTF-16.
fn ansi_arg(p: u64, len: i32) -> Vec<u16> {
    if p == 0 {
        return Vec::new();
    }
    // SAFETY: as above, in bytes.
    let bytes = unsafe {
        if len < 0 {
            super::cstr(p as *const u8)
        } else {
            core::slice::from_raw_parts(p as *const u8, len as usize)
        }
    };
    String::from_utf8_lossy(bytes).encode_utf16().collect()
}

extern "win64" fn CompareStringW(lcid: u32, flags: u32, a: u64, na: i32, b: u64, nb: i32) -> i32 {
    if Locale::from_lcid(lcid).is_none() || a == 0 || b == 0 {
        return fail(error::INVALID_PARAMETER, 0);
    }
    compare(&units_arg(a, na), &units_arg(b, nb), flags)
}

extern "win64" fn CompareStringA(lcid: u32, flags: u32, a: u64, na: i32, b: u64, nb: i32) -> i32 {
    if Locale::from_lcid(lcid).is_none() || a == 0 || b == 0 {
        return fail(error::INVALID_PARAMETER, 0);
    }
    compare(&ansi_arg(a, na), &ansi_arg(b, nb), flags)
}

#[allow(clippy::too_many_arguments)]
extern "win64" fn CompareStringEx(
    name: u64,
    flags: u32,
    a: u64,
    na: i32,
    b: u64,
    nb: i32,
    _version: u64,
    _reserved: u64,
    _param: u64,
) -> i32 {
    if Locale::from_name(name_arg(name).as_deref()).is_none() || a == 0 || b == 0 {
        return fail(error::INVALID_PARAMETER, 0);
    }
    compare(&units_arg(a, na), &units_arg(b, nb), flags)
}

/// Code unit by code unit; with `ignore_case`, after mapping to upper case.
extern "win64" fn CompareStringOrdinal(a: u64, na: i32, b: u64, nb: i32, ignore_case: BOOL) -> i32 {
    if a == 0 || b == 0 {
        return fail(error::INVALID_PARAMETER, 0);
    }
    let up = |s: Vec<u16>| -> Vec<u16> {
        if ignore_case == 0 {
            return s;
        }
        s.into_iter().map(super::ntdll::upcase).collect()
    };
    match up(units_arg(a, na)).cmp(&up(units_arg(b, nb))) {
        core::cmp::Ordering::Less => CSTR_LESS_THAN,
        core::cmp::Ordering::Equal => CSTR_EQUAL,
        core::cmp::Ordering::Greater => CSTR_GREATER_THAN,
    }
}

fn lstr(r: i32) -> i32 {
    r - 2
}

extern "win64" fn lstrcmpW(a: u64, b: u64) -> i32 {
    lstr(compare(&units_arg(a, -1), &units_arg(b, -1), 0))
}

extern "win64" fn lstrcmpiW(a: u64, b: u64) -> i32 {
    lstr(compare(&units_arg(a, -1), &units_arg(b, -1), NORM_IGNORECASE))
}

extern "win64" fn lstrcmpA(a: u64, b: u64) -> i32 {
    lstr(compare(&ansi_arg(a, -1), &ansi_arg(b, -1), 0))
}

extern "win64" fn lstrcmpiA(a: u64, b: u64) -> i32 {
    lstr(compare(&ansi_arg(a, -1), &ansi_arg(b, -1), NORM_IGNORECASE))
}

// ---- Mapping strings -----------------------------------------------------------

const LCMAP_LOWERCASE: u32 = 0x100;
const LCMAP_UPPERCASE: u32 = 0x200;
const LCMAP_SORTKEY: u32 = 0x400;

/// `LCMapString`: case mapping, or a sort key (bytes, whatever the
/// character size). Other mappings (width, kana, simplified Chinese)
/// leave the text as it is.
fn map_string(flags: u32, src: Vec<u16>, out: u64, cap: i32, wide: bool) -> i32 {
    if flags & LCMAP_SORTKEY != 0 {
        let key = sort_key(&src, flags);
        if cap == 0 {
            return key.len() as i32;
        }
        if out == 0 || (cap as usize) < key.len() {
            return fail(error::INSUFFICIENT_BUFFER, 0);
        }
        // SAFETY: the program passed `cap` bytes.
        unsafe { core::ptr::copy_nonoverlapping(key.as_ptr(), out as *mut u8, key.len()) };
        return key.len() as i32;
    }
    let text = String::from_utf16_lossy(&src);
    let mapped: String = if flags & LCMAP_UPPERCASE != 0 {
        text.chars().flat_map(char::to_uppercase).collect()
    } else if flags & LCMAP_LOWERCASE != 0 {
        text.chars().flat_map(char::to_lowercase).collect()
    } else {
        text
    };
    // The source's length is kept: no NUL is added unless it had one.
    let units: Vec<u16> = mapped.encode_utf16().collect();
    let n = if wide { units.len() } else { mapped.len() };
    if cap == 0 {
        return n as i32;
    }
    if out == 0 || (cap as usize) < n {
        return fail(error::INSUFFICIENT_BUFFER, 0);
    }
    // SAFETY: the program passed `cap` units.
    unsafe {
        if wide {
            core::ptr::copy_nonoverlapping(units.as_ptr(), out as *mut u16, n);
        } else {
            core::ptr::copy_nonoverlapping(mapped.as_ptr(), out as *mut u8, n);
        }
    }
    n as i32
}

/// With a negative length the NUL is part of the source (and the result).
fn with_nul(mut v: Vec<u16>, len: i32) -> Vec<u16> {
    if len < 0 {
        v.push(0);
    }
    v
}

extern "win64" fn LCMapStringW(
    lcid: u32,
    flags: u32,
    src: u64,
    len: i32,
    out: u64,
    cap: i32,
) -> i32 {
    if Locale::from_lcid(lcid).is_none() || src == 0 {
        return fail(error::INVALID_PARAMETER, 0);
    }
    let s = units_arg(src, len);
    let s = if flags & LCMAP_SORTKEY != 0 { s } else { with_nul(s, len) };
    map_string(flags, s, out, cap, true)
}

extern "win64" fn LCMapStringA(
    lcid: u32,
    flags: u32,
    src: u64,
    len: i32,
    out: u64,
    cap: i32,
) -> i32 {
    if Locale::from_lcid(lcid).is_none() || src == 0 {
        return fail(error::INVALID_PARAMETER, 0);
    }
    let s = ansi_arg(src, len);
    let s = if flags & LCMAP_SORTKEY != 0 { s } else { with_nul(s, len) };
    map_string(flags, s, out, cap, false)
}

#[allow(clippy::too_many_arguments)]
extern "win64" fn LCMapStringEx(
    name: u64,
    flags: u32,
    src: u64,
    len: i32,
    out: u64,
    cap: i32,
    _version: u64,
    _reserved: u64,
    _param: u64,
) -> i32 {
    if Locale::from_name(name_arg(name).as_deref()).is_none() || src == 0 {
        return fail(error::INVALID_PARAMETER, 0);
    }
    let s = units_arg(src, len);
    let s = if flags & LCMAP_SORTKEY != 0 { s } else { with_nul(s, len) };
    map_string(flags, s, out, cap, true)
}

// ---- Code pages -------------------------------------------------------------------

/// The upper halves (0x80..=0xFF) of the legacy single-byte code pages,
/// transcribed by hand from the published code page charts (the Unicode
/// Consortium's mapping tables and Microsoft's code page reference).
const CP1252_HIGH: [u16; 32] = [
    0x20AC, 0x0081, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039,
    0x0152, 0x008D, 0x017D, 0x008F, 0x0090, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014,
    0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0x009D, 0x017E, 0x0178,
];

const CP437_HIGH: [u16; 128] = [
    0x00C7, 0x00FC, 0x00E9, 0x00E2, 0x00E4, 0x00E0, 0x00E5, 0x00E7, 0x00EA, 0x00EB, 0x00E8, 0x00EF,
    0x00EE, 0x00EC, 0x00C4, 0x00C5, 0x00C9, 0x00E6, 0x00C6, 0x00F4, 0x00F6, 0x00F2, 0x00FB, 0x00F9,
    0x00FF, 0x00D6, 0x00DC, 0x00A2, 0x00A3, 0x00A5, 0x20A7, 0x0192, 0x00E1, 0x00ED, 0x00F3, 0x00FA,
    0x00F1, 0x00D1, 0x00AA, 0x00BA, 0x00BF, 0x2310, 0x00AC, 0x00BD, 0x00BC, 0x00A1, 0x00AB, 0x00BB,
    0x2591, 0x2592, 0x2593, 0x2502, 0x2524, 0x2561, 0x2562, 0x2556, 0x2555, 0x2563, 0x2551, 0x2557,
    0x255D, 0x255C, 0x255B, 0x2510, 0x2514, 0x2534, 0x252C, 0x251C, 0x2500, 0x253C, 0x255E, 0x255F,
    0x255A, 0x2554, 0x2569, 0x2566, 0x2560, 0x2550, 0x256C, 0x2567, 0x2568, 0x2564, 0x2565, 0x2559,
    0x2558, 0x2552, 0x2553, 0x256B, 0x256A, 0x2518, 0x250C, 0x2588, 0x2584, 0x258C, 0x2590, 0x2580,
    0x03B1, 0x00DF, 0x0393, 0x03C0, 0x03A3, 0x03C3, 0x00B5, 0x03C4, 0x03A6, 0x0398, 0x03A9, 0x03B4,
    0x221E, 0x03C6, 0x03B5, 0x2229, 0x2261, 0x00B1, 0x2265, 0x2264, 0x2320, 0x2321, 0x00F7, 0x2248,
    0x00B0, 0x2219, 0x00B7, 0x221A, 0x207F, 0x00B2, 0x25A0, 0x00A0,
];

const CP850_HIGH: [u16; 128] = [
    0x00C7, 0x00FC, 0x00E9, 0x00E2, 0x00E4, 0x00E0, 0x00E5, 0x00E7, 0x00EA, 0x00EB, 0x00E8, 0x00EF,
    0x00EE, 0x00EC, 0x00C4, 0x00C5, 0x00C9, 0x00E6, 0x00C6, 0x00F4, 0x00F6, 0x00F2, 0x00FB, 0x00F9,
    0x00FF, 0x00D6, 0x00DC, 0x00F8, 0x00A3, 0x00D8, 0x00D7, 0x0192, 0x00E1, 0x00ED, 0x00F3, 0x00FA,
    0x00F1, 0x00D1, 0x00AA, 0x00BA, 0x00BF, 0x00AE, 0x00AC, 0x00BD, 0x00BC, 0x00A1, 0x00AB, 0x00BB,
    0x2591, 0x2592, 0x2593, 0x2502, 0x2524, 0x00C1, 0x00C2, 0x00C0, 0x00A9, 0x2563, 0x2551, 0x2557,
    0x255D, 0x00A2, 0x00A5, 0x2510, 0x2514, 0x2534, 0x252C, 0x251C, 0x2500, 0x253C, 0x00E3, 0x00C3,
    0x255A, 0x2554, 0x2569, 0x2566, 0x2560, 0x2550, 0x256C, 0x00A4, 0x00F0, 0x00D0, 0x00CA, 0x00CB,
    0x00C8, 0x0131, 0x00CD, 0x00CE, 0x00CF, 0x2518, 0x250C, 0x2588, 0x2584, 0x00A6, 0x00CC, 0x2580,
    0x00D3, 0x00DF, 0x00D4, 0x00D2, 0x00F5, 0x00D5, 0x00B5, 0x00FE, 0x00DE, 0x00DA, 0x00DB, 0x00D9,
    0x00FD, 0x00DD, 0x00AF, 0x00B4, 0x00AD, 0x00B1, 0x2017, 0x00BE, 0x00B6, 0x00A7, 0x00F7, 0x00B8,
    0x00B0, 0x00A8, 0x00B7, 0x00B9, 0x00B3, 0x00B2, 0x25A0, 0x00A0,
];

pub const CP_UTF8: u32 = 65001;

/// A single-byte code page: what bytes 0x80..=0xFF are.
fn single_byte(cp: u32) -> Option<[u16; 128]> {
    let mut t = [0u16; 128];
    match cp {
        1252 => {
            t[..32].copy_from_slice(&CP1252_HIGH);
            for (i, v) in t.iter_mut().enumerate().skip(32) {
                *v = 0x80 + i as u16;
            }
        }
        28591 => {
            for (i, v) in t.iter_mut().enumerate() {
                *v = 0x80 + i as u16;
            }
        }
        437 => t = CP437_HIGH,
        850 => t = CP850_HIGH,
        // US-ASCII: no upper half (shown as '?' both ways).
        20127 => t = [0x3f; 128],
        _ => return None,
    }
    Some(t)
}

/// What a code page argument means: 0 (ANSI), 1 (OEM), 2 (Mac) and 3
/// (the thread's ANSI) are UTF-8 here.
pub fn effective(cp: u32) -> u32 {
    match cp {
        0..=3 | 42 => CP_UTF8,
        cp => cp,
    }
}

/// Decodes bytes of code page `cp`; `None` for an unknown code page (the
/// caller treats it as UTF-8, as before).
pub fn decode(cp: u32, bytes: &[u8]) -> Option<Vec<u16>> {
    let t = single_byte(effective(cp))?;
    Some(bytes.iter().map(|&b| if b < 0x80 { b as u16 } else { t[b as usize - 0x80] }).collect())
}

/// Encodes UTF-16 into code page `cp`: the bytes, and whether a character
/// had no byte and got `default` instead. `None` for code pages that are
/// not single-byte ones.
pub fn encode(cp: u32, units: &[u16], default: u8) -> Option<(Vec<u8>, bool)> {
    let t = single_byte(effective(cp))?;
    let mut defaulted = false;
    let mut out = Vec::with_capacity(units.len());
    for c in core::char::decode_utf16(units.iter().copied()) {
        let c = c.map_or(0xfffd, |c| c as u32);
        if c < 0x80 {
            out.push(c as u8);
        } else if let Some(i) = t.iter().position(|&u| u as u32 == c) {
            out.push(0x80 + i as u8);
        } else {
            out.push(default);
            defaulted = true;
        }
    }
    Some((out, defaulted))
}

extern "win64" fn IsValidCodePage(cp: u32) -> BOOL {
    (cp == CP_UTF8 || cp == 65000 || single_byte(cp).is_some()) as BOOL
}

/// CPINFO: MaxCharSize, DefaultChar[2], LeadByte[12].
fn cp_info(cp: u32) -> Option<[u8; 20]> {
    let cp = effective(cp);
    let mut b = [0u8; 20];
    if cp == CP_UTF8 {
        b[0..4].copy_from_slice(&4u32.to_le_bytes());
    } else if single_byte(cp).is_some() {
        b[0..4].copy_from_slice(&1u32.to_le_bytes());
    } else {
        return None;
    }
    b[4] = b'?';
    Some(b)
}

extern "win64" fn GetCPInfo(cp: u32, out: *mut u8) -> BOOL {
    match cp_info(cp) {
        Some(b) if !out.is_null() => {
            // SAFETY: the program passed a CPINFO (20 bytes).
            unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), out, 20) };
            TRUE
        }
        _ => fail(error::INVALID_PARAMETER, FALSE),
    }
}

/// CPINFOEXW: CPINFO, UnicodeDefaultChar, CodePage, CodePageName[260].
extern "win64" fn GetCPInfoExW(cp: u32, _flags: u32, out: *mut u8) -> BOOL {
    let Some(b) = cp_info(cp).filter(|_| !out.is_null()) else {
        return fail(error::INVALID_PARAMETER, FALSE);
    };
    let real = effective(cp);
    let name = match real {
        CP_UTF8 => "65001 (UTF-8)",
        1252 => "1252  (ANSI - Latin I)",
        437 => "437   (OEM - United States)",
        850 => "850   (OEM - Multilingual Latin I)",
        28591 => "28591 (ISO 8859-1 Latin I)",
        _ => "20127 (US-ASCII)",
    };
    // CPINFOEXW: the 18 bytes of CPINFO, UnicodeDefaultChar at 18,
    // CodePage at 20 and CodePageName[260] at 24.
    let mut ex = alloc::vec![0u8; 24 + 520];
    ex[..18].copy_from_slice(&b[..18]);
    ex[18..20].copy_from_slice(&0x3fu16.to_le_bytes());
    ex[20..24].copy_from_slice(&real.to_le_bytes());
    for (i, u) in name.encode_utf16().enumerate() {
        ex[24 + i * 2..26 + i * 2].copy_from_slice(&u.to_le_bytes());
    }
    // SAFETY: the program passed a CPINFOEXW.
    unsafe { core::ptr::copy_nonoverlapping(ex.as_ptr(), out, ex.len()) };
    TRUE
}

// ---- Dates and times --------------------------------------------------------------

/// The fields of a SYSTEMTIME that formats use.
struct Time {
    year: i64,
    month: u32,
    day: u32,
    /// 0 Monday .. 6 Sunday.
    weekday: usize,
    hour: u32,
    minute: u32,
    second: u32,
}

/// The program's SYSTEMTIME, or the local time now for null. `None` when
/// the date is not valid.
fn time_arg(p: *const u16) -> Option<Time> {
    let (year, month, day, hour, minute, second) = if p.is_null() {
        let t = foddi_locale::time::local(
            libfoddi::syscall::time_zone(),
            libfoddi::syscall::time_now_ms(),
        );
        (t.year, t.month, t.day, t.hour, t.minute, t.second)
    } else {
        // SAFETY: the program passed a SYSTEMTIME (8 WORDs).
        let w = |i: usize| unsafe { p.add(i).read_unaligned() };
        (w(0) as i64, w(1) as u32, w(3) as u32, w(4) as u32, w(5) as u32, w(6) as u32)
    };
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let days_in = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if !(1..=12).contains(&month)
        || day == 0
        || day > days_in[month as usize - 1]
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    let days = foddi_locale::time::days_from_civil(year, month, day);
    // 1970-01-01 was a Thursday (index 3 from Monday).
    let weekday = (days + 3).rem_euclid(7) as usize;
    Some(Time { year, month, day, weekday, hour, minute, second })
}

/// Day names, `weekday` from 0 for Sunday as C counts.
pub fn day_name(l: Locale, weekday: usize, short: bool) -> &'static str {
    let i = (weekday + 6) % 7;
    match (l.it(), short) {
        (false, false) => DAYS_EN[i],
        (false, true) => SHORT_DAYS_EN[i],
        (true, false) => DAYS_IT[i],
        (true, true) => SHORT_DAYS_IT[i],
    }
}

/// Month names, `month` from 0 for January.
pub fn month_name(l: Locale, month: usize, short: bool) -> &'static str {
    let i = month % 12;
    match (l.it(), short) {
        (false, false) => MONTHS_EN[i],
        (false, true) => SHORT_MONTHS_EN[i],
        (true, false) => MONTHS_IT[i],
        (true, true) => SHORT_MONTHS_IT[i],
    }
}

/// A locale value as text (`GetLocaleInfo`), "" when there is none.
pub fn locale_text(l: Locale, lctype: u32) -> String {
    info(l, lctype).unwrap_or_default()
}

/// Formats a date (`date`) or time picture for the C runtime's strftime.
#[allow(clippy::too_many_arguments)]
pub fn format_picture(
    l: Locale,
    year: i64,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
    pic: &str,
    date: bool,
) -> String {
    let days = foddi_locale::time::days_from_civil(year, month, day);
    let weekday = (days + 3).rem_euclid(7) as usize;
    picture(l, &Time { year, month, day, weekday, hour, minute, second }, pic, date)
}

/// Expands a date or time picture. Letters are fields, `'...'` quotes
/// text (`''` is a quote), anything else is copied.
fn picture(l: Locale, t: &Time, pic: &str, date: bool) -> String {
    let it = l.it();
    let mut out = String::new();
    let chars: Vec<char> = pic.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\'' {
            i += 1;
            while i < chars.len() {
                if chars[i] == '\'' {
                    if chars.get(i + 1) == Some(&'\'') {
                        out.push('\'');
                        i += 2;
                        continue;
                    }
                    break;
                }
                out.push(chars[i]);
                i += 1;
            }
            i += 1;
            continue;
        }
        let mut n = 1;
        while chars.get(i + n) == Some(&c) {
            n += 1;
        }
        i += n;
        use core::fmt::Write;
        let hour12 = if t.hour.is_multiple_of(12) { 12 } else { t.hour % 12 };
        match (c, date) {
            ('d', true) => match n {
                1 => _ = write!(out, "{}", t.day),
                2 => _ = write!(out, "{:02}", t.day),
                3 => out.push_str(if it {
                    SHORT_DAYS_IT[t.weekday]
                } else {
                    SHORT_DAYS_EN[t.weekday]
                }),
                _ => out.push_str(if it { DAYS_IT[t.weekday] } else { DAYS_EN[t.weekday] }),
            },
            ('M', true) => {
                let m = t.month as usize - 1;
                match n {
                    1 => _ = write!(out, "{}", t.month),
                    2 => _ = write!(out, "{:02}", t.month),
                    3 => out.push_str(if it { SHORT_MONTHS_IT[m] } else { SHORT_MONTHS_EN[m] }),
                    _ => out.push_str(if it { MONTHS_IT[m] } else { MONTHS_EN[m] }),
                }
            }
            ('y', true) => match n {
                1 => _ = write!(out, "{}", t.year % 100),
                2 => _ = write!(out, "{:02}", t.year % 100),
                _ => _ = write!(out, "{:04}", t.year),
            },
            ('g', true) => out.push_str(if it { "d.C." } else { "A.D." }),
            ('h', false) => {
                _ = if n == 1 { write!(out, "{hour12}") } else { write!(out, "{hour12:02}") }
            }
            ('H', false) => {
                _ = if n == 1 { write!(out, "{}", t.hour) } else { write!(out, "{:02}", t.hour) }
            }
            ('m', false) => {
                _ = if n == 1 {
                    write!(out, "{}", t.minute)
                } else {
                    write!(out, "{:02}", t.minute)
                }
            }
            ('s', false) => {
                _ = if n == 1 {
                    write!(out, "{}", t.second)
                } else {
                    write!(out, "{:02}", t.second)
                }
            }
            ('t', false) => {
                let marker = info(l, if t.hour < 12 { 0x28 } else { 0x29 }).unwrap_or_default();
                if n == 1 {
                    out.extend(marker.chars().take(1));
                } else {
                    out.push_str(&marker);
                }
            }
            _ => {
                for _ in 0..n {
                    out.push(c);
                }
            }
        }
    }
    out
}

const DATE_SHORTDATE: u32 = 0x1;
const DATE_LONGDATE: u32 = 0x2;
const DATE_YEARMONTH: u32 = 0x8;
const TIME_NOMINUTESORSECONDS: u32 = 0x1;
const TIME_NOSECONDS: u32 = 0x2;
const TIME_NOTIMEMARKER: u32 = 0x4;
const TIME_FORCE24HOURFORMAT: u32 = 0x8;
const ERROR_INVALID_FLAGS: u32 = 1004;

fn date_format(
    l: Option<Locale>,
    flags: u32,
    time: *const u16,
    format: Option<String>,
    out: u64,
    cap: i32,
    wide: bool,
) -> i32 {
    let Some(l) = l else { return fail(error::INVALID_PARAMETER, 0) };
    let Some(t) = time_arg(time) else { return fail(error::INVALID_PARAMETER, 0) };
    let pic = match format {
        Some(f) => f,
        None => {
            let kind = if flags & DATE_LONGDATE != 0 {
                0x20
            } else if flags & DATE_YEARMONTH != 0 {
                0x1006
            } else {
                0x1F
            };
            if flags & DATE_SHORTDATE != 0 && flags & DATE_LONGDATE != 0 {
                return fail(ERROR_INVALID_FLAGS, 0);
            }
            info(l, kind).unwrap_or_default()
        }
    };
    out_text(&picture(l, &t, &pic, true), out, cap, wide)
}

fn time_format(
    l: Option<Locale>,
    flags: u32,
    time: *const u16,
    format: Option<String>,
    out: u64,
    cap: i32,
    wide: bool,
) -> i32 {
    let Some(l) = l else { return fail(error::INVALID_PARAMETER, 0) };
    let Some(t) = time_arg(time) else { return fail(error::INVALID_PARAMETER, 0) };
    let mut pic = format.unwrap_or_else(|| info(l, 0x1003).unwrap_or_default());
    // The flags take fields out of the picture with the separators and
    // spaces before them.
    let drop = |pic: &str, field: char| -> String {
        let mut out = String::new();
        let mut chars = pic.chars().peekable();
        while let Some(c) = chars.next() {
            if c == field {
                while chars.peek() == Some(&field) {
                    chars.next();
                }
                while out.ends_with([':', '.', ' ']) {
                    out.pop();
                }
            } else {
                out.push(c);
            }
        }
        out
    };
    if flags & (TIME_NOSECONDS | TIME_NOMINUTESORSECONDS) != 0 {
        pic = drop(&pic, 's');
    }
    if flags & TIME_NOMINUTESORSECONDS != 0 {
        pic = drop(&pic, 'm');
    }
    if flags & (TIME_NOTIMEMARKER | TIME_FORCE24HOURFORMAT) != 0 {
        pic = drop(&pic, 't').trim_end().into();
    }
    if flags & TIME_FORCE24HOURFORMAT != 0 {
        pic = pic.replace('h', "H");
    }
    out_text(&picture(l, &t, &pic, false), out, cap, wide)
}

fn text_arg(p: u64, wide: bool) -> Option<String> {
    (p != 0).then(|| crate::user::read_text(p, wide))
}

extern "win64" fn GetDateFormatW(
    lcid: u32,
    flags: u32,
    time: *const u16,
    format: u64,
    out: u64,
    cap: i32,
) -> i32 {
    date_format(Locale::from_lcid(lcid), flags, time, text_arg(format, true), out, cap, true)
}

extern "win64" fn GetDateFormatA(
    lcid: u32,
    flags: u32,
    time: *const u16,
    format: u64,
    out: u64,
    cap: i32,
) -> i32 {
    date_format(Locale::from_lcid(lcid), flags, time, text_arg(format, false), out, cap, false)
}

#[allow(clippy::too_many_arguments)]
extern "win64" fn GetDateFormatEx(
    name: u64,
    flags: u32,
    time: *const u16,
    format: u64,
    out: u64,
    cap: i32,
    _calendar: u64,
) -> i32 {
    date_format(
        Locale::from_name(name_arg(name).as_deref()),
        flags,
        time,
        text_arg(format, true),
        out,
        cap,
        true,
    )
}

extern "win64" fn GetTimeFormatW(
    lcid: u32,
    flags: u32,
    time: *const u16,
    format: u64,
    out: u64,
    cap: i32,
) -> i32 {
    time_format(Locale::from_lcid(lcid), flags, time, text_arg(format, true), out, cap, true)
}

extern "win64" fn GetTimeFormatA(
    lcid: u32,
    flags: u32,
    time: *const u16,
    format: u64,
    out: u64,
    cap: i32,
) -> i32 {
    time_format(Locale::from_lcid(lcid), flags, time, text_arg(format, false), out, cap, false)
}

extern "win64" fn GetTimeFormatEx(
    name: u64,
    flags: u32,
    time: *const u16,
    format: u64,
    out: u64,
    cap: i32,
) -> i32 {
    time_format(
        Locale::from_name(name_arg(name).as_deref()),
        flags,
        time,
        text_arg(format, true),
        out,
        cap,
        true,
    )
}

// ---- Numbers and money --------------------------------------------------------------

/// What NUMBERFMT and CURRENCYFMT say, or the locale's defaults.
struct NumberStyle {
    digits: usize,
    leading_zero: bool,
    /// Group sizes from the right ("3;0" is 3 repeated).
    grouping: u32,
    decimal: String,
    thousand: String,
    negative: u32,
    positive: u32,
    symbol: String,
}

fn style(l: Locale, money: bool) -> NumberStyle {
    let get = |t: u32| info(l, t).unwrap_or_default();
    let num = |t: u32| get(t).parse::<u32>().unwrap_or(0);
    NumberStyle {
        digits: num(if money { 0x19 } else { 0x11 }) as usize,
        leading_zero: num(0x12) != 0,
        grouping: 3,
        decimal: get(if money { 0x16 } else { 0x0E }),
        thousand: get(if money { 0x17 } else { 0x0F }),
        negative: num(if money { 0x1C } else { 0x1010 }),
        positive: num(0x1B),
        symbol: get(0x14),
    }
}

/// Reads a NUMBERFMT (money false) or CURRENCYFMT over `s`.
fn read_format(p: *const u8, s: &mut NumberStyle, money: bool, wide: bool) {
    // SAFETY: the program passed a NUMBERFMT or CURRENCYFMT: UINTs, then
    // string pointers, then UINTs.
    unsafe {
        let u = |o: usize| (p.add(o) as *const u32).read_unaligned();
        let ptr = |o: usize| (p.add(o) as *const u64).read_unaligned();
        s.digits = u(0) as usize;
        s.leading_zero = u(4) != 0;
        s.grouping = u(8);
        s.decimal = crate::user::read_text(ptr(16), wide);
        s.thousand = crate::user::read_text(ptr(24), wide);
        s.negative = u(32);
        if money {
            s.positive = u(36);
            s.symbol = crate::user::read_text(ptr(40), wide);
        }
    }
}

/// Rounds the decimal string `value` ("-1234.5678") and formats it.
/// `None` when it is not a number of the documented form.
fn format_number(value: &str, s: &NumberStyle, money: bool) -> Option<String> {
    let (negative, digits) = match value.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, value),
    };
    let (int, frac) = digits.split_once('.').unwrap_or((digits, ""));
    if int.is_empty() && frac.is_empty()
        || !int.bytes().all(|b| b.is_ascii_digit())
        || !frac.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    // Round half away from zero at `s.digits` decimals.
    let mut all: Vec<u8> = int.bytes().chain(frac.bytes()).map(|b| b - b'0').collect();
    let keep = int.len() + s.digits;
    while all.len() < keep {
        all.push(0);
    }
    let round_up = all.get(keep).is_some_and(|&d| d >= 5);
    all.truncate(keep);
    let mut int_len = int.len();
    if round_up {
        let mut i = all.len();
        loop {
            if i == 0 {
                all.insert(0, 1);
                int_len += 1;
                break;
            }
            i -= 1;
            if all[i] == 9 {
                all[i] = 0;
            } else {
                all[i] += 1;
                break;
            }
        }
    }
    let (ip, fp) = all.split_at(int_len);
    let mut ip: String =
        ip.iter().map(|d| (b'0' + d) as char).collect::<String>().trim_start_matches('0').into();
    if ip.is_empty() && (s.leading_zero || fp.is_empty()) {
        ip.push('0');
    }
    // Groups: "3" every three digits; 32 means 3 then 2 repeated (Indian).
    let groups: Vec<usize> = if s.grouping == 0 {
        Vec::new()
    } else {
        let g = alloc::format!("{}", s.grouping);
        g.bytes().map(|b| (b - b'0') as usize).collect()
    };
    let mut grouped = String::new();
    if groups.is_empty() || groups[0] == 0 {
        grouped = ip;
    } else {
        let digits: Vec<char> = ip.chars().collect();
        let mut sizes = groups.clone();
        let mut parts: Vec<String> = Vec::new();
        let mut end = digits.len();
        let mut gi = 0;
        while end > 0 {
            let size = sizes.get(gi).copied().unwrap_or(*sizes.last().unwrap());
            let size = if size == 0 { end } else { size };
            let start = end.saturating_sub(size);
            parts.push(digits[start..end].iter().collect());
            end = start;
            if gi + 1 < sizes.len() {
                gi += 1;
            }
            if sizes[gi] == 0 {
                sizes[gi] = end.max(1);
            }
        }
        for (i, p) in parts.iter().rev().enumerate() {
            if i > 0 {
                grouped.push_str(&s.thousand);
            }
            grouped.push_str(p);
        }
    }
    let mut number = grouped;
    if !fp.is_empty() {
        number.push_str(&s.decimal);
        number.extend(fp.iter().map(|d| (b'0' + d) as char));
    }
    let zero = all.iter().all(|&d| d == 0);
    let negative = negative && !zero;
    let sym = &s.symbol;
    Some(if !money {
        if !negative {
            number
        } else {
            match s.negative {
                0 => alloc::format!("({number})"),
                2 => alloc::format!("- {number}"),
                3 => alloc::format!("{number}-"),
                4 => alloc::format!("{number} -"),
                _ => alloc::format!("-{number}"),
            }
        }
    } else if !negative {
        match s.positive {
            1 => alloc::format!("{number}{sym}"),
            2 => alloc::format!("{sym} {number}"),
            3 => alloc::format!("{number} {sym}"),
            _ => alloc::format!("{sym}{number}"),
        }
    } else {
        match s.negative {
            0 => alloc::format!("({sym}{number})"),
            1 => alloc::format!("-{sym}{number}"),
            2 => alloc::format!("{sym}-{number}"),
            3 => alloc::format!("{sym}{number}-"),
            4 => alloc::format!("({number}{sym})"),
            5 => alloc::format!("-{number}{sym}"),
            6 => alloc::format!("{number}-{sym}"),
            7 => alloc::format!("{number}{sym}-"),
            8 => alloc::format!("-{number} {sym}"),
            9 => alloc::format!("-{sym} {number}"),
            10 => alloc::format!("{number} {sym}-"),
            11 => alloc::format!("{sym} {number}-"),
            12 => alloc::format!("{sym} -{number}"),
            13 => alloc::format!("{number}- {sym}"),
            14 => alloc::format!("({sym} {number})"),
            _ => alloc::format!("({number} {sym})"),
        }
    })
}

fn number(
    l: Option<Locale>,
    value: Option<String>,
    fmt: *const u8,
    out: u64,
    cap: i32,
    money: bool,
    wide: bool,
) -> i32 {
    let (Some(l), Some(value)) = (l, value) else { return fail(error::INVALID_PARAMETER, 0) };
    let mut s = style(l, money);
    if !fmt.is_null() {
        read_format(fmt, &mut s, money, wide);
    }
    match format_number(value.trim(), &s, money) {
        Some(text) => out_text(&text, out, cap, wide),
        None => fail(error::INVALID_PARAMETER, 0),
    }
}

extern "win64" fn GetNumberFormatW(
    lcid: u32,
    _flags: u32,
    value: u64,
    fmt: *const u8,
    out: u64,
    cap: i32,
) -> i32 {
    number(Locale::from_lcid(lcid), text_arg(value, true), fmt, out, cap, false, true)
}

extern "win64" fn GetNumberFormatA(
    lcid: u32,
    _flags: u32,
    value: u64,
    fmt: *const u8,
    out: u64,
    cap: i32,
) -> i32 {
    number(Locale::from_lcid(lcid), text_arg(value, false), fmt, out, cap, false, false)
}

extern "win64" fn GetNumberFormatEx(
    name: u64,
    _flags: u32,
    value: u64,
    fmt: *const u8,
    out: u64,
    cap: i32,
) -> i32 {
    number(
        Locale::from_name(name_arg(name).as_deref()),
        text_arg(value, true),
        fmt,
        out,
        cap,
        false,
        true,
    )
}

extern "win64" fn GetCurrencyFormatW(
    lcid: u32,
    _flags: u32,
    value: u64,
    fmt: *const u8,
    out: u64,
    cap: i32,
) -> i32 {
    number(Locale::from_lcid(lcid), text_arg(value, true), fmt, out, cap, true, true)
}

extern "win64" fn GetCurrencyFormatA(
    lcid: u32,
    _flags: u32,
    value: u64,
    fmt: *const u8,
    out: u64,
    cap: i32,
) -> i32 {
    number(Locale::from_lcid(lcid), text_arg(value, false), fmt, out, cap, true, false)
}

extern "win64" fn GetCurrencyFormatEx(
    name: u64,
    _flags: u32,
    value: u64,
    fmt: *const u8,
    out: u64,
    cap: i32,
) -> i32 {
    number(
        Locale::from_name(name_arg(name).as_deref()),
        text_arg(value, true),
        fmt,
        out,
        cap,
        true,
        true,
    )
}

// ---- The C runtime's locale -------------------------------------------------------

/// The C locale's LC_NUMERIC decimal point (`setlocale` in the C
/// runtimes): '.' until a program picks a locale.
static C_DECIMAL: AtomicU32 = AtomicU32::new(b'.' as u32);

pub fn c_decimal_point() -> u8 {
    C_DECIMAL.load(Ordering::Relaxed) as u8
}

/// What `setlocale` takes: "", "C", "en-US", "it_IT", "Italian_Italy.1252",
/// ".utf8"... The name it returns, or `None` for an unknown locale.
pub fn c_locale(name: &str) -> Option<(Option<Locale>, String)> {
    if name == "C" || name == "POSIX" {
        return Some((None, "C".into()));
    }
    let (base, _codeset) = name.split_once('.').unwrap_or((name, ""));
    let l = if base.is_empty() {
        user_default()
    } else if base.to_ascii_lowercase().starts_with("italian") {
        Locale::ItIt
    } else if base.to_ascii_lowercase().starts_with("english") {
        Locale::EnUs
    } else {
        Locale::from_name(Some(base))?
    };
    let full = match l {
        Locale::EnUs => "English_United States.utf8",
        Locale::ItIt => "Italian_Italy.utf8",
    };
    Some((Some(l), full.into()))
}

/// The C runtime chose `l` (or "C") for LC_NUMERIC.
pub fn set_c_numeric(l: Option<Locale>) {
    let dp = match l {
        Some(Locale::ItIt) => b',',
        _ => b'.',
    };
    C_DECIMAL.store(dp as u32, Ordering::Relaxed);
}
