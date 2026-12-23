# ADR-0127: The missing-function report lists every program's missing imports, and Claude can read it

- Status: accepted (2026-12-22)

## Context
Day 40 of the Windows plan (ADR-0040). Since day 30 (ADR-0087) winrun
writes a line to `C:\FoddiOS\winrun-missing.log` when a program calls a
function FoddiOS does not provide. That line names the function that was
called and, after it, the other missing imports of the program.

Two gaps remained:
- A program that lacks imports but never calls them, or ends early for
  another reason, left nothing in the report. Its missing imports were
  only printed on the serial log, which users do not see.
- Claude could not read the report. It could read only the system journal,
  and the `FoddiOS` folder is off limits to its file tools.

## Decision
- **A load line for every program and DLL file.** When winrun resolves
  the imports of a program or a DLL file and some are missing, it
  appends one line:
  `YYYY-MM-DD HH:MM:SS name lacks N imports: DLL!function, ...`.
  - The line names at most 48 functions, then "and N more".
  - The same line (same file name and same imports) is written only
    once, so running a program again does not repeat it. A program that
    gains a function in a FoddiOS update gets a new line.
  - The log still starts over past 64 KiB.
  - It holds the same data as before: the time, the file name and the
    function names. It holds no paths, arguments or contents.
  - The 32-bit loader writes the same line.
- **The disk is let go after the write.** A program that does not use the
  disk would otherwise keep one of the FAT server's client slots for its
  whole run. So winrun disconnects again when it was not connected before.
- **A read-only Claude tool, `windows_missing_functions`.** claude-d
  reads the last 24 KiB of the report and returns its lines, newest last.
  - The optional `program` argument keeps only lines about file names
    that contain it, in any case.
  - With no report, the tool says that no program has needed a missing
    function.
  - It goes through the same redaction as the other system tools
    (ADR-0042): the user's profile name, MAC addresses and IP addresses
    are removed from the result before it is sent.
  - Like the other read-only system tools, a read of the report is not
    written to Claude's activity log, which lists changes to the disk.
  - The note shown before the key is saved lists the report among the
    system information Claude may read and send to Anthropic.
  - The tool only reads. The user sees its action in the chat as
    "Read the report of functions Windows programs lack", in English or
    Italian.
- **Nothing leaves the machine by itself.** The report is still read only
  when the user asks Claude something and Claude calls the tool, through
  the user's own API key (ADR-0012).

## Consequences
- The user can ask Claude "why doesn't this program run?" and get the
  functions the program lacks, even if it never reached them.
- The report is now also a list of what real programs need. The
  developers can use it to choose the next functions, when a user shares
  it.
- The boot test checks both parts:
  - `missing.exe`'s load line is in the report exactly once after two
    boots;
  - the Claude stand-in asks for `missing.exe` and needs that line in the
    tool's result.
