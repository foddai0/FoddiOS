//! Local model engine check (ADR-0055): runs the tiny test models of
//! `tools/llm/mktiny.py` that the boot test puts on the disk in `FoddiOS/llm-test`,
//! and compares their tokens and greedy answers with the reference
//! implementation's, as the host test does, but on FoddiOS itself (soft
//! floats, SSE2 assembly, the heap, files read through vfs). Without the
//! folder (every real system) it does nothing.
//!
//! Then it asks `llmd` for an answer from the tiny Qwen 2 model in
//! `FoddiOS/models` and checks the text and the reuse of the cache on a
//! second turn. Last it downloads a model through llmd from the boot
//! test's stand-in server (`tools/nethelper.py`): the first attempt
//! breaks off half way and must resume with a range request, and a
//! damaged copy must be refused by its SHA-256.
//!
//! With `FoddiOS/llm-api` on the disk (the switch of the models' API) it
//! also asks through `llmapi`, over HTTP on the loopback address, as a
//! program would.
//!
//! With AVX2 it first checks that the kernel keeps the wide registers of
//! two threads that compute at the same time.
//!
//! It also runs the speech-to-text engine (ADR-0109) on the tiny speech
//! models and the test sound of `tools/speech/mktiny.py`, when the folder
//! has them, and compares the greedy tokens with the reference's.
//!
//! Capabilities: 0 = the vfs endpoint, 1 = llmd (badge 1), 2 = netd,
//! 3 = voiced.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;
use core::sync::atomic::{AtomicU32, Ordering};
use foddi_crypto::hash::{Hash, Sha256};
use foddi_llm::gguf::Gguf;
use foddi_llm::model::{Model, State};
use foddi_llm::sample::argmax;
use foddi_llm::tokenizer::Tokenizer;
use libfoddi::fs::Mount;
use libfoddi::ipc::Handle;
use libfoddi::llm::{self, LocalModels};
use libfoddi::net::{Ipv4, MODELS_API_PORT, Net};
use libfoddi::println;
use libfoddi::syscall;

libfoddi::entry!(main);
libfoddi::heap!();

const VFS: Handle = 0;
const LLMD: Handle = 1;
const NETD: Handle = 2;
const VOICED: Handle = 3;
const LLMD_BUF: u64 = 0x3000_0000;
const NET_BUF: u64 = 0x4000_0000;
const VOICE_BUF: u64 = 0x4800_0000;
const MODELS: [&str; 3] = ["tiny-llama-f32", "tiny-llama-mixed", "tiny-qwen2-k"];
const SPEECH: [&str; 2] = ["tiny-whisper-f32", "tiny-whisper-mixed"];

/// A stack for the second thread of [`wide_registers`].
const STACK: u64 = 0x5800_0000;
const STACK_SIZE: u64 = 64 * 1024;
/// How the second thread's check ended: 0 running, 1 kept, 2 lost.
static SECOND: AtomicU32 = AtomicU32::new(0);

/// Fills YMM0 and YMM15 with `v`, computes for `ms` milliseconds without a
/// system call (so only the timer can switch threads) and returns whether
/// both still hold it.
fn keeps(v: u64, ms: u64) -> bool {
    let ticks = {
        let (t0, at) = (tsc(), syscall::uptime_ms());
        while syscall::uptime_ms() < at + 20 {}
        (tsc() - t0) / 20 * ms
    };
    let same: u32;
    // SAFETY: called only when AVX2 is usable; the loop touches no memory
    // and every register it changes is declared.
    unsafe {
        core::arch::asm!(
            "vmovq xmm0, {v}",
            "vpbroadcastq ymm0, xmm0",
            "vmovdqa ymm15, ymm0",
            "2:",
            "pause",
            "rdtsc",
            "shl rdx, 32",
            "or rax, rdx",
            "cmp rax, {end}",
            "jb 2b",
            "vmovq xmm1, {v}",
            "vpbroadcastq ymm1, xmm1",
            "vpcmpeqq ymm0, ymm0, ymm1",
            "vpcmpeqq ymm15, ymm15, ymm1",
            "vpand ymm0, ymm0, ymm15",
            "vpmovmskb eax, ymm0",
            "vzeroupper",
            v = in(reg) v,
            end = in(reg) tsc() + ticks,
            out("eax") same,
            out("rdx") _,
            out("xmm0") _, out("xmm1") _, out("xmm15") _,
            options(nostack, nomem),
        );
    }
    same == u32::MAX
}

fn tsc() -> u64 {
    // SAFETY: RDTSC has no side effects.
    unsafe { core::arch::x86_64::_rdtsc() }
}

extern "C" fn second(arg: u64) -> ! {
    let kept = keeps(0x5555_5555_5555_5555, 300);
    SECOND.store(if kept { 1 } else { 2 }, Ordering::Release);
    syscall::futex_wake(SECOND.as_ptr(), u64::MAX);
    syscall::thread_exit(arg)
}

/// Starts the second thread of [`wide_registers`] on a fresh stack.
/// Fails when memory is short, which says nothing about the registers.
fn start_second() -> bool {
    let Ok(mem) = libfoddi::ipc::mem_create(STACK_SIZE) else { return false };
    let mapped = libfoddi::ipc::mem_map(mem, STACK).is_ok();
    let _ = libfoddi::ipc::cap_close(mem);
    let entry = second as *const () as u64;
    // As after a call: the stack pointer is 8 below a multiple of 16.
    if !mapped {
        return false;
    }
    if syscall::thread_create(entry, STACK + STACK_SIZE - 8, STACK) <= 0 {
        let _ = libfoddi::ipc::mem_unmap(STACK);
        return false;
    }
    true
}

/// Two threads compute with different values in the wide registers.
/// `None` when the second thread could not be started (no memory left
/// for its stack, even after waiting a little).
fn wide_registers() -> Option<bool> {
    SECOND.store(0, Ordering::Release);
    let mut tries = 0;
    while !start_second() {
        tries += 1;
        if tries == 10 {
            return None;
        }
        syscall::sleep_ms(200);
    }
    let kept = keeps(0xaaaa_aaaa_aaaa_aaaa, 300);
    while SECOND.load(Ordering::Acquire) == 0 {
        syscall::futex_wait(SECOND.as_ptr(), 0, syscall::FOREVER);
    }
    Some(kept && SECOND.load(Ordering::Acquire) == 1)
}

fn read(disk: &mut Mount, path: &str) -> Option<Vec<u8>> {
    let file = disk.open(path).ok()?;
    let mut data = alloc::vec![0u8; file.size as usize];
    let mut at = 0;
    while at < data.len() {
        match disk.read(&file, at as u64, &mut data[at..]) {
            Ok(0) | Err(_) => break,
            Ok(n) => at += n,
        }
    }
    disk.close(file);
    (at == data.len()).then_some(data)
}

fn unhex(s: &str) -> String {
    let b: Vec<u8> = (0..s.len() / 2)
        .map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap_or(0))
        .collect();
    String::from_utf8_lossy(&b).into_owned()
}

fn ids(s: &str) -> Vec<u32> {
    s.split_whitespace().filter_map(|t| t.parse().ok()).collect()
}

/// Checks one model; returns a description of the first difference.
fn check(name: &str, data: &[u8], expect: &str) -> Result<(usize, u64), String> {
    let file = Gguf::parse(data).map_err(|e| alloc::format!("{e:?}"))?;
    let tok = Tokenizer::load(&file).map_err(|e| alloc::format!("{e:?}"))?;
    let model = Model::load(&file).map_err(|e| alloc::format!("{e:?}"))?;
    let mut state = State::new(&model, 64).map_err(|e| alloc::format!("{e:?}"))?;
    let mut texts = 0;
    let mut ms = 0;
    for line in expect.lines() {
        let Some((kind, rest)) = line.split_once(' ') else { continue };
        if kind == "tokenize" {
            let (args, want) = rest.split_once(" : ").ok_or("bad line")?;
            let a: Vec<&str> = args.split(' ').collect();
            let text = unhex(a[0]);
            if tok.encode(&text, a.get(2) == Some(&"1"), a.get(1) == Some(&"1")) != ids(want) {
                return Err(alloc::format!("tokens of {text:?}"));
            }
            texts += 1;
        } else if kind == "generate" {
            let (prompt, rest) = rest.split_once(" : ").ok_or("bad line")?;
            let (want_prompt, want) = rest.split_once(" | ").ok_or("bad line")?;
            let p = tok.encode(&unhex(prompt), true, true);
            if p != ids(want_prompt) {
                return Err("prompt tokens".into());
            }
            let start = libfoddi::syscall::uptime_ms();
            state.reset();
            for &t in &p {
                model.forward(&mut state, t);
            }
            let mut out = Vec::new();
            for _ in 0..12 {
                let t = argmax(&state.logits);
                out.push(t);
                model.forward(&mut state, t);
            }
            ms = libfoddi::syscall::uptime_ms() - start;
            if out != ids(want) {
                return Err(alloc::format!("greedy tokens {out:?}"));
            }
            let _ = name;
        }
    }
    Ok((texts, ms))
}

/// Transcribes the test sound with one tiny speech model and compares the
/// greedy tokens and the text with the reference's; returns the time taken.
fn check_speech(data: &[u8], sound: &[u8], expect: &str) -> Result<u64, String> {
    let file = Gguf::parse(data).map_err(|e| alloc::format!("{e:?}"))?;
    let model = foddi_speech::model::Model::load(&file).map_err(|e| alloc::format!("{e:?}"))?;
    let samples: Vec<f32> =
        sound.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    let start = libfoddi::syscall::uptime_ms();
    let mel = foddi_speech::mel::log_mel(&samples, model.config.n_mels);
    let audio = model.encode(&mel);
    let got = model.transcribe(&audio, "it", 10).map_err(|e| alloc::format!("{e:?}"))?;
    let ms = libfoddi::syscall::uptime_ms() - start;
    for line in expect.lines() {
        if let Some(want) = line.strip_prefix("greedy ")
            && got != ids(want)
        {
            return Err(alloc::format!("greedy tokens {got:?}"));
        }
        if let Some(want) = line.strip_prefix("text ")
            && model.vocab.text(&got) != unhex(want)
        {
            return Err("text".into());
        }
    }
    Ok(ms)
}

/// One sentence through the voice service: in test images it hears the
/// test sound with the tiny model (ADR-0109).
fn check_voice() -> Result<(String, u64), String> {
    use libfoddi::voice::*;
    let mut v = Voice::connect(VOICED, VOICE_BUF).map_err(|e| alloc::format!("connect: {e}"))?;
    let info = v.info().map_err(|e| alloc::format!("info: {e}"))?;
    if info & INFO_TEST == 0 || info & INFO_MODEL == 0 {
        return Err(alloc::format!("not in test mode (info {info})"));
    }
    let n = libfoddi::ipc::notify_create().map_err(|e| alloc::format!("notify: {e}"))?;
    v.watch(n, 1).map_err(|e| alloc::format!("watch: {e}"))?;
    v.listen(LANG_ITALIAN).map_err(|e| alloc::format!("listen: {e}"))?;
    let _ = libfoddi::ipc::notify_after(n, 2, 120_000);
    loop {
        let bits = libfoddi::ipc::notify_wait(n).map_err(|e| alloc::format!("wait: {e}"))?;
        if bits & 1 != 0 {
            let (s, text) = v.state().map_err(|e| alloc::format!("state: {e}"))?;
            match s.state {
                STATE_HEARD => return Ok((String::from(text), s.ms)),
                STATE_NOTHING | STATE_FAILED => return Err(alloc::format!("state {}", s.state)),
                _ => {}
            }
        }
        if bits & 2 != 0 {
            return Err("no text after 120 s".into());
        }
    }
}

/// The reference's greedy answer as text, up to the first token that ends
/// the turn.
fn expected_answer(data: &[u8], expect: &str) -> Option<String> {
    let file = Gguf::parse(data).ok()?;
    let tok = Tokenizer::load(&file).ok()?;
    let format = foddi_llm::chat::Format::detect(file.get_str("tokenizer.chat_template"));
    let stops = format.stop_tokens(&tok);
    let line = expect.lines().find(|l| l.starts_with("generate "))?;
    let want = ids(line.split_once(" | ")?.1);
    let end = want.iter().position(|t| stops.contains(t)).unwrap_or(want.len());
    Some(tok.decode(&want[..end]))
}

/// One answer from llmd, greedily, at most 12 tokens.
fn ask(m: &mut LocalModels, turns: &[(u8, &str)]) -> Result<(String, u64, u64), i64> {
    let mut at = 0;
    for (role, text) in turns {
        at = llm::put_record(m.buffer(), at, *role, text).ok_or(-22i64)?;
    }
    let (_, cached) = m.chat(at, 0, 12, 1)?;
    let mut text = String::new();
    loop {
        let p = m.next()?;
        text.push_str(core::str::from_utf8(&m.buffer()[..p.text_len]).unwrap_or("?"));
        if p.finished() {
            return Ok((text, cached, p.tokens));
        }
        if p.state == llm::STATE_IDLE {
            return Err(-5);
        }
    }
}

fn service(disk: &mut Mount) -> Option<LocalModels> {
    let name = "tiny-qwen2-k";
    let (Some(data), Some(expect)) = (
        read(disk, &alloc::format!("FoddiOS/llm-test/{name}.gguf")),
        read(disk, &alloc::format!("FoddiOS/llm-test/{name}.expect")),
    ) else {
        return None;
    };
    let want = expected_answer(&data, &String::from_utf8_lossy(&expect))?;
    drop(data);
    let Ok(mut m) = LocalModels::connect(LLMD, LLMD_BUF) else {
        println!("llm-check: cannot reach llmd");
        return None;
    };
    match m.models() {
        Ok((n, list)) => println!(
            "llm-check: llmd lists {n} models: {}",
            list.replace('\n', " ").replace('\t', ":")
        ),
        Err(e) => {
            println!("llm-check: llmd list failed: error {e}");
            return None;
        }
    }
    if let Err(e) = m.load(&alloc::format!("{name}.gguf")) {
        println!("llm-check: llmd cannot load {name}: error {e}");
        return None;
    }
    match ask(&mut m, &[(llm::ROLE_USER, "ciao come stai")]) {
        Ok((text, _, tokens)) if text == want => {
            println!("llm-check: llmd answered as the reference ({tokens} tokens)");
            match ask(
                &mut m,
                &[
                    (llm::ROLE_USER, "ciao come stai"),
                    (llm::ROLE_ASSISTANT, &text),
                    (llm::ROLE_USER, "grazie"),
                ],
            ) {
                Ok((_, cached, _)) if cached > 0 => {
                    println!("llm-check: llmd reused {cached} cached tokens on the second turn");
                    Some(m)
                }
                Ok((_, cached, _)) => {
                    println!("llm-check: llmd reused {cached} cached tokens, expected more");
                    None
                }
                Err(e) => {
                    println!("llm-check: llmd second turn failed: error {e}");
                    None
                }
            }
        }
        Ok((text, _, _)) => {
            println!("llm-check: llmd answered {text:?}, the reference {want:?}");
            None
        }
        Err(e) => {
            println!("llm-check: llmd answer failed: error {e}");
            None
        }
    }
}

/// One request to the models' API: the status and the body.
fn http(
    net: &mut Net,
    method: &str,
    path: &str,
    headers: &str,
    body: &str,
) -> Result<(u32, String), i64> {
    let socket = net.tcp_connect(Ipv4::new(127, 0, 0, 1), MODELS_API_PORT)?;
    let mut request = alloc::format!("{method} {path} HTTP/1.1\r\n{headers}");
    let _ = write!(request, "Content-Length: {}\r\n\r\n{body}", body.len());
    let sent = net.tcp_send(socket, request.as_bytes());
    let mut got = Vec::new();
    let mut part = [0u8; 4096];
    while sent.is_ok() {
        match net.tcp_recv(socket, &mut part) {
            Ok(0) | Err(_) => break,
            Ok(n) => got.extend_from_slice(&part[..n]),
        }
    }
    net.tcp_close(socket);
    sent?;
    let text = String::from_utf8_lossy(&got).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").ok_or(-5i64)?;
    let status = head.split(' ').nth(1).and_then(|s| s.parse().ok()).ok_or(-5i64)?;
    Ok((status, body.into()))
}

const HOST: &str = "Host: 127.0.0.1:11435\r\nContent-Type: application/json\r\n";
const CHAT: &str = "/v1/chat/completions";

fn question(extra: &str) -> String {
    alloc::format!(
        "{{\"model\":\"tiny-qwen2-k\",\"temperature\":0,\"max_tokens\":12,{extra}\
         \"messages\":[{{\"role\":\"user\",\"content\":\"ciao come stai\"}}]}}"
    )
}

/// The decoded string at `path` of a JSON document.
fn text_at(doc: &str, path: &[&str]) -> String {
    let mut out = alloc::vec![0u8; doc.len()];
    let n = foddi_json::path(doc.as_bytes(), path)
        .and_then(|v| foddi_json::string(v, &mut out))
        .unwrap_or(0);
    String::from_utf8_lossy(&out[..n]).into_owned()
}

/// The first of the choices of an answer.
fn choice(doc: &str) -> &str {
    let mut first = "";
    if let Some(list) = foddi_json::field(doc.as_bytes(), "choices") {
        foddi_json::items(list, |c| {
            if first.is_empty() {
                first = core::str::from_utf8(c).unwrap_or("");
            }
        });
    }
    first
}

/// The API before the user's first conversation: `want` is the answer.
fn api(net: &mut Net, want: &str) -> Result<(), String> {
    let bad = |what: &str, r: Result<(u32, String), i64>| alloc::format!("{what}: {r:?}");
    // The service turns on a moment after the disk is there.
    let mut tries = 0;
    let list = loop {
        match http(net, "GET", "/v1/models", HOST, "") {
            Err(_) if tries < 60 => {
                tries += 1;
                syscall::sleep_ms(500);
            }
            r => break r,
        }
    };
    match list {
        Ok((200, b)) if b.contains("\"id\":\"tiny-qwen2-k.gguf\"") => {
            println!("llm-check: API: lists the models")
        }
        r => return Err(bad("models", r)),
    }
    match http(net, "POST", CHAT, HOST, &question("")) {
        Ok((200, b)) if text_at(choice(&b), &["message", "content"]) == want => {
            println!("llm-check: API: answered as the reference")
        }
        r => return Err(bad("answer", r)),
    }
    let streamed = http(net, "POST", CHAT, HOST, &question("\"stream\":true,"));
    let mut text = String::new();
    if let Ok((200, b)) = &streamed {
        for event in b.lines().filter_map(|l| l.strip_prefix("data: ")) {
            text.push_str(&text_at(choice(event), &["delta", "content"]));
        }
    }
    match streamed {
        Ok((200, b)) if text == want && b.ends_with("data: [DONE]\n\n") => {
            println!("llm-check: API: streamed as the reference")
        }
        r => return Err(bad("stream", r)),
    }
    let page = alloc::format!("{HOST}Origin: https://example.com\r\n");
    let named = "Host: rebound.example.com:11435\r\nContent-Type: application/json\r\n";
    let plain = "Host: localhost:11435\r\nContent-Type: text/plain\r\n";
    for (headers, status) in [(page.as_str(), 403), (named, 403), (plain, 415)] {
        match http(net, "POST", CHAT, headers, &question("")) {
            Ok((s, _)) if s == status => {}
            r => return Err(bad("refusal", r)),
        }
    }
    println!("llm-check: API: a web page and another host name are refused");
    Ok(())
}

/// Runs one download through llmd to its end: (outcome, received, size).
fn fetch(
    m: &mut LocalModels,
    url: &str,
    sha: &str,
    size: u64,
    name: &str,
) -> Result<(u64, u64, u64), i64> {
    // The network may still be coming up: try for a while.
    let mut tries = 0;
    while let Err(e) = m.download(url, sha, size, name) {
        tries += 1;
        if tries == 30 {
            return Err(e);
        }
        syscall::sleep_ms(1000);
    }
    loop {
        let (received, total, outcome, err) = m.download_next()?;
        match outcome {
            llm::DOWNLOAD_RUNNING => {}
            llm::DOWNLOAD_FAILED => {
                println!("llm-check: download stopped: error {err}");
                return Ok((outcome, received, total));
            }
            _ => return Ok((outcome, received, total)),
        }
    }
}

fn downloads(disk: &mut Mount, m: &mut LocalModels) -> bool {
    let name = "tiny-llama-f32.gguf";
    let Some(data) = read(disk, &alloc::format!("FoddiOS/llm-test/{name}")) else { return false };
    let mut digest = [0u8; 32];
    Sha256::digest(&data, &mut digest);
    let mut sha = String::new();
    for b in digest {
        let _ = write!(sha, "{b:02x}");
    }
    let size = data.len() as u64;
    drop(data);
    let url = "https://foddios.test:8443/models/tiny-llama-f32.gguf";
    match fetch(m, url, &sha, size, name) {
        Ok((llm::DOWNLOAD_FAILED, got, _)) if got > 0 && got < size => {
            println!("llm-check: download broke off at {got} of {size} bytes");
        }
        r => {
            println!("llm-check: first download ended as {r:?}, expected a break");
            return false;
        }
    }
    match fetch(m, url, &sha, size, name) {
        Ok((llm::DOWNLOAD_DONE, got, _)) if got == size => {
            println!("llm-check: download resumed and verified ({size} bytes)");
        }
        r => {
            println!("llm-check: resumed download ended as {r:?}");
            return false;
        }
    }
    if let Err(e) = m.load(name) {
        println!("llm-check: llmd cannot load the downloaded model: error {e}");
        return false;
    }
    println!("llm-check: downloaded model loaded");
    let bad = "https://foddios.test:8443/models/broken.gguf";
    match fetch(m, bad, &sha, size, "broken.gguf") {
        Ok((llm::DOWNLOAD_REFUSED, _, _)) => println!("llm-check: damaged download refused"),
        r => {
            println!("llm-check: damaged download ended as {r:?}, expected a refusal");
            return false;
        }
    }
    let before = m.models().map(|(n, _)| n);
    if let Err(e) = m.delete(name) {
        println!("llm-check: llmd cannot delete {name}: error {e}");
        return false;
    }
    match (before, m.models()) {
        (Ok(3), Ok((2, _))) => {
            println!("llm-check: downloaded model deleted, 2 models left");
            true
        }
        (b, a) => {
            println!(
                "llm-check: models before and after the delete: {b:?}, {:?}",
                a.map(|(n, _)| n)
            );
            false
        }
    }
}

fn main() -> i32 {
    let Ok(mut disk) = Mount::connect(VFS, "disk", 0x2000_0000) else { return 0 };
    if disk.open("FoddiOS/llm-test").is_err() {
        return 0;
    }
    let mut failed = 0;
    let level = foddi_llm::kernels::level();
    println!("llm-check: kernels for {}", level.name());
    if level == foddi_llm::kernels::Level::Avx2 {
        match wide_registers() {
            Some(true) => println!("llm-check: the wide registers of two threads are kept"),
            Some(false) => {
                println!("llm-check: the wide registers of two threads are NOT kept");
                failed += 1;
            }
            None => {
                println!(
                    "llm-check: the wide registers were not checked: no memory for a second thread"
                );
                failed += 1;
            }
        }
    }
    for name in MODELS {
        let (Some(data), Some(expect)) = (
            read(&mut disk, &alloc::format!("FoddiOS/llm-test/{name}.gguf")),
            read(&mut disk, &alloc::format!("FoddiOS/llm-test/{name}.expect")),
        ) else {
            println!("llm-check: {name}: cannot read the test files");
            failed += 1;
            continue;
        };
        match check(name, &data, &String::from_utf8_lossy(&expect)) {
            Ok((texts, ms)) => {
                println!(
                    "llm-check: {name}: {texts} texts and 12 answer tokens as the reference ({ms} ms)"
                )
            }
            Err(e) => {
                println!("llm-check: {name}: differs from the reference: {e}");
                failed += 1;
            }
        }
    }
    if let Some(sound) = read(&mut disk, "FoddiOS/llm-test/sound.f32") {
        for name in SPEECH {
            let (Some(data), Some(expect)) = (
                read(&mut disk, &alloc::format!("FoddiOS/llm-test/{name}.gguf")),
                read(&mut disk, &alloc::format!("FoddiOS/llm-test/{name}.expect")),
            ) else {
                println!("llm-check: {name}: cannot read the test files");
                failed += 1;
                continue;
            };
            match check_speech(&data, &sound, &String::from_utf8_lossy(&expect)) {
                Ok(ms) => println!("llm-check: {name}: transcribed as the reference ({ms} ms)"),
                Err(e) => {
                    println!("llm-check: {name}: differs from the reference: {e}");
                    failed += 1;
                }
            }
        }
    }
    if disk.open("FoddiOS/llm-test/voice-test").is_ok() {
        let want = read(&mut disk, "FoddiOS/llm-test/tiny-whisper-f32.expect").and_then(|e| {
            let e = String::from_utf8_lossy(&e).into_owned();
            e.lines().find_map(|l| l.strip_prefix("text ").map(unhex))
        });
        match (want, check_voice()) {
            (Some(want), Ok((got, ms))) if got == want.trim() => {
                println!("llm-check: voiced: heard the test sentence as the reference ({ms} ms)")
            }
            (_, Err(e)) => {
                println!("llm-check: voiced: {e}");
                failed += 1;
            }
            _ => {
                println!("llm-check: voiced: the text differs from the reference");
                failed += 1;
            }
        }
    }
    let mut net = None;
    if disk.open("FoddiOS/llm-api").is_ok() {
        let want = (|| {
            let data = read(&mut disk, "FoddiOS/llm-test/tiny-qwen2-k.gguf")?;
            let expect = read(&mut disk, "FoddiOS/llm-test/tiny-qwen2-k.expect")?;
            expected_answer(&data, &String::from_utf8_lossy(&expect))
        })();
        let r = match (Net::connect(NETD, NET_BUF), want) {
            (Ok(mut n), Some(want)) => {
                let r = api(&mut n, &want);
                net = Some(n);
                r
            }
            _ => Err("no network service or no test files".into()),
        };
        if let Err(e) = r {
            println!("llm-check: API: {e}");
            failed += 1;
        }
    }
    let ok = service(&mut disk).is_some_and(|mut m| downloads(&mut disk, &mut m));
    if !ok {
        failed += 1;
    }
    // The checks above were a user's conversation: now programs wait.
    if let Some(net) = &mut net {
        match http(net, "POST", CHAT, HOST, &question("")) {
            Ok((503, _)) => println!("llm-check: API: waits while the user talks to a model"),
            r => {
                println!("llm-check: API: during a conversation of the user: {r:?}");
                failed += 1;
            }
        }
    }
    if failed == 0 {
        println!("llm-check: done");
    }
    failed
}
