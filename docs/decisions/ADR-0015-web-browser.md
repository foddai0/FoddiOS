# ADR-0015: A web browser with FoddiOS's own engine

- Status: accepted (2026-12-12)

## Context
Valerio asked for a browser in FoddiOS that works soon. He mentioned Electron (Chromium plus Node.js, the base of Claude Desktop) as a possible starting point, and he would also accept a browser written from scratch.

What FoddiOS has today: a microkernel and servers written in Rust, no POSIX layer and no C library for native programs, one thread per process, no `mem_unmap`, a TCP/IP stack (netd), a TLS 1.3 client (ChaCha20-Poly1305 and X25519 only) with an HTTP/1.1 client, a display server with windows, anti-aliased Geist fonts at a few fixed sizes, and an EN/IT localization layer. The Windows subsystem (ADR-0013) is meant to run Claude Desktop for Windows unmodified at M25, which means Electron and therefore Chromium for Windows.

## Options
1. **Port Chromium or Electron natively.** Tens of millions of lines of C++ that expect POSIX or Win32: threads and SMP, `mmap`/`mprotect`, a JIT that needs writable-then-executable memory (V8), sockets, a GPU process, sandboxing, fontconfig/FreeType/HarfBuzz/Skia. Years of porting before the first page, and every upstream release would need rework. Not "soon".
2. **Port a smaller open-source engine** (NetSurf, GPL-2.0, C; Ladybird, BSD-2-Clause, C++; Servo, MPL-2.0, Rust with `std`; litehtml, BSD, C++ layout only). Each needs a C or C++ runtime, or a Rust `std` port, that FoddiOS does not have, plus their dependencies (libcurl/OpenSSL, FreeType, image libraries...). Building that runtime is itself a milestone, and the project's rule is to write FoddiOS from scratch (Valerio was also wary of reusing other projects' code).
3. **Write a small engine in Rust**, on top of what FoddiOS already has (TLS, HTTP, fonts, the display server): an HTML parser, a CSS subset and a block/inline layout. Text pages, documentation, Wikipedia, news and search results without scripts become usable within days; JavaScript, images and complex layouts come step by step.
4. **Run real Windows browsers through the Windows subsystem.** Once M25 runs Electron apps, Chrome, Edge or Firefox for Windows can run the same way, with full compatibility (JavaScript, video, modern sites). It shares all the work with the Claude Desktop goal, but it is many milestones away.

## Decision
- **Now: option 3**, a browser with FoddiOS's own engine, written from the WHATWG HTML and URL standards and the CSS 2.1 specification, with no code from other engines or libraries. Nothing third-party is used; if a later step wants an existing library (for example a JavaScript engine), it will be chosen with a compatible license (MIT, BSD, Apache-2.0 or MPL-2.0), written down in an ADR and named clearly to Valerio first.
- **Later: option 4** for full compatibility, as part of M25 (Chromium, Electron and Claude Desktop): no separate native Chromium port.
- **The engine** is the host-tested crate `libc/web` (`foddi-web`, `no_std` + `alloc`):
  - `url`: absolute URLs (`http`, `https`, `about:`), resolving links, dot segments, percent-encoding; what is typed in the address bar becomes a URL or a search.
  - `text` and `entity`: UTF-8 and windows-1252 (what pages call ISO-8859-1), the charset from the header or a `<meta>` tag, character references.
  - `html`: tokenizer (raw text elements, comments, attributes) and a forgiving tree builder (void elements, implied end tags of `p`, `li`, `dt`/`dd`, table rows and cells, `option`, headings and nested `a`; end tags close what was opened after their element; stray end tags are ignored; depth and node count are capped).
  - `css`: style sheets with `@media` evaluated against the window width (other at-rules skipped), selectors of type, `*`, class, id, `[attr]`, `[attr=value]`, `:link`, `:root`, descendant and child combinators. Anything else (pseudo-classes like `:hover`, sibling combinators) never matches, so state-dependent rules stay off.
  - `style`: a built-in style sheet after the rendering section of the HTML standard, the cascade (origin, `!important`, specificity, order), inheritance, inline `style` attributes and old presentational attributes (`bgcolor`, `align`, `<font>`); the properties used by the layout: `display`, colours and backgrounds, font size, weight and monospace family, `text-align`, `white-space`, `text-decoration`, `visibility`, list styles, margins (with `auto`), padding, borders, `width`/`max-width`.
  - `layout`: block boxes with collapsing vertical margins, borders, padding, `max-width` and centring; inline text broken into lines at spaces (long words are cut), alignment, preformatted text, list markers, `<br>`, table cells side by side on a line, form controls drawn as boxes. The output is a display list (rectangles, text runs, frames) with link areas and anchor positions. Fonts are measured through a `Metrics` trait, so the crate does not depend on the drawing library and its tests run on the host with fixed-width metrics.
- **The app** `userland/apps/browser`: toolbar (Back, Forward, Reload, address field with search through DuckDuckGo Lite, which needs no scripts), the page with wheel and keyboard scrolling, a status line with the target of the link under the pointer, the page title in the window title, `about:home` and error pages written in HTML and translated through the locale catalogs. Pages load over HTTP and HTTPS with redirects, external style sheets (up to 8 per page), a 3 MiB body limit. The app has its own heap (power-of-two size classes over mapped memory objects) because the engine needs `alloc`.
- **Network access.** The shell receives netd's endpoint without a badge and mints a new badge for each start of the browser (netd keeps one shared buffer per badge, and a badge cannot attach twice). `foddi-tls` gained `request_with_head` and `header` so the browser can read `Location` and `Content-Type`.
- **Tests.** Hosts under `.test` (reserved by RFC 6761) are resolved with the boot test's DNS helper and trusted only with the test root of `tools/tls-test`; every other host uses the DHCP DNS server and the bundled roots. `tools/nethelper.py` serves test pages (an external style sheet, a Latin-1 page, a long page), and the desktop boot test opens the browser, loads the page over HTTPS, follows a link, scrolls and goes back.

## Next steps (in this order)
1. **More sites over HTTPS**: AES-128-GCM (done on 2026-12-12: constant-time AES without tables in `foddi-crypto`, offered after ChaCha20, tested against `openssl s_server`), then the secp256r1 key exchange (done on 2026-12-12: constant-time, a key share for each group), TLS 1.2 (done on 2026-12-12: ECDHE with ECDSA or RSA, AES-128-GCM or ChaCha20-Poly1305, extended master secret, downgrade detection), then AES-256-GCM with SHA-384; `Accept-Encoding: gzip` with an inflate decoder.
2. **Images**: PNG, JPEG and GIF decoders, `<img>` with sizes, scaled to fit. (PNG and gzip done on 2026-12-12 in `libc/image`, written from RFC 1950–1952 and the PNG specification; JPEG (baseline and progressive) and GIF followed the same day.)
3. **Forms** (text fields, buttons, GET and POST), cookies, keyboard navigation of links, text selection and copy (with the clipboard, when it exists).
4. **Layout**: floats, `inline-block` widths, simple flexbox, real tables with column widths, more font sizes (a scalable font renderer).
5. **Responsiveness**: load in a separate thread (needs threads per process, M20) so the window keeps reacting while a page loads; tabs.
6. **JavaScript**: our own interpreter for a subset, or a properly licensed engine — a separate ADR.

## Consequences
- Many modern sites (built with JavaScript, flexbox or grid, or served only with older TLS versions or ciphers) look plain or do not open yet; the error page says when the secure connection is the reason. Text-first sites work.
- Each start of the browser takes a netd client slot (32 in all, no detach yet); a `NET_DETACH` request is needed before the browser is opened and closed many times in one session.
- The taskbar has one more app, so the centred app buttons moved left by 22 pixels (the boot test's coordinates changed with them).
