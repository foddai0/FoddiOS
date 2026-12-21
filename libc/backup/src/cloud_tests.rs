//! Host tests of the cloud drives against one fake server that speaks the
//! parts of the three APIs that [`crate::cloud`] uses. Every token is made
//! for the test run.

extern crate std;

use crate::chunker::Params;
use crate::cloud::*;
use crate::replicate::replicate;
use crate::repo::{BackupOptions, Repository};
use crate::store::{MemStore, Store};
use crate::tree::{Entry, EntryKind, Source};
use crate::webdav::{base64, percent_decode};
use crate::*;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::RefCell;

const SMALL: Params = Params { min: 256, avg: 1024, max: 4096 };
const BASE: &str = "https://cloud.test";
/// Answers per listing page, so every listing has several.
const PAGE: usize = 3;

struct TestRng(u32);
impl Rng for TestRng {
    fn fill(&mut self, out: &mut [u8]) {
        out.fill(0);
        foddi_crypto::chacha::chacha20_xor(&[9u8; 32], self.0, &[0u8; 12], out);
        self.0 += 1 + out.len() as u32 / 64;
    }
}

fn clock() -> u64 {
    1_800_000_000
}

#[derive(Default)]
struct Server {
    /// File id -> (name or path, contents).
    files: BTreeMap<String, (String, Vec<u8>)>,
    folder: Option<String>,
    uploads: BTreeMap<String, (Option<String>, String)>,
    count: u32,
    access: String,
    refresh: String,
    /// Requests the access token is still good for.
    uses: u32,
    revoked: bool,
    renewals: u32,
    polls: u32,
    /// Answer the next requests with this status.
    fail: Vec<u16>,
    waits: Vec<u32>,
    /// OneDrive: answer with the content instead of a redirect.
    direct: bool,
    no_ranges: bool,
    cut: bool,
}

#[derive(Clone)]
struct Fake(Rc<RefCell<Server>>);

fn answer(status: u16, body: &str) -> WebResponse {
    WebResponse { status, location: None, retry_after: None, body: body.as_bytes().to_vec() }
}

fn params(s: &str) -> BTreeMap<String, String> {
    s.split('&')
        .filter_map(|p| p.split_once('='))
        .map(|(k, v)| (percent_decode(k).unwrap(), percent_decode(v).unwrap()))
        .collect()
}

fn json(b: &[u8], name: &str) -> String {
    let v = foddi_json::field(b, name).unwrap();
    let mut out = alloc::vec![0u8; v.len()];
    let n = foddi_json::string(v, &mut out).unwrap();
    String::from_utf8(out[..n].to_vec()).unwrap()
}

impl Server {
    fn new_id(&mut self) -> String {
        self.count += 1;
        hex(&sha256(&self.count.to_le_bytes()))[..20].to_string()
    }

    fn content(&self, data: &[u8], range: Option<&str>) -> WebResponse {
        match range.filter(|_| !self.no_ranges) {
            Some(r) => {
                let (a, b) = r.strip_prefix("bytes=").unwrap().split_once('-').unwrap();
                let (a, b): (usize, usize) = (a.parse().unwrap(), b.parse().unwrap());
                if a >= data.len() {
                    return answer(416, "");
                }
                let mut r = answer(206, "");
                r.body = data[a..(b + 1).min(data.len())].to_vec();
                r
            }
            None => {
                let mut r = answer(200, "");
                r.body = data.to_vec();
                r
            }
        }
    }

    fn token(&mut self, provider: &str, p: &BTreeMap<String, String>) -> WebResponse {
        assert_eq!(p["client_id"], "app");
        assert_eq!(p.get("client_secret").is_some(), provider == "gdrive");
        match p["grant_type"].as_str() {
            "refresh_token" => {
                if self.revoked || p["refresh_token"] != self.refresh {
                    return answer(400, r#"{"error":"invalid_grant"}"#);
                }
                self.renewals += 1;
                self.uses = 7;
                self.access = self.new_id();
                // Microsoft gives a new refresh token each time.
                let more = if provider == "onedrive" {
                    self.refresh = self.new_id();
                    format!(r#","refresh_token":"{}""#, self.refresh)
                } else {
                    String::new()
                };
                answer(
                    200,
                    &format!(r#"{{"access_token":"{}","expires_in":3600{more}}}"#, self.access),
                )
            }
            "authorization_code" => {
                // The code this server "showed" is the challenge itself.
                let c = base64(&sha256(p["code_verifier"].as_bytes()));
                let c = c.trim_end_matches('=').replace('+', "-").replace('/', "_");
                if p["code"] != c {
                    return answer(400, r#"{"error":"invalid_grant"}"#);
                }
                answer(200, &format!(r#"{{"refresh_token":"{}"}}"#, self.refresh))
            }
            g => {
                assert_eq!(g, "urn:ietf:params:oauth:grant-type:device_code");
                assert_eq!(p["device_code"], "dev-1");
                self.polls += 1;
                match self.polls {
                    1 => answer(428, r#"{"error":"authorization_pending"}"#),
                    2 => answer(403, r#"{"error":"slow_down"}"#),
                    _ if self.revoked => answer(403, r#"{"error":"access_denied"}"#),
                    _ => answer(
                        200,
                        &format!(
                            r#"{{"refresh_token":"{}","scope":"https://www.googleapis.com/auth/drive.file"}}"#,
                            self.refresh
                        ),
                    ),
                }
            }
        }
    }

    fn dropbox(
        &mut self,
        path: &str,
        h: &dyn Fn(&str) -> Option<String>,
        body: &[u8],
    ) -> WebResponse {
        let missing = r#"{"error_summary":"path/not_found/...","error":{".tag":"path"}}"#;
        let arg = h("Dropbox-API-Arg").unwrap_or_default();
        match path {
            "content/files/upload" => {
                assert_eq!(json(arg.as_bytes(), "mode"), "overwrite");
                let p = json(arg.as_bytes(), "path");
                self.files.insert(p.to_ascii_lowercase(), (p, body.to_vec()));
                answer(200, "{}")
            }
            "content/files/download" => {
                let p = json(arg.as_bytes(), "path").to_ascii_lowercase();
                match self.files.get(&p) {
                    Some((_, d)) => self.content(d, h("Range").as_deref()),
                    None => answer(409, missing),
                }
            }
            "api/files/delete_v2" => {
                let p = json(body, "path").to_ascii_lowercase();
                if self.files.remove(&p).is_some() {
                    answer(200, "{}")
                } else {
                    answer(409, missing)
                }
            }
            "api/files/list_folder" | "api/files/list_folder/continue" => {
                let (dir, at) = if path.ends_with("continue") {
                    let c = json(body, "cursor");
                    let (d, n) = c.split_once('|').unwrap();
                    (d.to_string(), n.parse().unwrap())
                } else {
                    (json(body, "path").to_ascii_lowercase() + "/", 0usize)
                };
                let all: Vec<_> = self.files.keys().filter(|k| k.starts_with(&dir)).collect();
                if all.is_empty() {
                    return answer(409, missing);
                }
                let mut e = format!(r#"{{".tag":"folder","path_lower":"{dir}x"}}"#);
                for k in all.iter().skip(at).take(PAGE) {
                    e += &format!(r#",{{".tag":"file","path_lower":"{k}"}}"#);
                }
                let more = at + PAGE < all.len();
                answer(
                    200,
                    &format!(
                        r#"{{"entries":[{e}],"cursor":"{dir}|{}","has_more":{more}}}"#,
                        at + PAGE
                    ),
                )
            }
            _ => panic!("dropbox: {path}"),
        }
    }

    fn google(
        &mut self,
        method: &str,
        path: &str,
        q: &BTreeMap<String, String>,
        h: &dyn Fn(&str) -> Option<String>,
        body: &[u8],
    ) -> WebResponse {
        match (method, path) {
            ("GET", "api/files") => {
                if q["q"].starts_with("name=") {
                    assert!(q["q"].contains("name='My-Backup'"));
                    let f = self.folder.iter().map(|f| format!(r#"{{"id":"{f}"}}"#));
                    return answer(200, &format!(r#"{{"files":[{}]}}"#, f.collect::<String>()));
                }
                assert!(q["q"].contains(self.folder.as_deref().unwrap()));
                let at: usize = q.get("pageToken").map_or(0, |t| t.parse().unwrap());
                let list: Vec<String> = self
                    .files
                    .iter()
                    .skip(at)
                    .take(PAGE)
                    .map(|(id, (n, _))| format!(r#"{{"id":"{id}","name":"{n}"}}"#))
                    .collect();
                let next = if at + PAGE < self.files.len() {
                    format!(r#""nextPageToken":"{}","#, at + PAGE)
                } else {
                    String::new()
                };
                answer(200, &format!(r#"{{{next}"files":[{}]}}"#, list.join(",")))
            }
            ("POST", "api/files") => {
                assert_eq!(json(body, "mimeType"), "application/vnd.google-apps.folder");
                assert!(self.folder.is_none());
                let id = self.new_id();
                self.folder = Some(id.clone());
                answer(200, &format!(r#"{{"id":"{id}"}}"#))
            }
            ("POST" | "PATCH", _) if path.starts_with("content/files") => {
                assert_eq!(q["uploadType"], "resumable");
                let id = path.strip_prefix("content/files/").map(String::from);
                let name = if id.is_none() { json(body, "name") } else { String::new() };
                let up = self.new_id();
                self.uploads.insert(up.clone(), (id, name));
                let mut r = answer(200, "");
                r.location = Some(format!("{BASE}/gdrive/up/{up}"));
                r
            }
            ("GET", _) => {
                assert_eq!(q["alt"], "media");
                match self.files.get(path.strip_prefix("api/files/").unwrap()) {
                    Some((_, d)) => self.content(d, h("Range").as_deref()),
                    None => answer(404, "{}"),
                }
            }
            ("DELETE", _) => {
                let gone = self.files.remove(path.strip_prefix("api/files/").unwrap());
                answer(if gone.is_some() { 204 } else { 404 }, "")
            }
            _ => panic!("google: {method} {path}"),
        }
    }

    fn onedrive(
        &mut self,
        method: &str,
        path: &str,
        q: &BTreeMap<String, String>,
        h: &dyn Fn(&str) -> Option<String>,
        body: &[u8],
    ) -> WebResponse {
        let missing = r#"{"error":{"code":"itemNotFound","message":"private"}}"#;
        let rest = path.strip_prefix("api:/My-Backup").unwrap();
        if rest == ":/children" {
            if self.files.is_empty() {
                return answer(404, missing);
            }
            let at: usize = q.get("skip").map_or(0, |t| t.parse().unwrap());
            let list: Vec<String> = self
                .files
                .keys()
                .skip(at)
                .take(PAGE)
                .map(|n| format!(r#"{{"name":"{n}"}}"#))
                .collect();
            let next = if at + PAGE < self.files.len() {
                format!(r#""@odata.nextLink":"{BASE}/onedrive/{path}?skip={}","#, at + PAGE)
            } else {
                String::new()
            };
            return answer(200, &format!(r#"{{{next}"value":[{}]}}"#, list.join(",")));
        }
        let name = rest.strip_prefix('/').unwrap();
        match (method, name.strip_suffix(":/content")) {
            ("PUT", Some(n)) => {
                assert!(!n.contains('/'));
                self.files.insert(n.to_string(), (n.to_string(), body.to_vec()));
                answer(201, "{}")
            }
            ("GET", Some(n)) => match self.files.get(n) {
                None => answer(404, missing),
                Some((_, d)) if self.direct => self.content(d, h("Range").as_deref()),
                Some(_) => {
                    let mut r = answer(302, "");
                    r.location = Some(format!("https://files.test/onedrive/dl/{n}"));
                    r
                }
            },
            ("DELETE", None) => {
                answer(if self.files.remove(name).is_some() { 204 } else { 404 }, missing)
            }
            _ => panic!("onedrive: {method} {path}"),
        }
    }
}

impl Web for Fake {
    fn send(
        &mut self,
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> Result<WebResponse, Error> {
        let mut s = self.0.borrow_mut();
        let h = |n: &str| headers.iter().find(|(k, _)| *k == n).map(|(_, v)| v.to_string());
        let (path, query) = url.split_once('?').unwrap_or((url, ""));
        let (path, q) = (percent_decode(path).unwrap(), params(query));
        if let Some(n) = path.strip_prefix("https://files.test/onedrive/dl/") {
            // Another host: the token must not get there.
            assert_eq!(h("Authorization"), None);
            return Ok(s.content(&s.files[n].1, h("Range").as_deref()));
        }
        let path = path.strip_prefix("https://cloud.test/").unwrap();
        let (provider, path) = path.split_once('/').unwrap();
        if path == "start" {
            let p = params(core::str::from_utf8(body).unwrap());
            assert_eq!(p["client_id"], "app");
            let uri = if provider == "gdrive" { "verification_url" } else { "verification_uri" };
            return Ok(answer(
                200,
                &format!(
                    r#"{{"device_code":"dev-1","user_code":"ABCD-EFGH","{uri}":"https://cloud.test/device","expires_in":600,"interval":5}}"#
                ),
            ));
        }
        if path == "token" {
            return Ok(s.token(provider, &params(core::str::from_utf8(body).unwrap())));
        }
        if path == "revoke" {
            let known = match provider {
                "gdrive" => params(core::str::from_utf8(body).unwrap())["token"] == s.refresh,
                _ => h("Authorization") == Some(format!("Bearer {}", s.access)),
            };
            if !known || s.revoked {
                return Ok(answer(400, r#"{"error":"invalid_token"}"#));
            }
            s.revoked = true;
            return Ok(answer(200, "{}"));
        }
        if core::mem::take(&mut s.cut) {
            return Err(Error::Io(String::from("cut")));
        }
        match s.fail.pop() {
            None => {}
            Some(429) => {
                let mut r = answer(429, "{}");
                r.retry_after = Some(3);
                return Ok(r);
            }
            Some(403) => {
                return Ok(answer(403, r#"{"error":{"errors":[{"reason":"rateLimitExceeded"}]}}"#));
            }
            Some(f) => return Ok(answer(f, "{}")),
        }
        if let Some(up) = path.strip_prefix("up/") {
            assert_eq!(h("Authorization"), None);
            let (id, mut name) = s.uploads.remove(up).unwrap();
            let id = match id {
                Some(id) => {
                    name = s.files[&id].0.clone();
                    id
                }
                None => s.new_id(),
            };
            s.files.insert(id.clone(), (name, body.to_vec()));
            return Ok(answer(200, &format!(r#"{{"id":"{id}"}}"#)));
        }
        if s.uses == 0 || h("Authorization") != Some(format!("Bearer {}", s.access)) {
            return Ok(answer(401, "{}"));
        }
        s.uses -= 1;
        Ok(match provider {
            "dropbox" => s.dropbox(path, &h, body),
            "gdrive" => s.google(method, path, &q, &h, body),
            _ => s.onedrive(method, path, &q, &h, body),
        })
    }

    fn wait(&mut self, seconds: u32) {
        self.0.borrow_mut().waits.push(seconds);
    }
}

fn client(p: Provider) -> Client {
    let secret = if p == Provider::Google { hex(&sha256(b"test run")) } else { String::new() };
    Client { id: String::from("app"), secret }
}

fn sign_in(p: Provider, web: &mut Fake) -> SignIn {
    let ends = Endpoints::stand_in(p, BASE);
    SignIn::start(p, client(p), ends, web, &mut TestRng(1), clock()).unwrap()
}

fn setup(p: Provider) -> (Fake, Rc<RefCell<Session>>) {
    let web = Fake(Rc::new(RefCell::new(Server::default())));
    let refresh = web.0.borrow_mut().new_id();
    web.0.borrow_mut().refresh = refresh.clone();
    let s = Session::new(p, client(p), Endpoints::stand_in(p, BASE), &refresh, clock);
    (web, Rc::new(RefCell::new(s)))
}

struct Files(BTreeMap<String, Vec<u8>>);
impl Source for Files {
    fn list(&mut self, _: &str) -> Result<Vec<Entry>, Error> {
        Ok(self
            .0
            .iter()
            .map(|(n, d)| Entry {
                name: n.clone(),
                kind: EntryKind::File,
                size: d.len() as u64,
                mtime: 1,
            })
            .collect())
    }
    fn read(&mut self, path: &str, offset: u64, buf: &mut [u8]) -> Result<usize, Error> {
        let d = &self.0[path.rsplit('/').next().unwrap()][offset as usize..];
        let n = d.len().min(buf.len());
        buf[..n].copy_from_slice(&d[..n]);
        Ok(n)
    }
}

#[test]
fn device_sign_in() {
    for p in [Provider::Google, Provider::OneDrive] {
        let (mut web, _) = setup(p);
        let mut s = sign_in(p, &mut web);
        assert_eq!(
            (s.url.as_str(), s.user_code.as_str()),
            ("https://cloud.test/device", "ABCD-EFGH")
        );
        assert_eq!((s.interval, s.until), (5, clock() + 600));
        assert_eq!(s.poll(&mut web, "", clock()).unwrap(), Poll::Pending);
        assert_eq!(s.poll(&mut web, "", clock()).unwrap(), Poll::Pending);
        assert_eq!(s.interval, 10);
        let want = web.0.borrow().refresh.clone();
        assert_eq!(s.poll(&mut web, "", clock()).unwrap(), Poll::Done(want));
        web.0.borrow_mut().revoked = true;
        assert_eq!(s.poll(&mut web, "", clock()).unwrap(), Poll::Denied);
        assert_eq!(s.poll(&mut web, "", clock() + 600).unwrap(), Poll::Expired);
    }
}

#[test]
fn dropbox_sign_in_with_pkce() {
    let (mut web, _) = setup(Provider::Dropbox);
    let mut s = sign_in(Provider::Dropbox, &mut web);
    let q = params(s.url.split_once('?').unwrap().1);
    assert_eq!(q["code_challenge_method"], "S256");
    assert_eq!(q["token_access_type"], "offline");
    assert_eq!(q["code_challenge"].len(), 43);
    assert!(s.user_code.is_empty());
    assert_eq!(s.poll(&mut web, "", clock()).unwrap(), Poll::Pending);
    assert_eq!(s.poll(&mut web, "wrong", clock()).unwrap(), Poll::Denied);
    let want = web.0.borrow().refresh.clone();
    let code = format!(" {} ", q["code_challenge"]);
    assert_eq!(s.poll(&mut web, &code, clock()).unwrap(), Poll::Done(want));
    // The live address fits the largest QR code foddi-qr makes (287 bytes)
    // with Dropbox's 15-character app keys.
    let live = SignIn::start(
        Provider::Dropbox,
        Client { id: "a".repeat(15), secret: String::new() },
        Endpoints::live(Provider::Dropbox),
        &mut web,
        &mut TestRng(1),
        clock(),
    )
    .unwrap();
    assert!(live.url.len() <= 287, "{}", live.url.len());
}

#[test]
fn cloud_stores_hold_a_repository() {
    for p in PROVIDERS {
        let (web, session) = setup(p);
        let mut rng = TestRng(50);
        let mut big = alloc::vec![0u8; 60_000];
        rng.fill(&mut big);
        let mut files = Files(BTreeMap::new());
        files.0.insert(String::from("a.bin"), big);
        files.0.insert(String::from("b.txt"), b"hello".to_vec());
        let mut store = Cloud::new(web.clone(), session.clone(), "My-Backup").unwrap();
        assert!(matches!(store.get("config"), Err(Error::NotFound(_))), "{p:?}");
        assert!(store.list("").unwrap().is_empty());
        Repository::init(&mut store, "correct horse", 1000, SMALL, 1 << 16, &mut rng).unwrap();
        let mut repo = Repository::open(&mut store, "correct horse").unwrap();
        let opts = BackupOptions { paths: &["/disk"], exclude: &[], host: "t", time: 100 };
        // Busy answers and a cut connection on the way are ridden out.
        web.0.borrow_mut().fail = [503, 403, 429].to_vec();
        web.0.borrow_mut().cut = true;
        let (id, _) = repo.backup(&mut files, &opts, &mut rng).unwrap();
        assert_eq!(web.0.borrow().waits.len(), 4, "{p:?}");
        assert!(web.0.borrow().waits.contains(&3));
        assert!(repo.check(true).unwrap().problems.is_empty());
        drop(repo);

        // Another machine, with every way a range can be answered.
        for (direct, no_ranges) in [(false, false), (true, false), (false, true)] {
            web.0.borrow_mut().direct = direct;
            web.0.borrow_mut().no_ranges = no_ranges;
            let mut other = Cloud::new(web.clone(), session.clone(), "My-Backup").unwrap();
            let config = other.get("config").unwrap();
            assert_eq!(other.get_range("config", 2, 5).unwrap(), config[2..7]);
            assert!(matches!(other.get_range("config", 1 << 20, 5), Err(Error::Corrupt(_))));
            let mut repo = Repository::open(&mut other, "correct horse").unwrap();
            assert_eq!(repo.snapshots().unwrap()[0].0, id);
        }

        // A full copy, names and bytes.
        let mut local = MemStore::default();
        replicate(&mut store, &mut local).unwrap();
        let mut names = store.list("").unwrap();
        names.sort();
        assert_eq!(names, local.objects.keys().cloned().collect::<Vec<_>>(), "{p:?}");
        assert!(names.len() > PAGE);
        let packs = store.list("data/").unwrap();
        assert!(!packs.is_empty() && packs.iter().all(|n| n.starts_with("data/")));

        // Writing an object again replaces it.
        let before = web.0.borrow().files.len();
        store.put("config", b"other").unwrap();
        assert_eq!(store.get("config").unwrap(), b"other");
        assert_eq!(web.0.borrow().files.len(), before);
        store.delete("config").unwrap();
        store.delete("config").unwrap();
        assert!(matches!(store.get("config"), Err(Error::NotFound(_))));

        // Tokens ran out several times; Microsoft's new ones are handed on.
        assert!(web.0.borrow().renewals > 1);
        let renewed = session.borrow_mut().take_renewed();
        assert_eq!(renewed.is_some(), p == Provider::OneDrive);
        assert!(session.borrow_mut().take_renewed().is_none());

        // The user took the access back.
        web.0.borrow_mut().revoked = true;
        web.0.borrow_mut().uses = 0;
        let mut fresh = Cloud::new(web.clone(), session.clone(), "My-Backup").unwrap();
        assert!(!session.borrow().refused());
        assert_eq!(fresh.get("keys/1"), Err(Error::SignIn));
        assert!(session.borrow().refused());

        // A service that stays down is an error in the end.
        web.0.borrow_mut().revoked = false;
        web.0.borrow_mut().fail = alloc::vec![503; 20];
        assert!(matches!(fresh.get("data/x"), Err(Error::Io(_))));
        // A full drive says so.
        web.0.borrow_mut().fail = alloc::vec![507];
        let e = store.put("keys/1", b"x").unwrap_err();
        assert!(matches!(&e, Error::Io(s) if s.contains("full")), "{e:?}");
    }
}

#[test]
fn folder_names() {
    for good in ["FoddiOS-Backup", "a", "Old.PC_2"] {
        assert!(valid_folder(good));
    }
    for bad in ["", ".x", "x.", "a/b", "a b", "it's", "..", &"x".repeat(65)] {
        assert!(!valid_folder(bad), "{bad}");
    }
}

#[test]
fn access_is_given_back() {
    for p in PROVIDERS {
        let (mut web, session) = setup(p);
        let mut s = session.borrow_mut();
        let closed = s.revoke(&mut web).unwrap();
        // Microsoft has no call for it: the user is told.
        assert_eq!(closed, p != Provider::OneDrive);
        assert_eq!(web.0.borrow().revoked, closed);
        assert_eq!(s.refused(), closed);
        if closed {
            // A token that is already gone is no error.
            assert!(s.revoke(&mut web).unwrap());
            let token = web.0.borrow().refresh.clone();
            let ends = Endpoints::stand_in(p, BASE);
            let again = Session::new(p, client(p), ends, &token, clock).revoke(&mut web);
            assert!(again.unwrap());
        }
    }
}
