//! The engine against the reference implementation of `tools/llm/mktiny.py`,
//! on tiny models with random weights in every supported format. The
//! models and the expected answers are made by `make llm-fixtures` (part of
//! `make test`) in `build/llm`.

use foddi_llm::chat::{Format, Message, Role};
use foddi_llm::gguf::Gguf;
use foddi_llm::model::{Model, State};
use foddi_llm::sample::argmax;
use foddi_llm::tokenizer::Tokenizer;
use std::path::PathBuf;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../build/llm")
}

fn unhex(s: &str) -> String {
    let b: Vec<u8> =
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect();
    String::from_utf8(b).unwrap()
}

fn ids(s: &str) -> Vec<u32> {
    s.split_whitespace().map(|t| t.parse().unwrap()).collect()
}

fn check(name: &str) {
    let path = dir().join(format!("{name}.gguf"));
    let data = std::fs::read(&path)
        .unwrap_or_else(|e| panic!("{}: {e}; run `make llm-fixtures` first", path.display()));
    let expect = std::fs::read_to_string(dir().join(format!("{name}.expect"))).unwrap();
    let file = Gguf::parse(&data).unwrap();
    let tok = Tokenizer::load(&file).unwrap();
    let model = Model::load(&file).unwrap();
    let mut state = State::new(&model, 64).unwrap();
    let mut checked = 0;
    for line in expect.lines() {
        let (kind, rest) = line.split_once(' ').unwrap();
        match kind {
            "tokenize" => {
                let (args, want) = rest.split_once(" : ").unwrap();
                let a: Vec<&str> = args.split(' ').collect();
                let text = unhex(a[0]);
                let got = tok.encode(&text, a[2] == "1", a[1] == "1");
                assert_eq!(got, ids(want), "{name}: tokens of {text:?}");
                checked += 1;
            }
            "logits" => {
                // Checked together with "generate" below, after the prompt.
            }
            "generate" => {
                let (prompt, rest) = rest.split_once(" : ").unwrap();
                let (want_prompt, want_gen) = rest.split_once(" | ").unwrap();
                let p = tok.encode(&unhex(prompt), true, true);
                assert_eq!(p, ids(want_prompt), "{name}: prompt tokens");
                state.reset();
                // The prompt without scores but for its last token, as
                // llmd reads it.
                for (i, &t) in p.iter().enumerate() {
                    let ok = if i + 1 == p.len() {
                        model.forward(&mut state, t)
                    } else {
                        model.feed(&mut state, t)
                    };
                    assert!(ok);
                }
                let logits_line = expect.lines().find(|l| l.starts_with("logits ")).unwrap();
                for pair in logits_line[7..].split(' ') {
                    let (i, v) = pair.split_once('=').unwrap();
                    let (i, v): (usize, f32) = (i.parse().unwrap(), v.parse().unwrap());
                    let got = state.logits[i];
                    assert!(
                        (got - v).abs() <= 2e-3 * v.abs().max(1.0),
                        "{name}: logit {i} is {got}, reference {v}"
                    );
                }
                let mut out = Vec::new();
                for _ in 0..12 {
                    let t = argmax(&state.logits);
                    out.push(t);
                    assert!(model.forward(&mut state, t));
                }
                assert_eq!(out, ids(want_gen), "{name}: greedy tokens");
                checked += 1;
            }
            _ => panic!("{name}: unknown line {line}"),
        }
    }
    assert!(checked > 5, "{name}: nothing checked");
}

#[test]
fn llama_f32() {
    check("tiny-llama-f32");
}

#[test]
fn llama_mixed_formats() {
    check("tiny-llama-mixed");
}

#[test]
fn qwen2_k_formats() {
    check("tiny-qwen2-k");
}

#[test]
fn chat_formats_match_their_templates() {
    let msgs = [
        Message { role: Role::System, text: "Sii breve." },
        Message { role: Role::User, text: "Ciao" },
    ];
    assert_eq!(
        Format::ChatMl.prompt(&msgs),
        "<|im_start|>system\nSii breve.<|im_end|>\n<|im_start|>user\nCiao<|im_end|>\n<|im_start|>assistant\n"
    );
    assert_eq!(
        Format::Llama3.prompt(&msgs),
        "<|start_header_id|>system<|end_header_id|>\n\nSii breve.<|eot_id|><|start_header_id|>user<|end_header_id|>\n\nCiao<|eot_id|><|start_header_id|>assistant<|end_header_id|>\n\n"
    );
    assert_eq!(Format::Inst.prompt(&msgs), "[INST] Sii breve.\n\nCiao [/INST]");
    assert_eq!(Format::detect(Some("{{ '<|user|>\n' + m + '</s>' }}")), Format::Zephyr);
    assert_eq!(Format::detect(None), Format::ChatMl);
}

#[test]
fn damaged_files_are_refused() {
    let data = std::fs::read(dir().join("tiny-llama-mixed.gguf")).unwrap();
    // Every truncation is an error, never a panic.
    for cut in (0..data.len()).step_by(97) {
        assert!(Gguf::parse(&data[..cut]).is_err(), "cut at {cut}");
    }
    // Flipped bytes in the header give an error or a file that still loads.
    let header = Gguf::parse(&data).unwrap().data_offset;
    for at in (0..header).step_by(7) {
        let mut d = data.clone();
        d[at] ^= 0xa5;
        if let Ok(f) = Gguf::parse(&d) {
            let _ = Tokenizer::load(&f);
            let _ = Model::load(&f);
        }
    }
}
