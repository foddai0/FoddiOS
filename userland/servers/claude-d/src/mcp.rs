//! The system's tools for other AI programs the user allowed (ADR-0101).
//!
//! `mcpd` speaks the Model Context Protocol and holds no authority: it
//! hands over the token a program sent, and here is decided whose it is
//! and what that program may do. The tools are the assistant's own
//! (`tools.rs`). FoddiOS does not know what the program has read, so every
//! change waits for the user, whatever full control says; the question
//! goes to the desktop through `consentd`, where `mcpd` cannot answer it.
//! Nothing runs, reads included, before the first sign-in and while the
//! screens are locked.
//! Every call that runs, asks or tries to leave the folders of its program
//! is in the activity log, reads too.

use core::fmt::Write;

use foddi_agents::origin::{Effect, Kind, Origins, Plain};
use foddi_mcp::clients::{Client, Config, Folders, TOKEN_LEN, token};
use foddi_mcp::tools as offered;
use libfoddi::claude::*;
use libfoddi::consent::{self, Consent};
use libfoddi::fs::{BUF_SIZE, Mount};
use libfoddi::ipc::{Handle, Message};
use libfoddi::println;
use libfoddi::syscall::{self, EACCES, EAGAIN, EEXIST, EINVAL, EIO, ENODEV, EPERM};

use crate::session::{ACTION_NAMES, NOT_ALLOWED, log_action, ran};
use crate::tools::{self, Call, Out, Plan};
use crate::{RESULT, SETTINGS_BADGE, ensure_dir, wipe};

const PATH: &str = "FoddiOS/mcp.conf";
const CONSENTD: Handle = 9;
const CONSENT_BUF: u64 = 0x3300_0000;
/// How long the user has to answer.
const ANSWER_MS: u64 = 2 * 60 * 1000;
/// Calls a program may make in a minute.
const PER_MINUTE: u32 = 120;

/// The name and the input of the call that waits for the user.
static mut WAITING: [u8; BUF_SIZE] = [0; BUF_SIZE];

struct Waiting {
    ticket: u64,
    client: u8,
    plan: Plan,
    name: usize,
    input: usize,
    /// When the question is over even if nobody comes for the answer
    /// (uptime, ms).
    until: u64,
}

pub struct Mcp {
    config: Config,
    consent: Option<Consent>,
    waiting: Option<Waiting>,
    /// Calls of each program (by place in the list) in the running minute.
    calls: [u32; foddi_mcp::clients::MAX],
    minute: u64,
}

/// What a request needs from the server.
pub struct Ctx<'a> {
    pub disk: &'a mut Mount,
    pub shell: Option<Handle>,
}

fn same(a: &Plan, b: &Plan) -> bool {
    a.action == b.action && a.a.as_str() == b.a.as_str() && a.b.as_str() == b.b.as_str()
}

fn origins(c: &Client) -> Origins {
    let mut o = Origins::user();
    o.add(Kind::Program, c.name());
    o
}

/// Answers with a text in the client's buffer.
fn done(buf: &mut [u8], reply: &mut Message, text: &str, failed: bool) {
    let mut out = Out { buf, len: 0 };
    let _ = out.write_str(text);
    reply.data[0] = if failed { MCP_FAILED } else { MCP_DONE };
    reply.data[1] = out.len as u64;
}

impl Mcp {
    pub fn load(disk: &mut Mount) -> Mcp {
        let mut text = [0u8; 4096];
        let n = match disk.open(PATH) {
            Ok(f) => {
                let n = disk.read(&f, 0, &mut text).unwrap_or(0);
                disk.close(f);
                n
            }
            Err(_) => 0,
        };
        let config = Config::parse(core::str::from_utf8(&text[..n]).unwrap_or(""));
        if config.on {
            println!(
                "claude-d: {} other AI program(s) allowed",
                config.clients.iter().flatten().count()
            );
        }
        Mcp { config, consent: None, waiting: None, calls: [0; foddi_mcp::clients::MAX], minute: 0 }
    }

    /// Whether this module answers a request.
    pub fn owns(label: u64) -> bool {
        (CLAUDE_MCP_CLIENTS..=CLAUDE_MCP_CANCEL).contains(&label)
    }

    /// Saves a changed list; it counts only once it is on the disk, so
    /// that a program removed now is not back after a restart.
    fn save(&mut self, disk: &mut Mount, new: Config) -> Result<(), i64> {
        let mut text = [0u8; 4096];
        let mut out = Out { buf: &mut text, len: 0 };
        let _ = new.write(&mut out, true);
        let n = out.len;
        match ensure_dir(disk).and_then(|()| disk.save(PATH, &text[..n])) {
            // Without a disk it lasts until the next start.
            Ok(()) | Err(ENODEV) => {}
            Err(e) => return Err(e),
        }
        self.config = new;
        Ok(())
    }

    fn consent(&mut self) -> Result<&mut Consent, i64> {
        if self.consent.is_none() {
            self.consent = Some(Consent::connect(CONSENTD, CONSENT_BUF)?);
        }
        self.consent.as_mut().ok_or(EIO)
    }

    /// Takes back the open question, if it is one of `client` (`None`:
    /// anybody's), and says why in the activity log. To be called while the
    /// program is still in the list.
    fn withdraw(&mut self, disk: &mut Mount, client: Option<u8>, why: &str) {
        let Some(w) = self.waiting.take_if(|w| client.is_none_or(|c| c == w.client)) else {
            return;
        };
        if let Some(c) = self.config.by_id(w.client) {
            log_action(disk, &w.plan, &origins(c), why);
        }
        if let Ok(c) = self.consent() {
            c.withdraw(w.ticket);
        }
    }

    /// The program that holds the token in the first `len` bytes of `buf`.
    fn holder(&self, buf: &[u8], len: u64) -> Result<Client, i64> {
        let token = buf.get(..len as usize).ok_or(EINVAL)?;
        let token = core::str::from_utf8(token).map_err(|_| EACCES)?;
        let client = self.config.by_token(token).filter(|_| self.config.on);
        client.copied().ok_or(EACCES)
    }

    pub fn handle(
        &mut self,
        badge: u64,
        msg: &Message,
        buf: &'static mut [u8],
        ctx: &mut Ctx,
        reply: &mut Message,
    ) -> Result<(), i64> {
        let for_settings = msg.label <= CLAUDE_MCP_REMOVE;
        if badge != if for_settings { SETTINGS_BADGE } else { BADGE_MCP } {
            return Err(EPERM);
        }
        match msg.label {
            CLAUDE_MCP_CLIENTS => {
                let mut out = Out { buf, len: 0 };
                let _ = self.config.write(&mut out, false);
                reply.data[0] = out.len as u64;
            }
            CLAUDE_MCP_SWITCH => {
                let on = msg.data[0] == 1;
                self.save(ctx.disk, Config { on, ..self.config })?;
                if !on {
                    self.withdraw(ctx.disk, None, "taken back: switched off");
                }
                println!("claude-d: other AI programs {}", if on { "on" } else { "off" });
            }
            CLAUDE_MCP_ADD => {
                let mut name = [0u8; foddi_mcp::clients::NAME_MAX];
                let len = msg.data[0] as usize;
                let to = name.get_mut(..len).ok_or(EINVAL)?;
                to.copy_from_slice(buf.get(..len).ok_or(EINVAL)?);
                let name = core::str::from_utf8(to).map_err(|_| EINVAL)?;
                let mut folders = Folders::new();
                let sent = buf.get(len..len.saturating_add(msg.data[2] as usize)).ok_or(EINVAL)?;
                for f in core::str::from_utf8(sent).map_err(|_| EINVAL)?.lines() {
                    if !folders.add(f) {
                        return Err(EINVAL);
                    }
                }
                let mut random = [0u8; 32];
                syscall::random(&mut random);
                let mut secret = [0u8; TOKEN_LEN];
                token(&random, &mut secret);
                wipe(&mut random);
                let result = (|| {
                    let text = core::str::from_utf8(&secret).map_err(|_| EINVAL)?;
                    let mut new = self.config;
                    let id = new.add(name, msg.data[1] as u8, &folders, text).ok_or(EEXIST)?;
                    self.save(ctx.disk, new)?;
                    buf[..TOKEN_LEN].copy_from_slice(&secret);
                    reply.data[0] = TOKEN_LEN as u64;
                    println!("claude-d: AI program {id} allowed");
                    Ok(())
                })();
                wipe(&mut secret);
                return result;
            }
            CLAUDE_MCP_REMOVE => {
                let id = msg.data[0] as u8;
                let mut new = self.config;
                if !new.remove(id) {
                    return Err(EINVAL);
                }
                self.withdraw(ctx.disk, Some(id), "taken back: the program was removed");
                self.save(ctx.disk, new)?;
                println!("claude-d: AI program {id} removed");
            }
            CLAUDE_MCP_STATE => reply.data[0] = self.config.on as u64,
            CLAUDE_MCP_TOOLS => {
                let client = self.holder(buf, msg.data[0])?;
                // SAFETY: one thread; RESULT is scratch for this call only.
                let scratch = unsafe { &mut *core::ptr::addr_of_mut!(RESULT) };
                let mut defs = Out { buf: scratch, len: 0 };
                let _ = write!(defs, "[{}]", tools::DEFINITIONS);
                let mut w = foddi_json::Writer::new(buf);
                offered::list(defs.as_str().as_bytes(), client.allow, &mut w);
                if w.overflow {
                    return Err(EIO);
                }
                reply.data[0] = w.len as u64;
            }
            CLAUDE_MCP_CALL => {
                let client = self.holder(buf, msg.data[0])?;
                let token = msg.data[0] as usize;
                wipe(&mut buf[..token]);
                let (name, input) = (msg.data[1] as usize, msg.data[2] as usize);
                let end = name.checked_add(input).and_then(|n| n.checked_add(token));
                let sent = end.and_then(|end| buf.get(token..end)).ok_or(EINVAL)?;
                if offered::permission(&sent[..name]).is_none_or(|p| p & client.allow == 0) {
                    return Err(EPERM);
                }
                // The user may be away: nothing is read or done for others
                // before the first sign-in and while the screens are locked.
                if !self.consent()?.present() {
                    let text = "The computer is locked: these tools work only while the user \
                                is signed in and the screen is unlocked. Try again later.";
                    done(buf, reply, text, true);
                    return Ok(());
                }
                if !self.within_rate(client.id) {
                    done(buf, reply, "Too many calls: wait a minute.", true);
                    return Ok(());
                }
                return self.call(&client, token, name, input, buf, ctx, reply);
            }
            CLAUDE_MCP_RESULT => return self.result(msg.data[0], buf, ctx, reply),
            CLAUDE_MCP_CANCEL => {
                if self.waiting.as_ref().is_some_and(|w| w.ticket == msg.data[0]) {
                    println!("claude-d: the program that asked went away");
                    self.withdraw(ctx.disk, None, "taken back by the program");
                }
            }
            _ => return Err(EINVAL),
        }
        Ok(())
    }

    fn within_rate(&mut self, id: u8) -> bool {
        let minute = syscall::uptime_ms() / 60_000;
        if minute != self.minute {
            self.minute = minute;
            self.calls = [0; foddi_mcp::clients::MAX];
        }
        let place = self.config.clients.iter().position(|c| c.is_some_and(|c| c.id == id));
        let Some(n) = place.and_then(|p| self.calls.get_mut(p)) else { return false };
        *n += 1;
        *n <= PER_MINUTE
    }

    /// Runs a call that only reads; asks the user about any other.
    #[allow(clippy::too_many_arguments)]
    fn call(
        &mut self,
        client: &Client,
        at: usize,
        name: usize,
        input: usize,
        buf: &'static mut [u8],
        ctx: &mut Ctx,
        reply: &mut Message,
    ) -> Result<(), i64> {
        let sent = &buf[at..at + name + input];
        let call = Call { id: b"", name: &sent[..name], input: &sent[name..] };
        // Before anything looks at the disk: whether a file outside the
        // program's folders exists is not its business either.
        match tools::files(&call) {
            Ok(Some(p)) => {
                let inside = p.effect != Effect::Reads;
                let allowed = |path: &str| client.folders.allow(path, inside);
                if !allowed(p.a.as_str()) || p.action == ACTION_MOVE && !allowed(p.b.as_str()) {
                    println!("claude-d: program {} asked outside its folders", client.name());
                    log_action(ctx.disk, &p, &origins(client), "refused: outside its folders");
                    refuse_path(client, buf, reply);
                    return Ok(());
                }
            }
            Ok(None) => {}
            Err(why) => {
                done(buf, reply, why, true);
                return Ok(());
            }
        }
        let plan = match tools::plan(ctx.disk, &call) {
            Ok(p) => p,
            Err(why) => {
                done(buf, reply, why, true);
                return Ok(());
            }
        };
        if plan.effect == Effect::Reads {
            run(client, &call, &plan, ctx, reply);
            return finish(buf, reply);
        }
        // Nobody came for the answer (mcpd was restarted): it is over.
        if self.waiting.as_ref().is_some_and(|w| syscall::uptime_ms() > w.until) {
            self.withdraw(ctx.disk, None, "no answer in time");
        }
        if self.waiting.is_some() {
            let text = "Another action is waiting for the user's answer: try again later.";
            done(buf, reply, text, true);
            return Ok(());
        }
        let mut question = [0u8; consent::TEXT_MAX];
        let mut out = Out { buf: &mut question, len: 0 };
        let (a, b) = (Plain(plan.a.as_str()), Plain(plan.b.as_str()));
        let _ = write!(out, "{}\0{}\0{a}\0", client.name(), plan.action);
        if matches!(plan.action, ACTION_WRITE | ACTION_OVERWRITE) {
            // SAFETY: one thread; RESULT is scratch for this call only.
            let scratch = unsafe { &mut *core::ptr::addr_of_mut!(RESULT) };
            let content = foddi_json::field(call.input, "content");
            let size = content.and_then(|v| foddi_json::string(v, scratch)).unwrap_or(0);
            let _ = write!(out, "{size}");
        } else {
            let _ = write!(out, "{b}");
        }
        let ticket = match self.consent()?.ask(out.as_str(), ANSWER_MS) {
            Ok(t) => t,
            Err(ENODEV | EAGAIN) => {
                log_action(ctx.disk, &plan, &origins(client), "the user could not be asked");
                let text = "The user cannot be asked now: the screen is locked or shows \
                            another question.";
                done(buf, reply, text, true);
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        println!("claude-d: asking the user to confirm {a} (origin: program '{}')", client.name());
        // SAFETY: one thread; WAITING belongs to the call that waits, and
        // there was none.
        let kept = unsafe { &mut *core::ptr::addr_of_mut!(WAITING) };
        kept[..name + input].copy_from_slice(sent);
        self.waiting = Some(Waiting {
            ticket,
            client: client.id,
            plan,
            name,
            input,
            until: syscall::uptime_ms() + ANSWER_MS + 5000,
        });
        reply.data[0] = MCP_WAITING;
        reply.data[1] = ticket;
        Ok(())
    }

    /// Looks for the user's answer to the call that waits, and runs it
    /// when allowed.
    fn result(
        &mut self,
        ticket: u64,
        buf: &'static mut [u8],
        ctx: &mut Ctx,
        reply: &mut Message,
    ) -> Result<(), i64> {
        if self.waiting.as_ref().is_none_or(|w| w.ticket != ticket) {
            done(buf, reply, "The user withdrew this program's permission.", true);
            return Ok(());
        }
        let answer = self.consent()?.answer(ticket)?;
        if answer == consent::ANSWER_WAITING {
            reply.data[0] = MCP_WAITING;
            reply.data[1] = ticket;
            return Ok(());
        }
        let Some(w) = self.waiting.take() else { return Err(EINVAL) };
        self.consent()?.withdraw(ticket);
        // Removing a program or the switch takes its question back, so it
        // is still allowed.
        let client = *self.config.by_id(w.client).ok_or(EACCES)?;
        if answer != consent::ANSWER_ALLOWED {
            println!("claude-d: the user did not allow the action");
            let (outcome, text) = if answer == consent::ANSWER_REFUSED {
                (NOT_ALLOWED, "The user did not allow this action. Do not try it again.")
            } else {
                (
                    "no answer in time, or the screen was locked",
                    "The user did not answer in time or the screen was locked, so nothing was done.",
                )
            };
            log_action(ctx.disk, &w.plan, &origins(&client), outcome);
            done(buf, reply, text, true);
            return Ok(());
        }
        if !self.consent()?.present() {
            log_action(ctx.disk, &w.plan, &origins(&client), "not done: the screen was locked");
            done(buf, reply, "The screen was locked, so nothing was done.", true);
            return Ok(());
        }
        println!("claude-d: the user allowed the action");
        // SAFETY: one thread; WAITING belongs to this call.
        let sent = unsafe { &(&*core::ptr::addr_of!(WAITING))[..w.name + w.input] };
        let call = Call { id: b"", name: &sent[..w.name], input: &sent[w.name..] };
        // What the user allowed is this action, not another one the same
        // call became meanwhile (a file appeared there).
        match tools::plan(ctx.disk, &call) {
            Ok(plan) if same(&plan, &w.plan) => {
                run(&client, &call, &plan, ctx, reply);
                finish(buf, reply)
            }
            _ => {
                log_action(ctx.disk, &w.plan, &origins(&client), "changed meanwhile");
                let text = "Something changed there while the user was asked: look again first.";
                done(buf, reply, text, true);
                Ok(())
            }
        }
    }
}

/// Says which folders the program may use.
fn refuse_path(client: &Client, buf: &mut [u8], reply: &mut Message) {
    let mut out = Out { buf, len: 0 };
    let _ = write!(out, "The user allowed only what is inside these folders, spelled like this:");
    for f in client.folders.iter() {
        let _ = write!(out, "\n{f}");
    }
    reply.data[0] = MCP_FAILED;
    reply.data[1] = out.len as u64;
}

/// Runs a call, its text going to `RESULT`: `reply` gets the outcome and
/// the length.
fn run(client: &Client, call: &Call, plan: &Plan, ctx: &mut Ctx, reply: &mut Message) {
    // SAFETY: one thread; RESULT is scratch until `finish` copies it.
    let scratch = unsafe { &mut *core::ptr::addr_of_mut!(RESULT) };
    let mut out = Out { buf: scratch, len: 0 };
    let ok = tools::run(ctx.disk, ctx.shell, call, plan, &mut out);
    println!(
        "claude-d: tool {} {} ({}) for program {}",
        ACTION_NAMES.get(plan.action as usize).unwrap_or(&"?"),
        Plain(plan.a.as_str()),
        if ok { "ok" } else { "failed" },
        client.name()
    );
    log_action(ctx.disk, plan, &origins(client), ran(ok));
    reply.data[0] = if ok { MCP_DONE } else { MCP_FAILED };
    reply.data[1] = out.len as u64;
}

/// Copies what [`run`] left in `RESULT` into the client's buffer.
fn finish(buf: &mut [u8], reply: &mut Message) -> Result<(), i64> {
    // SAFETY: one thread; `run` is over.
    let result = unsafe { &*core::ptr::addr_of!(RESULT) };
    let n = reply.data[1] as usize;
    buf.get_mut(..n).ok_or(EIO)?.copy_from_slice(&result[..n]);
    Ok(())
}
