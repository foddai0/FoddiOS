//! The mail of a Microsoft account, personal or of a company, through
//! Microsoft Graph (v1.0). Messages are read and sent as MIME, like those
//! of any other account; the sign-in is `foddi_online::oauth`.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use foddi_json as json;
use foddi_locale::time::days_from_civil;
use foddi_online::{Error, Web, base64, json_field, json_quoted, same_site, uri_encode, wipe};

use crate::{Address, Folder, Mark, Page, Role, Summary};

/// What the app asks for: reading and ordering the mail, sending it when
/// the user presses Send, and to stay signed in.
pub const SCOPE: &str = "https://graph.microsoft.com/Mail.ReadWrite \
https://graph.microsoft.com/Mail.Send offline_access";
pub const API: &str = "https://graph.microsoft.com/v1.0";
pub const DEVICE: &str = "https://login.microsoftonline.com/common/oauth2/v2.0/devicecode";
pub const TOKEN: &str = "https://login.microsoftonline.com/common/oauth2/v2.0/token";

/// Graph takes requests of up to 4 MB; base64 makes a third more.
pub const MAX_SEND: usize = 2_900_000;

const FIELDS: &str = "id,from,toRecipients,subject,receivedDateTime,isRead,flag,hasAttachments";

pub struct Client<'a> {
    pub web: &'a mut dyn Web,
    /// [`API`], or the stand-in of the tests.
    pub api: &'a str,
    pub token: &'a str,
}

fn yes(obj: &[u8], name: &str) -> bool {
    json::field(obj, name) == Some(b"true")
}

fn person(v: Option<&[u8]>) -> Option<Address> {
    let a = json::field(v?, "emailAddress")?;
    let get = |n: &str| json_field(a, n).unwrap_or_default().replace(char::is_control, " ");
    let (name, email) = (get("name"), get("address"));
    let same = name.eq_ignore_ascii_case(&email);
    Some(Address { name: if same { String::new() } else { name }, email })
}

/// `2026-12-21T10:00:00Z`.
fn time(s: &str) -> Option<i64> {
    let n = |r: core::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let good = (1..=12).contains(&m) && (1..=31).contains(&d);
    let clock = n(11..13)? * 3600 + n(14..16)? * 60 + n(17..19)?;
    good.then(|| days_from_civil(y, m as u32, d as u32) * 86_400 + clock)
}

fn summary(v: &[u8]) -> Option<Summary> {
    let mut to = Vec::new();
    if let Some(a) = json::field(v, "toRecipients") {
        json::items(a, |x| {
            if to.len() < 100 {
                to.extend(person(Some(x)));
            }
        });
    }
    let flag = json::field(v, "flag").and_then(|f| json_field(f, "flagStatus"));
    Some(Summary {
        id: json_field(v, "id")?,
        from: person(json::field(v, "from")).unwrap_or_default(),
        to,
        subject: json_field(v, "subject").unwrap_or_default().replace(char::is_control, " "),
        date: json_field(v, "receivedDateTime").and_then(|s| time(&s)).unwrap_or(0),
        seen: yes(v, "isRead"),
        flagged: flag.as_deref() == Some("flagged"),
        answered: false,
        attachments: yes(v, "hasAttachments"),
    })
}

impl Client<'_> {
    fn call(&mut self, method: &str, url: &str, kind: &str, body: &[u8]) -> Result<Vec<u8>, Error> {
        // The token goes to Graph only, whatever a "next page" says.
        if !same_site(self.api, url) {
            return Err(Error::Protocol);
        }
        let mut auth = format!("Bearer {}", self.token);
        let mut headers = alloc::vec![("Authorization", auth.as_str())];
        // Ids that stay the same when a message is moved.
        headers.push(("Prefer", "IdType=\"ImmutableId\""));
        if !kind.is_empty() {
            headers.push(("Content-Type", kind));
        }
        let r = self.web.send(method, url, &headers, body);
        wipe(&mut auth);
        r?.ok()
    }

    fn get(&mut self, path: &str) -> Result<Vec<u8>, Error> {
        let url = format!("{}{path}", self.api);
        self.call("GET", &url, "", &[])
    }

    /// The folders at the top, the known ones first.
    pub fn folders(&mut self) -> Result<Vec<Folder>, Error> {
        // Graph says which folder is which only when asked by these names.
        let known = [
            ("inbox", Role::Inbox),
            ("drafts", Role::Drafts),
            ("sentitems", Role::Sent),
            ("archive", Role::Archive),
            ("junkemail", Role::Junk),
            ("deleteditems", Role::Trash),
        ];
        let mut out = Vec::new();
        for (name, role) in known {
            match self.get(&format!("/me/mailFolders/{name}?$select=id,displayName")) {
                Ok(b) => {
                    let id = json_field(&b, "id").ok_or(Error::Protocol)?;
                    let name = json_field(&b, "displayName").unwrap_or_default();
                    out.push(Folder { id, name, role });
                }
                // Not every mailbox has an archive.
                Err(Error::NotFound) => {}
                Err(e) => return Err(e),
            }
        }
        let b = self.get("/me/mailFolders?$select=id,displayName&$top=100")?;
        let mut more = Vec::new();
        json::items(json::field(&b, "value").ok_or(Error::Protocol)?, |v| {
            if let (Some(id), Some(name)) = (json_field(v, "id"), json_field(v, "displayName"))
                && !out.iter().any(|f| f.id == id)
            {
                more.push(Folder { id, name, role: Role::Other });
            }
        });
        more.sort_by_key(|f| f.name.to_lowercase());
        out.extend(more);
        Ok(out)
    }

    fn page(&mut self, path: &str) -> Result<Page, Error> {
        let b = self.get(path)?;
        let mut messages = Vec::new();
        json::items(json::field(&b, "value").ok_or(Error::Protocol)?, |v| {
            messages.extend(summary(v));
        });
        let total = json::field(&b, "@odata.count")
            .and_then(|n| core::str::from_utf8(n).ok()?.parse().ok())
            .unwrap_or(messages.len());
        Ok(Page { messages, total })
    }

    pub fn list(&mut self, folder: &str, skip: usize, count: usize) -> Result<Page, Error> {
        self.page(&format!(
            "/me/mailFolders/{}/messages?$select={FIELDS}&$orderby=receivedDateTime%20desc\
             &$count=true&$top={count}&$skip={skip}",
            uri_encode(folder)
        ))
    }

    pub fn search(&mut self, folder: &str, text: &str, count: usize) -> Result<Page, Error> {
        let clean: String = text
            .chars()
            .map(|c| if c == '"' || c == '\\' || c.is_control() { ' ' } else { c })
            .take(200)
            .collect();
        let mut p = self.page(&format!(
            "/me/mailFolders/{}/messages?$select={FIELDS}&$top={count}&$search={}",
            uri_encode(folder),
            uri_encode(&format!("\"{}\"", clean.trim()))
        ))?;
        p.messages.sort_by_key(|m| core::cmp::Reverse(m.date));
        Ok(p)
    }

    /// A whole message.
    pub fn fetch(&mut self, id: &str) -> Result<Vec<u8>, Error> {
        self.get(&format!("/me/messages/{}/$value", uri_encode(id)))
    }

    pub fn mark(&mut self, id: &str, m: Mark) -> Result<(), Error> {
        let body = match m {
            Mark::Seen(on) => format!("{{\"isRead\":{on}}}"),
            Mark::Flagged(on) => {
                let s = if on { "flagged" } else { "notFlagged" };
                format!("{{\"flag\":{{\"flagStatus\":\"{s}\"}}}}")
            }
        };
        let url = format!("{}/me/messages/{}", self.api, uri_encode(id));
        self.call("PATCH", &url, "application/json", body.as_bytes()).map(|_| ())
    }

    pub fn move_to(&mut self, id: &str, to: &str) -> Result<(), Error> {
        let url = format!("{}/me/messages/{}/move", self.api, uri_encode(id));
        let body = format!("{{\"destinationId\":{}}}", json_quoted(to));
        self.call("POST", &url, "application/json", body.as_bytes()).map(|_| ())
    }

    pub fn delete(&mut self, id: &str) -> Result<(), Error> {
        let url = format!("{}/me/messages/{}", self.api, uri_encode(id));
        self.call("DELETE", &url, "", &[]).map(|_| ())
    }

    fn post(&mut self, path: &str, raw: &[u8]) -> Result<(), Error> {
        if raw.len() > MAX_SEND {
            return Err(Error::TooBig);
        }
        let url = format!("{}{path}", self.api);
        self.call("POST", &url, "text/plain", base64(raw).as_bytes()).map(|_| ())
    }

    /// Sends a message; Microsoft keeps the copy in Sent.
    pub fn send(&mut self, raw: &[u8]) -> Result<(), Error> {
        self.post("/me/sendMail", raw)
    }

    pub fn save_draft(&mut self, raw: &[u8]) -> Result<(), Error> {
        self.post("/me/messages", raw)
    }
}
