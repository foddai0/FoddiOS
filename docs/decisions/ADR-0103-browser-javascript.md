# ADR-0103: JavaScript in the built-in browser

- Status: accepted (2026-12-22)
- Extends ADR-0023 (web browser) and its step 6.

## Context
On 2026-12-22 Valerio asked for the built-in browser to run JavaScript: without it, modern sites look broken. He also asked whether we could start from a "light" Chromium, something we can really install, and whether Chrome itself can be installed on FoddiOS.

The browser (ADR-0023) has FoddiOS's own engine, `libc/web`: HTML, CSS with flexbox and simple tables, images, forms and cookies, TLS 1.2 and 1.3. It has no JavaScript. What FoddiOS offers native programs today: Rust `no_std` + `alloc` (no Rust `std` port, no native C or C++ runtime), and threads per process only in progress (M20). Windows programs run through winrun, whose second 30-day plan (`docs/WINDOWS_COMPAT_PLAN.md`, days 31–60, ADR-0087) reaches Chromium's `content_shell` on day 46 and Electron on days 51–54.

## Options
1. **A "light" Chromium, native** (`content_shell`, the Chromium Embedded Framework, or a stripped Chromium build). There is no light Chromium: `content_shell` and CEF are the whole Blink and V8 engine with a minimal window around it, tens of millions of lines of C++ that need POSIX or Win32, threads and SMP, a JIT with writable-then-executable memory, a GPU process and a sandbox. A native port is the same work ADR-0023 rejected, and every Chromium release (about every four weeks, with security fixes) would need it again.
2. **Chromium for Windows through winrun.** Chromium's Windows builds (the project's snapshot builds or a third-party build; BSD-3-Clause plus the licences of its parts) or CEF's Windows binaries, unmodified, on winrun. This is already the plan (M24, M25 and days 31–60) and it is the way to full compatibility once it works. Security fixes arrive only when the user or a FoddiOS package updates that build. The user can also install Google Chrome for Windows themselves; FoddiOS never ships Chrome (it is under Google's terms, and its name and logo are Google's trademarks).
3. **Another engine**: Servo (MPL-2.0, Rust, needs Rust `std` and SpiderMonkey, a C++ engine with a JIT), WebKit/WPE (LGPL-2.1 and BSD, C++, POSIX), Ladybird (BSD-2-Clause, C++; it began inside SerenityOS, whose code the project rules exclude). Each needs a runtime FoddiOS does not have and is a port of months, with its own security updates to follow.
4. **Our engine plus a JavaScript engine.** The engine is only part of the work: the rest is the DOM, events, timers, `fetch`/`XMLHttpRequest`, storage and the layout changes scripts make.
   - QuickJS or QuickJS-ng (MIT, C): small and complete, but needs a C toolchain and C library for native FoddiOS programs.
   - Boa (MIT or Unlicense, Rust): written for Rust `std`.
   - Our own interpreter in Rust (`no_std` + `alloc`), written from the ECMA-262 specification, in line with the project's rule of writing FoddiOS from scratch.

## Decision
Two tracks, both on the roadmap:

- **Full compatibility (Chrome or Chromium for Windows running on FoddiOS): option 2.** Chromium and Electron for Windows through winrun stay the way to run sites that need a full browser engine (ADR-0023 still holds on this). Once `content_shell` shows pages (days 46–50), the built-in browser gets a second engine: Chromium's Windows build run by winrun, inside the FoddiOS browser window, chosen per site or by default in Settings. Downloading Chromium is done by the user from its project, or by a FoddiOS package only after a separate legal review of its licences and notices, of which build is used and of how it is kept updated; the build must be one that may be redistributed, without proprietary codecs or Widevine unless their licences allow it, and FoddiOS's notices must carry Chromium's full third-party credits (about:credits); Google Chrome is never bundled. In the FoddiOS interface this engine is called "Chromium (via winrun)", with no Chrome or Chromium logo.
- **JavaScript in our own engine now: option 4 with our own interpreter**, as milestone **D10**, a new host-tested crate `libc/js` (`foddi-js`, `no_std` + `alloc`): parser and bytecode interpreter for the ECMAScript language modern sites ship (ES2020 and later: classes, arrow functions, modules, `async`/`await`, Promises, regular expressions, JSON, `Map`/`Set`, typed arrays), a garbage collector, then the DOM bindings and Web APIs in `libc/web`. No JIT (no writable-then-executable memory, and an interpreter is easier to keep safe). Scripts run with limits on time and memory, and a page's scripts are designed not to reach anything outside the page (experimental, unaudited code). Web storage follows the cookie rules: kept per site, in memory unless the user chooses otherwise, and cleared with the cookies. QuickJS stays the fallback if our interpreter falls short; that choice would need a native C runtime, its own ADR and Valerio being told first, as ADR-0023 says.

## Consequences
- Simple interactive sites (menus, tabs, forms checked by scripts, pages that load their content with `fetch`) start working with D10; heavy web apps (video sites, mail, office suites) wait for Chromium through winrun.
- The test web server gets pages whose content exists only after their scripts run, and the desktop boot test checks it.
