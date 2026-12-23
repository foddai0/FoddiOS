//! What is removed from system text before it goes to Claude (ADR-0042):
//! the last three bytes of MAC addresses (the maker's OUI stays), the
//! user's name, paths outside the `FoddiOS` folder quoted in log lines
//! (`'Downloads/x.pdf'`, `'C:\x.txt'`), and unquoted paths on the user's
//! volumes (`/disk/...`, `/usb/...`, `/vol2/...`) or Windows drives
//! (`C:\...`), network paths (`\\host\share`), and in the lines of the
//! file-sharing servers (smbd, nfsd) every quoted name and client address,
//! which may be other people's, and in the Security Center's lines every
//! quoted name, which is a file. Diagnoses and the system tools' results (`system_events`,
//! `system_health`, `security_status`, `backup_status`, `network_devices`) pass through
//! [`redact`] in claude-d.

/// What a removed path or name becomes.
pub const PATH_REMOVED: &str = "<path removed>";
pub const USER_REMOVED: &str = "<user>";
/// What a quoted name in a file-sharing line (a file, a share, an account)
/// and a client's address there become.
pub const NAME_REMOVED: &str = "<name removed>";
pub const ADDRESS_REMOVED: &str = "<address>";

/// Servers whose lines name other people's files, shares, accounts,
/// machines and addresses: file sharing and remote access (LEG12), and
/// the display server, which quotes window titles.
const SHARING: [&[u8]; 5] = [b"smbd: ", b"nfsd: ", b"remoted: ", b"webadmin: ", b"display: "];

/// Whether the line so far comes from one of the `SHARING` servers, whose
/// quoted names and client addresses may be other people's.
fn sharing_line(line: &[u8]) -> bool {
    SHARING.iter().any(|s| line.windows(s.len()).any(|w| w == *s))
}

/// Whether the line so far comes from the Security Center: its quoted texts
/// are the user's files, also without a folder (in the quarantine or in the
/// root of the disk). Its addresses stay, as the analysis needs them.
fn security_line(line: &[u8]) -> bool {
    line.windows(11).any(|w| w == b"securityd: ")
}

/// Length of an IPv6 address starting at `b` (0 if none): hex digits and
/// colons with `::`, a hex letter or at least five colons (so a time such
/// as `21:05:00` is not one), and a dotted IPv4 tail allowed.
fn ipv6_at(b: &[u8]) -> usize {
    let len = b.iter().take_while(|c| c.is_ascii_hexdigit() || **c == b':' || **c == b'.').count();
    let mut s = &b[..len];
    while s.last().is_some_and(|c| *c == b'.' || *c == b':') && !s.ends_with(b"::") {
        s = &s[..s.len() - 1];
    }
    let colons = s.iter().filter(|c| **c == b':').count();
    let letters = s.iter().any(|c| c.is_ascii_alphabetic());
    let double = s.windows(2).any(|w| w == b"::");
    if colons >= 2 && (double || letters || colons >= 5) { s.len() } else { 0 }
}

/// Where the quoted text opened by `q` at `b[0]` closes: the first `q`
/// that is not followed by a letter or digit (so `'Mario's notes'` closes
/// at the last quote), before the line ends. `None` when it does not close.
fn closing_quote(b: &[u8], q: u8) -> Option<usize> {
    let line = b[1..].iter().position(|&c| c == b'\n').map_or(b.len(), |p| p + 1);
    (1..line).find(|&k| b[k] == q && !b.get(k + 1).is_some_and(|c| c.is_ascii_alphanumeric()))
}

/// Moves the close of a quoted file name past an apostrophe that is
/// followed by a space (LEG16): in `'Downloads/Mario' notes.pdf'` the first
/// close comes after `Mario`. Later quotes of the same kind on the line that
/// follow text (not a space, so not the opening quote of another name) and
/// are not followed by a letter or digit become the close instead.
fn extended_close(b: &[u8], q: u8, close: usize) -> usize {
    let line = b.iter().position(|&c| c == b'\n').unwrap_or(b.len());
    let mut close = close;
    for k in close + 1..line {
        if b[k] != q {
            continue;
        }
        if b[k - 1].is_ascii_whitespace() {
            break;
        }
        if !b.get(k + 1).is_some_and(|c| c.is_ascii_alphanumeric()) {
            close = k;
        }
    }
    close
}

/// Length of a dotted IPv4 address starting at `b` (0 if none), not
/// followed by another digit or a dot and a digit.
fn ipv4_at(b: &[u8]) -> usize {
    let mut k = 0;
    for part in 0..4 {
        let digits = b[k..].iter().take(3).take_while(|c| c.is_ascii_digit()).count();
        if digits == 0 {
            return 0;
        }
        k += digits;
        if part < 3 {
            if b.get(k) != Some(&b'.') {
                return 0;
            }
            k += 1;
        }
    }
    let more = b.get(k).is_some_and(|c| c.is_ascii_digit())
        || (b.get(k) == Some(&b'.') && b.get(k + 1).is_some_and(|c| c.is_ascii_digit()));
    if more { 0 } else { k }
}

fn is_hex(c: u8) -> bool {
    c.is_ascii_hexdigit()
}

/// Whether `b` starts with a MAC address `hh:hh:hh:hh:hh:hh` (or `-`).
fn mac_at(b: &[u8]) -> bool {
    if b.len() < 17 {
        return false;
    }
    let sep = b[2];
    if sep != b':' && sep != b'-' {
        return false;
    }
    (0..6).all(|i| is_hex(b[i * 3]) && is_hex(b[i * 3 + 1]))
        && (0..5).all(|i| b[i * 3 + 2] == sep)
        && b.get(17).is_none_or(|c| !is_hex(*c) && *c != sep)
}

/// Roots of the user's volumes: an unquoted path under one is removed.
const ROOTS: [&[u8]; 2] = [b"/disk/", b"/usb/"];

/// Length of an unquoted path of the user's starting at `b` (0 if none):
/// a volume path (`/disk/x`, `/usb/x`, `/vol2/x`; not the bare root and not
/// `FoddiOS/` under it) or a Windows drive path (`C:\x`, `C:/x`). A path
/// may hold spaces, so it ends only at a line end, a quote, a closing
/// bracket, `,` `;` `|` `>`, or ` (` or `: `; a final `.`, `:` or space
/// stays.
fn path_at(b: &[u8]) -> usize {
    let root = if let Some(r) = ROOTS.iter().find(|r| b.starts_with(r)) {
        r.len()
    } else if b.len() > 2 && b[0] == b'\\' && b[1] == b'\\' && b[2].is_ascii_alphanumeric() {
        // A network path: \\host\share\x.
        2
    } else if b.starts_with(b"/vol") {
        let digits = b[4..].iter().take_while(|c| c.is_ascii_digit()).count();
        if digits == 0 || b.get(4 + digits) != Some(&b'/') {
            return 0;
        }
        5 + digits
    } else if b.len() > 3
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && (b[2] == b'\\' || b[2] == b'/')
    {
        3
    } else {
        return 0;
    };
    let rest = &b[root..];
    let mut len = (0..rest.len())
        .find(|&k| {
            let c = rest[k];
            matches!(c, b'\n' | b'\r' | b'\'' | b'"' | b')' | b']' | b',' | b';' | b'|' | b'>')
                || (c == b' ' && rest.get(k + 1) == Some(&b'('))
                || (c == b':' && rest.get(k + 1) == Some(&b' '))
        })
        .unwrap_or(rest.len());
    while len > 0 && matches!(rest[len - 1], b'.' | b':' | b' ' | b'\t') {
        len -= 1;
    }
    let path = &rest[..len];
    if (path.starts_with(b"FoddiOS/") || path.starts_with(b"FoddiOS\\")) && !has_dotdot(path) {
        return 0;
    }
    if len == 0 { 0 } else { root + len }
}

/// Whether a path climbs out of its folder (`..`), which would defeat the
/// exception for FoddiOS's own files.
fn has_dotdot(path: &[u8]) -> bool {
    path.windows(2).any(|w| w == b"..")
}

/// Writes `text` into `out` with MAC addresses masked, `user` (when two
/// letters or longer; under four only as a whole word; any ASCII case)
/// replaced, quoted paths (single or double quotes) outside `FoddiOS/`,
/// unquoted paths on the user's volumes or drives and network paths
/// removed, and in the lines of the file-sharing and remote-access servers
/// every quoted name, the rest of the line after an unclosed quote, and
/// IPv4 and IPv6 addresses removed. Returns the length written; the text is cut when `out` is
/// full, never in the middle of a character.
pub fn redact(text: &str, user: &str, out: &mut [u8]) -> usize {
    clean(text, user, false, out)
}

/// As [`redact`], with every IPv4 and IPv6 address removed too, whichever
/// program's line it is in: for what is sent without the user asking (the
/// diagnoses, ADR-0034).
pub fn redact_addresses(text: &str, user: &str, out: &mut [u8]) -> usize {
    clean(text, user, true, out)
}

fn clean(text: &str, user: &str, addresses: bool, out: &mut [u8]) -> usize {
    let b = text.as_bytes();
    let user = user.trim().as_bytes();
    let mut n = 0;
    let mut put = |s: &[u8], n: &mut usize| -> bool {
        if *n + s.len() > out.len() {
            return false;
        }
        out[*n..*n + s.len()].copy_from_slice(s);
        *n += s.len();
        true
    };
    let mut i = 0;
    let mut line_start = 0;
    while i < b.len() {
        let prev_hex = i > 0 && (is_hex(b[i - 1]) || b[i - 1] == b':');
        if !prev_hex && mac_at(&b[i..]) {
            if !put(&b[i..i + 9], &mut n)
                || !put(if b[i + 2] == b'-' { b"xx-xx-xx" } else { b"xx:xx:xx" }, &mut n)
            {
                break;
            }
            i += 17;
            continue;
        }
        // Short names only as a whole word ("Al" must not mangle "Also");
        // longer ones wherever they appear ("valerio1990"), any case.
        let word = |c: Option<&u8>| c.is_some_and(|c| c.is_ascii_alphanumeric() || *c >= 0x80);
        let short = user.len() < 4;
        if user.len() >= 2
            && b.len() - i >= user.len()
            && b[i..i + user.len()].eq_ignore_ascii_case(user)
            && (!short || (!(i > 0 && word(b.get(i - 1))) && !word(b.get(i + user.len()))))
        {
            if !put(USER_REMOVED.as_bytes(), &mut n) {
                break;
            }
            i += user.len();
            continue;
        }
        let opens = i == 0 || !b[i - 1].is_ascii_alphanumeric();
        if (b[i] == b'\'' || b[i] == b'"') && opens {
            // A quoted path: 'Downloads/x.pdf', '/disk/x' or "C:\a b\x".
            let q = b[i];
            let line = &b[line_start..i];
            let sharing = sharing_line(line) || security_line(line);
            match closing_quote(&b[i..], q) {
                Some(close) => {
                    // A name with an apostrophe before a space may go on
                    // past the first close (LEG16): use the longer span
                    // when it is a path or the line is a file-sharing one.
                    let ext = extended_close(&b[i..], q, close);
                    let slash = |t: &[u8]| t.contains(&b'/') || t.contains(&b'\\');
                    let close = if sharing || slash(&b[i + 1..i + ext]) { ext } else { close };
                    let inner = &b[i + 1..i + close];
                    let pathlike = slash(inner);
                    let system = inner.starts_with(b"FoddiOS/") && !has_dotdot(inner);
                    // In a file-sharing line every quoted text is a file, a
                    // share, an account or a machine, maybe someone else's.
                    if !system && (pathlike || sharing) {
                        let quote = [q];
                        let removed = if pathlike { PATH_REMOVED } else { NAME_REMOVED };
                        if !put(&quote, &mut n)
                            || !put(removed.as_bytes(), &mut n)
                            || !put(&quote, &mut n)
                        {
                            break;
                        }
                        i += close + 1;
                        continue;
                    }
                }
                None if sharing => {
                    // Unclosed: the rest of the line may be a name.
                    let rest = b[i..].iter().position(|&c| c == b'\n').unwrap_or(b.len() - i);
                    if !put(&[q], &mut n) || !put(NAME_REMOVED.as_bytes(), &mut n) {
                        break;
                    }
                    i += rest;
                    continue;
                }
                None => {}
            }
        }
        // An unquoted path, at the start of a word.
        let starts_word = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'/');
        if starts_word {
            let len = path_at(&b[i..]);
            if len > 0 {
                if !put(PATH_REMOVED.as_bytes(), &mut n) {
                    break;
                }
                i += len;
                continue;
            }
        }
        // An address: a client's in a file-sharing line, or any (also in
        // `http://192.168.1.5/`).
        if starts_word || (addresses && b[i - 1] == b'/') {
            let len = match ipv6_at(&b[i..]) {
                0 => ipv4_at(&b[i..]),
                v6 => v6,
            };
            if len > 0
                && (i == 0 || b[i - 1] != b'.')
                && (addresses || sharing_line(&b[line_start..i]))
            {
                if !put(ADDRESS_REMOVED.as_bytes(), &mut n) {
                    break;
                }
                i += len;
                continue;
            }
        }
        // One whole character.
        let mut end = i + 1;
        while end < b.len() && !text.is_char_boundary(end) {
            end += 1;
        }
        if !put(&b[i..end], &mut n) {
            break;
        }
        if b[i] == b'\n' {
            line_start = end;
        }
        i = end;
    }
    n
}

/// The user's name from the shell's profile file (`name=` line).
pub fn profile_name(profile: &str) -> &str {
    profile.lines().find_map(|l| l.strip_prefix("name=")).map_or("", str::trim)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(text: &str, user: &str) -> ([u8; 512], usize) {
        let mut out = [0u8; 512];
        let n = redact(text, user, &mut out);
        (out, n)
    }

    #[test]
    fn macs_keep_the_maker() {
        let (o, n) = run("netd: lan: found 10.0.2.2 (52:55:0a:00:02:02, QEMU user network)", "");
        assert_eq!(&o[..n], b"netd: lan: found 10.0.2.2 (52:55:0a:xx:xx:xx, QEMU user network)");
        let (o, n) = run("44-19-B6-01-02-03 cam", "");
        assert_eq!(&o[..n], b"44-19-B6-xx-xx-xx cam");
        // IPv6 addresses and longer hex runs are left alone.
        let (o, n) = run("fe80::5054:ff:fe12:3456 and 52:55:0a:00:02:02:07", "");
        assert_eq!(&o[..n], b"fe80::5054:ff:fe12:3456 and 52:55:0a:00:02:02:07");
    }

    #[test]
    fn user_and_paths() {
        let (o, n) = run(
            "shell: signed in as 'Valerio'\nsecurityd: warning: malicious file 'Downloads/eicar.com' moved as 'FoddiOS/quarantine/1'",
            "Valerio",
        );
        assert_eq!(
            core::str::from_utf8(&o[..n]).unwrap(),
            "shell: signed in as '<user>'\nsecurityd: warning: malicious file '<path removed>' moved as 'FoddiOS/quarantine/1'"
        );
        let (o, n) = run(
            "securityd: warning: suspicious file 'invoice.pdf.exe' (x) moved to the quarantine as '20261221-101500-invoice.pdf.exe' on 10.0.2.2",
            "",
        );
        assert_eq!(
            core::str::from_utf8(&o[..n]).unwrap(),
            "securityd: warning: suspicious file '<name removed>' (x) moved to the quarantine as '<name removed>' on 10.0.2.2"
        );
        // The quarantine in the security report.
        let (o, n) = run(
            "quarantined: '/disk/FoddiOS/quarantine/1-a.pdf' from '/disk/Downloads/a.pdf' at 10",
            "",
        );
        assert_eq!(&o[..n], b"quarantined: '<path removed>' from '<path removed>' at 10");
        // Only whole words: a short name is left inside longer words.
        let (o, n) = run("Al: Also Al's [Al]", "Al");
        assert_eq!(&o[..n], b"<user>: Also <user>'s [<user>]");
        let (o, n) = run("ValerioPC valerio1990 VALERIO", "Valerio");
        assert_eq!(&o[..n], b"<user>PC <user>1990 <user>");
        // A one-letter name would remove too much: left alone.
        let (o, n) = run("a b", "a");
        assert_eq!(&o[..n], b"a b");
        assert_eq!(profile_name("lang=it\nname=Valerio\n"), "Valerio");
    }

    #[test]
    fn window_titles() {
        let (o, n) = run("display: window 'Letter to Mario' shown", "");
        assert_eq!(&o[..n], b"display: window '<name removed>' shown");
    }

    #[test]
    fn unquoted_paths() {
        let (o, n) = run(
            "xnote.exe: saved 27 bytes to C:\\xnote.txt\nfs-check: /disk/Progetti (dir), /usb/a b. /vol2/x: ok",
            "",
        );
        assert_eq!(
            core::str::from_utf8(&o[..n]).unwrap(),
            "xnote.exe: saved 27 bytes to <path removed>\nfs-check: <path removed> (dir), <path removed>: ok"
        );
        // Spaces inside paths, double quotes, paths after punctuation, and
        // a way out of the FoddiOS folder.
        let (o, n) = run(
            "a C:\\Users\\Mario Rossi\\cartella clinica.pdf\nb \"C:\\Program Files\\x.pdf\" ok\nfs-check:/disk/P\n<C:\\x.txt>\n/disk/FoddiOS/../Privato/x\n'FoddiOS/../y/z'\n/disk/FoddiOS/log then /disk/Privato",
            "",
        );
        assert_eq!(
            core::str::from_utf8(&o[..n]).unwrap(),
            "a <path removed>\nb \"<path removed>\" ok\nfs-check:<path removed>\n<<path removed>>\n<path removed>\n'<path removed>'\n/disk/FoddiOS/log then <path removed>"
        );
        // Roots, system files and other text are left alone.
        let (o, n) = run(
            "terminal: ready in /disk; /disk/FoddiOS/journal x:y /volume/a http://h/disk/a",
            "",
        );
        assert_eq!(
            &o[..n],
            b"terminal: ready in /disk; /disk/FoddiOS/journal x:y /volume/a http://h/disk/a"
        );
        // Quoted Windows paths too.
        let (o, n) = run("winrun: opened 'C:\\xnote.txt' with Files", "");
        assert_eq!(&o[..n], b"winrun: opened '<path removed>' with Files");
    }

    #[test]
    fn file_sharing_lines() {
        let (o, n) = run(
            "smbd: ready, share \\\\192.168.1.20\\Disk\nsmbd: connection from 192.168.1.7\nsmbd: wrong password for 'anna'\nsmbd: deleted 'tax.pdf'\nnfsd: connection from 10.0.2.2 refused (NFS not allowed for it)\nnetd: lan: found 10.0.2.2 'cam'\nopen \\\\nas\\Mario\\x.txt",
            "",
        );
        assert_eq!(
            core::str::from_utf8(&o[..n]).unwrap(),
            "smbd: ready, share <path removed>\nsmbd: connection from <address>\nsmbd: wrong password for '<name removed>'\nsmbd: deleted '<name removed>'\nnfsd: connection from <address> refused (NFS not allowed for it)\nnetd: lan: found 10.0.2.2 'cam'\nopen <path removed>"
        );
        // Versions and longer numbers are not addresses.
        let (o, n) = run("smbd: 1.2.3.4.5 and 1.2.3.4567 SMB 3.1.1", "");
        assert_eq!(&o[..n], b"smbd: 1.2.3.4.5 and 1.2.3.4567 SMB 3.1.1");
    }

    #[test]
    fn names_and_addresses_of_others() {
        let (o, n) = run(
            "smbd: deleted 'Mario's notes.pdf'\nsecurityd: file 'Downloads/Mario's x.pdf' ok\nremoted: 'Anna-PC' connected from fe80::1234:5678:9abc:def0, 'anna' signed in\nwebadmin: user 'luca' added\nsmbd: renamed 'a\nnfsd: '/Disk/Mario' mounted\nsmbd: at 21:05:00 from ::ffff:10.0.2.2",
            "",
        );
        assert_eq!(
            core::str::from_utf8(&o[..n]).unwrap(),
            "smbd: deleted '<name removed>'\nsecurityd: file '<path removed>' ok\nremoted: '<name removed>' connected from <address>, '<name removed>' signed in\nwebadmin: user '<name removed>' added\nsmbd: renamed '<name removed>\nnfsd: '<path removed>' mounted\nsmbd: at 21:05:00 from <address>"
        );
        // Apostrophes inside words are not quotes.
        let (o, n) = run("healthd: it's fine, l'ora 'x'", "");
        assert_eq!(&o[..n], b"healthd: it's fine, l'ora 'x'");
    }

    #[test]
    fn apostrophe_before_a_space() {
        // LEG16: the first quote followed by a space does not end the name.
        let (o, n) = run(
            "securityd: file 'Downloads/Mario' notes.pdf' ok\nsmbd: deleted 'Anna' tax.pdf' and 'b.txt'\nfs-check: 'Documents/x' and 'Documents/y' done\nhealthd: 'Mario' files/notes.pdf' checked",
            "",
        );
        assert_eq!(
            core::str::from_utf8(&o[..n]).unwrap(),
            "securityd: file '<path removed>' ok\nsmbd: deleted '<name removed>' and '<name removed>'\nfs-check: '<path removed>' and '<path removed>' done\nhealthd: '<path removed>' checked"
        );
    }

    #[test]
    fn all_addresses() {
        let text = "securityd: warning: high risk on 192.168.1.20 port 23\nnetd: port scan from fe80::1234:5678:9abc:def0 at 21:05:00\nNVD lists 2 for Cam (10.0.2.2), http://10.0.2.2:80/x, FoddiOS 1.1.0";
        let mut out = [0u8; 512];
        let n = redact_addresses(text, "", &mut out);
        assert_eq!(
            core::str::from_utf8(&out[..n]).unwrap(),
            "securityd: warning: high risk on <address> port 23\nnetd: port scan from <address> at 21:05:00\nNVD lists 2 for Cam (<address>), http://<address>:80/x, FoddiOS 1.1.0"
        );
    }

    #[test]
    fn cut_on_character_boundary() {
        let mut out = [0u8; 4];
        let n = redact("abè€", "", &mut out);
        assert_eq!(&out[..n], "abè".as_bytes());
    }
}
