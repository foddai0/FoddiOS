//! One question of the system's own (a diagnosis, the security review),
//! put to the agents the user assigned to a task, in their order, until
//! one answers (ADR-0064).
//!
//! A service is asked in one go. A model on this computer writes far more
//! slowly, so a [`Job`] works in steps: between two of them claude-d
//! answers its clients, and the user's own conversations with a local
//! model come first (`llmd` refuses background work meanwhile). [`run`]
//! does all the steps at once, for a caller that has nothing else to do.

use foddi_agents::route::{Agent, PER_TASK, Task};
use foddi_agents::usage::{Feature, Usage};
use foddi_agents::{Name, Provider, keys::KEY_MAX};
use foddi_chatapi as chatapi;
use foddi_claude::{Event, Request, Turn, build_request};
use foddi_tls::tls::Client;
use libfoddi::fs::Mount;
use libfoddi::llm;
use libfoddi::println;
use libfoddi::syscall::{self, EAGAIN, EIO, ENOENT, ENOMEM};

use crate::session::tls_error;
use crate::{ANSWER, BODY, Endpoint, REAL, Tcp, account, connect, connect_to, keys, wipe};

/// How to reach the services.
#[derive(Clone, Copy)]
pub struct Ctx<'a> {
    pub ep: &'a Endpoint,
    /// The stand-in server answers for every service.
    pub test: bool,
    /// The Claude key (empty when there is none).
    pub key: &'a str,
}

/// Room for a question.
const QUESTION_MAX: usize = 40 * 1024;
static mut QUESTION: [u8; QUESTION_MAX] = [0; QUESTION_MAX];
/// The text of the answer being collected.
static mut TEXT: [u8; 8 * 1024] = [0; 8 * 1024];
/// The answer stream of an OpenAI-compatible service, for jobs and for
/// the sessions (never both at once: a job asks a service in one step).
pub static mut CHAT: chatapi::Answer = chatapi::Answer::new();

/// llmd, the local models service (ADR-0055), and claude-d's buffer
/// shared with it.
const LLMD: libfoddi::ipc::Handle = 7;
const LLMD_BUF: u64 = 0x3300_0000;
/// The longest answer asked of a local model.
const LOCAL_MAX_TOKENS: u64 = 256;
/// How long to wait before trying again a local model that is busy with
/// the user, and for how long in all before the next agent is asked.
const BUSY_RETRY_MS: u64 = 30 * 1000;
const BUSY_MAX_MS: u64 = 60 * 60 * 1000;

static mut LOCAL: Option<llm::LocalModels> = None;

/// The connection to llmd, made at the first use.
pub fn local_models() -> Option<&'static mut llm::LocalModels> {
    // SAFETY: one thread; each caller uses the reference for one step of
    // its work and keeps none across steps.
    let local = unsafe { &mut *core::ptr::addr_of_mut!(LOCAL) };
    if local.is_none() {
        *local = llm::LocalModels::connect(LLMD, LLMD_BUF).ok();
    }
    local.as_mut()
}

/// An answer to a job.
pub struct Reply {
    pub text: &'static str,
    /// The agent that gave it.
    pub by: Name<24>,
    /// Only the beginning of the question fitted the model's context.
    pub partial: bool,
}

/// A local model at work on the job.
struct Writing {
    agent: Agent,
    answer: u64,
    prompt: u64,
    partial: bool,
}

pub struct Job {
    feature: Feature,
    /// What is asked for, for the log: "a diagnosis".
    what: &'static str,
    /// The request to Claude; the others get its system prompt and limit.
    request: Request<'static>,
    len: usize,
    agents: [Option<(usize, Agent)>; PER_TASK],
    /// The agent asked next.
    at: usize,
    text: Collected,
    writing: Option<Writing>,
    /// Not before this uptime (ms): the local model is busy.
    wait_until: u64,
    busy_since: Option<u64>,
    last: i64,
}

/// What a step of a job led to.
pub enum Step {
    /// More work now.
    More,
    /// More work in this many milliseconds.
    Later(u64),
    Done(Result<Reply, i64>),
}

impl Job {
    /// A question for the agents of `task`. There is one job at a time:
    /// the question's text is copied into a buffer all jobs share.
    pub fn new(
        task: Task,
        feature: Feature,
        what: &'static str,
        request: Request<'static>,
        question: &str,
    ) -> Job {
        // SAFETY: one thread, one job at a time (the caller's duty).
        let store = unsafe { &mut *core::ptr::addr_of_mut!(QUESTION) };
        let mut len = question.len().min(store.len());
        while !question.is_char_boundary(len) {
            len -= 1;
        }
        store[..len].copy_from_slice(&question.as_bytes()[..len]);
        Job {
            feature,
            what,
            request,
            len,
            agents: account::agents_for(task),
            at: 0,
            text: Collected { len: 0 },
            writing: None,
            wait_until: 0,
            busy_since: None,
            last: ENOENT,
        }
    }

    fn question(&self) -> &'static str {
        // SAFETY: written by `new` only, and there is one job at a time.
        let store = unsafe { &*core::ptr::addr_of!(QUESTION) };
        core::str::from_utf8(&store[..self.len]).unwrap_or("")
    }

    /// Does the next piece of work. No session may be streaming from a
    /// service (they share the connection's buffers).
    pub fn step(&mut self, disk: &mut Mount, ctx: &Ctx) -> Step {
        let now = syscall::uptime_ms();
        if now < self.wait_until {
            return Step::Later(self.wait_until - now);
        }
        if self.writing.is_some() {
            return self.write_on(disk);
        }
        let Some((slot, agent)) = self.agents.get(self.at).copied().flatten() else {
            return Step::Done(Err(self.last));
        };
        let result = match agent.kind {
            Provider::Anthropic if ctx.key.is_empty() => {
                self.at += 1;
                return Step::More;
            }
            Provider::Anthropic => self.ask_claude(disk, ctx),
            // A model on this computer, through llmd (ADR-0055).
            Provider::Local => match self.start_local(&agent) {
                Ok(()) => {
                    self.busy_since = None;
                    return Step::More;
                }
                Err(EAGAIN) => {
                    let since = *self.busy_since.get_or_insert(now);
                    if now - since < BUSY_MAX_MS {
                        if since == now {
                            println!(
                                "claude-d: {}: the user is talking to a local model, {} waits",
                                agent.name.as_str(),
                                self.what
                            );
                        }
                        self.wait_until = now + BUSY_RETRY_MS;
                        return Step::Later(BUSY_RETRY_MS);
                    }
                    Err(EAGAIN)
                }
                Err(e) => Err(e),
            },
            Provider::OpenAi | Provider::Moonshot | Provider::Custom => {
                self.ask_compatible(disk, ctx, slot, &agent)
            }
        };
        self.outcome(&agent, result, false)
    }

    /// Hands the answer over, or goes on to the next agent.
    fn outcome(&mut self, agent: &Agent, r: Result<(), i64>, partial: bool) -> Step {
        match r.and_then(|()| self.text.finish()) {
            Ok(text) => Step::Done(Ok(Reply { text, by: agent.name, partial })),
            Err(e) => {
                println!("claude-d: {} did not give {}: error {e}", agent.name.as_str(), self.what);
                self.last = e;
                self.at += 1;
                self.text.len = 0;
                Step::More
            }
        }
    }

    /// Asks Claude through the Anthropic API.
    fn ask_claude(&mut self, disk: &mut Mount, ctx: &Ctx) -> Result<(), i64> {
        // SAFETY: one thread, no session running: BODY and ANSWER are free.
        let (body, answer) =
            unsafe { (&mut *core::ptr::addr_of_mut!(BODY), &mut *core::ptr::addr_of_mut!(ANSWER)) };
        let question = self.question();
        let turn = [Turn { from_user: true, text: question }];
        let len = build_request(&self.request, &turn, &[], body).ok_or(EIO)?;
        let mut tls = connect(ctx.ep)?;
        let mut err = [0u8; 512];
        let started = answer
            .start(&mut tls, ctx.ep.host, ctx.key, &body[..len], &mut err)
            .map_err(tls_error)?;
        if let Err((status, n)) = started {
            let text = core::str::from_utf8(&err[..n]).unwrap_or("");
            println!("claude-d: the API answered {status}: {text}");
            return Err(EIO);
        }
        println!("claude-d: asking for {} ({} bytes of context)", self.what, question.len());
        loop {
            let event = answer.next(&mut tls);
            if !matches!(event, Ok(Some(Event::Text | Event::Searching))) {
                // The request was sent and `body` is not used again here,
                // so the ledger may use that buffer as scratch.
                account::record(disk, self.feature, self.request.model, answer.usage());
            }
            match event.map_err(tls_error)? {
                Some(Event::Text) => self.text.add(answer.text()),
                Some(Event::Searching) => {}
                Some(Event::Failed) => {
                    println!("claude-d: {} failed: {}", self.what, answer.text());
                    return Err(EIO);
                }
                Some(Event::Stop(_)) | None => return Ok(()),
            }
        }
    }

    /// Asks a service with an OpenAI-compatible API, with the user's key
    /// for it.
    fn ask_compatible(
        &mut self,
        disk: &mut Mount,
        ctx: &Ctx,
        slot: usize,
        agent: &Agent,
    ) -> Result<(), i64> {
        let name = agent.name.as_str();
        let question = self.question();
        let turn = [chatapi::Turn { from_user: true, text: question }];
        let request = compatible_request(agent, self.request.system, self.request.max_tokens, "");
        // SAFETY: one thread, no session running: CHAT is free.
        let answer = unsafe { &mut *core::ptr::addr_of_mut!(CHAT) };
        let mut tls = open_compatible(disk, ctx, slot, agent, &request, &turn, &[], answer)?;
        println!("claude-d: asking {name} for {} ({} bytes of context)", self.what, question.len());
        loop {
            let event = answer.next(&mut tls);
            if !matches!(event, Ok(Some(chatapi::Event::Text))) {
                record_compatible(disk, self.feature, agent, answer.usage());
            }
            match event.map_err(tls_error)? {
                Some(chatapi::Event::Text) => self.text.add(answer.text()),
                Some(chatapi::Event::Failed) => {
                    println!("claude-d: {name}: {} failed: {}", self.what, answer.text());
                    return Err(EIO);
                }
                Some(chatapi::Event::Stop(_)) | None => return Ok(()),
            }
        }
    }

    /// Has a model on this computer read the question. Nothing leaves the
    /// machine and it costs nothing; the tokens still go into the ledger.
    fn start_local(&mut self, agent: &Agent) -> Result<(), i64> {
        let name = agent.name.as_str();
        let question = self.question();
        let (m, info) = load_local(agent, true)?;
        // A small model's context may not hold the whole question: what
        // matters most comes first in it, so its end is cut until the rest
        // fits.
        let mut len = question.len();
        let prompt = loop {
            let part = &question[..len];
            let at = llm::put_record(m.buffer(), 0, llm::ROLE_SYSTEM, self.request.system)
                .and_then(|at| llm::put_record(m.buffer(), at, llm::ROLE_USER, part))
                .ok_or(EIO)?;
            // A low temperature: the answer should not be inventive.
            match m.chat_as(at, 200, LOCAL_MAX_TOKENS, 1, true) {
                Ok((prompt, _)) => break prompt,
                Err(ENOMEM) if len > 512 => {
                    len /= 2;
                    while !question.is_char_boundary(len) {
                        len -= 1;
                    }
                }
                Err(ENOMEM) => {
                    println!(
                        "claude-d: {name}: the question does not fit the model's context ({} tokens)",
                        info.ctx
                    );
                    return Err(ENOMEM);
                }
                Err(e) => return Err(e),
            }
        };
        let partial = len < question.len();
        if partial {
            println!(
                "claude-d: {name}: the report was cut from {} to {len} bytes to fit the model's context ({} tokens)",
                question.len(),
                info.ctx
            );
        }
        println!(
            "claude-d: asking {name} for {} on this computer ({len} bytes of context, {prompt} tokens)",
            self.what
        );
        self.writing = Some(Writing { agent: *agent, answer: m.answer(), prompt, partial });
        Ok(())
    }

    /// One slice of a local model's answer.
    fn write_on(&mut self, disk: &mut Mount) -> Step {
        let Some(w) = self.writing.take() else { return Step::More };
        let result = (|| {
            let m = local_models().ok_or(ENOENT)?;
            let p = m.next_of(w.answer)?;
            self.text.add(core::str::from_utf8(&m.buffer()[..p.text_len]).unwrap_or(""));
            Ok(p)
        })();
        let p = match result {
            Ok(p) => p,
            Err(e) => return self.outcome(&w.agent, Err(e), false),
        };
        if p.state == llm::STATE_IDLE {
            // The user's conversation took its place: start again later.
            println!(
                "claude-d: {}: interrupted by the user's conversation, {} starts again later",
                w.agent.name.as_str(),
                self.what
            );
            self.text.len = 0;
            return Step::More;
        }
        if !p.finished() {
            self.writing = Some(w);
            return Step::More;
        }
        record_local(disk, self.feature, &w.agent, w.prompt, p.tokens);
        let whole = p.state != llm::STATE_FULL || p.tokens > 0;
        self.outcome(&w.agent, if whole { Ok(()) } else { Err(EIO) }, w.partial)
    }
}

/// Does a job from beginning to end. For a caller that cannot wait for a
/// local model busy with the user, that counts as a failure (`EAGAIN`).
#[allow(dead_code)]
pub fn run(disk: &mut Mount, ctx: &Ctx, mut job: Job) -> Result<Reply, i64> {
    loop {
        match job.step(disk, ctx) {
            Step::More => {}
            Step::Later(_) => return Err(EAGAIN),
            Step::Done(r) => return r,
        }
    }
}

/// Collects the pieces of an answer into `TEXT`.
struct Collected {
    len: usize,
}

impl Collected {
    fn add(&mut self, piece: &str) {
        // SAFETY: one thread; TEXT belongs to the one job.
        let text = unsafe { &mut *core::ptr::addr_of_mut!(TEXT) };
        let piece = piece.as_bytes();
        let k = piece.len().min(text.len() - self.len);
        text[self.len..self.len + k].copy_from_slice(&piece[..k]);
        self.len += k;
    }

    fn finish(&self) -> Result<&'static str, i64> {
        // SAFETY: as in `add`; the text is read until the next job.
        let text = unsafe { &*core::ptr::addr_of!(TEXT) };
        let mut n = self.len;
        while n > 0 && core::str::from_utf8(&text[..n]).is_err() {
            n -= 1;
        }
        let text = core::str::from_utf8(&text[..n]).map_err(|_| EIO)?.trim();
        if text.is_empty() { Err(EIO) } else { Ok(text) }
    }
}

/// Loads the model of a local agent.
pub fn load_local(
    agent: &Agent,
    background: bool,
) -> Result<(&'static mut llm::LocalModels, llm::ModelInfo), i64> {
    let name = agent.name.as_str();
    let model = agent.model.as_str();
    if model.is_empty() {
        println!("claude-d: {name} has no model: choose one in Settings");
        return Err(ENOENT);
    }
    let Some(m) = local_models() else {
        println!("claude-d: {name}: the local models service is not running");
        return Err(ENOENT);
    };
    let info = m.load_as(model, background).inspect_err(|&e| {
        if e != EAGAIN {
            println!("claude-d: {name}: the model {model} cannot be loaded (error {e})");
        }
    })?;
    Ok((m, info))
}

/// The host and path of an OpenAI-compatible agent: the ones the user
/// entered, or the service's own.
pub fn service(agent: &Agent) -> Option<(&str, &str)> {
    let host = match (agent.host.as_str(), agent.kind) {
        ("", Provider::OpenAi) => "api.openai.com",
        ("", Provider::Moonshot) => "api.moonshot.ai",
        ("", _) => return None,
        (host, _) => host,
    };
    let path = if agent.path.is_empty() { "/v1" } else { agent.path.as_str() };
    Some((host, path))
}

/// A request to an OpenAI-compatible agent.
pub fn compatible_request<'a>(
    agent: &'a Agent,
    system: &'a str,
    max_tokens: u32,
    tools: &'a str,
) -> chatapi::Request<'a> {
    chatapi::Request {
        model: agent.model.as_str(),
        system,
        max_tokens,
        limit: match agent.kind {
            Provider::OpenAi => chatapi::Limit::MaxCompletionTokens,
            _ => chatapi::Limit::MaxTokens,
        },
        tools,
    }
}

/// Sends a request to a service with an OpenAI-compatible API, with the
/// user's key for it, and starts reading `answer`.
#[allow(clippy::too_many_arguments)]
pub fn open_compatible(
    disk: &mut Mount,
    ctx: &Ctx,
    slot: usize,
    agent: &Agent,
    request: &chatapi::Request,
    turns: &[chatapi::Turn],
    tail: &[u8],
    answer: &mut chatapi::Answer,
) -> Result<Client<'static, Tcp>, i64> {
    let name = agent.name.as_str();
    let Some((host, path)) = service(agent) else {
        println!("claude-d: {name} has no host: set one in FoddiOS/agents.conf");
        return Err(ENOENT);
    };
    if agent.model.is_empty() {
        println!("claude-d: {name} has no model: set one in FoddiOS/agents.conf");
        return Err(ENOENT);
    }
    // "Bearer " and the key, wiped on every way out.
    let mut auth = [0u8; 7 + KEY_MAX];
    auth[..7].copy_from_slice(b"Bearer ");
    let key_len = keys::get(disk, slot as u8, &mut auth[7..]);
    let result = (|| {
        // A service on the user's own network may need no key.
        let auth = match key_len {
            0 => "",
            n => core::str::from_utf8(&auth[..7 + n]).map_err(|_| EIO)?,
        };
        // SAFETY: one thread; BODY is only used while building a request.
        let body = unsafe { &mut *core::ptr::addr_of_mut!(BODY) };
        // `ENOMEM`: the caller may send fewer turns.
        let len = chatapi::build_request(request, turns, tail, body).ok_or(ENOMEM)?;
        // The stand-in server answers for every service in the tests.
        let (host, at) = if ctx.test { (ctx.ep.host, *ctx.ep) } else { (host, REAL) };
        let mut tls = connect_to(host, &at)?;
        let mut err = [0u8; 512];
        let started =
            answer.start(&mut tls, host, path, auth, &body[..len], &mut err).map_err(tls_error)?;
        if let Err((status, n)) = started {
            // A service's error message may repeat part of the key it
            // was sent: such a message is never logged.
            let text = core::str::from_utf8(&err[..n]).unwrap_or("");
            let key = auth.as_bytes().get(7..).unwrap_or(&[]);
            let has =
                |part: &[u8]| !part.is_empty() && err[..n].windows(part.len()).any(|w| w == part);
            let echoed = key.len() >= 6 && (has(&key[..6]) || has(&key[key.len() - 4..]));
            if status == 401 || status == 403 {
                println!("claude-d: {name} refused the key (status {status}): enter it again");
            } else if echoed {
                println!("claude-d: {name} answered {status}");
            } else {
                println!("claude-d: {name} answered {status}: {text}");
            }
            return Err(EIO);
        }
        Ok(tls)
    })();
    wipe(&mut auth);
    result
}

/// Puts a compatible service's answer into the ledger.
pub fn record_compatible(disk: &mut Mount, feature: Feature, agent: &Agent, u: chatapi::Usage) {
    let usage =
        Usage { input: u.input, cache_write: 0, cache_read: u.cache_read, output: u.output };
    account::record_for(disk, feature, agent, &usage);
}

/// Puts a local model's answer into the ledger, at no cost.
pub fn record_local(disk: &mut Mount, feature: Feature, agent: &Agent, prompt: u64, tokens: u64) {
    let usage = Usage { input: prompt, cache_write: 0, cache_read: 0, output: tokens };
    account::record_for(disk, feature, agent, &usage);
}
