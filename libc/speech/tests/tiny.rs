//! The engine against the reference implementation of
//! `tools/speech/mktiny.py`, on tiny models with random weights. The models,
//! the test sound and the expected answers are made by `make speech-fixtures`
//! (part of `make test`) in `build/speech`.

use foddi_llm::gguf::Gguf;
use foddi_speech::mel::log_mel;
use foddi_speech::model::Model;
use std::path::PathBuf;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../build/speech")
}

fn sound() -> Vec<f32> {
    let b = std::fs::read(dir().join("sound.f32")).expect("run `make speech-fixtures` first");
    b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

fn close(got: f32, want: f32, tol: f32, what: &str) {
    assert!((got - want).abs() <= tol * (1.0 + want.abs()), "{what}: {got} instead of {want}");
}

/// Checks a "COUNT SUM i=v ..." line against `rows` values.
fn check_summary(rest: &str, count: usize, flat: &[f32], tol: f32, what: &str) {
    let mut it = rest.split_whitespace();
    assert_eq!(it.next().unwrap().parse::<usize>().unwrap(), count, "{what}: count");
    let sum: f64 = flat.iter().map(|&v| v as f64).sum();
    close(sum as f32, it.next().unwrap().parse().unwrap(), tol * 10.0, &format!("{what} sum"));
    for kv in it {
        let (i, v) = kv.split_once('=').unwrap();
        let i: usize = i.parse().unwrap();
        close(flat[i], v.parse().unwrap(), tol, &format!("{what}[{i}]"));
    }
}

fn check(name: &str) {
    let path = dir().join(format!("{name}.gguf"));
    let data = std::fs::read(&path)
        .unwrap_or_else(|e| panic!("{}: {e}; run `make speech-fixtures` first", path.display()));
    let expect = std::fs::read_to_string(dir().join(format!("{name}.expect"))).unwrap();
    let file = Gguf::parse(&data).unwrap();
    let model = Model::load(&file).unwrap();
    let mel = log_mel(&sound(), model.config.n_mels);
    let audio = model.encode(&mel);
    let mut checked = 0;
    for line in expect.lines() {
        let (kind, rest) = line.split_once(' ').unwrap();
        match kind {
            "mel" => check_summary(rest, mel.frames, &mel.data, 2e-4, "mel"),
            "encode" => check_summary(rest, audio.positions, &audio.data, 3e-3, "encoder"),
            "logits" => {
                let mut d = model.decoder(&audio);
                for t in model.prompt("it").unwrap() {
                    assert!(model.feed(&mut d, t));
                }
                for kv in rest.split_whitespace() {
                    let (i, v) = kv.split_once('=').unwrap();
                    let i: usize = i.parse().unwrap();
                    close(d.logits[i], v.parse().unwrap(), 3e-3, &format!("logit {i}"));
                }
            }
            "greedy" => {
                let want: Vec<u32> = rest.split_whitespace().map(|t| t.parse().unwrap()).collect();
                let got = model.transcribe(&audio, "it", 10).unwrap();
                assert_eq!(got, want, "{name}: greedy tokens");
            }
            "text" => {
                let ids = model.transcribe(&audio, "it", 10).unwrap();
                let want: Vec<u8> = (0..rest.len())
                    .step_by(2)
                    .map(|i| u8::from_str_radix(&rest[i..i + 2], 16).unwrap())
                    .collect();
                assert_eq!(model.vocab.text(&ids).as_bytes(), &want[..], "{name}: text");
            }
            _ => panic!("unknown line {kind}"),
        }
        checked += 1;
    }
    assert_eq!(checked, 5, "{name}: every check ran");
}

#[test]
fn whisper_f32() {
    check("tiny-whisper-f32");
}

#[test]
fn whisper_mixed_formats() {
    check("tiny-whisper-mixed");
}

#[test]
fn unknown_language_is_refused() {
    let data = std::fs::read(dir().join("tiny-whisper-f32.gguf"))
        .expect("run `make speech-fixtures` first");
    let file = Gguf::parse(&data).unwrap();
    let model = Model::load(&file).unwrap();
    assert!(model.prompt("de").is_err());
    assert!(model.prompt("it").is_ok());
    assert!(model.prompt("en").is_ok());
}
