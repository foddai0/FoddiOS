//! Chat formats: how a conversation is written as one prompt.
//!
//! GGUF files carry their chat template as a Jinja program
//! (`tokenizer.chat_template`). Rather than run Jinja, the engine
//! recognises the template families by their markers and writes the
//! prompt itself; an unknown template falls back to ChatML.

use crate::tokenizer::Tokenizer;
use alloc::string::String;
use alloc::vec::Vec;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// `<|im_start|>role\n...<|im_end|>\n` (Qwen, SmolLM, many others).
    ChatMl,
    /// `<|start_header_id|>role<|end_header_id|>\n\n...<|eot_id|>` (Llama 3).
    Llama3,
    /// `<|user|>\n...</s>\n` (Zephyr, TinyLlama).
    Zephyr,
    /// `<|user|>\n...<|end|>\n` (Phi-3).
    Phi3,
    /// `[INST] ... [/INST]` (Llama 2, Mistral).
    Inst,
    /// `<start_of_turn>user\n...<end_of_turn>\n` (Gemma).
    Gemma,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    System,
    User,
    Assistant,
}

pub struct Message<'a> {
    pub role: Role,
    pub text: &'a str,
}

impl Format {
    /// The format of a model, from its chat template.
    pub fn detect(template: Option<&str>) -> Format {
        let Some(t) = template else { return Format::ChatMl };
        if t.contains("<|im_start|>") {
            Format::ChatMl
        } else if t.contains("<|start_header_id|>") {
            Format::Llama3
        } else if t.contains("<start_of_turn>") {
            Format::Gemma
        } else if t.contains("<|user|>") && t.contains("<|end|>") {
            Format::Phi3
        } else if t.contains("<|user|>") {
            Format::Zephyr
        } else if t.contains("[INST]") {
            Format::Inst
        } else {
            Format::ChatMl
        }
    }

    /// The prompt for a conversation, ending where the assistant's next
    /// answer begins. The start token, when the model uses one, is added
    /// by the tokenizer.
    pub fn prompt(self, messages: &[Message]) -> String {
        let mut p = String::new();
        let role = |r: Role| match r {
            Role::System => "system",
            Role::User => "user",
            Role::Assistant => "assistant",
        };
        match self {
            Format::ChatMl => {
                for m in messages {
                    p.push_str("<|im_start|>");
                    p.push_str(role(m.role));
                    p.push('\n');
                    p.push_str(m.text);
                    p.push_str("<|im_end|>\n");
                }
                p.push_str("<|im_start|>assistant\n");
            }
            Format::Llama3 => {
                for m in messages {
                    p.push_str("<|start_header_id|>");
                    p.push_str(role(m.role));
                    p.push_str("<|end_header_id|>\n\n");
                    p.push_str(m.text.trim());
                    p.push_str("<|eot_id|>");
                }
                p.push_str("<|start_header_id|>assistant<|end_header_id|>\n\n");
            }
            Format::Zephyr | Format::Phi3 => {
                let end = if self == Format::Phi3 { "<|end|>\n" } else { "</s>\n" };
                for m in messages {
                    p.push_str("<|");
                    p.push_str(role(m.role));
                    p.push_str("|>\n");
                    p.push_str(m.text);
                    p.push_str(end);
                }
                p.push_str("<|assistant|>\n");
            }
            Format::Gemma => {
                // Gemma has no system role: the system text opens the first
                // user turn.
                let mut system: Option<&str> = None;
                for m in messages {
                    match m.role {
                        Role::System => system = Some(m.text),
                        Role::User | Role::Assistant => {
                            p.push_str("<start_of_turn>");
                            p.push_str(if m.role == Role::User { "user" } else { "model" });
                            p.push('\n');
                            if let Some(s) = system.take() {
                                p.push_str(s);
                                p.push_str("\n\n");
                            }
                            p.push_str(m.text.trim());
                            p.push_str("<end_of_turn>\n");
                        }
                    }
                }
                p.push_str("<start_of_turn>model\n");
            }
            Format::Inst => {
                let mut system: Option<&str> = None;
                let mut first = true;
                for m in messages {
                    match m.role {
                        Role::System => system = Some(m.text),
                        Role::User => {
                            if !first {
                                p.push_str("<s>");
                            }
                            p.push_str("[INST] ");
                            if let Some(s) = system.take() {
                                p.push_str(s);
                                p.push_str("\n\n");
                            }
                            p.push_str(m.text.trim());
                            p.push_str(" [/INST]");
                            first = false;
                        }
                        Role::Assistant => {
                            p.push(' ');
                            p.push_str(m.text.trim());
                            p.push_str("</s>");
                        }
                    }
                }
            }
        }
        p
    }

    /// Tokens that end the assistant's turn, besides the model's own end
    /// token.
    pub fn stop_tokens(self, tok: &Tokenizer) -> Vec<u32> {
        let names: &[&str] = match self {
            Format::ChatMl => &["<|im_end|>", "<|endoftext|>"],
            Format::Llama3 => &["<|eot_id|>", "<|end_of_text|>"],
            Format::Phi3 => &["<|end|>", "<|endoftext|>"],
            Format::Zephyr | Format::Inst => &["</s>"],
            Format::Gemma => &["<end_of_turn>", "<eos>"],
        };
        let mut v: Vec<u32> = names.iter().filter_map(|n| tok.id(n)).collect();
        if let Some(e) = tok.eos
            && !v.contains(&e)
        {
            v.push(e);
        }
        v
    }
}
