# ADR-0132: Named pipes, overlapped I/O and completion ports between processes

- Status: accepted (2026-12-23)

## Context
Day 45 of the Windows plan (ADR-0040). Chromium's IPC (Mojo) talks
between its processes over duplex named pipes opened with
`FILE_FLAG_OVERLAPPED`, and waits for their reads, writes and connects on
an I/O completion port. winrun had anonymous pipes (`CreatePipe`) and
completion ports that only `PostQueuedCompletionStatus` and job objects
posted to (ADR-0130); a file associated with a port posted nothing, and
`ReadFile` and `WriteFile` ignored their `OVERLAPPED`.

Sources: Microsoft's public documentation on learn.microsoft.com
(accessed 2026-12-23) of `CreateNamedPipe`, `ConnectNamedPipe`,
`DisconnectNamedPipe`, `WaitNamedPipe`, `GetNamedPipeInfo`,
`PeekNamedPipe`, the named pipe client side of `CreateFile`, the
`OVERLAPPED` structure, `GetOverlappedResult(Ex)`, `CancelIo(Ex)`,
`SetFileCompletionNotificationModes` and I/O completion ports, and of the
system error codes. The MinGW-w64 headers served only to check constant
values and structure offsets; no header text was copied.

## Decision
- A named pipe instance is one memory object of two pipe rings, one for
  each direction, using the ring of the anonymous pipes (`winrun/src/pipe.rs`,
  which now maps an object of one or more rings). The server makes the
  instance known in `winobj` as a mapping named `<pipe>\NAME#k`, `k` the
  first free number; no change to `winobj` was needed. A client opens the
  instances in turn, counts itself on both rings and takes the first that
  nobody took (a compare-and-swap in the first ring's header), so two
  clients never share an instance. Names are compared without case.
- The states and errors follow the documentation: a read before a
  client comes fails with `ERROR_PIPE_LISTENING`, `ConnectNamedPipe`
  after the client came with `ERROR_PIPE_CONNECTED`, a closed client
  breaks the pipe (`ERROR_BROKEN_PIPE` reading, `ERROR_NO_DATA` writing),
  every instance taken gives `ERROR_PIPE_BUSY`, `FILE_FLAG_FIRST_PIPE_INSTANCE`
  and the instance limit are checked. `DisconnectNamedPipe` breaks the
  client's end and gives the server handle a fresh instance.
- Only byte mode is carried: a pipe made for messages works, but message
  boundaries are not kept. `SetNamedPipeHandleState` is accepted.
- Overlapped I/O (`winrun/src/aio.rs`): on a handle opened with
  `FILE_FLAG_OVERLAPPED`, a read, write or connect that cannot finish at
  once is kept as pending, and `ReadFile`, `WriteFile` or
  `ConnectNamedPipe` return `ERROR_IO_PENDING`. winrun has no thread of
  its own to finish them, so the waits (`WaitFor*`, completion port waits)
  and `GetOverlappedResult` try pending operations again every 5 ms while
  any is pending, as they do for sockets. An ended operation fills the
  `OVERLAPPED` (status and bytes), sets its event and posts a packet to
  the port the handle is associated with, with its key; a failed one makes
  `GetQueuedCompletionStatus` return FALSE with the error. What succeeds
  at once posts too, unless `FILE_SKIP_COMPLETION_PORT_ON_SUCCESS` is set;
  what fails at once posts nothing. `CancelIo(Ex)` and closing the handle
  end pending operations with `ERROR_OPERATION_ABORTED`.

## Consequences
- `npipe.exe` checks at every boot that a server and a copy of itself
  talk over an overlapped duplex pipe through a completion port, that the
  child closing breaks the pipe, and a second client after
  `DisconnectNamedPipe` with events, `GetOverlappedResult`, cancelling and
  skipping the port.
- Not done yet, for the next days: passing a named pipe handle to a child
  by inheritance (Chromium hands the client end over this way; today only
  anonymous pipe, file and section handles cross), message mode,
  impersonating the client and the client and server process ids,
  overlapped I/O on files and sockets through the same pending list, and
  ALPC (`NtAlpc*`), which Chromium does not need for its own IPC.
- The 5 ms poll costs a little while operations are pending; a wake-up
  across processes (futexes do not cross them) would remove it.
