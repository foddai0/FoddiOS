//! A small HTTP/1.1 client (RFC 9112): one request per connection
//! (`Connection: close`), responses read whole into a buffer.

use crate::Error;
use crate::tls::{Client, Transport};

/// A byte stream to speak HTTP over.
pub trait Stream {
    fn write_all(&mut self, data: &[u8]) -> Result<(), Error>;
    /// Returns 0 at the end of the stream.
    fn read(&mut self, out: &mut [u8]) -> Result<usize, Error>;
}

impl<T: Transport> Stream for Client<'_, T> {
    fn write_all(&mut self, data: &[u8]) -> Result<(), Error> {
        self.write(data)
    }

    fn read(&mut self, out: &mut [u8]) -> Result<usize, Error> {
        Client::read(self, out)
    }
}

/// A response whose body is at the start of the caller's buffer.
#[derive(Debug, Clone, Copy)]
pub struct Response {
    pub status: u16,
    pub body_len: usize,
    /// The body did not fit in the buffer and was cut.
    pub truncated: bool,
}

/// Gathers a request head and sends it whenever the buffer is full (long
/// addresses and access tokens can take several kilobytes).
struct Head<'a, S: Stream> {
    s: &'a mut S,
    buf: [u8; 4096],
    len: usize,
}

impl<S: Stream> Head<'_, S> {
    fn put(&mut self, parts: &[&str]) -> Result<(), Error> {
        for p in parts {
            let mut b = p.as_bytes();
            while !b.is_empty() {
                if self.len == self.buf.len() {
                    self.flush()?;
                }
                let n = b.len().min(self.buf.len() - self.len);
                self.buf[self.len..self.len + n].copy_from_slice(&b[..n]);
                self.len += n;
                b = &b[n..];
            }
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), Error> {
        self.s.write_all(&self.buf[..self.len])?;
        self.len = 0;
        Ok(())
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn parse_usize(s: &[u8], radix: u32) -> Option<usize> {
    let s = core::str::from_utf8(s).ok()?.trim();
    let s = s.split(';').next()?.trim();
    usize::from_str_radix(s, radix).ok()
}

/// Writes a request (head and body).
fn send_request<S: Stream>(
    s: &mut S,
    method: &str,
    host: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> Result<(), Error> {
    let mut head = Head { s, buf: [0u8; 4096], len: 0 };
    head.put(&[
        method,
        " ",
        path,
        " HTTP/1.1\r\nHost: ",
        host,
        "\r\nUser-Agent: FoddiOS\r\nConnection: close\r\n",
    ])?;
    for (name, value) in headers {
        head.put(&[name, ": ", value, "\r\n"])?;
    }
    if !body.is_empty() || method == "POST" {
        let mut digits = [0u8; 20];
        let mut n = body.len();
        let mut i = digits.len();
        loop {
            i -= 1;
            digits[i] = b'0' + (n % 10) as u8;
            n /= 10;
            if n == 0 {
                break;
            }
        }
        let len = core::str::from_utf8(&digits[i..]).unwrap_or("0");
        head.put(&["Content-Length: ", len, "\r\n"])?;
    }
    head.put(&["\r\n"])?;
    head.flush()?;
    if !body.is_empty() {
        s.write_all(body)?;
    }

    Ok(())
}

/// Sends a request and reads the whole response into `buf`. The body ends
/// up at `buf[..body_len]` (de-chunked).
#[allow(clippy::too_many_arguments)]
pub fn request<S: Stream>(
    s: &mut S,
    method: &str,
    host: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
    buf: &mut [u8],
) -> Result<Response, Error> {
    request_with_head(s, method, host, path, headers, body, buf, &mut []).map(|(r, _)| r)
}

/// Like [`request`], and also copies the response head (status line and
/// header fields, as much as fits) into `head`; returns its length. Read
/// fields with [`header`].
#[allow(clippy::too_many_arguments)]
pub fn request_with_head<S: Stream>(
    s: &mut S,
    method: &str,
    host: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
    buf: &mut [u8],
    head_out: &mut [u8],
) -> Result<(Response, usize), Error> {
    send_request(s, method, host, path, headers, body)?;

    // Read until the server closes the connection or the buffer is full.
    let mut len = 0;
    let mut truncated = false;
    loop {
        if len == buf.len() {
            truncated = true;
            break;
        }
        let n = s.read(&mut buf[len..])?;
        if n == 0 {
            break;
        }
        len += n;
    }
    let end = find(&buf[..len], b"\r\n\r\n").ok_or(Error::Protocol)?;
    let (status, chunked, content_length) = {
        let head = &buf[..end];
        let mut lines = head.split(|&c| c == b'\n').map(|l| l.strip_suffix(b"\r").unwrap_or(l));
        let status_line = lines.next().ok_or(Error::Protocol)?;
        if !status_line.starts_with(b"HTTP/1.") || status_line.len() < 12 {
            return Err(Error::Protocol);
        }
        let status = parse_usize(&status_line[9..12], 10).ok_or(Error::Protocol)? as u16;
        let mut chunked = false;
        let mut content_length = None;
        for line in lines {
            let Some(colon) = line.iter().position(|&c| c == b':') else {
                continue;
            };
            let (name, value) = (&line[..colon], &line[colon + 1..]);
            if name.eq_ignore_ascii_case(b"transfer-encoding") {
                chunked = find(&value.to_ascii_lowercase_array(), b"chunked").is_some();
            } else if name.eq_ignore_ascii_case(b"content-length") {
                content_length = parse_usize(value, 10);
            }
        }
        (status, chunked, content_length)
    };
    let head_len = end.min(head_out.len());
    head_out[..head_len].copy_from_slice(&buf[..head_len]);
    let body_start = end + 4;
    buf.copy_within(body_start..len, 0);
    let mut body_len = len - body_start;
    if chunked {
        body_len = dechunk(&mut buf[..body_len])?;
    } else if let Some(cl) = content_length {
        if cl < body_len {
            body_len = cl;
        } else if cl > body_len && !truncated {
            return Err(Error::Closed);
        }
    }
    Ok((Response { status, body_len, truncated }, head_len))
}

/// The value of the first header field `name` (case-insensitive) in a
/// response head, trimmed.
pub fn header<'a>(head: &'a [u8], name: &str) -> Option<&'a str> {
    head.split(|&c| c == b'\n').skip(1).find_map(|line| {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let colon = line.iter().position(|&c| c == b':')?;
        if !line[..colon].eq_ignore_ascii_case(name.as_bytes()) {
            return None;
        }
        core::str::from_utf8(&line[colon + 1..]).ok().map(|v| v.trim())
    })
}

/// Every value of the header `name` (such as `Set-Cookie`, which comes
/// once per cookie).
pub fn headers<'a>(head: &'a [u8], name: &'a str) -> impl Iterator<Item = &'a str> + 'a {
    head.split(|&c| c == b'\n').skip(1).filter_map(move |line| {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let colon = line.iter().position(|&c| c == b':')?;
        if !line[..colon].eq_ignore_ascii_case(name.as_bytes()) {
            return None;
        }
        core::str::from_utf8(&line[colon + 1..]).ok().map(|v| v.trim())
    })
}

/// A response read as it arrives (for streams such as server-sent
/// events).
pub struct Streaming {
    pub status: u16,
    chunked: bool,
    /// Bytes left in the current chunk, or in the body when its length is
    /// known (`usize::MAX` when it is not).
    left: usize,
    /// A chunk's data ended and its CRLF is still to be read.
    need_crlf: bool,
    done: bool,
    buf: [u8; 8192],
    start: usize,
    end: usize,
    /// Length of the response head at the start of `buf`, until the body
    /// reads overwrite it (then 0).
    head_len: usize,
}

impl Default for Streaming {
    fn default() -> Streaming {
        Streaming::new()
    }
}

impl Streaming {
    /// A finished, empty response (a placeholder until `start`).
    pub const fn new() -> Streaming {
        Streaming {
            status: 0,
            chunked: false,
            left: 0,
            need_crlf: false,
            done: true,
            buf: [0; 8192],
            start: 0,
            end: 0,
            head_len: 0,
        }
    }

    /// Sends a request and reads the response head.
    pub fn start<S: Stream>(
        s: &mut S,
        method: &str,
        host: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> Result<Streaming, Error> {
        let mut st = Streaming::new();
        st.begin(s, method, host, path, headers, body)?;
        Ok(st)
    }

    /// [`Streaming::start`] in place, reusing this response's buffer (for
    /// callers with little stack: the response is 8 KiB).
    pub fn begin<S: Stream>(
        &mut self,
        s: &mut S,
        method: &str,
        host: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> Result<(), Error> {
        send_request(s, method, host, path, headers, body)?;
        let st = self;
        st.status = 0;
        st.chunked = false;
        st.left = usize::MAX;
        st.need_crlf = false;
        st.done = false;
        st.start = 0;
        st.end = 0;
        st.head_len = 0;
        let head_end = loop {
            if let Some(p) = find(&st.buf[..st.end], b"\r\n\r\n") {
                break p;
            }
            if st.end == st.buf.len() {
                return Err(Error::TooBig);
            }
            let n = s.read(&mut st.buf[st.end..])?;
            if n == 0 {
                return Err(Error::Closed);
            }
            st.end += n;
        };
        {
            let head = &st.buf[..head_end];
            let mut lines = head.split(|&c| c == b'\n').map(|l| l.strip_suffix(b"\r").unwrap_or(l));
            let status_line = lines.next().ok_or(Error::Protocol)?;
            if !status_line.starts_with(b"HTTP/1.") || status_line.len() < 12 {
                return Err(Error::Protocol);
            }
            st.status = parse_usize(&status_line[9..12], 10).ok_or(Error::Protocol)? as u16;
            for line in lines {
                let Some(colon) = line.iter().position(|&c| c == b':') else {
                    continue;
                };
                let (name, value) = (&line[..colon], &line[colon + 1..]);
                if name.eq_ignore_ascii_case(b"transfer-encoding") {
                    st.chunked = find(&value.to_ascii_lowercase_array(), b"chunked").is_some();
                } else if name.eq_ignore_ascii_case(b"content-length") {
                    st.left = parse_usize(value, 10).unwrap_or(usize::MAX);
                }
            }
        }
        if st.chunked {
            st.left = 0;
        }
        st.start = head_end + 4;
        st.head_len = head_end;
        Ok(())
    }

    /// The response head (status line and header fields, without the
    /// blank line). Only available before the body is read past what came
    /// with the head.
    pub fn head(&self) -> &[u8] {
        &self.buf[..self.head_len]
    }

    /// The value of the response header `name` (case-insensitive). Only
    /// available before the body is read past what came with the head.
    pub fn header(&self, name: &str) -> Option<&str> {
        header(&self.buf[..self.head_len], name)
    }

    /// Next raw byte of the connection.
    fn byte<S: Stream>(&mut self, s: &mut S) -> Result<Option<u8>, Error> {
        if self.start == self.end {
            self.start = 0;
            self.head_len = 0;
            self.end = s.read(&mut self.buf)?;
            if self.end == 0 {
                return Ok(None);
            }
        }
        self.start += 1;
        Ok(Some(self.buf[self.start - 1]))
    }

    /// Reads the size line of the next chunk.
    fn next_chunk<S: Stream>(&mut self, s: &mut S) -> Result<(), Error> {
        if self.need_crlf {
            // The CRLF after the previous chunk's data.
            for _ in 0..2 {
                self.byte(s)?;
            }
            self.need_crlf = false;
        }
        let mut line = [0u8; 32];
        let mut n = 0;
        loop {
            match self.byte(s)? {
                None => return Err(Error::Closed),
                Some(b'\n') => break,
                Some(b) => {
                    if n < line.len() {
                        line[n] = b;
                        n += 1;
                    }
                }
            }
        }
        let size = parse_usize(line[..n].strip_suffix(b"\r").unwrap_or(&line[..n]), 16)
            .ok_or(Error::Protocol)?;
        if size == 0 {
            self.done = true;
        }
        self.left = size;
        self.need_crlf = true;
        Ok(())
    }

    /// After the end of the body: whether all of it came. False when the
    /// connection was cut before the announced length.
    pub fn complete(&self) -> bool {
        self.left == 0 || (self.left == usize::MAX && !self.chunked)
    }

    /// Reads body bytes as they arrive; 0 at the end of the body.
    pub fn read<S: Stream>(&mut self, s: &mut S, out: &mut [u8]) -> Result<usize, Error> {
        if out.is_empty() {
            return Ok(0);
        }
        loop {
            if self.done || self.left == 0 && !self.chunked {
                return Ok(0);
            }
            if self.chunked && self.left == 0 {
                self.next_chunk(s)?;
                continue;
            }
            if self.start == self.end {
                self.start = 0;
                self.end = s.read(&mut self.buf)?;
                if self.end == 0 {
                    self.done = true;
                    return Ok(0);
                }
            }
            let n = out.len().min(self.end - self.start).min(self.left);
            out[..n].copy_from_slice(&self.buf[self.start..self.start + n]);
            self.start += n;
            if self.left != usize::MAX {
                self.left -= n;
            }
            return Ok(n);
        }
    }
}

/// Lower-cases up to 64 bytes of a header value for matching.
trait LowerArray {
    fn to_ascii_lowercase_array(&self) -> [u8; 64];
}

impl LowerArray for [u8] {
    fn to_ascii_lowercase_array(&self) -> [u8; 64] {
        let mut out = [0u8; 64];
        for (o, c) in out.iter_mut().zip(self) {
            *o = c.to_ascii_lowercase();
        }
        out
    }
}

/// Decodes a chunked body in place; returns its length.
fn dechunk(data: &mut [u8]) -> Result<usize, Error> {
    let mut read = 0;
    let mut write = 0;
    loop {
        let line_end = find(&data[read..], b"\r\n").ok_or(Error::Protocol)? + read;
        let size = parse_usize(&data[read..line_end], 16).ok_or(Error::Protocol)?;
        read = line_end + 2;
        if size == 0 {
            return Ok(write);
        }
        if read + size > data.len() {
            // Cut short: keep what arrived.
            let n = data.len() - read;
            data.copy_within(read..read + n, write);
            return Ok(write + n);
        }
        data.copy_within(read..read + size, write);
        write += size;
        read += size + 2;
        if read > data.len() {
            return Ok(write);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks() {
        let mut d = *b"4\r\nWiki\r\n6\r\npedia \r\nE\r\nin \r\n\r\nchunks.\r\n0\r\n\r\n";
        let n = dechunk(&mut d).unwrap();
        assert_eq!(&d[..n], b"Wikipedia in \r\n\r\nchunks.");
    }

    /// Replays a canned response and swallows the request.
    struct Canned(&'static [u8], usize);

    impl Stream for Canned {
        fn write_all(&mut self, _: &[u8]) -> Result<(), Error> {
            Ok(())
        }
        fn read(&mut self, out: &mut [u8]) -> Result<usize, Error> {
            let n = (self.0.len() - self.1).min(out.len()).min(7);
            out[..n].copy_from_slice(&self.0[self.1..self.1 + n]);
            self.1 += n;
            Ok(n)
        }
    }

    #[test]
    fn head_fields() {
        let mut s = Canned(b"HTTP/1.1 301 Moved\r\nLocation: /new \r\ncontent-type: text/html\r\nContent-Length: 2\r\n\r\nok", 0);
        let (mut buf, mut head) = ([0u8; 256], [0u8; 256]);
        let (r, hl) =
            request_with_head(&mut s, "GET", "h", "/", &[], &[], &mut buf, &mut head).unwrap();
        assert_eq!(r.status, 301);
        assert_eq!(&buf[..r.body_len], b"ok");
        assert_eq!(header(&head[..hl], "location"), Some("/new"));
        assert_eq!(header(&head[..hl], "Content-Type"), Some("text/html"));
        assert_eq!(header(&head[..hl], "HTTP/1.1 301 Moved"), None);
        assert_eq!(header(&head[..hl], "x-missing"), None);
    }

    /// A head longer than the buffer (a long access token) goes out whole.
    #[test]
    fn long_heads() {
        struct Sent([u8; 16384], usize);
        impl Stream for Sent {
            fn write_all(&mut self, d: &[u8]) -> Result<(), Error> {
                self.0[self.1..self.1 + d.len()].copy_from_slice(d);
                self.1 += d.len();
                Ok(())
            }
            fn read(&mut self, _: &mut [u8]) -> Result<usize, Error> {
                Ok(0)
            }
        }
        let mut s = Sent([0; 16384], 0);
        let token = [b'~'; 9000];
        let token = core::str::from_utf8(&token).unwrap();
        send_request(&mut s, "PUT", "h", "/p", &[("Authorization", token)], b"body").unwrap();
        let sent = core::str::from_utf8(&s.0[..s.1]).unwrap();
        assert!(sent.starts_with("PUT /p HTTP/1.1\r\nHost: h\r\n"));
        assert_eq!(sent.matches('~').count(), 9000);
        assert!(sent.ends_with("~\r\nContent-Length: 4\r\n\r\nbody"));
    }

    #[test]
    fn cut_bodies_are_noticed() {
        let whole = |text: &'static [u8]| {
            let mut s = Canned(text, 0);
            let mut st = Streaming::start(&mut s, "GET", "h", "/", &[], &[]).unwrap();
            let mut buf = [0u8; 64];
            while st.read(&mut s, &mut buf).is_ok_and(|n| n > 0) {}
            st.complete()
        };
        assert!(whole(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nabcd"));
        assert!(!whole(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nabcd"));
        assert!(whole(b"HTTP/1.1 200 OK\r\n\r\nabcd"));
        assert!(whole(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nab\r\n0\r\n\r\n"
        ));
        assert!(!whole(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nab"));
    }

    #[test]
    fn repeated_fields() {
        let head = b"HTTP/1.1 200 OK\r\nSet-Cookie: a=1\r\nX: y\r\nset-cookie: b=2; Path=/\r\n";
        let all: [&str; 2] = {
            let mut it = headers(head, "Set-Cookie");
            [it.next().unwrap(), it.next().unwrap()]
        };
        assert_eq!(all, ["a=1", "b=2; Path=/"]);
        assert_eq!(headers(head, "set-cookie").count(), 2);
    }
}
