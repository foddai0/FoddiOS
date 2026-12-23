# Questions to the user (`consentd`)

`consentd` puts a question of a service on the desktop and brings the answer back (ADR-0101). Client: `libfoddi::consent`. It never blocks on another service.

| Badge | Who | May |
|---|---|---|
| 1 | `claude-d` | ask, look for the answer, take the question back |
| 2 | the shell | watch, read the open question, decide, say when the screens are locked |

Init gives badge 1 to `claude-d` (its handle 9) and badge 2 to the shell (its handle 24). The shell passes it on to no app.

- The question is text in the asker's buffer, at most 4,096 bytes: `program\0action\0a\0b`, where `action` is an `ACTION_*` code of `libfoddi::claude` in decimal. `consent_key` names the text of each.
- One question is open at a time (`EAGAIN` for another). Each has a ticket, and an answer counts only for the ticket it names.
- A question ends by itself after the time the asker gave (two minutes for other AI programs).
- The answers are waiting, allowed, refused and expired. Everything but allowed means no.
- `CONSENT_LOCKED` (shell): the screens are locked or unlocked again. While they are locked, and before the first sign-in, `CONSENT_ASK` and `CONSENT_PRESENT` answer `ENODEV`; locking ends the open question as expired. `claude-d` runs no tool for another AI program without `CONSENT_PRESENT`, reads included.
