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
//! Capabilities: 0 = the vfs endpoint, 1 = llmd (badge 1).

#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;
use foddi_crypto::hash::{Hash, Sha256};
use foddi_llm::gguf::Gguf;
use foddi_llm::model::{Model, State};
use foddi_llm::sample::argmax;
use foddi_llm::tokenizer::Tokenizer;
use libfoddi::fs::Mount;
use libfoddi::ipc::Handle;
use libfoddi::llm::{self, LocalModels};
use libfoddi::println;
use libfoddi::syscall;

libfoddi::entry!(main);
libfoddi::heap!();

const VFS: Handle = 0;
const LLMD: Handle = 1;
const LLMD_BUF: u64 = 0x3000_0000;
const MODELS: [&str; 3] = ["tiny-llama-f32", "tiny-llama-mixed", "tiny-qwen2-k"];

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
    let ok = service(&mut disk).is_some_and(|mut m| downloads(&mut disk, &mut m));
    if !ok {
        failed += 1;
    }
    if failed == 0 {
        println!("llm-check: done");
    }
    failed
}
