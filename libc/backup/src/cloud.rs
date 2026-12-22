//! Cloud drives: Dropbox (API v2, app folder), Google Drive (API v3,
//! `drive.file`: only the files FoddiOS made) and OneDrive (Microsoft
//! Graph, app folder), each through its documented HTTP API (ADR-0058).
//!
//! [`SignIn`] signs the user in with OAuth 2.0: the device authorization
//! grant (RFC 8628) for Google and Microsoft, the authorization code with
//! PKCE (RFC 7636) and a code to paste for Dropbox. It ends with a refresh
//! token; a [`Session`] turns that into short-lived access tokens, and a
//! [`Cloud`] is the [`Store`] on top.
//!
//! The registered client ids come from the caller ([`Client`]); none is
//! in the source.

use crate::plan::DestKind;
use crate::s3::uri_encode;
use crate::store::Store;
use crate::webdav::base64;
use crate::{Error, Rng, sha256};
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

/// A whole HTTP response, with the header fields the cloud APIs need.
pub struct WebResponse {
    pub status: u16,
    /// The `Location` field.
    pub location: Option<String>,
    /// The `Retry-After` field, in seconds.
    pub retry_after: Option<u32>,
    pub body: Vec<u8>,
}

/// HTTPS to any host: the cloud APIs spread over several, and some answers
/// send the client to another one. Redirects are not followed here.
pub trait Web {
    fn send(
        &mut self,
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> Result<WebResponse, Error>;
    /// Waits before a request is sent again.
    fn wait(&mut self, seconds: u32);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    Dropbox,
    Google,
    OneDrive,
}

pub const PROVIDERS: [Provider; 3] = [Provider::Dropbox, Provider::Google, Provider::OneDrive];

impl Provider {
    pub fn of(kind: DestKind) -> Option<Provider> {
        match kind {
            DestKind::Dropbox => Some(Provider::Dropbox),
            DestKind::GoogleDrive => Some(Provider::Google),
            DestKind::OneDrive => Some(Provider::OneDrive),
            _ => None,
        }
    }

    pub fn kind(self) -> DestKind {
        match self {
            Provider::Dropbox => DestKind::Dropbox,
            Provider::Google => DestKind::GoogleDrive,
            Provider::OneDrive => DestKind::OneDrive,
        }
    }
}

/// What the provider gave for the app's registration. The secret is empty
/// except for Google, whose device flow asks for one (Google does not
/// treat it as confidential in installed apps).
#[derive(Debug, Clone, Default)]
pub struct Client {
    pub id: String,
    pub secret: String,
}

/// Where a provider's services are, without a `/` at the end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoints {
    /// Where the sign-in starts: the page the user opens (Dropbox) or the
    /// device authorization endpoint.
    pub start: String,
    pub token: String,
    pub api: String,
    /// File contents (the same as `api` for OneDrive).
    pub content: String,
    /// Where a token is given back; empty when the provider has no call
    /// for it.
    pub revoke: String,
}

impl Endpoints {
    pub fn live(p: Provider) -> Endpoints {
        let [start, token, api, content, revoke] = match p {
            Provider::Dropbox => [
                "https://www.dropbox.com/oauth2/authorize",
                "https://api.dropboxapi.com/oauth2/token",
                "https://api.dropboxapi.com/2",
                "https://content.dropboxapi.com/2",
                "https://api.dropboxapi.com/2/auth/token/revoke",
            ],
            Provider::Google => [
                "https://oauth2.googleapis.com/device/code",
                "https://oauth2.googleapis.com/token",
                "https://www.googleapis.com/drive/v3",
                "https://www.googleapis.com/upload/drive/v3",
                "https://oauth2.googleapis.com/revoke",
            ],
            Provider::OneDrive => [
                "https://login.microsoftonline.com/common/oauth2/v2.0/devicecode",
                "https://login.microsoftonline.com/common/oauth2/v2.0/token",
                "https://graph.microsoft.com/v1.0/me/drive/special/approot",
                "https://graph.microsoft.com/v1.0/me/drive/special/approot",
                "",
            ],
        };
        Endpoints {
            start: String::from(start),
            token: String::from(token),
            api: String::from(api),
            content: String::from(content),
            revoke: String::from(revoke),
        }
    }

    /// The stand-in servers of the tests, all under `base`.
    pub fn stand_in(p: Provider, base: &str) -> Endpoints {
        let base = format!("{base}/{}", p.kind().name());
        Endpoints {
            start: format!("{base}/start"),
            token: format!("{base}/token"),
            api: format!("{base}/api"),
            content: format!("{base}/content"),
            revoke: if p == Provider::OneDrive { String::new() } else { format!("{base}/revoke") },
        }
    }
}

const DROPBOX_SCOPE: &str = "files.metadata.read files.content.read files.content.write";
const GOOGLE_SCOPE: &str = "https://www.googleapis.com/auth/drive.file";
const MICROSOFT_SCOPE: &str = "Files.ReadWrite.AppFolder offline_access";
const DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
const FORM: (&str, &str) = ("Content-Type", "application/x-www-form-urlencoded");
const JSON: (&str, &str) = ("Content-Type", "application/json; charset=UTF-8");
const BYTES: (&str, &str) = ("Content-Type", "application/octet-stream");
const FOLDER_TYPE: &str = "application/vnd.google-apps.folder";

// ------------------------------------------------------------- helpers

/// A JSON string's value.
fn text(v: Option<&[u8]>) -> Option<String> {
    let v = v?;
    // A decoded string is never longer than its escaped form.
    let mut out = alloc::vec![0u8; v.len()];
    let n = foddi_json::string(v, &mut out)?;
    out.truncate(n);
    String::from_utf8(out).ok()
}

/// A field of a JSON object that holds a string.
fn field(obj: &[u8], name: &str) -> Option<String> {
    text(foddi_json::field(obj, name))
}

fn number(obj: &[u8], name: &str) -> Option<u64> {
    core::str::from_utf8(foddi_json::field(obj, name)?).ok()?.parse().ok()
}

/// `s` as a JSON string, quotes included.
fn quoted(s: &str) -> String {
    let mut buf = alloc::vec![0u8; s.len() * 6 + 2];
    let mut w = foddi_json::Writer::new(&mut buf);
    w.string(s);
    let n = w.len;
    buf.truncate(n);
    String::from_utf8(buf).unwrap_or_default()
}

/// An `application/x-www-form-urlencoded` body; empty values are left out.
fn form(pairs: &[(&str, &str)]) -> String {
    let mut out = String::new();
    for (k, v) in pairs.iter().filter(|(_, v)| !v.is_empty()) {
        if !out.is_empty() {
            out.push('&');
        }
        out.push_str(k);
        out.push('=');
        out.push_str(&uri_encode(v, true));
    }
    out
}

fn wipe(s: &mut String) {
    // SAFETY: zeros keep the String valid UTF-8.
    unsafe { s.as_bytes_mut() }.fill(0);
    s.clear();
}

fn base64url(data: &[u8]) -> String {
    base64(data).trim_end_matches('=').replace('+', "-").replace('/', "_")
}

/// The scheme, host and port of an `https://` address.
fn origin(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("https://")?;
    let n = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    (n > 0).then(|| &url[..8 + n])
}

/// The error of an answer, for a message: the code only, never the text a
/// provider may put account details in.
fn error_code(r: &WebResponse) -> String {
    let code = match foddi_json::field(&r.body, "error") {
        Some(e) if e.first() == Some(&b'"') => text(Some(e)),
        // Google's reason is in a list; Graph's code is a field.
        Some(e) => google_reason(e).or_else(|| field(e, "code")),
        None => None,
    };
    let code = field(&r.body, "error_summary").or(code).unwrap_or_default();
    let code: String = code
        .chars()
        .take(60)
        .filter(|c| c.is_ascii_alphanumeric() || "_-/.".contains(*c))
        .collect();
    format!("HTTP {} {}", r.status, code.trim_end_matches('.'))
}

/// `errors[0].reason` of a Google error.
fn google_reason(error: &[u8]) -> Option<String> {
    let mut reason = None;
    foddi_json::items(foddi_json::field(error, "errors")?, |e| {
        if reason.is_none() {
            reason = field(e, "reason");
        }
    });
    reason
}

/// Whether `s` can be the backup's folder in the cloud: one plain name.
pub fn valid_folder(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && !s.starts_with('.')
        && !s.ends_with('.')
        && s.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
}

// ------------------------------------------------------------- signing in

/// How a sign-in stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Poll {
    /// The user has not finished yet; ask again after `interval` seconds.
    Pending,
    /// Signed in, with this refresh token.
    Done(String),
    /// The user said no, or the code is not right.
    Denied,
    /// The code is too old: start again.
    Expired,
}

/// A sign-in under way.
pub struct SignIn {
    pub provider: Provider,
    client: Client,
    ends: Endpoints,
    /// The page the user opens on any device.
    pub url: String,
    /// What the user types there. Empty for Dropbox, whose page shows a
    /// code to give to [`SignIn::poll`] instead.
    pub user_code: String,
    /// Seconds between two polls.
    pub interval: u32,
    /// When the code stops working (seconds since 1970).
    pub until: u64,
    /// The device code, or the PKCE verifier.
    secret: String,
}

impl Drop for SignIn {
    fn drop(&mut self) {
        wipe(&mut self.secret);
    }
}

impl SignIn {
    pub fn start(
        provider: Provider,
        client: Client,
        ends: Endpoints,
        web: &mut dyn Web,
        rng: &mut dyn Rng,
        now: u64,
    ) -> Result<SignIn, Error> {
        let mut s = SignIn {
            provider,
            client,
            ends,
            url: String::new(),
            user_code: String::new(),
            interval: 5,
            until: now + 600,
            secret: String::new(),
        };
        let scope = match provider {
            Provider::Dropbox => {
                // The verifier: 32 random bytes, 43 characters (RFC 7636, 4.1).
                let mut raw = [0u8; 32];
                rng.fill(&mut raw);
                s.secret = base64url(&raw);
                foddi_crypto::wipe(&mut raw);
                s.url = format!(
                    "{}?{}",
                    s.ends.start,
                    form(&[
                        ("client_id", &s.client.id),
                        ("response_type", "code"),
                        ("token_access_type", "offline"),
                        ("scope", DROPBOX_SCOPE),
                        ("code_challenge_method", "S256"),
                        ("code_challenge", &base64url(&sha256(s.secret.as_bytes()))),
                    ])
                );
                return Ok(s);
            }
            Provider::Google => GOOGLE_SCOPE,
            Provider::OneDrive => MICROSOFT_SCOPE,
        };
        let body = form(&[("client_id", &s.client.id), ("scope", scope)]);
        let r = web.send("POST", &s.ends.start, &[FORM], body.as_bytes())?;
        if r.status != 200 {
            return Err(Error::Io(format!("sign-in refused: {}", error_code(&r))));
        }
        let bad = || Error::Io(String::from("sign-in: unexpected answer"));
        // RFC 8628 calls it verification_uri, Google verification_url.
        s.url = field(&r.body, "verification_uri")
            .or_else(|| field(&r.body, "verification_url"))
            .filter(|u| origin(u).is_some() && u.len() <= 200)
            .ok_or_else(bad)?;
        s.user_code = field(&r.body, "user_code")
            .filter(|c| (1..=32).contains(&c.len()) && c.bytes().all(|b| b.is_ascii_graphic()))
            .ok_or_else(bad)?;
        s.secret = field(&r.body, "device_code").ok_or_else(bad)?;
        s.interval = number(&r.body, "interval").unwrap_or(5).clamp(1, 60) as u32;
        s.until = now + number(&r.body, "expires_in").unwrap_or(900).min(3600);
        Ok(s)
    }

    /// Asks whether the user has finished. `pasted` is the code Dropbox
    /// showed; the others ignore it.
    pub fn poll(&mut self, web: &mut dyn Web, pasted: &str, now: u64) -> Result<Poll, Error> {
        if now >= self.until {
            return Ok(Poll::Expired);
        }
        let id = self.client.id.as_str();
        let mut body = match self.provider {
            Provider::Dropbox => {
                let code = pasted.trim();
                if code.is_empty() {
                    return Ok(Poll::Pending);
                }
                form(&[
                    ("grant_type", "authorization_code"),
                    ("code", code),
                    ("client_id", id),
                    ("code_verifier", &self.secret),
                ])
            }
            Provider::Google | Provider::OneDrive => form(&[
                ("grant_type", DEVICE_GRANT),
                ("device_code", &self.secret),
                ("client_id", id),
                ("client_secret", &self.client.secret),
            ]),
        };
        let r = web.send("POST", &self.ends.token, &[FORM], body.as_bytes());
        wipe(&mut body);
        let mut r = r?;
        if r.status == 200 {
            // Google lists what the user granted: without the files scope
            // nothing can be stored.
            let granted = self.provider != Provider::Google
                || field(&r.body, "scope")
                    .is_none_or(|s| s.split_whitespace().any(|x| x == GOOGLE_SCOPE));
            let token = field(&r.body, "refresh_token").filter(|t| valid_token(t));
            r.body.fill(0);
            return match token {
                Some(t) if granted => Ok(Poll::Done(t)),
                Some(_) => Ok(Poll::Denied),
                None => Err(Error::Io(String::from("sign-in: no refresh token"))),
            };
        }
        match field(&r.body, "error").as_deref() {
            Some("authorization_pending") => Ok(Poll::Pending),
            Some("slow_down") => {
                // RFC 8628, 3.5: five seconds more from now on.
                self.interval = (self.interval + 5).min(60);
                Ok(Poll::Pending)
            }
            Some("access_denied" | "authorization_declined") => Ok(Poll::Denied),
            Some("expired_token") => Ok(Poll::Expired),
            Some("invalid_grant") if self.provider == Provider::Dropbox => Ok(Poll::Denied),
            Some("invalid_grant" | "bad_verification_code") => Ok(Poll::Expired),
            _ => Err(Error::Io(format!("sign-in refused: {}", error_code(&r)))),
        }
    }
}

/// A token goes into a header and into a line of the secrets file.
fn valid_token(t: &str) -> bool {
    !t.is_empty() && t.len() <= 8192 && t.bytes().all(|b| b.is_ascii_graphic())
}

/// The right to use one account: the refresh token and the access token
/// made from it.
pub struct Session {
    pub provider: Provider,
    client: Client,
    ends: Endpoints,
    refresh: String,
    /// The provider gave a new refresh token that is not saved yet.
    renewed: bool,
    /// The provider no longer takes the refresh token.
    refused: bool,
    access: String,
    until: u64,
    /// The time now, in seconds since 1970 (UTC).
    now: fn() -> u64,
}

impl Drop for Session {
    fn drop(&mut self) {
        wipe(&mut self.refresh);
        wipe(&mut self.access);
    }
}

impl Session {
    pub fn new(
        provider: Provider,
        client: Client,
        ends: Endpoints,
        refresh: &str,
        now: fn() -> u64,
    ) -> Session {
        Session {
            provider,
            client,
            ends,
            refresh: String::from(refresh),
            renewed: false,
            refused: false,
            access: String::new(),
            until: 0,
            now,
        }
    }

    /// Whether the user has to sign in again (known after a request).
    pub fn refused(&self) -> bool {
        self.refused
    }

    /// The refresh token when the provider replaced it since the last call:
    /// it must be saved in place of the old one.
    pub fn take_renewed(&mut self) -> Option<String> {
        core::mem::take(&mut self.renewed).then(|| self.refresh.clone())
    }

    /// Gives the access back, so the saved token stops working at the
    /// provider too. False when only the user can do it, in the account's
    /// settings (Microsoft). Google ends all of FoddiOS's access to the
    /// account, on other machines as well.
    pub fn revoke(&mut self, web: &mut dyn Web) -> Result<bool, Error> {
        if self.refresh.is_empty() || self.refused {
            return Ok(true);
        }
        let url = self.ends.revoke.clone();
        let r = match self.provider {
            Provider::OneDrive => return Ok(false),
            Provider::Google => {
                let mut body = form(&[("token", &self.refresh)]);
                let r = web.send("POST", &url, &[FORM], body.as_bytes());
                wipe(&mut body);
                r?
            }
            // Giving back an access token also ends its refresh token.
            Provider::Dropbox => {
                let mut bearer = match self.bearer(web) {
                    Err(Error::SignIn) => return Ok(true),
                    b => b?,
                };
                let r = web.send("POST", &url, &[("Authorization", &bearer)], &[]);
                wipe(&mut bearer);
                r?
            }
        };
        let gone = field(&r.body, "error").as_deref() == Some("invalid_token");
        if r.status != 200 && !gone {
            return Err(Error::Io(format!("the access was not closed: {}", error_code(&r))));
        }
        wipe(&mut self.refresh);
        wipe(&mut self.access);
        self.refused = true;
        Ok(true)
    }

    /// `Bearer <access token>`, asking for a new token when there is none
    /// or it is about to end.
    fn bearer(&mut self, web: &mut dyn Web) -> Result<String, Error> {
        if self.access.is_empty() || (self.now)() + 60 >= self.until {
            self.renew(web)?;
        }
        Ok(format!("Bearer {}", self.access))
    }

    fn renew(&mut self, web: &mut dyn Web) -> Result<(), Error> {
        if self.refresh.is_empty() {
            self.refused = true;
            return Err(Error::SignIn);
        }
        let mut body = form(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", &self.refresh),
            ("client_id", &self.client.id),
            ("client_secret", &self.client.secret),
            ("scope", if self.provider == Provider::OneDrive { MICROSOFT_SCOPE } else { "" }),
        ]);
        let r = web.send("POST", &self.ends.token, &[FORM], body.as_bytes());
        wipe(&mut body);
        let mut r = r?;
        if r.status != 200 {
            return Err(match field(&r.body, "error").as_deref() {
                // Taken back by the user, or too old.
                Some("invalid_grant" | "interaction_required" | "consent_required") => {
                    self.refused = true;
                    Error::SignIn
                }
                _ => Error::Io(format!("the account's token was refused: {}", error_code(&r))),
            });
        }
        self.refused = false;
        let access = field(&r.body, "access_token").filter(|t| valid_token(t));
        let refresh = field(&r.body, "refresh_token").filter(|t| valid_token(t));
        let life = number(&r.body, "expires_in").unwrap_or(3600);
        r.body.fill(0);
        wipe(&mut self.access);
        self.access = access.ok_or(Error::Io(String::from("no access token in the answer")))?;
        self.until = (self.now)() + life.min(86_400);
        if let Some(t) = refresh
            && t != self.refresh
        {
            wipe(&mut self.refresh);
            self.refresh = t;
            self.renewed = true;
        }
        Ok(())
    }
}

// --------------------------------------------------------------- the store

/// Times a request is sent before giving up on a busy service.
const ATTEMPTS: u32 = 6;
/// The longest wait between two of them, in seconds.
const MAX_WAIT: u32 = 60;

/// A folder in a cloud drive seen as a [`Store`].
///
/// Dropbox keeps the objects in folders, as their names say. Google Drive
/// and OneDrive keep them all in one folder, so one listing (in pages)
/// finds everything: in Google Drive a file's name is the object's name,
/// in OneDrive its `/` are written `-` (object names have none).
pub struct Cloud<W: Web> {
    web: W,
    session: Rc<RefCell<Session>>,
    provider: Provider,
    ends: Endpoints,
    folder: String,
    /// Google Drive: the folder's id, once found or made.
    folder_id: Option<String>,
    /// Google Drive: the ids of each object's files (more than one only
    /// after an upload whose answer was lost).
    ids: Option<BTreeMap<String, Vec<String>>>,
    /// A request got through, so a cut connection is worth trying again.
    alive: bool,
}

impl<W: Web> Cloud<W> {
    /// `folder` is the backup's folder: inside the app's folder for Dropbox
    /// and OneDrive, in My Drive for Google Drive.
    pub fn new(web: W, session: Rc<RefCell<Session>>, folder: &str) -> Result<Self, Error> {
        if !valid_folder(folder) {
            return Err(Error::Unsupported("the folder name is not valid"));
        }
        let (provider, ends) = {
            let s = session.borrow();
            (s.provider, s.ends.clone())
        };
        Ok(Cloud {
            web,
            session,
            provider,
            ends,
            folder: String::from(folder),
            folder_id: None,
            ids: None,
            alive: false,
        })
    }

    pub fn web(&mut self) -> &mut W {
        &mut self.web
    }

    /// Sends a request, waiting and trying again when the service is busy.
    /// With `auth` it carries the access token, renewed once if refused.
    fn call(
        &mut self,
        method: &str,
        url: &str,
        extra: &[(&str, &str)],
        body: &[u8],
        auth: bool,
    ) -> Result<WebResponse, Error> {
        let mut pause = 1;
        let mut renewed = false;
        let mut attempt = 0;
        loop {
            attempt += 1;
            let mut bearer =
                if auth { self.session.borrow_mut().bearer(&mut self.web)? } else { String::new() };
            let mut headers: Vec<(&str, &str)> = Vec::with_capacity(extra.len() + 1);
            if auth {
                headers.push(("Authorization", bearer.as_str()));
            }
            headers.extend_from_slice(extra);
            let r = self.web.send(method, url, &headers, body);
            drop(headers);
            wipe(&mut bearer);
            let after = match r {
                Ok(r) => {
                    self.alive = true;
                    if r.status == 401 && auth && !renewed {
                        renewed = true;
                        self.session.borrow_mut().until = 0;
                        continue;
                    }
                    if !busy(&r) || attempt >= ATTEMPTS {
                        return if full(&r) {
                            Err(Error::Io(String::from("the cloud storage is full")))
                        } else {
                            Ok(r)
                        };
                    }
                    r.retry_after
                }
                Err(e) if !self.alive || attempt >= ATTEMPTS => return Err(e),
                Err(_) => None,
            };
            self.web.wait(after.unwrap_or(pause).clamp(1, MAX_WAIT));
            pause = (pause * 2).min(MAX_WAIT);
        }
    }

    fn api(&mut self, method: &str, path: &str, body: &str) -> Result<WebResponse, Error> {
        let url = format!("{}{path}", self.ends.api);
        let headers: &[(&str, &str)] = if body.is_empty() { &[] } else { &[JSON] };
        self.call(method, &url, headers, body.as_bytes(), true)
    }

    /// The object's file: a path in Dropbox, a name in OneDrive.
    fn dropbox_path(&self, name: &str) -> String {
        format!("/{}/{name}", self.folder)
    }

    fn onedrive_url(&self, name: &str) -> String {
        format!("{}:/{}/{}:", self.ends.api, self.folder, uri_encode(&name.replace('/', "-"), true))
    }

    /// Reads an object, or the part `range` of it.
    fn read(&mut self, name: &str, range: Option<(u64, usize)>) -> Result<Vec<u8>, Error> {
        let bytes = range.map(|(at, len)| format!("bytes={at}-{}", at + len as u64 - 1));
        let mut headers: Vec<(&str, &str)> = Vec::new();
        if let Some(b) = &bytes {
            headers.push(("Range", b));
        }
        let missing = || Error::NotFound(String::from(name));
        let r = match self.provider {
            Provider::Dropbox => {
                let arg = format!("{{\"path\":{}}}", quoted(&self.dropbox_path(name)));
                headers.push(("Dropbox-API-Arg", &arg));
                let url = format!("{}/files/download", self.ends.content);
                let r = self.call("POST", &url, &headers, &[], true)?;
                if dropbox_missing(&r) {
                    return Err(missing());
                }
                r
            }
            Provider::Google => {
                let id = self.google_ids()?.get(name).and_then(|v| v.first()).cloned();
                let id = uri_encode(&id.ok_or_else(missing)?, true);
                let url = format!("{}/files/{id}?alt=media", self.ends.api);
                self.call("GET", &url, &headers, &[], true)?
            }
            Provider::OneDrive => {
                let url = format!("{}/content", self.onedrive_url(name));
                let r = self.call("GET", &url, &headers, &[], true)?;
                // Today the answer sends us to a short-lived address that
                // must not get the token; Microsoft is moving work and
                // school accounts to answering with the content itself
                // (from April 2027).
                match r.location {
                    Some(to) if matches!(r.status, 301 | 302 | 303 | 307 | 308) => {
                        if origin(&to).is_none() {
                            return Err(Error::Io(String::from("GET: bad redirect")));
                        }
                        self.call("GET", &to, &headers, &[], false)?
                    }
                    _ => r,
                }
            }
        };
        let past = Error::Corrupt("range past the end");
        match (r.status, range) {
            (200, None) => Ok(r.body),
            (206, Some((_, len))) if r.body.len() == len => Ok(r.body),
            (206 | 416, Some(_)) => Err(past),
            // The service sent it whole: cut the part here.
            (200, Some((at, len))) => usize::try_from(at)
                .ok()
                .and_then(|at| r.body.get(at..at.checked_add(len)?))
                .map(Vec::from)
                .ok_or(past),
            (404, _) => Err(missing()),
            _ => Err(Error::Io(format!("reading {name}: {}", error_code(&r)))),
        }
    }

    // ---------------------------------------------------- Google Drive

    /// The id of the backup's folder, if it is there.
    fn google_folder(&mut self) -> Result<Option<String>, Error> {
        if self.folder_id.is_none() {
            let q =
                format!("name='{}' and mimeType='{FOLDER_TYPE}' and trashed=false", self.folder);
            let path = format!(
                "/files?{}",
                form(&[("q", &q), ("orderBy", "createdTime"), ("fields", "files(id)")])
            );
            let r = self.api("GET", &path, "")?;
            if r.status != 200 {
                return Err(Error::Io(format!("finding the folder: {}", error_code(&r))));
            }
            let mut id = None;
            let list = foddi_json::field(&r.body, "files").unwrap_or(b"");
            if !foddi_json::items(list, |f| {
                if id.is_none() {
                    id = field(f, "id");
                }
            }) {
                return Err(Error::Io(String::from("finding the folder: unexpected answer")));
            }
            self.folder_id = id;
        }
        Ok(self.folder_id.clone())
    }

    /// The files in the backup's folder, by object name (listed once).
    fn google_ids(&mut self) -> Result<&mut BTreeMap<String, Vec<String>>, Error> {
        if self.ids.is_none() {
            let mut ids: BTreeMap<String, Vec<String>> = BTreeMap::new();
            if let Some(folder) = self.google_folder()? {
                let q = format!("'{folder}' in parents and trashed=false");
                let mut page = String::new();
                loop {
                    let path = format!(
                        "/files?{}",
                        form(&[
                            ("q", &q),
                            ("pageSize", "1000"),
                            ("fields", "nextPageToken,files(id,name)"),
                            ("pageToken", &page),
                        ])
                    );
                    let r = self.api("GET", &path, "")?;
                    if r.status != 200 {
                        return Err(Error::Io(format!("listing: {}", error_code(&r))));
                    }
                    let list = foddi_json::field(&r.body, "files").unwrap_or(b"");
                    if !foddi_json::items(list, |f| {
                        if let (Some(id), Some(name)) = (field(f, "id"), field(f, "name")) {
                            ids.entry(name).or_default().push(id);
                        }
                    }) {
                        return Err(Error::Io(String::from("listing: unexpected answer")));
                    }
                    match field(&r.body, "nextPageToken") {
                        Some(t) if !t.is_empty() && t != page => page = t,
                        _ => break,
                    }
                }
            }
            self.ids = Some(ids);
        }
        Ok(self.ids.get_or_insert_with(BTreeMap::new))
    }

    fn google_put(&mut self, name: &str, data: &[u8]) -> Result<(), Error> {
        let there = self.google_ids()?.get(name).and_then(|v| v.first()).cloned();
        let folder = match self.google_folder()? {
            Some(f) => f,
            None => {
                let meta =
                    format!("{{\"name\":{},\"mimeType\":\"{FOLDER_TYPE}\"}}", quoted(&self.folder));
                let r = self.api("POST", "/files?fields=id", &meta)?;
                let id = field(&r.body, "id").filter(|_| r.status == 200);
                let id =
                    id.ok_or_else(|| Error::Io(format!("making the folder: {}", error_code(&r))))?;
                self.folder_id = Some(id.clone());
                id
            }
        };
        // A resumable upload, sent in one piece: the simple kinds stop at
        // 5 MB. The file appears, or changes, only when it is complete.
        let base = self.ends.content.clone();
        let (method, url, meta) = match &there {
            Some(id) => (
                "PATCH",
                format!("{base}/files/{}?uploadType=resumable&fields=id", uri_encode(id, true)),
                String::from("{}"),
            ),
            None => (
                "POST",
                format!("{base}/files?uploadType=resumable&fields=id"),
                format!("{{\"name\":{},\"parents\":[{}]}}", quoted(name), quoted(&folder)),
            ),
        };
        let r = self.call(method, &url, &[JSON], meta.as_bytes(), true)?;
        let to = r
            .location
            .clone()
            .filter(|to| r.status == 200 && origin(to) == origin(&base))
            .ok_or_else(|| Error::Io(format!("uploading {name}: {}", error_code(&r))))?;
        // The session's address stands for the sign-in.
        let r = self.call("PUT", &to, &[BYTES], data, false)?;
        let id = field(&r.body, "id").filter(|_| matches!(r.status, 200 | 201));
        let id = id.ok_or_else(|| Error::Io(format!("uploading {name}: {}", error_code(&r))))?;
        if there.is_none() {
            self.google_ids()?.entry(String::from(name)).or_default().push(id);
        }
        Ok(())
    }

    // --------------------------------------------------------- listings

    fn dropbox_list(&mut self, prefix: &str) -> Result<Vec<String>, Error> {
        // Dropbox answers with paths in lower case; object names are.
        let top = self.dropbox_path("").to_ascii_lowercase();
        let dir = &prefix[..prefix.rfind('/').unwrap_or(0)];
        let path = self.dropbox_path(dir);
        let mut body = format!(
            "{{\"path\":{},\"recursive\":true,\"limit\":2000}}",
            quoted(path.trim_end_matches('/'))
        );
        let mut call = "/files/list_folder";
        let mut out = Vec::new();
        loop {
            let r = self.api("POST", call, &body)?;
            if dropbox_missing(&r) {
                return Ok(out);
            }
            let entries = foddi_json::field(&r.body, "entries").unwrap_or(b"");
            let ok = r.status == 200
                && foddi_json::items(entries, |e| {
                    if foddi_json::is(foddi_json::field(e, ".tag"), "file")
                        && let Some(p) = field(e, "path_lower")
                        && let Some(name) = p.strip_prefix(top.as_str())
                        && name.starts_with(prefix)
                    {
                        out.push(String::from(name));
                    }
                });
            if !ok {
                return Err(Error::Io(format!("listing {prefix}: {}", error_code(&r))));
            }
            if foddi_json::field(&r.body, "has_more") != Some(b"true") {
                return Ok(out);
            }
            let cursor = field(&r.body, "cursor")
                .ok_or_else(|| Error::Io(String::from("listing: no cursor")))?;
            body = format!("{{\"cursor\":{}}}", quoted(&cursor));
            call = "/files/list_folder/continue";
        }
    }

    fn onedrive_list(&mut self, prefix: &str) -> Result<Vec<String>, Error> {
        let home = origin(&self.ends.api).map(String::from);
        let mut url =
            format!("{}:/{}:/children?%24top=1000&%24select=name", self.ends.api, self.folder);
        let mut out = Vec::new();
        loop {
            let r = self.call("GET", &url, &[], &[], true)?;
            if r.status == 404 {
                return Ok(out);
            }
            let value = foddi_json::field(&r.body, "value").unwrap_or(b"");
            let ok = r.status == 200
                && foddi_json::items(value, |f| {
                    if let Some(n) = field(f, "name").map(|n| n.replace('-', "/"))
                        && n.starts_with(prefix)
                    {
                        out.push(n);
                    }
                });
            if !ok {
                return Err(Error::Io(format!("listing {prefix}: {}", error_code(&r))));
            }
            match field(&r.body, "@odata.nextLink") {
                // The next page gets the token too: only from the same place.
                Some(next) if origin(&next).map(String::from) == home && next != url => url = next,
                Some(_) => return Err(Error::Io(String::from("listing: bad next page"))),
                None => return Ok(out),
            }
        }
    }
}

/// The service asks to slow down, or has a passing fault.
fn busy(r: &WebResponse) -> bool {
    match r.status {
        429 | 500 | 502 | 503 | 504 => true,
        403 => matches!(
            foddi_json::field(&r.body, "error").and_then(google_reason).as_deref(),
            Some("rateLimitExceeded" | "userRateLimitExceeded")
        ),
        _ => false,
    }
}

fn full(r: &WebResponse) -> bool {
    match r.status {
        507 => true,
        403 => {
            foddi_json::field(&r.body, "error").and_then(google_reason).as_deref()
                == Some("storageQuotaExceeded")
        }
        409 => field(&r.body, "error_summary").is_some_and(|s| s.contains("insufficient_space")),
        _ => false,
    }
}

/// Dropbox says with 409 and an error that something is not there.
fn dropbox_missing(r: &WebResponse) -> bool {
    r.status == 409 && field(&r.body, "error_summary").is_some_and(|s| s.contains("not_found"))
}

impl<W: Web> Store for Cloud<W> {
    fn put(&mut self, name: &str, data: &[u8]) -> Result<(), Error> {
        let r = match self.provider {
            Provider::Dropbox => {
                let arg = format!(
                    "{{\"path\":{},\"mode\":\"overwrite\",\"mute\":true}}",
                    quoted(&self.dropbox_path(name))
                );
                let url = format!("{}/files/upload", self.ends.content);
                self.call("POST", &url, &[("Dropbox-API-Arg", &arg), BYTES], data, true)?
            }
            Provider::Google => return self.google_put(name, data),
            Provider::OneDrive => {
                // One request up to 250 MB, folders made on the way.
                let url = format!("{}/content", self.onedrive_url(name));
                self.call("PUT", &url, &[BYTES], data, true)?
            }
        };
        if matches!(r.status, 200 | 201) {
            Ok(())
        } else {
            Err(Error::Io(format!("uploading {name}: {}", error_code(&r))))
        }
    }

    fn get(&mut self, name: &str) -> Result<Vec<u8>, Error> {
        self.read(name, None)
    }

    fn get_range(&mut self, name: &str, offset: u64, len: usize) -> Result<Vec<u8>, Error> {
        if len == 0 {
            return Ok(Vec::new());
        }
        self.read(name, Some((offset, len)))
    }

    fn list(&mut self, prefix: &str) -> Result<Vec<String>, Error> {
        match self.provider {
            Provider::Dropbox => self.dropbox_list(prefix),
            Provider::Google => {
                Ok(self.google_ids()?.keys().filter(|k| k.starts_with(prefix)).cloned().collect())
            }
            Provider::OneDrive => self.onedrive_list(prefix),
        }
    }

    fn delete(&mut self, name: &str) -> Result<(), Error> {
        let fail = |r: &WebResponse| Err(Error::Io(format!("deleting {name}: {}", error_code(r))));
        match self.provider {
            Provider::Dropbox => {
                let body = format!("{{\"path\":{}}}", quoted(&self.dropbox_path(name)));
                let r = self.api("POST", "/files/delete_v2", &body)?;
                if r.status == 200 || dropbox_missing(&r) { Ok(()) } else { fail(&r) }
            }
            Provider::Google => {
                while let Some(id) = self.google_ids()?.get(name).and_then(|v| v.last()).cloned() {
                    let path = format!("/files/{}", uri_encode(&id, true));
                    let r = self.api("DELETE", &path, "")?;
                    if !matches!(r.status, 200 | 204 | 404) {
                        return fail(&r);
                    }
                    if let Some(v) = self.google_ids()?.get_mut(name) {
                        v.pop();
                    }
                }
                self.google_ids()?.remove(name);
                Ok(())
            }
            Provider::OneDrive => {
                let url = self.onedrive_url(name);
                let r = self.call("DELETE", url.trim_end_matches(':'), &[], &[], true)?;
                if matches!(r.status, 200 | 204 | 404) { Ok(()) } else { fail(&r) }
            }
        }
    }
}
