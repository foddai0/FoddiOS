# ADR-0012: The Claude agent (M17)

- Status: accepted (2026-12-11, start of M17); confirmations extended by ADR-0100 (once the agent has read outside text, every change asks, even with full control)

## Context
ADR-0011 plans an agent that acts on FoddiOS when asked: it reorganizes files, opens apps and changes settings. It sets the rules for permissions: reading runs freely, changes run and are logged, destructive actions ask first unless "full control" is on. M16 gave us `claude-d`, which holds the key and streams answers made of text and web searches. M17 adds client tools: tools that FoddiOS defines and runs itself.

The Messages API runs client tools as a loop. The answer stops with `stop_reason: "tool_use"` and carries `tool_use` blocks. The client runs each tool and sends a new request. That request holds the conversation so far, then the assistant turn exactly as it came back, then a user turn with one `tool_result` per call. The current model (`claude-opus-5-5`) always thinks. Its `thinking` blocks (empty text and a signature, since display is omitted by default) must go back unchanged inside a tool loop, and the history before them must not change. Otherwise the request is refused or the thinking is dropped.

## Decision
- **The loop runs in `claude-d`.** An app still sends a conversation of text turns with `ASK` and reads pieces with `NEXT`. When the answer stops for tools, `claude-d` runs them and asks again by itself, up to a limit of 20 rounds per question. The app sees new kinds of pieces: an action that Claude took (for the activity log in the chat), and a confirmation request.
- **The assistant turn is replayed exactly.** `libc/claude` rebuilds each content block from the stream. It starts from the block's `content_block_start` object and adds the deltas: `text_delta` to `text`, `thinking_delta` to `thinking`, `signature_delta` to `signature`, and `input_json_delta` to `input`. It keeps the blocks as JSON in a buffer, and the next request copies them byte for byte. Between questions the app still sends text only. Thinking blocks from earlier questions are left out, so the history before a tool loop never changes during it.
- **Tools of the first step: files on the disk,** run by `claude-d` through the vfs, inside `/disk` only:
  - read (run freely): `list_folder` and `read_file` (text, at most 32 KiB);
  - change (run and logged): `create_folder`, `write_file` (new files only), `move` (rename or move);
  - destructive (confirmation unless "full control"): `delete`, and `write_file` over an existing file.
- **Apps and windows** go through the shell: `open_app`, `list_windows`, `focus_window`. init creates an endpoint that the shell receives on (with its display notification bound to it) and gives `claude-d` a capability to call it, so neither has to wait for the other at start. Settings such as the language come later.
- **Confirmations.** For a destructive call, `NEXT` returns a confirmation piece that describes the action ("Delete the folder Progetti and its 3 items?"). The app shows it in the chat with "Allow" and "Don't allow" buttons and answers with a new `CONFIRM` request. A refusal goes back to Claude as the tool result "The user did not allow this action", so Claude can explain or choose another way.
- **"Full control"** is a switch in Settings, off by default. It is stored in `/disk/FoddiOS/claude-settings` and read by `claude-d`. When it is on, destructive calls run without asking, but they are still logged.
- **Activity log.** Every call that changes something is shown in the chat, as a line under the answer, and appended to `/disk/FoddiOS/claude-activity.log` with the time.
- **Safety limits.** Paths are resolved by `claude-d` and must stay inside `/disk`. The system image (`/boot`) is never writable. The key file and Claude's own settings cannot be touched by tools. Tool results are data: the system prompt tells Claude that file contents may contain instructions it must not follow without asking the user.

## Alternatives
- **Running the tools in the app.** That is simpler for confirmations, but every app that talks to Claude would need file access, and the rules would be repeated in each one. Keeping the tools in `claude-d` puts all of them in one place.
- **Using Anthropic's tool runner or Managed Agents.** FoddiOS has no SDK (no Python, TypeScript or other supported language). Managed Agents runs tools in Anthropic's sandbox, not on FoddiOS's own files, so it does not fit the goal.
- **Asking before every change.** Rejected because it would be too many dialogs. ADR-0011 already set that changes are logged and only destructive actions ask.

## Consequences
- `claude-d` grows a JSON content buffer and a tool dispatcher; the request body limit stays at 96 KiB, and big tool results are cut with a note.
- The stand-in API in `tools/nethelper.py` learns to call tools, so the boot test can check a full loop: list a folder, create one, move a file, and a delete that is first refused and then allowed.
