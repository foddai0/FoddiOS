//! FoddiOS as a server of the Model Context Protocol (MCP, ADR-0101):
//! the parts that need no system, so that the host tests cover them.
//!
//! - [`clients`]: the programs the user allowed, their tokens (only as
//!   hashes) and what each may do;
//! - [`rpc`]: one HTTP request of the protocol read and checked, and the
//!   answers written;
//! - [`tools`]: the system's tools as the protocol lists them.
//!
//! Written from the published specification (revision 2026-07-28, and
//! 2025-11-25 and 2025-06-18 for clients that still open with
//! `initialize`), without code from other implementations.

#![no_std]

pub mod clients;
pub mod rpc;
pub mod tools;
