//! A question of the user's (or an optimization report) being answered,
//! with its tool loop (ADR-0012, ADR-0048).
//!
//! The answer comes from the first agent of the task that is ready
//! (ADR-0064): Claude through the Anthropic API, a service with an
//! OpenAI-compatible API, or a model on this computer. The three streams
//! are turned into the same few events here, so the tools, the
//! confirmations and the activity log work the same way for all of them.
//! A local model only talks: it gets no tools.
//!
//! The session notes which outside text the agent read (files, web pages,
//! other machines); after that every change waits for the user (ADR-0100).

use core::fmt::Write;

use foddi_agents::Provider;
use foddi_agents::origin::{self, Effect, Origins, Plain};
use foddi_agents::route::{Agent, PER_TASK, Task};
use foddi_agents::usage::Feature;
use foddi_chatapi as chatapi;
use foddi_claude::{
    Answer, Event, MODEL_BALANCED, MODEL_SMALL, Request, Stop, Turn, build_request,
};
use foddi_json as json;
use foddi_locale::time;
use foddi_tls::Error;
use foddi_tls::tls::Client;
use libfoddi::claude::*;
use libfoddi::fs::Mount;
use libfoddi::ipc::{Handle, Message};
use libfoddi::llm;
use libfoddi::println;
use libfoddi::syscall::{self, EACCES, EINVAL, EIO, ENOENT, ENOMEM};

use crate::ask::{self, Ctx};
use crate::local;
use crate::tools::{self, Call, Out, Plan};
use crate::{
    BODY, CALLS, LOG_PATH, MAIL_SYSTEM, OPT_DEFINITIONS, OPT_SYSTEM, OPT_SYSTEM_OTHER, RESULT,
    SYSTEM, SYSTEM_LOCAL, SYSTEM_OTHER, TAIL, TAIL_SIZE, Tcp, account, connect,
};

/// Tool rounds allowed for one question.
const MAX_ROUNDS: u32 = 20;
/// Turns one conversation may have.
pub const MAX_TURNS: usize = 64;
/// The most tokens asked of an OpenAI-compatible service for one answer.
const COMPATIBLE_MAX_TOKENS: u32 = 8192;
/// The longest answer asked of a local model.
const LOCAL_MAX_TOKENS: u64 = 1024;

/// Where a session is.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Reading the answer.
    Stream,
    /// Running the tool calls of the last round, from call `next` on.
    Tools { next: usize, calls: usize, results: usize, confirm: Confirm },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Confirm {
    None,
    Waiting,
    Allowed,
    Refused,
}

/// What a session is for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The user talks to the assistant.
    Chat { web: bool },
    /// The storage optimization: its own prompt and tools, run by the
    /// client.
    Optimize,
    /// A question of Mail's, about text from a stranger: no tools and no
    /// web search, whatever the text says. Mail told the user that it goes
    /// to Claude, so it goes to no other agent (ADR-0093).
    Mail,
}

/// Where the answer comes from.
enum Link {
    /// Nothing is being read (the tools are running).
    None,
    Claude(Client<'static, Tcp>),
    Compatible(Client<'static, Tcp>),
    /// The answer's number in llmd.
    Local(u64),
}

/// What the stream said next, whichever service it is. Text is in the
/// client's buffer.
enum Said {
    Text(usize),
    Searching,
    Failed(usize),
    /// The answer calls tools.
    Tools,
    /// The answer ended, with this stop code.
    End(u64),
}

/// A question being answered.
pub struct Session {
    link: Link,
    answer: &'static mut Answer,
    slot: usize,
    pub agent: Agent,
    turns: [Turn<'static>; MAX_TURNS],
    count: usize,
    /// The first turn sent. The oldest ones are left out when the
    /// conversation does not fit, but only before the first round: after
    /// that the history only grows, as the services require.
    first: usize,
    pub kind: Kind,
    tail_len: usize,
    rounds: u32,
    pub phase: Phase,
    /// Tokens of the question, as a local model counted them.
    prompt: u64,
    /// A local model's answer ended with the text just handed over.
    ended: Option<u64>,
    /// The local model at work for a tool call.
    helper: Option<local::Work>,
    /// The outside text this conversation has read.
    origins: Origins,
    /// The answer being read searched the web.
    searched: bool,
    /// The action the user was asked about (`ACTION_*`).
    asked: u64,
}

impl Drop for Session {
    fn drop(&mut self) {
        // A local model would otherwise keep its answer open.
        if let Link::Local(answer) = self.link
            && let Some(m) = ask::local_models()
        {
            let _ = m.stop_of(answer);
        }
    }
}

pub fn tls_error(e: Error) -> i64 {
    match e {
        Error::Io(code) => code,
        _ => EIO,
    }
}

/// Whether an agent can start on a task now: it has what it needs, though
/// the service may still refuse.
fn ready(task: Task, agent: &Agent, claude_key: bool) -> bool {
    match agent.kind {
        Provider::Anthropic => claude_key,
        // The optimization works through tools, which local models do not
        // get; FoddiOS's own rules stand in for it.
        Provider::Local => task != Task::Optimization && !agent.model.is_empty(),
        _ => !agent.model.is_empty() && ask::service(agent).is_some(),
    }
}

/// The first agent ready for a task.
pub fn first_ready(task: Task, claude_key: bool) -> Option<Agent> {
    account::agents_for(task)
        .into_iter()
        .flatten()
        .map(|(_, a)| a)
        .find(|a| ready(task, a, claude_key))
}

/// Puts the question to the agents of its task, in the user's order, until
/// one starts to answer; a chat question goes to the first ready one only.
/// `ENOENT`: none is ready.
pub fn start(
    ctx: &Ctx,
    turns: [Turn<'static>; MAX_TURNS],
    count: usize,
    kind: Kind,
    origins: Origins,
) -> Result<Session, i64> {
    let task = if kind == Kind::Optimize { Task::Optimization } else { Task::Chat };
    let agents = if kind == Kind::Mail {
        // Slot 0 is Claude, always and alone.
        let mut only = [None; PER_TASK];
        only[0] = account::agent(0).filter(|a| a.kind == Provider::Anthropic).map(|a| (0, a));
        only
    } else {
        account::agents_for(task)
    };
    let mut last = ENOENT;
    for (slot, agent) in agents.into_iter().flatten() {
        if !ready(task, &agent, !ctx.key.is_empty()) {
            continue;
        }
        // SAFETY: one thread, and the caller dropped the previous session,
        // the only other holder of this reference.
        let answer = unsafe { &mut *core::ptr::addr_of_mut!(crate::ANSWER) };
        let mut s = Session {
            link: Link::None,
            answer,
            slot,
            agent,
            turns,
            count,
            first: 0,
            kind,
            tail_len: 0,
            rounds: 0,
            phase: Phase::Stream,
            prompt: 0,
            ended: None,
            helper: None,
            origins,
            searched: false,
            asked: 0,
        };
        match s.send(ctx) {
            Ok(()) => return Ok(s),
            Err(e) => {
                println!("claude-d: {} did not answer: error {e}", agent.name.as_str());
                last = e;
                // The window and the terminal named this agent before the
                // question was sent: it never goes on to another one.
                if kind != Kind::Optimize {
                    break;
                }
            }
        }
    }
    Err(last)
}

fn tail() -> &'static mut [u8; TAIL_SIZE] {
    // SAFETY: one thread; only the current session uses TAIL, one call at a time.
    unsafe { &mut *core::ptr::addr_of_mut!(TAIL) }
}

fn push(len: &mut usize, data: &[u8]) -> bool {
    let t = tail();
    if *len + data.len() > t.len() {
        return false;
    }
    t[*len..*len + data.len()].copy_from_slice(data);
    *len += data.len();
    true
}

/// Copies text into the client's buffer.
fn copy(buf: &mut [u8], text: &str) -> usize {
    let mut n = text.len().min(buf.len());
    while !text.is_char_boundary(n) {
        n -= 1;
    }
    buf[..n].copy_from_slice(&text.as_bytes()[..n]);
    n
}

/// The n-th tool_use block in the round's content.
pub fn nth_call(content: &[u8], n: usize) -> Option<Call<'_>> {
    let mut i = 0;
    let mut found = None;
    json::items(content, |b| {
        if json::is(json::field(b, "type"), "tool_use") {
            if i == n && found.is_none() {
                found = Some(b);
            }
            i += 1;
        }
    });
    let b = found?;
    Some(Call {
        id: json::field(b, "id")?,
        name: json::field(b, "name").and_then(|v| v.get(1..v.len() - 1))?,
        input: json::field(b, "input")?,
    })
}

/// The outside text a tool's result brings into the conversation.
fn note_result(origins: &mut Origins, plan: &Plan) {
    match plan.action {
        ACTION_READ => origins.add(origin::Kind::File, plan.a.as_str()),
        ACTION_LOCAL_MODEL if !plan.a.as_str().is_empty() => {
            origins.add(origin::Kind::File, plan.a.as_str());
        }
        ACTION_NETWORK_DEVICES => origins.add(origin::Kind::Network, ""),
        ACTION_SYSTEM_EVENTS => origins.add(origin::Kind::Journal, ""),
        // Program and function names that Windows programs brought in.
        ACTION_MISSING_FUNCTIONS => origins.add(origin::Kind::File, tools::MISSING_PATH),
        ACTION_SECURITY_STATUS => origins.add(origin::Kind::Security, ""),
        ACTION_LIST | ACTION_LIST_WINDOWS | ACTION_SYSTEM_HEALTH | ACTION_BACKUP_STATUS
        | ACTION_LIST_MUSIC => {
            origins.add_names();
        }
        _ => {}
    }
}

impl Session {
    /// The outside text read so far, to remember for the next question.
    pub fn origins(&self) -> Origins {
        let mut o = self.origins;
        if self.searched {
            // The answer broke off before it named its pages.
            o.add(origin::Kind::Web, "");
        }
        o
    }

    /// Notes the pages of the web searches in the answer that just ended.
    fn note_web(&mut self) {
        if !core::mem::take(&mut self.searched) {
            return;
        }
        if !self.answer.content().is_some_and(|c| self.origins.add_web(c)) {
            self.origins.add(origin::Kind::Web, "");
        }
    }

    /// Whether the user must be asked before `plan` runs.
    fn must_ask(&self, plan: &Plan, full_control: bool) -> bool {
        let said = self.turns[..self.count].iter().filter(|t| t.from_user).map(|t| t.text);
        let named = origin::named(plan.a.as_str(), said);
        self.origins.must_ask(plan.effect, full_control, named)
    }

    /// What the request asks of Claude: the assistant on the default
    /// model, the optimization on the cheaper one at low effort. Both send
    /// the same tools and system prompt again in every round, so both use
    /// the prompt cache.
    fn request(&self) -> Request<'static> {
        match self.kind {
            Kind::Optimize => Request {
                model: MODEL_BALANCED,
                effort: Some("low"),
                ..Request::chat(OPT_SYSTEM, false, OPT_DEFINITIONS)
            },
            // A short answer from the data it is given, as a diagnosis.
            Kind::Mail => Request {
                model: MODEL_SMALL,
                max_tokens: 2048,
                effort: Some("low"),
                cache: false,
                ..Request::chat(MAIL_SYSTEM, false, "")
            },
            Kind::Chat { web } => Request::chat(SYSTEM, web, tools::DEFINITIONS),
        }
    }

    fn feature(&self) -> Feature {
        if self.kind == Kind::Optimize { Feature::Optimization } else { Feature::Chat }
    }

    /// Leaves out the oldest turns, down to the next one of the user's.
    /// `ENOMEM` when only the question is left, or once the tool loop has
    /// begun.
    fn drop_oldest(&mut self) -> Result<(), i64> {
        if self.tail_len > 0 {
            println!("claude-d: the tool loop no longer fits in a request");
            return Err(ENOMEM);
        }
        match (self.first + 1..self.count).find(|&i| self.turns[i].from_user) {
            Some(i) => {
                self.first = i;
                Ok(())
            }
            None => Err(ENOMEM),
        }
    }

    /// Sends the question (and the tool loop so far) and starts reading.
    fn send(&mut self, ctx: &Ctx) -> Result<(), i64> {
        // The connections share their buffers: the old one goes first.
        self.link = Link::None;
        while self.first < self.count && !self.turns[self.first].from_user {
            self.first += 1;
        }
        if self.first == self.count {
            return Err(EINVAL);
        }
        self.link = match self.agent.kind {
            Provider::Anthropic => self.send_claude(ctx)?,
            Provider::Local => self.send_local()?,
            _ => self.send_compatible(ctx)?,
        };
        self.phase = Phase::Stream;
        Ok(())
    }

    fn send_claude(&mut self, ctx: &Ctx) -> Result<Link, i64> {
        // SAFETY: one thread; BODY is only used while building a request.
        let body = unsafe { &mut *core::ptr::addr_of_mut!(BODY) };
        let len = loop {
            let turns = &self.turns[self.first..self.count];
            if let Some(n) = build_request(&self.request(), turns, &tail()[..self.tail_len], body) {
                break n;
            }
            self.drop_oldest()?;
        };
        let ep = ctx.ep;
        let mut tls = connect(ep)?;
        let mut err = [0u8; 512];
        let started = self
            .answer
            .start(&mut tls, ep.host, ctx.key, &body[..len], &mut err)
            .map_err(tls_error)?;
        if let Err((status, n)) = started {
            let text = core::str::from_utf8(&err[..n]).unwrap_or("");
            println!("claude-d: the API answered {status}: {text}");
            return Err(if status == 401 { EACCES } else { EIO });
        }
        let web = if self.kind == (Kind::Chat { web: true }) { ", web search on" } else { "" };
        println!(
            "claude-d: asking ({} turns{web}, round {})",
            self.count - self.first,
            self.rounds
        );
        Ok(Link::Claude(tls))
    }

    fn send_compatible(&mut self, ctx: &Ctx) -> Result<Link, i64> {
        let agent = self.agent;
        let (system, tools) = if self.kind == Kind::Optimize {
            (OPT_SYSTEM_OTHER, OPT_DEFINITIONS)
        } else {
            (SYSTEM_OTHER, tools::DEFINITIONS)
        };
        let request = ask::compatible_request(&agent, system, COMPATIBLE_MAX_TOKENS, tools);
        let mut turns = [chatapi::Turn { from_user: true, text: "" }; MAX_TURNS];
        for (to, from) in turns.iter_mut().zip(&self.turns[..self.count]) {
            *to = chatapi::Turn { from_user: from.from_user, text: from.text };
        }
        let tls = loop {
            let turns = &turns[self.first..self.count];
            let tail = &tail()[..self.tail_len];
            match ask::open_compatible(ctx, self.slot, &agent, &request, turns, tail, chat()) {
                Err(ENOMEM) => self.drop_oldest()?,
                r => break r?,
            }
        };
        println!(
            "claude-d: asking {} ({} turns, round {})",
            agent.name.as_str(),
            self.count - self.first,
            self.rounds
        );
        Ok(Link::Compatible(tls))
    }

    fn send_local(&mut self) -> Result<Link, i64> {
        let (m, _) = ask::load_local(&self.agent, false)?;
        loop {
            let mut at = llm::put_record(m.buffer(), 0, llm::ROLE_SYSTEM, SYSTEM_LOCAL);
            for t in &self.turns[self.first..self.count] {
                let role = if t.from_user { llm::ROLE_USER } else { llm::ROLE_ASSISTANT };
                at = at.and_then(|at| llm::put_record(m.buffer(), at, role, t.text));
            }
            let started = match at {
                Some(len) => {
                    m.chat_as(len, 700, LOCAL_MAX_TOKENS, syscall::uptime_ms().max(1), false)
                }
                None => Err(ENOMEM),
            };
            match started {
                Ok((prompt, _)) => {
                    self.prompt = prompt;
                    println!(
                        "claude-d: asking {} on this computer ({} turns, {prompt} tokens)",
                        self.agent.name.as_str(),
                        self.count - self.first
                    );
                    return Ok(Link::Local(m.answer()));
                }
                Err(ENOMEM) => self.drop_oldest()?,
                Err(e) => return Err(e),
            }
        }
    }

    /// Reads on until the answer says something.
    fn read(&mut self, disk: &mut Mount, buf: &mut [u8]) -> Result<Said, i64> {
        let feature = self.feature();
        let model = self.request().model;
        match &mut self.link {
            Link::None => Err(EIO),
            Link::Claude(tls) => {
                let event = self.answer.next(tls);
                // The request is over, one way or another: what it used
                // is known (an answer that broke off was still billed).
                if !matches!(event, Ok(Some(Event::Text | Event::Searching))) {
                    account::record(disk, feature, model, self.answer.usage());
                }
                Ok(match event.map_err(broken)? {
                    Some(Event::Text) => Said::Text(copy(buf, self.answer.text())),
                    Some(Event::Searching) => Said::Searching,
                    Some(Event::Failed) => Said::Failed(copy(buf, self.answer.text())),
                    Some(Event::Stop(stop)) => match stop {
                        Stop::ToolUse => Said::Tools,
                        Stop::EndTurn | Stop::Paused => Said::End(STOP_END),
                        Stop::MaxTokens => Said::End(STOP_MAX_TOKENS),
                        Stop::Refusal => Said::End(STOP_REFUSAL),
                        Stop::Other => Said::End(STOP_OTHER),
                    },
                    None => Said::End(STOP_OTHER),
                })
            }
            Link::Compatible(tls) => {
                let answer = chat();
                let event = answer.next(tls);
                if !matches!(event, Ok(Some(chatapi::Event::Text))) {
                    ask::record_compatible(disk, feature, &self.agent, answer.usage());
                }
                Ok(match event.map_err(broken)? {
                    Some(chatapi::Event::Text) => Said::Text(copy(buf, answer.text())),
                    Some(chatapi::Event::Failed) => Said::Failed(copy(buf, answer.text())),
                    Some(chatapi::Event::Stop(stop)) => match stop {
                        chatapi::Stop::ToolCalls => Said::Tools,
                        chatapi::Stop::End => Said::End(STOP_END),
                        chatapi::Stop::Length => Said::End(STOP_MAX_TOKENS),
                        chatapi::Stop::Filtered => Said::End(STOP_REFUSAL),
                        chatapi::Stop::Other => Said::End(STOP_OTHER),
                    },
                    None => Said::End(STOP_OTHER),
                })
            }
            Link::Local(answer) => {
                if let Some(code) = self.ended.take() {
                    return Ok(Said::End(code));
                }
                // One slice of work, a fraction of a second: while the
                // model still reads the question there is no text, and the
                // client gets an empty piece to stay responsive.
                let m = ask::local_models().ok_or(ENOENT)?;
                let p = m.next_of(*answer)?;
                let n = copy(buf, core::str::from_utf8(&m.buffer()[..p.text_len]).unwrap_or(""));
                if p.state == llm::STATE_IDLE {
                    println!("claude-d: another conversation with a local model took over");
                    return Err(EIO);
                }
                if p.finished() {
                    ask::record_local(disk, feature, &self.agent, self.prompt, p.tokens);
                    self.ended =
                        Some(if p.state == llm::STATE_DONE { STOP_END } else { STOP_MAX_TOKENS });
                }
                Ok(Said::Text(n))
            }
        }
    }

    /// Takes the calls of the answer that just ended, and adds the answer
    /// to the tool loop. Returns the length of the calls in `CALLS`.
    fn take_calls(&mut self) -> Result<usize, i64> {
        self.link = Link::None;
        self.rounds += 1;
        // SAFETY: one thread; CALLS belongs to the session.
        let calls = unsafe { &mut *core::ptr::addr_of_mut!(CALLS) };
        let too_large = || {
            println!("claude-d: the answer was too large to continue the tool loop");
            EIO
        };
        let (len, ok) = if self.agent.kind == Provider::Anthropic {
            let content = self.answer.content().ok_or_else(too_large)?;
            calls[..content.len()].copy_from_slice(content);
            let ok = push(&mut self.tail_len, b",{\"role\":\"assistant\",\"content\":")
                && push(&mut self.tail_len, content)
                && push(&mut self.tail_len, b"},{\"role\":\"user\",\"content\":[");
            (content.len(), ok)
        } else {
            let len = chat().content(calls).ok_or_else(too_large)?;
            (len, self.write(|w| chat().write_turn(w)))
        };
        if !ok {
            println!("claude-d: the tool loop is too long");
            return Err(EIO);
        }
        Ok(len)
    }

    /// Adds to the tool loop what `f` writes.
    fn write(&mut self, f: impl FnOnce(&mut json::Writer)) -> bool {
        let mut w = json::Writer::new(&mut tail()[self.tail_len..]);
        f(&mut w);
        let (len, overflow) = (w.len, w.overflow);
        if !overflow {
            self.tail_len += len;
        }
        !overflow
    }

    /// Adds a tool's result to the tool loop.
    pub fn push_result(&mut self, first: bool, id: &[u8], text: &str, error: bool) -> bool {
        if self.agent.kind != Provider::Anthropic {
            return self.write(|w| chatapi::write_result(id, text, error, w));
        }
        self.write(|w| {
            if !first {
                w.raw(",");
            }
            w.raw("{\"type\":\"tool_result\",\"tool_use_id\":");
            w.bytes(id);
            w.raw(",\"content\":");
            w.string(if text.is_empty() { "(no output)" } else { text });
            if error {
                w.raw(",\"is_error\":true");
            }
            w.raw("}");
        })
    }
}

fn broken(e: Error) -> i64 {
    println!("claude-d: answer broken off: {e}");
    tls_error(e)
}

/// The answer stream of an OpenAI-compatible service.
fn chat() -> &'static mut chatapi::Answer {
    // SAFETY: one thread; the session and the jobs of `ask` never read
    // from a service at the same time, and each use lasts one call.
    unsafe { &mut *core::ptr::addr_of_mut!(ask::CHAT) }
}

/// Writes the paths of an action into the client's buffer.
fn put_paths(buf: &mut [u8], plan: &Plan) -> usize {
    let (a, b) = (plan.a.as_str().as_bytes(), plan.b.as_str().as_bytes());
    let mut n = a.len().min(buf.len());
    buf[..n].copy_from_slice(&a[..n]);
    if !b.is_empty() && n + 1 + b.len() <= buf.len() {
        buf[n] = 0;
        buf[n + 1..n + 1 + b.len()].copy_from_slice(b);
        n += 1 + b.len();
    }
    n
}

/// Writes the paths of an action to confirm, always both, then the outside
/// text it may come from (`Origins::write`).
fn put_question(buf: &mut [u8], plan: &Plan, origins: &Origins) -> usize {
    let mut out = Out { buf, len: 0 };
    let _ = write!(out, "{}\0{}\0", Plain(plan.a.as_str()), Plain(plan.b.as_str()));
    let _ = origins.write(&mut out);
    out.len
}

/// Origins as the activity log words them.
struct Logged<'a>(&'a Origins);

impl core::fmt::Display for Logged<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        self.0.log(f)
    }
}

pub const ACTION_NAMES: [&str; 22] = [
    "?",
    "list",
    "read",
    "create folder",
    "write",
    "replace",
    "move",
    "delete",
    "open app",
    "list windows",
    "focus window",
    "system events",
    "system health",
    "security status",
    "network devices",
    "name device",
    "backup status",
    "local model",
    "play music",
    "music",
    "list music",
    "missing functions",
];

/// The word of the activity log for an action the user said no to.
pub const NOT_ALLOWED: &str = "not allowed by the user";

/// The word for an action that ran.
pub fn ran(ok: bool) -> &'static str {
    if ok { "done" } else { "failed" }
}

/// Appends a line to the activity log on the disk.
pub fn log_action(disk: &mut Mount, plan: &Plan, origins: &Origins, outcome: &str) {
    let t = time::local(syscall::time_zone(), syscall::time_now_ms());
    let mut line = [0u8; 1024];
    let mut out = Out { buf: &mut line, len: 0 };
    let _ = write!(
        out,
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02} {} {}",
        t.year,
        t.month,
        t.day,
        t.hour,
        t.minute,
        t.second,
        ACTION_NAMES.get(plan.action as usize).unwrap_or(&"?"),
        Plain(plan.a.as_str())
    );
    if !plan.b.as_str().is_empty() {
        let _ = write!(out, " -> {}", Plain(plan.b.as_str()));
    }
    let _ = write!(out, " ({outcome}), origin: ");
    let _ = origins.log(&mut out);
    let _ = writeln!(out);
    let n = out.len;
    let file = match disk.open(LOG_PATH) {
        Ok(f) => Ok(f),
        Err(ENOENT) => disk.create(LOG_PATH, false),
        Err(e) => Err(e),
    };
    if let Ok(mut f) = file {
        let at = f.size;
        let _ = disk.write_all(&mut f, at, &line[..n]);
        disk.close(f);
    }
}

/// Fills `reply` with the next piece of the session's answer. Returns
/// false when the session is over.
#[allow(clippy::too_many_arguments)]
pub fn next_piece(
    s: &mut Session,
    disk: &mut Mount,
    shell: Option<Handle>,
    ctx: &Ctx,
    full_control: bool,
    buf: &mut [u8],
    reply: &mut Message,
) -> Result<bool, i64> {
    loop {
        match s.phase {
            Phase::Stream => match s.read(disk, buf)? {
                Said::Text(n) => {
                    reply.data[0] = PIECE_TEXT;
                    reply.data[1] = n as u64;
                    return Ok(true);
                }
                Said::Searching => {
                    s.searched = true;
                    reply.data[0] = PIECE_SEARCHING;
                    return Ok(true);
                }
                Said::Failed(n) => {
                    reply.data[0] = PIECE_ERROR;
                    reply.data[1] = n as u64;
                    return Ok(false);
                }
                Said::Tools => {
                    s.note_web();
                    let calls = s.take_calls()?;
                    s.phase = Phase::Tools { next: 0, calls, results: 0, confirm: Confirm::None };
                }
                Said::End(code) => {
                    s.note_web();
                    reply.data[0] = PIECE_DONE;
                    reply.data[1] = code;
                    println!("claude-d: answer finished ({code}, {} tool rounds)", s.rounds);
                    return Ok(false);
                }
            },
            Phase::Tools { next, calls, results, confirm } => {
                // SAFETY: one thread; CALLS belongs to the session.
                let content: &[u8] = unsafe { &(&*core::ptr::addr_of!(CALLS))[..calls] };
                let Some(call) = nth_call(content, next) else {
                    // Every call has its result: continue the answer.
                    if s.agent.kind == Provider::Anthropic && !push(&mut s.tail_len, b"]}") {
                        return Err(EIO);
                    }
                    if s.rounds >= MAX_ROUNDS {
                        println!("claude-d: stopped after {MAX_ROUNDS} tool rounds");
                        reply.data[0] = PIECE_DONE;
                        reply.data[1] = STOP_OTHER;
                        return Ok(false);
                    }
                    s.send(ctx)?;
                    continue;
                };
                if s.kind == Kind::Optimize {
                    // The client runs it and answers with TOOL_RESULT.
                    let (name, input) = (call.name, call.input);
                    let mut n = name.len().min(buf.len());
                    buf[..n].copy_from_slice(&name[..n]);
                    if n + 1 + input.len() <= buf.len() {
                        buf[n] = 0;
                        buf[n + 1..n + 1 + input.len()].copy_from_slice(input);
                        n += 1 + input.len();
                    }
                    s.phase = Phase::Tools { next, calls, results, confirm: Confirm::Waiting };
                    reply.data[0] = PIECE_TOOL;
                    reply.data[1] = n as u64;
                    println!(
                        "claude-d: optimization tool {}",
                        core::str::from_utf8(name).unwrap_or("?")
                    );
                    return Ok(true);
                }
                let first = results == 0;
                let advance = |s: &mut Session| {
                    s.phase = Phase::Tools {
                        next: next + 1,
                        calls,
                        results: results + 1,
                        confirm: Confirm::None,
                    };
                };
                let plan = match tools::plan(disk, &call) {
                    Ok(p) => p,
                    Err(why) => {
                        if !s.push_result(first, call.id, why, true) {
                            return Err(EIO);
                        }
                        advance(s);
                        continue;
                    }
                };
                let n = put_paths(buf, &plan);
                reply.data[1] = n as u64;
                reply.data[2] = plan.action;
                if s.must_ask(&plan, full_control) {
                    // What the user allowed is this action, not another one
                    // the same call became since (a file appeared there).
                    let confirm = match confirm {
                        Confirm::Allowed if s.asked != plan.action => Confirm::None,
                        c => c,
                    };
                    match confirm {
                        Confirm::None | Confirm::Waiting => {
                            s.phase =
                                Phase::Tools { next, calls, results, confirm: Confirm::Waiting };
                            s.asked = plan.action;
                            reply.data[0] = PIECE_CONFIRM;
                            reply.data[1] = put_question(buf, &plan, &s.origins) as u64;
                            if confirm == Confirm::None {
                                println!(
                                    "claude-d: asking the user to confirm {} (origin: {})",
                                    Plain(tools::journal_name(&plan)),
                                    Logged(&s.origins)
                                );
                            }
                            return Ok(true);
                        }
                        Confirm::Refused => {
                            log_action(disk, &plan, &s.origins, NOT_ALLOWED);
                            let text = "The user did not allow this action.";
                            if !s.push_result(first, call.id, text, true) {
                                return Err(EIO);
                            }
                            advance(s);
                            reply.data[0] = PIECE_ACTION;
                            reply.data[3] = 0;
                            return Ok(true);
                        }
                        Confirm::Allowed => {}
                    }
                }
                let mut done = None;
                if plan.action == ACTION_LOCAL_MODEL {
                    let state = match s.helper.as_mut() {
                        None => local::start(disk, &call, plan.a.as_str()).map(|w| {
                            s.helper = Some(w);
                            false
                        }),
                        Some(w) => local::step(w, disk)
                            .map_err(|_| "the local model stopped before it was done"),
                    };
                    if state == Ok(false) {
                        // Still at work: an empty piece keeps the client
                        // responsive.
                        reply.data = [0; 6];
                        reply.data[0] = PIECE_TEXT;
                        return Ok(true);
                    }
                    done = Some((s.helper.take(), state));
                }
                // SAFETY: one thread; RESULT is scratch for this call only.
                let scratch = unsafe { &mut *core::ptr::addr_of_mut!(RESULT) };
                let mut out = Out { buf: scratch, len: 0 };
                let ok = match done {
                    Some((Some(work), Ok(_))) => {
                        local::finish(&work, &mut out);
                        true
                    }
                    Some((_, state)) => {
                        let _ = out.write_str(state.err().unwrap_or(""));
                        false
                    }
                    None => tools::run(disk, shell, &call, &plan, &mut out),
                };
                let why = if tools::private(&plan) { "failed" } else { out.as_str() };
                println!(
                    "claude-d: tool {} {} ({})",
                    ACTION_NAMES.get(plan.action as usize).unwrap_or(&"?"),
                    Plain(tools::journal_name(&plan)),
                    if ok { "ok" } else { why }
                );
                if plan.effect != Effect::Reads {
                    log_action(disk, &plan, &s.origins, ran(ok));
                } else if ok {
                    note_result(&mut s.origins, &plan);
                }
                if !s.push_result(first, call.id, out.as_str(), !ok) {
                    return Err(EIO);
                }
                advance(s);
                // The paths again: running the tool used the client
                // buffer's neighbour, not the buffer itself, but keep it simple.
                let n = put_paths(buf, &plan);
                reply.data[0] = PIECE_ACTION;
                reply.data[1] = n as u64;
                reply.data[2] = plan.action;
                reply.data[3] = ok as u64;
                return Ok(true);
            }
        }
    }
}
