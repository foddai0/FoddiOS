//! The administrators' pages for accounts: Users (users and groups) and
//! Shared folders (which folder, on which disk, who may read or change
//! it, NFS), and the password form every user has.
//!
//! Every change is saved to `FoddiOS/accounts` at once; smbd and nfsd
//! read the file again when it changes.

use crate::{Conn, Method, Out, Req, Server, page, password_error, redirect, web};
use core::fmt::Write;
use foddi_accounts::{Access, Accounts, Error, MAX_GROUPS, MAX_SHARES, MAX_USERS, Name};
use foddi_locale::{Lang, tr};
use libfoddi::println;
use libfoddi::syscall::EEXIST;

fn error_key(e: Error) -> &'static str {
    match e {
        Error::BadName => "web.accounts.bad_name",
        Error::BadPath => "web.accounts.bad_path",
        Error::Exists => "web.accounts.exists",
        Error::Full => "web.accounts.full",
        Error::NotFound => "web.error.not_found",
        Error::LastAdmin => "web.accounts.last_admin",
    }
}

/// Saves the accounts and goes to `to`, or shows `e`'s message.
fn done(server: &mut Server, c: &mut Conn, result: Result<(), Error>, to: &str) {
    match result {
        Ok(()) => {
            if !server.auth.save(server.disk.as_mut()) {
                println!("webadmin: cannot save the accounts");
                return page(c, 500, "", false, |o, l, s| {
                    crate::pages::message(o, l, "web.error.disk", to, s)
                });
            }
            redirect(c, to, "")
        }
        Err(e) => {
            let key = error_key(e);
            page(c, 400, "", false, |o, l, s| crate::pages::message(o, l, key, to, s))
        }
    }
}

fn index(query: &str, name: &str) -> Option<usize> {
    let mut v = [0u8; 8];
    web::field(query, name, &mut v)?.parse().ok()
}

/// `/users`: GET shows the page, POST `?op=...` changes something.
pub fn users(server: &mut Server, c: &mut Conn, r: &Req, body: &str) {
    if matches!(r.method, Method::Get | Method::Head) {
        let a = &server.auth.accounts;
        let me = c.user.unwrap_or(usize::MAX);
        return page(c, 200, "", r.method == Method::Head, |o, l, _s| users_page(o, l, a, me));
    }
    if r.method != Method::Post {
        return redirect(c, "/users", "");
    }
    let mut v = [0u8; 24];
    let op = web::field(r.query(), "op", &mut v).unwrap_or("");
    let u = index(r.query(), "u");
    let (mut nb, mut p1, mut p2) = ([0u8; 64], [0u8; 256], [0u8; 256]);
    let name = web::field(body, "name", &mut nb).unwrap_or("").trim();
    let pw = web::field(body, "password", &mut p1).unwrap_or("");
    let pw2 = web::field(body, "password2", &mut p2).unwrap_or("");
    let a = &mut server.auth.accounts;
    let result = match (op, u) {
        ("add", _) => {
            if let Some(key) = password_error(pw, pw2) {
                return page(c, 400, "", false, |o, l, s| {
                    crate::pages::message(o, l, key, "/users", s)
                });
            }
            let mut flag = [0u8; 8];
            let admin = web::field(body, "admin", &mut flag) == Some("on");
            match a.add_user(name, admin) {
                Ok(i) => {
                    server.auth.set_password(i, pw);
                    println!("webadmin: user '{name}' added");
                    Ok(())
                }
                Err(e) => Err(e),
            }
        }
        ("password", Some(u)) => {
            if let Some(key) = password_error(pw, pw2) {
                return page(c, 400, "", false, |o, l, s| {
                    crate::pages::message(o, l, key, "/users", s)
                });
            }
            if a.user(u).is_none() {
                Err(Error::NotFound)
            } else {
                server.auth.set_password(u, pw);
                Ok(())
            }
        }
        ("remove", Some(u)) if Some(u) == c.user => Err(Error::LastAdmin),
        ("remove", Some(u)) => a.remove_user(u).map(|_| server.auth.end_sessions_of(u)),
        ("admin", Some(u)) => {
            let mut flag = [0u8; 8];
            let on = web::field(body, "admin", &mut flag) == Some("on");
            if Some(u) == c.user && !on { Err(Error::LastAdmin) } else { a.set_admin(u, on) }
        }
        ("groups", Some(u)) => {
            let mut result = Ok(());
            for g in 0..MAX_GROUPS {
                if a.groups[g].is_none() {
                    continue;
                }
                let mut key = [0u8; 8];
                let mut k = Out::new(&mut key);
                let _ = write!(k, "g{g}");
                let n = k.len;
                let key = core::str::from_utf8(&key[..n]).unwrap_or("");
                let mut flag = [0u8; 8];
                let member = web::field(body, key, &mut flag) == Some("on");
                result = result.and(a.set_member(u, g, member));
            }
            result
        }
        ("group-add", _) => a.add_group(name).map(|_| ()),
        ("group-remove", _) => match index(r.query(), "g") {
            Some(g) => a.remove_group(g),
            None => Err(Error::NotFound),
        },
        _ => Err(Error::NotFound),
    };
    done(server, c, result, "/users");
}

fn users_page(o: &mut Out, lang: Lang, a: &Accounts, me: usize) {
    crate::pages::start(o, lang, Some(crate::pages::Tab::Users));
    let _ = write!(
        o,
        "<main><h1>{}</h1><div class=\"card\"><h2>{}</h2><table><tr><th>{}</th><th>{}</th>\
         <th>{}</th><th>{}</th><th></th></tr>",
        tr(lang, "web.nav.users"),
        tr(lang, "web.users.title"),
        tr(lang, "web.user"),
        tr(lang, "web.users.role"),
        tr(lang, "web.users.groups"),
        tr(lang, "web.password")
    );
    for (i, u) in a.users.iter().enumerate() {
        let Some(u) = u else { continue };
        let _ = write!(o, "<tr><td><b>{}</b></td><td>", u.name.as_str());
        let _ = write!(
            o,
            "<form class=\"inline\" method=\"post\" action=\"/users?op=admin&amp;u={i}\">\
             <input type=\"hidden\" name=\"admin\" value=\"{}\">{} \
             <button class=\"ghost small\"{}>{}</button></form></td><td>",
            if u.admin { "off" } else { "on" },
            tr(lang, if u.admin { "web.users.admin" } else { "web.users.user" }),
            if i == me { " disabled" } else { "" },
            tr(lang, if u.admin { "web.users.make_user" } else { "web.users.make_admin" })
        );
        let _ = write!(
            o,
            "<form class=\"inline\" method=\"post\" action=\"/users?op=groups&amp;u={i}\">"
        );
        let mut any = false;
        for (g, group) in a.groups.iter().enumerate() {
            let Some(group) = group else { continue };
            any = true;
            let checked = if u.groups & 1 << g != 0 { " checked" } else { "" };
            let _ = write!(
                o,
                "<label class=\"check\"><input type=\"checkbox\" name=\"g{g}\"{checked}> {}</label> ",
                group.name.as_str()
            );
        }
        if any {
            let _ = write!(o, "<button class=\"ghost small\">{}</button>", tr(lang, "web.save"));
        } else {
            o.str("<span class=\"muted\">–</span>");
        }
        let _ = write!(
            o,
            "</form></td><td><form class=\"inline\" method=\"post\" action=\"/users?op=password&amp;u={i}\">\
             <input type=\"password\" name=\"password\" placeholder=\"{}\" minlength=\"8\" \
             autocomplete=\"new-password\" required> \
             <input type=\"password\" name=\"password2\" placeholder=\"{}\" minlength=\"8\" \
             autocomplete=\"new-password\" required> \
             <button class=\"ghost small\">{}</button></form></td><td class=\"num\">",
            tr(lang, "web.password.new"),
            tr(lang, "web.password.again"),
            tr(lang, "web.save")
        );
        if i != me {
            let _ = write!(
                o,
                "<form class=\"inline\" method=\"post\" action=\"/users?op=remove&amp;u={i}\" \
                 onsubmit=\"return confirm(this.dataset.q)\" data-q=\"{}\">\
                 <button class=\"ghost small\">{}</button></form>",
                tr(lang, "web.users.remove.confirm"),
                tr(lang, "web.files.delete")
            );
        }
        o.str("</td></tr>");
    }
    let _ = write!(
        o,
        "</table><h2 style=\"margin-top:20px\">{}</h2><form method=\"post\" action=\"/users?op=add\">\
         <div class=\"row\"><input name=\"name\" placeholder=\"{}\" pattern=\"[A-Za-z0-9_\\-][A-Za-z0-9_.\\-]*\" \
         maxlength=\"32\" autocapitalize=\"none\" required>\
         <input type=\"password\" name=\"password\" placeholder=\"{}\" minlength=\"8\" \
         autocomplete=\"new-password\" required>\
         <input type=\"password\" name=\"password2\" placeholder=\"{}\" minlength=\"8\" \
         autocomplete=\"new-password\" required>\
         <label class=\"check\"><input type=\"checkbox\" name=\"admin\"> {}</label>\
         <button>{}</button></div><p class=\"muted\">{}</p></form></div>",
        tr(lang, "web.users.add"),
        tr(lang, "web.user"),
        tr(lang, "web.password"),
        tr(lang, "web.password.again"),
        tr(lang, "web.users.admin"),
        tr(lang, "web.users.add_button"),
        tr(lang, "web.users.name_rule")
    );
    let _ = write!(o, "<div class=\"card\"><h2>{}</h2><table>", tr(lang, "web.groups.title"));
    let mut any = false;
    for (g, group) in a.groups.iter().enumerate() {
        let Some(group) = group else { continue };
        any = true;
        let _ = write!(o, "<tr><td><b>{}</b></td><td class=\"muted\">", group.name.as_str());
        let mut first = true;
        for u in a.users.iter().flatten().filter(|u| u.groups & 1 << g != 0) {
            if !first {
                o.str(", ");
            }
            first = false;
            o.str(u.name.as_str());
        }
        let _ = write!(
            o,
            "</td><td class=\"num\"><form class=\"inline\" method=\"post\" \
             action=\"/users?op=group-remove&amp;g={g}\"><button class=\"ghost small\">{}</button>\
             </form></td></tr>",
            tr(lang, "web.files.delete")
        );
    }
    o.str("</table>");
    if !any {
        let _ = write!(o, "<p class=\"muted\">{}</p>", tr(lang, "web.groups.none"));
    }
    let _ = write!(
        o,
        "<form method=\"post\" action=\"/users?op=group-add\"><div class=\"row\">\
         <input name=\"name\" placeholder=\"{}\" maxlength=\"32\" required>\
         <button class=\"ghost\">{}</button></div></form></div></main>",
        tr(lang, "web.groups.name"),
        tr(lang, "web.groups.add")
    );
    crate::pages::end(o);
}

/// `/password`: a signed-in user changes their own password.
pub fn own_password(server: &mut Server, c: &mut Conn, body: &str) {
    let Some(me) = c.user else { return redirect(c, "/", "") };
    let (mut cur, mut p1, mut p2) = ([0u8; 256], [0u8; 256], [0u8; 256]);
    let current = web::field(body, "current", &mut cur).unwrap_or("");
    let pw = web::field(body, "password", &mut p1).unwrap_or("");
    let pw2 = web::field(body, "password2", &mut p2).unwrap_or("");
    let name = server.auth.accounts.user(me).map(|u| u.name).unwrap_or(Name::EMPTY);
    let error = match server.auth.login(name.as_str(), current) {
        crate::auth::Login::Ok(i) if i == me => password_error(pw, pw2),
        crate::auth::Login::Locked => Some("web.login.locked"),
        _ => Some("web.password.wrong_current"),
    };
    if let Some(key) = error {
        return page(c, 400, "", false, |o, l, s| crate::pages::message(o, l, key, "/shares/", s));
    }
    server.auth.set_password(me, pw);
    println!("webadmin: '{}' changed their password", name.as_str());
    if !server.auth.save(server.disk.as_mut()) {
        return page(c, 500, "", false, |o, l, s| {
            crate::pages::message(o, l, "web.error.disk", "/shares/", s)
        });
    }
    // The change ended the session: start a new one.
    server.sign_in(c, me);
}

/// The Shares page's rows for `user`.
pub fn share_list(server: &mut Server, user: usize) -> crate::pages::ShareList {
    let mut list = crate::pages::ShareList {
        rows: [None; MAX_SHARES],
        address: server.net.config().ok().flatten().map(|c| c.address),
        user: server.auth.accounts.user(user).map(|u| u.name).unwrap_or(Name::EMPTY),
    };
    for i in 0..MAX_SHARES {
        let Some(s) = server.auth.accounts.share(i).copied() else { continue };
        let access = server.auth.accounts.access(user, i);
        if access == Access::None {
            continue;
        }
        let available = server.place_of(s.on.as_str()).is_some();
        list.rows[i] = Some(crate::pages::ShareRow {
            name: s.name,
            write: access == Access::Write,
            available,
        });
    }
    list
}

/// Creates folder `path` and the folders above it that are missing.
fn make_folders(m: &mut libfoddi::fs::Mount, path: &str) -> Result<(), i64> {
    // One that is there needs nothing made (a Windows disk is read-only).
    if let Ok(f) = m.open(path) {
        m.close(f);
        return if f.is_dir { Ok(()) } else { Err(EEXIST) };
    }
    let mut end = 0;
    for part in path.split('/') {
        end += part.len();
        match m.create(&path[..end], true) {
            Ok(f) => m.close(f),
            Err(EEXIST) => {}
            Err(e) => return Err(e),
        }
        end += 1;
    }
    match m.open(path) {
        Ok(f) if f.is_dir => {
            m.close(f);
            Ok(())
        }
        Ok(f) => {
            m.close(f);
            Err(EEXIST)
        }
        Err(e) => Err(e),
    }
}

/// The volumes a share can be put on: `disk` and each volume's label.
fn locations(server: &mut Server) -> [Option<Name>; 5] {
    let mut out = [None; 5];
    out[0] = server.disk.is_some().then(|| Name::new("disk")).flatten();
    server.vols.refresh(crate::VFS, |_| {});
    for (slot, (_, v)) in out[1..].iter_mut().zip(server.vols.iter()) {
        *slot = Name::new(v.label()).or_else(|| Name::new(v.vol()));
    }
    out
}

/// `/manage/...`: the shared folders. `rest` is `""`, `/` or
/// `/<name>`.
pub fn shares(server: &mut Server, c: &mut Conn, r: &Req, rest: &str, body: &str) {
    let name = rest.trim_matches('/');
    let head_only = r.method == Method::Head;
    if matches!(r.method, Method::Get | Method::Head) {
        if name.is_empty() {
            let places = locations(server);
            let a = &server.auth.accounts;
            return page(c, 200, "", head_only, |o, l, _s| manage_page(o, l, a, &places));
        }
        let Some(i) = server.auth.accounts.find_share(name) else {
            return page(c, 404, "", head_only, |o, l, s| {
                crate::pages::message(o, l, "web.error.not_found", "/manage/", s)
            });
        };
        let a = &server.auth.accounts;
        return page(c, 200, "", head_only, |o, l, _s| share_page(o, l, a, i));
    }
    if r.method != Method::Post {
        return redirect(c, "/manage/", "");
    }
    let mut v = [0u8; 16];
    let op = web::field(r.query(), "op", &mut v).unwrap_or("");
    match op {
        "add" => {
            let (mut nb, mut ob, mut pb) = ([0u8; 64], [0u8; 64], [0u8; 400]);
            let name = web::field(body, "name", &mut nb).unwrap_or("").trim();
            let on = web::field(body, "on", &mut ob).unwrap_or("disk");
            let path = web::field(body, "path", &mut pb).unwrap_or("").trim().trim_matches('/');
            // Check the names before touching the disk.
            let problem = if foddi_accounts::reserved_share(name) || Name::new(name).is_none() {
                Some(Error::BadName)
            } else if !foddi_accounts::valid_path(path) {
                Some(Error::BadPath)
            } else if server.auth.accounts.find_share(name).is_some() {
                Some(Error::Exists)
            } else if server.auth.accounts.shares.iter().all(|s| s.is_some()) {
                Some(Error::Full)
            } else {
                None
            };
            if let Some(e) = problem {
                return done(server, c, Err(e), "/manage/");
            }
            let Some(place) = server.place_of(on) else {
                return done(server, c, Err(Error::NotFound), "/manage/");
            };
            let made = server.mount(place).map(|m| make_folders(m, path));
            if !matches!(made, Some(Ok(()))) {
                println!("webadmin: cannot make folder '{path}' for share '{name}'");
                return page(c, 500, "", false, |o, l, s| {
                    crate::pages::message(o, l, "web.accounts.no_folder", "/manage/", s)
                });
            }
            let result = server.auth.accounts.add_share(name, on, path).map(|_| ());
            if result.is_ok() {
                println!("webadmin: sharing '{path}' on {on} as '{name}'");
            }
            let mut to = [0u8; 64];
            let mut t = Out::new(&mut to);
            t.str("/manage/");
            t.str(name);
            let n = t.len;
            let to = core::str::from_utf8(&to[..n]).unwrap_or("/manage/");
            done(server, c, result, if result.is_ok() { to } else { "/manage/" })
        }
        "remove" => {
            let result = match server.auth.accounts.find_share(name) {
                Some(i) => server.auth.accounts.remove_share(i),
                None => Err(Error::NotFound),
            };
            if result.is_ok() {
                println!("webadmin: share '{name}' removed (its folder is kept)");
            }
            done(server, c, result, "/manage/")
        }
        "save" => {
            let Some(i) = server.auth.accounts.find_share(name) else {
                return done(server, c, Err(Error::NotFound), "/manage/");
            };
            let a = &mut server.auth.accounts;
            let level = |body: &str, key: &str| {
                let mut v = [0u8; 8];
                match web::field(body, key, &mut v) {
                    Some("write") => Access::Write,
                    Some("read") => Access::Read,
                    _ => Access::None,
                }
            };
            let mut result = Ok(());
            for u in 0..MAX_USERS {
                if a.user(u).is_some_and(|u| !u.admin) {
                    let key = slot_key('u', u);
                    let key = core::str::from_utf8(&key.0[..key.1]).unwrap_or("");
                    result = result.and(a.set_user_access(i, u, level(body, key)));
                }
            }
            for g in 0..MAX_GROUPS {
                if a.groups[g].is_some() {
                    let key = slot_key('g', g);
                    let key = core::str::from_utf8(&key.0[..key.1]).unwrap_or("");
                    result = result.and(a.set_group_access(i, g, level(body, key)));
                }
            }
            let mut flag = [0u8; 8];
            let nfs = web::field(body, "nfs", &mut flag) == Some("on");
            result = result.and(a.set_nfs(i, nfs));
            println!("webadmin: access to share '{name}' changed");
            done(server, c, result, "/manage/")
        }
        _ => done(server, c, Err(Error::NotFound), "/manage/"),
    }
}

/// `u3`, `g12`... as bytes and length.
fn slot_key(kind: char, i: usize) -> ([u8; 4], usize) {
    let mut k = [0u8; 4];
    k[0] = kind as u8;
    let mut n = 1;
    if i >= 10 {
        k[n] = b'0' + (i / 10) as u8;
        n += 1;
    }
    k[n] = b'0' + (i % 10) as u8;
    (k, n + 1)
}

fn manage_page(o: &mut Out, lang: Lang, a: &Accounts, places: &[Option<Name>; 5]) {
    crate::pages::start(o, lang, Some(crate::pages::Tab::Manage));
    let _ = write!(
        o,
        "<main><h1>{}</h1><div class=\"card\"><p class=\"muted\">{}</p><table><tr><th>{}</th>\
         <th>{}</th><th>{}</th><th>NFS</th><th></th></tr>",
        tr(lang, "web.nav.manage"),
        tr(lang, "web.manage.text"),
        tr(lang, "web.manage.share"),
        tr(lang, "web.manage.folder"),
        tr(lang, "web.manage.who")
    );
    let mut any = false;
    for (i, s) in a.shares.iter().enumerate() {
        let Some(s) = s else { continue };
        any = true;
        let name = s.name.as_str();
        let _ = write!(o, "<tr><td><a href=\"/manage/{name}\"><b>{name}</b></a></td><td>");
        o.str(if s.on_disk() { tr(lang, "web.manage.on_disk") } else { s.on.as_str() });
        o.str(" / ");
        o.html(s.path());
        o.str("</td><td>");
        if a.admins_only(i) {
            o.str(tr(lang, "web.manage.admins_only"));
        } else {
            let mut first = true;
            let mut item = |o: &mut Out, who: &str, write: bool| {
                if !first {
                    o.str(", ");
                }
                first = false;
                o.str(who);
                if !write {
                    let _ = write!(o, " ({})", tr(lang, "web.shares.read"));
                }
            };
            for (u, user) in a.users.iter().enumerate() {
                if let Some(user) = user {
                    match a.direct_user_access(i, u) {
                        Access::None => {}
                        x => item(o, user.name.as_str(), x == Access::Write),
                    }
                }
            }
            for (g, group) in a.groups.iter().enumerate() {
                if let Some(group) = group {
                    match a.direct_group_access(i, g) {
                        Access::None => {}
                        x => {
                            o.str(if first { "" } else { ", " });
                            first = false;
                            o.str("@");
                            o.str(group.name.as_str());
                            if x == Access::Read {
                                let _ = write!(o, " ({})", tr(lang, "web.shares.read"));
                            }
                        }
                    }
                }
            }
        }
        let _ = write!(
            o,
            "</td><td>{}</td><td class=\"num\"><a href=\"/manage/{name}\">{}</a></td></tr>",
            if s.nfs { "✓" } else { "–" },
            tr(lang, "web.manage.edit")
        );
    }
    o.str("</table>");
    if !any {
        let _ = write!(o, "<p class=\"muted\">{}</p>", tr(lang, "web.manage.none"));
    }
    let _ = write!(
        o,
        "<h2 style=\"margin-top:20px\">{}</h2><form method=\"post\" action=\"/manage/?op=add\">\
         <div class=\"row\"><input name=\"name\" placeholder=\"{}\" maxlength=\"32\" required>\
         <select name=\"on\">",
        tr(lang, "web.manage.add"),
        tr(lang, "web.manage.share")
    );
    for p in places.iter().flatten() {
        let label = if p.is("disk") { tr(lang, "web.manage.on_disk") } else { p.as_str() };
        let _ = write!(o, "<option value=\"{}\">{label}</option>", p.as_str());
    }
    let _ = write!(
        o,
        "</select><input name=\"path\" placeholder=\"{}\" maxlength=\"160\" required>\
         <button>{}</button></div><p class=\"muted\">{}</p></form></div></main>",
        tr(lang, "web.manage.folder"),
        tr(lang, "web.manage.add_button"),
        tr(lang, "web.manage.add_text")
    );
    crate::pages::end(o);
}

fn access_select(o: &mut Out, lang: Lang, key: &str, now: Access) {
    let _ = write!(o, "<select name=\"{key}\">");
    for (value, a, label) in [
        ("none", Access::None, "web.manage.none_access"),
        ("read", Access::Read, "web.shares.read"),
        ("write", Access::Write, "web.shares.read_write"),
    ] {
        let sel = if a == now { " selected" } else { "" };
        let _ = write!(o, "<option value=\"{value}\"{sel}>{}</option>", tr(lang, label));
    }
    o.str("</select>");
}

fn share_page(o: &mut Out, lang: Lang, a: &Accounts, i: usize) {
    let Some(s) = a.share(i) else { return };
    let name = s.name.as_str();
    crate::pages::start(o, lang, Some(crate::pages::Tab::Manage));
    let _ = write!(
        o,
        "<main><h1><a href=\"/manage/\">{}</a> / {name}</h1><div class=\"card\"><dl><dt>{}</dt><dd>",
        tr(lang, "web.nav.manage"),
        tr(lang, "web.manage.folder")
    );
    o.str(if s.on_disk() { tr(lang, "web.manage.on_disk") } else { s.on.as_str() });
    o.str(" / ");
    o.html(s.path());
    let _ = write!(
        o,
        "</dd></dl><form method=\"post\" action=\"/manage/{name}?op=save\"><table><tr><th>{}</th>\
         <th>{}</th></tr>",
        tr(lang, "web.manage.who"),
        tr(lang, "web.manage.access")
    );
    for (u, user) in a.users.iter().enumerate() {
        let Some(user) = user else { continue };
        let _ = write!(o, "<tr><td>{}</td><td>", user.name.as_str());
        if user.admin {
            o.str(tr(lang, "web.manage.admin_always"));
        } else {
            let key = slot_key('u', u);
            let key = core::str::from_utf8(&key.0[..key.1]).unwrap_or("");
            access_select(o, lang, key, a.direct_user_access(i, u));
        }
        o.str("</td></tr>");
    }
    for (g, group) in a.groups.iter().enumerate() {
        let Some(group) = group else { continue };
        let _ = write!(o, "<tr><td>@{}</td><td>", group.name.as_str());
        let key = slot_key('g', g);
        let key = core::str::from_utf8(&key.0[..key.1]).unwrap_or("");
        access_select(o, lang, key, a.direct_group_access(i, g));
        o.str("</td></tr>");
    }
    let _ = write!(
        o,
        "</table><label class=\"check\"><input type=\"checkbox\" name=\"nfs\"{}> {}</label>\
         <div class=\"row\"><button>{}</button></div></form></div>",
        if s.nfs { " checked" } else { "" },
        tr(lang, "web.manage.nfs"),
        tr(lang, "web.save")
    );
    let _ = write!(
        o,
        "<div class=\"card\"><form method=\"post\" action=\"/manage/{name}?op=remove\" \
         onsubmit=\"return confirm(this.dataset.q)\" data-q=\"{}\">\
         <button class=\"ghost\">{}</button> <span class=\"muted\">{}</span></form></div></main>",
        tr(lang, "web.manage.remove.confirm"),
        tr(lang, "web.manage.remove"),
        tr(lang, "web.manage.remove.text")
    );
    crate::pages::end(o);
}
