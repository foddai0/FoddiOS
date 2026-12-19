//! SPNEGO (RFC 4178, [MS-SPNG]): the negotiation wrapper SMB clients put
//! around NTLM messages. Only NTLMSSP is offered; only the DER the
//! protocol needs is read and written.

/// The NTLMSSP mechanism, 1.3.6.1.4.1.311.2.2.10, encoded as an OID.
pub const NTLMSSP_OID: &[u8] =
    &[0x06, 0x0a, 0x2b, 0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x02, 0x02, 0x0a];
/// The SPNEGO mechanism, 1.3.6.1.5.5.2.
const SPNEGO_OID: &[u8] = &[0x06, 0x06, 0x2b, 0x06, 0x01, 0x05, 0x05, 0x02];

pub const ACCEPT_COMPLETED: u8 = 0;
pub const ACCEPT_INCOMPLETE: u8 = 1;
pub const REJECT: u8 = 2;

/// One DER element: (tag, contents, total length including the header).
fn element(b: &[u8]) -> Option<(u8, &[u8], usize)> {
    let tag = *b.first()?;
    let first = *b.get(1)? as usize;
    let (len, header) = if first < 0x80 {
        (first, 2)
    } else {
        let n = first & 0x7f;
        if n == 0 || n > 3 {
            return None;
        }
        let mut len = 0usize;
        for i in 0..n {
            len = len << 8 | *b.get(2 + i)? as usize;
        }
        (len, 2 + n)
    };
    let contents = b.get(header..header.checked_add(len)?)?;
    Some((tag, contents, header + len))
}

/// The elements of a constructed value, in order.
fn children<'a>(mut b: &'a [u8], mut each: impl FnMut(u8, &'a [u8], &'a [u8])) -> Option<()> {
    while !b.is_empty() {
        let (tag, contents, total) = element(b)?;
        each(tag, contents, &b[..total]);
        b = &b[total..];
    }
    Some(())
}

/// What a client's first token holds.
pub struct Init<'a> {
    /// The NTLM message inside it.
    pub token: &'a [u8],
    /// The DER encoding of the client's MechTypeList (signed by the
    /// mechListMIC at the end), empty for a bare NTLM message.
    pub mech_list: &'a [u8],
    /// The client listed NTLMSSP first (then no mechListMIC is needed).
    pub ntlm_first: bool,
}

/// Reads a client's first SESSION_SETUP token: a GSS-API negTokenInit,
/// or a bare NTLM message.
pub fn parse_init(blob: &[u8]) -> Option<Init<'_>> {
    if blob.starts_with(crate::ntlm::SIGNATURE) {
        return Some(Init { token: blob, mech_list: &[], ntlm_first: true });
    }
    let (tag, app, _) = element(blob)?;
    if tag != 0x60 || !app.starts_with(SPNEGO_OID) {
        return None;
    }
    let (tag, init, _) = element(&app[SPNEGO_OID.len()..])?;
    let (seq_tag, fields, _) = element(init)?;
    if tag != 0xa0 || seq_tag != 0x30 {
        return None;
    }
    let mut out = Init { token: &[], mech_list: &[], ntlm_first: false };
    children(fields, |tag, contents, _| match tag {
        0xa0 => {
            if let Some((0x30, list, total)) = element(contents) {
                out.mech_list = &contents[..total];
                out.ntlm_first = list.starts_with(NTLMSSP_OID);
            }
        }
        0xa2 => {
            if let Some((0x04, token, _)) = element(contents) {
                out.token = token;
            }
        }
        _ => {}
    })?;
    Some(out)
}

/// Reads a negTokenResp: (responseToken, mechListMIC).
pub fn parse_resp(blob: &[u8]) -> Option<(&[u8], &[u8])> {
    if blob.starts_with(crate::ntlm::SIGNATURE) {
        return Some((blob, &[]));
    }
    let (tag, resp, _) = element(blob)?;
    let (seq_tag, fields, _) = element(resp)?;
    if tag != 0xa1 || seq_tag != 0x30 {
        return None;
    }
    let (mut token, mut mic): (&[u8], &[u8]) = (&[], &[]);
    children(fields, |tag, contents, _| {
        if let Some((0x04, value, _)) = element(contents) {
            match tag {
                0xa2 => token = value,
                0xa3 => mic = value,
                _ => {}
            }
        }
    })?;
    Some((token, mic))
}

/// Builds DER into a buffer, back to front: inner values are written
/// first and wrapped afterwards, so no length has to be known in advance.
struct Der<'a> {
    buf: &'a mut [u8],
    start: usize,
}

impl<'a> Der<'a> {
    fn new(buf: &'a mut [u8]) -> Self {
        let start = buf.len();
        Der { buf, start }
    }

    fn bytes(&mut self, b: &[u8]) -> Option<()> {
        let at = self.start.checked_sub(b.len())?;
        self.buf[at..self.start].copy_from_slice(b);
        self.start = at;
        Some(())
    }

    /// Wraps everything written since `mark` (a previous `start`) in a
    /// tag and length.
    fn wrap(&mut self, mark: usize, tag: u8) -> Option<()> {
        let len = mark - self.start;
        match len {
            0..=0x7f => self.bytes(&[len as u8])?,
            0x80..=0xff => self.bytes(&[0x81, len as u8])?,
            _ => self.bytes(&[0x82, (len >> 8) as u8, len as u8])?,
        }
        self.bytes(&[tag])
    }

    fn done(self) -> (usize, usize) {
        (self.start, self.buf.len())
    }
}

/// The server's hint in the NEGOTIATE response: a negTokenInit offering
/// NTLMSSP. Written at the start of `out`; returns its length.
pub fn init_hint(out: &mut [u8]) -> Option<usize> {
    let mut tmp = [0u8; 64];
    let mut d = Der::new(&mut tmp);
    let m0 = d.start;
    let m1 = d.start;
    let m2 = d.start;
    let m3 = d.start;
    d.bytes(NTLMSSP_OID)?;
    d.wrap(m3, 0x30)?; // MechTypeList
    d.wrap(m2, 0xa0)?; // mechTypes [0]
    d.wrap(m1, 0x30)?; // NegTokenInit
    d.wrap(m1, 0xa0)?; // negTokenInit [0]
    d.bytes(SPNEGO_OID)?;
    d.wrap(m0, 0x60)?; // GSS-API InitialContextToken
    let (s, e) = d.done();
    let n = e - s;
    out.get_mut(..n)?.copy_from_slice(&tmp[s..e]);
    Some(n)
}

/// A negTokenResp with `state`, the supported mechanism (on the first
/// answer), an NTLM token and a mechListMIC, written at the start of
/// `out`. Returns its length.
pub fn resp(out: &mut [u8], state: u8, first: bool, token: &[u8], mic: &[u8]) -> Option<usize> {
    let mut tmp = [0u8; 1024];
    let mut d = Der::new(&mut tmp);
    let outer = d.start;
    if !mic.is_empty() {
        let m = d.start;
        d.bytes(mic)?;
        d.wrap(m, 0x04)?;
        d.wrap(m, 0xa3)?;
    }
    if !token.is_empty() {
        let m = d.start;
        d.bytes(token)?;
        d.wrap(m, 0x04)?;
        d.wrap(m, 0xa2)?;
    }
    if first {
        let m = d.start;
        d.bytes(NTLMSSP_OID)?;
        d.wrap(m, 0xa1)?;
    }
    let m = d.start;
    d.bytes(&[0x0a, 0x01, state])?; // ENUMERATED
    d.wrap(m, 0xa0)?;
    d.wrap(outer, 0x30)?;
    d.wrap(outer, 0xa1)?;
    let (s, e) = d.done();
    let n = e - s;
    out.get_mut(..n)?.copy_from_slice(&tmp[s..e]);
    Some(n)
}

/// The DER MechTypeList a client offers (NTLMSSP only), which its
/// mechListMIC signs.
pub const CLIENT_MECH_LIST: &[u8] =
    &[0x30, 0x0c, 0x06, 0x0a, 0x2b, 0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x02, 0x02, 0x0a];

/// A client's negTokenInit offering NTLMSSP with its NEGOTIATE message,
/// written at the start of `out`. Returns its length.
pub fn client_init(out: &mut [u8], token: &[u8]) -> Option<usize> {
    let mut tmp = [0u8; 256];
    let mut d = Der::new(&mut tmp);
    let outer = d.start;
    let m = d.start;
    d.bytes(token)?;
    d.wrap(m, 0x04)?;
    d.wrap(m, 0xa2)?; // mechToken [2]
    let m = d.start;
    d.bytes(CLIENT_MECH_LIST)?;
    d.wrap(m, 0xa0)?; // mechTypes [0]
    d.wrap(outer, 0x30)?; // NegTokenInit
    d.wrap(outer, 0xa0)?; // negTokenInit [0]
    d.bytes(SPNEGO_OID)?;
    d.wrap(outer, 0x60)?; // GSS-API InitialContextToken
    let (s, e) = d.done();
    let n = e - s;
    out.get_mut(..n)?.copy_from_slice(&tmp[s..e]);
    Some(n)
}

/// A client's negTokenResp with its AUTHENTICATE message and a
/// mechListMIC, written at the start of `out`. Returns its length.
pub fn client_resp(out: &mut [u8], token: &[u8], mic: &[u8]) -> Option<usize> {
    let mut tmp = [0u8; 1024];
    let mut d = Der::new(&mut tmp);
    let outer = d.start;
    if !mic.is_empty() {
        let m = d.start;
        d.bytes(mic)?;
        d.wrap(m, 0x04)?;
        d.wrap(m, 0xa3)?;
    }
    let m = d.start;
    d.bytes(token)?;
    d.wrap(m, 0x04)?;
    d.wrap(m, 0xa2)?;
    d.wrap(outer, 0x30)?;
    d.wrap(outer, 0xa1)?;
    let (s, e) = d.done();
    let n = e - s;
    out.get_mut(..n)?.copy_from_slice(&tmp[s..e]);
    Some(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hint_round_trips() {
        let mut out = [0u8; 64];
        let n = init_hint(&mut out).unwrap();
        // Same shape as a client's negTokenInit without a token.
        let init = parse_init(&out[..n]).unwrap();
        assert!(init.ntlm_first);
        assert_eq!(init.mech_list.len(), 2 + NTLMSSP_OID.len());
        assert!(init.token.is_empty());
    }

    #[test]
    fn parses_a_client_init() {
        // negTokenInit listing Kerberos first, then NTLMSSP, with an NTLM
        // NEGOTIATE message as the token.
        let krb: &[u8] = &[0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x12, 0x01, 0x02, 0x02];
        let token = b"NTLMSSP\0\x01\0\0\0\x15\x82\x88\xe2";
        let mut list = [0u8; 64];
        list[0] = 0x30;
        list[1] = (krb.len() + NTLMSSP_OID.len()) as u8;
        list[2..2 + krb.len()].copy_from_slice(krb);
        list[2 + krb.len()..2 + krb.len() + NTLMSSP_OID.len()].copy_from_slice(NTLMSSP_OID);
        let list = &list[..2 + krb.len() + NTLMSSP_OID.len()];
        let mut body = [0u8; 128];
        let mut n = 0;
        let mut push = |b: &[u8]| {
            body[n..n + b.len()].copy_from_slice(b);
            n += b.len();
        };
        push(&[0xa0, list.len() as u8]);
        push(list);
        push(&[0xa2, (token.len() + 2) as u8, 0x04, token.len() as u8]);
        push(token);
        let mut blob = [0u8; 160];
        let mut m = 0;
        let mut put = |b: &[u8]| {
            blob[m..m + b.len()].copy_from_slice(b);
            m += b.len();
        };
        let inner = n + 2;
        put(&[0x60, (SPNEGO_OID.len() + inner + 2) as u8]);
        put(SPNEGO_OID);
        put(&[0xa0, inner as u8, 0x30, n as u8]);
        put(&body[..n]);
        let init = parse_init(&blob[..m]).unwrap();
        assert_eq!(init.token, token);
        assert_eq!(init.mech_list, list);
        assert!(!init.ntlm_first);
    }

    #[test]
    fn builds_and_reads_responses() {
        let mut out = [0u8; 600];
        let token = [0x42u8; 300];
        let n = resp(&mut out, ACCEPT_INCOMPLETE, true, &token, &[]).unwrap();
        assert_eq!(&out[..2], &[0xa1, 0x82]);
        let (t, mic) = parse_resp(&out[..n]).unwrap();
        assert_eq!(t, &token[..]);
        assert!(mic.is_empty());
        let n = resp(&mut out, ACCEPT_COMPLETED, false, &[], &[9; 16]).unwrap();
        let (t, mic) = parse_resp(&out[..n]).unwrap();
        assert!(t.is_empty());
        assert_eq!(mic, &[9; 16]);
        assert_eq!(&out[..9], &[0xa1, 0x1b, 0x30, 0x19, 0xa0, 0x03, 0x0a, 0x01, 0x00]);
        assert!(parse_resp(b"NTLMSSP\0rest").is_some());
        assert!(parse_init(&[0x60, 0x05, 1, 2]).is_none());
    }

    #[test]
    fn client_tokens_round_trip() {
        let mut out = [0u8; 256];
        let token = b"NTLMSSP\0\x01\0\0\0rest";
        let n = client_init(&mut out, token).unwrap();
        let init = parse_init(&out[..n]).unwrap();
        assert_eq!(init.token, token);
        assert_eq!(init.mech_list, CLIENT_MECH_LIST);
        assert!(init.ntlm_first);
        let mut hint = [0u8; 64];
        let h = init_hint(&mut hint).unwrap();
        assert_eq!(parse_init(&hint[..h]).unwrap().mech_list, CLIENT_MECH_LIST);
        let n = client_resp(&mut out, b"NTLMSSP\0\x03", &[1; 16]).unwrap();
        let (t, mic) = parse_resp(&out[..n]).unwrap();
        assert_eq!(t, b"NTLMSSP\0\x03");
        assert_eq!(mic, &[1; 16]);
    }
}
