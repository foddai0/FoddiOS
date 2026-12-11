# ADR-0011: Claude at the centre of FoddiOS

- Status: accepted (2026-12-10, before M15)

## Context
Valerio wants FoddiOS to be an operating system that works through Claude: the user connects their account once, then Claude is available everywhere. Concretely he asked for:
- connecting an account from the system, with a browser-style sign-in;
- Claude in file search, callable from any app with a shortcut, and able to search the web;
- document and spreadsheet apps (in the spirit of an office suite) that are unlocked when Claude is connected;
- an agent with full control of the system: when asked, Claude reorganizes files, opens apps, changes settings.

He chose to do this **before** the installer ("Prima Claude"). Two facts shape the design:
1. Since February 2026 Anthropic does not allow third-party applications to sign in with a Claude.ai subscription (Pro, Max): consumer OAuth tokens are reserved for Anthropic's own apps. Third-party software must use the **Claude API** with a key from a Claude Console account.
2. The Claude desktop app is proprietary (and built on Electron, which FoddiOS cannot run). Its code cannot be reused. FoddiOS uses only the **public, documented APIs**.

## Decision
- **Account connection.** The "Connect Claude" flow shows a link and a QR code for the Claude Console (`console.anthropic.com`), where the user signs in on a phone or PC and creates an API key, then types or pastes the key into FoddiOS. The key is stored on the disk by the system, readable only by the Claude server. If Anthropic offers a sign-in for third-party apps (OAuth for Console accounts), FoddiOS switches to it: the rest of the design does not change.
- **One system server, `claude-d`,** owns the key and the only connection to `api.anthropic.com`. Apps never see the key: they hold a capability to `claude-d` and ask it to run a conversation. `claude-d` enforces which apps may use which tools.
- **Transport written from scratch:** TLS 1.3 client (X25519, ChaCha20-Poly1305 and AES-GCM, SHA-2, ECDSA and RSA certificate checks, a small set of root certificates), an HTTP/1.1 client and a streaming (server-sent events) reader. No external crypto library: every primitive is written from the published standards (RFC 8446, 7748, 8439, 5869, 8017, FIPS 180-4, 186-5, 197, SP 800-38D) and checked against their test vectors.
- **API features used,** in order of milestones: the Messages API with streaming; server tools `web_search` and `web_fetch`; client tools that FoddiOS defines (files, apps, settings, search); later the code execution tool with Agent Skills for documents and spreadsheets, the memory tool, MCP connectors, and computer use on the FoddiOS screen.
- **The agent and permissions.** OS tools are grouped: *read* (list, read, search) runs freely; *change* (create, move, rename, write) runs and is shown in a log the user can undo where possible; *destructive* (delete, overwrite, settings that lock the user out) asks for confirmation in a system dialog. A "full control" switch in Settings removes the confirmations. Every action Claude takes is listed in an activity panel.
- **Model:** the default is the current Opus model; Settings will let the user pick another.

## Milestones
- **M15 TLS and HTTPS:** cryptography, TLS 1.3, certificates, a kernel random number source, HTTPS client. Done when an HTTPS request with a verified certificate gets a response.
- **M16 Claude connection and "Ask Claude":** `claude-d`, key setup with link and QR code, key saved on the disk, the Claude app (chat with streamed answers and web search), a global shortcut that opens Claude over any app.
- **M17 Claude agent:** OS tools (files, apps, windows, settings), confirmations, activity log, "full control".
- **M18 Claude search:** search box in the menu bar and in Files that asks Claude over file names and contents.
- **M19 Documents and Sheets:** office-style apps that work with Claude, unlocked once Claude is connected.
- Then setup and installation, terminal, our own bootloader (the former M15, M17, M18).

## Alternatives
- **Sign-in with a Claude.ai subscription:** not allowed for third-party apps; rejected.
- **Reusing the desktop app:** proprietary and Electron-based; rejected.
- **A proxy server outside FoddiOS** holding the key and speaking plain HTTP to the OS: avoids TLS, but sends the user's data through a third machine and needs hosting. Rejected: FoddiOS talks to Anthropic directly.
- **Using the Claude subscription through the Claude Agent SDK:** since May 2026 Anthropic lets third-party apps draw on a Pro/Max plan, but only through its Agent SDK (Python/TypeScript), which cannot run on FoddiOS; re-implementing its sign-in would break Anthropic's terms and risk the user's account. Kept as a future option in one form only: a small program of ours built on the Agent SDK running on the user's own PC, which FoddiOS talks to over the home network (the PC must stay on). Valerio chose the API key for now (2026-12-11). Max, Ultra and Team plans include monthly API credits, so the key costs nothing extra within them.
- **An external crypto library (for example a Rust TLS crate):** faster to get working, but against the "everything from scratch" rule; ARCHITECTURE.md allows it only with Valerio's explicit approval. Kept as a fallback if our TLS turns out unreliable.

## Consequences
- Using Claude costs API credits on the user's Console account (separate from a Claude.ai subscription).
- Our own TLS is security-critical code: it gets test vectors, a local TLS test server in `make test`, and conservative choices (TLS 1.3 only, no renegotiation, no 0-RTT, no session resumption at first).
- The installer moves later; until then the key lives on the test disk image.
