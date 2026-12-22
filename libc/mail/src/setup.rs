//! Where the mail of an address lives, for the services people use most.
//! The names are those the services publish; for others a usual guess is
//! shown, which the user can change.

use alloc::format;
use alloc::string::String;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Service {
    /// Signed in with a code, through Microsoft Graph.
    Microsoft,
    /// IMAP and SMTP, with a password made for this app: the account's own
    /// password is refused.
    AppPassword(&'static str),
    /// IMAP and SMTP with the mailbox's password.
    Password,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Setup {
    pub service: Service,
    /// `host` or `host:port`; without a port 993 is meant.
    pub imap: String,
    /// Without a port 465 is meant; 587 starts with STARTTLS.
    pub smtp: String,
}

pub fn of(address: &str) -> Setup {
    let domain = address.rsplit('@').next().unwrap_or("").trim().to_ascii_lowercase();
    let base = domain.split('.').next().unwrap_or("");
    let with = |service, imap: &str, smtp: &str| Setup {
        service,
        imap: String::from(imap),
        smtp: String::from(smtp),
    };
    match domain.as_str() {
        "gmail.com" | "googlemail.com" => with(
            Service::AppPassword("https://myaccount.google.com/apppasswords"),
            "imap.gmail.com",
            "smtp.gmail.com",
        ),
        "icloud.com" | "me.com" | "mac.com" => with(
            Service::AppPassword("https://account.apple.com"),
            "imap.mail.me.com",
            "smtp.mail.me.com:587",
        ),
        "fastmail.com" | "fastmail.fm" => with(
            Service::AppPassword("https://app.fastmail.com/settings/security"),
            "imap.fastmail.com",
            "smtp.fastmail.com",
        ),
        "libero.it" => with(Service::Password, "imapmail.libero.it", "smtp.libero.it"),
        "outlook.com" | "outlook.it" | "msn.com" => with(Service::Microsoft, "", ""),
        // Yahoo! JAPAN is another company, with servers of its own.
        _ if base == "yahoo" && !domain.ends_with(".jp") => with(
            Service::AppPassword("https://login.yahoo.com/account/security"),
            "imap.mail.yahoo.com",
            "smtp.mail.yahoo.com",
        ),
        _ if base == "hotmail" || base == "live" => with(Service::Microsoft, "", ""),
        _ => Setup {
            service: Service::Password,
            imap: format!("imap.{domain}"),
            smtp: format!("smtp.{domain}"),
        },
    }
}

/// A server field as host and port.
pub fn server(s: &str, port: u16) -> Option<(String, u16)> {
    let s = s.trim();
    let (host, port) = match s.split_once(':') {
        Some((h, p)) => (h, p.parse().ok().filter(|p| *p > 0)?),
        None => (s, port),
    };
    let good = host.contains('.')
        && host.len() <= 253
        && host.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'.');
    good.then(|| (host.to_ascii_lowercase(), port))
}
