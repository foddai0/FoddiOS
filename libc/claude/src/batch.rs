//! The Message Batches API: work that can wait, at half the price
//! (<https://platform.claude.com/docs/en/build-with-claude/batch-processing>).
//!
//! FoddiOS sends one request per batch. The caller creates it, asks for
//! its state every few minutes, reads the answer once it has ended, and
//! deletes the batch: Anthropic would otherwise keep the request and the
//! answer for 29 days after its creation.

use foddi_json as json;
use foddi_tls::Error;
use foddi_tls::http::{Stream, Streaming};

use crate::{API_VERSION, Request, Turn, Usage, write_request};

const PATH: &str = "/v1/messages/batches";
/// Longest batch id kept (`msgbatch_` and a code).
pub const ID_MAX: usize = 64;

/// Writes the body that creates a batch of this one request; `None` if it
/// does not fit.
pub fn build(req: &Request, turns: &[Turn], out: &mut [u8]) -> Option<usize> {
    let mut w = json::Writer::new(out);
    w.raw("{\"requests\":[{\"custom_id\":\"foddios\",\"params\":");
    write_request(req, turns, &[], false, &mut w);
    w.raw("}]}");
    (!w.overflow).then_some(w.len)
}

/// Whether an id may be put in a request's path.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= ID_MAX
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// One exchange: the HTTP status and the length of the answer in `reply`
/// (what does not fit is an error).
#[allow(clippy::too_many_arguments)]
fn exchange<S: Stream>(
    s: &mut S,
    method: &str,
    host: &str,
    key: &str,
    id: &str,
    tail: &str,
    body: &[u8],
    reply: &mut [u8],
) -> Result<(u16, usize), Error> {
    let mut path = [0u8; 128];
    let mut n = 0;
    for part in [PATH, if id.is_empty() { "" } else { "/" }, id, tail] {
        path.get_mut(n..n + part.len()).ok_or(Error::Unsupported)?.copy_from_slice(part.as_bytes());
        n += part.len();
    }
    let path = core::str::from_utf8(&path[..n]).map_err(|_| Error::Unsupported)?;
    let headers = [
        ("x-api-key", key),
        ("anthropic-version", API_VERSION),
        ("content-type", "application/json"),
    ];
    let headers = if body.is_empty() { &headers[..2] } else { &headers[..] };
    let mut http = Streaming::start(s, method, host, path, headers, body)?;
    let mut len = 0;
    loop {
        if len == reply.len() {
            let mut one = [0u8; 1];
            return if http.read(s, &mut one)? == 0 {
                Ok((http.status, len))
            } else {
                Err(Error::Unsupported)
            };
        }
        match http.read(s, &mut reply[len..])? {
            0 => return Ok((http.status, len)),
            n => len += n,
        }
    }
}

/// What the API answered when it did not do as asked: the HTTP status,
/// and the length of its message, moved to the start of the reply buffer.
pub type Refused = (u16, usize);

fn refused(status: u16, reply: &mut [u8], len: usize) -> Refused {
    let mut msg = [0u8; 256];
    let n = json::path(&reply[..len], &["error", "message"])
        .and_then(|m| json::string(m, &mut msg))
        .unwrap_or(0)
        .min(reply.len());
    reply[..n].copy_from_slice(&msg[..n]);
    (status, n)
}

/// Creates a batch from a body of [`build`]. Its id goes into `id`;
/// returns the id's length.
pub fn create<S: Stream>(
    s: &mut S,
    host: &str,
    key: &str,
    body: &[u8],
    id: &mut [u8; ID_MAX],
    reply: &mut [u8],
) -> Result<Result<usize, Refused>, Error> {
    let (status, len) = exchange(s, "POST", host, key, "", "", body, reply)?;
    if status != 200 {
        return Ok(Err(refused(status, reply, len)));
    }
    let n = json::field(&reply[..len], "id")
        .filter(|v| v.len() <= ID_MAX + 2)
        .and_then(|v| json::string(v, id))
        .filter(|&n| core::str::from_utf8(&id[..n]).is_ok_and(valid_id))
        .ok_or(Error::Protocol)?;
    Ok(Ok(n))
}

/// Whether the batch has ended and its results can be read.
pub fn ended<S: Stream>(
    s: &mut S,
    host: &str,
    key: &str,
    id: &str,
    reply: &mut [u8],
) -> Result<Result<bool, Refused>, Error> {
    let (status, len) = exchange(s, "GET", host, key, id, "", &[], reply)?;
    if status != 200 {
        return Ok(Err(refused(status, reply, len)));
    }
    Ok(Ok(json::is(json::field(&reply[..len], "processing_status"), "ended")))
}

/// How the batch's request went.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Outcome {
    /// Answered: the length of the text, the tokens used, and whether the
    /// answer is whole (false: cut at the token limit).
    Answered { text: usize, usage: Usage, whole: bool },
    /// The model declined to answer.
    Refusal(Usage),
    /// The request failed, expired or was canceled; nothing is billed.
    Failed,
}

/// Reads the result of the batch's request; its text goes into `text`
/// (cut at its length).
pub fn result<S: Stream>(
    s: &mut S,
    host: &str,
    key: &str,
    id: &str,
    reply: &mut [u8],
    text: &mut [u8],
) -> Result<Result<Outcome, Refused>, Error> {
    let (status, len) = exchange(s, "GET", host, key, id, "/results", &[], reply)?;
    if status != 200 {
        return Ok(Err(refused(status, reply, len)));
    }
    // One request, so one line.
    let (line, _) = json::first(&reply[..len]).ok_or(Error::Protocol)?;
    let result = json::field(line, "result").ok_or(Error::Protocol)?;
    if !json::is(json::field(result, "type"), "succeeded") {
        return Ok(Ok(Outcome::Failed));
    }
    let message = json::field(result, "message").ok_or(Error::Protocol)?;
    let mut usage = Usage::default();
    if let Some(u) = json::field(message, "usage") {
        usage.update(u);
    }
    let stop = json::field(message, "stop_reason");
    if json::is(stop, "refusal") {
        return Ok(Ok(Outcome::Refusal(usage)));
    }
    let mut n = 0;
    json::items(json::field(message, "content").ok_or(Error::Protocol)?, |b| {
        if json::is(json::field(b, "type"), "text")
            && let Some(t) = json::field(b, "text")
        {
            n += json::string(t, &mut text[n..]).unwrap_or(0);
        }
    });
    let whole = !json::is(stop, "max_tokens");
    Ok(Ok(Outcome::Answered { text: n, usage, whole }))
}

/// Deletes an ended batch, its request and its answer. Returns the HTTP
/// status (200: deleted).
pub fn delete<S: Stream>(
    s: &mut S,
    host: &str,
    key: &str,
    id: &str,
    reply: &mut [u8],
) -> Result<u16, Error> {
    Ok(exchange(s, "DELETE", host, key, id, "", &[], reply)?.0)
}
