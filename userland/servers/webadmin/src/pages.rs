//! The HTML of the panel's pages. Text comes from the locale catalogs
//! (`web.*` keys); everything taken from requests or the disk is escaped.

use core::fmt::Write;
use core::sync::atomic::{AtomicBool, Ordering};
use foddi_http::Out;
use foddi_locale::{Lang, tr};

const STYLE: &str = ":root{color-scheme:dark}\
body{margin:0;font:15px/1.5 system-ui,-apple-system,'Segoe UI',sans-serif;background:#1c1b1f;color:#f2f1f4}\
header{display:flex;align-items:center;gap:24px;padding:12px 28px;background:#242328;border-bottom:1px solid #2f2e34}\
.brand{font-weight:700;font-size:17px;margin-right:12px}.brand b{color:#4565a6}\
nav{display:flex;gap:6px;flex:1}nav a{color:#c9c7cf;text-decoration:none;padding:6px 14px;border-radius:999px}\
nav a.on{background:#4565a6;color:#fff}\
main{max-width:980px;margin:28px auto;padding:0 20px}\
.card{background:#242328;border-radius:14px;padding:20px 24px;margin-bottom:18px}\
h1{font-size:22px;margin:0 0 16px}h2{font-size:13px;color:#a9a7b0;margin:0 0 12px;text-transform:uppercase;letter-spacing:.05em}\
dl{display:grid;grid-template-columns:200px 1fr;gap:8px 12px;margin:0}dt{color:#a9a7b0}dd{margin:0}\
table{width:100%;border-collapse:collapse}td,th{text-align:left;padding:8px 6px;border-bottom:1px solid #2f2e34}\
th{color:#a9a7b0;font-weight:500}td.num{text-align:right;white-space:nowrap}\
a{color:#f5a36b;text-decoration:none}a:hover{text-decoration:underline}\
button{background:#4565a6;color:#fff;border:0;border-radius:999px;padding:8px 18px;font:inherit;cursor:pointer}\
button.ghost{background:#3a3940}button.small{padding:3px 12px;font-size:13px}\
input{background:#1c1b1f;color:inherit;border:1px solid #3a3940;border-radius:10px;padding:8px 12px;font:inherit}\
input[type=password],input.wide{width:100%;box-sizing:border-box}\
select{background:#1c1b1f;color:inherit;border:1px solid #3a3940;border-radius:10px;padding:8px 10px;font:inherit}\
label.check{display:inline;margin:0 10px 0 0;color:inherit}td input[type=password]{width:9em}.row input[type=password]{width:auto}\
.err{background:#4a1f1a;color:#ffb4a6;padding:10px 14px;border-radius:10px;margin-bottom:14px}\
.narrow{max-width:440px;margin:70px auto}label{display:block;margin:14px 0 4px;color:#a9a7b0}\
.row{display:flex;gap:10px;align-items:center;flex-wrap:wrap;margin-top:14px}form.inline{display:inline;margin:0}\
.muted{color:#a9a7b0}.ok{color:#6fd39a}.bad{color:#ffb4a6;font-weight:600}.warn{color:#f0c070;font-weight:600}";

/// The tabs of the navigation bar.
#[derive(Clone, Copy, PartialEq)]
pub enum Tab {
    Overview,
    Files,
    Shares,
    Users,
    Manage,
}

/// The signed-in user of the request being answered is an
/// administrator: the navigation bar shows every tab.
static NAV_ADMIN: AtomicBool = AtomicBool::new(false);

pub fn set_nav_admin(admin: bool) {
    NAV_ADMIN.store(admin, Ordering::Relaxed);
}

/// Starts a page. `nav` shows the navigation bar (signed in).
pub fn start(o: &mut Out, lang: Lang, nav: Option<Tab>) {
    let code = if lang == Lang::Italian { "it" } else { "en" };
    let _ = write!(
        o,
        "<!DOCTYPE html><html lang=\"{code}\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <title>{}</title><style>{STYLE}</style></head><body>",
        tr(lang, "web.title")
    );
    let Some(tab) = nav else { return };
    o.str("<header><div class=\"brand\">Foddi<b>OS</b> Server</div><nav>");
    let admin = NAV_ADMIN.load(Ordering::Relaxed);
    for (t, href, key) in [
        (Tab::Overview, "/", "web.nav.overview"),
        (Tab::Files, "/files/", "web.nav.files"),
        (Tab::Shares, "/shares/", "web.nav.shares"),
        (Tab::Manage, "/manage/", "web.nav.manage"),
        (Tab::Users, "/users", "web.nav.users"),
    ] {
        if !admin && t != Tab::Shares {
            continue;
        }
        let class = if t == tab { " class=\"on\"" } else { "" };
        let _ = write!(o, "<a href=\"{href}\"{class}>{}</a>", tr(lang, key));
    }
    let _ = write!(
        o,
        "</nav><form class=\"inline\" method=\"post\" action=\"/logout\">\
         <button class=\"ghost small\">{}</button></form></header>",
        tr(lang, "web.signout")
    );
}

/// One shared folder on the Shares page.
#[derive(Clone, Copy)]
pub struct ShareRow {
    pub name: foddi_accounts::Name,
    pub write: bool,
    /// Its disk or volume is mounted.
    pub available: bool,
}

pub struct ShareList {
    pub rows: [Option<ShareRow>; foddi_accounts::MAX_SHARES],
    pub address: Option<libfoddi::net::Ipv4>,
    pub user: foddi_accounts::Name,
}

/// The shared folders the signed-in user may open, and the form to
/// change their own password.
pub fn shares(o: &mut Out, lang: Lang, list: &ShareList) {
    start(o, lang, Some(Tab::Shares));
    let _ = write!(o, "<main><h1>{}</h1><div class=\"card\">", tr(lang, "web.nav.shares"));
    let mut any = false;
    o.str("<table>");
    for row in list.rows.iter().flatten() {
        any = true;
        let name = row.name.as_str();
        let _ = write!(o, "<tr><td>📁 <a href=\"/shares/{name}/\">{name}</a></td><td>");
        o.str(tr(lang, if row.write { "web.shares.read_write" } else { "web.shares.read" }));
        if !row.available {
            let _ =
                write!(o, " · <span class=\"warn\">{}</span>", tr(lang, "web.shares.unavailable"));
        }
        o.str("</td><td class=\"muted\">");
        if let Some(ip) = list.address {
            let _ = write!(o, "\\\\{ip}\\{name}");
        }
        o.str("</td></tr>");
    }
    o.str("</table>");
    if !any {
        let _ = write!(o, "<p class=\"muted\">{}</p>", tr(lang, "web.shares.none"));
    }
    let _ = write!(
        o,
        "<p class=\"muted\">{} <b>{}</b></p></div>",
        tr(lang, "web.shares.smb_hint"),
        list.user.as_str()
    );
    let _ = write!(
        o,
        "<div class=\"card\"><h2>{}</h2><form method=\"post\" action=\"/password\">\
         <label for=\"p0\">{}</label><input id=\"p0\" type=\"password\" name=\"current\" \
         autocomplete=\"current-password\" required>\
         <label for=\"p1\">{}</label><input id=\"p1\" type=\"password\" name=\"password\" \
         autocomplete=\"new-password\" minlength=\"8\" required>\
         <label for=\"p2\">{}</label><input id=\"p2\" type=\"password\" name=\"password2\" \
         autocomplete=\"new-password\" minlength=\"8\" required>\
         <div class=\"row\"><button>{}</button></div></form></div></main>",
        tr(lang, "web.password.change"),
        tr(lang, "web.password.current"),
        tr(lang, "web.password.new"),
        tr(lang, "web.password.again"),
        tr(lang, "web.save")
    );
    end(o);
}

pub fn end(o: &mut Out) {
    o.str("</body></html>");
}

fn error_box(o: &mut Out, lang: Lang, error: Option<&'static str>) {
    if let Some(key) = error {
        let _ = write!(o, "<div class=\"err\">{}</div>", tr(lang, key));
    }
}

/// The first page while no password exists.
pub fn setup(o: &mut Out, lang: Lang, error: Option<&'static str>) {
    start(o, lang, None);
    let _ = write!(
        o,
        "<main class=\"narrow\"><div class=\"card\"><h1>{}</h1><p class=\"muted\">{}</p>",
        tr(lang, "web.setup.title"),
        tr(lang, "web.setup.text")
    );
    error_box(o, lang, error);
    let _ = write!(
        o,
        "<form method=\"post\" action=\"/setup\">\
         <label for=\"code\">{}</label><input id=\"code\" name=\"code\" class=\"wide\" \
         inputmode=\"numeric\" autocomplete=\"off\" required>\
         <label for=\"p1\">{}</label><input id=\"p1\" type=\"password\" name=\"password\" \
         autocomplete=\"new-password\" minlength=\"8\" required>\
         <label for=\"p2\">{}</label><input id=\"p2\" type=\"password\" name=\"password2\" \
         autocomplete=\"new-password\" minlength=\"8\" required>\
         <div class=\"row\"><button>{}</button></div></form></div></main>",
        tr(lang, "web.setup.code"),
        tr(lang, "web.password"),
        tr(lang, "web.password.again"),
        tr(lang, "web.setup.save")
    );
    end(o);
}

pub fn login(o: &mut Out, lang: Lang, error: Option<&'static str>) {
    start(o, lang, None);
    let _ = write!(
        o,
        "<main class=\"narrow\"><div class=\"card\"><h1>{}</h1><p class=\"muted\">{}</p>",
        tr(lang, "web.login.title"),
        tr(lang, "web.login.text")
    );
    error_box(o, lang, error);
    let _ = write!(
        o,
        "<form method=\"post\" action=\"/login\">\
         <label for=\"u\">{}</label><input id=\"u\" name=\"user\" class=\"wide\" \
         autocomplete=\"username\" autocapitalize=\"none\" value=\"admin\" required>\
         <label for=\"p\">{}</label><input id=\"p\" type=\"password\" name=\"password\" \
         autocomplete=\"current-password\" autofocus required>\
         <div class=\"row\"><button>{}</button></div></form></div></main>",
        tr(lang, "web.user"),
        tr(lang, "web.password"),
        tr(lang, "web.login.button")
    );
    end(o);
}

/// A simple message page with a link back.
pub fn message(o: &mut Out, lang: Lang, key: &'static str, back: &str, signed_in: bool) {
    start(o, lang, signed_in.then_some(Tab::Shares));
    let _ =
        write!(o, "<main><div class=\"card\"><div class=\"err\">{}</div><a href=\"", tr(lang, key));
    o.url(back);
    let _ = write!(o, "\">{}</a></div></main>", tr(lang, "web.back"));
    end(o);
}

/// What the overview shows.
pub struct Status {
    pub address: Option<[libfoddi::net::Ipv4; 3]>,
    pub uptime_ms: u64,
    pub disk: bool,
    /// Disk size and free space in bytes.
    pub space: Option<(u64, u64)>,
    /// The machine's network and prefix length.
    pub local_net: Option<(libfoddi::net::Ipv4, u32)>,
    /// The network NFS is allowed for (empty: NFS is off).
    pub nfs: [u8; 40],
    pub nfs_len: usize,
    /// Volumes of other disks.
    pub vols: [Vol; MAX_VOLS],
    /// The disks, as storaged lists them.
    pub disks: [Option<DiskRow>; MAX_DISKS],
    /// The HTTPS address and the certificate's fingerprint.
    pub secure: Option<([u8; 32], usize, [u8; 95])>,
    /// Plain HTTP only redirects to HTTPS.
    pub https_only: bool,
    /// FoddiOS Remote Desktop: its switch and what its server says.
    pub remote: (bool, Option<libfoddi::remote::Status>),
}

pub const MAX_DISKS: usize = 4;

/// A disk on the overview: size, model, whether FoddiOS runs from it and
/// its health.
#[derive(Clone, Copy)]
pub struct DiskRow {
    pub disk: libfoddi::storage::Disk,
    pub health: libfoddi::fs::Health,
}

pub const MAX_VOLS: usize = 4;

/// A volume of another disk, as the overview shows it.
#[derive(Clone, Copy)]
pub struct Vol {
    title: [u8; 16],
    title_len: usize,
    share: [u8; 16],
    share_len: usize,
    /// Size and free space in bytes.
    pub space: Option<(u64, u64)>,
}

impl Vol {
    pub const EMPTY: Vol =
        Vol { title: [0; 16], title_len: 0, share: [0; 16], share_len: 0, space: None };

    pub fn new(title: &str, share: &str, space: Option<(u64, u64)>) -> Vol {
        let mut v = Vol::EMPTY;
        v.title_len = title.len().min(16);
        v.title[..v.title_len].copy_from_slice(&title.as_bytes()[..v.title_len]);
        v.share_len = share.len().min(16);
        v.share[..v.share_len].copy_from_slice(&share.as_bytes()[..v.share_len]);
        v.space = space;
        v
    }

    fn title(&self) -> &str {
        core::str::from_utf8(&self.title[..self.title_len]).unwrap_or("")
    }

    fn share(&self) -> &str {
        core::str::from_utf8(&self.share[..self.share_len]).unwrap_or("")
    }
}

/// The Remote desktop card: the switch, where to connect, the fingerprint
/// and who is connected.
fn remote(o: &mut Out, lang: Lang, s: &Status) {
    use libfoddi::remote::State;
    let (on, status) = s.remote;
    let status = status.filter(|_| on);
    let state = status.map_or(State::Off, |st| st.state);
    let _ = write!(o, "<div class=\"card\"><h2>{}</h2><dl>", tr(lang, "web.remote"));
    let key = match (on, state) {
        (false, _) => "web.remote.off",
        (true, State::Listening) => "web.remote.on",
        (true, State::NoNetwork) => "web.remote.no_network",
        (true, State::Off) => "web.remote.starting",
    };
    let (value, turn) =
        if on { ("off", "web.remote.turn_off") } else { ("on", "web.remote.turn_on") };
    let _ = write!(
        o,
        "<dt>{}</dt><dd>{} <form class=\"inline\" method=\"post\" action=\"/remote\">\
         <input type=\"hidden\" name=\"remote\" value=\"{value}\">\
         <button class=\"ghost small\">{}</button></form></dd>",
        tr(lang, "web.remote.state"),
        tr(lang, key),
        tr(lang, turn)
    );
    if let Some(st) = status.filter(|_| state == State::Listening) {
        let _ = write!(
            o,
            "<dt>{}</dt><dd>{}:{}</dd><dt>{}</dt><dd>",
            tr(lang, "web.remote.address"),
            libfoddi::net::Ipv4(st.address),
            st.port,
            tr(lang, "web.remote.fingerprint")
        );
        // In groups of four, as the clients show it.
        for (i, group) in st.fingerprint.chunks(4).enumerate() {
            if i > 0 {
                o.str(" ");
            }
            o.html(core::str::from_utf8(group).unwrap_or(""));
        }
        let _ = write!(
            o,
            "<br><span class=\"muted\">{}</span></dd><dt>{}</dt><dd>",
            tr(lang, "web.remote.fingerprint.note"),
            tr(lang, "web.remote.who")
        );
        match st.client {
            Some(c) => {
                // The names come from the other computer: escaped.
                o.html(c.device.as_str());
                o.str(" · ");
                o.html(c.account.as_str());
                let _ = write!(
                    o,
                    " · {} <form class=\"inline\" method=\"post\" action=\"/remote\">\
                     <input type=\"hidden\" name=\"disconnect\" value=\"now\">\
                     <button class=\"ghost small\">{}</button></form>",
                    libfoddi::net::Ipv4(c.peer),
                    tr(lang, "web.remote.disconnect")
                );
            }
            None => o.str(tr(lang, "web.remote.who.none")),
        }
        o.str("</dd>");
    }
    o.str("</dl></div>");
}

pub fn overview(o: &mut Out, lang: Lang, s: &Status) {
    start(o, lang, Some(Tab::Overview));
    let _ = write!(o, "<main><h1>{}</h1>", tr(lang, "web.nav.overview"));
    let _ = write!(o, "<div class=\"card\"><h2>{}</h2><dl>", tr(lang, "web.overview.network"));
    match s.address {
        Some([ip, gw, dns]) => {
            let _ = write!(
                o,
                "<dt>{}</dt><dd>{ip}</dd><dt>{}</dt><dd>{gw}</dd><dt>{}</dt><dd>{dns}</dd>",
                tr(lang, "web.overview.address"),
                tr(lang, "web.overview.gateway"),
                tr(lang, "web.overview.dns")
            );
        }
        None => {
            let _ = write!(o, "<dt>{}</dt><dd>–</dd>", tr(lang, "web.overview.address"));
        }
    }
    let secs = s.uptime_ms / 1000;
    let (d, h, m) = (secs / 86400, secs / 3600 % 24, secs / 60 % 60);
    let _ = write!(
        o,
        "</dl></div><div class=\"card\"><h2>{}</h2><dl><dt>{}</dt><dd>FoddiOS 0.1</dd>\
         <dt>{}</dt><dd>",
        tr(lang, "web.overview.system"),
        tr(lang, "web.overview.version"),
        tr(lang, "web.overview.uptime")
    );
    if d > 0 {
        let _ = write!(o, "{d} d ");
    }
    let _ = write!(o, "{h} h {m} min</dd><dt>{}</dt><dd>", tr(lang, "web.overview.disk"));
    if s.disk {
        let _ = write!(o, "<span class=\"ok\">{}</span>", tr(lang, "web.overview.disk.ok"));
        if let Some((total, free)) = s.space {
            o.str(" · ");
            size(o, lang, free);
            let _ = write!(o, " {} ", tr(lang, "web.overview.disk.free_of"));
            size(o, lang, total);
        }
    } else {
        o.str(tr(lang, "web.overview.disk.none"));
    }
    let _ = write!(
        o,
        "</dd><dt>{}</dt><dd>{}",
        tr(lang, "web.overview.services"),
        tr(lang, "web.overview.panel")
    );
    if let Some((url, len, fp)) = &s.secure {
        let url = core::str::from_utf8(&url[..*len]).unwrap_or("");
        let fp = core::str::from_utf8(fp).unwrap_or("");
        let _ = write!(
            o,
            "<br>{}: <a href=\"{url}/\">{url}</a><br><span class=\"muted\">{} {fp}</span>",
            tr(lang, "web.overview.secure"),
            tr(lang, "web.overview.fingerprint")
        );
        let (value, key) = if s.https_only {
            ("off", "web.overview.https_only.turn_off")
        } else {
            ("on", "web.overview.https_only.turn_on")
        };
        let _ = write!(
            o,
            "<br>{} <form class=\"inline\" method=\"post\" action=\"/security\">\
             <input type=\"hidden\" name=\"https_only\" value=\"{value}\">\
             <button class=\"ghost small\">{}</button></form>",
            tr(
                lang,
                if s.https_only {
                    "web.overview.https_only.on"
                } else {
                    "web.overview.https_only.off"
                }
            ),
            tr(lang, key)
        );
    }
    o.str("</dd></dl></div>");
    if s.disk {
        remote(o, lang, s);
    }
    if let (Some([ip, _, _]), true) = (s.address, s.disk) {
        let _ = write!(
            o,
            "<div class=\"card\"><h2>{}</h2><dl><dt>Windows</dt><dd>\\\\{ip}\\Disk</dd>\
             <dt>{}</dt><dd>smb://{ip}/Disk</dd><dt>{}</dt><dd>{}</dd><dt>NFS</dt><dd>",
            tr(lang, "web.overview.sharing"),
            tr(lang, "web.overview.sharing.other"),
            tr(lang, "web.overview.sharing.user"),
            tr(lang, "web.overview.sharing.login")
        );
        let nfs = core::str::from_utf8(&s.nfs[..s.nfs_len]).unwrap_or("");
        if !nfs.is_empty() {
            let _ = write!(o, "{ip}:/Disk · {} ", tr(lang, "web.overview.nfs.on"));
            o.html(nfs);
            let _ = write!(
                o,
                "<form class=\"inline\" method=\"post\" action=\"/sharing\">\
                 <input type=\"hidden\" name=\"nfs\" value=\"off\">\
                 <button class=\"ghost small\">{}</button></form>",
                tr(lang, "web.overview.nfs.turn_off")
            );
        } else {
            let _ = write!(o, "{} ", tr(lang, "web.overview.nfs.off"));
            if let Some((net, bits)) = s.local_net {
                let _ = write!(
                    o,
                    "<form class=\"inline\" method=\"post\" action=\"/sharing\">\
                     <input type=\"hidden\" name=\"nfs\" value=\"on\">\
                     <button class=\"small\">{} {net}/{bits}</button></form>",
                    tr(lang, "web.overview.nfs.turn_on")
                );
            }
        }
        o.str("</dd></dl></div>");
    }
    disks(o, lang, s);
    volumes(o, lang, s);
    o.str("</main>");
    end(o);
}

/// The disks card: each disk with its health.
fn disks(o: &mut Out, lang: Lang, s: &Status) {
    if s.disks.iter().all(|d| d.is_none()) {
        return;
    }
    let _ = write!(o, "<div class=\"card\"><h2>{}</h2><dl>", tr(lang, "web.overview.disks"));
    for (i, row) in s.disks.iter().enumerate() {
        let Some(row) = row else { continue };
        let _ = write!(o, "<dt>{} {}</dt><dd>", tr(lang, "web.overview.disk"), i + 1);
        size(o, lang, row.disk.sectors * 512);
        if !row.disk.model().is_empty() {
            o.str(" · ");
            o.html(row.disk.model());
        }
        if row.disk.flags & libfoddi::storage::DISK_SYSTEM != 0 {
            let _ = write!(o, " · {}", tr(lang, "web.overview.disks.system"));
        }
        let h = row.health;
        if h.monitored {
            use libfoddi::storage::{Verdict, verdict};
            let (class, key) = match verdict(&h) {
                Verdict::Failing => ("bad", "web.overview.disks.failing"),
                Verdict::Attention => ("warn", "web.overview.disks.attention"),
                Verdict::Good => ("ok", "web.overview.disks.good"),
            };
            let _ = write!(o, "<br><span class=\"{class}\">{}</span>", tr(lang, key));
            if let Some(t) = h.temperature {
                let _ = write!(o, " · {t} °C");
            }
            if let Some(hours) = h.power_on_hours {
                let _ = write!(o, " · {hours} {}", tr(lang, "web.overview.disks.hours"));
            }
            if let Some(n) = h.reallocated.filter(|&n| n > 0) {
                let _ = write!(o, " · {n} {}", tr(lang, "web.overview.disks.reallocated"));
            }
        }
        o.str("</dd>");
    }
    o.str("</dl></div>");
}

/// The volumes card: each volume of another disk, its space and where
/// to find it over SMB.
fn volumes(o: &mut Out, lang: Lang, s: &Status) {
    if s.vols.iter().all(|v| v.title_len == 0) {
        return;
    }
    let _ = write!(o, "<div class=\"card\"><h2>{}</h2><dl>", tr(lang, "web.overview.volumes"));
    for v in s.vols.iter().filter(|v| v.title_len > 0) {
        o.str("<dt>");
        o.html(v.title());
        o.str("</dt><dd>");
        if let Some((total, free)) = v.space {
            size(o, lang, free);
            let _ = write!(o, " {} ", tr(lang, "web.overview.disk.free_of"));
            size(o, lang, total);
        }
        if let Some([ip, _, _]) = s.address {
            let _ = write!(o, " · \\\\{ip}\\");
            o.html(v.share());
        }
        o.str("</dd>");
    }
    o.str("</dl></div>");
}

/// A size in bytes, in the largest unit that keeps it at least 1.
pub fn size(o: &mut Out, lang: Lang, bytes: u64) {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1000 {
        let _ = write!(o, "{bytes} B");
        return;
    }
    let mut value = bytes * 10 / 1000;
    let mut unit = 0;
    while value >= 10_000 && unit + 1 < UNITS.len() {
        value /= 1000;
        unit += 1;
    }
    let sep = if lang == Lang::Italian { ',' } else { '.' };
    let _ = write!(o, "{}{sep}{} {}", value / 10, value % 10, UNITS[unit]);
}

/// A FAT date and time as `YYYY-MM-DD HH:MM`.
pub fn date(o: &mut Out, fat: u32) {
    if fat == 0 {
        o.str("–");
        return;
    }
    let (date, time) = (fat >> 16, fat & 0xffff);
    let _ = write!(
        o,
        "{}-{:02}-{:02} {:02}:{:02}",
        1980 + (date >> 9),
        date >> 5 & 15,
        date & 31,
        time >> 11,
        time >> 5 & 63
    );
}

/// Script for the upload form: sends each chosen file with PUT to the
/// current folder, then reloads the listing.
pub const UPLOAD_SCRIPT: &str = "<script>\
document.getElementById('up').onsubmit=async function(e){e.preventDefault();\
var b=this.querySelector('button');b.disabled=true;b.textContent=b.dataset.busy;\
var dir=location.pathname.endsWith('/')?location.pathname:location.pathname+'/';\
for(var f of document.getElementById('pick').files){\
var r=await fetch(dir+encodeURIComponent(f.name),{method:'PUT',headers:{'X-Foddi-Upload':'1'},body:f});\
if(!r.ok){document.body.innerHTML=await r.text();return}}location.reload()};</script>";
