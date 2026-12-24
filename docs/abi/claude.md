# Claude protocol (provisional)

`claude-d` is the only program that holds the keys of the AI agents and talks
to them: Claude through the Anthropic API (ADR-0011), and the services with an
OpenAI-compatible API and the models on this computer that the user added
(ADR-0064). Programs ask it for answers through the protocol
below. Constants and a client (`libfoddi::claude::Claude`) live in
`libc/libfoddi/src/claude.rs`; the Claude API client itself (request
building, server-sent events) is `libc/claude`.

As with the filesystem and network protocols, each client attaches one
shared buffer (64 KiB) with `ATTACH`, and the server tells clients apart by
the badge of their endpoint capability. Unlike those servers, a badge may
attach again: the shell starts the Claude app anew with the same badge each
time, and the new buffer replaces the old one. The Mail app's badge 4
(`BADGE_MAIL`, ADR-0093) may only attach, ask, read the status and the
answer: its questions always go to Claude, whatever agent the user chose for the
chat, on the small model with a fixed system prompt,
without tools and web search, and `ASK` gives it `EAGAIN` while another
client's answer streams. A reply's label is 0 on
success or a negative error code.

| Label | Name | Request | Reply |
|-------|------|---------|-------|
| 1 | `CLAUDE_ATTACH` | `cap` = buffer | – |
| 2 | `CLAUDE_STATUS` | – | `data[0]` = 1 when a Claude key is saved, `data[1]` = 1 when full control is on, `data[2]` = 1 when an agent is ready for the storage optimization, `data[3]` = length of the name, in the buffer, of the agent that would answer a question now (0: none is ready), `data[4]` = its kind (0 Claude, 3 a model on this computer; `foddi_agents::Provider`) |
| 3 | `CLAUDE_SET_KEY` | key in the buffer, `data[0]` length | `data[0]` = 1 when the key works but could not be saved (no disk: it lasts until restart) (`EACCES` when the API refuses the key, `EIO` when it cannot be reached, `ENODEV` without a network card) |
| 4 | `CLAUDE_FORGET` | – | – (the key is wiped from memory and from the disk) |
| 5 | `CLAUDE_ASK` | conversation in the buffer, `data[0]` length, `data[1]` bit 0 = allow web search | `data[0]` = length of the name, in the buffer, of the agent that answers, `data[1]` = its kind (`ENOENT` when no agent of the chat is ready) |
| 6 | `CLAUDE_NEXT` | – | `data[0]` piece kind, `data[1]` text length in the buffer or stop code |
| 7 | `CLAUDE_CONFIRM` | `data[0]` = 1 to allow the pending action, 0 to refuse it | – (`EINVAL` when nothing is pending) |
| 8 | `CLAUDE_SET_FULL_CONTROL` | `data[0]` = 1 on, 0 off | – (`EPERM` except from Settings' badge 2) |
| 9 | `CLAUDE_OPTIMIZE` | disk report in the buffer, `data[0]` length | the agent, as for `ASK` (an optimization session, ADR-0048; `EAGAIN` while another client's answer streams) |
| 10 | `CLAUDE_TOOL_RESULT` | result text in the buffer, `data[0]` length, `data[1]` = 1 for an error | – (answers the last `PIECE_TOOL`; the next `NEXT` goes on) |
| 11 | `CLAUDE_USAGE` | – | the usage ledger as text in the buffer (`data[0]` bytes, format of `foddi_agents::usage`); `data[1]`, `data[2]` the daily and monthly caps of the system's own AI work in nano-dollars (0: none); `data[3]` 0 while that work may go on, 1 stopped by the daily cap, 2 by the monthly one; `data[4]` today, `data[5]` the first day of the month (days since 1970, local time) |
| 12 | `CLAUDE_SET_BUDGET` | `data[0]` daily cap, `data[1]` monthly cap, in nano-dollars | – (`EPERM` except from Settings' badge 2) |
| 13 | `CLAUDE_AGENTS` | – | the providers and the task routes as text in the buffer (`data[0]` bytes, the form of `FoddiOS/agents.conf`); bit `n` of `data[1]` is set when the agent in slot `n` has a key saved (the keys themselves never leave `claude-d`) |
| 14 | `CLAUDE_SET_AGENTS` | the new providers and routes as text in the buffer, `data[0]` bytes | – (`EPERM` except from Settings' badge 2; `EINVAL` unless slot 0, and only slot 0, is the Anthropic one). The caps stay. The key of a slot that is removed or now names another service (kind, host or path changed) is forgotten: a key never follows its slot to another host |
| 15 | `CLAUDE_SET_AGENT_KEY` | `data[0]` the slot (1 or more), `data[1]` the key's length (0 removes the key), the key in the buffer | `data[0]` 1 when the key could not be saved (no disk) and lasts until the next start (`EPERM` except from Settings' badge 2). The buffer is wiped |

`CLAUDE_OPTIMIZE` fails with `EDQUOT` when the budget of the system's own AI
work is used up (ADR-0064): the client then uses its built-in rules.

The conversation of `ASK` is a list of turns, oldest first. Each turn is
one byte for the author (0 the user, 1 the assistant), the text length as 4 bytes
little endian, then the UTF-8 text. `claude-d` drops the oldest turns when
the request would not fit (the first turn sent is always the user's).

After `ASK`, each `NEXT` waits for the next piece of the answer:

| Kind | Name | Meaning |
|------|------|---------|
| 1 | `PIECE_TEXT` | more answer text, in the buffer (may be empty while a local model works) |
| 2 | `PIECE_SEARCHING` | Claude started a web search |
| 3 | `PIECE_DONE` | the answer is complete; `data[1]`: 0 end of turn, 1 cut at the token limit, 2 refused, 3 other |
| 4 | `PIECE_ERROR` | the API reported an error, message in the buffer |
| 5 | `PIECE_ACTION` | Claude used a tool: `data[2]` = `ACTION_*`, `data[3]` = 1 if it worked; the buffer holds the path or name (`"a"`, or `"a\0b"` for a move) |
| 6 | `PIECE_CONFIRM` | the agent wants to change something and the user must answer first: `data[2]` = `ACTION_*`, the buffer holds `a\0b\0origins`. `origins` lists the outside text the conversation has read (ADR-0100), one per line: a letter (`f` file, `w` web page, `n` devices on the network, `j` system journal, `s` security report, `e` an earlier answer nobody has a record of) and its name; a last line `+N` counts the rest; empty when there is none. `foddi_agents::origin::describe` words it. The app asks the user and answers with `CONFIRM`; the next `NEXT` goes on |
| 7 | `PIECE_TOOL` | optimization sessions only: Claude called a maintenance tool; the buffer holds `name\0input` (input as JSON). The client runs it, or not, and answers with `TOOL_RESULT` |

Action codes: 1 list a folder, 2 read a file, 3 create a folder, 4 write a new file, 5 replace a file, 6 move, 7 delete, 8 open an app, 9 list windows, 10 bring a window to the front, 11 read system events, 12 the health report, 13 the security status, 14 the devices on the network, 15 name a device, 16 the backup status, 17 have a model on this computer do a piece of work (the path is the file it worked on, if any).

## Tools (ADR-0012)

Every request to Claude or to a service offers the client tools of `userland/servers/claude-d/src/tools.rs`: `list_folder`, `read_file`, `create_folder`, `write_file`, `move` and `delete` on the disk (paths relative to its root, never inside `FoddiOS`), and `open_app`, `list_windows` and `focus_window` through the shell. When an answer stops for tools, `claude-d` runs the calls one `NEXT` at a time, then sends the next request with the assistant turn exactly as it came (thinking blocks and signatures included) and one `tool_result` per call; at most 20 rounds per question. Deleting and replacing need a `CONFIRM` unless full control is on (`/disk/FoddiOS/claude-settings`). Once the conversation has read outside text, every change needs one, full control or not (ADR-0100); `claude-d` remembers this per client until an `ASK` without earlier answers starts a new conversation, and an `ATTACH` forgets it (earlier answers sent after that count as outside text). Every change is appended to `/disk/FoddiOS/claude-activity.log` with its origin.

The shell side is `libfoddi::shell`: init gives the shell an endpoint to receive on (its handle 4) and `claude-d` a capability to call it (handle 3). Requests: `SHELL_OPEN_APP` (program name packed in `data[0..2]`), `SHELL_WINDOW` (the `data[0]`-th window: id, focus and a 32-byte title), `SHELL_FOCUS` (window id). The shell also holds a capability to its own endpoint with the apps badge (`BADGE_APPS`, handle 5), passed on to Files: with it only `SHELL_RUN_WINDOWS` is allowed (a memory object with the path of a Windows program in `cap`, its length in `data[0]`; the shell starts winrun with a console window), and claude-d's unbadged capability may not use that request. Mail's badge (`BADGE_MAIL`) may open Calendar, tell that mail came (`SHELL_NEW_MAIL`: a memory object with who sent the newest message, a line feed and its subject in `cap`, their length in `data[0]`, how many came in `data[1]`, a number for the message in `data[2]`; `EACCES` while the screen is locked) and ask which message's notification was clicked (`SHELL_MAIL_WANTED`), nothing else.

With `ask_local_model` (it fails unless a `kind=local` agent is set up) the
assistant hands a simple piece of work to that model, with the text in the
call or with the path of a file. The file is read by `claude-d` and given to
the local model only; the assistant gets the model's answer, not the file.
The answer itself goes to the assistant, so it may repeat parts of the file.
A model on this computer that answers the chat gets no tools.

An optimization session (`CLAUDE_OPTIMIZE`, from `optimd`) uses its own
system prompt and four tools: `analyze_volume`, `trim_volume`,
`defragment_volume` and `report_finding`. `claude-d` runs none of them: it
hands each call to the client as `PIECE_TOOL`, and `optimd` decides with
the user's rules (Settings > Optimization) whether to run it or record it
as a proposal. Its protocol is in `libfoddi::optimize`.

One answer streams at a time; a new `ASK` (from any client) abandons the
previous one, and `NEXT` from another client than the one that asked fails
with `EAGAIN`. `claude-d` blocks while it waits for the network.

## Other AI programs (ADR-0101)

| Label | Name | Request | Reply |
|---|---|---|---|
| 32 | `CLAUDE_MCP_CLIENTS` | – | the switch and the allowed programs as text in the buffer, without hashes, `data[0]` bytes |
| 33 | `CLAUDE_MCP_SWITCH` | `data[0]` = 1 on, 0 off | – |
| 34 | `CLAUDE_MCP_ADD` | the name in the buffer, `data[0]` its length, `data[1]` its permissions; after the name its folders, one per line, `data[2]` bytes (`/`: the whole disk) | the new key in the buffer, `data[0]` bytes: the only time it is given (`EEXIST`: the name is taken, the list is full, or it may use files and no folder was given; `EINVAL`: a folder is not a path) |
| 35 | `CLAUDE_MCP_REMOVE` | `data[0]` the program's id | – |
| 36 | `CLAUDE_MCP_STATE` | – | `data[0]` 1 when on |
| 37 | `CLAUDE_MCP_TOOLS` | a key in the buffer, `data[0]` its length | the tools of the program that holds it, as JSON (`EACCES`: nobody's key, or switched off) |
| 38 | `CLAUDE_MCP_CALL` | key, tool name and JSON input one after the other in the buffer, their lengths in `data[0..2]` | `data[0]` `MCP_DONE` or `MCP_FAILED` with the text in the buffer (`data[1]` bytes), or `MCP_WAITING` with a ticket in `data[1]` (`EPERM`: not a tool of this program) |
| 39 | `CLAUDE_MCP_RESULT` | `data[0]` the ticket | as `CLAUDE_MCP_CALL` |
| 40 | `CLAUDE_MCP_CANCEL` | `data[0]` the ticket | – |

32 to 35 are for Settings' badge (2), 36 to 40 for `mcpd`'s (5); any other gets `EPERM`. A call that changes something always waits: `claude-d` asks through `consentd` (`docs/abi/consent.md`) and runs it when `mcpd` comes back with the ticket after the user allowed it. The programs are in `/disk/FoddiOS/mcp.conf`, with their folders and the SHA-256 of their keys. A call that names a path outside its program's folders gets `MCP_FAILED` and the list of those folders.

## Key and test mode

The key is kept sealed in the key store `/disk/FoddiOS/agent-keys.bin` (slot 0, ADR-0064) under the device key, which `claude-d` asks `authd` for (`docs/abi/auth.md`).
With a user password that key is encrypted with it, and `claude-d` has no key until the user
signs in; without one it is on the same disk, so this is not protection against someone who
holds the disk (ADR-0096);
a key found as text in `/disk/FoddiOS/claude-key` is taken into the store at start. When
`/disk/claude-test-server` exists, `claude-d` talks to the stand-in
API of `tools/nethelper.py` (`foddios.test`, port 8445, DNS on the QEMU
host) and trusts the test root made by `tools/mktestkeys.sh`; the boot tests put that
file on their copy of the disk. The stand-in accepts only the key
`foddios-test-key-not-real`.

Requests stream the answer and turn on server-side fallbacks for refusals
where the model has them. The assistant (`ASK`) uses `claude-opus-5-6` and
enables the `web_search_20260318` server tool (at most 5 searches) when
asked; an optimization session uses `claude-sonnet-5-6` at low effort; a
diagnosis uses `claude-haiku-5-5` at low effort with at most 2,048 answer
tokens; the weekly security review uses `claude-sonnet-5-6` at medium effort,
sent as a message batch that is deleted once its answer is read. The
assistant and the optimization mark the tools and the system
prompt for the prompt cache and cache the conversation as it grows.

## Usage and budget (ADR-0064)

After each request `claude-d` adds the tokens the API reported to the
ledger in `/disk/FoddiOS/ai-usage.txt`, under the feature that asked
(`chat`, `diagnosis`, `optimization`, `security`), with the cost estimated from
`foddi_agents::pricing` or, for a service, from the user's own price
(`price=IN/OUT` on its provider line, millionths of a dollar per million
tokens). `review weekly` in the same file turns the security review on. The caps are in `/disk/FoddiOS/agents.conf`
(`budget daily=… monthly=…`, nano-dollars). Neither file holds a key. In
test mode the stand-in reports fixed token counts and answers 400 to a
request whose model or settings do not fit its feature.
