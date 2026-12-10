# Status

_Last updated: 2026-12-10_

## Current milestone: M0 — Foundations

Done:
- Vision, architecture and roadmap approved (2026-12-10).
- Monorepo layout, pinned Rust toolchain, Limine 12.11.3 built from source with checksum verification.
- Minimal kernel that prints one line on COM1, booting from a hybrid ISO in both BIOS and UEFI.
- `make iso`, `make run`, `make test`; CI workflow; Docker build environment.

Next:
- M0 closed: CI green on GitHub (run 48614950370). The `m0` tag could not be pushed from the agent session (tag pushes are blocked there); create it from GitHub or locally.
- M1: structured kernel (serial driver module, framebuffer console with a built-in font, panic handler with message).

Open problems:
- The Docker image has not been built yet in a real Docker environment.
