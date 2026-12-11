//! A client for the Claude Messages API (`POST /v1/messages` with
//! `stream: true`), over `foddi-tls`. It builds the request body and turns
//! the server-sent events of the answer into a few simple events: text,
//! "searching the web", stop and error. No heap.
//!
//! Earlier questions are sent as text only (no thinking or tool blocks):
//! the API accepts histories without thinking blocks. Within one question,
//! client tools run in a loop (ADR-0012): the answer keeps every content
//! block it streamed (thinking with its signature, text, tool calls, web
//! search results), rebuilt as JSON, so the next request can send the
//! assistant turn back exactly as it came.

#![no_std]

use foddi_json as json;
use foddi_tls::Error;
use foddi_tls::http::{Stream, Streaming};

/// The model FoddiOS uses.
pub const MODEL: &str = "claude-opus-5-5";
/// API version header.
pub const API_VERSION: &str = "2026-10-21";
/// Beta enabling the server-side fallback on a safety decline
/// (`fallbacks: "default"`).
pub const BETA: &str = "server-side-fallback-2026-07-01";

/// One turn of the conversation.
#[derive(Clone, Copy)]
pub struct Turn<'a> {
    pub from_user: bool,
    pub text: &'a str,
}

/// Writes the JSON body of a Messages request into `out`; `None` if it
/// does not fit. `tools` holds client tool definitions (JSON objects
/// separated by commas, or empty); `tail` holds more messages after the
/// turns (each starting with a comma): the assistant turns and tool
/// results of a tool loop.
pub fn build_request(
    turns: &[Turn],
    system: &str,
    web_search: bool,
    tools: &str,
    tail: &[u8],
    out: &mut [u8],
) -> Option<usize> {
    let mut w = json::Writer::new(out);
    w.raw("{\"model\":");
    w.string(MODEL);
    w.raw(",\"max_tokens\":16000,\"stream\":true,\"fallbacks\":\"default\",\"system\":");
    w.string(system);
    w.raw(",\"messages\":[");
    for (i, t) in turns.iter().enumerate() {
        if i > 0 {
            w.raw(",");
        }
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
    if web_search || !tools.is_empty() {
        w.raw(",\"tools\":[");
        if web_search {
            w.raw("{\"type\":\"web_search_20260318\",\"name\":\"web_search\",\"max_uses\":5}");
            if !tools.is_empty() {
                w.raw(",");
            }
        }
        w.raw(tools);
        w.raw("]");
    }
    w.raw("}");
    if w.overflow { None } else { Some(w.len) }
}

/// Why an answer ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stop {
    EndTurn,
    /// Cut at `max_tokens`.
    MaxTokens,
    /// Declined by Anthropic's safety systems.
    Refusal,
    /// The web search loop paused; the answer so far is complete text.
    Paused,
    /// Claude called client tools: run them and send the results.
    ToolUse,
    Other,
}

/// What the stream said next.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Event {
    /// Text of the answer, in `Answer::text()`.
    Text,
    /// Claude started a web search.
    Searching,
    Stop(Stop),
    /// The API reported an error; the message is in `Answer::text()`.
    Failed,
}

/// Reads an answer as server-sent events.
pub struct Answer {
    pub http: Streaming,
    line: [u8; LINE_SIZE],
    line_len: usize,
    /// The current line did not fit and is being skipped.
    skipping: bool,
    text: [u8; 4096],
    text_len: usize,
    raw: [u8; 1024],
    raw_start: usize,
    raw_end: usize,
    stopped: Option<Stop>,
    // The content blocks, rebuilt as a JSON array (see `content`).
    content: [u8; CONTENT_SIZE],
    content_len: usize,
    /// A block or event did not fit: the content cannot be sent back.
    content_lost: bool,
    /// The `content_block_start` object of the block being streamed.
    block: [u8; BLOCK_SIZE],
    block_len: usize,
    in_block: bool,
    /// What the deltas of the block added: text, thinking (both still
    /// JSON-escaped) or tool input (decoded JSON).
    acc: [u8; BLOCK_SIZE],
    acc_len: usize,
    acc_kind: Acc,
    sig: [u8; 8192],
    sig_len: usize,
    /// Citation objects, separated by commas.
    cites: [u8; 16384],
    cites_len: usize,
}

/// Longest server-sent event line kept (encrypted web search results can
/// be long).
pub const LINE_SIZE: usize = 96 * 1024;
/// Room for the content blocks of one answer.
pub const CONTENT_SIZE: usize = 160 * 1024;
const BLOCK_SIZE: usize = 96 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Acc {
    None,
    Text,
    Thinking,
    Input,
}

fn append(buf: &mut [u8], len: &mut usize, data: &[u8]) -> bool {
    if *len + data.len() > buf.len() {
        return false;
    }
    buf[*len..*len + data.len()].copy_from_slice(data);
    *len += data.len();
    true
}

/// The inside of a JSON string value (without its quotes, still escaped).
fn inner(v: &[u8]) -> Option<&[u8]> {
    (v.len() >= 2 && v[0] == b'"' && v[v.len() - 1] == b'"').then(|| &v[1..v.len() - 1])
}

impl Default for Answer {
    fn default() -> Answer {
        Answer::new()
    }
}

impl Answer {
    /// An answer with nothing in it yet. It is large (about 450 KiB): keep
    /// it in a static or on the heap, and reuse it with `start`.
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
            content: [0; CONTENT_SIZE],
            content_len: 0,
            content_lost: false,
            block: [0; BLOCK_SIZE],
            block_len: 0,
            in_block: false,
            acc: [0; BLOCK_SIZE],
            acc_len: 0,
            acc_kind: Acc::None,
            sig: [0; 8192],
            sig_len: 0,
            cites: [0; 16384],
            cites_len: 0,
        }
    }

    /// Sends the request and makes `self` its answer stream. Returns the
    /// HTTP status and error message (in `err`) when the API refuses it.
    pub fn start<S: Stream>(
        &mut self,
        s: &mut S,
        host: &str,
        key: &str,
        body: &[u8],
        err: &mut [u8],
    ) -> Result<Result<(), (u16, usize)>, Error> {
        let headers = [
            ("x-api-key", key),
            ("anthropic-version", API_VERSION),
            ("anthropic-beta", BETA),
            ("content-type", "application/json"),
            ("accept", "text/event-stream"),
        ];
        self.http = Streaming::start(s, "POST", host, "/v1/messages", &headers, body)?;
        self.line_len = 0;
        self.skipping = false;
        self.text_len = 0;
        self.raw_start = 0;
        self.raw_end = 0;
        self.stopped = None;
        self.content[0] = b'[';
        self.content_len = 1;
        self.content_lost = false;
        self.in_block = false;
        if self.http.status != 200 {
            let status = self.http.status;
            let n = error_message(self, s, err)?;
            return Ok(Err((status, n)));
        }
        Ok(Ok(()))
    }

    /// The text of the last `Text` or `Failed` event.
    pub fn text(&self) -> &str {
        core::str::from_utf8(&self.text[..self.text_len]).unwrap_or("")
    }

    /// The content blocks of the answer so far, as a JSON array, or `None`
    /// when some did not fit (the turn cannot be sent back).
    pub fn content(&mut self) -> Option<&[u8]> {
        if self.content_lost || self.in_block || self.content_len == CONTENT_SIZE {
            return None;
        }
        self.content[self.content_len] = b']';
        Some(&self.content[..self.content_len + 1])
    }

    /// Writes the finished block into the content: its start object, with
    /// the fields the deltas filled in.
    fn end_block(&mut self) {
        if !self.in_block {
            return;
        }
        self.in_block = false;
        if self.content_lost {
            return;
        }
        // Reserve one byte for the closing bracket of `content()`.
        let cap = CONTENT_SIZE - 1;
        let mut out = json::Writer::new(&mut self.content[..cap]);
        out.len = self.content_len;
        if out.len > 1 {
            out.raw(",");
        }
        out.raw("{");
        let (acc, kind) = (&self.acc[..self.acc_len], self.acc_kind);
        let sig = &self.sig[..self.sig_len];
        let cites = &self.cites[..self.cites_len];
        let mut seen = [false; 4];
        let mut first = true;
        let ok = json::members(&self.block[..self.block_len], |k, v| {
            if !first {
                out.raw(",");
            }
            first = false;
            out.raw("\"");
            out.bytes(k);
            out.raw("\":");
            match k {
                b"text" if kind == Acc::Text => {
                    seen[0] = true;
                    put_string(&mut out, acc);
                }
                b"thinking" if kind == Acc::Thinking => {
                    seen[1] = true;
                    put_string(&mut out, acc);
                }
                b"input" if kind == Acc::Input => {
                    seen[2] = true;
                    out.bytes(if acc.is_empty() { b"{}" } else { acc });
                }
                b"signature" if !sig.is_empty() => {
                    seen[3] = true;
                    put_string(&mut out, sig);
                }
                b"citations" if !cites.is_empty() => {
                    out.raw("[");
                    out.bytes(cites);
                    out.raw("]");
                }
                _ => out.bytes(v),
            }
        });
        // Fields the start object did not have.
        let missing: [(&str, bool, &[u8]); 3] = [
            ("text", kind == Acc::Text && !seen[0], acc),
            ("thinking", kind == Acc::Thinking && !seen[1], acc),
            ("signature", !sig.is_empty() && !seen[3], sig),
        ];
        for (name, add, val) in missing {
            if add {
                out.raw(",\"");
                out.raw(name);
                out.raw("\":");
                put_string(&mut out, val);
            }
        }
        out.raw("}");
        if !ok || out.overflow {
            self.content_lost = true;
        } else {
            self.content_len = out.len;
        }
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
                // Too long to keep: the answer can still be shown, but its
                // content cannot be sent back in a tool loop.
                self.skipping = true;
                self.content_lost = true;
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
        // Adds a delta to the block's accumulator (field by field, since
        // the event line is borrowed).
        macro_rules! add {
            ($kind:expr, $v:expr) => {{
                self.acc_kind = $kind;
                let ok = $v.is_some_and(|v: &[u8]| append(&mut self.acc, &mut self.acc_len, v));
                self.content_lost |= !ok;
            }};
        }
        loop {
            if !self.next_line(s)? {
                return Ok(self.stopped.take().map(Event::Stop));
            }
            let Some(data) = self.line[..self.line_len].strip_prefix(b"data:") else {
                continue;
            };
            let data = data.strip_prefix(b" ").unwrap_or(data);
            let kind = json::field(data, "type");
            if json::is(kind, "content_block_delta") {
                let Some(delta) = json::field(data, "delta") else { continue };
                let dtype = json::field(delta, "type");
                if json::is(dtype, "text_delta") {
                    let v = json::field(delta, "text").ok_or(Error::Protocol)?;
                    add!(Acc::Text, inner(v));
                    self.text_len = json::string(v, &mut self.text).ok_or(Error::Protocol)?;
                    return Ok(Some(Event::Text));
                } else if json::is(dtype, "thinking_delta") {
                    add!(Acc::Thinking, json::field(delta, "thinking").and_then(inner));
                } else if json::is(dtype, "signature_delta") {
                    let v = json::field(delta, "signature").and_then(inner);
                    let ok = v.is_some_and(|v| append(&mut self.sig, &mut self.sig_len, v));
                    self.content_lost |= !ok;
                } else if json::is(dtype, "input_json_delta") {
                    self.acc_kind = Acc::Input;
                    let v = json::field(delta, "partial_json");
                    let n = v.and_then(|v| json::string(v, &mut self.acc[self.acc_len..]));
                    match n {
                        Some(n) if self.acc_len + n < self.acc.len() => self.acc_len += n,
                        _ => self.content_lost = true,
                    }
                } else if json::is(dtype, "citations_delta") {
                    let c = json::field(delta, "citation");
                    let ok = c.is_some_and(|c| {
                        (self.cites_len == 0 || append(&mut self.cites, &mut self.cites_len, b","))
                            && append(&mut self.cites, &mut self.cites_len, c)
                    });
                    self.content_lost |= !ok;
                }
            } else if json::is(kind, "content_block_start") {
                let block = json::field(data, "content_block");
                self.acc_len = 0;
                self.acc_kind = Acc::None;
                self.sig_len = 0;
                self.cites_len = 0;
                self.block_len = 0;
                self.in_block = true;
                let ok = block.is_some_and(|b| append(&mut self.block, &mut self.block_len, b));
                self.content_lost |= !ok;
                if block.is_some_and(|b| {
                    json::is(json::field(b, "type"), "server_tool_use")
                        && json::is(json::field(b, "name"), "web_search")
                }) {
                    return Ok(Some(Event::Searching));
                }
            } else if json::is(kind, "content_block_stop") {
                self.end_block();
            } else if json::is(kind, "message_delta") {
                if let Some(reason) = json::path(data, &["delta", "stop_reason"]) {
                    self.stopped = Some(if json::is(Some(reason), "end_turn") {
                        Stop::EndTurn
                    } else if json::is(Some(reason), "max_tokens") {
                        Stop::MaxTokens
                    } else if json::is(Some(reason), "refusal") {
                        Stop::Refusal
                    } else if json::is(Some(reason), "pause_turn") {
                        Stop::Paused
                    } else if json::is(Some(reason), "tool_use") {
                        Stop::ToolUse
                    } else {
                        Stop::Other
                    });
                }
            } else if json::is(kind, "message_stop") {
                return Ok(Some(Event::Stop(self.stopped.take().unwrap_or(Stop::Other))));
            } else if json::is(kind, "error") {
                let msg = json::path(data, &["error", "message"]);
                self.text_len = msg.and_then(|m| json::string(m, &mut self.text)).unwrap_or(0);
                return Ok(Some(Event::Failed));
            }
        }
    }
}

/// Writes an already escaped JSON string body between quotes.
fn put_string(out: &mut json::Writer, escaped: &[u8]) {
    out.raw("\"");
    out.bytes(escaped);
    out.raw("\"");
}

/// Reads an error response body and copies its `error.message` into `out`.
fn error_message<S: Stream>(a: &mut Answer, s: &mut S, out: &mut [u8]) -> Result<usize, Error> {
    let mut body = [0u8; 2048];
    let mut len = 0;
    while len < body.len() {
        let n = a.http.read(s, &mut body[len..])?;
        if n == 0 {
            break;
        }
        len += n;
    }
    Ok(json::path(&body[..len], &["error", "message"])
        .and_then(|m| json::string(m, out))
        .unwrap_or(0))
}

/// Checks a key with `GET /v1/models` (costs no tokens). Returns the HTTP
/// status: 200 valid, 401 invalid.
pub fn check_key<S: Stream>(s: &mut S, host: &str, key: &str) -> Result<u16, Error> {
    let headers = [("x-api-key", key), ("anthropic-version", API_VERSION)];
    let mut http = Streaming::start(s, "GET", host, "/v1/models", &headers, &[])?;
    let mut sink = [0u8; 512];
    while http.read(s, &mut sink)? > 0 {}
    Ok(http.status)
}
