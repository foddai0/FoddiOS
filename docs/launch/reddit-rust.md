# r/rust draft

**Title:** A whole OS and desktop in Rust: FoddiOS (microkernel, drivers, TLS, GUI toolkit, Win32 layer)

**Body:**

FoddiOS is a from-scratch x86_64 OS where nearly everything is Rust: kernel, user-space
drivers, a TLS 1.3 stack, an HTML/CSS engine for a small browser, an anti-aliased GUI toolkit,
and a Windows subsystem. Two Cargo workspaces (kernel and userland, different code models) plus
`no_std` library crates that are tested on the host (crypto against test vectors, TLS against
local servers, JSON, QR codes).

Some things that may interest Rust people:
- Every `unsafe` block carries a `// SAFETY:` comment; clippy with `-D warnings` gates every
  merge.
- Library crates are `no_std` + `alloc`, so the same code runs in the OS and in host tests.
- <one or two concrete, true numbers from the release, e.g. lines of code, test count>.

ISO and source: <release URL>. MIT licensed; independent project.

_FoddiOS is an independent project, not affiliated with or endorsed by Anthropic. Claude is a
trademark of Anthropic, PBC._
