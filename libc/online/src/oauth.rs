//! Signing in to an online account without giving FoddiOS its password:
//! the OAuth 2.0 device authorization grant (RFC 8628). The user opens a
//! page on any device, types a short code and agrees there; FoddiOS gets a
//! refresh token, which it trades for access tokens that last an hour.
//!
//! The client id is the caller's; none is in the source.

use alloc::string::String;

use crate::{Error, Web, json_field, split, uri_encode, wipe};

const DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
const FORM: (&str, &str) = ("Content-Type", "application/x-www-form-urlencoded");

/// Where a provider's sign-in is, and who asks.
#[derive(Clone, Debug)]
pub struct Provider {
    pub device: String,
    pub token: String,
    pub client: String,
    pub scope: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Poll {
    /// The user has not finished; ask again after `interval` seconds.
    Pending,
    /// Signed in, with this refresh token.
    Done(String),
    /// The user said no.
    Denied,
    /// The code is too old: start again.
    Expired,
}

/// A sign-in under way.
pub struct SignIn {
    provider: Provider,
    /// The page to open, and what to type there.
    pub url: String,
    pub code: String,
    pub interval: u32,
    /// When the code stops working (seconds since 1970).
    pub until: i64,
    secret: String,
}

impl Drop for SignIn {
    fn drop(&mut self) {
        wipe(&mut self.secret);
    }
}

fn form(pairs: &[(&str, &str)]) -> String {
    let mut o = String::new();
    for (k, v) in pairs {
        if !o.is_empty() {
            o.push('&');
        }
        o.push_str(k);
        o.push('=');
        o.push_str(&uri_encode(v));
    }
    o
}

fn number(obj: &[u8], name: &str) -> Option<i64> {
    core::str::from_utf8(foddi_json::field(obj, name)?).ok()?.parse().ok()
}

/// A token goes into a header field.
fn token(obj: &[u8], name: &str) -> Option<String> {
    json_field(obj, name)
        .filter(|t| !t.is_empty() && t.len() <= 8192 && t.bytes().all(|c| c.is_ascii_graphic()))
}

impl SignIn {
    pub fn start(provider: Provider, web: &mut dyn Web, now: i64) -> Result<SignIn, Error> {
        let body = form(&[("client_id", &provider.client), ("scope", &provider.scope)]);
        let r = web.send("POST", &provider.device, &[FORM], body.as_bytes())?;
        let b = r.ok()?;
        let url = json_field(&b, "verification_uri")
            .filter(|u| split(u).is_some() && u.len() <= 200)
            .ok_or(Error::Protocol)?;
        let code = json_field(&b, "user_code")
            .filter(|c| (1..=32).contains(&c.len()) && c.bytes().all(|b| b.is_ascii_graphic()))
            .ok_or(Error::Protocol)?;
        Ok(SignIn {
            secret: token(&b, "device_code").ok_or(Error::Protocol)?,
            interval: number(&b, "interval").unwrap_or(5).clamp(1, 60) as u32,
            until: now + number(&b, "expires_in").unwrap_or(900).clamp(60, 3600),
            provider,
            url,
            code,
        })
    }

    /// Asks whether the user has finished.
    pub fn poll(&mut self, web: &mut dyn Web, now: i64) -> Result<Poll, Error> {
        if now >= self.until {
            return Ok(Poll::Expired);
        }
        let mut body = form(&[
            ("grant_type", DEVICE_GRANT),
            ("device_code", &self.secret),
            ("client_id", &self.provider.client),
        ]);
        let r = web.send("POST", &self.provider.token, &[FORM], body.as_bytes());
        wipe(&mut body);
        let mut r = r?;
        if r.status == 200 {
            let t = token(&r.body, "refresh_token");
            r.body.fill(0);
            return t.map(Poll::Done).ok_or(Error::Protocol);
        }
        match json_field(&r.body, "error").as_deref() {
            Some("authorization_pending") => Ok(Poll::Pending),
            Some("slow_down") => {
                // RFC 8628, 3.5: five seconds more from now on.
                self.interval = (self.interval + 5).min(60);
                Ok(Poll::Pending)
            }
            Some("access_denied" | "authorization_declined") => Ok(Poll::Denied),
            Some("expired_token" | "bad_verification_code" | "invalid_grant") => Ok(Poll::Expired),
            _ => Err(Error::of_status(r.status)),
        }
    }
}

/// An access token, and when to get a new one.
pub struct Access {
    pub token: String,
    pub until: i64,
    /// The refresh token to use from now on, when it was replaced.
    pub renewed: Option<String>,
}

impl Drop for Access {
    fn drop(&mut self) {
        wipe(&mut self.token);
        if let Some(t) = &mut self.renewed {
            wipe(t);
        }
    }
}

/// Trades the refresh token for an access token. [`Error::SignIn`] when
/// the account no longer accepts it.
pub fn refresh(p: &Provider, web: &mut dyn Web, saved: &str, now: i64) -> Result<Access, Error> {
    let mut body = form(&[
        ("grant_type", "refresh_token"),
        ("refresh_token", saved),
        ("client_id", &p.client),
        ("scope", &p.scope),
    ]);
    let r = web.send("POST", &p.token, &[FORM], body.as_bytes());
    wipe(&mut body);
    let mut r = r?;
    if r.status != 200 {
        return Err(match json_field(&r.body, "error").as_deref() {
            Some("invalid_grant" | "interaction_required" | "consent_required") => Error::SignIn,
            _ => Error::of_status(r.status),
        });
    }
    let access = token(&r.body, "access_token");
    let renewed = token(&r.body, "refresh_token").filter(|t| t != saved);
    // A minute early, so it does not run out on the way.
    let until = now + (number(&r.body, "expires_in").unwrap_or(3600) - 60).max(60);
    r.body.fill(0);
    Ok(Access { token: access.ok_or(Error::Protocol)?, until, renewed })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Response;
    use alloc::vec::Vec;

    struct Fake(Vec<(u16, &'static str)>, Vec<String>);
    impl Web for Fake {
        fn send(
            &mut self,
            _: &str,
            url: &str,
            _: &[(&str, &str)],
            b: &[u8],
        ) -> Result<Response, Error> {
            self.1.push(alloc::format!("{url} {}", core::str::from_utf8(b).unwrap()));
            let (status, body) = self.0.remove(0);
            Ok(Response { status, location: None, etag: None, body: body.as_bytes().to_vec() })
        }
    }

    fn provider() -> Provider {
        Provider {
            device: "https://a.example/device".into(),
            token: "https://a.example/token".into(),
            client: "app".into(),
            scope: "Cal.Read offline_access".into(),
        }
    }

    #[test]
    fn signs_in_and_refreshes() {
        let mut w = Fake(
            alloc::vec![
                (
                    200,
                    r#"{"device_code":"d1","user_code":"AB-CD","verification_uri":"https://a.example/go","interval":2,"expires_in":600}"#
                ),
                (400, r#"{"error":"authorization_pending"}"#),
                (400, r#"{"error":"slow_down"}"#),
                (200, r#"{"access_token":"x","refresh_token":"r1","expires_in":3600}"#),
                (200, r#"{"access_token":"y","refresh_token":"r2","expires_in":3600}"#),
                (400, r#"{"error":"invalid_grant"}"#),
            ],
            Vec::new(),
        );
        let mut s = SignIn::start(provider(), &mut w, 100).unwrap();
        assert_eq!(
            (s.url.as_str(), s.code.as_str(), s.until),
            ("https://a.example/go", "AB-CD", 700)
        );
        assert_eq!(s.poll(&mut w, 101), Ok(Poll::Pending));
        assert_eq!((s.poll(&mut w, 103), s.interval), (Ok(Poll::Pending), 7));
        assert_eq!(s.poll(&mut w, 110), Ok(Poll::Done("r1".into())));
        assert_eq!(s.poll(&mut w, 700), Ok(Poll::Expired));
        let a = refresh(&provider(), &mut w, "r1", 1000).unwrap();
        assert_eq!((a.token.as_str(), a.until, a.renewed.as_deref()), ("y", 4540, Some("r2")));
        assert_eq!(refresh(&provider(), &mut w, "r2", 1000).err(), Some(Error::SignIn));
        assert!(w.1[0].ends_with("client_id=app&scope=Cal.Read%20offline_access"));
    }

    #[test]
    fn refuses_bad_answers() {
        for body in [
            "{}",
            r#"{"device_code":"d","user_code":"A","verification_uri":"http://a.example"}"#,
            r#"{"device_code":"d","user_code":"A B","verification_uri":"https://a.example"}"#,
        ] {
            let mut w = Fake(alloc::vec![(200, body)], Vec::new());
            assert_eq!(SignIn::start(provider(), &mut w, 0).err(), Some(Error::Protocol));
        }
    }
}
