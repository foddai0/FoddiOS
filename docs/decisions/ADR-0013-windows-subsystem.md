# ADR-0013: Running Windows programs (the Windows subsystem)

- Status: accepted (2026-12-11, start of M18)

## Context
Valerio wants to install and use programs made for Windows on FoddiOS, in the way Wine does on Linux: the programs themselves stay exactly as they are, and FoddiOS provides what they expect from Windows. Two constraints shape the design:

- **Nothing copied.** FoddiOS is written from scratch (see `CLAUDE.md`). No code from Wine, ReactOS, Microsoft or any other project may be copied or ported. We work only from public documentation: Microsoft's "PE Format" specification, the Win32 API reference pages, and the published x64 calling convention and structure layouts (`NT_TIB`, `TEB`, `PEB`).
- **Programs are never rewritten or modified.** A Windows `.exe` is loaded byte for byte as its author shipped it.

A Windows x86-64 program is machine code for the same CPU FoddiOS runs on. What differs is everything around the code: the file format (PE instead of ELF), how it is loaded (sections, relocations, imports from DLLs), the calling convention of the DLL functions (Microsoft x64), the per-thread block reached through the GS register, and the API itself (`kernel32.dll`, `user32.dll`, ...).

## Decision
- **No CPU emulation.** Programs run natively at full speed, like any FoddiOS process. Only x86-64 (PE32+) programs are supported; 32-bit programs would need a different CPU mode and are out of scope.
- **`winrun`, one process per program.** A FoddiOS user program (`userland/win/winrun`) reads the `.exe` through the vfs, loads it into its own address space and jumps to its entry point. The Windows program and FoddiOS's DLL implementations share that process, as a program and its DLLs share a process on Windows. A crash of a Windows program ends only its `winrun`.
- **PE loader.** `libc/pe` (`foddi-pe`) reads PE32+ headers, sections, imports, exports and base relocations, with every offset checked (host tests include damaged files). `winrun` maps each section as its own memory object with its own protection: code executable and read-only, data writable and not executable, constants read-only. Images that carry relocations get a random base (address space layout randomisation, like Windows); the others go to their preferred base.
- **DLLs are FoddiOS code.** The import table of the program is filled with addresses of Rust functions in `winrun` (`api/kernel32.rs`, and later `user32`, `gdi32`, `msvcrt`, ...), declared `extern "win64"` so they follow the Microsoft x64 calling convention. Each function is written from its public documentation. DLL names match in any case, with or without `.dll`; the `api-ms-win-core-*` API sets map to `kernel32`.
- **Missing functions do not stop a program from starting.** Each import that FoddiOS does not provide yet points to a small stub. If the program calls it, `winrun` reports which function it was (for example `USER32.dll!MessageBoxA`) and ends the program with `STATUS_ENTRYPOINT_NOT_FOUND`. Many programs import functions they rarely or never call, so this lets them run, and the report tells us what to write next.
- **Thread and process environment blocks.** `winrun` builds a TEB and a PEB at the documented offsets (stack bounds, self pointer, ids, PEB pointer, last error, TLS slots; image base and heap in the PEB) and points GS at the TEB.
- **Kernel support, kept general:**
  - `set_gs_base` (system call 8): a per-thread user GS base, saved and restored on every switch. The kernel itself never uses GS.
  - `mem_map` flags: `MAP_EXECUTE` (executable, never writable: W^X) and `MAP_READ_ONLY`. Code is written through a second, writable mapping of the same memory object and run from the executable one.
  - SSE is enabled at boot and every thread saves its x87/SSE state (FXSAVE) on switches. Native FoddiOS code does not use SSE, but Windows programs use it everywhere.
- **Windows view of the system.** The disk (`/disk`) is drive `C:`, the system image (`/boot`) drive `Z:`. Code pages are UTF-8 (65001), as on a Windows system set to use UTF-8. Standard output and error go to the FoddiOS log, one line at a time prefixed with the program name, and, when the program was started from the desktop, to its console window.
- **Console window.** Files does not start programs itself: it sends the path to the shell in a memory object (`SHELL_RUN_WINDOWS`, on a shell capability with the apps badge), and the shell starts winrun with the vfs, the path and a display capability of its own, as it does for apps. winrun then opens an 80 x 25 text window (Geist Mono) for console programs. Standard input is the Windows console's line input mode: typed text is echoed and editable with Backspace, and a read returns at Enter with "\r\n" (`ReadFile`, `ReadConsoleA/W`, `fgets`, `getchar`); Ctrl+Z then Enter ends the input. Closing the window or Ctrl+C ends the program at once with `STATUS_CONTROL_C_EXIT`, as on Windows. A program that ends by itself leaves its window open with the exit code until a key is pressed or the window is closed, so a double-clicked program does not vanish before its output can be read (Windows closes it at once; this is a deliberate difference). Programs started by init (the boot demos) have no window and their standard input is at its end.
- **Exceptions.** Structured exception handling follows the documented x64 model: `RaiseException` captures the caller's registers into a `CONTEXT` and walks the program's frames with its `.pdata` unwind information (`RtlLookupFunctionEntry`, `RtlVirtualUnwind`), calling the language handlers; a handler that catches calls `RtlUnwindEx`, which runs the termination handlers and resumes in the catching frame. `__C_specific_handler` serves C `__try`/`__except`/`__finally`; GCC's C++ runtime brings its own handler and only needs these functions. winrun's functions have no unwind information, so a walk starts at the program frame that raised and, when it reaches winrun's code, continues from the outer dispatch or unwind that winrun records (what Windows calls nested exceptions and collided unwinds; libgcc relies on them for C++ cleanups). Processor exceptions (access violation, division by zero) are not delivered to the program yet: that needs the kernel to pass user faults back to winrun.
- **Tests.** The test programs (`userland/win/fixtures/*.c`) are plain Win32 C programs, built in CI with clang and lld-link, the import libraries generated by `llvm-dlltool` from lists of function names; no Windows SDK is needed. They would run unchanged on Windows. The boot test runs `hello.exe` (console output in UTF-8 and UTF-16, relocations, heap, `VirtualAlloc`, TLS slots, `LoadLibrary`/`GetProcAddress`, exit code), `missing.exe` (a call to a missing function) and `crt.exe`, an ordinary C program built by MinGW-w64 GCC (its start-up code, `msvcrt`, static TLS, floating point).
- **Variadic functions** such as `printf` cannot be defined in stable Rust; a small assembly entry stores the four argument registers in their home slots (which the caller always reserves) and passes a pointer to the first variadic slot, which is a Windows `va_list`, to the Rust implementation.

## Goal and plan

(Milestone numbers as of the roadmap after M19, installation and updates, was inserted.)
Valerio set the end goal (2026-12-11): real Windows applications must run on FoddiOS as they do on Windows, with graphics, sound and microphone. The benchmark is the official **Claude Desktop for Windows**, downloaded from Anthropic and run unmodified: an Electron application, that is Chromium plus Node.js. It is never patched, repackaged or impersonated, and it talks to Anthropic only as it does on Windows.

Chromium is one of the most demanding Windows programs. Besides the basics it needs many threads and processes, its sandbox (job objects, restricted tokens, named pipes, shared sections), direct `ntdll` calls, structured exceptions and unwinding, the registry, COM, Winsock, DirectWrite for text, and Direct3D 11 through ANGLE, with a software fallback (SwiftShader) that lets us start without a GPU driver. The stages below lead there; each ends with a program that runs and is checked in `make test`.

1. **Console programs** (M18, step 1 done): loader, kernel32 core, demo programs.
2. **C runtime programs** (M18, `msvcrt` and exceptions done): `msvcrt.dll` and the Universal CRT API sets (printf, malloc, files, arguments), static TLS and TLS callbacks, protection changes for start-up code, exceptions and unwinding (`.pdata`, `RtlUnwindEx`, `__C_specific_handler`). Test: programs built by MinGW-w64 GCC.
3. **Files and the console window** (M18, done): `CreateFile` and friends on `C:` through the vfs, a console window on the desktop with keyboard input, `.exe` files opened from Files.
4. **Processes, threads and memory** (M20): several threads per process and SMP in the kernel, `mem_unmap` and `mem_protect`; `CreateThread`, events, mutexes, semaphores, waits, `CreateProcess`, pipes; DLL files loaded from disk; the registry.
5. **Windows and drawing** (M21): `user32` (windows, messages, keyboard, mouse, clipboard) and `gdi32` over the display server, common controls and dialogs. Test: a notepad-like program.
6. **Network** (M22): Winsock over netd (TCP, UDP, DNS, IPv6 later), `iphlpapi`, the certificate store APIs.
7. **Sound and microphone** (M23): an audio driver (virtio-sound, then Intel HD Audio), a FoddiOS audio server, and WASAPI, `winmm` and the MMDevice COM interfaces over it.
8. **Modern graphics and text** (M24): COM, DirectWrite and Direct2D basics, DXGI and Direct3D 11 in software first, then on the GPU when FoddiOS has a GPU driver with acceleration.
9. **Chromium and Electron** (M25): the sandbox objects, the rest of `ntdll`, `shell32`, `ole32`, then Electron sample apps and finally the Claude Desktop installer and app.

## Alternatives
- **Porting or reusing Wine.** Wine is the proven way to do this, but it is large, written for POSIX systems and licensed under the LGPL; copying any of it is excluded by the project rules. We follow the same idea and write our own code.
- **A virtual machine with real Windows.** It needs a Windows licence and a hypervisor in FoddiOS, and the programs would not be part of the FoddiOS desktop.
- **CPU emulation** (as for running x86 programs on ARM). Not needed: FoddiOS runs on x86-64, so the code can run directly.
- **Translating programs ahead of time.** Rewriting the machine code of a program would modify it, which Valerio excluded, and is far harder than providing the API.
- **A Windows-compatible kernel interface (NT system calls).** Windows programs call DLLs, not the kernel directly; implementing the documented DLL interface is enough and keeps the microkernel unchanged apart from the small, general additions above.

## Consequences
- Windows compatibility grows function by function. The stubs tell us which functions real programs need first.
- The kernel gains a GS base per thread, executable mappings and SSE state; the FPU state adds 512 bytes per thread and a save and restore per switch.
- Without `mem_unmap`, the writable aliases of code stay mapped for the life of the program, and `VirtualFree` cannot return memory yet.
- Programs that generate code at run time (JIT compilers) need `VirtualAlloc` with execute rights and protection changes; they are not supported until `mem_protect` exists.
- Exit codes are Windows codes (for example `0xC0000139`); the kernel logs them as signed numbers.
