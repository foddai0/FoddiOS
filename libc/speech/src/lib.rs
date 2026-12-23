//! foddi-speech: speech to text on the computer for FoddiOS (ADR-0109).
//!
//! Sound (16 kHz, mono) becomes a log-mel spectrogram ([`mel`]), a
//! Whisper-type encoder-decoder transformer turns it into tokens
//! ([`model`]) and the vocabulary turns the tokens into text ([`vocab`]).
//! The code is written from scratch from the paper of the model family
//! (Radford et al., "Robust Speech Recognition via Large-Scale Weak
//! Supervision", 2022) and the definitions of the short-time Fourier
//! transform and of the mel scale; the weights come in GGUF files, read
//! with `foddi-llm`'s reader, and its matrix kernels do the arithmetic.
//! [`listen`] prepares the microphone's sound and finds where a sentence
//! ends.

#![no_std]

extern crate alloc;

pub mod listen;
pub mod mel;
pub mod model;
pub mod vocab;

/// Sample rate of the sound the models take.
pub const SAMPLE_RATE: usize = 16_000;
