use std::collections::VecDeque;

use foddi_calendar::Tz;
use foddi_online::{Response, Web};

use crate::compose::{self, Draft};
use crate::imap::{self, Imap};
use crate::mime::{Attachment, parse};
use crate::smtp::{self, Smtp};
use crate::*;

/// A server that says its part of a conversation: what it expects (the
/// start of what the client sends) and what it answers.
struct Script {
    steps: VecDeque<(&'static [u8], Vec<u8>)>,
    ready: VecDeque<u8>,
    got: Vec<u8>,
}

fn script(hello: &str, steps: &[(&'static str, &str)]) -> Script {
    Script {
        steps: steps.iter().map(|(a, b)| (a.as_bytes(), b.as_bytes().to_vec())).collect(),
        ready: hello.bytes().collect(),
        got: Vec::new(),
    }
}

impl Stream for &mut Script {
    fn send(&mut self, data: &[u8]) -> Result<(), Error> {
        let (want, answer) = self.steps.pop_front().expect("more was sent than expected");
        assert!(
            data.starts_with(want),
            "sent {:?}, not {:?}",
            String::from_utf8_lossy(data),
            String::from_utf8_lossy(want)
        );
        self.got.extend_from_slice(data);
        self.ready.extend(answer);
        Ok(())
    }

    fn recv(&mut self, out: &mut [u8]) -> Result<usize, Error> {
        // In small pieces, to cut lines anywhere.
        let n = out.len().min(self.ready.len()).min(7);
        out[..n].iter_mut().for_each(|b| *b = self.ready.pop_front().unwrap());
        Ok(n)
    }
}

const LOGIN: [(&str, &str); 4] = [
    ("F1 CAPABILITY\r\n", "* CAPABILITY IMAP4rev1 AUTH=PLAIN\r\nF1 OK\r\n"),
    ("F2 AUTHENTICATE PLAIN\r\n", "+ \r\n"),
    // "\0anna\0pass word"
    ("AGFubmEAcGFzcyB3b3Jk\r\n", "F2 OK done\r\n"),
    ("F3 CAPABILITY\r\n", "* CAPABILITY IMAP4rev1 MOVE UIDPLUS\r\nF3 OK\r\n"),
];

fn session(more: &[(&'static str, &str)]) -> Script {
    script("* OK hello\r\n", &[&LOGIN[..], more].concat())
}

#[test]
fn imap_reads_a_folder() {
    let head = "From: =?utf-8?Q?Marta_Citt=C3=A0?= <marta@example.com>\r\n\
                Subject: =?utf-8?B?UGVyY2jDqQ==?=\r\nDate: Mon, 21 Dec 2026 10:00:00 +0100\r\n\
                Content-Type: multipart/mixed; boundary=x\r\n\r\n";
    let list = format!(
        "* 3 FETCH (UID 41 FLAGS (\\Seen) INTERNALDATE \"21-Dec-2026 09:00:00 +0000\" \
         BODY[HEADER.FIELDS (DATE FROM TO SUBJECT CONTENT-TYPE)] {{{}}}\r\n{head})\r\n\
         * 4 FETCH (UID 42 FLAGS () INTERNALDATE \"21-Dec-2026 10:30:00 +0000\" \
         BODY[HEADER.FIELDS (DATE FROM TO SUBJECT CONTENT-TYPE)] {{2}}\r\n\r\n)\r\nF6 OK\r\n",
        head.len()
    );
    let mut s = session(&[
        (
            "F4 LIST \"\" \"*\"\r\n",
            "* LIST (\\HasNoChildren) \"/\" \"Lavoro/Citt&AOA-\"\r\n\
             * LIST (\\Noselect) \"/\" \"Lavoro\"\r\n\
             * LIST (\\Trash) \"/\" Bin\r\n* LIST () \"/\" \"Sent Items\"\r\n\
             * LIST () \"/\" INBOX\r\nF4 OK\r\n",
        ),
        (
            "F5 SELECT \"INBOX\"\r\n",
            "* 4 EXISTS\r\n* OK [UIDVALIDITY 7] fine (really\r\nF5 OK [READ-WRITE]\r\n",
        ),
        ("F6 FETCH 3:4 (UID FLAGS", &list),
        (
            "F7 UID FETCH 42 (UID BODY.PEEK[])",
            "* 4 FETCH (UID 42 BODY[] {4}\r\na\r\nb)\r\nF7 OK\r\n",
        ),
        ("F8 UID STORE 42 +FLAGS.SILENT (\\Seen)\r\n", "F8 OK\r\n"),
        ("F9 UID MOVE 42 \"Bin\"\r\n", "* 4 EXPUNGE\r\nF9 OK\r\n"),
        ("F10 LOGOUT\r\n", "* BYE\r\nF10 OK\r\n"),
    ]);
    let mut c = Imap::connect(&mut s, "anna", "pass word").unwrap();
    let f = c.folders().unwrap();
    let names: Vec<_> = f.iter().map(|f| (f.name.as_str(), f.role)).collect();
    assert_eq!(
        names,
        [
            ("INBOX", Role::Inbox),
            ("Sent Items", Role::Sent),
            ("Bin", Role::Trash),
            ("Città", Role::Other)
        ]
    );
    let p = c.list("INBOX", 0, 2).unwrap();
    assert_eq!((p.total, p.messages.len()), (4, 2));
    assert_eq!((p.messages[0].id.as_str(), p.messages[0].seen), ("7.42", false));
    let m = &p.messages[1];
    assert_eq!((m.from.name.as_str(), m.subject.as_str()), ("Marta Città", "Perché"));
    assert!(m.seen && m.attachments);
    assert_eq!(p.messages[0].date - m.date, 5400);
    assert_eq!(c.fetch("INBOX", "7.42").unwrap(), b"a\r\nb");
    // Another numbering: the message is not touched.
    assert_eq!(c.mark("INBOX", "6.42", Mark::Seen(true)), Err(Error::Changed));
    c.mark("INBOX", "7.42", Mark::Seen(true)).unwrap();
    c.move_to("INBOX", "7.42", "Bin").unwrap();
    c.close();
    assert!(s.steps.is_empty());
}

#[test]
fn imap_refuses_what_it_should() {
    let bad = [LOGIN[0], LOGIN[1], (LOGIN[2].0, "F2 NO [AUTHENTICATIONFAILED] no\r\n")];
    let mut s = script("* OK\r\n", &bad);
    assert_eq!(Imap::connect(&mut s, "anna", "pass word").err(), Some(Error::SignIn));
    // Never a command inside a name.
    let mut s = session(&[]);
    let mut c = Imap::connect(&mut s, "anna", "pass word").unwrap();
    assert_eq!(c.list("a\r\nF9 LOGOUT", 0, 5), Err(Error::NotFound));
    // A size nobody would send.
    let mut s = session(&[("F4 SELECT", "* 1 FETCH (BODY[] {99999999999}\r\n")]);
    let mut c = Imap::connect(&mut s, "anna", "pass word").unwrap();
    assert_eq!(c.list("INBOX", 0, 5), Err(Error::TooBig));
    assert!(imap::values("((((((((((((((((((((".as_bytes()).is_none());
    assert_eq!(imap::folder_name("A&-B &AOg-"), "A&B è");
}

#[test]
fn smtp_sends() {
    let mut s = script(
        "220 hello\r\n",
        &[
            ("EHLO [127.0.0.1]\r\n", "250-hi\r\n250-SIZE 1000\r\n250 AUTH LOGIN PLAIN\r\n"),
            ("AUTH PLAIN AGFubmEAcGFzcyB3b3Jk\r\n", "235 ok\r\n"),
            ("MAIL FROM:<anna@example.com>\r\n", "250 ok\r\n"),
            ("RCPT TO:<bruno@example.org>\r\n", "250 ok\r\n"),
            ("DATA\r\n", "354 go\r\n"),
            ("Subject: x\r\n\r\n..dot\r\nend\r\n.\r\n", "250 taken\r\n"),
            ("MAIL FROM:<anna@example.com>\r\n", "250 ok\r\n"),
            ("RCPT TO:<nobody@example.org>\r\n", "550 no such user\r\n"),
        ],
    );
    let mut c = Smtp::connect(&mut s, false, "anna", "pass word").unwrap();
    let raw = b"Subject: x\n\n.dot\r\nend\r\n";
    c.deliver("anna@example.com", &["bruno@example.org"], raw).unwrap();
    let r = c.deliver("anna@example.com", &["nobody@example.org"], raw);
    assert_eq!(r, Err(Error::NotFound));
    let r = c.deliver("anna@example.com", &["a@b.c>\r\nRCPT TO:<x@y.z"], raw);
    assert_eq!(r, Err(Error::NotFound));
    // No way to hide a second message in the first one.
    assert_eq!(smtp::stuffed(b"a\r.\r\n.\nb"), b"a.\r\n..\r\nb\r\n.\r\n");
}

#[test]
fn starttls_is_not_optional() {
    let ehlo = "EHLO [127.0.0.1]\r\n";
    let mut s = script("220 hi\r\n", &[(ehlo, "250 AUTH PLAIN\r\n")]);
    assert_eq!(smtp::start_tls(&mut s).err(), Some(Error::Tls));
    let ok = [(ehlo, "250-hi\r\n250 STARTTLS\r\n"), ("STARTTLS\r\n", "220 go\r\n")];
    assert!(smtp::start_tls(&mut script("220 hi\r\n", &ok)).is_ok());
    // Text slipped in before the encryption.
    struct Whole(Script);
    impl Stream for Whole {
        fn send(&mut self, d: &[u8]) -> Result<(), Error> {
            (&mut self.0).send(d)
        }
        fn recv(&mut self, out: &mut [u8]) -> Result<usize, Error> {
            let n = out.len().min(self.0.ready.len());
            out[..n].iter_mut().for_each(|b| *b = self.0.ready.pop_front().unwrap());
            Ok(n)
        }
    }
    let evil = [ok[0], ("STARTTLS\r\n", "220 go\r\n250 fake\r\n")];
    assert_eq!(smtp::start_tls(Whole(script("220 hi\r\n", &evil))).err(), Some(Error::Tls));
}

fn draft() -> Draft {
    Draft {
        from: Address { name: "Anna Rossi".into(), email: "anna@example.com".into() },
        to: compose::receivers("Bruno Città <bruno@example.org>, carla@example.org").unwrap(),
        bcc: compose::receivers("hidden@example.org").unwrap(),
        subject: "Perché no? Una riga lunga abbastanza da dover essere divisa in più parole".into(),
        text: "Ciao,\n\n.punto e = uguale \nè una riga molto lunga che non sta in settantasei \
               caratteri e va quindi divisa in due\n"
            .into(),
        attachments: vec![Attachment {
            name: "relazione è pronta.pdf".into(),
            kind: "application/pdf".into(),
            data: (0..=255).collect(),
        }],
        ..Draft::default()
    }
}

#[test]
fn what_is_written_reads_back() {
    let d = draft();
    let raw = compose::write(&d, 1_797_846_605, "abc123", false);
    let text = String::from_utf8(raw.clone()).unwrap();
    assert!(text.is_ascii() && text.lines().all(|l| l.len() <= 100), "{text}");
    assert!(!text.contains("hidden@"));
    assert!(String::from_utf8(compose::write(&d, 0, "a", true)).unwrap().contains("Bcc: hidden@"));
    let m = parse(&raw);
    assert_eq!((m.from, m.to, m.subject), (d.from.clone(), d.to.clone(), d.subject.clone()));
    assert_eq!(m.date, 1_797_846_605);
    assert_eq!(m.message_id, "<abc123@example.com>");
    assert_eq!(m.text, d.text.trim_end());
    assert_eq!(m.attachments, d.attachments);
    // Nothing typed can add a field.
    let evil = Draft { subject: "a\r\nBcc: x@y.z".into(), ..d };
    let text = String::from_utf8(compose::write(&evil, 0, "a", false)).unwrap();
    assert!(!text.lines().any(|l| l.starts_with("Bcc")));
}

#[test]
fn reads_what_others_write() {
    let raw = "From: \"Rossi, Anna\" <anna@example.com>\r\n\
        To: Amici: b@example.org, c@example.org (Carla);\r\n\
        Subject: =?iso-8859-1?Q?Caff=E8?= =?utf-8?B?IPCf?= =?utf-8?B?mIA=?=\r\n\
        Content-Type: multipart/mixed; boundary=\"b 1\"\r\n\r\nignored\r\n--b 1\r\n\
        Content-Type: multipart/alternative; boundary=b2\r\n\r\n--b2\r\n\
        Content-Type: text/plain; charset=windows-1252\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\n\
        costa 5 =80, co=\r\nme sempre\r\n--b2\r\nContent-Type: text/html\r\n\r\n<b>no</b>\r\n--b2\r\n\
        Content-Type: text/calendar; method=REQUEST\r\n\r\nBEGIN:VCALENDAR\r\n--b2--\r\n--b 1\r\n\
        Content-Type: application/octet-stream\r\nContent-Disposition: attachment;\r\n \
        filename*0*=utf-8''citt%C3%A0%20; filename*1=\"nuova.zip\"\r\n\
        Content-Transfer-Encoding: base64\r\n\r\nAAEC\r\n--b 1\r\n\
        Content-Type: image/png; name=\"../../logo.png\"\r\nContent-Disposition: attachment\r\n\r\nx\r\n--b 1--\r\n";
    let m = parse(raw.as_bytes());
    assert_eq!((m.from.name.as_str(), m.subject.as_str()), ("Rossi, Anna", "Caffè 😀"));
    assert_eq!(m.to.len(), 2);
    assert_eq!(m.to[1], Address { name: "Carla".into(), email: "c@example.org".into() });
    assert_eq!(m.text, "costa 5 €, come sempre");
    assert_eq!(m.calendars, ["BEGIN:VCALENDAR"]);
    let names: Vec<_> = m.attachments.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, ["città nuova.zip", "logo.png"]);
    assert_eq!(m.attachments[0].data, [0, 1, 2]);
    // Parts without end, inside each other.
    let mut deep = String::new();
    for i in 0..500 {
        deep.push_str(&format!("Content-Type: multipart/mixed; boundary=b{i}\r\n\r\n--b{i}\r\n"));
    }
    parse(deep.as_bytes());
    for b in [&b""[..], b"\n", b":\n\n", b"Content-Type: multipart/mixed; boundary=\n\n--\n--"] {
        parse(b);
    }
    assert_eq!(mime::file_name("fat\u{202e}fdp.exe"), "fatfdp.exe");
}

#[test]
fn html_becomes_text() {
    let page = "<html><head><title>x</title><style>p{}</style></head><body><p>Ciao&nbsp;Anna,</p>\
        <p>vai su <a href=\"https://bank.example@evil.example/x\">bank.example</a><br>ora</p>\
        <img src=\"https://spy.example/p.gif\"><ul><li>uno<li>due</ul><script>alert(1)</script>\
        &egrave; &#8364; 1 < 2</body>";
    let t = html::text(page);
    assert_eq!(
        t,
        "Ciao Anna,\n\nvai su bank.example [evil.example]\nora\n\n• uno\n• due\n\nè € 1 < 2"
    );
    for bad in ["<", "<a", "<a href=\"", "<!--", "&", "&#x110000;", "<style>", "&#;", "<a href=''>"]
    {
        html::text(bad);
    }
}

#[test]
fn answers() {
    let me = Address { name: "Anna".into(), email: "anna@example.com".into() };
    let m = Message {
        from: Address { name: "B".into(), email: "b@example.org".into() },
        to: compose::receivers("ANNA@example.com, c@example.org").unwrap(),
        cc: compose::receivers("b@example.org, d@example.org").unwrap(),
        subject: "RE: Re: Fw: ciao".into(),
        text: "uno\n> due".into(),
        message_id: "<1@x>".into(),
        ..Message::default()
    };
    let d = compose::answer(&m, &me, true, "B wrote:");
    assert_eq!(compose::show(&d.to), "B <b@example.org>");
    assert_eq!(compose::show(&d.cc), "c@example.org, d@example.org");
    assert_eq!(
        (d.subject.as_str(), d.text.as_str()),
        ("Re: ciao", "\n\nB wrote:\n> uno\n>> due\n")
    );
    assert_eq!(d.references, ["<1@x>"]);
    assert_eq!(compose::receivers("a@example.org, bad").unwrap_err(), "bad");
}

type Message = mime::Message;

struct Fake(Vec<(&'static str, u16, &'static str)>, Vec<String>);

impl Web for Fake {
    fn send(
        &mut self,
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> Result<Response, Error> {
        assert!(headers.contains(&("Authorization", "Bearer t")));
        let line = format!("{method} {}", url.strip_prefix(graph::API).unwrap());
        self.1.push(format!("{line} {}", String::from_utf8_lossy(body)));
        let hit = self.0.iter().find(|x| line.starts_with(x.0));
        let (_, status, body) = *hit.unwrap_or(&("", 404, ""));
        Ok(Response { status, location: None, etag: None, body: body.as_bytes().to_vec() })
    }
}

#[test]
fn microsoft() {
    let mut web = Fake(
        vec![
            ("GET /me/mailFolders/inbox?", 200, r#"{"id":"I=","displayName":"Posta in arrivo"}"#),
            (
                "GET /me/mailFolders?",
                200,
                r#"{"value":[{"id":"I=","displayName":"x"},{"id":"P","displayName":"Progetti"}]}"#,
            ),
            (
                "GET /me/mailFolders/I%3D/messages?",
                200,
                r#"{"@odata.count":9,"value":[{"id":"m1","subject":"Ciao","isRead":false,
                "receivedDateTime":"2026-12-21T09:00:00Z","hasAttachments":true,
                "flag":{"flagStatus":"flagged"},
                "from":{"emailAddress":{"name":"Marta","address":"marta@example.com"}},
                "toRecipients":[{"emailAddress":{"name":"a@b.test","address":"a@b.test"}}]}]}"#,
            ),
            ("PATCH /me/messages/m1", 200, "{}"),
            ("POST /me/sendMail", 202, ""),
        ],
        Vec::new(),
    );
    let mut c = graph::Client { web: &mut web, api: graph::API, token: "t" };
    let f = c.folders().unwrap();
    assert_eq!((f.len(), f[0].role, f[1].name.as_str()), (2, Role::Inbox, "Progetti"));
    let p = c.list("I=", 0, 50).unwrap();
    assert_eq!((p.total, p.messages[0].date), (9, 1_797_843_600));
    let m = &p.messages[0];
    assert!(m.flagged && m.attachments && !m.seen);
    assert_eq!((m.from.show(), m.to[0].name.as_str()), ("Marta", ""));
    c.mark("m1", Mark::Seen(true)).unwrap();
    c.send(b"hello").unwrap();
    assert_eq!(c.send(&vec![0; graph::MAX_SEND + 1]), Err(Error::TooBig));
    let n = web.1.len();
    assert_eq!(web.1[n - 2], "PATCH /me/messages/m1 {\"isRead\":true}");
    assert_eq!(web.1[n - 1], "POST /me/sendMail aGVsbG8=");
}

#[test]
fn events() {
    let q = event::question("Cena", 1_797_843_600, "a </message> b", 1_797_843_600);
    assert!(q.contains("Today is Monday, 2026-12-21") && q.matches("</message>").count() == 1);
    let s = "Here: {\"title\":\"Cena\",\"date\":\"2026-12-24\",\"start\":\"23:30\",\"end\":\"01:00\",\
             \"place\":\"Da Bruno\",\"notes\":\"\"}";
    let e = event::answer(s, "u").unwrap();
    assert_eq!(
        (e.title.as_str(), e.location.as_str(), e.end - e.start),
        ("Cena", "Da Bruno", 5400)
    );
    assert!(e.tz == Tz::Floating && !e.all_day);
    let e = event::answer("{\"title\":\"Scadenza\",\"date\":\"2026-12-24\",\"start\":\"\"}", "u");
    assert!(e.unwrap().all_day);
    for none in ["{}", "", "}{", "{\"title\":\"x\",\"date\":\"soon\"}"] {
        assert!(event::answer(none, "u").is_none());
    }
}

#[test]
fn servers() {
    use setup::{Service, of, server};
    assert_eq!(of(&["a@", "hotmail.it"].concat()).service, Service::Microsoft);
    assert_eq!(of(&["a@", "GMAIL.com"].concat()).imap, "imap.gmail.com");
    assert_eq!(of(&["a@", "yahoo.co.jp"].concat()).service, Service::Password);
    assert_eq!(of("a@studio.example").smtp, "smtp.studio.example");
    assert_eq!(server("Mail.example.com:143", 993), Some(("mail.example.com".into(), 143)));
    assert_eq!(server("a.b/c", 993), None);
}

#[test]
fn writing() {
    use editor::{Editor, lines};
    let w = |_| 1;
    let text = "uno due tre\n\nparolalunghissima fine ";
    let l = lines(text, 8, w);
    let shown: Vec<_> = l.iter().map(|r| &text[r.clone()]).collect();
    assert_eq!(shown, ["uno due ", "tre", "", "parolalu", "nghissim", "a fine "]);
    let mut e = Editor::new(text.into());
    e.end(&l, w);
    assert_eq!((e.at, e.line(&l)), (7, 0));
    e.go(&l, 1, w);
    assert_eq!((e.at, e.line(&l)), (11, 1));
    e.go(&l, 9, w);
    assert_eq!(e.line(&l), 5);
    e.at = 3;
    e.insert("è\r\n", 1000);
    assert!(e.text.starts_with("unoè\n due"));
    e.backspace();
    e.backspace();
    e.delete();
    assert!(e.text.starts_with("unodue") && e.at == 3);
    e.home(&l);
    e.left();
    e.backspace();
    assert_eq!(e.at, 0);
    assert_eq!(lines("", 5, w).as_slice(), core::slice::from_ref(&(0..0)));
}

// ---- notifications

fn listed(id: &str, date: i64, seen: bool) -> Summary {
    Summary { id: id.into(), date, seen, ..Default::default() }
}

fn ids<'a>(v: &[&'a Summary]) -> Vec<&'a str> {
    v.iter().map(|m| m.id.as_str()).collect()
}

#[test]
fn new_messages_are_told_once() {
    let mut n = notices::Notices::default();
    n.choose(true);
    let first = [listed("7.3", 30, false), listed("7.2", 20, true), listed("7.1", 10, false)];
    // What was there before is not new.
    assert!(n.unseen(1, &first).is_empty());
    assert!(n.saw(1, &first));
    assert!(!n.saw(1, &first));
    // One came, and one that was read elsewhere already.
    let mut now = vec![listed("7.5", 5, false), listed("7.4", 40, true)];
    now.extend(first.clone());
    assert_eq!(ids(&n.unseen(1, &now)), ["7.5"]);
    // The other accounts have their own.
    assert!(n.unseen(2, &now).is_empty());
    n.saw(1, &now);
    assert!(n.unseen(1, &now).is_empty());
    // After a restart too.
    let again = notices::Notices::parse(&n.write());
    assert_eq!(again, n);
    assert!(again.unseen(1, &now).is_empty());
    n.forget(1);
    assert_eq!(n.write(), "notices=on\n");
}

#[test]
fn old_messages_are_not_new_when_others_go() {
    let mut n = notices::Notices::default();
    n.choose(true);
    n.saw(1, &[listed("c", 30, false), listed("b", 20, false)]);
    // The newest was deleted and an older one took a place in the page.
    assert!(n.unseen(1, &[listed("b", 20, false), listed("a", 10, false)]).is_empty());
    // All of them were: only the date tells.
    let page = [listed("d", 40, false), listed("a", 10, false)];
    assert_eq!(ids(&n.unseen(1, &page)), ["d"]);
    // An empty inbox: what comes is new, what was moved back is not.
    n.saw(1, &[]);
    assert!(n.unseen(1, &[listed("c", 30, false)]).is_empty());
    assert_eq!(ids(&n.unseen(1, &[listed("e", 50, false)])), ["e"]);
    // Off and on again: nothing in between is told.
    n.choose(false);
    n.choose(true);
    assert!(n.unseen(1, &page).is_empty());
}

#[test]
fn the_file_of_the_notifications() {
    use notices::Notices;
    assert_eq!(Notices::parse("").on, None);
    assert_eq!(Notices::parse("notices=off\n").on, Some(false));
    let mut n = Notices::parse("notices=on\nseen=x|1|2\nseen=4\nseen=1|50|\nrubbish\n");
    assert_eq!(n.on, Some(true));
    assert_eq!(n.write(), "notices=on\nseen=1|50|\n");
    // Many messages: only the newest are kept, as numbers.
    let many: Vec<Summary> = (0..80).map(|i| listed(&format!("id{i}"), 99, false)).collect();
    n.saw(1, &many);
    let text = n.write();
    assert_eq!(text.matches(',').count(), 49);
    assert!(!text.contains("id1") && !text.contains('@'));
    assert_ne!(notices::mark(1, "a"), notices::mark(2, "a"));
}
