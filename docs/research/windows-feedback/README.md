# Lessons from Windows user feedback

FoddiOS runs Windows programs (ADR-0013) and is aimed at people who use Windows
today. What those people complain about is the cheapest product research we can
get. Once a week a session collects the public negative feedback about Windows,
writes it down here and turns what FoddiOS can act on into work items
(Valerio's request, 2026-12-17; ADR-0066).

## How a weekly run works

1. **Read** this file and the latest report, so nothing already recorded is
   counted again.
2. **Search** public sources for the past week (or since the last report):
   tech press (The Verge, Ars Technica, Windows Central, Tom's Hardware,
   TechRadar, PCWorld, The Register, Neowin, gHacks, Windows Latest),
   Microsoft's own Windows release health pages, Microsoft Q&A and Tech
   Community threads, Reddit (r/Windows11, r/Windows10, r/sysadmin, r/pcmasterrace),
   Hacker News, OSnews.
3. **Write** `YYYY-MM-DD.md` (the run's date) with the template below. Only new
   complaints or real changes to known ones (Microsoft fixed it, it got worse).
   If the week brought nothing new, write a short report that says so.
4. **Act**: every actionable complaint maps to an existing row of the index
   below or gets a new one. A new row names the FoddiOS answer and, where code
   is needed, a work item in `docs/BACKLOG.md` (tier W, ids `WF<n>`). Never add
   a second item for a complaint that already has one; add the source to the
   existing row instead.
5. **Sync**: if a milestone in `ROADMAP.md` is added or changes, update the
   website's roadmap page the same day (project rule).

## Rules for the reports

- Paraphrase. Quote at most a few words, and always link the source.
- No personal data: no user names, handles or avatars from forums; cite the
  thread, not the person.
- Say what we could not check (paywalls, pages that refused to load).
- "How FoddiOS answers" must be true today or carry its status: `today`,
  `building` (a branch or PR exists) or `next` (only a work item).
- Microsoft, Windows, OneDrive, Edge, Copilot, BitLocker and other Microsoft
  product names are trademarks of the Microsoft group of companies and are named
  here only to identify those products. FoddiOS is independent and is not
  affiliated with, endorsed by or sponsored by Microsoft. End every report with
  this sentence.

## Report template

```
# Windows feedback — YYYY-MM-DD
Period covered: ... Sources read: ...
## New this week
### <Theme>
- What users complain about (paraphrased), with links.
- How FoddiOS answers: ... (status) → index row / backlog item.
## Changes to known complaints
## Not actionable for FoddiOS (and why)
```

## Index of complaints and the FoddiOS answer

One row per complaint. `First seen` is the report that added it.

| # | Complaint about Windows | FoddiOS answer | Status | Work item | First seen |
|---|-------------------------|----------------|--------|-----------|------------|
| C1 | An online Microsoft account is required at setup; local-account workarounds were closed | No account of any kind: setup asks for a name and a language; Claude is optional and uses the user's own key | today | WF1 (keep it true: setup test without network) | 2026-12-17 |
| C2 | Ads and promotions in Start, search and notifications | No advertising, promoted apps or upsell anywhere in the system (ADR-0066) | today | WF2 (rule check in `make lint`, done) | 2026-12-17 |
| C3 | Telemetry and data collection that cannot be fully turned off | FoddiOS sends no telemetry and has no account or service of its own that keeps users' files, activity or conversations: these stay on the user's machine. What Claude handles (messages, files it reads, reports from Claude features the user turns on, web searches) goes to Anthropic with the user's own key (ADR-0066 rule 7); a page will list every connection the system itself makes, each with an off switch | today (page: next) | WF3 ("What FoddiOS sends" page) | 2026-12-17 |
| C4 | Forced updates and restarts that lose open work; updates during setup | Restart into an update only when the user agrees, never with unsaved work; updates that change only drivers, servers or apps will not need a restart, because they are replaced while the system runs (WF11) | next | WF4, WF11 | 2026-12-17 |
| C5 | Updates that stop the PC from booting (boot loops, BitLocker recovery, broken shutdown) | A/B system slots: a broken update costs one restart and falls back to the old version (ADR-0018) | building | M19 / D1 (no new item) | 2026-12-17 |
| C6 | Recovery tools broken by updates ("Reset this PC", recovery environment without input) | Live ISO and the old slot stay available; a recovery start that keeps user files | next | WF5 | 2026-12-17 |
| C7 | AI pushed everywhere, on by default, many entry points, unclear what it sees | One Claude entry point, nothing until the user connects a key, permission model (ADR-0012), privacy rules (ADR-0042); next, one switch that turns every AI feature off | today (switch: next) | WF6 (global AI off switch and test) | 2026-12-17 |
| C8 | Recall: regular screenshots of the screen, which many users and reviewers see as a privacy and security risk | Activity memory (A6) stores events, not screenshots; opt-in, local, encrypted, excluded apps, deletable | next | A6 (requirements added) | 2026-12-17 |
| C9 | Bundled apps that cannot be removed; system bloat | Every app that is not part of the core can be removed or hidden in Settings > Apps | next | WF7 | 2026-12-17 |
| C10 | Taskbar locked to the bottom, Start menu not customizable | Taskbar on any edge, small or normal, full width or floating, square or round icons | next | WF8 | 2026-12-17 |
| C11 | Settings split between Settings and the old Control Panel; dark mode missing in older dialogs | One Settings app; themes and dark mode apply to every app (theme work, 2026-12) | today | — | 2026-12-17 |
| C12 | File Explorer slow: the window waits on network, cloud and disk checks; slow right-click menus | Files never waits on I/O in its window thread: listings and previews load in the background | next | WF9 | 2026-12-17 |
| C13 | Hardware requirements (TPM 2.0, recent CPUs) leave many working PCs without a supported upgrade (press and PIRG estimate hundreds of millions) | Runs on old machines (pre-2012 USB, a 2009 Dell server); published minimum requirements checked by a low-memory test | building | WF10 | 2026-12-17 |
| C14 | Cloud backup (OneDrive) turned on without asking; Edge and defaults pushed | No data leaves the machine and no default changes without a clear choice by the user; the only default connections are the clock and update checks, listed with when they happen in `tools/respect/outbound-hosts.txt` (ADR-0066; off switches for each: WF3) | today | WF2 (done), WF3 | 2026-12-17 |
| C15 | Driver regressions after updates (audio, webcams, input in recovery, GPU performance) | Drivers run outside the kernel and restart on a crash (M8); the journal (A1) and health (A2) report it; hardware report tool (H4) | building | H4 (no new item) | 2026-12-17 |
