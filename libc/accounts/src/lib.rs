//! Accounts of a FoddiOS server: users, groups and shared folders, and who
//! may read or change each shared folder. See
//! `docs/decisions/ADR-0067-users-groups-and-shares.md`.
//!
//! Everything lives in one text file, `FoddiOS/accounts`, which the web
//! panel writes and the file servers (SMB, NFS) read:
//!
//! ```text
//! foddios-accounts 1
//! user admin admin pbkdf2=pbkdf2-sha256$50000$<salt>$<key> nt=<hex> groups=
//! user anna pbkdf2=... nt=... groups=family
//! group family
//! share Photos on=disk nfs=0 read=g:family write=u:anna path=Photos
//! ids 1003 u:admin=1000 u:anna=1001 g:family=1002
//! end
//! ```
//!
//! The last line, `end`, tells a reader that the file is whole: the
//! servers may read it while the panel is writing it.
//!
//! - A **user** has a name, an administrator flag, a PBKDF2-SHA256 hash
//!   of their password for the panel and the NT hash (MD4 of the UTF-16
//!   password) that NTLM sign-in needs. Administrators may do everything.
//! - A **group** is a name; users list the groups they are in.
//! - A **share** is a folder (`path`, relative) on the system disk
//!   (`on=disk`) or on a volume (`on=<label>`), offered under its name.
//!   `read` and `write` list the users (`u:`) and groups (`g:`) that may
//!   read it or also change it. `nfs=1` also exports it over NFS to the
//!   local network.
//!
//! - Every user and group has a **number** (`ids`: the next free one, then
//!   who has which), which file permissions on a FoddiFS volume refer to
//!   (ADR-0091). A file never gives a number to somebody else, so permissions
//!   left behind by a removed user cannot fall to a new one of that name.
//!   A file without them (from before) gets them in the order of its lines,
//!   the same ones each time it is read.
//!
//! The crate does no I/O and no hashing (the caller hashes), so it is
//! tested on the host with `cargo test`. Sizes are fixed: no heap.

#![cfg_attr(not(test), no_std)]

pub const MAX_USERS: usize = 16;
pub const MAX_GROUPS: usize = 16;
pub const MAX_SHARES: usize = 16;
pub const NAME_MAX: usize = 32;
pub const PATH_MAX: usize = 160;
/// Room that always holds a whole accounts file.
pub const FILE_MAX: usize = 32 * 1024;
const HEADER: &str = "foddios-accounts 1";
/// The first number given to a user or group; those below are the system's.
const FIRST_ID: u32 = 1000;
/// The number of somebody who is not known (an NFS client): never given.
pub const NOBODY: u32 = u32::MAX;

/// A short name: user, group, share or volume label.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Name {
    len: u8,
    bytes: [u8; NAME_MAX],
}

impl Name {
    pub const EMPTY: Name = Name { len: 0, bytes: [0; NAME_MAX] };

    /// A name made of letters, digits, `-`, `_` and `.` (not first),
    /// 1 to `NAME_MAX` bytes.
    pub fn new(s: &str) -> Option<Name> {
        if !valid_name(s) {
            return None;
        }
        let mut n = Name::EMPTY;
        n.bytes[..s.len()].copy_from_slice(s.as_bytes());
        n.len = s.len() as u8;
        Some(n)
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len as usize]).unwrap_or("")
    }

    /// Names compare without regard to case, as Windows does.
    pub fn is(&self, s: &str) -> bool {
        self.as_str().eq_ignore_ascii_case(s)
    }
}

pub fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= NAME_MAX
        && !s.starts_with('.')
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// Share names the servers already use.
pub fn reserved_share(s: &str) -> bool {
    s.eq_ignore_ascii_case("Disk")
        || s.eq_ignore_ascii_case("IPC$")
        || s.eq_ignore_ascii_case("FoddiOS")
        || (s.len() > 3
            && s[..3].eq_ignore_ascii_case("vol")
            && s[3..].bytes().all(|b| b.is_ascii_digit()))
}

/// A folder below a volume's root: parts separated by `/`, no empty,
/// `.` or `..` part, no `\` or control characters, never the system
/// folder `FoddiOS`, at most `PATH_MAX` bytes. Spaces are fine.
pub fn valid_path(p: &str) -> bool {
    let p = p.trim_matches('/');
    !p.is_empty()
        && p.len() <= PATH_MAX
        && !p.split('/').next().unwrap_or("").eq_ignore_ascii_case("FoddiOS")
        && p.split('/').all(|part| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && part.trim() == part
                && !part.chars().any(|c| c == '\\' || c.is_control())
        })
}

/// A PBKDF2-HMAC-SHA256 password hash.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Hash {
    pub iterations: u32,
    pub salt: [u8; 16],
    pub key: [u8; 32],
}

impl Hash {
    /// Parses `pbkdf2-sha256$<iterations>$<salt hex>$<key hex>`.
    pub fn parse(text: &str) -> Option<Hash> {
        let mut parts = text.trim().split('$');
        if parts.next()? != "pbkdf2-sha256" {
            return None;
        }
        let iterations = parts.next()?.parse().ok().filter(|&i| i > 0)?;
        let mut h = Hash { iterations, salt: [0; 16], key: [0; 32] };
        unhex(parts.next()?, &mut h.salt)?;
        unhex(parts.next()?, &mut h.key)?;
        parts.next().is_none().then_some(h)
    }

    fn write(&self, o: &mut Writer) {
        o.str("pbkdf2-sha256$");
        o.num(self.iterations);
        o.str("$");
        o.hex(&self.salt);
        o.str("$");
        o.hex(&self.key);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct User {
    pub name: Name,
    /// The user's number in file permissions.
    pub id: u32,
    pub admin: bool,
    pub password: Option<Hash>,
    pub nt: Option<[u8; 16]>,
    /// A bit per group slot.
    pub groups: u16,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Group {
    pub name: Name,
    /// The group's number in file permissions.
    pub id: u32,
}

/// Users and groups, a bit per slot.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Who {
    pub users: u16,
    pub groups: u16,
}

impl Who {
    fn has(&self, user: usize, groups: u16) -> bool {
        self.users & 1 << user != 0 || self.groups & groups != 0
    }

    fn is_empty(&self) -> bool {
        self.users == 0 && self.groups == 0
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Share {
    pub name: Name,
    /// `disk` for the system disk, otherwise a volume's label.
    pub on: Name,
    path: [u8; PATH_MAX],
    path_len: u8,
    pub nfs: bool,
    pub read: Who,
    pub write: Who,
}

impl Share {
    /// The folder, relative to the root of `on`, without slashes at
    /// either end.
    pub fn path(&self) -> &str {
        core::str::from_utf8(&self.path[..self.path_len as usize]).unwrap_or("")
    }

    pub fn on_disk(&self) -> bool {
        self.on.is("disk")
    }
}

/// What a user may do with a share.
#[derive(Clone, Copy, PartialEq, Eq, Debug, PartialOrd, Ord)]
pub enum Access {
    None,
    Read,
    Write,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    BadName,
    BadPath,
    Exists,
    Full,
    NotFound,
    /// The last administrator cannot be removed or lose the flag.
    LastAdmin,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Accounts {
    pub users: [Option<User>; MAX_USERS],
    pub groups: [Option<Group>; MAX_GROUPS],
    pub shares: [Option<Share>; MAX_SHARES],
    /// The next number for a user or group.
    next_id: u32,
}

impl Default for Accounts {
    fn default() -> Self {
        Accounts::new()
    }
}

impl Accounts {
    pub const fn new() -> Accounts {
        Accounts {
            users: [None; MAX_USERS],
            groups: [None; MAX_GROUPS],
            shares: [None; MAX_SHARES],
            next_id: FIRST_ID,
        }
    }

    fn new_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id = id.saturating_add(1).min(NOBODY - 1);
        id
    }

    fn id_taken(&self, id: u32) -> bool {
        self.users.iter().flatten().any(|u| u.id == id)
            || self.groups.iter().flatten().any(|g| g.id == id)
    }

    /// Takes the numbers of the `ids` line; whoever is not in it, or has a
    /// number that is not valid, gets a new one.
    fn parse_ids(&mut self, line: &str) {
        for u in self.users.iter_mut().flatten() {
            u.id = 0;
        }
        for g in self.groups.iter_mut().flatten() {
            g.id = 0;
        }
        let mut words = line.split(' ').filter(|w| !w.is_empty());
        let next = words.next().and_then(|n| n.parse().ok()).unwrap_or(FIRST_ID);
        self.next_id = next.clamp(FIRST_ID, NOBODY - 1);
        for w in words {
            let Some((who, id)) = w.split_once('=') else { continue };
            let Some(id) = id.parse().ok().filter(|id| (FIRST_ID..NOBODY - 1).contains(id)) else {
                continue;
            };
            self.next_id = self.next_id.max(id + 1);
            if self.id_taken(id) {
                continue;
            }
            if let Some(u) = who.strip_prefix("u:").and_then(|u| self.find_user(u)) {
                self.users[u].as_mut().unwrap().id = id;
            } else if let Some(g) = who.strip_prefix("g:").and_then(|g| self.find_group(g)) {
                self.groups[g].as_mut().unwrap().id = id;
            }
        }
        for i in 0..MAX_USERS {
            if self.users[i].is_some_and(|u| u.id == 0) {
                self.users[i].as_mut().unwrap().id = self.new_id();
            }
        }
        for i in 0..MAX_GROUPS {
            if self.groups[i].is_some_and(|g| g.id == 0) {
                self.groups[i].as_mut().unwrap().id = self.new_id();
            }
        }
    }

    /// The numbers of the groups `user` is in, into `out`.
    pub fn group_ids<'o>(&self, user: &User, out: &'o mut [u32; MAX_GROUPS]) -> &'o [u32] {
        let mut n = 0;
        for (i, g) in self.groups.iter().enumerate() {
            if let Some(g) = g
                && user.groups & 1 << i != 0
            {
                out[n] = g.id;
                n += 1;
            }
        }
        &out[..n]
    }

    /// Reads an accounts file. Lines it does not understand are skipped,
    /// so a damaged line loses one entry, not the file. `None` when the
    /// text is not an accounts file at all, or not a whole one (no `end`
    /// line: it is being written).
    pub fn parse(text: &str) -> Option<Accounts> {
        let mut lines = text.lines();
        if lines.next()?.trim() != HEADER {
            return None;
        }
        if text.lines().rev().find(|l| !l.trim().is_empty())?.trim() != "end" {
            return None;
        }
        let mut a = Accounts::new();
        // Groups first: users and shares refer to them by name.
        for line in text.lines() {
            if let Some(name) = line.strip_prefix("group ") {
                let _ = a.add_group(name.trim());
            }
        }
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("user ") {
                a.parse_user(rest);
            }
        }
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("share ") {
                a.parse_share(rest);
            }
        }
        a.parse_ids(text.lines().find_map(|l| l.strip_prefix("ids ")).unwrap_or(""));
        Some(a)
    }

    fn parse_user(&mut self, rest: &str) {
        let mut words = rest.split(' ').filter(|w| !w.is_empty());
        let Some(name) = words.next().and_then(Name::new) else { return };
        if self.find_user(name.as_str()).is_some() {
            return;
        }
        let mut user = User { name, id: 0, admin: false, password: None, nt: None, groups: 0 };
        for w in words {
            if w == "admin" {
                user.admin = true;
            } else if let Some(h) = w.strip_prefix("pbkdf2=") {
                user.password = Hash::parse(h);
            } else if let Some(h) = w.strip_prefix("nt=") {
                let mut nt = [0u8; 16];
                user.nt = unhex(h, &mut nt).map(|_| nt);
            } else if let Some(g) = w.strip_prefix("groups=") {
                for g in g.split(',') {
                    if let Some(i) = self.find_group(g) {
                        user.groups |= 1 << i;
                    }
                }
            }
        }
        if let Some(slot) = self.users.iter_mut().find(|u| u.is_none()) {
            *slot = Some(user);
        }
    }

    fn parse_who(&self, list: &str) -> Who {
        let mut who = Who::default();
        for item in list.split(',') {
            if let Some(u) = item.strip_prefix("u:").and_then(|u| self.find_user(u)) {
                who.users |= 1 << u;
            } else if let Some(g) = item.strip_prefix("g:").and_then(|g| self.find_group(g)) {
                who.groups |= 1 << g;
            }
        }
        who
    }

    fn parse_share(&mut self, rest: &str) {
        // `path=` comes last and takes the rest of the line (spaces too).
        let (head, path) = match rest.split_once(" path=") {
            Some((h, p)) => (h, p),
            None => return,
        };
        let mut words = head.split(' ').filter(|w| !w.is_empty());
        let Some(name) = words.next() else { return };
        let (mut on, mut nfs, mut read, mut write) =
            ("disk", false, Who::default(), Who::default());
        for w in words {
            if let Some(v) = w.strip_prefix("on=") {
                on = v;
            } else if let Some(v) = w.strip_prefix("nfs=") {
                nfs = v == "1";
            } else if let Some(v) = w.strip_prefix("read=") {
                read = self.parse_who(v);
            } else if let Some(v) = w.strip_prefix("write=") {
                write = self.parse_who(v);
            }
        }
        if let Ok(i) = self.add_share(name, on, path.trim_end_matches(['\r', '\n'])) {
            let s = self.shares[i].as_mut().unwrap();
            s.nfs = nfs;
            s.read = read;
            s.write = write;
        }
    }

    /// Writes the file into `out`; returns its length, or `None` if
    /// `out` is too small (`FILE_MAX` is always enough).
    pub fn write(&self, out: &mut [u8]) -> Option<usize> {
        let mut o = Writer { buf: out, len: 0, overflow: false };
        o.str(HEADER);
        o.str("\n");
        for g in self.groups.iter().flatten() {
            o.str("group ");
            o.str(g.name.as_str());
            o.str("\n");
        }
        for u in self.users.iter().flatten() {
            o.str("user ");
            o.str(u.name.as_str());
            if u.admin {
                o.str(" admin");
            }
            if let Some(h) = &u.password {
                o.str(" pbkdf2=");
                h.write(&mut o);
            }
            if let Some(nt) = &u.nt {
                o.str(" nt=");
                o.hex(nt);
            }
            o.str(" groups=");
            self.write_groups(&mut o, u.groups);
            o.str("\n");
        }
        for s in self.shares.iter().flatten() {
            o.str("share ");
            o.str(s.name.as_str());
            o.str(" on=");
            o.str(s.on.as_str());
            o.str(if s.nfs { " nfs=1" } else { " nfs=0" });
            o.str(" read=");
            self.write_who(&mut o, s.read);
            o.str(" write=");
            self.write_who(&mut o, s.write);
            o.str(" path=");
            o.str(s.path());
            o.str("\n");
        }
        o.str("ids ");
        o.num(self.next_id);
        for u in self.users.iter().flatten() {
            o.str(" u:");
            o.str(u.name.as_str());
            o.str("=");
            o.num(u.id);
        }
        for g in self.groups.iter().flatten() {
            o.str(" g:");
            o.str(g.name.as_str());
            o.str("=");
            o.num(g.id);
        }
        o.str("\n");
        o.str("end\n");
        (!o.overflow).then_some(o.len)
    }

    fn write_groups(&self, o: &mut Writer, bits: u16) {
        let mut first = true;
        for (i, g) in self.groups.iter().enumerate() {
            if let Some(g) = g
                && bits & 1 << i != 0
            {
                if !first {
                    o.str(",");
                }
                first = false;
                o.str(g.name.as_str());
            }
        }
    }

    fn write_who(&self, o: &mut Writer, who: Who) {
        let mut first = true;
        let mut item = |o: &mut Writer, kind: &str, name: &str| {
            if !first {
                o.str(",");
            }
            first = false;
            o.str(kind);
            o.str(name);
        };
        for (i, u) in self.users.iter().enumerate() {
            if let Some(u) = u
                && who.users & 1 << i != 0
            {
                item(o, "u:", u.name.as_str());
            }
        }
        for (i, g) in self.groups.iter().enumerate() {
            if let Some(g) = g
                && who.groups & 1 << i != 0
            {
                item(o, "g:", g.name.as_str());
            }
        }
    }

    pub fn find_user(&self, name: &str) -> Option<usize> {
        self.users.iter().position(|u| u.is_some_and(|u| u.name.is(name)))
    }

    pub fn find_group(&self, name: &str) -> Option<usize> {
        self.groups.iter().position(|g| g.is_some_and(|g| g.name.is(name)))
    }

    pub fn find_share(&self, name: &str) -> Option<usize> {
        self.shares.iter().position(|s| s.is_some_and(|s| s.name.is(name)))
    }

    pub fn user(&self, i: usize) -> Option<&User> {
        self.users.get(i)?.as_ref()
    }

    pub fn share(&self, i: usize) -> Option<&Share> {
        self.shares.get(i)?.as_ref()
    }

    pub fn has_admin(&self) -> bool {
        self.users.iter().flatten().any(|u| u.admin && u.password.is_some())
    }

    /// Adds a user without a password.
    pub fn add_user(&mut self, name: &str, admin: bool) -> Result<usize, Error> {
        let name = Name::new(name).ok_or(Error::BadName)?;
        if self.find_user(name.as_str()).is_some() {
            return Err(Error::Exists);
        }
        let slot = self.users.iter().position(|u| u.is_none()).ok_or(Error::Full)?;
        let id = self.new_id();
        self.users[slot] = Some(User { name, id, admin, password: None, nt: None, groups: 0 });
        Ok(slot)
    }

    fn admins(&self) -> usize {
        self.users.iter().flatten().filter(|u| u.admin).count()
    }

    /// Removes a user and their place in every share's lists.
    pub fn remove_user(&mut self, i: usize) -> Result<(), Error> {
        let u = self.user(i).ok_or(Error::NotFound)?;
        if u.admin && self.admins() == 1 {
            return Err(Error::LastAdmin);
        }
        self.users[i] = None;
        for s in self.shares.iter_mut().flatten() {
            s.read.users &= !(1 << i);
            s.write.users &= !(1 << i);
        }
        Ok(())
    }

    pub fn set_admin(&mut self, i: usize, admin: bool) -> Result<(), Error> {
        let u = self.user(i).ok_or(Error::NotFound)?;
        if u.admin && !admin && self.admins() == 1 {
            return Err(Error::LastAdmin);
        }
        self.users[i].as_mut().unwrap().admin = admin;
        Ok(())
    }

    /// Stores a password, already hashed both ways by the caller.
    pub fn set_password(&mut self, i: usize, hash: Hash, nt: [u8; 16]) -> Result<(), Error> {
        let u = self.users.get_mut(i).and_then(|u| u.as_mut()).ok_or(Error::NotFound)?;
        u.password = Some(hash);
        u.nt = Some(nt);
        Ok(())
    }

    pub fn add_group(&mut self, name: &str) -> Result<usize, Error> {
        let name = Name::new(name).ok_or(Error::BadName)?;
        if self.find_group(name.as_str()).is_some() {
            return Err(Error::Exists);
        }
        let slot = self.groups.iter().position(|g| g.is_none()).ok_or(Error::Full)?;
        let id = self.new_id();
        self.groups[slot] = Some(Group { name, id });
        Ok(slot)
    }

    pub fn remove_group(&mut self, i: usize) -> Result<(), Error> {
        if self.groups.get(i).is_none_or(|g| g.is_none()) {
            return Err(Error::NotFound);
        }
        self.groups[i] = None;
        for u in self.users.iter_mut().flatten() {
            u.groups &= !(1 << i);
        }
        for s in self.shares.iter_mut().flatten() {
            s.read.groups &= !(1 << i);
            s.write.groups &= !(1 << i);
        }
        Ok(())
    }

    pub fn set_member(&mut self, user: usize, group: usize, member: bool) -> Result<(), Error> {
        if self.groups.get(group).is_none_or(|g| g.is_none()) {
            return Err(Error::NotFound);
        }
        let u = self.users.get_mut(user).and_then(|u| u.as_mut()).ok_or(Error::NotFound)?;
        if member {
            u.groups |= 1 << group;
        } else {
            u.groups &= !(1 << group);
        }
        Ok(())
    }

    /// Adds a share of folder `path` on `on` (`disk` or a volume label),
    /// with nobody but the administrators allowed in yet.
    pub fn add_share(&mut self, name: &str, on: &str, path: &str) -> Result<usize, Error> {
        if reserved_share(name) {
            return Err(Error::BadName);
        }
        let name = Name::new(name).ok_or(Error::BadName)?;
        let on = Name::new(on).ok_or(Error::BadName)?;
        let path = path.trim_matches('/');
        if !valid_path(path) {
            return Err(Error::BadPath);
        }
        if self.find_share(name.as_str()).is_some() {
            return Err(Error::Exists);
        }
        let slot = self.shares.iter().position(|s| s.is_none()).ok_or(Error::Full)?;
        let mut share = Share {
            name,
            on,
            path: [0; PATH_MAX],
            path_len: path.len() as u8,
            nfs: false,
            read: Who::default(),
            write: Who::default(),
        };
        share.path[..path.len()].copy_from_slice(path.as_bytes());
        self.shares[slot] = Some(share);
        Ok(slot)
    }

    pub fn remove_share(&mut self, i: usize) -> Result<(), Error> {
        let s = self.shares.get_mut(i).ok_or(Error::NotFound)?;
        s.take().map(|_| ()).ok_or(Error::NotFound)
    }

    /// Sets what user `user` may do with share `share`.
    pub fn set_user_access(&mut self, share: usize, user: usize, a: Access) -> Result<(), Error> {
        self.user(user).ok_or(Error::NotFound)?;
        let s = self.shares.get_mut(share).and_then(|s| s.as_mut()).ok_or(Error::NotFound)?;
        set_bit(&mut s.read.users, user, a == Access::Read);
        set_bit(&mut s.write.users, user, a == Access::Write);
        Ok(())
    }

    pub fn set_group_access(&mut self, share: usize, group: usize, a: Access) -> Result<(), Error> {
        if self.groups.get(group).is_none_or(|g| g.is_none()) {
            return Err(Error::NotFound);
        }
        let s = self.shares.get_mut(share).and_then(|s| s.as_mut()).ok_or(Error::NotFound)?;
        set_bit(&mut s.read.groups, group, a == Access::Read);
        set_bit(&mut s.write.groups, group, a == Access::Write);
        Ok(())
    }

    pub fn set_nfs(&mut self, share: usize, on: bool) -> Result<(), Error> {
        let s = self.shares.get_mut(share).and_then(|s| s.as_mut()).ok_or(Error::NotFound)?;
        s.nfs = on;
        Ok(())
    }

    /// What `user` may do with `share`: administrators everything; others
    /// what the share's lists give them directly or through a group.
    pub fn access(&self, user: usize, share: usize) -> Access {
        let (Some(u), Some(s)) = (self.user(user), self.share(share)) else {
            return Access::None;
        };
        if u.admin || s.write.has(user, u.groups) {
            Access::Write
        } else if s.read.has(user, u.groups) {
            Access::Read
        } else {
            Access::None
        }
    }

    /// The access set for one user on a share, not counting groups or
    /// the administrator flag (what the panel's share page shows).
    pub fn direct_user_access(&self, share: usize, user: usize) -> Access {
        level(self.share(share), |w| w.users & 1 << user != 0)
    }

    pub fn direct_group_access(&self, share: usize, group: usize) -> Access {
        level(self.share(share), |w| w.groups & 1 << group != 0)
    }

    /// Nobody but administrators may use the share.
    pub fn admins_only(&self, share: usize) -> bool {
        self.share(share).is_none_or(|s| s.read.is_empty() && s.write.is_empty())
    }
}

fn level(s: Option<&Share>, has: impl Fn(&Who) -> bool) -> Access {
    match s {
        Some(s) if has(&s.write) => Access::Write,
        Some(s) if has(&s.read) => Access::Read,
        _ => Access::None,
    }
}

fn set_bit(bits: &mut u16, i: usize, on: bool) {
    if on {
        *bits |= 1 << i;
    } else {
        *bits &= !(1 << i);
    }
}

/// A hash of a file's bytes (FNV-1a), so readers notice any change.
/// Never 0, which readers use for "no file".
pub fn fingerprint(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h = (h ^ b as u64).wrapping_mul(0x0100_0000_01b3);
    }
    h | 1
}

pub fn unhex(text: &str, out: &mut [u8]) -> Option<()> {
    let b = text.as_bytes();
    if b.len() != out.len() * 2 {
        return None;
    }
    for (i, o) in out.iter_mut().enumerate() {
        let d = |c: u8| (c as char).to_digit(16).map(|v| v as u8);
        *o = (d(b[2 * i])? << 4) | d(b[2 * i + 1])?;
    }
    Some(())
}

struct Writer<'a> {
    buf: &'a mut [u8],
    len: usize,
    overflow: bool,
}

impl Writer<'_> {
    fn bytes(&mut self, b: &[u8]) {
        if self.len + b.len() > self.buf.len() {
            self.overflow = true;
            return;
        }
        self.buf[self.len..self.len + b.len()].copy_from_slice(b);
        self.len += b.len();
    }

    fn str(&mut self, s: &str) {
        self.bytes(s.as_bytes());
    }

    fn hex(&mut self, b: &[u8]) {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        for &x in b {
            self.bytes(&[HEX[(x >> 4) as usize], HEX[(x & 15) as usize]]);
        }
    }

    fn num(&mut self, mut v: u32) {
        let mut d = [0u8; 10];
        let mut i = d.len();
        loop {
            i -= 1;
            d[i] = b'0' + (v % 10) as u8;
            v /= 10;
            if v == 0 {
                break;
            }
        }
        self.bytes(&d[i..]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hash(b: u8) -> Hash {
        Hash { iterations: 1000, salt: [b; 16], key: [b ^ 0x55; 32] }
    }

    fn sample() -> Accounts {
        let mut a = Accounts::new();
        let admin = a.add_user("admin", true).unwrap();
        a.set_password(admin, hash(1), [1; 16]).unwrap();
        let anna = a.add_user("anna", false).unwrap();
        a.set_password(anna, hash(2), [2; 16]).unwrap();
        let bob = a.add_user("bob", false).unwrap();
        let family = a.add_group("family").unwrap();
        a.set_member(bob, family, true).unwrap();
        let s = a.add_share("Anna", "disk", "/Homes/anna/").unwrap();
        a.set_user_access(s, anna, Access::Write).unwrap();
        let p = a.add_share("Photos", "ALPHA", "Shared Photos").unwrap();
        a.set_group_access(p, family, Access::Read).unwrap();
        a.set_user_access(p, anna, Access::Write).unwrap();
        a.set_nfs(p, true).unwrap();
        a
    }

    #[test]
    fn round_trip() {
        let a = sample();
        let mut buf = [0u8; FILE_MAX];
        let n = a.write(&mut buf).unwrap();
        let text = core::str::from_utf8(&buf[..n]).unwrap();
        assert!(text.starts_with("foddios-accounts 1\ngroup family\nuser admin admin pbkdf2="));
        assert!(text.contains("share Anna on=disk nfs=0 read= write=u:anna path=Homes/anna\n"));
        assert!(text.contains(
            "share Photos on=ALPHA nfs=1 read=g:family write=u:anna path=Shared Photos\n"
        ));
        let b = Accounts::parse(text).unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn access_rules() {
        let a = sample();
        let (admin, anna, bob) = (0, 1, 2);
        let (home, photos) = (0, 1);
        assert_eq!(a.access(admin, home), Access::Write);
        assert_eq!(a.access(anna, home), Access::Write);
        assert_eq!(a.access(bob, home), Access::None);
        assert_eq!(a.access(bob, photos), Access::Read);
        assert_eq!(a.access(anna, photos), Access::Write);
        assert_eq!(a.access(7, photos), Access::None);
        assert_eq!(a.direct_user_access(photos, anna), Access::Write);
        assert_eq!(a.direct_group_access(photos, 0), Access::Read);
        assert!(!a.admins_only(home));
    }

    #[test]
    fn removing_clears_references() {
        let mut a = sample();
        a.remove_user(1).unwrap();
        assert!(a.share(0).unwrap().write.is_empty());
        assert!(a.admins_only(0));
        a.remove_group(0).unwrap();
        assert_eq!(a.user(2).unwrap().groups, 0);
        assert_eq!(a.access(2, 1), Access::None);
        // A new user in the freed slot does not inherit anything.
        let c = a.add_user("carla", false).unwrap();
        assert_eq!(c, 1);
        assert_eq!(a.access(c, 0), Access::None);
    }

    #[test]
    fn numbers_are_never_reused() {
        let mut a = sample();
        let id = |a: &Accounts, name| a.user(a.find_user(name).unwrap()).unwrap().id;
        assert_eq!((id(&a, "admin"), id(&a, "anna"), id(&a, "bob")), (1000, 1001, 1002));
        assert_eq!(a.groups[0].unwrap().id, 1003);
        let mut groups = [0; MAX_GROUPS];
        assert_eq!(a.group_ids(a.user(2).unwrap(), &mut groups), [1003]);
        a.remove_user(1).unwrap();
        a.add_user("anna", false).unwrap();
        assert_eq!(id(&a, "anna"), 1004);
        // Also when the last one goes and the file is read again.
        a.remove_user(1).unwrap();
        let mut buf = [0u8; FILE_MAX];
        let n = a.write(&mut buf).unwrap();
        let mut a = Accounts::parse(core::str::from_utf8(&buf[..n]).unwrap()).unwrap();
        a.add_user("anna", false).unwrap();
        assert_eq!((id(&a, "anna"), id(&a, "bob")), (1005, 1002));
    }

    #[test]
    fn numbers_of_older_and_damaged_files() {
        let users = "foddios-accounts 1\ngroup fam\nuser a admin\nuser b\nuser c\n";
        let ids = |line: &str| {
            let a = Accounts::parse(&format!("{users}{line}end\n")).unwrap();
            let u = |i: usize| a.user(i).unwrap().id;
            (u(0), u(1), u(2), a.groups[0].unwrap().id, a.next_id)
        };
        assert_eq!(ids(""), (1000, 1001, 1002, 1003, 1004));
        // Two with one number, one that is not valid, a next one too low.
        assert_eq!(ids("ids 7 u:a=1009 u:b=1009 u:c=5 g:x\n"), (1009, 1010, 1011, 1012, 1013));
        assert_eq!(ids("ids 1050 u:c=4294967295\n"), (1050, 1051, 1052, 1053, 1054));
    }

    #[test]
    fn last_admin_stays() {
        let mut a = sample();
        assert_eq!(a.remove_user(0), Err(Error::LastAdmin));
        assert_eq!(a.set_admin(0, false), Err(Error::LastAdmin));
        a.set_admin(1, true).unwrap();
        a.set_admin(0, false).unwrap();
        assert!(a.has_admin());
    }

    #[test]
    fn names_and_paths() {
        let mut a = sample();
        assert_eq!(a.add_user("Anna", false), Err(Error::Exists));
        assert_eq!(a.add_user("bad name", false), Err(Error::BadName));
        assert_eq!(a.add_user(".hidden", false), Err(Error::BadName));
        assert_eq!(a.add_share("Disk", "disk", "x"), Err(Error::BadName));
        assert_eq!(a.add_share("vol2", "disk", "x"), Err(Error::BadName));
        assert_eq!(a.add_share("IPC$", "disk", "x"), Err(Error::BadName));
        assert_eq!(a.add_share("Sys", "disk", "FoddiOS/keys"), Err(Error::BadPath));
        assert_eq!(a.add_share("Up", "disk", "a/../b"), Err(Error::BadPath));
        assert_eq!(a.add_share("Root", "disk", "/"), Err(Error::BadPath));
        assert_eq!(a.add_share("Win", "disk", "a\\b"), Err(Error::BadPath));
        assert!(a.add_share("volume2", "disk", "v2").is_ok());
        assert!(valid_path("Music/Live 2024"));
        assert!(!valid_path("Music/ Live"));
    }

    #[test]
    fn damaged_lines_are_skipped() {
        let text = "foddios-accounts 1\nuser ok admin groups=nope\nuser bad?name\n\
                    share X on=disk read=u:ok,u:ghost write= path=X\nshare NoPath on=disk\n\
                    group fam\nuser ok groups=fam\nend\n";
        let a = Accounts::parse(text).unwrap();
        assert_eq!(a.users.iter().flatten().count(), 1);
        assert_eq!(a.user(0).unwrap().groups, 0);
        assert_eq!(a.access(0, 0), Access::Write);
        assert_eq!(a.direct_user_access(0, 0), Access::Read);
        assert_eq!(a.shares.iter().flatten().count(), 1);
        assert!(Accounts::parse("not accounts\n").is_none());
        assert!(Accounts::parse("foddios-accounts 1\nuser a admin\n").is_none(), "cut short");
        assert!(Hash::parse("pbkdf2-sha256$0$00$00").is_none());
    }

    #[test]
    fn full_file_fits() {
        let mut a = Accounts::new();
        for i in 0..MAX_GROUPS {
            a.add_group(&format!("group-with-a-long-name-{i:02}")).unwrap();
        }
        for i in 0..MAX_USERS {
            let u = a.add_user(&format!("user-with-a-very-long-name-{i:02}"), i == 0).unwrap();
            a.set_password(u, hash(i as u8), [i as u8; 16]).unwrap();
            a.users[u].as_mut().unwrap().groups = 0xffff;
        }
        let long = "p".repeat(PATH_MAX);
        for i in 0..MAX_SHARES {
            let s = a.add_share(&format!("share-with-a-long-name-{i:02}"), "disk", &long).unwrap();
            a.shares[s].as_mut().unwrap().read = Who { users: 0xffff, groups: 0xffff };
        }
        let mut buf = [0u8; FILE_MAX];
        let n = a.write(&mut buf).expect("FILE_MAX holds a full file");
        assert_eq!(Accounts::parse(core::str::from_utf8(&buf[..n]).unwrap()).unwrap(), a);
    }
}
