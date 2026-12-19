//! The models the app offers to download (ADR-0055). Only models whose
//! licence lets anyone use and share them (Apache-2.0 today) are listed;
//! each entry pins the file's size and SHA-256, so llmd keeps a download
//! only when it is exactly the file that was checked, and records the
//! licence and the date it was checked on the model's page.
//!
//! The files come from the publishers' own repositories on Hugging Face;
//! nothing of them is in the FoddiOS repository.

pub struct Entry {
    /// File name in `FoddiOS/models`.
    pub file: &'static str,
    /// The name shown.
    pub name: &'static str,
    pub publisher: &'static str,
    /// SPDX licence id, as the model's page stated it on `checked`.
    pub licence: &'static str,
    /// When the licence was checked: a record for reviews, not shown.
    #[allow(dead_code)]
    pub checked: &'static str,
    /// Billions of parameters, in tenths (5 = 0.5 B).
    pub params_tenths: u32,
    pub size: u64,
    pub sha256: &'static str,
    pub url: &'static str,
    /// Locale key of the one-line description.
    pub about: &'static str,
}

pub const CATALOG: &[Entry] = &[
    Entry {
        file: "qwen2.5-0.5b-instruct-q4_k_m.gguf",
        name: "Qwen2.5 0.5B Instruct",
        publisher: "Qwen",
        licence: "Apache-2.0",
        checked: "2026-12-17",
        params_tenths: 5,
        size: 491_400_032,
        sha256: "74a4da8c9fdbcd15bd1f6d01d621410d31c6fc00986f5eb687824e7b93d7a9db",
        url: "https://huggingface.co/Qwen/Qwen2.5-0.5B-Instruct-GGUF/resolve/main/qwen2.5-0.5b-instruct-q4_k_m.gguf",
        about: "models.about.small",
    },
    Entry {
        file: "qwen2.5-1.5b-instruct-q4_k_m.gguf",
        name: "Qwen2.5 1.5B Instruct",
        publisher: "Qwen",
        licence: "Apache-2.0",
        checked: "2026-12-17",
        params_tenths: 15,
        size: 1_117_320_736,
        sha256: "6a1a2eb6d15622bf3c96857206351ba97e1af16c30d7a74ee38970e434e9407e",
        url: "https://huggingface.co/Qwen/Qwen2.5-1.5B-Instruct-GGUF/resolve/main/qwen2.5-1.5b-instruct-q4_k_m.gguf",
        about: "models.about.balanced",
    },
    Entry {
        file: "smollm2-1.7b-instruct-q4_k_m.gguf",
        name: "SmolLM2 1.7B Instruct",
        publisher: "Hugging Face (HuggingFaceTB)",
        licence: "Apache-2.0",
        checked: "2026-12-17",
        params_tenths: 17,
        size: 1_055_609_536,
        sha256: "decd2598bc2c8ed08c19adc3c8fdd461ee19ed5708679d1c54ef54a5a30d4f33",
        url: "https://huggingface.co/HuggingFaceTB/SmolLM2-1.7B-Instruct-GGUF/resolve/main/smollm2-1.7b-instruct-q4_k_m.gguf",
        about: "models.about.english",
    },
];

/// The catalog entry of a file, if it has one.
pub fn find(file: &str) -> Option<&'static Entry> {
    CATALOG.iter().find(|e| e.file == file)
}
