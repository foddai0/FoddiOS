# ADR-0001: Rust as the kernel language

- Status: accepted (2026-12-10, Valerio)

## Context
The kernel and system servers need a systems language with no runtime.

## Decision
Rust, `no_std`, target `x86_64-unknown-none`, with minimal inline assembly. The toolchain version is pinned in `rust-toolchain.toml`.

## Alternatives
- C: the classic choice with the most learning material, but memory bugs are found only at runtime.
- Zig: pleasant for low-level work, but still immature with few kernel examples.

## Consequences
Most memory errors are rejected at compile time; `unsafe` is confined and documented with `// SAFETY:` comments. Steeper learning curve and fewer OS-dev tutorials than C.
