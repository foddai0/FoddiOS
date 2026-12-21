//! `llmapi`: the local models for other programs of this computer
//! (ADR-0055), over HTTP on `127.0.0.1:11435`:
//!
//! - `GET /v1/models`: the models in `FoddiOS/models`;
//! - `POST /v1/chat/completions`: an answer, whole or streamed, in the
//!   form many programs know from OpenAI's API (`foddi_chatapi::server`).
//!
//! Off until the user turns it on in the Models app; `llmd` keeps the
//! switch and makes the answers. Requests are served one at a time and
//! count as background work: while the user talks to a local model they
//! are answered with 503.
//!
//! The port is netd's loopback, which nothing on the network reaches. Web
//! pages could still try to reach it through the browser, so a request
//! with an `Origin` header, or whose `Host` is not this computer's own
//! name, is refused, and a body must be declared as JSON. The log says
//! that a request was served, never what was asked or answered.
//!
//! Capabilities: 0 = netd (client badge), 1 = llmd (client badge).

#![no_std]
#![no_main]

use foddi_chatapi::server::{self, Ask, Finish, From, Head, Refused};
use foddi_json as json;
use libfoddi::ipc::Handle;
use libfoddi::llm::{self, LocalModels};
use libfoddi::net::{MODELS_API_PORT, Net};
use libfoddi::println;
use libfoddi::syscall::{self, EAGAIN, EINVAL, ENODEV, ENOENT, ENOMEM, sleep_ms};

libfoddi::entry!(main);

const NETD: Handle = 0;
const LLMD: Handle = 1;
const NET_BUF: u64 = 0x1000_0000;
const LLMD_BUF: u64 = 0x2000_0000;

/// How often the switch is looked at.
const SWITCH_MS: u64 = 2000;
/// A request must arrive whole within this time.
const REQUEST_MS: u64 = 10_000;
/// A client that takes no bytes for this long is dropped.
const STALLED_MS: u64 = 30_000;
/// The largest request body: what `llmd`'s buffer can carry.
const BODY_MAX: usize = llm::BUF_SIZE;

/// The head and body of the request.
static mut REQUEST: [u8; foddi_http::MAX_HEAD + BODY_MAX] = [0; foddi_http::MAX_HEAD + BODY_MAX];
/// The text of a message while it is read.
static mut TEXT: [u8; BODY_MAX] = [0; BODY_MAX];
/// The text of an answer that is not streamed.
static mut ANSWER: [u8; 64 * 1024] = [0; 64 * 1024];
/// A response body or event (escaping makes text longer).
static mut OUT: [u8; 256 * 1024] = [0; 256 * 1024];

struct Buffers {
    request: &'static mut [u8],
    text: &'static mut [u8],
    answer: &'static mut [u8],
    out: &'static mut [u8],
}

struct Api {
    net: Net,
    llm: LocalModels,
    served: u64,
}

/// An error answer: status, error type, message, detail.
struct Failure(u16, &'static str, &'static str, &'static str);

const INVALID: &str = "invalid_request_error";

impl core::convert::From<Refused> for Failure {
    fn from(r: Refused) -> Failure {
        match r {
            Refused::Invalid(field) => Failure(400, INVALID, "Missing or not valid: ", field),
            Refused::Unsupported(field) => {
                Failure(400, INVALID, "Not supported by the local models: ", field)
            }
        }
    }
}

/// An answer in progress was cut: the client is gone, or the user turned
/// the API off or needs the model.
struct Cut;

impl Api {
    /// Sends everything; `Err` when the client is gone or takes nothing.
    fn send(&mut self, socket: u64, mut data: &[u8]) -> Result<(), Cut> {
        let mut since = syscall::uptime_ms();
        while !data.is_empty() {
            let n = self.net.tcp_send_some(socket, data).map_err(|_| Cut)?;
            data = &data[n..];
            let now = syscall::uptime_ms();
            if n > 0 {
                since = now;
            } else if now - since > STALLED_MS {
                return Err(Cut);
            } else {
                let _ = self.net.wait(1 << socket, 1000);
            }
        }
        Ok(())
    }

    fn respond(&mut self, socket: u64, status: u16, body: &[u8]) -> Result<(), Cut> {
        let mut head = [0u8; 512];
        let mut out = foddi_http::Out::new(&mut head);
        let len = body.len() as u64;
        foddi_http::head(&mut out, status, "application/json", len, "Connection: close\r\n");
        self.send(socket, out.as_bytes())?;
        self.send(socket, body)
    }

    /// Receives a request: the lengths of its head and of head and body.
    fn receive(&mut self, socket: u64, buf: &mut [u8]) -> Result<Option<(usize, usize)>, Failure> {
        let deadline = syscall::uptime_ms() + REQUEST_MS;
        let mut got = 0;
        loop {
            match foddi_http::parse(&buf[..got]) {
                Ok(Some(r)) => {
                    let body = r.content_length().ok_or(Failure(
                        400,
                        INVALID,
                        "Send the body with Content-Length",
                        "",
                    ))?;
                    if body > BODY_MAX as u64 {
                        return Err(Failure(413, INVALID, "The request is too long", ""));
                    }
                    let end = r.head_len + body as usize;
                    if got >= end {
                        return Ok(Some((r.head_len, end)));
                    }
                }
                Ok(None) => {}
                Err(foddi_http::Error::TooLarge) => {
                    return Err(Failure(431, INVALID, "The headers are too long", ""));
                }
                Err(foddi_http::Error::BadRequest) => {
                    return Err(Failure(400, INVALID, "Not an HTTP request", ""));
                }
            }
            match self.net.tcp_recv_now(socket, &mut buf[got..]) {
                Ok(0) => return Ok(None),
                Ok(n) => got += n,
                Err(EAGAIN) if syscall::uptime_ms() < deadline => {
                    let _ = self.net.wait(0, 500);
                }
                Err(_) => return Ok(None),
            }
        }
    }

    /// Finds the file of the model a request names (with or without
    /// `.gguf`) and copies its name into `out`.
    fn model<'b>(&mut self, name: &str, out: &'b mut [u8; 256]) -> Result<&'b str, Failure> {
        let missing = Failure(404, INVALID, "There is no such model on this computer", "");
        let Ok((_, list)) = self.llm.models() else { return Err(missing) };
        let file = list
            .lines()
            .filter_map(|l| l.split_once('\t'))
            .map(|(n, _)| n)
            .find(|n| *n == name || n.strip_suffix(".gguf") == Some(name));
        let Some(file) = file.filter(|f| f.len() <= out.len()) else { return Err(missing) };
        out[..file.len()].copy_from_slice(file.as_bytes());
        Ok(core::str::from_utf8(&out[..file.len()]).unwrap_or(""))
    }

    /// Loads the model and starts the answer; returns the prompt tokens.
    fn start(&mut self, ask: &Ask, file: &str, text: &mut [u8]) -> Result<u64, Failure> {
        let failed = |e: i64| match e {
            EAGAIN => Failure(503, "server_error", "The user is talking to a local model", ""),
            ENOMEM => Failure(400, INVALID, "Too long for this model or the memory", ""),
            _ => Failure(500, "server_error", "The model cannot run", ""),
        };
        self.llm.load_as(file, true).map_err(failed)?;
        let mut at = 0;
        let buf = self.llm.buffer();
        server::messages(ask.messages, text, |from, t| {
            let role = match from {
                From::System => llm::ROLE_SYSTEM,
                From::User => llm::ROLE_USER,
                From::Assistant => llm::ROLE_ASSISTANT,
            };
            match llm::put_record(buf, at, role, t) {
                Some(end) => {
                    at = end;
                    true
                }
                None => false,
            }
        })?;
        let seed = ask.seed.unwrap_or_else(|| {
            let mut b = [0u8; 8];
            syscall::random(&mut b);
            u64::from_le_bytes(b)
        });
        let (prompt, _) = self
            .llm
            .chat_as(at, ask.temperature_milli, ask.max_tokens, seed, true)
            .map_err(failed)?;
        Ok(prompt)
    }

    /// The next slice of the answer: its text (in `llmd`'s buffer), the
    /// tokens so far and how it ended.
    fn slice(&mut self, socket: u64) -> Result<(usize, u64, Option<Finish>), Cut> {
        let p = self.llm.next().map_err(|_| Cut)?;
        // The client closed the connection, or the switch went off: stop.
        let gone = matches!(self.net.tcp_recv_now(socket, &mut [0u8; 64]), Ok(0))
            || !self.llm.api(None).unwrap_or(false);
        if gone && !p.finished() {
            let _ = self.llm.stop();
            return Err(Cut);
        }
        match p.state {
            llm::STATE_IDLE => Err(Cut),
            llm::STATE_DONE => Ok((p.text_len, p.tokens, Some(Finish::Stop))),
            llm::STATE_LIMIT | llm::STATE_FULL => Ok((p.text_len, p.tokens, Some(Finish::Length))),
            _ => Ok((p.text_len, p.tokens, None)),
        }
    }

    fn chat(&mut self, socket: u64, body: &[u8], b: &mut Work) -> Result<Result<(), Cut>, Failure> {
        let ask = server::read(body)?;
        let mut name = [0u8; 256];
        let n = json::string(ask.model, &mut name).ok_or(Failure(
            400,
            INVALID,
            "Missing or not valid: ",
            "model",
        ))?;
        let name = core::str::from_utf8(&name[..n]).unwrap_or("");
        let mut file = [0u8; 256];
        let file = self.model(name, &mut file)?;
        let prompt = self.start(&ask, file, b.text)?;
        self.served += 1;
        let head = Head { id: self.served, created: syscall::time_now_ms() / 1000, model: file };
        let start = syscall::uptime_ms();
        let done = if ask.stream {
            self.stream(socket, &ask, &head, prompt, b)
        } else {
            match self.whole(socket, &head, prompt, b) {
                Ok(done) => done,
                Err(Cut) => {
                    return Err(Failure(503, "server_error", "The answer was interrupted", ""));
                }
            }
        };
        match &done {
            Ok(tokens) => println!(
                "llmapi: answered with {file} ({prompt} prompt tokens, {tokens} written in {} ms{})",
                syscall::uptime_ms() - start,
                if ask.stream { ", streamed" } else { "" }
            ),
            Err(Cut) => {
                let _ = self.llm.stop();
                println!("llmapi: answer cut");
            }
        }
        Ok(done.map(|_| ()))
    }

    /// Sends the answer as events; returns the tokens written.
    fn stream(
        &mut self,
        socket: u64,
        ask: &Ask,
        head: &Head,
        prompt: u64,
        b: &mut Work,
    ) -> Result<u64, Cut> {
        self.send(
            socket,
            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\n\
              X-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
        )?;
        let mut first = true;
        loop {
            let (n, tokens, end) = self.slice(socket)?;
            let mut w = json::Writer::new(b.out);
            if n > 0 || end.is_some() || first {
                let text = core::str::from_utf8(&self.llm.buffer()[..n]).unwrap_or("");
                server::event(&mut w, head, text, first, end);
                first = false;
            }
            if end.is_some() {
                if ask.stream_usage {
                    server::usage_event(&mut w, head, prompt, tokens);
                }
                w.raw(server::DONE);
            }
            let len = w.len;
            self.send(socket, &b.out[..len])?;
            if end.is_some() {
                return Ok(tokens);
            }
        }
    }

    /// Collects the answer and sends it whole. The outer error: cut before
    /// anything was sent.
    fn whole(
        &mut self,
        socket: u64,
        head: &Head,
        prompt: u64,
        b: &mut Work,
    ) -> Result<Result<u64, Cut>, Cut> {
        let mut len = 0;
        loop {
            let (n, tokens, end) = self.slice(socket)?;
            let room = b.answer.len() - len;
            let full = n > room;
            if !full {
                b.answer[len..len + n].copy_from_slice(&self.llm.buffer()[..n]);
                len += n;
            }
            let end = if full { Some(Finish::Length) } else { end };
            if let Some(end) = end {
                if full {
                    let _ = self.llm.stop();
                }
                let text = core::str::from_utf8(&b.answer[..len]).unwrap_or("");
                let mut w = json::Writer::new(b.out);
                server::answer(&mut w, head, text, end, prompt, tokens);
                let len = w.len;
                return Ok(self.respond(socket, 200, &b.out[..len]).map(|_| tokens));
            }
        }
    }

    /// Answers one request.
    fn route(&mut self, socket: u64, buf: &mut Buffers) -> Result<(), Failure> {
        let Some((head_len, end)) = self.receive(socket, buf.request)? else { return Ok(()) };
        let (head, body) = buf.request[..end].split_at(head_len);
        let Ok(Some(r)) = foddi_http::parse(head) else { return Ok(()) };
        if r.header("Origin").is_some() || !server::local_host(r.header("Host")) {
            println!("llmapi: refused a request from a web page or with another host name");
            return Err(Failure(403, INVALID, "Only programs of this computer may ask", ""));
        }
        let mut work = Work { text: buf.text, answer: buf.answer, out: buf.out };
        match (r.method, r.path) {
            ("GET", "/v1/models") => {
                let list = self.llm.models().map_or("", |(_, l)| l);
                let mut w = json::Writer::new(work.out);
                server::models(&mut w, |add| {
                    for (name, _) in list.lines().filter_map(|l| l.split_once('\t')) {
                        add(name);
                    }
                });
                let len = w.len;
                let _ = self.respond(socket, 200, &work.out[..len]);
                Ok(())
            }
            ("POST", "/v1/chat/completions") => {
                let json = r.header("Content-Type").is_some_and(|t| {
                    t.split(';')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .eq_ignore_ascii_case("application/json")
                });
                if !json {
                    return Err(Failure(415, INVALID, "Send the body as application/json", ""));
                }
                self.chat(socket, body, &mut work).map(|_| ())
            }
            (_, "/v1/models" | "/v1/chat/completions") => {
                Err(Failure(405, INVALID, "Not with this method", ""))
            }
            _ => Err(Failure(404, INVALID, "There is nothing here", "")),
        }
    }

    fn serve(&mut self, socket: u64, buf: &mut Buffers) {
        if let Err(Failure(status, kind, message, detail)) = self.route(socket, buf) {
            let mut body = [0u8; 512];
            let mut w = json::Writer::new(&mut body);
            server::error(&mut w, kind, message, detail);
            let len = w.len;
            let _ = self.respond(socket, status, &body[..len]);
        }
        self.net.tcp_close(socket);
    }
}

/// The buffers an answer needs.
struct Work<'a> {
    text: &'a mut [u8],
    answer: &'a mut [u8],
    out: &'a mut [u8],
}

struct Address;

impl core::fmt::Display for Address {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        f.write_str("http://127.0.0.1:")?;
        write!(f, "{MODELS_API_PORT}/v1")
    }
}

fn main() -> i32 {
    let llm = match LocalModels::connect(LLMD, LLMD_BUF) {
        Ok(m) => m,
        Err(e) => {
            println!("llmapi: cannot reach llmd: error {e}");
            return 1;
        }
    };
    let net = match Net::connect(NETD, NET_BUF) {
        Ok(n) => n,
        // netd serves nobody on a computer without a network card, and none
        // appears later: ending would only make init start this again.
        Err(ENODEV) => {
            println!("llmapi: no network card, the API is not available");
            loop {
                syscall::sleep_ms(60 * 60 * 1000);
            }
        }
        Err(e) => {
            println!("llmapi: cannot reach netd: error {e}");
            return 1;
        }
    };
    let mut api = Api { net, llm, served: 0 };
    // SAFETY: this program has one thread and `main` runs once, so each
    // static is borrowed exactly once.
    let mut buf = unsafe {
        Buffers {
            request: &mut *core::ptr::addr_of_mut!(REQUEST),
            text: &mut *core::ptr::addr_of_mut!(TEXT),
            answer: &mut *core::ptr::addr_of_mut!(ANSWER),
            out: &mut *core::ptr::addr_of_mut!(OUT),
        }
    };
    let mut listener: Option<u64> = None;
    let mut failed = false;
    loop {
        let on = api.llm.api(None).unwrap_or(false);
        match (on, listener) {
            (true, None) => match api.net.tcp_listen_local(MODELS_API_PORT) {
                Ok(l) => {
                    println!("llmapi: on at {Address}");
                    listener = Some(l);
                    failed = false;
                }
                Err(e) if !failed => {
                    println!("llmapi: cannot listen on port {MODELS_API_PORT}: error {e}");
                    failed = true;
                }
                Err(_) => {}
            },
            (false, Some(l)) => {
                api.net.tcp_close(l);
                println!("llmapi: off");
                listener = None;
            }
            _ => {}
        }
        let Some(l) = listener else {
            sleep_ms(SWITCH_MS);
            continue;
        };
        match api.net.wait(0, SWITCH_MS) {
            Ok((0, _)) => {}
            Ok(_) => {
                if let Ok((socket, _, _)) = api.net.tcp_accept(l, false) {
                    api.serve(socket, &mut buf);
                }
            }
            Err(_) => sleep_ms(SWITCH_MS),
        }
    }
}
