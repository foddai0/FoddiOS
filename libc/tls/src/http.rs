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

struct Head<'a> {
    buf: &'a mut [u8],
    len: usize,
}

impl Head<'_> {
    fn put(&mut self, parts: &[&str]) -> Result<(), Error> {
        for p in parts {
            let b = p.as_bytes();
            if self.len + b.len() > self.buf.len() {
                return Err(Error::TooBig);
            }
            self.buf[self.len..self.len + b.len()].copy_from_slice(b);
            self.len += b.len();
        }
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
    let mut head_buf = [0u8; 4096];
    let mut head = Head { buf: &mut head_buf, len: 0 };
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
    let head_len = head.len;
    s.write_all(&head_buf[..head_len])?;
    if !body.is_empty() {
        s.write_all(body)?;
    }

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
    Ok(Response { status, body_len, truncated })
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
}
