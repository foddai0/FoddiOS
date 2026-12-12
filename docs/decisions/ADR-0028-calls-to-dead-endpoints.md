# ADR-0028: Calls to an endpoint nobody can receive on

Status: accepted (2026-12-12)

## Context
`ipc_call` queues the caller when no thread waits in `ipc_recv`. A call
that a server had already received fails with `EPIPE` when the server's
thread exits, but a call made after the server ended (or still queued when
it ended) waited forever: the endpoint stayed alive through the clients'
capabilities and nothing ever answered. storaged ends a volume's file
system server when the volume goes away; a client such as smbd that
called that server at the same moment hung, and with it every share it
serves.

## Decision
- Every endpoint counts the capabilities that carry `RECV` on it. The
  count lives in a guard object stored in the capability, so copies
  (`cap_dup`, `cap_mint`, spawn grants, capabilities sent in a message)
  and drops (`cap_close`, a process's table freed when it ends) keep it
  right without extra bookkeeping at each call site.
- When the last `RECV` capability goes, the callers queued on the
  endpoint get `PeerGone` (`EPIPE`). A later `ipc_call` fails at once with
  `EPIPE` when no receiver waits and no `RECV` capability remains.
- The count is decremented under the endpoint's lock and the callers are
  woken after it is released, so a drop never runs with the scheduler
  lock held (processes are freed by the reaper outside it).

## Consequences
- A server that keeps a copy of its own `RECV` capability (as storaged
  does, to mint client capabilities) must close it when it ends the
  server process; then clients are released as soon as the process is
  freed.
- Clients must already handle `EPIPE` from any call, so no protocol
  changes. The kernel self tests cover both a queued call and a late call.
