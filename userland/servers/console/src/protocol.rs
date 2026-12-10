//! Console server protocol (IPC labels).
//!
//! - `WRITE`: `data[0]` = byte count (≤ 40), `data[1..6]` = UTF-8 bytes.
//! - `KEY`: `data[0]` = a Unicode scalar value typed on the keyboard.

pub const WRITE: u64 = 1;
pub const KEY: u64 = 2;
