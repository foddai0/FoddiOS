# ADR-0054: The notification centre in the shell

- Status: accepted (2026-12-17; backlog item D8)

## Context
Only disk alerts reached the user on the desktop (ADR-0026): a card above the taskbar that showed one alert at a time and was gone once closed. A failed check for updates, or an update waiting for a restart, showed only on the Updates page of Settings, which the user rarely opens. The backlog asks that a failed update show a notification, and for a list of past notifications.

## Decision
- **The shell keeps the notifications.** There is no separate notification service: the system services that have something to say already have a channel to the shell, and the shell is the one program that draws the desktop. `notify.rs` (it replaces `notice.rs`) holds the last six notifications, newest first, in memory; they are not saved across restarts.
- **Services signal, the shell asks.** As with storaged's disk alerts, a service gets a notification capability and a bit: `updated` now takes one with `UPDATE_WATCH` and signals it whenever its state changes. The shell then calls `UPDATE_STATUS` and turns a change to *Failed* into "Could not check for updates" and a change to *Pending* into "FoddiOS x is ready". No text crosses the protocol: the shell builds every message from the catalogs, in the user's language.
- **Card and list.** A new notification shows as a card above the right end of the taskbar (a failing disk is not covered by a less urgent card); a click opens Settings, × closes it. A card goes away by itself when its cause does (the disk is fine again, the next check worked). The bell among the system icons opens the list (a popup, closed by a click outside it) and carries a dot while some notifications are unseen; "Clear all" empties it.

## Alternatives
- *A notification server with a text protocol, open to every app*: apps would need a capability and a policy (who may show what, rate limits) that do not exist yet; it can come with app manifests (SEC4), with the shell's list as its view.
- *The shell polling `updated`*: a status call during a check waits for the whole check (a download can take minutes), which would freeze the desktop.

## Consequences
- More system sources (security events, SEC6; the network, D8's tray icons) follow the same pattern: a watch request, a bit, and a kind in `notify.rs`.
- The network and volume tray icons of D8 are still to do: the shell does not talk to netd's status yet, and there is no audio.
