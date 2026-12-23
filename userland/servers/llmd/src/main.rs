//! `llmd`: the local model service (ADR-0055).
//!
//! It lists the GGUF files in `FoddiOS/models` on the disk, loads one into
//! memory with the `foddi-llm` engine, and writes answers to
//! conversations on the CPU, in slices of a fraction of a second so its
//! clients stay responsive (protocol in `libfoddi::llm`). Prompts and
//! answers never leave the machine.
//!
//! The key/value cache of the previous answer is kept: when the next
//! conversation starts with the same tokens (the usual case in a chat,
//! where each turn repeats the earlier ones), only the new tokens are read.
//!
//! It also downloads models the user picks from the catalog
//! (`download.rs`): over HTTPS, resumable, kept only when the SHA-256
//! matches.
//!
//! Capabilities: 0 = vfs (SEND), 1 = its endpoint (RECV), 2 = netd (client
//! badge).

#![no_std]
#![no_main]

extern crate alloc;

mod download;

use alloc::string::String;
use alloc::vec::Vec;
use foddi_llm::TextStream;
use foddi_llm::chat::{Format, Message as ChatMessage, Role};
use foddi_llm::gguf::Gguf;
use foddi_llm::model::{Model, State};
use foddi_llm::sample::{Sampler, Settings};
use foddi_llm::tokenizer::Tokenizer;
use libfoddi::fs::{Clients, Mount};
use libfoddi::ipc::{self, Handle, Message, NO_CAP};
use libfoddi::llm::*;
use libfoddi::println;
use libfoddi::syscall::{self, EAGAIN, EINVAL, ENOENT, ENOMEM, EPERM};

libfoddi::entry!(main);
libfoddi::heap!();

const VFS: Handle = 0;
const ENDPOINT: Handle = 1;
const DISK_BUF: u64 = 0x1000_0000;
const CLIENTS_BASE: u64 = 0x2000_0000;
pub(crate) const MODELS_DIR: &str = "FoddiOS/models";
/// The longest context kept (tokens); less if the model was trained with
/// less.
const MAX_CTX: usize = 4096;
/// Holds `on` while the API for other programs (`llmapi`) is on.
const API_FILE: &str = "FoddiOS/llm-api";
/// How long one `LLM_NEXT` may work.
const SLICE_MS: u64 = 150;

/// A loaded model. `model` borrows `data`; the fields are dropped in
/// order, so the model goes before the bytes it points into.
struct Loaded {
    model: Model<'static>,
    state: State,
    tok: Tokenizer,
    format: Format,
    stops: Vec<u32>,
    name: String,
    /// The reply to `LLM_LOAD`.
    info: Message,
    /// Tokens whose keys and values are in the cache, in order.
    cached: Vec<u32>,
    _data: Vec<u8>,
}

/// The answer being written.
struct Answer {
    prompt: Vec<u32>,
    /// Prompt tokens read so far (including the cached ones).
    done: usize,
    out: Vec<u32>,
    max: usize,
    sampler: Sampler,
    text: TextStream,
    state: u64,
    writing_ms: u64,
    /// Its number, which `LLM_NEXT` and `LLM_STOP` give.
    id: u64,
    background: bool,
}

struct Llmd {
    disk: Option<Mount>,
    loaded: Option<Loaded>,
    answer: Option<Answer>,
    download: Option<download::Download>,
    /// Answers started since the service runs.
    answers: u64,
    /// Until when (uptime in ms) the user's conversation keeps background
    /// work away.
    user_until: u64,
    /// The model each client (badge) loaded last: its conversations go to
    /// that one, also when another client loaded a different one since.
    chosen: Vec<(u64, String)>,
    /// The switch of the API for other programs, once read.
    api: Option<bool>,
}

fn model_path(name: &str) -> Option<String> {
    let ok = !name.is_empty()
        && name.len() <= 200
        && name.ends_with(".gguf")
        && !name.contains('/')
        && !name.contains('\\')
        && !name.starts_with('.');
    ok.then(|| alloc::format!("{MODELS_DIR}/{name}"))
}

impl Llmd {
    fn disk(&mut self) -> Result<&mut Mount, i64> {
        if self.disk.is_none() {
            self.disk = Mount::connect(VFS, "disk", DISK_BUF).ok();
        }
        self.disk.as_mut().ok_or(ENOENT)
    }

    fn api(&mut self) -> bool {
        if let Some(on) = self.api {
            return on;
        }
        let Ok(disk) = self.disk() else { return false };
        let mut text = [0u8; 8];
        let on = disk.read_file(API_FILE, &mut text).is_ok_and(|n| text[..n].trim_ascii() == b"on");
        self.api = Some(on);
        on
    }

    fn set_api(&mut self, on: bool) -> Result<(), i64> {
        self.disk()?.save(API_FILE, if on { b"on\n" } else { b"off\n" })?;
        self.api = Some(on);
        println!("llmd: API for other programs turned {}", if on { "on" } else { "off" });
        Ok(())
    }

    fn list(&mut self, buf: &mut [u8]) -> Result<(u64, u64), i64> {
        let disk = self.disk()?;
        let Ok(dir) = disk.open(MODELS_DIR) else { return Ok((0, 0)) };
        let (mut count, mut at) = (0u64, 0usize);
        let mut i = 0;
        while let Ok(Some(e)) = disk.read_dir(&dir, i) {
            i += 1;
            let name = e.name();
            if e.is_dir || !name.to_ascii_lowercase().ends_with(".gguf") {
                continue;
            }
            let line = alloc::format!("{name}\t{}\n", e.size);
            if at + line.len() > buf.len() {
                break;
            }
            buf[at..at + line.len()].copy_from_slice(line.as_bytes());
            at += line.len();
            count += 1;
        }
        disk.close(dir);
        Ok((count, at as u64))
    }

    /// The user comes first: background work is refused while the user is
    /// in a conversation, and the user's requests mark one.
    fn turn(&mut self, background: bool) -> Result<(), i64> {
        let now = syscall::uptime_ms();
        if !background {
            self.user_until = now + BUSY_MS;
        } else if now < self.user_until {
            return Err(EAGAIN);
        }
        Ok(())
    }

    fn load(&mut self, name: &str) -> Result<Message, i64> {
        let path = model_path(name).ok_or(EINVAL)?;
        if let Some(l) = self.loaded.as_ref().filter(|l| l.name == name) {
            return Ok(l.info);
        }
        let start = syscall::uptime_ms();
        // Free the old model first: two may not fit in memory.
        self.answer = None;
        self.loaded = None;
        let disk = self.disk()?;
        let file = disk.open(&path).map_err(|_| ENOENT)?;
        let size = file.size as usize;
        let mut data: Vec<u8> = Vec::new();
        if data.try_reserve_exact(size).is_err() {
            disk.close(file);
            println!("llmd: not enough memory for {name} ({size} bytes)");
            return Err(ENOMEM);
        }
        data.resize(size, 0);
        let mut at = 0;
        while at < size {
            match disk.read(&file, at as u64, &mut data[at..]) {
                Ok(0) | Err(_) => break,
                Ok(n) => at += n,
            }
        }
        disk.close(file);
        if at != size {
            return Err(EINVAL);
        }
        // SAFETY: the bytes live in `data`'s heap block, which is moved into
        // the same `Loaded` as the model and never changed or freed before
        // it: `Loaded` drops `model` before `_data`, and moving a Vec does
        // not move its block.
        let bytes: &'static [u8] =
            unsafe { core::slice::from_raw_parts(data.as_ptr(), data.len()) };
        let file = Gguf::parse(bytes).map_err(|e| {
            println!("llmd: {name}: not a GGUF file I can read ({e:?})");
            EINVAL
        })?;
        let tok = Tokenizer::load(&file).map_err(|e| {
            println!("llmd: {name}: tokenizer ({e:?})");
            EINVAL
        })?;
        let model = Model::load(&file).map_err(|e| {
            println!("llmd: {name}: model ({e:?})");
            if e == foddi_llm::model::Error::Memory { ENOMEM } else { EINVAL }
        })?;
        let format = Format::detect(file.get_str("tokenizer.chat_template"));
        let stops = format.stop_tokens(&tok);
        let c = model.config.clone();
        let ctx = c.train_ctx.clamp(64, MAX_CTX);
        let state = State::new(&model, ctx).map_err(|_| ENOMEM)?;
        let params: u64 = file.tensors.iter().map(|t| t.elements()).sum();
        let ms = syscall::uptime_ms() - start;
        println!(
            "llmd: loaded {name}: {} layers, {} wide, {} tokens, context {ctx}, {:?} chat, {ms} ms, {}",
            c.layers,
            c.dim,
            c.vocab,
            format,
            foddi_llm::kernels::level().name()
        );
        let mut reply = Message::new(0);
        reply.data =
            [c.layers as u64, c.dim as u64, c.vocab as u64, ctx as u64, ms, params / 1_000_000];
        self.loaded = Some(Loaded {
            model,
            state,
            tok,
            format,
            stops,
            name: name.into(),
            info: reply,
            cached: Vec::new(),
            _data: data,
        });
        Ok(reply)
    }

    fn chat(&mut self, conv: &[u8], msg: &Message) -> Result<Message, i64> {
        let l = self.loaded.as_mut().ok_or(ENOENT)?;
        let mut msgs: Vec<ChatMessage> = Vec::new();
        let ok = records(conv, |role, text| {
            let role = match role {
                ROLE_SYSTEM => Role::System,
                ROLE_ASSISTANT => Role::Assistant,
                _ => Role::User,
            };
            msgs.push(ChatMessage { role, text });
        });
        if !ok || msgs.is_empty() {
            return Err(EINVAL);
        }
        let prompt = l.tok.encode(&l.format.prompt(&msgs), true, true);
        if prompt.len() >= l.state.ctx {
            return Err(ENOMEM);
        }
        // Reuse the cached prefix, but always read the last prompt token
        // again so the scores for the first answer token are fresh.
        let same = l.cached.iter().zip(&prompt).take_while(|(a, b)| a == b).count();
        let reuse = same.min(prompt.len() - 1);
        l.cached.truncate(reuse);
        l.state.pos = reuse;
        let temperature = msg.data[1] as f32 / 1000.0;
        let settings = if temperature <= 0.0 {
            Settings::greedy()
        } else {
            Settings { temperature, ..Settings::default() }
        };
        let room = l.state.ctx - prompt.len();
        let max = if msg.data[2] == 0 { room } else { (msg.data[2] as usize).min(room) };
        let mut reply = Message::new(0);
        self.answers += 1;
        reply.data[0] = prompt.len() as u64;
        reply.data[1] = reuse as u64;
        reply.data[2] = self.answers;
        self.answer = Some(Answer {
            prompt,
            done: reuse,
            out: Vec::new(),
            max,
            sampler: Sampler::new(settings, msg.data[3]),
            text: TextStream::new(),
            state: STATE_PROMPT,
            writing_ms: 0,
            id: self.answers,
            background: msg.data[4] == 1,
        });
        Ok(reply)
    }

    fn next(&mut self, id: u64, buf: &mut [u8]) -> Result<Message, i64> {
        let mut reply = Message::new(0);
        let answer = self.answer.as_mut().filter(|a| a.id == id);
        let (Some(l), Some(a)) = (self.loaded.as_mut(), answer) else {
            reply.data[1] = STATE_IDLE;
            return Ok(reply);
        };
        let start = syscall::uptime_ms();
        if !a.background {
            self.user_until = start + BUSY_MS;
        }
        let mut text = String::new();
        while a.state < STATE_DONE
            && syscall::uptime_ms() - start < SLICE_MS
            && text.len() + 64 < buf.len()
        {
            if a.done < a.prompt.len() {
                let t = a.prompt[a.done];
                let last = a.done + 1 == a.prompt.len();
                let ok = if last {
                    l.model.forward(&mut l.state, t)
                } else {
                    l.model.feed(&mut l.state, t)
                };
                if !ok {
                    a.state = STATE_FULL;
                    break;
                }
                l.cached.push(t);
                a.done += 1;
                if a.done == a.prompt.len() {
                    a.state = STATE_WRITING;
                }
                continue;
            }
            a.state = STATE_WRITING;
            let t0 = syscall::uptime_ms();
            let t = a.sampler.sample(&mut l.state.logits, &l.cached);
            if l.stops.contains(&t) {
                a.state = STATE_DONE;
                text.push_str(&a.text.finish());
                break;
            }
            a.out.push(t);
            let mut bytes = Vec::new();
            l.tok.piece(t, &mut bytes);
            text.push_str(&a.text.push(&bytes));
            if a.out.len() >= a.max {
                a.state = STATE_LIMIT;
                text.push_str(&a.text.finish());
                break;
            }
            if !l.model.forward(&mut l.state, t) {
                a.state = STATE_FULL;
                text.push_str(&a.text.finish());
                break;
            }
            l.cached.push(t);
            a.writing_ms += syscall::uptime_ms() - t0;
        }
        let n = text.len().min(buf.len());
        buf[..n].copy_from_slice(&text.as_bytes()[..n]);
        reply.data = [
            n as u64,
            a.state,
            a.done as u64,
            a.prompt.len() as u64,
            a.out.len() as u64,
            a.writing_ms,
        ];
        if a.state >= STATE_DONE {
            println!(
                "llmd: answer finished ({} prompt tokens, {} written in {} ms, state {})",
                a.prompt.len(),
                a.out.len(),
                a.writing_ms,
                a.state
            );
            self.answer = None;
        }
        Ok(reply)
    }
}

fn main() -> i32 {
    let mut d = Llmd {
        disk: None,
        loaded: None,
        answer: None,
        download: None,
        answers: 0,
        user_until: 0,
        chosen: Vec::new(),
        api: None,
    };
    let mut clients = Clients::new(CLIENTS_BASE);
    println!("llmd: ready, models in {MODELS_DIR}");
    let mut msg = Message::new(0);
    loop {
        let Ok((token, badge)) = ipc::recv_badged(ENDPOINT, &mut msg) else { return 1 };
        let result: Result<Message, i64> = (|| {
            if msg.label == LLM_ATTACH {
                if msg.cap == NO_CAP {
                    return Err(EINVAL);
                }
                clients.attach(badge, msg.cap as Handle)?;
                return Ok(Message::new(0));
            }
            let buf = clients.buffer(badge).ok_or(EINVAL)?;
            match msg.label {
                LLM_MODELS => {
                    let (count, len) = d.list(buf)?;
                    let mut r = Message::new(0);
                    r.data[0] = count;
                    r.data[1] = len;
                    Ok(r)
                }
                LLM_LOAD => {
                    let len = (msg.data[0] as usize).min(buf.len());
                    let name = core::str::from_utf8(&buf[..len]).map_err(|_| EINVAL)?;
                    let name = String::from(name);
                    d.turn(msg.data[1] == 1)?;
                    let info = d.load(&name)?;
                    d.chosen.retain(|c| c.0 != badge);
                    d.chosen.push((badge, name));
                    Ok(info)
                }
                LLM_CHAT => {
                    let len = (msg.data[0] as usize).min(buf.len());
                    let conv: Vec<u8> = buf[..len].to_vec();
                    d.turn(msg.data[4] == 1)?;
                    if let Some((_, name)) = d.chosen.iter().find(|c| c.0 == badge) {
                        let name = name.clone();
                        d.load(&name)?;
                    }
                    d.chat(&conv, &msg)
                }
                LLM_NEXT => d.next(msg.data[0], buf),
                LLM_STOP => {
                    if d.answer.as_ref().is_some_and(|a| a.id == msg.data[0]) {
                        d.answer = None;
                    }
                    Ok(Message::new(0))
                }
                LLM_DOWNLOAD => {
                    let len = (msg.data[0] as usize).min(buf.len());
                    let text = core::str::from_utf8(&buf[..len]).map_err(|_| EINVAL)?;
                    let mut lines = text.lines();
                    let (Some(url), Some(sha), Some(size), Some(name)) =
                        (lines.next(), lines.next(), lines.next(), lines.next())
                    else {
                        return Err(EINVAL);
                    };
                    let size: u64 = size.trim().parse().map_err(|_| EINVAL)?;
                    let name = String::from(name.trim());
                    model_path(&name).ok_or(EINVAL)?;
                    let (url, sha) = (String::from(url), String::from(sha));
                    // One download at a time: the old one ends first (it
                    // holds the TLS buffers).
                    if let Some(old) = d.download.take() {
                        old.cancel(d.disk()?);
                    }
                    let job = download::Download::start(d.disk()?, &url, &sha, size, &name)?;
                    d.download = Some(job);
                    Ok(Message::new(0))
                }
                LLM_DOWNLOAD_NEXT => {
                    let mut r = Message::new(0);
                    let Some(mut job) = d.download.take() else {
                        r.data[2] = DOWNLOAD_NONE;
                        return Ok(r);
                    };
                    let outcome = job.step(d.disk()?, SLICE_MS);
                    let (code, err) = outcome.code();
                    r.data[..4].copy_from_slice(&[job.received, job.size, code, err]);
                    if outcome == download::Outcome::Running {
                        d.download = Some(job);
                    } else {
                        job.cancel(d.disk()?);
                    }
                    Ok(r)
                }
                LLM_DOWNLOAD_CANCEL => {
                    if let Some(job) = d.download.take() {
                        println!(
                            "llmd: download of {} stopped at {} bytes",
                            job.name, job.received
                        );
                        job.cancel(d.disk()?);
                    }
                    Ok(Message::new(0))
                }
                LLM_DELETE => {
                    let len = (msg.data[0] as usize).min(buf.len());
                    let name = String::from(core::str::from_utf8(&buf[..len]).map_err(|_| EINVAL)?);
                    let path = model_path(&name).ok_or(EINVAL)?;
                    if d.loaded.as_ref().is_some_and(|l| l.name == name) {
                        d.answer = None;
                        d.loaded = None;
                    }
                    if d.download.as_ref().is_some_and(|j| j.name == name)
                        && let Some(job) = d.download.take()
                    {
                        job.cancel(d.disk()?);
                    }
                    let disk = d.disk()?;
                    let part = alloc::format!("{path}.part");
                    let a = disk.remove(&path);
                    let b = disk.remove(&part);
                    if a.is_err() && b.is_err() {
                        return Err(ENOENT);
                    }
                    println!("llmd: deleted {name}");
                    Ok(Message::new(0))
                }
                LLM_STATUS => {
                    let mut r = Message::new(0);
                    if let Some(l) = &d.loaded {
                        let n = l.name.len().min(buf.len());
                        buf[..n].copy_from_slice(&l.name.as_bytes()[..n]);
                        r.data[0] = n as u64;
                    }
                    Ok(r)
                }
                LLM_API => {
                    if msg.data[0] != 0 {
                        if badge != BADGE_APP {
                            return Err(EPERM);
                        }
                        d.set_api(msg.data[0] == 2)?;
                    }
                    let mut r = Message::new(0);
                    r.data[0] = d.api() as u64;
                    Ok(r)
                }
                _ => Err(EINVAL),
            }
        })();
        let reply = match result {
            Ok(r) => r,
            Err(e) => Message::new(e as u64),
        };
        let _ = ipc::reply(token, &reply);
    }
}
