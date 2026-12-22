//! The cloud drives' accounts: which ones this build can sign in to, the
//! sign-in the user is doing, and the sessions of the plan's destinations.
//! The protocols are in `foddi_backup::cloud`.
//!
//! The apps' registrations come from the build (`BACKUP_OAUTH_*`, see the
//! Makefile); a cloud without one is not offered (ADR-0058).

use crate::net::{AnyHost, test_mode};
use crate::{Backupd, KernelRng, errno, now_s};
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::RefCell;
use foddi_backup::cloud::{Client, Endpoints, PROVIDERS, Poll, Provider, Session, SignIn};
use foddi_backup::plan::{DestKind, Plan};
use libfoddi::backup::{SIGNIN_DONE, SIGNIN_PENDING};
use libfoddi::ipc::Message;
use libfoddi::println;
use libfoddi::syscall::{EACCES, EINVAL, ENODEV, ENOENT, ETIMEDOUT};

/// The stand-in cloud of `tools/nethelper.py`.
const STAND_IN: &str = "https://foddios.test:8455";

pub fn wipe(s: &mut String) {
    // SAFETY: zeros keep the String valid UTF-8.
    unsafe { s.as_bytes_mut() }.fill(0);
    s.clear();
}

/// The app's registration with `p`, if this build has one.
fn client(p: Provider) -> Option<Client> {
    if test_mode() {
        return Some(Client { id: String::from("stand-in"), secret: String::new() });
    }
    let (id, secret) = match p {
        Provider::Dropbox => (option_env!("BACKUP_OAUTH_DROPBOX_ID"), Some("")),
        Provider::Google => {
            (option_env!("BACKUP_OAUTH_GOOGLE_ID"), option_env!("BACKUP_OAUTH_GOOGLE_SECRET"))
        }
        Provider::OneDrive => (option_env!("BACKUP_OAUTH_MICROSOFT_ID"), Some("")),
    };
    let (id, secret) = (id?.trim(), secret?.trim());
    if id.is_empty() || (p == Provider::Google && secret.is_empty()) {
        return None;
    }
    Some(Client { id: id.to_string(), secret: secret.to_string() })
}

fn endpoints(p: Provider) -> Endpoints {
    if test_mode() { Endpoints::stand_in(p, STAND_IN) } else { Endpoints::live(p) }
}

/// A bit for each cloud drive this build can sign in to.
pub fn available() -> u64 {
    PROVIDERS
        .iter()
        .enumerate()
        .filter(|(_, p)| client(**p).is_some())
        .fold(0, |bits, (i, _)| bits | 1 << i)
}

/// The accounts of a plan's cloud destinations, by destination number. The
/// access tokens live here between two requests, never on the disk.
#[derive(Default)]
pub struct Sessions(Vec<(usize, Rc<RefCell<Session>>)>);

impl Sessions {
    pub fn new(plan: &Plan, secrets: &[(usize, String)]) -> Sessions {
        let mut list = Vec::new();
        for (i, d) in plan.destinations.iter().enumerate() {
            let Some(p) = Provider::of(d.kind) else { continue };
            let Some(c) = client(p) else { continue };
            let token = secrets.iter().find(|(n, _)| *n == i + 1).map_or("", |(_, v)| v.as_str());
            let s = Session::new(p, c, endpoints(p), token, now_s);
            list.push((i + 1, Rc::new(RefCell::new(s))));
        }
        Sessions(list)
    }

    pub fn get(&self, number: usize) -> Option<Rc<RefCell<Session>>> {
        self.0.iter().find(|(n, _)| *n == number).map(|(_, s)| s.clone())
    }

    /// A bit for each destination whose account refused us.
    pub fn refused(&self) -> u64 {
        self.0
            .iter()
            .filter(|(n, s)| *n <= 64 && s.borrow().refused())
            .fold(0, |bits, (n, _)| bits | 1 << (n - 1))
    }

    /// Puts the refresh tokens that were replaced into `secrets`; whether
    /// there were any.
    pub fn renewed(&self, secrets: &mut [(usize, String)]) -> bool {
        let mut any = false;
        for (n, s) in &self.0 {
            if let Some(t) = s.borrow_mut().take_renewed()
                && let Some((_, v)) = secrets.iter_mut().find(|(m, _)| m == n)
            {
                wipe(v);
                *v = t;
                any = true;
            }
        }
        any
    }
}

/// Gives back the access to `accounts`; a bit (the cloud's number) for
/// each one that only the user can close now, in the account's settings.
pub fn close(accounts: Vec<(Provider, String)>) -> u64 {
    let mut open = 0;
    for (p, mut token) in accounts {
        let name = p.kind().name();
        let closed = match client(p) {
            Some(c) => Session::new(p, c, endpoints(p), &token, now_s).revoke(&mut AnyHost),
            None => Ok(false),
        };
        wipe(&mut token);
        match &closed {
            Ok(true) => println!("backupd: access to {name} closed"),
            Ok(false) => println!("backupd: the access to {name} is the user's to close"),
            Err(e) => println!("backupd: the access to {name} is still open: {e:?}"),
        }
        if !matches!(closed, Ok(true)) {
            open |= PROVIDERS.iter().position(|q| *q == p).map_or(0, |i| 1 << i);
        }
    }
    open
}

impl Backupd {
    /// The cloud accounts this machine holds a token of: the plan's and
    /// those just signed in to.
    pub fn accounts(&self) -> Vec<(Provider, String)> {
        let dests = self.plan.iter().flat_map(|p| p.destinations.iter().enumerate());
        dests
            .filter_map(|(i, d)| {
                let (_, token) = self.secrets.iter().find(|(n, _)| *n == i + 1)?;
                Some((Provider::of(d.kind)?, token.clone()))
            })
            .chain(self.signed_in.iter().cloned())
            .collect()
    }

    /// Drops the accounts signed in to and not used by a plan. The access
    /// to a cloud that the plan uses is not given back: it may be the same
    /// account, and Google would close it for the plan too. As `close`.
    pub fn cancel_signed_in(&mut self) -> u64 {
        let mut unused = core::mem::take(&mut self.signed_in);
        if let Some(plan) = self.plan.as_ref() {
            unused.retain(|(p, _)| {
                !plan.destinations.iter().any(|d| Provider::of(d.kind) == Some(*p))
            });
        }
        close(unused)
    }

    pub fn drop_signed_in(&mut self) {
        for (_, t) in self.signed_in.iter_mut() {
            wipe(t);
        }
        self.signed_in.clear();
    }

    /// Starts a sign-in to the cloud `name`.
    pub fn sign_in(
        &mut self,
        name: &str,
        out: &mut String,
        reply: &mut Message,
    ) -> Result<(), i64> {
        let p = DestKind::parse(name).and_then(Provider::of).ok_or(EINVAL)?;
        let c = client(p).ok_or(ENODEV)?;
        self.signing_in = None;
        let s = SignIn::start(p, c, endpoints(p), &mut AnyHost, &mut KernelRng, now_s());
        let s = s.map_err(|e| {
            println!("backupd: sign-in to {name}: {e:?}");
            errno(&e)
        })?;
        // The code is the user's to type, not for the log.
        println!("backupd: sign-in to {name} started");
        out.push_str(&s.url);
        out.push('\n');
        out.push_str(&s.user_code);
        reply.data[1] = u64::from(s.interval);
        self.signing_in = Some(s);
        Ok(())
    }

    /// Asks the provider whether the user has finished.
    pub fn sign_in_poll(&mut self, pasted: &str, reply: &mut Message) -> Result<(), i64> {
        let s = self.signing_in.as_mut().ok_or(ENOENT)?;
        let (p, name) = (s.provider, s.provider.kind().name());
        let state = s.poll(&mut AnyHost, pasted, now_s()).map_err(|e| {
            println!("backupd: sign-in to {name}: {e:?}");
            errno(&e)
        })?;
        reply.data[2] = u64::from(s.interval);
        let token = match state {
            Poll::Pending => {
                reply.data[1] = SIGNIN_PENDING;
                return Ok(());
            }
            Poll::Done(t) => t,
            // A mistyped code can be typed again.
            Poll::Denied if p == Provider::Dropbox => return Err(EACCES),
            Poll::Denied => {
                self.signing_in = None;
                return Err(EACCES);
            }
            Poll::Expired => {
                self.signing_in = None;
                return Err(ETIMEDOUT);
            }
        };
        self.signing_in = None;
        reply.data[1] = SIGNIN_DONE;
        println!("backupd: signed in to {name}");
        if !self.renew_account(p, &token)? {
            for (_, t) in self.signed_in.iter_mut().filter(|(q, _)| *q == p) {
                wipe(t);
            }
            self.signed_in.retain(|(q, _)| *q != p);
            self.signed_in.push((p, token));
        }
        Ok(())
    }

    /// Gives the new token to the plan's destinations that wait for one;
    /// whether there were any.
    fn renew_account(&mut self, p: Provider, token: &str) -> Result<bool, i64> {
        let Some(plan) = self.plan.as_ref() else { return Ok(false) };
        let mut done = 0u64;
        for (i, d) in plan.destinations.iter().enumerate().take(64) {
            if Provider::of(d.kind) != Some(p) || self.state.signin & 1 << i == 0 {
                continue;
            }
            match self.secrets.iter_mut().find(|(n, _)| *n == i + 1) {
                Some((_, v)) => {
                    wipe(v);
                    v.push_str(token);
                }
                None => self.secrets.push((i + 1, token.to_string())),
            }
            done |= 1 << i;
        }
        if done == 0 {
            return Ok(false);
        }
        self.sessions = Sessions::new(plan, &self.secrets);
        self.state.signin &= !done;
        self.save_secrets()?;
        self.save_state();
        Ok(true)
    }
}
