//! Calendars on a CalDAV server (RFC 4791): iCloud, Fastmail, Nextcloud
//! and most providers of personal and company mail. The user gives an
//! address, a user name and a password (an app password where the provider
//! has them); [`Client::discover`] finds the calendars. Also calendars
//! published at an address ([`subscribe`]), which can only be read.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use foddi_online::xml::{self, Node};
use foddi_online::{Error, Response, Web, base64, resolve, same_site, split, wipe};

use crate::ics::{self, File};
use crate::{Calendar, Event};

const XML: (&str, &str) = ("Content-Type", "application/xml; charset=utf-8");
const REDIRECTS: usize = 5;
/// Events asked for in one request.
const BATCH: usize = 40;

const HOME: &str = "<?xml version=\"1.0\" encoding=\"utf-8\"?>\
<d:propfind xmlns:d=\"DAV:\" xmlns:c=\"urn:ietf:params:xml:ns:caldav\"><d:prop>\
<d:resourcetype/><d:current-user-principal/><c:calendar-home-set/></d:prop></d:propfind>";
const LIST: &str = "<?xml version=\"1.0\" encoding=\"utf-8\"?>\
<d:propfind xmlns:d=\"DAV:\" xmlns:c=\"urn:ietf:params:xml:ns:caldav\" \
xmlns:a=\"http://apple.com/ns/ical/\"><d:prop><d:resourcetype/><d:displayname/>\
<d:current-user-privilege-set/><c:supported-calendar-component-set/><a:calendar-color/>\
</d:prop></d:propfind>";

/// A calendar an account offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Remote {
    /// Its address, or its id at the service.
    pub id: String,
    pub name: String,
    pub color: Option<u32>,
    pub read_only: bool,
}

/// `#rrggbb` or `#rrggbbaa`.
pub fn color(s: &str) -> Option<u32> {
    u32::from_str_radix(s.trim().strip_prefix('#')?.get(..6)?, 16).ok()
}

pub struct Client<'a> {
    pub web: &'a mut dyn Web,
    /// The address the user gave: the password goes only to this site.
    pub home: &'a str,
    pub user: &'a str,
    pub password: &'a str,
}

/// The properties a response says exist.
fn props(r: &Node) -> impl Iterator<Item = &Node> {
    r.all("propstat")
        .filter(|p| p.child("status").is_none_or(|s| s.text.contains(" 200")))
        .filter_map(|p| p.child("prop"))
        .flat_map(|p| p.children.iter())
}

fn prop<'a>(r: &'a Node, name: &str) -> Option<&'a Node> {
    props(r).find(|p| p.name == name)
}

fn href_in(r: &Node, name: &str) -> Option<String> {
    prop(r, name)?.child("href").map(|h| String::from(h.text.trim()))
}

fn is_calendar(r: &Node) -> bool {
    prop(r, "resourcetype").is_some_and(|t| t.child("calendar").is_some())
}

fn multistatus(body: &[u8]) -> Result<Vec<Node>, Error> {
    let text = core::str::from_utf8(body).map_err(|_| Error::Protocol)?;
    let root = xml::parse(text).filter(|n| n.name == "multistatus").ok_or(Error::Protocol)?;
    Ok(root.children.into_iter().filter(|n| n.name == "response").collect())
}

fn remote(r: &Node, base: &str) -> Option<Remote> {
    if !is_calendar(r) {
        return None;
    }
    // Lists of tasks are calendars too, for the server.
    if let Some(set) = prop(r, "supported-calendar-component-set")
        && set.child("comp").is_some()
        && !set
            .all("comp")
            .any(|c| c.attr("name").is_some_and(|n| n.eq_ignore_ascii_case("VEVENT")))
    {
        return None;
    }
    let id = resolve(base, r.child("href")?.text.trim())?;
    let name = prop(r, "displayname").map(|n| String::from(n.text.trim())).unwrap_or_default();
    let read_only = prop(r, "current-user-privilege-set").is_some_and(|set| {
        !set.all("privilege")
            .flat_map(|p| p.children.iter())
            .any(|p| matches!(p.name.as_str(), "all" | "write" | "write-content" | "bind"))
    });
    let color = prop(r, "calendar-color").and_then(|c| color(&c.text));
    Some(Remote { id, name, color, read_only })
}

/// The address to look at first for what the user typed: a host name, or
/// an address with or without a path.
pub fn start_address(typed: &str) -> Option<String> {
    let t = typed.trim();
    let url = if t.contains("://") { String::from(t) } else { format!("https://{t}") };
    let (_, _, path) = split(&url)?;
    if path == "/" {
        // RFC 6764: where to ask when only the server is known.
        return resolve(&url, "/.well-known/caldav");
    }
    Some(url)
}

/// `webcal://` and `https://` addresses of a published calendar.
pub fn feed_address(typed: &str) -> Option<String> {
    let t = typed.trim();
    let url = match t.split_once("://") {
        Some((s, rest))
            if s.eq_ignore_ascii_case("webcal") || s.eq_ignore_ascii_case("webcals") =>
        {
            format!("https://{rest}")
        }
        Some(_) => String::from(t),
        None => format!("https://{t}"),
    };
    let good = split(&url).is_some();
    good.then_some(url)
}

/// Reads a published calendar; `None` when it is still the one with
/// `etag`.
pub fn subscribe(
    web: &mut dyn Web,
    url: &str,
    etag: &str,
) -> Result<Option<(File, String)>, Error> {
    let mut at = String::from(url);
    for _ in 0..REDIRECTS {
        let mut headers = alloc::vec![("Accept", "text/calendar")];
        if !etag.is_empty() {
            headers.push(("If-None-Match", etag));
        }
        let r = web.send("GET", &at, &headers, &[])?;
        match r.status {
            304 => return Ok(None),
            301 | 302 | 303 | 307 | 308 => {
                at = r.location.as_deref().and_then(|l| resolve(&at, l)).ok_or(Error::Protocol)?;
            }
            _ => {
                let etag = r.etag.clone().unwrap_or_default();
                let body = r.ok()?;
                let text = String::from_utf8_lossy(&body);
                return Ok(Some((ics::parse(&text, false)?, etag)));
            }
        }
    }
    Err(Error::Protocol)
}

impl Client<'_> {
    /// A request with the password; returns also the address that
    /// answered.
    fn send(
        &mut self,
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> Result<(Response, String), Error> {
        let mut at = String::from(url);
        let mut secret = format!("{}:{}", self.user, self.password);
        let mut auth = format!("Basic {}", base64(secret.as_bytes()));
        wipe(&mut secret);
        let mut out = Err(Error::Protocol);
        for _ in 0..REDIRECTS {
            if !same_site(self.home, &at) {
                break;
            }
            let mut all = alloc::vec![("Authorization", auth.as_str())];
            all.extend_from_slice(headers);
            let r = match self.web.send(method, &at, &all, body.as_bytes()) {
                Ok(r) => r,
                Err(e) => {
                    out = Err(e);
                    break;
                }
            };
            if !matches!(r.status, 301 | 302 | 307 | 308) {
                out = Ok((r, at));
                break;
            }
            match r.location.as_deref().and_then(|l| resolve(&at, l)) {
                Some(next) => at = next,
                None => break,
            }
        }
        wipe(&mut auth);
        out
    }

    fn find(&mut self, url: &str, depth: &str, what: &str) -> Result<(Vec<Node>, String), Error> {
        let (r, at) = self.send("PROPFIND", url, &[XML, ("Depth", depth)], what)?;
        Ok((multistatus(&r.ok()?)?, at))
    }

    /// The calendars of the account at `url` (from [`start_address`]).
    pub fn discover(&mut self, url: &str) -> Result<Vec<Remote>, Error> {
        let (mut found, mut at) = match self.find(url, "0", HOME) {
            // Servers without the well-known address answer at the root.
            Err(Error::NotFound | Error::Http(_) | Error::Protocol)
                if url.ends_with("/.well-known/caldav") =>
            {
                let root = resolve(url, "/").ok_or(Error::Protocol)?;
                self.find(&root, "0", HOME)?
            }
            r => r?,
        };
        // The address may be a calendar itself.
        if found.first().is_some_and(is_calendar) {
            let (list, at) = self.find(&at, "0", LIST)?;
            return Ok(list.iter().filter_map(|r| remote(r, &at)).collect());
        }
        let mut home = found.iter().find_map(|r| href_in(r, "calendar-home-set"));
        if home.is_none() {
            let p = found.iter().find_map(|r| href_in(r, "current-user-principal"));
            let p = p.and_then(|p| resolve(&at, &p)).ok_or(Error::NotFound)?;
            (found, at) = self.find(&p, "0", HOME)?;
            home = found.iter().find_map(|r| href_in(r, "calendar-home-set"));
        }
        let home = home.and_then(|h| resolve(&at, &h)).ok_or(Error::NotFound)?;
        let (list, at) = self.find(&home, "1", LIST)?;
        Ok(list.iter().filter_map(|r| remote(r, &at)).collect())
    }

    /// Brings `have` up to date with the calendar at `url`: events that end
    /// after `since` (UTC seconds). Returns how many resources changed.
    pub fn sync(&mut self, url: &str, have: &mut Calendar, since: i64) -> Result<usize, Error> {
        let mut from = String::new();
        ics::push_moment(&mut from, since, true);
        let query = format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?><c:calendar-query xmlns:d=\"DAV:\" \
             xmlns:c=\"urn:ietf:params:xml:ns:caldav\"><d:prop><d:getetag/></d:prop><c:filter>\
             <c:comp-filter name=\"VCALENDAR\"><c:comp-filter name=\"VEVENT\">\
             <c:time-range start=\"{from}\"/></c:comp-filter></c:comp-filter></c:filter>\
             </c:calendar-query>"
        );
        let (r, at) = self.send("REPORT", url, &[XML, ("Depth", "1")], &query)?;
        let mut there: Vec<(String, String)> = Vec::new();
        for n in multistatus(&r.ok()?)? {
            let href = n.child("href").map(|h| String::from(h.text.trim())).unwrap_or_default();
            let etag = prop(&n, "getetag").map(|e| String::from(e.text.trim())).unwrap_or_default();
            if !href.is_empty() && !href.ends_with('/') {
                there.push((href, etag));
            }
        }
        there.sort();
        let find = |href: &str| there.binary_search_by(|t| t.0.as_str().cmp(href)).ok();
        let same =
            |e: &Event| find(&e.href).is_some_and(|i| !e.etag.is_empty() && there[i].1 == e.etag);
        let gone = have.events.iter().filter(|e| find(&e.href).is_none() && e.instead_of.is_none());
        let gone = gone.count();
        let mut kept: Vec<&str> =
            have.events.iter().filter(|e| same(e)).map(|e| e.href.as_str()).collect();
        kept.sort_unstable();
        let want: Vec<&str> =
            there.iter().map(|t| t.0.as_str()).filter(|h| kept.binary_search(h).is_err()).collect();
        let mut fresh = Vec::new();
        for batch in want.chunks(BATCH) {
            self.multiget(&at, batch, &mut fresh)?;
        }
        // Only now, with everything here, does the copy change.
        have.events.retain(|e| same(e));
        have.events.extend(fresh);
        Ok(want.len() + gone)
    }

    fn multiget(&mut self, url: &str, hrefs: &[&str], out: &mut Vec<Event>) -> Result<(), Error> {
        let mut q = String::from(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?><c:calendar-multiget xmlns:d=\"DAV:\" \
             xmlns:c=\"urn:ietf:params:xml:ns:caldav\"><d:prop><d:getetag/><c:calendar-data/>\
             </d:prop>",
        );
        for h in hrefs {
            let h = h.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
            q.push_str(&format!("<d:href>{h}</d:href>"));
        }
        q.push_str("</c:calendar-multiget>");
        let (r, _) = self.send("REPORT", url, &[XML, ("Depth", "1")], &q)?;
        for n in multistatus(&r.ok()?)? {
            let Some(data) = prop(&n, "calendar-data") else { continue };
            let href = n.child("href").map_or("", |h| h.text.trim());
            let etag = prop(&n, "getetag").map_or("", |e| e.text.trim());
            // One event that cannot be read does not stop the others.
            let Ok(file) = ics::parse(&data.text, false) else { continue };
            out.extend(file.events.into_iter().map(|mut e| {
                e.href = String::from(href);
                e.etag = String::from(etag);
                e
            }));
        }
        Ok(())
    }

    /// Saves an event with all its parts (`events` share a UID). The
    /// server refuses with [`Error::Changed`] when it has a newer version.
    pub fn put(&mut self, url: &str, events: &[Event], stamp: i64) -> Result<(), Error> {
        let e = events.first().ok_or(Error::Protocol)?;
        let text = ics::write(None, events.iter(), stamp, false);
        let mut headers = alloc::vec![("Content-Type", "text/calendar; charset=utf-8")];
        let at = if e.href.is_empty() {
            headers.push(("If-None-Match", "*"));
            let name: String =
                e.uid.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
            let dir = if url.ends_with('/') { "" } else { "/" };
            Some(format!("{url}{dir}{name}.ics"))
        } else {
            if !e.etag.is_empty() {
                headers.push(("If-Match", e.etag.as_str()));
            }
            resolve(url, &e.href)
        };
        let (r, _) = self.send("PUT", &at.ok_or(Error::Protocol)?, &headers, &text)?;
        r.ok().map(|_| ())
    }

    pub fn delete(&mut self, url: &str, e: &Event) -> Result<(), Error> {
        if e.href.is_empty() {
            return Err(Error::Protocol);
        }
        let mut headers = Vec::new();
        if !e.etag.is_empty() {
            headers.push(("If-Match", e.etag.as_str()));
        }
        let at = resolve(url, &e.href).ok_or(Error::Protocol)?;
        match self.send("DELETE", &at, &headers, "")?.0.ok() {
            // Already gone is what was asked.
            Ok(_) | Err(Error::NotFound) => Ok(()),
            Err(e) => Err(e),
        }
    }
}
