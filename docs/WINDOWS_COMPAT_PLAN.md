# Windows compatibility: the 30-day program

_Started 2026-12-17 at Valerio's request. Decision record: ADR-0040. Design of the subsystem: ADR-0013 (console, runtime, processes) and ADR-0020 (windows and drawing)._

## Goal

Make `winrun`, FoddiOS's own Windows subsystem, run most of today's ordinary Windows programs directly on the FoddiOS desktop, in the way Wine does on Linux, and written from scratch from public documentation only (Microsoft Learn API reference, the PE/COFF specification, the x64 ABI, published file formats). No code is copied from Wine, ReactOS or any other project; their source is not read either. Programs are never modified.

One task a day for 30 days. Each task is a real piece of work (about an hour of coding or more, with tests in `make test`), not a five-minute change. A task that does not fit in one day is split, and the rest goes to the top of the next day; a task that finishes early continues with its "stretch" items.

## Where it stands at day 0 (2026-12-17)

Done before the program (M18, M20, M21; PRs 19–45): PE32+ loader with ASLR and W^X, kernel32 core, msvcrt and the UCRT, structured exceptions and unwinding, Visual C++ exceptions (`__CxxFrameHandler3`), MinGW C++ exceptions, files on `C:`, the console window (plain text, line input), threads and synchronisation, virtual memory, processes and pipes, DLL files from disk, the registry, user32 and gdi32 (windows, messages, painting, DCs, DIB sections, fonts), resources, dialogs, the standard controls (button, static, edit, list box, combo box, scroll bars), menus and accelerators, the Open/Save As dialogs, the system clipboard. 18 test programs run at every boot; `xnote.exe` (a notepad-like editor) is checked on the desktop.

Missing for "most programs": console colours and VT sequences, Visual C++ 2019+ exception tables (FH4), cross-process named objects, file mappings, much of ntdll, locales, COM, comctl32 (list view, tree view, toolbar, status bar), icons and cursors, Winsock, WinHTTP, the crypto APIs, the shell APIs, 32-bit programs, installers, sound, GDI+.

## How each day runs

1. Read this file, `docs/STATUS.md` and the open pull requests; take the first task whose state is `todo`.
2. Branch `win/dNN-short-name` from `develop`; set the task to `doing` in the first commit.
3. Implement from public documentation; add or extend a test program in `userland/win/fixtures` and its checks in `make test`.
4. `make lint` and the full `make test` (BIOS and UEFI) on the exact commit (`tools/local-gate.sh`). From 2026-12-18 heavy runs go to Valerio's PC through Remote Control when it is online; otherwise they run in the cloud.
5. Pull request to `develop` (CHANGELOG line, STATUS and this file updated), merge once the gate passed, task set to `done (PR #n)`.
6. A short summary in Italian to Valerio: what now works, what is next.

If a usage limit is near, stop at a clean checkpoint (committed, pushed, this file updated) and continue the next day.

## The plan

States: `todo`, `doing (branch)`, `done (PR #n)`, `split` (the rest moved to the next row).

### Week 1 — Console and runtime foundations

| Day | Task | Done when (checked in `make test`) | State |
|-----|------|------------------------------------|-------|
| 1 | **Console screen buffer**: a real buffer behind the console (cells with character and attribute, cursor), with or without a window. `SetConsoleTextAttribute`, `SetConsoleCursorPosition`, `Get/SetConsoleCursorInfo`, `GetConsoleScreenBufferInfo(Ex)`, `FillConsoleOutputCharacter/Attribute`, `Write/ReadConsoleOutput(Character/Attribute)`, `WriteConsoleOutput`, `ScrollConsoleScreenBuffer`, `Get/SetConsoleTitle`, console modes kept per handle. Virtual terminal sequences (cursor movement, erase, SGR colours incl. 256/true colour mapped to the 16 colours, save/restore, scrolling, window title) when `ENABLE_VIRTUAL_TERMINAL_PROCESSING` is on. The console window draws the 16 colours | `console.exe` (MinGW) writes with attributes and VT sequences and reads the buffer back cell by cell at every boot; the desktop test opens it from Files and checks coloured pixels | done (PR #62) |
| 2 | **Console input**: character mode (`ENABLE_LINE_INPUT` off), `ReadConsoleInput`, `PeekConsoleInput`, `GetNumberOfConsoleInputEvents`, `FlushConsoleInputBuffer`, `KEY_EVENT_RECORD` with virtual-key codes and scan codes, `_getch`/`_kbhit`, `SetConsoleCtrlHandler` (Ctrl+C to the handler), `WriteConsoleInput`; child processes share their parent's console window | A text-menu fixture driven by arrow keys and Enter on the desktop; Ctrl+C reaches the handler; a child's output appears in the parent's window | done except the shared console of child processes, moved to day 4 (PR #63) |
| 3 | **Visual C++ 2019+ runtime**: `vcruntime140_1.dll` with `__CxxFrameHandler4` (compressed FH4 tables, from Microsoft's published description), the start-up imports Visual C++ programs make (`_configure_narrow_argv`, `_initialize_onexit_table`, `_register_onexit_function`, `_crt_atexit`, `_seh_filter_exe`, `_set_app_type`, `__p___argc`...), `__std_exception_copy/destroy`, `__std_type_info_*`, `_purecall`, `__current_exception*`; `/GS` failure reporting (`__report_gsfailure` path through `RaiseFailFastException`) | A fixture whose FH4 tables are generated by `tools/fh4conv.py` from clang's FH3 tables catches, rethrows and destroys like vcxx.exe, then ends with `__fastfail`; `longjmp` through C++ frames | done (PR #65) |
| 4 | **Environment and process details**: environment blocks (`GetEnvironmentStrings(W)`, `Get/SetEnvironmentVariable`, `ExpandEnvironmentStrings`, inheritance and `lpEnvironment` in `CreateProcess`), default variables (`PATH`, `USERPROFILE`, `APPDATA`, `TEMP`, `SystemRoot`...), `GetStartupInfo` with the real launch data, handle inheritance for files, `CommandLineToArgvW`, `GetTempPath`/`GetTempFileName`, `SearchPath`; child processes share their parent's console (from day 2) | A fixture checks variables in itself and in a child, the argv splitting rules of the documentation and a temporary file | done except reading the parent's console input in a child (branch `win/d04-environment`) |
| 5 | **Files, part 2**: sharing modes and `ERROR_SHARING_VIOLATION`, `LockFile(Ex)`, file mappings on files and on the paging file (`CreateFileMapping`, `MapViewOfFile(Ex)`, `FlushViewOfFile`, `UnmapViewOfFile`), `GetFileInformationByHandle(Ex)`, `SetFileInformationByHandle`, `GetFinalPathNameByHandle`, `\\?\` paths, `FindFirstFileEx`, `CopyFileEx`/`MoveFileEx` flags, `GetDiskFreeSpaceEx`, `GetVolumeInformation` | A fixture maps a file, changes it through the view, reads it back with `ReadFile`, and is refused a second exclusive open | done (branch `win/d05-files`) |

### Week 2 — System services

| Day | Task | Done when | State |
|-----|------|-----------|-------|
| 6 | **Named objects across processes**: a small object namespace shared by all Windows processes (`\BaseNamedObjects`, `Local\`, `Global\`): named events, mutexes, semaphores and file mappings, `ERROR_ALREADY_EXISTS`, `Open*` functions, `WAIT_ABANDONED`. Single-instance programs rely on this | Two processes share a named mapping and signal each other with a named event; the second instance of a program sees `ERROR_ALREADY_EXISTS` | todo |
| 7 | **ntdll and versions**: `RtlGetVersion`, `GetVersionEx`, `VerifyVersionInfo` (FoddiOS answers as Windows 10 22H2, build 19045, with a FoddiOS marker in the registry), `Rtl*` strings and heap, `NtQueryInformationProcess`, `NtQuerySystemInformation` basics, `NtQueryObject`, `RtlNtStatusToDosError`; `version.dll` (`GetFileVersionInfo(Size)`, `VerQueryValue` from `VS_VERSIONINFO` resources) | A fixture reads its own version resource and the OS version through four APIs and gets the same answer | todo |
| 8 | **Locales and text**: en-US and it-IT locales following the FoddiOS language (`GetUserDefaultLocaleName`, `GetLocaleInfoEx`, LCIDs, `GetUserDefaultUILanguage`), `CompareStringEx`/`lstrcmpi`, `LCMapStringEx` (upper/lower case, sort keys), code pages 1252, 437 and 850 in `MultiByteToWideChar`/`WideCharToMultiByte`, `GetDateFormatEx`, `GetTimeFormatEx`, `GetNumberFormatEx`, `GetCurrencyFormatEx`, `setlocale` in the C runtimes | A fixture formats a date, a time, a number and a currency in English and Italian and converts text through each code page | todo |
| 9 | **Time, system information, user folders**: time zones (`GetTimeZoneInformation`, `GetDynamicTimeZoneInformation`, `SystemTimeToTzSpecificLocalTime`), `GetSystemInfo` with the real processor count, `GetLogicalProcessorInformation(Ex)`, `GlobalMemoryStatusEx`, `GetComputerName(Ex)`, `GetUserName`; a user profile tree `C:\Users\<name>\` (Desktop, Documents, Downloads, AppData\Roaming, AppData\Local) with `SHGetKnownFolderPath` and `SHGetFolderPath` | A fixture checks the memory and processor numbers against `sys_info`, the profile folders exist and round-trip a file | todo |
| 10 | **COM runtime**: `CoInitialize(Ex)`, `CoCreateInstance` and `CoGetClassObject` through `HKCR\CLSID\{...}\InprocServer32` DLLs, `DllGetClassObject`/`DllCanUnloadNow`, `IUnknown`/`IClassFactory`/`IMalloc`, `CoTaskMem*`, GUID functions, `oleaut32` basics (`BSTR`, `VARIANT`, `SAFEARRAY`), built-in classes registered by winrun itself | A fixture registers a COM server DLL in the registry, creates its object through `CoCreateInstance` and calls it; BSTR and VARIANT round trips | todo |

### Week 3 — Desktop programs

| Day | Task | Done when | State |
|-----|------|-----------|-------|
| 11 | **comctl32, part 1**: `InitCommonControls(Ex)`, image lists, status bar (parts, text), toolbar (buttons with bitmaps, separators, tooltips), progress bar, trackbar, up-down | A fixture with a toolbar, a status bar and a progress bar; the desktop test clicks a toolbar button and checks the status text | todo |
| 12 | **comctl32, part 2**: list view (report and icon views, columns, sorting, selection, `LVN_*` notifications), tree view (items, expand/collapse, selection), tab control, header | A fixture fills a list view and a tree view; keyboard and mouse selection checked | todo |
| 13 | **Window management**: resizing windows by their edges (with the display server's resize support), `WM_GETMINMAXINFO`, `WM_SIZING`, every `ShowWindow` state, `SetWindowPos` flags, owned windows and z-order, `GetWindowPlacement`, DPI functions (`SetProcessDpiAwarenessContext`, `GetDpiForWindow`, `GetSystemMetricsForDpi`), `dwmapi` and `uxtheme` basics | The desktop test drags a corner of a Windows program and checks that its layout follows | todo |
| 14 | **Icons, cursors and bitmaps**: `LoadImage`, `LoadIcon`, `LoadCursor`, `LoadBitmap` (BMP, ICO and CUR resources and files, PNG inside icons through `foddi-image`), `DrawIcon(Ex)`, `CreateIconIndirect`, `SetCursor` changing the pointer through the display server, system icons and cursors, window icons in the title bar and the taskbar | A fixture shows its own icon in the title bar and the taskbar, and the pointer shape changes over its edit control | todo |
| 15 | **Fonts and more common dialogs**: `EnumFontFamiliesEx`, `GetTextExtentExPoint`, `GetCharABCWidths`, font sizes and weights mapped onto the bundled faces, `ChooseColor`, `ChooseFont`, `PrintDlg` answered properly; the Common Item Dialog (`IFileOpenDialog`, `IFileSaveDialog`) on the COM runtime | A fixture opens the colour and font dialogs and a modern file dialog on the desktop | todo |

### Week 4 — Network, security, shell

| Day | Task | Done when | State |
|-----|------|-----------|-------|
| 16 | **Shell**: `ShellExecute(Ex)` (open documents with FoddiOS apps, start programs), `SHFileOperation`, `SHBrowseForFolder`, shell links (`.lnk`, `IShellLink`/`IPersistFile`), `SHGetFileInfo`, file drag-and-drop from Files (`WM_DROPFILES`, `DragQueryFile`) | A fixture creates a shortcut, resolves it, copies a folder with `SHFileOperation` and opens a text file in FoddiOS's viewer | todo |
| 17 | **Winsock, part 1**: `WSAStartup`, TCP and UDP sockets over netd, `getaddrinfo`/`GetAddrInfoW`, `gethostbyname`, `connect`/`send`/`recv`/`sendto`/`recvfrom`, `select`, `shutdown`, `closesocket`, `ioctlsocket(FIONBIO)` | A fixture fetches a page from the test web server and resolves `foddios.test` | todo |
| 18 | **Winsock, part 2 and iphlpapi**: `bind`/`listen`/`accept`, IPv6, non-blocking sockets with `WSAPoll` and `WSAEventSelect`, `WSASend`/`WSARecv`, socket options; `GetAdaptersAddresses`, `GetBestRoute`, `GetIfTable2` basics | An echo server fixture answers the host's `tcp-echo-check.py`; adapter addresses match netd's | todo |
| 19 | **HTTP for programs**: WinHTTP (`WinHttpOpen`, `Connect`, `OpenRequest`, `SendRequest`, `ReceiveResponse`, `QueryHeaders`, `ReadData`) and WinINet basics (`InternetOpen`, `InternetOpenUrl`, `InternetReadFile`, `HttpQueryInfo`) over `foddi-tls`; `URLDownloadToFile` | A fixture downloads a file over HTTPS from the test server through each API | todo |
| 20 | **Cryptography APIs**: `bcrypt` (`BCryptGenRandom`, SHA-1/2 hashes, HMAC, AES-CBC/GCM, `BCryptDeriveKeyPBKDF2`), `advapi32` `CryptGenRandom`/`RtlGenRandom`, `crypt32` (`CertOpenStore` with the bundled roots, `CertGetCertificateChain`, `CertVerifyCertificateChainPolicy`, `CryptStringToBinary`), DPAPI (`CryptProtectData`/`CryptUnprotectData` with a per-user key) | Known-answer tests for every algorithm; a certificate chain from the test server verifies, an untrusted one does not | todo |

### Week 5 — 32-bit programs

Most installers and many older programs are still 32-bit. The kernel runs them in compatibility mode (a 32-bit code segment in long mode, as 64-bit Windows does with WOW64); winrun stays 64-bit and calls cross through generated thunks.

| Day | Task | Done when | State |
|-----|------|-----------|-------|
| 21 | **32-bit code in the kernel and the PE32 loader**: a 32-bit user code segment, entering and leaving compatibility mode, faults from 32-bit code, `foddi-pe` reading PE32 images, mapping below 4 GiB; ADR | A hand-made 32-bit program computes a value and exits with it through a thunk | todo |
| 22 | **32-bit thunks for kernel32 and msvcrt**: stdcall/cdecl argument conversion generated from the function signatures, a 32-bit TEB/PEB reached through FS, 32-bit TLS; MinGW i686 fixtures (`hello32.exe`, `crt32.exe`) | Both run at every boot with the same checks as their 64-bit versions | todo |
| 23 | **32-bit exceptions and threads**: the x86 SEH chain (`FS:[0]`), `_except_handler3/4`, `__CxxFrameHandler3` for x86, `RaiseException` and unwinding, `CreateThread` for 32-bit code | `seh32.exe` and `cxx32.exe` pass the checks of their 64-bit versions | todo |
| 24 | **32-bit GUI programs**: user32/gdi32/comctl32 thunks, callbacks from 64-bit to 32-bit (window procedures, dialog procedures, enumerations, timers), 32-bit resources | `xnote32.exe` opens, edits and saves a file on the desktop | todo |

### Week 6 — Installing, sound, pictures, real programs

| Day | Task | Done when | State |
|-----|------|-----------|-------|
| 25 | **Installers and installed programs**: self-extracting installers (payload read from the program's own file), `cabinet.dll` FDI extraction, `C:\Program Files` and `C:\Program Files (x86)`, the registry `Uninstall` keys, shortcuts from the installer shown in the FoddiOS Start menu, "Windows programs" in Settings (list, open, uninstall), labels in English and Italian | A fixture installer (made with our own packer) installs a program; it appears in the Start menu and Settings and uninstalls cleanly | todo |
| 26 | **Sound, part 1: the FoddiOS audio path**: an Intel HD Audio driver (QEMU `intel-hda` + `hda-duplex`) and an audio server with mixing of several streams; playback and capture | A native test plays a tone captured by QEMU into a WAV file that the host checks for its frequency | todo |
| 27 | **Sound, part 2: Windows audio**: `winmm` (`waveOut*`, `waveIn*`, `PlaySound`, `timeGetTime`, `timeBeginPeriod`), and WASAPI on the COM runtime (`IMMDeviceEnumerator`, `IAudioClient`, `IAudioRenderClient`, `IAudioCaptureClient`) | A fixture plays a tone through each API and records the microphone (QEMU input from a WAV file) | todo |
| 28 | **GDI+**: `gdiplus.dll` flat API (`GdiplusStartup`, graphics on HDCs and bitmaps, pens, brushes, paths, anti-aliased shapes, images loaded from PNG/JPEG/GIF/BMP through `foddi-image`, `DrawString` with the bundled fonts, saving PNG) | A fixture draws shapes and a picture with GDI+; pixels checked | todo |
| 29 | **Real open-source programs**: `tools/win-apps.sh` fetches pinned sources of real programs from GitHub (for example Lua, SQLite's shell, a small Win32 GUI program) and builds them with MinGW; they run in `make test`; whatever breaks is fixed. `docs/WINDOWS-APPS.md` lists what runs and what is missing | At least three unmodified real programs pass their own smoke tests in winrun | todo |
| 30 | **Missing-function report and wrap-up**: when a program calls a function winrun does not have, a dialog says which one (EN/IT) and the report is kept in `C:\FoddiOS\winrun-missing.log` for Claude and for us; start-up time measured and improved; ADRs and docs updated; the plan for the next 30 days (Direct3D 11 in software, DirectWrite, Chromium sandbox objects, Electron, Claude Desktop) | The dialog appears for `missing.exe` on the desktop; the next plan is in this file | todo |

## After day 30

The road to the end goal set in ADR-0013 (Claude Desktop for Windows, unmodified) continues with modern graphics (DXGI, Direct3D 11 in software, DirectWrite and Direct2D), the rest of ntdll and the Chromium sandbox objects, then Electron samples. Day 30 writes that plan.

## Log

Each day adds one line: date, day, PR, what changed.

- 2026-12-17, day 1 (branch `win/d01-console-buffer`): console screen buffer, 31 console functions, VT sequences, colours in the console window; `console.exe` at every boot, colours checked in `ask.exe`'s window on the desktop. Not yet: scrollback, buffers larger than the window, `CreateConsoleScreenBuffer`.
- 2026-12-17, day 2 (branch `win/d02-console-input`): the console input buffer (`winrun/src/input.rs`) with key records (virtual keys, scan codes, control key state), character and line input modes, echo on or off, `Read/Peek/WriteConsoleInput`, `GetNumberOfConsoleInputEvents`, `FlushConsoleInputBuffer`, `SetConsoleCtrlHandler` and `GenerateConsoleCtrlEvent` (handlers on their own thread, newest first), `_getch`/`_getwch`/`_getche`/`_kbhit`/`_ungetch`/`_cputs`. `conin.exe` at every boot; `ask.exe` on the desktop reads an arrow key, a letter and survives Ctrl+C through its handler. Moved to day 4: child processes sharing their parent's console window.
- 2026-12-17, day 3 (branch `win/d03-vcruntime-fh4`): `__CxxFrameHandler4` (`FuncInfo4` decoder in `api/cxx.rs`, both formats decoded into one description), `tools/fh4conv.py` and `vcxx4.exe` at every boot; `__fastfail` and `RaiseFailFastException` end the process with 0xC0000409/0xC0000602; `setjmp`/`longjmp` for Visual C++ and MinGW, unwinding through C++ destructors (`vcxx.exe`, `crt.exe`); `__current_exception(_context)`, `__uncaught_exceptions`, `_set_se_translator`, `_set_purecall_handler`, SList functions. To confirm on a real Visual C++ program: two details of the FH4 unwind map (ADR-0013).
- 2026-12-17, day 4 (branch `win/d04-environment`): environment variables per process (`winrun/src/env.rs`) with the defaults of a Windows session and the user's name from setup, `Get/SetEnvironmentVariable`, `GetEnvironmentStrings`, `ExpandEnvironmentStrings`, `environ`/`getenv`/`_putenv` and the `_s` variants in the C runtimes; `CreateProcess` passes the environment or `lpEnvironment`, the `STARTUPINFO` flags, show state and title, and standard handles that are files; children share the parent's console through a pipe and a copying thread; `GetStartupInfo`, `CommandLineToArgvW` (new SHELL32.dll), `GetTempPath`, `GetTempFileName`, `SearchPath` (also used by `CreateProcess`), `GetUserName`, `GetComputerName`. `envs.exe` at every boot. Not yet: a child reading the parent's console input; inherited files share no file position.
- 2026-12-17, day 5 (branch `win/d05-files`): sharing modes and byte-range locks in the FAT server (`FS_SHARE`, `FS_LOCK`, `docs/abi/fs.md`) used by `CreateFile`, `DeleteFile`, `MoveFile` and `LockFile(Ex)`; file mappings (`winrun/src/mapping.rs`, `api/filemap.rs`) of files and of memory, named within the process, with copy-on-write views and writes back on flush, unmap and before `ReadFile`; `VirtualQuery` reports views as `MEM_MAPPED`; handle and volume information, renaming and deleting through `SetFileInformationByHandle`, delete-on-close, `FindFirstFileEx`, `CopyFileEx`, free space, volume names and drive types (`api/fileinfo.rs`). `filemap.exe` at every boot. Not yet: views at a chosen address (`MapViewOfFileEx` with a base), mappings shared with other processes (day 6), `SEC_IMAGE`, the `CopyFileEx` progress routine.
