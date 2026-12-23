//! The other side of the protocol, for the API of the local models
//! (`userland/servers/llmapi`, ADR-0055): reads a chat completions
//! request and writes answers, whole or as server-sent events.

use foddi_json as json;

/// A chat completions request. The model's name and the messages stay raw
/// JSON.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ask<'a> {
    pub model: &'a [u8],
    pub messages: &'a [u8],
    pub stream: bool,
    /// With `stream`: a last event with the token counts.
    pub stream_usage: bool,
    /// In thousandths.
    pub temperature_milli: u64,
    /// 0: until the model stops.
    pub max_tokens: u64,
    pub seed: Option<u64>,
}

/// Why a request cannot be served, with the name of the field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// Not JSON, or a needed field is missing or malformed.
    Invalid(&'static str),
    /// Something the local models do not do (tools, images, several
    /// answers at once).
    Unsupported(&'static str),
}

/// The temperature when a request gives none, as the Models app uses.
const TEMPERATURE_MILLI: u64 = 700;

/// The value of `key`, unless missing or `null`.
fn given<'a>(body: &'a [u8], key: &str) -> Option<&'a [u8]> {
    json::field(body, key).filter(|v| *v != b"null")
}

fn whole(v: &[u8]) -> Option<u64> {
    core::str::from_utf8(v).ok()?.parse().ok()
}

/// A decimal number from 0 up as thousandths (further digits are cut).
fn milli(v: &[u8]) -> Option<u64> {
    let t = core::str::from_utf8(v).ok()?;
    let (int, frac) = t.split_once('.').unwrap_or((t, ""));
    if int.len() > 6 || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut n = int.parse::<u64>().ok()?;
    let mut digits = frac.bytes();
    for _ in 0..3 {
        n = n * 10 + digits.next().map_or(0, |b| (b - b'0') as u64);
    }
    Some(n)
}

/// Reads a request body.
pub fn read(body: &[u8]) -> Result<Ask<'_>, Refused> {
    if !json::members(body, |_, _| {}) {
        return Err(Refused::Invalid("body"));
    }
    if given(body, "n").is_some_and(|n| n != b"1") {
        return Err(Refused::Unsupported("n"));
    }
    if given(body, "tools").is_some_and(|t| t != b"[]") {
        return Err(Refused::Unsupported("tools"));
    }
    let model = given(body, "model").ok_or(Refused::Invalid("model"))?;
    let messages = given(body, "messages").ok_or(Refused::Invalid("messages"))?;
    let flag = |v: Option<&[u8]>, name| match v {
        None | Some(b"false") => Ok(false),
        Some(b"true") => Ok(true),
        _ => Err(Refused::Invalid(name)),
    };
    let max = given(body, "max_completion_tokens").or(given(body, "max_tokens"));
    let max_tokens = match max {
        Some(v) => whole(v).filter(|n| *n > 0).ok_or(Refused::Invalid("max_tokens"))?,
        None => 0,
    };
    let temperature_milli = match given(body, "temperature") {
        Some(v) => milli(v).filter(|t| *t <= 2000).ok_or(Refused::Invalid("temperature"))?,
        None => TEMPERATURE_MILLI,
    };
    let seed = match given(body, "seed") {
        Some(v) => Some(whole(v).ok_or(Refused::Invalid("seed"))?),
        None => None,
    };
    Ok(Ask {
        model,
        messages,
        stream: flag(given(body, "stream"), "stream")?,
        stream_usage: flag(
            given(body, "stream_options").and_then(|o| given(o, "include_usage")),
            "stream_options",
        )?,
        temperature_milli,
        max_tokens,
        seed,
    })
}

/// Who wrote a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum From {
    System,
    User,
    Assistant,
}

/// Calls `f` with the writer and text of each message; the text is decoded
/// into `text` (parts of a message are joined). `f` returns false when it
/// has no more room.
pub fn messages(
    list: &[u8],
    text: &mut [u8],
    mut f: impl FnMut(From, &str) -> bool,
) -> Result<(), Refused> {
    const BAD: Refused = Refused::Invalid("messages");
    let mut result = Ok(());
    let mut count = 0;
    let well_formed = json::items(list, |m| {
        if result.is_err() {
            return;
        }
        count += 1;
        result = (|| {
            let role = given(m, "role");
            let from = if json::is(role, "user") {
                From::User
            } else if json::is(role, "assistant") {
                From::Assistant
            } else if json::is(role, "system") || json::is(role, "developer") {
                From::System
            } else if json::is(role, "tool") {
                return Err(Refused::Unsupported("tool"));
            } else {
                return Err(BAD);
            };
            let content = given(m, "content").ok_or(BAD)?;
            let mut n = 0;
            if content.first() == Some(&b'[') {
                let mut parts = Ok(());
                let ok = json::items(content, |p| {
                    if parts.is_err() {
                        return;
                    }
                    if !json::is(given(p, "type"), "text") {
                        parts = Err(Refused::Unsupported("content"));
                        return;
                    }
                    match given(p, "text").and_then(|t| decode(t, &mut text[n..])) {
                        Some(k) => n += k,
                        None => parts = Err(BAD),
                    }
                });
                parts?;
                if !ok {
                    return Err(BAD);
                }
            } else {
                n = decode(content, text).ok_or(BAD)?;
            }
            let t = core::str::from_utf8(&text[..n]).map_err(|_| BAD)?;
            if f(from, t) { Ok(()) } else { Err(BAD) }
        })();
    });
    result?;
    if well_formed && count > 0 { Ok(()) } else { Err(BAD) }
}

/// Decodes a JSON string that must fit whole (its decoded form is never
/// longer than its JSON form).
fn decode(v: &[u8], out: &mut [u8]) -> Option<usize> {
    if v.len() > out.len() + 2 {
        return None;
    }
    json::string(v, out)
}

/// What every part of one answer repeats.
#[derive(Clone, Copy)]
pub struct Head<'a> {
    /// The answer's number.
    pub id: u64,
    /// Seconds since 1970.
    pub created: u64,
    pub model: &'a str,
}

/// How an answer ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Finish {
    Stop,
    /// The most tokens asked for, or the model's context, were used up.
    Length,
}

impl Finish {
    fn name(self) -> &'static str {
        match self {
            Finish::Stop => "\"stop\"",
            Finish::Length => "\"length\"",
        }
    }
}

fn number(w: &mut json::Writer, mut n: u64) {
    let mut b = [0u8; 20];
    let mut i = b.len();
    loop {
        i -= 1;
        b[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    w.bytes(&b[i..]);
}

fn head(w: &mut json::Writer, h: &Head, object: &str) {
    w.raw("{\"id\":\"chatcmpl-");
    number(w, h.id);
    w.raw("\",\"object\":\"");
    w.raw(object);
    w.raw("\",\"created\":");
    number(w, h.created);
    w.raw(",\"model\":");
    w.string(h.model);
}

fn usage(w: &mut json::Writer, prompt: u64, written: u64) {
    w.raw(",\"usage\":{\"prompt_tokens\":");
    number(w, prompt);
    w.raw(",\"completion_tokens\":");
    number(w, written);
    w.raw(",\"total_tokens\":");
    number(w, prompt + written);
    w.raw("}}");
}

/// A whole answer.
pub fn answer(
    w: &mut json::Writer,
    h: &Head,
    text: &str,
    finish: Finish,
    prompt: u64,
    written: u64,
) {
    head(w, h, "chat.completion");
    w.raw(",\"choices\":[{\"index\":0,\"message\":{\"role\":\"assistant\",\"content\":");
    w.string(text);
    w.raw("},\"finish_reason\":");
    w.raw(finish.name());
    w.raw("}]");
    usage(w, prompt, written);
}

/// One event of a streamed answer: more text, or its end.
pub fn event(w: &mut json::Writer, h: &Head, text: &str, first: bool, finish: Option<Finish>) {
    w.raw("data: ");
    head(w, h, "chat.completion.chunk");
    w.raw(",\"choices\":[{\"index\":0,\"delta\":{");
    if first {
        w.raw("\"role\":\"assistant\"");
    }
    if !text.is_empty() {
        w.raw(if first { ",\"content\":" } else { "\"content\":" });
        w.string(text);
    }
    w.raw("},\"finish_reason\":");
    w.raw(finish.map_or("null", Finish::name));
    w.raw("}]}\n\n");
}

/// The event with the token counts (`stream_options.include_usage`).
pub fn usage_event(w: &mut json::Writer, h: &Head, prompt: u64, written: u64) {
    w.raw("data: ");
    head(w, h, "chat.completion.chunk");
    w.raw(",\"choices\":[]");
    usage(w, prompt, written);
    w.raw("\n\n");
}

/// The last event of a stream.
pub const DONE: &str = "data: [DONE]\n\n";

/// An error's body.
pub fn error(w: &mut json::Writer, kind: &str, message: &str, detail: &str) {
    w.raw("{\"error\":{\"message\":");
    let at = w.len;
    w.string(message);
    if !detail.is_empty() {
        // Joins the two strings by dropping the quotes between them.
        w.remove(w.len - 1);
        let quote = w.len;
        w.string(detail);
        w.remove(quote);
    }
    debug_assert!(w.len > at);
    w.raw(",\"type\":");
    w.string(kind);
    w.raw(",\"param\":null,\"code\":null}}");
}

/// The list of models: `names` calls its argument with each name.
pub fn models(w: &mut json::Writer, names: impl FnOnce(&mut dyn FnMut(&str))) {
    w.raw("{\"object\":\"list\",\"data\":[");
    let mut first = true;
    names(&mut |name| {
        w.raw(if first { "" } else { "," });
        first = false;
        w.raw("{\"id\":");
        w.string(name);
        w.raw(",\"object\":\"model\",\"created\":0,\"owned_by\":\"local\"}");
    });
    w.raw("]}");
}

/// Whether the `Host` header names this computer itself. A web page whose
/// name was pointed at 127.0.0.1 (DNS rebinding) sends its own name here.
pub fn local_host(host: Option<&str>) -> bool {
    let Some(h) = host else { return false };
    let name = match h.rsplit_once(':') {
        Some((n, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => n,
        _ => h,
    };
    name == "127.0.0.1" || name == "[::1]" || name.eq_ignore_ascii_case("localhost")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_requests() {
        let body = br#"{"model":"m","messages":[{"role":"user","content":"a"}],"stream":true,
            "stream_options":{"include_usage":true},"temperature":0.25,"max_tokens":5,"seed":7,"n":1,"tools":null}"#;
        let a = read(body).unwrap();
        assert!(a.stream && a.stream_usage);
        assert_eq!((a.temperature_milli, a.max_tokens, a.seed), (250, 5, Some(7)));
        assert_eq!(read(b"{\"model\":\"m\""), Err(Refused::Invalid("body")));
        assert_eq!(read(b"[]"), Err(Refused::Invalid("body")));
        assert_eq!(read(b"{\"messages\":[]}"), Err(Refused::Invalid("model")));
        let with = |x: &str| format!("{{\"model\":\"m\",\"messages\":[],{x}}}");
        for (x, e) in [
            ("\"n\":2", Refused::Unsupported("n")),
            ("\"tools\":[{}]", Refused::Unsupported("tools")),
            ("\"temperature\":-1", Refused::Invalid("temperature")),
            ("\"temperature\":2.5", Refused::Invalid("temperature")),
            ("\"temperature\":1e9", Refused::Invalid("temperature")),
            ("\"max_tokens\":0", Refused::Invalid("max_tokens")),
            ("\"max_tokens\":1.5", Refused::Invalid("max_tokens")),
            ("\"stream\":1", Refused::Invalid("stream")),
        ] {
            assert_eq!(read(with(x).as_bytes()), Err(e), "{x}");
        }
        assert_eq!(milli(b"1"), Some(1000));
        assert_eq!(milli(b"0.70001"), Some(700));
    }

    #[test]
    fn reads_messages() {
        let list = br#"[{"role":"developer","content":"Be \"brief\""},
            {"role":"user","content":[{"type":"text","text":"ci"},{"type":"text","text":"ao \u00e8"}]},
            {"role":"assistant","content":"x"}]"#;
        let mut buf = [0u8; 256];
        let mut got = Vec::new();
        messages(list, &mut buf, |f, t| {
            got.push((f, t.to_string()));
            true
        })
        .unwrap();
        assert_eq!(got[0], (From::System, "Be \"brief\"".into()));
        assert_eq!(got[1], (From::User, "ciao è".into()));
        assert_eq!(got[2].0, From::Assistant);
        let mut run = |l: &[u8]| messages(l, &mut buf, |_, _| true);
        assert_eq!(run(b"[]"), Err(Refused::Invalid("messages")));
        assert_eq!(run(b"[{\"role\":\"user\"}]"), Err(Refused::Invalid("messages")));
        assert_eq!(run(b"[{\"role\":\"x\",\"content\":\"\"}]"), Err(Refused::Invalid("messages")));
        assert_eq!(
            run(br#"[{"role":"user","content":[{"type":"image_url"}]}]"#),
            Err(Refused::Unsupported("content"))
        );
        let long = format!("[{{\"role\":\"user\",\"content\":\"{}\"}}]", "a".repeat(300));
        assert_eq!(run(long.as_bytes()), Err(Refused::Invalid("messages")));
    }

    fn text(f: impl FnOnce(&mut json::Writer)) -> String {
        let mut buf = [0u8; 1024];
        let mut w = json::Writer::new(&mut buf);
        f(&mut w);
        assert!(!w.overflow);
        String::from_utf8(w.as_bytes().to_vec()).unwrap()
    }

    #[test]
    fn writes_answers() {
        let h = Head { id: 3, created: 9, model: "m.gguf" };
        let a = text(|w| answer(w, &h, "ciao\n", Finish::Stop, 4, 2));
        let v = |keys: &[&str]| json::path(a.as_bytes(), keys).unwrap().to_vec();
        assert_eq!(v(&["object"]), b"\"chat.completion\"");
        assert_eq!(v(&["usage", "total_tokens"]), b"6");
        assert!(a.contains(
            r#""message":{"role":"assistant","content":"ciao\n"},"finish_reason":"stop""#
        ));
        assert!(json::members(a.as_bytes(), |_, _| {}));
        // The client side of this crate reads what the server side writes.
        let first = text(|w| event(w, &h, "ci", true, None));
        assert!(
            first.contains(r#""delta":{"role":"assistant","content":"ci"},"finish_reason":null"#)
        );
        let last = text(|w| event(w, &h, "", false, Some(Finish::Length)));
        assert!(last.contains(r#""delta":{},"finish_reason":"length""#));
        assert!(text(|w| usage_event(w, &h, 1, 2)).contains(r#""choices":[],"usage""#));
        let e = text(|w| error(w, "invalid_request_error", "Bad field: ", "\"x\""));
        assert!(e.starts_with(r#"{"error":{"message":"Bad field: \"x\"","type":"#), "{e}");
        let m = text(|w| {
            models(w, |f| {
                f("a");
                f("b")
            })
        });
        let mut n = 0;
        assert!(json::items(json::field(m.as_bytes(), "data").unwrap(), |_| n += 1));
        assert_eq!(n, 2);
    }

    #[test]
    fn knows_local_names() {
        for h in
            ["127.0.0.1", "127.0.0.1:11435", "localhost:11435", "LocalHost", "[::1]:11435", "[::1]"]
        {
            assert!(local_host(Some(h)), "{h}");
        }
        for h in
            ["evil.example", "127.0.0.1.evil.example:11435", "localhost.evil", "192.168.1.2", ""]
        {
            assert!(!local_host(Some(h)), "{h}");
        }
        assert!(!local_host(None));
    }
}
