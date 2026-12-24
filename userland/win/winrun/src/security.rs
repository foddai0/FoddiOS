//! Security identifiers and access tokens, from Microsoft's public
//! documentation of the SID format and of the token functions
//! (ADR-0131).
//!
//! FoddiOS has one user account per Windows session, so every program
//! runs as the same Windows user: a fixed SID in the local machine's
//! domain, in the usual groups, at medium integrity, with the privileges
//! a standard user has. A program can make restricted copies of its
//! token (lower integrity, groups for deny only, restricting SIDs, fewer
//! privileges) and start a child with one (`CreateProcessAsUser`); the
//! child then reports that token as its own. FoddiOS does not check
//! Windows access rights against tokens: a token says what a program is
//! meant to be allowed, it does not limit it.

use crate::sync::{Kind, Waitable};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::fmt::Write;

/// A SID in its binary form: revision 1, the count of sub-authorities,
/// the 48-bit identifier authority (big-endian) and the sub-authorities
/// (little-endian).
pub type Sid = Vec<u8>;

/// A SID from its authority and sub-authorities.
pub fn sid(authority: u64, subs: &[u32]) -> Sid {
    let mut s = Vec::with_capacity(8 + 4 * subs.len());
    s.push(1);
    s.push(subs.len() as u8);
    s.extend_from_slice(&authority.to_be_bytes()[2..]);
    for v in subs {
        s.extend_from_slice(&v.to_le_bytes());
    }
    s
}

/// The length of a SID in the program's memory, if it is valid.
///
/// # Safety
/// `p` is null or points at memory the program owns.
pub unsafe fn sid_len(p: *const u8) -> Option<usize> {
    if p.is_null() {
        return None;
    }
    // SAFETY: the caller's pointer; the first two bytes come first.
    let (rev, n) = unsafe { (*p, *p.add(1)) };
    (rev == 1 && n <= 15).then_some(8 + 4 * n as usize)
}

/// Reads a SID from the program's memory.
///
/// # Safety
/// As for `sid_len`.
pub unsafe fn read_sid(p: *const u8) -> Option<Sid> {
    // SAFETY: forwarded.
    let len = unsafe { sid_len(p) }?;
    // SAFETY: a valid SID of `len` bytes.
    Some(unsafe { core::slice::from_raw_parts(p, len) }.to_vec())
}

/// The last sub-authority (the relative id), or 0.
pub fn rid(s: &[u8]) -> u32 {
    let n = s.get(1).copied().unwrap_or(0) as usize;
    if n == 0 || s.len() < 8 + 4 * n {
        return 0;
    }
    let at = 8 + 4 * (n - 1);
    u32::from_le_bytes([s[at], s[at + 1], s[at + 2], s[at + 3]])
}

/// "S-1-5-32-544".
pub fn to_string(s: &[u8]) -> String {
    let mut out = String::new();
    if s.len() < 8 {
        return out;
    }
    let mut auth = [0u8; 8];
    auth[2..].copy_from_slice(&s[2..8]);
    let _ = write!(out, "S-{}-{}", s[0], u64::from_be_bytes(auth));
    for c in s[8..].chunks_exact(4).take(s[1] as usize) {
        let _ = write!(out, "-{}", u32::from_le_bytes([c[0], c[1], c[2], c[3]]));
    }
    out
}

/// Parses "S-1-5-32-544" and the two-letter aliases programs use most.
pub fn parse(text: &str) -> Option<Sid> {
    let alias = match text {
        "WD" => Some(sid(1, &[0])),
        "BA" => Some(sid(5, &[32, 544])),
        "BU" => Some(sid(5, &[32, 545])),
        "SY" => Some(sid(5, &[18])),
        "AU" => Some(sid(5, &[11])),
        "IU" => Some(sid(5, &[4])),
        "RC" => Some(sid(5, &[12])),
        "LW" => Some(sid(16, &[0x1000])),
        "ME" => Some(sid(16, &[0x2000])),
        "HI" => Some(sid(16, &[0x3000])),
        "S1" => Some(sid(16, &[0x4000])),
        "AC" => Some(sid(15, &[2, 1])),
        _ => None,
    };
    if alias.is_some() {
        return alias;
    }
    let mut it = text.strip_prefix("S-").or_else(|| text.strip_prefix("s-"))?.split('-');
    if it.next()? != "1" {
        return None;
    }
    let authority: u64 = it.next()?.parse().ok().filter(|&a| a < 1 << 48)?;
    let subs: Vec<u32> = it.map(|p| p.parse().ok()).collect::<Option<_>>()?;
    (subs.len() <= 15).then(|| sid(authority, &subs))
}

/// The SID of the one Windows user, in a fixed machine domain. Made-up
/// values, the same on every FoddiOS machine, not taken from any real
/// system (as are the logon session's below).
pub fn user_sid() -> Sid {
    sid(5, &[21, 2001, 2002, 2003, 1001])
}

/// The machine domain's "None" group, the user's primary group.
pub fn primary_group() -> Sid {
    sid(5, &[21, 2001, 2002, 2003, 513])
}

/// The logon session's SID.
pub fn logon_sid() -> Sid {
    sid(5, &[5, 0, 0x3e7a1])
}

/// `SE_GROUP_*` attributes.
pub const GROUP_ENABLED_ALL: u32 = 0x7; // mandatory, enabled by default, enabled
pub const GROUP_ENABLED: u32 = 0x4;
pub const GROUP_DENY_ONLY: u32 = 0x10;
pub const GROUP_INTEGRITY: u32 = 0x20;
pub const GROUP_INTEGRITY_ENABLED: u32 = 0x40;
pub const GROUP_LOGON_ID: u32 = 0xC000_0000;

/// `SE_PRIVILEGE_*` attributes.
pub const PRIVILEGE_ENABLED_BY_DEFAULT: u32 = 0x1;
pub const PRIVILEGE_ENABLED: u32 = 0x2;
pub const PRIVILEGE_REMOVED: u32 = 0x4;

/// Privileges by name and LUID (the values Windows gives them).
pub const PRIVILEGES: &[(&str, u32)] = &[
    ("SeCreateTokenPrivilege", 2),
    ("SeAssignPrimaryTokenPrivilege", 3),
    ("SeLockMemoryPrivilege", 4),
    ("SeIncreaseQuotaPrivilege", 5),
    ("SeTcbPrivilege", 7),
    ("SeSecurityPrivilege", 8),
    ("SeTakeOwnershipPrivilege", 9),
    ("SeLoadDriverPrivilege", 10),
    ("SeSystemtimePrivilege", 12),
    ("SeBackupPrivilege", 17),
    ("SeRestorePrivilege", 18),
    ("SeShutdownPrivilege", 19),
    ("SeDebugPrivilege", 20),
    ("SeChangeNotifyPrivilege", 23),
    ("SeUndockPrivilege", 25),
    ("SeManageVolumePrivilege", 28),
    ("SeImpersonatePrivilege", 29),
    ("SeCreateGlobalPrivilege", 30),
    ("SeIncreaseWorkingSetPrivilege", 33),
    ("SeTimeZonePrivilege", 34),
    ("SeCreateSymbolicLinkPrivilege", 35),
];

pub const CHANGE_NOTIFY: u32 = 23;

/// Integrity levels: the relative id of the label SID S-1-16-x.
pub const INTEGRITY_MEDIUM: u32 = 0x2000;

/// `CreateRestrictedToken` flags kept in the token.
pub const WRITE_RESTRICTED: u32 = 0x8;

#[derive(Clone)]
pub struct Token {
    pub user: (Sid, u32),
    pub groups: Vec<(Sid, u32)>,
    pub restricted: Vec<(Sid, u32)>,
    pub privileges: Vec<(u32, u32)>,
    pub integrity: u32,
    /// `TOKEN_MANDATORY_POLICY`.
    pub policy: u32,
    pub flags: u32,
    /// A primary token, or an impersonation token at `level`.
    pub primary: bool,
    pub level: u32,
    pub id: u64,
}

static NEXT_ID: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0x4a00);

pub fn new_id() -> u64 {
    NEXT_ID.fetch_add(1, core::sync::atomic::Ordering::Relaxed)
}

impl Token {
    /// The token every program starts with.
    pub fn standard() -> Token {
        let groups = [
            (primary_group(), GROUP_ENABLED_ALL),
            (sid(1, &[0]), GROUP_ENABLED_ALL),
            (sid(5, &[32, 545]), GROUP_ENABLED_ALL),
            (sid(5, &[4]), GROUP_ENABLED_ALL),
            (sid(2, &[1]), GROUP_ENABLED_ALL),
            (sid(5, &[11]), GROUP_ENABLED_ALL),
            (sid(5, &[15]), GROUP_ENABLED_ALL),
            (logon_sid(), GROUP_ENABLED_ALL | GROUP_LOGON_ID),
            (sid(2, &[0]), GROUP_ENABLED_ALL),
        ];
        Token {
            user: (user_sid(), 0),
            groups: groups.into_iter().collect(),
            restricted: Vec::new(),
            privileges: alloc::vec![
                (19, 0),
                (CHANGE_NOTIFY, PRIVILEGE_ENABLED_BY_DEFAULT | PRIVILEGE_ENABLED),
                (25, 0),
                (33, 0),
                (34, 0),
            ],
            integrity: INTEGRITY_MEDIUM,
            policy: 3, // no write up, new process minimum
            flags: 0,
            primary: true,
            level: 0,
            id: new_id(),
        }
    }

    /// Whether `s` counts for this token in an access check: the user or
    /// an enabled group that is not for deny only, and, for a restricted
    /// token, also a restricting SID.
    pub fn has(&self, s: &[u8]) -> bool {
        let usable = |(g, a): &(Sid, u32)| g == s && a & GROUP_DENY_ONLY == 0;
        let normal = (self.user.0 == s && self.user.1 & GROUP_DENY_ONLY == 0)
            || self.groups.iter().any(|g| usable(g) && g.1 & GROUP_ENABLED != 0);
        normal && (self.restricted.is_empty() || self.restricted.iter().any(|(r, _)| r == s))
    }

    /// The token in the launch block of a child (`token=` part): what
    /// differs from the standard token.
    pub fn encode(&self) -> String {
        let list = |v: &[(Sid, u32)], out: &mut String| {
            for (i, (s, a)) in v.iter().enumerate() {
                let _ = write!(out, "{}{}:{a}", if i > 0 { "," } else { "" }, to_string(s));
            }
        };
        let mut out = String::new();
        let _ = write!(out, "{:x};{:x};{:x};", self.integrity, self.flags, self.user.1);
        let denied: Vec<(Sid, u32)> =
            self.groups.iter().filter(|(_, a)| a & GROUP_DENY_ONLY != 0).cloned().collect();
        list(&denied, &mut out);
        out.push(';');
        list(&self.restricted, &mut out);
        out.push(';');
        for (i, (luid, a)) in self.privileges.iter().enumerate() {
            let _ = write!(out, "{}{luid}:{a}", if i > 0 { "," } else { "" });
        }
        out
    }

    /// The token a child was started with (see `encode`).
    pub fn decode(text: &str) -> Option<Token> {
        let mut t = Token::standard();
        let mut it = text.split(';');
        t.integrity = u32::from_str_radix(it.next()?, 16).ok()?;
        t.flags = u32::from_str_radix(it.next()?, 16).ok()?;
        t.user.1 = u32::from_str_radix(it.next()?, 16).ok()?;
        let pairs = |p: &str| -> Option<Vec<(Sid, u32)>> {
            p.split(',')
                .filter(|x| !x.is_empty())
                .map(|x| {
                    let (s, a) = x.rsplit_once(':')?;
                    Some((parse(s)?, a.parse().ok()?))
                })
                .collect()
        };
        for (s, _) in pairs(it.next()?)? {
            if let Some(g) = t.groups.iter_mut().find(|g| g.0 == s) {
                g.1 = GROUP_DENY_ONLY | (g.1 & GROUP_LOGON_ID);
            }
        }
        t.restricted = pairs(it.next()?)?;
        t.privileges = it
            .next()?
            .split(',')
            .filter(|x| !x.is_empty())
            .map(|x| {
                let (l, a) = x.split_once(':')?;
                Some((l.parse().ok()?, a.parse().ok()?))
            })
            .collect::<Option<_>>()?;
        Some(t)
    }
}

/// This process's own token object and the threads that impersonate.
struct State {
    process: Option<Arc<Waitable>>,
    threads: Vec<(u32, Arc<Waitable>)>,
}

struct Shared(UnsafeCell<State>);

// SAFETY: only used under the winrun lock.
unsafe impl Sync for Shared {}

static STATE: Shared = Shared(UnsafeCell::new(State { process: None, threads: Vec::new() }));

fn state() -> &'static mut State {
    // SAFETY: under the winrun lock (or at start-up, before threads);
    // callers keep the reference only while they hold it.
    unsafe { &mut *STATE.0.get() }
}

/// Sets the token this process was started with (from the launch block).
pub fn start_with(token: Token) {
    state().process = Some(Arc::new(Waitable::new(Kind::Token(alloc::boxed::Box::new(token)))));
}

/// The process's token object.
pub fn process_token() -> Arc<Waitable> {
    state()
        .process
        .get_or_insert_with(|| {
            Arc::new(Waitable::new(Kind::Token(alloc::boxed::Box::new(Token::standard()))))
        })
        .clone()
}

/// The impersonation token of thread `id`, if it has one.
pub fn thread_token(id: u32) -> Option<Arc<Waitable>> {
    state().threads.iter().find(|(t, _)| *t == id).map(|(_, w)| w.clone())
}

/// Thread `id` impersonates `token` (`None`: reverts to the process's).
/// The object for a thread impersonating a copy of `t`.
pub fn impersonation(t: Token) -> Arc<Waitable> {
    let imp = Token { primary: false, level: t.level.max(2), ..t };
    Arc::new(Waitable::new(Kind::Token(alloc::boxed::Box::new(imp))))
}

pub fn set_thread_token(id: u32, token: Option<Arc<Waitable>>) {
    let s = state();
    s.threads.retain(|(t, _)| *t != id);
    if let Some(t) = token {
        s.threads.push((id, t));
    }
}

/// The token in effect for thread `id`.
pub fn effective(id: u32) -> Arc<Waitable> {
    thread_token(id).unwrap_or_else(process_token)
}

/// Runs `f` with the token behind a token object.
pub fn with<T>(w: &Waitable, f: impl FnOnce(&mut Token) -> T) -> Option<T> {
    match w.kind() {
        Kind::Token(t) => Some(f(t)),
        _ => None,
    }
}

/// Whether this process runs below medium integrity (with the token it
/// was started with, or lowered since).
pub fn below_medium() -> bool {
    let Some(w) = state().process.clone() else { return false };
    with(&w, |t| t.integrity < INTEGRITY_MEDIUM).unwrap_or(false)
}

/// The process's token, encoded for a child that inherits it, unless it
/// is the standard one.
pub fn inherited() -> Option<String> {
    let w = state().process.clone()?;
    with(&w, |t| t.encode())
}
