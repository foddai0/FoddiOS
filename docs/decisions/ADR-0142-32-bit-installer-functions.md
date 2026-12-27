# ADR-0142: The functions a 32-bit installer calls

- Status: accepted (2026-12-26)

## Context
Google's Chrome installer (`ChromeStandaloneSetup64.exe`, ADR-0140) is a
32-bit program, even for the 64-bit browser. Since PR #123 winrun loads
it, and it imports 323 functions that winrun did not offer to 32-bit
programs yet. 309 of them already exist for 64-bit programs. ADR-0081's
thunks call those with each 4-byte argument widened, which is enough for
integers, handles and pointers to structures that have the same layout
at both sizes. It is not enough for:

- out parameters of pointer size (an `HKEY*`, a `HANDLE*`, an `LPWSTR*`,
  a `SIZE_T*`), into which winrun's function would write 8 bytes;
- structures that hold pointers, handles or `SIZE_T`s (`STARTUPINFO`,
  `PROCESS_INFORMATION`, `SYSTEM_INFO`, `OVERLAPPED`, `TOKEN_USER`,
  `PROCESSENTRY32W`, the job limits and more), which are laid out
  differently;
- results that must stay below 4 GiB, such as file views.

## Decision
- **Out-parameter letters**: the thunk signatures get `H` (handle), `P`
  (pointer, which must be below 4 GiB), `M` (module handle) and `Z`
  (in-out `SIZE_T` or `ULONG_PTR`). The thunk gives winrun's function an
  8-byte slot of its own and writes the low 4 bytes back to the program.
- **Adapters for the structures**: `api/thunk32ext.rs` holds the new
  tables and converts each structure field by field, on the way in and
  on the way out, from the layouts in Microsoft's documentation.
- **`OVERLAPPED` by the program's size**: the asynchronous I/O code
  (`aio`) reads and writes `Internal`, `InternalHigh`, `Offset` and
  `hEvent` at the offsets of the running program's layout, so reads,
  writes, named pipes and completion ports work for 32-bit programs
  without a copy that would have to stay alive until the I/O ends.
- **File views below 4 GiB** for 32-bit programs, as the heap and
  `VirtualAlloc` already were. The view window moves before the image is
  placed; space given back from the old window (the image file winrun
  read before it knew the program was 32-bit) is not reused.
- **Overlapped disk file I/O completes in the call**: `ReadFile` and
  `WriteFile` on a disk file with an `OVERLAPPED` use its offset and
  complete it before they return (status, byte count, event, completion
  port), at both sizes. They used to ignore it, which a program that
  reads with `GetOverlappedResult` saw as zero bytes.
- **WOW64 as Windows shows it**: a 32-bit program sees an x86 processor
  in `GetSystemInfo`, an x64 one in `GetNativeSystemInfo`, and
  `IsWow64Process` says yes. Installers choose the 64-bit build from
  that.
- **Left out for now, each named when a program calls it**: functions
  that call back into the program, COM objects passed between the
  program's 32-bit code and winrun's 64-bit code (`CoCreateInstance`
  says no class is registered and logs the class), and `VARIANT`s and
  `SAFEARRAY`s. The roadmap thread runs the real installer and reports
  the next ones it reaches.

## Alternatives
- **A 32-bit copy of every function**: twice the code to keep right.
  Converting at the edge keeps one implementation.
- **Copying each `OVERLAPPED` into a 64-bit one**: the copy would have
  to live until the I/O ends and be copied back at each step; reading
  the program's own structure at its offsets is simpler.

## Consequences
- Two new boot-test programs check the change: `inst32.exe` (the
  structures and out parameters above) and `npipe32.exe`, the named-pipe
  test of ADR-0132 built for x86, with its 32-bit child.
- Twelve of the 323 functions have no 64-bit version either (service
  control, `AddAce`, some COM server calls); they come with the programs
  that reach them.
