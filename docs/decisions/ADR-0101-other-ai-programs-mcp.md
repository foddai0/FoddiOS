# ADR-0101: Other AI programs use the system only as far as the user allows (A16)

- Status: accepted (2026-12-22)

## Context
Editors, assistants and agents that run on a computer want to read its files and act on it. Many of them speak the Model Context Protocol (MCP), an open protocol in which a server offers tools and a program calls them over HTTP with JSON-RPC messages. FoddiOS already has such tools, made for its own agent (ADR-0012), with their limits and their log. Offering them to other programs must not open the system to every program that finds the port.

FoddiOS cannot know what such a program has read, which model drives it or where it sends what it receives.

## Decision
**What the user decides**
- Off by default. Settings > AI agents > Other AI programs turns it on and allows programs one by one, up to six.
- Each program has a name and its own permissions: the state of the computer, reading files, changing files, windows and apps. Before a program is allowed, the page says what it can receive with the permissions chosen, and that FoddiOS does not know where it goes from there.
- **Files only in the folders the user chooses** for that program, up to eight, or the whole disk if they say so. A program that may read or change files cannot be allowed without choosing. Paths outside are refused before the disk is looked at, so the answer does not tell whether they exist; the refusal names the folders the program may use. Names must match letter by letter, upper and lower case included. The chosen folder itself cannot be moved or deleted, only what is in it.
- Each program has an access key of 256 random bits, shown once. The disk keeps its SHA-256 (`FoddiOS/mcp.conf`), so neither the file nor a backup of it gives access. Without a key, or with an unknown one, a program gets nothing, not even the list of tools.
- **Every action that changes something waits for the user's answer**, on the desktop, for two minutes. Full control (Settings) is for FoddiOS's own agent and does not count here: what a program has read is unknown, which is the case of outside text in ADR-0100. "Don't allow" is the highlighted button; the card takes no key, and no click in its first 0.8 seconds, because it appears while the user is doing something else.
- The card shows names and paths whole and grows with them. If they do not fit even so, the action cannot be allowed. For a file to write it gives the size and says that the text is not shown (a preview is in the BACKLOG, A16d).
- What was allowed is that action. If the same call would now do something else (a file appeared there), it is not run.
- Every call that runs, asks or tries to leave its program's folders is in the activity log with the program's name, reads included.
- Not offered: handing work to a local model (it would spend the computer's time for a stranger) and naming network devices. The `FoddiOS` folder stays closed, as for the agent.

**How it is built**
- `mcpd` listens on `127.0.0.1:11436`, path `/mcp`, and reads HTTP and JSON. It holds no authority: its only capabilities are the network and a badge of `claude-d` that can present a key and a call. A flaw in its parser can neither allow a program nor answer a question. It does see the keys that pass through it: a flaw there could read what those programs may read, but not change anything without the user.
- `claude-d` decides whose a key is, checks the permission and the rate (120 calls a minute per program), and runs the same tools the agent uses, so there is one set of limits.
- `consentd` carries the question to the desktop and the answer back. The shell cannot call `claude-d`, which blocks while it waits for the network, and `claude-d` cannot call the shell, which does not answer before the first sign-in. `consentd` never waits for either. Its two sides have different badges: the side that asks cannot answer. No app gets a capability to it.
- **Nobody there, nothing done.** Before the first sign-in and while the screens are locked (ADR-0096) every call fails at once and says so, reads included; locking ends the open question. The shell tells `consentd`, and `claude-d` asks it before each call. So a long job of another program stops when the screens lock by themselves; an option for that can come if people ask for it. One question is open at a time.
- Web pages cannot use the port through the browser: a request with an `Origin` header, or for a host name other than this computer, is refused.
- The protocol: revision 2026-07-28 (no sessions, each request complete in itself), and 2025-11-25 and 2025-06-18 for programs that have not moved yet. A call that waits for the user is answered as an event stream with a sign of life every 15 seconds. The parser is in `libc/mcp`, written from the public specification and tested on the host.

## Alternatives
- **Letting any local program in.** On this port a program is just a connection: nothing says which one it is. The key does.
- **Sign-in with OAuth**, as the protocol describes for servers on the internet. It needs a browser round trip and an authorization server; for a program on the same computer a key the user carries over says the same thing. It will be weighed again for the local network.
- **Remembering "always allow" for an action.** It would hand the decision back to whatever the program has read.
- **Questions in the Claude app.** It may not be open, and it shows another conversation.

## Consequences
- In server mode there is no desktop, so these tools do not work.
- If the shell stops and starts again, it says that the screens are locked before it shows the sign-in. If it could not start again at all, the last state would stay until the restart.
- While `claude-d` waits for an AI service, the other programs wait too.
- Reading is not asked about each time: a program can read everything in the folders chosen for it. The notice says so.
- The reports on the state of the computer and the titles of the windows can name files outside those folders; they are separate permissions, and their notices say it.
- To change a program's folders the user removes it and allows it again (BACKLOG A16a).
- A program that has the key can ask again and again. It cannot act, and its questions come one at a time; the user can remove it, which also takes its open question back.
- Copying the key puts it on the clipboard, which other apps can read. Settings says to clear it.
- Next: programs on the local network, with sign-in and encryption, then the other way round, FoddiOS's agent using MCP servers the user adds.
- `make test-mcp` boots with a test program that is refused without a key, lists the tools, reads the health report, and asks twice to delete a folder; it also tries to leave its folders, and to read before the sign-in and with the screens locked.

Sources: the MCP specification, <https://modelcontextprotocol.io/specification/2026-07-28>.
