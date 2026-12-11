# Claude protocol (provisional)

`claude-d` is the only program that holds the Claude API key and talks to
the Claude API (ADR-0011). Programs ask it for answers through the protocol
below. Constants and a client (`libfoddi::claude::Claude`) live in
`libc/libfoddi/src/claude.rs`; the Claude API client itself (request
building, server-sent events) is `libc/claude`.

As with the filesystem and network protocols, each client attaches one
shared buffer (64 KiB) with `ATTACH`, and the server tells clients apart by
the badge of their endpoint capability. Unlike those servers, a badge may
attach again: the shell starts the Claude app anew with the same badge each
time, and the new buffer replaces the old one. A reply's label is 0 on
success or a negative error code.

| Label | Name | Request | Reply |
|-------|------|---------|-------|
| 1 | `CLAUDE_ATTACH` | `cap` = buffer | – |
| 2 | `CLAUDE_STATUS` | – | `data[0]` = 1 when a key is saved |
| 3 | `CLAUDE_SET_KEY` | key in the buffer, `data[0]` length | – (`EACCES` when the API refuses the key, `EIO` when it cannot be reached) |
| 4 | `CLAUDE_FORGET` | – | – (the key is wiped from memory and from the disk) |
| 5 | `CLAUDE_ASK` | conversation in the buffer, `data[0]` length, `data[1]` bit 0 = allow web search | – (`ENOENT` without a key) |
| 6 | `CLAUDE_NEXT` | – | `data[0]` piece kind, `data[1]` text length in the buffer or stop code |

The conversation of `ASK` is a list of turns, oldest first. Each turn is
one byte for the author (0 the user, 1 Claude), the text length as 4 bytes
little endian, then the UTF-8 text. `claude-d` drops the oldest turns when
the request would not fit (the first turn sent is always the user's).

After `ASK`, each `NEXT` waits for the next piece of the answer:

| Kind | Name | Meaning |
|------|------|---------|
| 1 | `PIECE_TEXT` | more answer text, in the buffer |
| 2 | `PIECE_SEARCHING` | Claude started a web search |
| 3 | `PIECE_DONE` | the answer is complete; `data[1]`: 0 end of turn, 1 cut at the token limit, 2 refused, 3 other |
| 4 | `PIECE_ERROR` | the API reported an error, message in the buffer |

One answer streams at a time; a new `ASK` (from any client) abandons the
previous one, and `NEXT` from another client than the one that asked fails
with `EAGAIN`. `claude-d` blocks while it waits for the network.

## Key and test mode

The key is saved in `/disk/FoddiOS/claude-key`. When
`/disk/FoddiOS/claude-test-server` exists, `claude-d` talks to the stand-in
API of `tools/nethelper.py` (`foddios.test`, port 8445, DNS on the QEMU
host) and trusts the test root of `tools/tls-test`; the boot tests put that
file on their copy of the disk. The stand-in accepts only the key
`sk-ant-api03-foddios-test`.

Requests use the model `claude-opus-5-5`, stream the answer, enable the
`web_search_20260318` server tool (at most 5 searches) when asked, and turn
on server-side fallbacks for refusals.
