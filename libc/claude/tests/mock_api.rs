//! Runs the client against the stand-in Claude API of
//! `tools/nethelper.py` (port 8445) from the host.

use foddi_claude::batch::{self, Outcome};
use foddi_claude::{Answer, Event, Request, Stop, Turn, Usage, build_request, check_key};
use foddi_tls::tls::{Buffers, Client, Config, Transport};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

struct Tcp(TcpStream);

impl Transport for Tcp {
    fn send(&mut self, data: &[u8]) -> Result<(), i64> {
        self.0.write_all(data).map_err(|_| -5)
    }
    fn recv(&mut self, buf: &mut [u8]) -> Result<usize, i64> {
        self.0.read(buf).map_err(|_| -5)
    }
}

fn random(out: &mut [u8]) {
    std::fs::File::open("/dev/urandom").unwrap().read_exact(out).unwrap();
}

struct Helper(Child);

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

static TEST_ROOT: &[u8] = include_bytes!("../../../build/test-keys/root.der");

fn connect(bufs: &mut Buffers) -> Client<'_, Tcp> {
    let tcp = TcpStream::connect("127.0.0.1:8445").unwrap();
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64;
    let cfg = Config {
        host: "foddios.test",
        now,
        random,
        roots: TEST_ROOT,
        alpn: Some(b"http/1.1"),
        pin: None,
    };
    Client::connect(Tcp(tcp), bufs, &cfg).expect("handshake")
}

#[test]
fn ask_the_stand_in() {
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tools/nethelper.py");
    let Ok(child) = Command::new("python3").arg(script).spawn() else {
        eprintln!("python3 missing: test skipped");
        return;
    };
    let _helper = Helper(child);
    let mut up = false;
    for _ in 0..50 {
        if TcpStream::connect("127.0.0.1:8445").is_ok() {
            up = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(up, "helper did not start");

    let mut bufs = Box::new(Buffers::new());
    assert_eq!(check_key(&mut connect(&mut bufs), "foddios.test", "wrong").unwrap(), 401);
    assert_eq!(
        check_key(&mut connect(&mut bufs), "foddios.test", "foddios-test-key-not-real").unwrap(),
        200
    );

    let turns = [
        Turn { from_user: true, text: "Ciao" },
        Turn { from_user: false, text: "Ciao!" },
        Turn { from_user: true, text: "Cerca sul web \"FoddiOS\"" },
    ];
    let mut body = vec![0u8; 8192];
    let n = build_request(
        &Request::chat("You are Claude inside FoddiOS.", true, ""),
        &turns,
        &[],
        &mut body,
    )
    .unwrap();
    let mut tls = connect(&mut bufs);
    let mut err = [0u8; 256];
    let mut answer = Box::new(Answer::new());
    answer
        .start(&mut tls, "foddios.test", "foddios-test-key-not-real", &body[..n], &mut err)
        .unwrap()
        .unwrap_or_else(|_| panic!("refused"));
    let mut text = String::new();
    let mut searched = false;
    let mut stop = None;
    while let Some(e) = answer.next(&mut tls).unwrap() {
        match e {
            Event::Text => text.push_str(answer.text()),
            Event::Searching => searched = true,
            Event::Stop(s) => stop = Some(s),
            Event::Failed => panic!("error: {}", answer.text()),
        }
    }
    assert!(searched);
    assert_eq!(stop, Some(Stop::EndTurn));
    assert!(text.contains("messaggio 3: \"Cerca sul web \"FoddiOS\"\""), "{text}");
    // The tokens the API reported: the cached prefix was written, the
    // three messages were plain input.
    assert_eq!(answer.usage(), Usage { input: 130, cache_write: 1200, cache_read: 0, output: 30 });

    // Wrong key on a message: the error message comes back.
    let mut tls = connect(&mut bufs);
    match answer.start(&mut tls, "foddios.test", "nope", &body[..n], &mut err).unwrap() {
        Ok(_) => panic!("accepted a wrong key"),
        Err((status, len)) => {
            assert_eq!(status, 401);
            assert_eq!(std::str::from_utf8(&err[..len]).unwrap(), "invalid x-api-key");
        }
    }

    // A tool loop: every round's content goes back exactly, with a result.
    let tools = r#"{"name":"list_folder","description":"x","input_schema":{"type":"object"}}"#;
    let turns = [Turn { from_user: true, text: "Metti in ordine la cartella" }];
    let mut tail = Vec::new();
    let mut rounds = 0;
    let final_text = loop {
        let n =
            build_request(&Request::chat("sys", false, tools), &turns, &tail, &mut body).unwrap();
        let mut tls = connect(&mut bufs);
        answer
            .start(&mut tls, "foddios.test", "foddios-test-key-not-real", &body[..n], &mut err)
            .unwrap()
            .unwrap_or_else(|(s, l)| panic!("{s}: {}", std::str::from_utf8(&err[..l]).unwrap()));
        let mut text = String::new();
        let mut stop = None;
        while let Some(e) = answer.next(&mut tls).unwrap() {
            match e {
                Event::Text => text.push_str(answer.text()),
                Event::Stop(s) => stop = Some(s),
                _ => {}
            }
        }
        if stop != Some(Stop::ToolUse) {
            assert_eq!(stop, Some(Stop::EndTurn));
            break text;
        }
        let content = answer.content().expect("content kept").to_vec();
        let mut id = Vec::new();
        assert!(foddi_json::items(&content, |b| {
            if foddi_json::is(foddi_json::field(b, "type"), "tool_use") {
                id = foddi_json::field(b, "id").unwrap().to_vec();
            }
        }));
        tail.extend_from_slice(b",{\"role\":\"assistant\",\"content\":");
        tail.extend_from_slice(&content);
        tail.extend_from_slice(
            b"},{\"role\":\"user\",\"content\":[{\"type\":\"tool_result\",\"tool_use_id\":",
        );
        tail.extend_from_slice(&id);
        tail.extend_from_slice(format!(",\"content\":\"ok {rounds}\"}}]}}").as_bytes());
        rounds += 1;
        assert!(rounds < 10);
    };
    assert_eq!(rounds, 5);
    // The last round read the prefix back from the cache.
    let u = answer.usage();
    assert_eq!((u.cache_write, u.cache_read, u.output), (0, 1200, 20));
    assert_eq!(final_text, "Fatto. Ultimo risultato: ok 4");

    // A batch of one request, as the weekly security review sends it.
    let request = Request {
        model: foddi_claude::MODEL_BALANCED,
        system: "You are the security reviewer of FoddiOS.",
        max_tokens: 6000,
        effort: Some("medium"),
        web_search: false,
        tools: "",
        cache: false,
    };
    let (host, key) = ("foddios.test", "foddios-test-key-not-real");
    let mut reply = vec![0u8; 8192];
    let mut id = [0u8; batch::ID_MAX];
    let mut create = |text: &str, reply: &mut [u8]| {
        let turn = [Turn { from_user: true, text }];
        let n = batch::build(&request, &turn, &mut body).unwrap();
        batch::create(&mut connect(&mut bufs), host, key, &body[..n], &mut id, reply).unwrap()
    };
    let (status, n) = create("too little", &mut reply).unwrap_err();
    assert_eq!((status, &reply[..n]), (400, &b"review: incomplete question"[..]));
    let question = "FoddiOS security report\nFoddiOS health report\nRecent warnings and errors";
    let n = create(question, &mut reply).unwrap();
    let id = std::str::from_utf8(&id[..n]).unwrap();
    assert!(batch::valid_id(id) && id.starts_with("msgbatch_"), "{id}");
    for done in [false, true] {
        let ended = batch::ended(&mut connect(&mut bufs), host, key, id, &mut reply).unwrap();
        assert_eq!(ended, Ok(done));
    }
    let mut text = [0u8; 256];
    let mut tls = connect(&mut bufs);
    let outcome = batch::result(&mut tls, host, key, id, &mut reply, &mut text).unwrap().unwrap();
    let usage = Usage { input: 900, cache_write: 0, cache_read: 0, output: 100 };
    let Outcome::Answered { text: n, usage: used, whole: true } = outcome else {
        panic!("{outcome:?}")
    };
    assert_eq!(used, usage);
    assert!(text[..n].starts_with(b"Review (stand-in)"));
    assert_eq!(batch::delete(&mut connect(&mut bufs), host, key, id, &mut reply).unwrap(), 200);
    let gone = batch::ended(&mut connect(&mut bufs), host, key, id, &mut reply).unwrap();
    assert_eq!(gone.unwrap_err().0, 404);
}
