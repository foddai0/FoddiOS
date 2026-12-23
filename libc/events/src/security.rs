//! Security events (backlog SEC6, ADR-0078): which lines of the system
//! log are security events, and of what kind. `eventd` copies them to
//! `FoddiOS/security.log`; Settings shows it. Claude may read it only
//! through a redacting tool (ADR-0042).
//!
//! The rules name a source and a phrase of its text, so only the lines
//! the system's own servers print for these cases match. Sources are not
//! authenticated (the same holds for the journal): a program that prints
//! under another program's name can add lines, but it cannot remove any.

use crate::{Event, has};

/// What kind of security event a line is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// The firewall or a server refused a connection or a request from
    /// the network.
    Refused,
    /// A wrong password, or sign-in locked after too many.
    SignIn,
    /// A program or user asked for something it has no right to.
    Denied,
    /// An update, its signature or its checksum was refused.
    Update,
}

impl Kind {
    pub const ALL: [Kind; 4] = [Kind::Refused, Kind::SignIn, Kind::Denied, Kind::Update];

    /// The word in `security.log`.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Refused => "refused",
            Kind::SignIn => "sign-in",
            Kind::Denied => "denied",
            Kind::Update => "update",
        }
    }

    pub fn from_name(name: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.name() == name)
    }
}

/// Source, phrase in its text, kind.
const RULES: &[(&str, &str, Kind)] = &[
    ("authd", "wrong password", Kind::SignIn),
    ("authd", "wrong recovery code", Kind::SignIn),
    ("authd", "sign-in paused for ", Kind::SignIn),
    ("authd", "refused request ", Kind::Denied),
    ("netd", "firewall: blocked ", Kind::Refused),
    ("netd", "port scan from ", Kind::Refused),
    ("netd", "firewall: rule change refused", Kind::Denied),
    ("nfsd", "refused (NFS not allowed", Kind::Refused),
    ("smbd", "unsigned, badly signed or unencrypted request refused", Kind::Refused),
    ("smbd", "wrong password for ", Kind::SignIn),
    ("smbd", "sign-in refused", Kind::SignIn),
    ("smbd", " may not open share ", Kind::Denied),
    ("webadmin", "wrong user name or password", Kind::SignIn),
    ("webadmin", "sign-in locked", Kind::SignIn),
    ("storaged", "refused request ", Kind::Denied),
    ("updated", "manifest refused", Kind::Update),
    ("updated", "package refused", Kind::Update),
    ("updated", " refused: ", Kind::Update),
    ("updated", "size ", Kind::Update),
];

/// The kind of security event `e` is, or `None` for every other line.
pub fn kind(e: &Event) -> Option<Kind> {
    RULES.iter().find_map(|&(source, phrase, kind)| {
        (e.source == source
            && has(e.text, phrase)
            && (source != "updated" || has(e.text, "refused")))
        .then_some(kind)
    })
}

/// The kind of a line of `security.log` (`YYYY-MM-DD HH:MM:SS kind
/// source: text`).
pub fn log_kind(line: &str) -> Option<Kind> {
    Kind::from_name(line.get(20..)?.split(' ').next()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::classify;

    fn k(line: &str) -> Option<Kind> {
        kind(&classify(line))
    }

    #[test]
    fn kinds() {
        assert_eq!(
            k("netd: firewall: blocked TCP from 10.0.2.2 to port 22 (NoRule)"),
            Some(Kind::Refused)
        );
        assert_eq!(
            k("netd: warning: port scan from 10.0.2.2: 10 or more ports tried in 1 s, all blocked"),
            Some(Kind::Refused)
        );
        assert_eq!(
            k("netd: firewall: rule change refused: no administrator capability"),
            Some(Kind::Denied)
        );
        assert_eq!(
            k("nfsd: connection from 10.0.2.2 refused (NFS not allowed for it)"),
            Some(Kind::Refused)
        );
        assert_eq!(k("authd: wrong password"), Some(Kind::SignIn));
        assert_eq!(k("authd: wrong recovery code"), Some(Kind::SignIn));
        assert_eq!(k("authd: sign-in paused for 30 s"), Some(Kind::SignIn));
        assert_eq!(k("authd: refused request 6 from badge 0x1"), Some(Kind::Denied));
        assert_eq!(k("smbd: wrong password for 'admin'"), Some(Kind::SignIn));
        assert_eq!(k("smbd: 'anna' may not open share 'Disk'"), Some(Kind::Denied));
        assert_eq!(k("webadmin: wrong user name or password"), Some(Kind::SignIn));
        assert_eq!(
            k("webadmin: sign-in locked after too many wrong passwords"),
            Some(Kind::SignIn)
        );
        assert_eq!(k("storaged: refused request 7 from a limited client"), Some(Kind::Denied));
        assert_eq!(k("updated: manifest refused: Signature"), Some(Kind::Update));
        assert_eq!(k("updated: package refused: 100 bytes, checksum wrong"), Some(Kind::Update));
        assert_eq!(
            k("updated: app browser refused: Some(3) bytes, checksum wrong or short"),
            Some(Kind::Update)
        );
        assert_eq!(k("updated: app browser: size 99999999 refused"), Some(Kind::Update));
    }

    #[test]
    fn other_lines() {
        assert_eq!(k("netd: firewall: loaded 6 rule(s), ping answered for Local"), None);
        assert_eq!(k("authd: password accepted"), None);
        assert_eq!(k("smbd: 'admin' signed in (SMB 3.1.1, encrypted)"), None);
        assert_eq!(k("updated: package verified (100 bytes, SHA-256 and signature ok)"), None);
        assert_eq!(k("updated: up to date (0.2.2, size 3 MiB)"), None);
        // The phrase under another source's name is not the server's line.
        assert_eq!(k("files: firewall: blocked TCP from 10.0.2.2 to port 22"), None);
        assert_eq!(k("storaged: refused: disk 1 holds the running system"), None);
    }

    #[test]
    fn log_lines() {
        assert_eq!(
            log_kind("2026-12-18 14:02:11 sign-in smbd: wrong password for 'admin'"),
            Some(Kind::SignIn)
        );
        assert_eq!(
            log_kind("2026-12-18 14:02:11 refused netd: firewall: blocked"),
            Some(Kind::Refused)
        );
        assert_eq!(log_kind("short"), None);
    }
}
