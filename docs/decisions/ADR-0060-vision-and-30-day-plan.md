# ADR-0060: Updated vision and a 30-day plan with scheduled lanes

- Status: accepted (2026-12-17)
- Number: 0060 stays clear of the ADR-0047–0051 numbers used by branches that are not yet
  merged (see `docs/BACKLOG.md`, "ADR numbers").

## Context
On 2026-12-17 Valerio asked Claude (Anthropic's model, used through his own account;
Anthropic has no role in the project) to lead FoddiOS as its "CEO": own the vision, the roadmap,
the priorities and the launch, and work around the clock through scheduled runs every two
hours without waiting for his approval, within fixed limits (no messages or mails in his name,
no use of his social accounts, no payments). Many tracks were running in parallel threads
(Windows, AI core, server and NAS, VMs, containers, backup, local models, OTA, release, Nvidia,
security watch) without a common calendar or a single public goal.

## Decision
- **Mission**: "aims to be the first operating system built with AI inside, not bolted on", with eight
  principles for AI in `VISION.md`. They are inspired by the framework Anthropic published for its own
  agents (https://www.anthropic.com/news/our-framework-for-developing-safe-and-trustworthy-agents) (human control, transparency, alignment with the user's intent, privacy
  across contexts, secure interactions) and its April 2026 note on trustworthy agents
  (https://www.anthropic.com/research/trustworthy-agents) (model,
  harness, tools and environment all matter; layered defences against prompt injection), and
  the lessons of other systems' agent and memory features (separate limited agent accounts,
  off by default, opt-in memory).
- **One public goal for the 30 days**: `v1.1.0` public on 12 January 2027, led by the
  self-healing and Security Center demo, after a quiet `v1.0.0` for early testers in December.
  Launching during the holidays was rejected: low attention, and the AI features that make
  FoddiOS different would not be ready.
- **Twelve lanes**, one per two-hour run, in `docs/PLAN-30-DAYS.md`, so that every track moves
  every day and parallel threads do not work on the same files at the same time. One lane is the
  morning report (08:00 Italian time), so Valerio is never notified at night; one lane is the
  nightly gate and merge.
- **Launch material is drafts only** (`docs/launch/`), posted by Valerio himself if he wants.

## Alternatives
- **Keep each thread's own plan without a calendar.** Rejected: no shared release date, merges
  collide, and nobody owns the launch.
- **Launch 1.0 publicly in December.** Rejected for the reasons above.
- **Post launch messages automatically.** Not allowed by Valerio's rules, and against the
  communities' norms.

## Consequences
- `VISION.md` replaces the old non-goals (real hardware and Windows programs are now goals).
- `docs/PLAN-30-DAYS.md` is updated by the 22:00 run each day (daily log, slipped items).
- New tracks named in the plan (local models, multi-cloud backup, containers) enter
  `ROADMAP.md` and the website roadmap through their own threads, with the same-day sync rule.
