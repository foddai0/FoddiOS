//! One request of the protocol: read, checked against its HTTP headers,
//! and answered.
//!
//! Clients of revision 2026-07-28 say the version in every request, in
//! `_meta` and again in the headers, which must agree. Older ones open
//! with `initialize`; the server keeps no session for either, so both are
//! served the same way.

use foddi_json::{self as json, Writer};

/// The revision served to clients that send their version each time.
pub const MODERN: &str = "2026-07-28";
/// The revisions served to clients that open with `initialize`, newest
/// first.
pub const LEGACY: [&str; 2] = ["2025-11-25", "2025-06-18"];

/// The names of the headers that mirror the body.
pub const VERSION_HEADER: &str = "MCP-Protocol-Version";
pub const METHOD_HEADER: &str = "Mcp-Method";
pub const NAME_HEADER: &str = "Mcp-Name";

/// The headers of the request that matter here.
#[derive(Clone, Copy, Default)]
pub struct Headers<'a> {
    pub version: Option<&'a str>,
    pub method: Option<&'a str>,
    pub name: Option<&'a str>,
}

/// What the client asks. The parts of a call are raw JSON.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ask<'a> {
    Discover,
    /// The handshake of older clients, with the revision to answer.
    Initialize(&'static str),
    Ping,
    ListTools,
    /// The tool's name, without its quotes, and its arguments.
    Call(&'a [u8], &'a [u8]),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Incoming<'a> {
    /// Needs no answer.
    Notification,
    /// The request's id (raw JSON) and what it asks.
    Request(&'a [u8], Ask<'a>),
}

/// Why a request is refused, for [`error`]: its id (`null` when it has
/// none that can be read), the HTTP status, the code and a message.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Refused<'a> {
    pub id: &'a [u8],
    pub status: u16,
    pub code: i32,
    pub message: &'static str,
    /// The version asked for (raw JSON), when that is what is wrong.
    pub version: Option<&'a [u8]>,
}

pub const PARSE_ERROR: i32 = -32700;
pub const INVALID_REQUEST: i32 = -32600;
pub const METHOD_NOT_FOUND: i32 = -32601;
pub const INVALID_PARAMS: i32 = -32602;
pub const INTERNAL_ERROR: i32 = -32603;
pub const HEADER_MISMATCH: i32 = -32020;
pub const UNSUPPORTED_VERSION: i32 = -32022;

/// The longest id a request may have.
pub const ID_MAX: usize = 128;

const NONE: &[u8] = b"null";

/// The string a header stands for: itself, or decoded when the client
/// wrapped it in the protocol's Base64 form. `None` if that is damaged or
/// longer than `out`.
fn header<'b>(value: &'b str, out: &'b mut [u8]) -> Option<&'b [u8]> {
    let Some(b64) = value.strip_prefix("=?base64?").and_then(|v| v.strip_suffix("?=")) else {
        return Some(value.as_bytes());
    };
    let digits = b64.trim_end_matches('=');
    if !b64.len().is_multiple_of(4) || b64.len() - digits.len() > 2 {
        return None;
    }
    let (mut bits, mut held, mut n) = (0u32, 0, 0);
    for c in digits.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        bits = bits << 6 | u32::from(v);
        held += 6;
        if held >= 8 {
            held -= 8;
            *out.get_mut(n)? = (bits >> held) as u8;
            n += 1;
            bits &= (1 << held) - 1;
        }
    }
    (bits == 0).then_some(&out[..n])
}

/// A string without escapes, without its quotes.
fn plain(v: Option<&[u8]>) -> Option<&[u8]> {
    let v = v?;
    (v.len() >= 2 && v[0] == b'"' && !v.contains(&b'\\')).then(|| &v[1..v.len() - 1])
}

/// The protocol's member `name` of `_meta`. Some JSON writers escape the
/// slash of its key.
fn meta<'a>(params: &'a [u8], name: &str) -> Option<&'a [u8]> {
    let mut found = None;
    json::members(json::field(params, "_meta")?, |k, v| {
        let rest = k.strip_prefix(b"io.modelcontextprotocol");
        let rest = rest.and_then(|r| r.strip_prefix(b"/").or_else(|| r.strip_prefix(b"\\/")));
        if rest == Some(name.as_bytes()) && found.is_none() {
            found = Some(v);
        }
    });
    found
}

/// Reads the body of a POST and checks it against the headers.
pub fn read<'a>(h: &Headers, body: &'a [u8]) -> Result<Incoming<'a>, Refused<'a>> {
    let refused = |id, code, message| Refused { id, status: 400, code, message, version: None };
    if core::str::from_utf8(body).is_err() {
        return Err(refused(NONE, PARSE_ERROR, "The body is not UTF-8"));
    }
    match json::first(body) {
        Some((v, rest)) if v.starts_with(b"{") && rest.is_empty() => {}
        Some((v, _)) if v.starts_with(b"[") => {
            return Err(refused(NONE, INVALID_REQUEST, "Send one message per request"));
        }
        _ => return Err(refused(NONE, PARSE_ERROR, "The body is not a JSON object")),
    }
    let is_object = json::members(body, |_, _| {});
    if !is_object {
        return Err(refused(NONE, PARSE_ERROR, "The body is not a JSON object"));
    }
    let id = json::field(body, "id");
    // Only a string or a whole number; echoed back, so nothing long.
    let valid = |v: &[u8]| {
        v.len() <= ID_MAX
            // Raw control characters would break the event stream.
            && v.iter().all(|&b| b >= b' ')
            && (v.starts_with(b"\"")
                || v.strip_prefix(b"-").unwrap_or(v).iter().all(u8::is_ascii_digit)
                    && v.len() > usize::from(v.starts_with(b"-")))
    };
    if id.is_some_and(|v| !valid(v)) {
        return Err(refused(NONE, INVALID_REQUEST, "The id must be a string or a whole number"));
    }
    let shown = id.unwrap_or(NONE);
    let method = plain(json::field(body, "method"));
    let (true, Some(method)) = (json::is(json::field(body, "jsonrpc"), "2.0"), method) else {
        return Err(refused(shown, INVALID_REQUEST, "Not a JSON-RPC 2.0 request"));
    };
    let Some(id) = id else { return Ok(Incoming::Notification) };
    let refused = |code, message| refused(id, code, message);
    let params = json::field(body, "params").unwrap_or(b"{}");
    if !json::members(params, |_, _| {}) {
        return Err(refused(INVALID_PARAMS, "The params must be an object"));
    }

    if method == b"initialize" && meta(params, "protocolVersion").is_none() {
        let asked = json::field(params, "protocolVersion");
        let answer = LEGACY.into_iter().find(|v| json::is(asked, v)).unwrap_or(LEGACY[0]);
        return Ok(Incoming::Request(id, Ask::Initialize(answer)));
    }
    let Some(version) = h.version else {
        return Err(refused(HEADER_MISMATCH, "The MCP-Protocol-Version header is missing"));
    };
    let modern = !LEGACY.contains(&version);
    if modern {
        let said = meta(params, "protocolVersion");
        if said.is_none() {
            return Err(refused(INVALID_PARAMS, "The protocol version is missing in _meta"));
        }
        if !json::is(said, version) {
            return Err(refused(HEADER_MISMATCH, "MCP-Protocol-Version does not match the body"));
        }
        if version != MODERN {
            return Err(Refused {
                version: said,
                ..refused(UNSUPPORTED_VERSION, "Unsupported protocol version")
            });
        }
        if !meta(params, "clientCapabilities").is_some_and(|c| c.starts_with(b"{")) {
            return Err(refused(INVALID_PARAMS, "The client capabilities are missing in _meta"));
        }
        if h.method.map(str::as_bytes) != Some(method) {
            return Err(refused(HEADER_MISMATCH, "Mcp-Method does not match the body"));
        }
    }
    let ask = match method {
        b"server/discover" if modern => Ask::Discover,
        b"ping" if !modern => Ask::Ping,
        b"tools/list" => Ask::ListTools,
        b"tools/call" => {
            let Some(name) = plain(json::field(params, "name")) else {
                return Err(refused(INVALID_PARAMS, "The tool's name is missing"));
            };
            let mut room = [0; 128];
            if modern && h.name.and_then(|n| header(n, &mut room)) != Some(name) {
                return Err(refused(HEADER_MISMATCH, "Mcp-Name does not match the body"));
            }
            let arguments = json::field(params, "arguments").unwrap_or(b"{}");
            if !json::members(arguments, |_, _| {}) {
                return Err(refused(INVALID_PARAMS, "The arguments must be an object"));
            }
            Ask::Call(name, arguments)
        }
        _ => {
            return Err(Refused {
                // Older revisions answer in the body only.
                status: if modern { 404 } else { 200 },
                ..refused(METHOD_NOT_FOUND, "Method not found")
            });
        }
    };
    Ok(Incoming::Request(id, ask))
}

fn open(w: &mut Writer, id: &[u8]) {
    w.raw("{\"jsonrpc\":\"2.0\",\"id\":");
    w.bytes(id);
}

/// An error answer.
pub fn error(w: &mut Writer, r: &Refused) {
    open(w, r.id);
    w.raw(",\"error\":{\"code\":");
    let mut digits = [0u8; 8];
    let mut at = digits.len();
    let mut n = r.code.unsigned_abs();
    while n > 0 || at == digits.len() {
        at -= 1;
        digits[at] = b'0' + (n % 10) as u8;
        n /= 10;
    }
    if r.code < 0 {
        w.raw("-");
    }
    w.bytes(&digits[at..]);
    w.raw(",\"message\":");
    w.string(r.message);
    if let Some(version) = r.version {
        w.raw(",\"data\":{\"supported\":");
        versions(w);
        w.raw(",\"requested\":");
        w.bytes(version);
        w.raw("}");
    }
    w.raw("}}");
}

fn versions(w: &mut Writer) {
    w.raw("[");
    w.string(MODERN);
    for v in LEGACY {
        w.raw(",");
        w.string(v);
    }
    w.raw("]");
}

fn server_info(w: &mut Writer, system: &str) {
    w.raw("{\"name\":\"FoddiOS\",\"version\":");
    w.string(system);
    w.raw("}");
}

/// The answer to `server/discover`, for the version `system` of FoddiOS.
pub fn discovered(w: &mut Writer, id: &[u8], system: &str, instructions: &str) {
    open(w, id);
    w.raw(",\"result\":{\"resultType\":\"complete\",\"supportedVersions\":");
    versions(w);
    w.raw(",\"capabilities\":{\"tools\":{}},\"_meta\":{\"io.modelcontextprotocol/serverInfo\":");
    server_info(w, system);
    w.raw("},\"instructions\":");
    w.string(instructions);
    w.raw(",\"ttlMs\":0,\"cacheScope\":\"private\"}}");
}

/// The answer to `initialize`.
pub fn initialized(w: &mut Writer, id: &[u8], version: &str, system: &str, instructions: &str) {
    open(w, id);
    w.raw(",\"result\":{\"protocolVersion\":");
    w.string(version);
    w.raw(",\"capabilities\":{\"tools\":{}},\"serverInfo\":");
    server_info(w, system);
    w.raw(",\"instructions\":");
    w.string(instructions);
    w.raw("}}");
}

/// The answer to `ping`.
pub fn pong(w: &mut Writer, id: &[u8]) {
    open(w, id);
    w.raw(",\"result\":{}}");
}

/// The answer to `tools/list`, with the array of [`crate::tools::list`].
/// The user may change what a program is allowed at any moment, so the
/// list is not to be kept.
pub fn tools(w: &mut Writer, id: &[u8], list: &[u8]) {
    open(w, id);
    w.raw(",\"result\":{\"resultType\":\"complete\",\"tools\":");
    w.bytes(list);
    w.raw(",\"ttlMs\":0,\"cacheScope\":\"private\"}}");
}

/// The answer to `tools/call`: the tool's text, and whether it failed.
pub fn called(w: &mut Writer, id: &[u8], text: &str, failed: bool) {
    open(w, id);
    w.raw(",\"result\":{\"resultType\":\"complete\",\"content\":[{\"type\":\"text\",\"text\":");
    w.string(text);
    w.raw("}],\"isError\":");
    w.raw(if failed { "true}}" } else { "false}}" });
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::format;
    use std::string::String;

    const META: &str = r#""_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}"#;

    fn body(method: &str, params: &str) -> String {
        format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{method}","params":{{{params}}}}}"#)
    }

    fn modern<'a>(method: &'a str, name: Option<&'a str>) -> Headers<'a> {
        Headers { version: Some(MODERN), method: Some(method), name }
    }

    fn code(h: &Headers, b: &str) -> (u16, i32) {
        let r = read(h, b.as_bytes()).unwrap_err();
        (r.status, r.code)
    }

    #[test]
    fn reads_a_call() {
        let b =
            body("tools/call", &format!(r#"{META},"name":"delete","arguments":{{"path":"a"}}"#));
        let want = Ok(Incoming::Request(b"1", Ask::Call(b"delete", br#"{"path":"a"}"#)));
        assert_eq!(read(&modern("tools/call", Some("delete")), b.as_bytes()), want);
        assert_eq!(read(&modern("tools/call", Some("=?base64?ZGVsZXRl?=")), b.as_bytes()), want);
        // What the headers say must be what the body does.
        for h in [
            modern("tools/call", Some("read_file")),
            modern("tools/call", None),
            modern("tools/call", Some("=?base64?ZGVsZXR?=")),
            modern("tools/list", Some("delete")),
            Headers { version: None, ..modern("tools/call", Some("delete")) },
            Headers { version: Some("2027-01-01"), ..modern("tools/call", Some("delete")) },
        ] {
            assert_eq!(code(&h, &b), (400, HEADER_MISMATCH));
        }
        let escaped = b.replace("protocol/", "protocol\\/");
        assert!(read(&modern("tools/call", Some("delete")), escaped.as_bytes()).is_ok());
    }

    #[test]
    fn names_the_versions_it_serves() {
        let b = body("tools/list", &META.replace(MODERN, "1900-01-01"));
        let h = Headers { version: Some("1900-01-01"), ..modern("tools/list", None) };
        let r = read(&h, b.as_bytes()).unwrap_err();
        assert_eq!((r.status, r.code), (400, UNSUPPORTED_VERSION));
        let mut buf = [0; 512];
        let mut w = Writer::new(&mut buf);
        error(&mut w, &r);
        assert_eq!(
            core::str::from_utf8(w.as_bytes()).unwrap(),
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32022,"message":"Unsupported protocol version","data":{"supported":["2026-07-28","2025-11-25","2025-06-18"],"requested":"1900-01-01"}}}"#
        );
    }

    #[test]
    fn serves_older_clients_without_a_session() {
        let none = Headers::default();
        let old = Headers { version: Some("2025-06-18"), ..none };
        let b = body("initialize", r#""protocolVersion":"2025-06-18","capabilities":{}"#);
        let want = Incoming::Request(b"1", Ask::Initialize("2025-06-18"));
        assert_eq!(read(&none, b.as_bytes()), Ok(want));
        let b = body("initialize", r#""protocolVersion":"2024-11-05""#);
        let want = Incoming::Request(b"1", Ask::Initialize("2025-11-25"));
        assert_eq!(read(&none, b.as_bytes()), Ok(want));
        let b = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
        assert_eq!(read(&old, b.as_bytes()), Ok(Incoming::Notification));
        let b = body("tools/list", "");
        assert_eq!(read(&old, b.as_bytes()), Ok(Incoming::Request(b"1", Ask::ListTools)));
        assert_eq!(read(&old, body("ping", "").as_bytes()), Ok(Incoming::Request(b"1", Ask::Ping)));
        assert_eq!(code(&none, &b), (400, HEADER_MISMATCH));
        assert_eq!(code(&old, &body("resources/list", "")), (200, METHOD_NOT_FOUND));
    }

    #[test]
    fn refuses_what_is_not_a_request() {
        let h = modern("tools/list", None);
        assert_eq!(code(&h, ""), (400, PARSE_ERROR));
        assert_eq!(code(&h, "{\"jsonrpc\":\"2.0\""), (400, PARSE_ERROR));
        assert_eq!(code(&h, "{} {}"), (400, PARSE_ERROR));
        assert_eq!(code(&h, "[]"), (400, INVALID_REQUEST));
        assert_eq!(code(&h, "{}"), (400, INVALID_REQUEST));
        for id in ["null", "1.5", "-", "{}", "[1]", "true"] {
            let b = body("tools/list", META).replace("\"id\":1", &format!("\"id\":{id}"));
            assert_eq!(code(&h, &b), (400, INVALID_REQUEST), "{id}");
        }
        assert_eq!(code(&h, &body("tools/list", "")), (400, INVALID_PARAMS));
        let b = body("prompts/list", META);
        assert_eq!(code(&modern("prompts/list", None), &b), (404, METHOD_NOT_FOUND));
        let b = body("tools/call", &format!(r#"{META},"name":"x","arguments":[]"#));
        assert_eq!(code(&modern("tools/call", Some("x")), &b), (400, INVALID_PARAMS));
    }

    #[test]
    fn writes_answers() {
        let text = |f: &dyn Fn(&mut Writer)| {
            let mut buf = [0; 1024];
            let mut w = Writer::new(&mut buf);
            f(&mut w);
            assert!(!w.overflow && json::members(w.as_bytes(), |_, _| {}));
            String::from_utf8(w.as_bytes().to_vec()).unwrap()
        };
        assert_eq!(
            text(&|w| called(w, b"\"a\"", "x \"y\"", true)),
            r#"{"jsonrpc":"2.0","id":"a","result":{"resultType":"complete","content":[{"type":"text","text":"x \"y\""}],"isError":true}}"#
        );
        assert!(text(&|w| tools(w, b"2", b"[]")).contains(r#""tools":[],"ttlMs":0"#));
        assert!(text(&|w| pong(w, b"2")).ends_with(r#""id":2,"result":{}}"#));
        let d = text(&|w| discovered(w, b"3", "0.9", "Hi"));
        assert!(d.contains(
            r#""io.modelcontextprotocol/serverInfo":{"name":"FoddiOS","version":"0.9"}"#
        ));
        let i = text(&|w| initialized(w, b"4", LEGACY[0], "0.9", "Hi"));
        assert!(i.contains(r#""protocolVersion":"2025-11-25""#));
    }
}
