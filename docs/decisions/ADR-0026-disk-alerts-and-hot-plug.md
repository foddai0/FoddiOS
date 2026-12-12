# ADR-0026: Disk health alerts and hot-plug

Status: accepted (2026-12-12)

## Context
A NAS or a desktop with several disks should warn before a disk dies, and
should take disks that are plugged in or pulled out while it runs. Disk
management (ADR-0024) reads each disk's S.M.A.R.T. report once at start
and only when Settings asks; nothing tells the user when a disk turns bad
later. The kernel has one-shot timers on notifications (`notify_after`)
and notifications can wake a server's endpoint (`notify_bind`).

## Decision
- **storaged checks health periodically.** At start and then every 6
  hours (a timer notification bound to its endpoint) it reads every
  disk's health and turns it into a verdict (`libfoddi::storage::verdict`):
  *failing* when the disk predicts its failure (the S.M.A.R.T. status),
  *needs attention* when it has reallocated or pending sectors or runs at
  60 °C or more, otherwise good. Disks that cannot tell count as good.
- **Alerts are pulled, changes are pushed.** `STG_ALERTS` returns the
  failing and needs-attention disks as bit masks with a change counter.
  One watcher (the desktop shell) registers a notification with
  `STG_WATCH`; storaged signals it when the masks change. The watcher
  never blocks storaged, and a lost signal costs nothing because the shell
  also reads the alerts when its desktop starts.
- **The shell shows a notification card** above the right end of the
  taskbar for each new alert: red for failing, amber for needs attention,
  with the disk number. A click opens Settings; its × closes it. A closed
  alert comes back only if it clears and returns. Settings and the web
  panel show the same verdict on each disk.
- **Tests force a verdict.** QEMU's emulated disks always report good
  health, so `STG_TEST_HEALTH` sets a disk's verdict. Only a capability
  with the test badge may call it; init gives that badge to `disk-check`
  alone, which uses it only on a disk whose model is "FoddiOS failing".

## Alternatives
- A general notification service for every app: worth having later
  (updates, network), but one producer does not justify it yet; the card
  can move there when a second one appears.
- Polling from the shell every minute: simpler, but wakes storaged and
  the disks' drivers all day for nothing.
- Shorter health periods: S.M.A.R.T. values change slowly, and reading
  them wakes sleeping disks.
