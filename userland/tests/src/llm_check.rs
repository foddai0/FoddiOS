//! Local model engine check (ADR-0055): runs the tiny test models of
//! `tools/llm/mktiny.py` that the boot test puts on the disk in `FoddiOS/llm-test`,
//! and compares their tokens and greedy answers with the reference
//! implementation's, as the host test does, but on FoddiOS itself (soft
//! floats, SSE2 assembly, the heap, files read through vfs). Without the
//! folder (every real system) it does nothing.
//!
//! Capabilities: 0 = the vfs endpoint.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use foddi_llm::gguf::Gguf;
use foddi_llm::model::{Model, State};
use foddi_llm::sample::argmax;
use foddi_llm::tokenizer::Tokenizer;
use libfoddi::fs::Mount;
use libfoddi::ipc::Handle;
use libfoddi::println;

libfoddi::entry!(main);
libfoddi::heap!();

const VFS: Handle = 0;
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
    if failed == 0 {
        println!("llm-check: done");
    }
    failed
}
