//! A client for the Claude Messages API (`POST /v1/messages` with
//! `stream: true`), over `foddi-tls`. It builds the request body and turns
//! the server-sent events of the answer into a few simple events: text,
//! "searching the web", stop and error. No heap.
//!
//! The conversation is sent as text only (no earlier thinking or tool
//! blocks): the API accepts histories without thinking blocks, and the
//! assistant's earlier answers are kept as plain text.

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
/// does not fit.
pub fn build_request(
    turns: &[Turn],
    system: &str,
    web_search: bool,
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
    w.raw("]");
    if web_search {
        w.raw(",\"tools\":[{\"type\":\"web_search_20260318\",\"name\":\"web_search\",\"max_uses\":5}]");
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
    line: [u8; 16 * 1024],
    line_len: usize,
    /// The current line did not fit and is being skipped.
    skipping: bool,
    text: [u8; 4096],
    text_len: usize,
    raw: [u8; 1024],
    raw_start: usize,
    raw_end: usize,
    stopped: Option<Stop>,
}

impl Default for Answer {
    fn default() -> Answer {
        Answer::new()
    }
}

impl Answer {
    /// An answer with nothing in it yet. It is large (about 30 KiB): keep
    /// it in a static or on the heap, and reuse it with `start`.
    pub const fn new() -> Answer {
        Answer {
            http: Streaming::new(),
            line: [0; 16 * 1024],
            line_len: 0,
            skipping: false,
            text: [0; 4096],
            text_len: 0,
            raw: [0; 1024],
            raw_start: 0,
            raw_end: 0,
            stopped: None,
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
                // Too long (such as encrypted search results): not needed.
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
            let kind = json::field(data, "type");
            if json::is(kind, "content_block_delta") {
                if json::is(json::path(data, &["delta", "type"]), "text_delta") {
                    let v = json::path(data, &["delta", "text"]).ok_or(Error::Protocol)?;
                    self.text_len = json::string(v, &mut self.text).ok_or(Error::Protocol)?;
                    return Ok(Some(Event::Text));
                }
            } else if json::is(kind, "content_block_start") {
                let block = json::field(data, "content_block");
                if block.is_some_and(|b| {
                    json::is(json::field(b, "type"), "server_tool_use")
                        && json::is(json::field(b, "name"), "web_search")
                }) {
                    return Ok(Some(Event::Searching));
                }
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
