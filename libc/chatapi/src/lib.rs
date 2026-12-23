//! Client for services that speak the chat completions protocol first
//! published by OpenAI (`POST <path>/chat/completions`), which many other
//! services and local servers accept too: request building and answers
//! streamed as server-sent events. Written from the public API reference
//! (<https://developers.openai.com/api/docs/api-reference/chat/create>).
//!
//! Only what FoddiOS needs: text in, text out, function tools, and the
//! token counts of each answer for the usage ledger (ADR-0064).
//!
//! FoddiOS writes its tool definitions and reads tool calls in the form
//! of the Claude API (`foddi-claude`). This crate turns the definitions
//! into this protocol's, and the calls of an answer into the same content
//! blocks ([`Answer::content`]), so the code that runs the tools does not
//! depend on the service. The key travels in the
//! `Authorization: Bearer` header and nowhere else.
//!
//! [`server`] is the other side, for the local models' API.
#![cfg_attr(not(test), no_std)]

pub mod server;

use foddi_json as json;
use foddi_tls::Error;
use foddi_tls::http::{Stream, Streaming};

/// One turn of the conversation.
#[derive(Clone, Copy)]
pub struct Turn<'a> {
    pub from_user: bool,
    pub text: &'a str,
}

/// The name of the field that limits the answer's length.
///
/// OpenAI's current models take `max_completion_tokens` and refuse the
/// older `max_tokens`; most compatible services only know `max_tokens`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Limit {
    MaxTokens,
    MaxCompletionTokens,
}

/// What a request asks for, besides its messages.
#[derive(Clone, Copy)]
pub struct Request<'a> {
    pub model: &'a str,
    /// Instructions sent as the `system` message; empty for none.
    pub system: &'a str,
    /// The most tokens the answer may take.
    pub max_tokens: u32,
    pub limit: Limit,
    /// Tool definitions as the Claude API takes them (JSON objects with
    /// `name`, `description` and `input_schema`, separated by commas), or
    /// empty.
    pub tools: &'a str,
}

/// Writes the JSON body of a streamed chat completions request into
/// `out`; `None` if it does not fit. `tail` holds more messages after the
/// turns (each starting with a comma): the tool loop so far, written with
/// [`Answer::write_turn`] and [`write_result`].
pub fn build_request(req: &Request, turns: &[Turn], tail: &[u8], out: &mut [u8]) -> Option<usize> {
    let mut w = json::Writer::new(out);
    w.raw("{\"model\":");
    w.string(req.model);
    w.raw(match req.limit {
        Limit::MaxTokens => ",\"max_tokens\":",
        Limit::MaxCompletionTokens => ",\"max_completion_tokens\":",
    });
    let mut digits = [0u8; 10];
    let mut n = digits.len();
    let mut v = req.max_tokens.max(1);
    while v > 0 {
        n -= 1;
        digits[n] = b'0' + (v % 10) as u8;
        v /= 10;
    }
    w.bytes(&digits[n..]);
    // The last chunk of the stream then carries the token counts.
    w.raw(",\"stream\":true,\"stream_options\":{\"include_usage\":true},\"messages\":[");
    let mut first = true;
    if !req.system.is_empty() {
        w.raw("{\"role\":\"system\",\"content\":");
        w.string(req.system);
        w.raw("}");
        first = false;
    }
    for t in turns {
        if !first {
            w.raw(",");
        }
        first = false;
        w.raw(if t.from_user {
            "{\"role\":\"user\",\"content\":"
        } else {
            "{\"role\":\"assistant\",\"content\":"
        });
        w.string(t.text);
        w.raw("}");
    }
    w.bytes(tail);
    w.raw("]");
    if !req.tools.is_empty() {
        w.raw(",\"tools\":[");
        let mut rest = req.tools.as_bytes();
        let mut first = true;
        while let Some((tool, next)) = json::first(rest) {
            if !first {
                w.raw(",");
            }
            first = false;
            w.raw("{\"type\":\"function\",\"function\":{\"name\":");
            w.bytes(json::field(tool, "name")?);
            w.raw(",\"description\":");
            w.bytes(json::field(tool, "description")?);
            w.raw(",\"parameters\":");
            w.bytes(json::field(tool, "input_schema")?);
            w.raw("}}");
            rest = next.strip_prefix(b",").unwrap_or(next);
        }
        w.raw("]");
    }
    w.raw("}");
    if w.overflow { None } else { Some(w.len) }
}

/// Writes the message with a tool's result, starting with a comma, into
/// `out`. `id` is the call's id as JSON (with its quotes).
pub fn write_result(id: &[u8], text: &str, error: bool, out: &mut json::Writer) {
    out.raw(",{\"role\":\"tool\",\"tool_call_id\":");
    out.bytes(id);
    out.raw(",\"content\":");
    // The protocol has no error flag: the text says it.
    if error {
        out.raw("\"Error: ");
        let at = out.len;
        out.string(text);
        // Drop the opening quote of the string just written.
        out.remove(at);
    } else {
        out.string(if text.is_empty() { "(no output)" } else { text });
    }
    out.raw("}");
}

/// The tokens a request was billed for, as the service reports them.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Usage {
    /// Prompt tokens that were not read from the service's cache.
    pub input: u64,
    /// Prompt tokens read from the service's cache.
    pub cache_read: u64,
    pub output: u64,
    /// The service sent a `usage` object. Some compatible services never
    /// do: the caller then has no counts for the ledger.
    pub reported: bool,
}

/// A JSON number that is a plain count.
fn count(v: Option<&[u8]>) -> Option<u64> {
    let v = v?;
    if v.is_empty() || v.len() > 18 || !v.iter().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(v.iter().fold(0u64, |n, b| n * 10 + u64::from(b - b'0')))
}

impl Usage {
    fn read(usage: &[u8]) -> Usage {
        // `prompt_tokens` includes the cached ones.
        let prompt = count(json::field(usage, "prompt_tokens")).unwrap_or(0);
        let cached = count(json::path(usage, &["prompt_tokens_details", "cached_tokens"]))
            .unwrap_or(0)
            .min(prompt);
        Usage {
            input: prompt - cached,
            cache_read: cached,
            output: count(json::field(usage, "completion_tokens")).unwrap_or(0),
            reported: true,
        }
    }
}

/// Why an answer ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stop {
    /// The model finished (`stop`).
    End,
    /// Cut at the token limit (`length`).
    Length,
    /// The model calls tools ([`Answer::content`]).
    ToolCalls,
    /// Withheld by the service's content filter (`content_filter`).
    Filtered,
    Other,
}

/// What the stream said next.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Event {
    /// Text of the answer, in `Answer::text()`.
    Text,
    Stop(Stop),
    /// The service reported an error; the message is in `Answer::text()`.
    Failed,
}

/// Longest server-sent event line kept.
pub const LINE_SIZE: usize = 16 * 1024;
/// Room for the arguments of an answer's tool calls, together.
pub const ARGS_SIZE: usize = 40 * 1024;
/// Tool calls one answer may make.
pub const MAX_CALLS: usize = 16;
/// The answer's own text kept for the tool loop.
const SAID_SIZE: usize = 8 * 1024;

/// One tool call of the answer.
#[derive(Clone, Copy)]
struct ToolCall {
    /// The id and the name as JSON strings, with their quotes.
    id: [u8; 96],
    id_len: usize,
    name: [u8; 72],
    name_len: usize,
    /// The decoded arguments: `args[start..end]`.
    start: usize,
    end: usize,
}

const NO_CALL: ToolCall =
    ToolCall { id: [0; 96], id_len: 0, name: [0; 72], name_len: 0, start: 0, end: 0 };

/// Reads an answer as server-sent events.
pub struct Answer {
    pub http: Streaming,
    line: [u8; LINE_SIZE],
    line_len: usize,
    skipping: bool,
    text: [u8; 4096],
    text_len: usize,
    raw: [u8; 1024],
    raw_start: usize,
    raw_end: usize,
    stopped: Option<Stop>,
    usage: Usage,
    calls: [ToolCall; MAX_CALLS],
    call_count: usize,
    /// The arguments of every call, one after the other.
    args: [u8; ARGS_SIZE],
    args_len: usize,
    /// A call did not fit: the tool loop cannot go on.
    calls_lost: bool,
    /// The answer's text, to send back with its calls.
    said: [u8; SAID_SIZE],
    said_len: usize,
}

impl Default for Answer {
    fn default() -> Answer {
        Answer::new()
    }
}

impl Answer {
    /// An answer with nothing in it yet (about 80 KiB): keep it in a
    /// static and reuse it with `start`.
    pub const fn new() -> Answer {
        Answer {
            http: Streaming::new(),
            line: [0; LINE_SIZE],
            line_len: 0,
            skipping: false,
            text: [0; 4096],
            text_len: 0,
            raw: [0; 1024],
            raw_start: 0,
            raw_end: 0,
            stopped: None,
            usage: Usage { input: 0, cache_read: 0, output: 0, reported: false },
            calls: [NO_CALL; MAX_CALLS],
            call_count: 0,
            args: [0; ARGS_SIZE],
            args_len: 0,
            calls_lost: false,
            said: [0; SAID_SIZE],
            said_len: 0,
        }
    }

    /// Sends the request to `<path>/chat/completions` (`path` is the part
    /// before it, such as `/v1`) and makes `self` its answer stream.
    /// Returns the HTTP status and error message (in `err`) when the
    /// service refuses it. `auth` is the whole `Authorization` value
    /// (`Bearer <key>`), built by the caller so that the key is copied as
    /// little as possible; empty for a service without keys.
    pub fn start<S: Stream>(
        &mut self,
        s: &mut S,
        host: &str,
        path: &str,
        auth: &str,
        body: &[u8],
        err: &mut [u8],
    ) -> Result<Result<(), (u16, usize)>, Error> {
        let mut target = [0u8; 96];
        let target = join(&mut target, path.trim_end_matches('/'), "/chat/completions")
            .ok_or(Error::Unsupported)?;
        let all = [
            ("content-type", "application/json"),
            ("accept", "text/event-stream"),
            ("authorization", auth),
        ];
        let headers = if auth.is_empty() { &all[..2] } else { &all[..] };
        self.http = Streaming::start(s, "POST", host, target, headers, body)?;
        self.line_len = 0;
        self.skipping = false;
        self.text_len = 0;
        self.raw_start = 0;
        self.raw_end = 0;
        self.stopped = None;
        self.usage = Usage::default();
        self.call_count = 0;
        self.args_len = 0;
        self.calls_lost = false;
        self.said_len = 0;
        if self.http.status != 200 {
            let status = self.http.status;
            let mut body = [0u8; 2048];
            let mut len = 0;
            while len < body.len() {
                let n = self.http.read(s, &mut body[len..])?;
                if n == 0 {
                    break;
                }
                len += n;
            }
            let n = json::path(&body[..len], &["error", "message"])
                .and_then(|m| json::string(m, err))
                .unwrap_or(0);
            return Ok(Err((status, n)));
        }
        Ok(Ok(()))
    }

    /// The tokens of the answer: complete once the stream stopped.
    pub fn usage(&self) -> Usage {
        self.usage
    }

    /// The text of the last `Text` or `Failed` event.
    pub fn text(&self) -> &str {
        core::str::from_utf8(&self.text[..self.text_len]).unwrap_or("")
    }

    /// The answer's tool calls as a JSON array of `tool_use` content
    /// blocks, the form the Claude API uses, or `None` when there are none
    /// or they did not fit.
    pub fn content(&self, out: &mut [u8]) -> Option<usize> {
        if self.calls_lost || self.call_count == 0 {
            return None;
        }
        let mut w = json::Writer::new(out);
        w.raw("[");
        for (i, c) in self.calls[..self.call_count].iter().enumerate() {
            if i > 0 {
                w.raw(",");
            }
            w.raw("{\"type\":\"tool_use\",\"id\":");
            w.bytes(&c.id[..c.id_len]);
            w.raw(",\"name\":");
            w.bytes(&c.name[..c.name_len]);
            w.raw(",\"input\":");
            let args = &self.args[c.start..c.end];
            // Arguments are written by the model: what is not one object
            // becomes an empty one, and the tool says what is missing.
            let object = json::first(args)
                .filter(|(v, rest)| rest.is_empty() && json::members(v, |_, _| {}));
            w.bytes(object.map_or(b"{}", |(v, _)| v));
            w.raw("}");
        }
        w.raw("]");
        (!w.overflow).then_some(w.len)
    }

    /// Writes the answer as the assistant message of the tool loop,
    /// starting with a comma: its text and its calls, as they came.
    pub fn write_turn(&self, out: &mut json::Writer) {
        out.raw(",{\"role\":\"assistant\",\"content\":");
        out.string(core::str::from_utf8(&self.said[..self.said_len]).unwrap_or(""));
        out.raw(",\"tool_calls\":[");
        for (i, c) in self.calls[..self.call_count].iter().enumerate() {
            if i > 0 {
                out.raw(",");
            }
            out.raw("{\"id\":");
            out.bytes(&c.id[..c.id_len]);
            out.raw(",\"type\":\"function\",\"function\":{\"name\":");
            out.bytes(&c.name[..c.name_len]);
            out.raw(",\"arguments\":");
            let args = core::str::from_utf8(&self.args[c.start..c.end]).unwrap_or("");
            out.string(if args.is_empty() { "{}" } else { args });
            out.raw("}}");
        }
        out.raw("]}");
    }

    fn next_line<S: Stream>(&mut self, s: &mut S) -> Result<bool, Error> {
        self.line_len = 0;
        self.skipping = false;
        loop {
            if self.raw_start == self.raw_end {
                self.raw_start = 0;
                self.raw_end = self.http.read(s, &mut self.raw)?;
                if self.raw_end == 0 {
                    return Ok(false);
                }
            }
            let b = self.raw[self.raw_start];
            self.raw_start += 1;
            if b == b'\n' {
                if self.line_len > 0 && self.line[self.line_len - 1] == b'\r' {
                    self.line_len -= 1;
                }
                if self.skipping {
                    self.line_len = 0;
                    self.skipping = false;
                    continue;
                }
                return Ok(true);
            }
            if self.line_len == self.line.len() {
                self.skipping = true;
                continue;
            }
            if !self.skipping {
                self.line[self.line_len] = b;
                self.line_len += 1;
            }
        }
    }

    /// The next event, or `None` at the end of the stream.
    pub fn next<S: Stream>(&mut self, s: &mut S) -> Result<Option<Event>, Error> {
        loop {
            if !self.next_line(s)? {
                return Ok(self.stopped.take().map(Event::Stop));
            }
            let Some(data) = self.line[..self.line_len].strip_prefix(b"data:") else {
                continue;
            };
            let data = data.strip_prefix(b" ").unwrap_or(data);
            if data == b"[DONE]" {
                return Ok(Some(Event::Stop(self.stopped.take().unwrap_or(Stop::Other))));
            }
            if let Some(e) = json::field(data, "error").filter(|e| e.first() == Some(&b'{')) {
                let msg = json::field(e, "message");
                self.text_len = msg.and_then(|m| json::string(m, &mut self.text)).unwrap_or(0);
                return Ok(Some(Event::Failed));
            }
            // The usage chunk has an empty `choices` array.
            if let Some(u) = json::field(data, "usage").filter(|u| u.first() == Some(&b'{')) {
                self.usage = Usage::read(u);
            }
            let mut choice: Option<&[u8]> = None;
            if let Some(choices) = json::field(data, "choices") {
                json::items(choices, |c| {
                    if choice.is_none() {
                        choice = Some(c);
                    }
                });
            }
            let Some(choice) = choice else { continue };
            if let Some(reason) = json::field(choice, "finish_reason") {
                let reason = Some(reason);
                if json::is(reason, "stop") {
                    self.stopped = Some(Stop::End);
                } else if json::is(reason, "length") {
                    self.stopped = Some(Stop::Length);
                } else if json::is(reason, "content_filter") {
                    self.stopped = Some(Stop::Filtered);
                } else if json::is(reason, "tool_calls") {
                    self.stopped = Some(Stop::ToolCalls);
                } else if reason != Some(b"null") {
                    self.stopped = Some(Stop::Other);
                }
            }
            if let Some(calls) = json::path(choice, &["delta", "tool_calls"]) {
                let mut into = Calls {
                    list: &mut self.calls,
                    count: &mut self.call_count,
                    args: &mut self.args,
                    args_len: &mut self.args_len,
                };
                let mut ok = true;
                if calls.first() == Some(&b'[') {
                    json::items(calls, |c| ok &= into.add(c).is_some());
                }
                self.calls_lost |= !ok;
            }
            // Some services end an answer that calls tools with "stop".
            if self.stopped == Some(Stop::End) && self.call_count > 0 {
                self.stopped = Some(Stop::ToolCalls);
            }
            let content = json::path(choice, &["delta", "content"]);
            if let Some(v) = content.filter(|v| v.first() == Some(&b'"') && v.len() > 2) {
                self.text_len = json::string(v, &mut self.text).ok_or(Error::Protocol)?;
                // Whole characters only: once a piece does not fit, no more.
                if self.said_len + self.text_len <= SAID_SIZE {
                    self.said[self.said_len..self.said_len + self.text_len]
                        .copy_from_slice(&self.text[..self.text_len]);
                    self.said_len += self.text_len;
                }
                return Ok(Some(Event::Text));
            }
        }
    }
}

/// Where the pieces of an answer's tool calls are gathered.
struct Calls<'a> {
    list: &'a mut [ToolCall; MAX_CALLS],
    count: &'a mut usize,
    args: &'a mut [u8; ARGS_SIZE],
    args_len: &'a mut usize,
}

impl Calls<'_> {
    /// Adds one element of `delta.tool_calls`: the first piece of a call
    /// carries its id and name, the next ones more of its arguments.
    /// `None` when it does not fit or comes out of order.
    fn add(&mut self, piece: &[u8]) -> Option<()> {
        let index = match json::field(piece, "index") {
            Some(v) => count(Some(v))? as usize,
            // Services that send whole calls may leave the index out.
            None => *self.count,
        };
        if index == *self.count {
            let c = self.list.get_mut(index)?;
            *c = NO_CALL;
            let id = json::field(piece, "id").filter(|v| v.first() == Some(&b'"'))?;
            let name = json::path(piece, &["function", "name"])
                .filter(|v| v.first() == Some(&b'"') && v.len() > 2)?;
            c.id.get_mut(..id.len())?.copy_from_slice(id);
            c.id_len = id.len();
            c.name.get_mut(..name.len())?.copy_from_slice(name);
            c.name_len = name.len();
            c.start = *self.args_len;
            c.end = c.start;
            *self.count += 1;
        } else if index + 1 != *self.count {
            return None;
        }
        let args = json::path(piece, &["function", "arguments"])
            .filter(|v| v.first() == Some(&b'"') && v.len() > 2);
        if let Some(v) = args {
            let room = &mut self.args[*self.args_len..];
            // The decoded text is never longer than its JSON form.
            if v.len() > room.len() {
                return None;
            }
            *self.args_len += json::string(v, room)?;
            self.list[index].end = *self.args_len;
        }
        Some(())
    }
}

/// `a` followed by `b`, in `buf`.
fn join<'a>(buf: &'a mut [u8], a: &str, b: &str) -> Option<&'a str> {
    let n = a.len() + b.len();
    if n > buf.len() {
        return None;
    }
    buf[..a.len()].copy_from_slice(a.as_bytes());
    buf[a.len()..n].copy_from_slice(b.as_bytes());
    core::str::from_utf8(&buf[..n]).ok()
}

/// Writes `Bearer <key>` into `buf`: the `Authorization` value.
pub fn bearer<'a>(buf: &'a mut [u8], key: &str) -> Option<&'a str> {
    join(buf, "Bearer ", key)
}

/// Checks a key with `GET <path>/models` (costs no tokens). Returns the
/// HTTP status: 200 valid, 401 invalid.
pub fn check_key<S: Stream>(s: &mut S, host: &str, path: &str, auth: &str) -> Result<u16, Error> {
    let mut target = [0u8; 96];
    let target =
        join(&mut target, path.trim_end_matches('/'), "/models").ok_or(Error::Unsupported)?;
    let all = [("authorization", auth)];
    let headers = if auth.is_empty() { &all[..0] } else { &all[..] };
    let mut http = Streaming::start(s, "GET", host, target, headers, &[])?;
    let mut sink = [0u8; 512];
    while http.read(s, &mut sink)? > 0 {}
    Ok(http.status)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A canned HTTP exchange: keeps what the client sent, answers `reply`.
    struct Canned {
        sent: Vec<u8>,
        reply: Vec<u8>,
        at: usize,
    }

    impl Stream for Canned {
        fn write_all(&mut self, data: &[u8]) -> Result<(), Error> {
            self.sent.extend_from_slice(data);
            Ok(())
        }
        fn read(&mut self, out: &mut [u8]) -> Result<usize, Error> {
            // Small reads, to cross event lines.
            let n = out.len().min(7).min(self.reply.len() - self.at);
            out[..n].copy_from_slice(&self.reply[self.at..self.at + n]);
            self.at += n;
            Ok(n)
        }
    }

    fn canned(status: &str, kind: &str, body: &str) -> Canned {
        let reply = format!(
            "HTTP/1.1 {status}\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        Canned { sent: Vec::new(), reply: reply.into_bytes(), at: 0 }
    }

    /// A key made for this run: no key is ever written in the repository.
    fn made_up_key() -> String {
        let t =
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        format!("made-up-{t:x}-{}", std::process::id())
    }

    #[test]
    fn request_body() {
        let req = Request {
            model: "some-model",
            system: "Be \"brief\".",
            max_tokens: 2048,
            limit: Limit::MaxTokens,
            tools: "",
        };
        let turns = [
            Turn { from_user: true, text: "Ciao" },
            Turn { from_user: false, text: "Salve" },
            Turn { from_user: true, text: "Riga 1\nRiga 2" },
        ];
        let mut out = [0u8; 512];
        let n = build_request(&req, &turns, &[], &mut out).unwrap();
        assert_eq!(
            core::str::from_utf8(&out[..n]).unwrap(),
            "{\"model\":\"some-model\",\"max_tokens\":2048,\"stream\":true,\
             \"stream_options\":{\"include_usage\":true},\"messages\":[\
             {\"role\":\"system\",\"content\":\"Be \\\"brief\\\".\"},\
             {\"role\":\"user\",\"content\":\"Ciao\"},\
             {\"role\":\"assistant\",\"content\":\"Salve\"},\
             {\"role\":\"user\",\"content\":\"Riga 1\\nRiga 2\"}]}"
        );
        let req = Request { system: "", limit: Limit::MaxCompletionTokens, ..req };
        let n = build_request(&req, &turns[..1], &[], &mut out).unwrap();
        let body = core::str::from_utf8(&out[..n]).unwrap();
        assert!(body.contains("\"max_completion_tokens\":2048"));
        assert!(body.contains("\"messages\":[{\"role\":\"user\""));
        assert!(build_request(&req, &turns, &[], &mut [0u8; 40]).is_none());
    }

    #[test]
    fn streamed_answer_and_usage() {
        let body = concat!(
            ": keep-alive\n\n",
            "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"\"},\"finish_reason\":null}],\"usage\":null}\n\n",
            "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Buon\"},\"finish_reason\":null}]}\n\n",
            "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"giorno \\u00e8\"},\"finish_reason\":null}]}\r\n\r\n",
            "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
            "data: {\"id\":\"c1\",\"choices\":[],\"usage\":{\"prompt_tokens\":120,\"completion_tokens\":9,\"total_tokens\":129,\"prompt_tokens_details\":{\"cached_tokens\":100}}}\n\n",
            "data: [DONE]\n\n",
        );
        let mut s = canned("200 OK", "text/event-stream", body);
        let key = made_up_key();
        let mut auth = [0u8; 128];
        let auth = bearer(&mut auth, &key).unwrap();
        let mut a = Answer::new();
        let mut err = [0u8; 128];
        let started = a.start(&mut s, "api.example.test", "/v1/", auth, b"{}", &mut err).unwrap();
        assert_eq!(started, Ok(()));
        let sent = String::from_utf8(s.sent.clone()).unwrap();
        assert!(sent.starts_with("POST /v1/chat/completions HTTP/1.1\r\n"), "{sent}");
        assert!(sent.to_ascii_lowercase().contains(&format!("authorization: bearer {key}")));
        let mut text = String::new();
        let mut stop = None;
        while let Some(e) = a.next(&mut s).unwrap() {
            match e {
                Event::Text => text.push_str(a.text()),
                Event::Stop(why) => stop = Some(why),
                Event::Failed => panic!("failed: {}", a.text()),
            }
        }
        assert_eq!(text, "Buongiorno è");
        assert_eq!(stop, Some(Stop::End));
        assert_eq!(a.usage(), Usage { input: 20, cache_read: 100, output: 9, reported: true });
    }

    #[test]
    fn no_usage_and_cut_answer() {
        // A service that sends no usage and closes without [DONE].
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"Uno\"},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":null},\"finish_reason\":\"length\"}]}\n\n",
        );
        let mut s = canned("200 OK", "text/event-stream", body);
        let mut a = Answer::new();
        let mut err = [0u8; 64];
        assert_eq!(a.start(&mut s, "h.test", "", "", b"{}", &mut err).unwrap(), Ok(()));
        let sent = String::from_utf8(s.sent.clone()).unwrap();
        assert!(sent.starts_with("POST /chat/completions HTTP/1.1\r\n"));
        assert!(!sent.to_ascii_lowercase().contains("authorization"));
        assert_eq!(a.next(&mut s).unwrap(), Some(Event::Text));
        assert_eq!(a.text(), "Uno");
        assert_eq!(a.next(&mut s).unwrap(), Some(Event::Stop(Stop::Length)));
        assert_eq!(a.next(&mut s).unwrap(), None);
        assert!(!a.usage().reported);
    }

    #[test]
    fn refused_request_and_stream_error() {
        let mut s = canned(
            "401 Unauthorized",
            "application/json",
            "{\"error\":{\"message\":\"Incorrect API key provided.\",\"type\":\"invalid_request_error\"}}",
        );
        let mut a = Answer::new();
        let mut err = [0u8; 64];
        let r = a.start(&mut s, "h.test", "/v1", "Bearer x", b"{}", &mut err).unwrap();
        let (status, n) = r.unwrap_err();
        assert_eq!(status, 401);
        assert_eq!(&err[..n], b"Incorrect API key provided.");

        let body = "data: {\"error\":{\"message\":\"The server is overloaded.\"}}\n\n";
        let mut s = canned("200 OK", "text/event-stream", body);
        assert_eq!(a.start(&mut s, "h.test", "/v1", "", b"{}", &mut err).unwrap(), Ok(()));
        assert_eq!(a.next(&mut s).unwrap(), Some(Event::Failed));
        assert_eq!(a.text(), "The server is overloaded.");
    }

    #[test]
    fn key_check() {
        let mut s = canned("200 OK", "application/json", "{\"data\":[]}");
        assert_eq!(check_key(&mut s, "h.test", "/v1", "Bearer x").unwrap(), 200);
        assert!(String::from_utf8(s.sent).unwrap().starts_with("GET /v1/models HTTP/1.1\r\n"));
    }
    #[test]
    fn a_tool_loop() {
        let tools = concat!(
            r#"{"name":"list","description":"Lists [a] folder, \"all\" of it.","input_schema":{"type":"object","properties":{"path":{"type":"string"}}}},"#,
            r#"{"name":"now","description":"The time.","input_schema":{"type":"object","properties":{}}}"#
        );
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":\"Guardo.\"},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_a\",\"type\":\"function\",\"function\":{\"name\":\"list\",\"arguments\":\"\"}}]},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\\\"path\\\":\"}}]},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"a\\\\\\\"b\\\"}\"}}]},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":1,\"id\":\"call_b\",\"type\":\"function\",\"function\":{\"name\":\"now\",\"arguments\":\"oops\"}}]},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: [DONE]\n\n",
        );
        let mut s = canned("200 OK", "text/event-stream", body);
        let mut a = Box::new(Answer::new());
        let mut err = [0u8; 64];
        assert_eq!(a.start(&mut s, "h.test", "/v1", "", b"{}", &mut err).unwrap(), Ok(()));
        assert_eq!(a.next(&mut s).unwrap(), Some(Event::Text));
        assert_eq!(a.next(&mut s).unwrap(), Some(Event::Stop(Stop::ToolCalls)));
        let mut out = [0u8; 1024];
        let n = a.content(&mut out).unwrap();
        // Arguments that are not an object become an empty one.
        assert_eq!(
            core::str::from_utf8(&out[..n]).unwrap(),
            r#"[{"type":"tool_use","id":"call_a","name":"list","input":{"path":"a\"b"}},{"type":"tool_use","id":"call_b","name":"now","input":{}}]"#
        );
        // The next request sends the turn and the results back.
        let mut tail = [0u8; 1024];
        let mut w = json::Writer::new(&mut tail);
        a.write_turn(&mut w);
        write_result(b"\"call_a\"", "x \"y\"", false, &mut w);
        write_result(b"\"call_b\"", "no \"clock\"", true, &mut w);
        assert!(!w.overflow);
        let len = w.len;
        let req = Request { model: "m", system: "", max_tokens: 9, limit: Limit::MaxTokens, tools };
        let turns = [Turn { from_user: true, text: "Cosa c'è?" }];
        let mut out = [0u8; 2048];
        let n = build_request(&req, &turns, &tail[..len], &mut out).unwrap();
        let body = core::str::from_utf8(&out[..n]).unwrap();
        assert!(body.contains(concat!(
            r#",{"role":"assistant","content":"Guardo.","tool_calls":[{"id":"call_a","type":"function","function":{"name":"list","arguments":"{\"path\":\"a\\\"b\"}"}},"#,
            r#"{"id":"call_b","type":"function","function":{"name":"now","arguments":"oops"}}]},"#,
            r#"{"role":"tool","tool_call_id":"call_a","content":"x \"y\""},"#,
            r#"{"role":"tool","tool_call_id":"call_b","content":"Error: no \"clock\""}],"tools":[{"type":"function","function":{"name":"list","description":"Lists [a] folder, \"all\" of it.","parameters":{"type":"object","#,
        )), "{body}");
        assert!(body.ends_with(
            r#"{"type":"function","function":{"name":"now","description":"The time.","parameters":{"type":"object","properties":{}}}}]}"#
        ));
    }

    #[test]
    fn whole_calls_with_a_plain_stop_and_calls_out_of_order() {
        let body = "data: {\"choices\":[{\"delta\":{\"content\":null,\"tool_calls\":[{\"id\":\"1\",\"function\":{\"name\":\"now\",\"arguments\":\"{}\"}}]},\"finish_reason\":\"stop\"}]}\n\n";
        let mut s = canned("200 OK", "text/event-stream", body);
        let mut a = Box::new(Answer::new());
        let mut err = [0u8; 64];
        a.start(&mut s, "h.test", "/v1", "", b"{}", &mut err).unwrap().unwrap();
        assert_eq!(a.next(&mut s).unwrap(), Some(Event::Stop(Stop::ToolCalls)));
        assert!(a.content(&mut [0u8; 128]).is_some());

        let body = "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":3,\"id\":\"1\",\"function\":{\"name\":\"now\",\"arguments\":\"{}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n";
        let mut s = canned("200 OK", "text/event-stream", body);
        a.start(&mut s, "h.test", "/v1", "", b"{}", &mut err).unwrap().unwrap();
        assert_eq!(a.next(&mut s).unwrap(), Some(Event::Stop(Stop::ToolCalls)));
        assert!(a.content(&mut [0u8; 128]).is_none());
    }
}
