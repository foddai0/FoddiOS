//! Gentle port probes of the devices found (A5 step 2, ADR-0036): which
//! common services a device offers, what its banner says, and the risk
//! that comes with it. Only the judgement is here; the Security Center
//! (`securityd`) does the connecting.

/// The ports tried on each device, with the service usually behind them.
/// A short list of what homes have: remote shells, web panels, camera
/// streams and the protocols old devices still speak.
pub const PORTS: [(u16, &str); 12] = [
    (21, "ftp"),
    (22, "ssh"),
    (23, "telnet"),
    (80, "http"),
    (443, "https"),
    (554, "rtsp"),
    (1883, "mqtt"),
    (2323, "telnet"),
    (5000, "http"),
    (8080, "http"),
    (8443, "https"),
    (37777, "dahua"),
];

/// The service name of a probed port.
pub fn service(port: u16) -> &'static str {
    PORTS.iter().find(|(p, _)| *p == port).map_or("unknown", |(_, s)| s)
}

/// What to send after connecting so the service names itself: HTTP and
/// RTSP wait for a request; the others speak first.
pub fn request(port: u16) -> Option<&'static [u8]> {
    match service(port) {
        "http" => Some(b"HEAD / HTTP/1.0\r\n\r\n"),
        "rtsp" => Some(b"OPTIONS * RTSP/1.0\r\nCSeq: 1\r\n\r\n"),
        _ => None,
    }
}

/// A banner reduced to one short printable line.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Banner {
    b: [u8; 64],
    len: usize,
}

impl Banner {
    pub const EMPTY: Banner = Banner { b: [0; 64], len: 0 };

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.b[..self.len]).unwrap_or("")
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn push_line(&mut self, line: &[u8]) {
        for &c in line {
            if self.len == self.b.len() {
                break;
            }
            // Printable ASCII only: banners are shown and sent to Claude.
            let c = if (0x20..0x7f).contains(&c) { c } else { b' ' };
            if c == b' ' && (self.len == 0 || self.b[self.len - 1] == b' ') {
                continue;
            }
            self.b[self.len] = c;
            self.len += 1;
        }
        while self.len > 0 && self.b[self.len - 1] == b' ' {
            self.len -= 1;
        }
    }
}

/// Telnet option negotiation (IAC, RFC 854) removed from `data`, in place;
/// returns the length left.
fn strip_telnet(data: &mut [u8]) -> usize {
    let (mut i, mut o) = (0, 0);
    while i < data.len() {
        if data[i] == 0xff {
            // IAC with a command and, for DO/DONT/WILL/WONT, an option.
            let cmd = data.get(i + 1).copied().unwrap_or(0);
            i += if (0xfb..=0xfe).contains(&cmd) { 3 } else { 2 };
            continue;
        }
        data[o] = data[i];
        o += 1;
        i += 1;
    }
    o
}

/// The banner of what a service sent: the `Server:` header of an HTTP or
/// RTSP answer (its status line when there is none), otherwise the first
/// line that has text in it.
pub fn banner(data: &mut [u8]) -> Banner {
    let n = strip_telnet(data);
    let data = &data[..n];
    let mut out = Banner::EMPTY;
    let mut lines = data.split(|&c| c == b'\n').map(|l| l.strip_suffix(b"\r").unwrap_or(l));
    let first = lines.clone().find(|l| l.iter().any(|c| c.is_ascii_graphic()));
    let Some(first) = first else { return out };
    if first.starts_with(b"HTTP/") || first.starts_with(b"RTSP/") {
        if let Some(server) = lines.find_map(|l| header(l, b"server")) {
            out.push_line(server);
            return out;
        }
    }
    out.push_line(first);
    out
}

/// The value of header `name` (lower case) in `line`, if it is that header.
fn header<'a>(line: &'a [u8], name: &[u8]) -> Option<&'a [u8]> {
    let colon = line.iter().position(|&c| c == b':')?;
    let (key, value) = line.split_at(colon);
    key.eq_ignore_ascii_case(name).then(|| value[1..].trim_ascii())
}

/// How bad a finding is.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Risk {
    /// Worth knowing, not urgent.
    Medium,
    /// Fix soon: the way most home devices are taken over.
    High,
}

impl Risk {
    pub fn name(self) -> &'static str {
        match self {
            Risk::Medium => "medium",
            Risk::High => "high",
        }
    }
}

/// Old web servers common on cameras and routers whose firmware is no
/// longer looked after (matched at the start of the `Server:` banner).
const OLD_SERVERS: [(&str, &str); 4] = [
    ("Boa/0.9", "the Boa web server, unmaintained since 2005 and common on old cameras"),
    ("GoAhead", "the GoAhead web server, found on cameras with many known flaws"),
    ("mini_httpd/1.1", "an old mini_httpd, common on old routers and cameras"),
    ("uc-httpd", "the uc-httpd web server of cheap cameras and video recorders"),
];

/// The risk of an open port and what to tell the user about it.
pub fn risk(port: u16, banner: &str) -> Option<(Risk, &'static str)> {
    match service(port) {
        "telnet" => Some((
            Risk::High,
            "Telnet is open: it sends passwords in clear text and is how most old cameras and routers are taken over",
        )),
        "ftp" => Some((Risk::Medium, "FTP is open: passwords and files travel in clear text")),
        "rtsp" => {
            Some((Risk::Medium, "a video stream (RTSP) answers: check that it asks for a password"))
        }
        "mqtt" => Some((Risk::Medium, "MQTT is open without encryption")),
        "dahua" => Some((
            Risk::High,
            "the Dahua video recorder service is open: old firmware has known ways in",
        )),
        "http" | "https" => OLD_SERVERS
            .iter()
            .find(|(p, _)| banner.starts_with(p))
            .map(|(_, why)| (Risk::High, *why)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn telnet_banner_without_negotiation() {
        let mut data = *b"\xff\xfd\x18\xff\xfb\x01\r\nFoddiCam login: ";
        assert_eq!(banner(&mut data).as_str(), "FoddiCam login:");
        assert_eq!(risk(2323, "").map(|r| r.0), Some(Risk::High));
    }

    #[test]
    fn http_server_header() {
        let mut data = *b"HTTP/1.0 200 OK\r\nServer: Boa/0.94.14rc21\r\nDate: x\r\n\r\n";
        let b = banner(&mut data);
        assert_eq!(b.as_str(), "Boa/0.94.14rc21");
        assert_eq!(risk(80, b.as_str()).map(|r| r.0), Some(Risk::High));
        assert_eq!(risk(8080, "SimpleHTTP/0.6 Python/3.12"), None);
        let mut plain = *b"HTTP/1.1 404 Not Found\r\n\r\n";
        assert_eq!(banner(&mut plain).as_str(), "HTTP/1.1 404 Not Found");
    }

    #[test]
    fn ssh_and_noise() {
        let mut data = *b"SSH-2.0-OpenSSH_9.6\r\n";
        assert_eq!(banner(&mut data).as_str(), "SSH-2.0-OpenSSH_9.6");
        assert_eq!(risk(22, "SSH-2.0-OpenSSH_9.6"), None);
        let mut noise = *b"\x00\x01\x02\n\n";
        assert!(banner(&mut noise).is_empty());
        let mut long = [b'a'; 200];
        assert_eq!(banner(&mut long).as_str().len(), 64);
    }

    #[test]
    fn requests() {
        assert!(request(80).is_some() && request(554).is_some());
        assert!(request(22).is_none() && request(23).is_none());
        assert_eq!(service(37777), "dahua");
        assert_eq!(service(9), "unknown");
    }
}
