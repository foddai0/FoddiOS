//! The parts of FoddiOS's sound that need no hardware, so that they can be
//! tested on the host (ADR-0090):
//!
//! - [`codec`]: the widgets of an HD Audio codec, the paths from its pins
//!   to its converters, and which output and input to use as plugs come
//!   and go (the `hda` driver);
//! - [`settings`]: the volume, the chosen output and which programs may
//!   use the microphone (`audiod` keeps them, the shell saves them).

#![cfg_attr(not(test), no_std)]

pub mod codec;
pub mod settings;
