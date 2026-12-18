//! Runs a GGUF model on the host: `cargo run --release --example run --
//! MODEL.gguf "question" [tokens]`. It prints the answer (greedy, so the
//! same every time), its tokens and the speed. Used to check the engine
//! on real models, which are never in the repository (ADR-0055).

use foddi_llm::TextStream;
use foddi_llm::chat::{Format, Message, Role};
use foddi_llm::gguf::Gguf;
use foddi_llm::model::{Model, State};
use foddi_llm::sample::argmax;
use foddi_llm::tokenizer::Tokenizer;
use std::io::Write;
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: run MODEL.gguf \"question\" [tokens]");
        std::process::exit(2);
    }
    let max: usize = args.get(3).and_then(|n| n.parse().ok()).unwrap_or(64);
    let start = Instant::now();
    let data = std::fs::read(&args[1]).expect("cannot read the model file");
    let file = Gguf::parse(&data).expect("not a GGUF file");
    let tok = Tokenizer::load(&file).expect("tokenizer");
    let model = Model::load(&file).expect("model");
    let format = Format::detect(file.get_str("tokenizer.chat_template"));
    let stops = format.stop_tokens(&tok);
    let c = &model.config;
    println!(
        "loaded: {:?}, {} layers, {} wide, {} tokens, {:?} chat, {} ms",
        c.arch,
        c.layers,
        c.dim,
        c.vocab,
        format,
        start.elapsed().as_millis()
    );
    let prompt = format.prompt(&[Message { role: Role::User, text: &args[2] }]);
    let ids = tok.encode(&prompt, true, true);
    println!("prompt: {} tokens: {ids:?}", ids.len());
    let mut state = State::new(&model, (ids.len() + max).max(64)).expect("memory");
    let t = Instant::now();
    for (i, &id) in ids.iter().enumerate() {
        let ok = if i + 1 == ids.len() {
            model.forward(&mut state, id)
        } else {
            model.feed(&mut state, id)
        };
        assert!(ok);
    }
    let prompt_ms = t.elapsed().as_millis();
    let t = Instant::now();
    let mut out = Vec::new();
    let mut stream = TextStream::new();
    let mut next = argmax(&state.logits);
    print!("answer: ");
    while out.len() < max && !stops.contains(&next) {
        out.push(next);
        let mut piece = Vec::new();
        tok.piece(next, &mut piece);
        print!("{}", stream.push(&piece));
        std::io::stdout().flush().ok();
        if !model.forward(&mut state, next) {
            break;
        }
        next = argmax(&state.logits);
    }
    let gen_ms = t.elapsed().as_millis().max(1);
    println!();
    println!("tokens: {out:?}");
    println!(
        "speed: prompt {prompt_ms} ms, {} tokens in {gen_ms} ms ({:.1} per second)",
        out.len(),
        out.len() as f64 * 1000.0 / gen_ms as f64
    );
}
