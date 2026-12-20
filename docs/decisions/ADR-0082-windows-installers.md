# ADR-0082: Installers of Windows programs

- Status: accepted (2026-12-20)

## Context
Most Windows programs come as an installer: one `.exe` that carries the
program's files, unpacks them into `C:\Program Files`, records the program
in the registry's `Uninstall` keys (where Windows' "Apps" settings list it)
and puts a shortcut in the Start menu. Day 25 of the Windows compatibility
plan (ADR-0040) makes that path work in winrun and shows installed
programs on the FoddiOS desktop.

## Decision
- **cabinet.dll (FDI).** `FDICreate`, `FDIIsCabinet`, `FDICopy` and
  `FDIDestroy` (`winrun/src/api/cabinet.rs`), written from Microsoft's
  documentation of the functions and its published cabinet format
  specification ([MS-CAB]). The cabinet is read whole through the
  program's own file functions, each folder is unpacked in memory (stored
  or MSZIP, with the DEFLATE decoder of `libc/image`) and each file is
  written through the program's functions after its notification. Quantum
  and LZX folders and cabinet sets are refused with the documented error
  codes; block checksums are not checked. x64 programs only for now.
- **Our own packer.** Test installers are made by `tools/winpack.py`: a
  cabinet (one MSZIP folder) appended to a stub program with a trailer
  (`FODSETUP`, offset, size). No third-party installer builder is used,
  so the fixtures carry no foreign code or licence. `cabextract` reads the
  cabinets it makes (checked by hand while writing it).
- **Where things go.** Nothing new is needed in winrun for the rest:
  `C:\Program Files` and `C:\Program Files (x86)` are on the FoddiOS disk,
  the registry keeps `HKLM\...\Uninstall` in `machine.reg`, and shell links
  (`.lnk`, [MS-SHLLINK]) are saved in
  `C:\ProgramData\Microsoft\Windows\Start Menu\Programs`.
- **Test.** `installcheck.exe` runs at every boot: it runs the installer,
  checks the Uninstall key, the listing of the keys and the Start menu
  shortcut, runs the installed program, runs the uninstaller the registry
  names, and checks that the folder, the key and the shortcut are gone.

## Alternatives
- **NSIS or Inno Setup installers as fixtures.** Real-world, but they bring
  their own licences and binary stubs into the repository; they can be
  tried by hand.
- **A FoddiOS package format for Windows programs.** Programs would need to
  be repackaged; the point of the plan is to run them as they come.

## Consequences
- Installers that use cabinet.dll or carry their own unpacker work; LZX
  cabinets (used by some Microsoft redistributables) do not yet.
- 32-bit installers need a 32-bit cabinet.dll table (later).
