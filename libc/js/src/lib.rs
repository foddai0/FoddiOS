//! foddi-js: the JavaScript engine of the FoddiOS browser (ADR-0103).
//!
//! Written from the ECMAScript language specification (ECMA-262); no code
//! from other engines. Source text is parsed into a syntax tree
//! ([`parser`]), compiled to bytecode and run by an interpreter. There is
//! no JIT: no memory is ever both writable and executable.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod ast;
pub mod builtins;
pub mod compiler;
pub mod lexer;
pub mod number;
pub mod parser;
pub mod regexp;
pub mod str;
pub mod value;
pub mod vm;

pub use compiler::ModuleInfo;
pub use vm::{Engine, Host, NoHost};

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_run;
