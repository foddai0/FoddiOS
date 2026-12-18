# FoddiOS — The 30-day plan (2026-12-18 to 2027-01-16)

_Written 2026-12-17 by Claude as project lead, at Valerio's request (ADR-0060). Vision in
[`VISION.md`](../VISION.md); milestones in [`ROADMAP.md`](../ROADMAP.md); the ordered work queue
in [`BACKLOG.md`](BACKLOG.md); the Windows days in [`WINDOWS_COMPAT_PLAN.md`](WINDOWS_COMPAT_PLAN.md).
This file says **what happens when**, and is updated at the end of every day._

## The goal for these 30 days

> **On 12 January 2027 FoddiOS 1.1 is public, and the first thing people see is a computer
> that finds a problem, explains it and fixes it under the user's rules.**

Measured on day 30:

| Target | Measure |
|--------|---------|
| Public releases | `v1.0.0` (quiet release for early testers) and `v1.1.0` (public launch), both with ISO, SHA-256, OTA package, release notes |
| Updates work in the field | An installed 1.0.0 updates itself to 1.1.0 from GitHub Releases, verified by signature, A/B fallback tested |
| AI core | A1–A3 done; A4 Security Center and A5 network map usable; local model runtime runs a small model on the CPU |
| Server | NFS + SMB shares, HTTPS panel, backup to at least two cloud providers, a Linux VM and a container started from the panel |
| Windows | Windows plan days 9–30 done (two days of the plan per calendar day where possible) |
| Hardware | Boots and installs on the Dell PowerEdge R710; Nvidia driver shows a mode-set picture in its test |
| Community | Launch posts published by Valerio; 20 good first issues; contributor guide that gets a newcomer to a passing `make test` in under an hour; 4 dev-blog posts |
| Quality | Every merge passed `make lint` + full BIOS/UEFI `make test`; no open BLOCKER/HIGH legal findings; zero secrets in history |

Numbers we track but do not promise: GitHub stars, ISO downloads, issues opened by people other
than us, first outside pull request.

## How a day runs: 12 scheduled runs, one every 2 hours

Each day has 24 hours and 12 runs. Each run has a **lane**, so parallel threads do not trip over
each other and every track moves every day. Times are Italian time (CET). A lane with nothing
`todo` takes the next item of the lane below it.

| Run | Lane | What it does |
|-----|------|--------------|
| 00:00 | **Windows A** | Next `todo` day of the Windows plan |
| 02:00 | **AI core** | A1–A5, then A6 (journal, health, self-repair, Security Center, network map) |
| 04:00 | **Server/NAS** | S2/S3/S6 (panel, NFS, SMB, users, HTTPS), multi-cloud backup |
| 06:00 | **VMs and containers** | V3 Linux guest, V4 switch, V5 app, containers runtime |
| 08:00 | **Morning report** | Collects everything since the evening, one summary in Italian for Valerio plus the list of things only he can unblock (never sent before 08:00 or while he is away) |
| 10:00 | **Release and updates** | M19 OTA, release branch, ISO, release notes, website download box |
| 12:00 | **Windows B** | Second Windows plan day, or the stretch items of the morning's day |
| 14:00 | **Local models and AI apps** | Local LLM runtime, model choice per task, Claude tools for the new services |
| 16:00 | **Desktop and apps** | Weather, calculator, calls and chat, date/time follow-ups, polish found by testers |
| 18:00 | **Hardware** | Nvidia GPU driver, R710 (MegaRAID, NICs), real-PC reports |
| 20:00 | **Security watch** | The security watch agent: dependency and advisory check, secret scan of the day's merges, legal review backlog, `SECURITY.md` triage |
| 22:00 | **Gate, merge, checkpoint** | Heavy `tools/local-gate.sh` runs on Valerio's PC (Remote Control) when it is online, fast-forward merges to `develop`, `docs/STATUS.md`, this file and the website roadmap updated |

Rules that every run follows: branch from `develop`; lint + full BIOS and UEFI tests on the
exact commit before any push; secret and e-mail check (`tools/check-private.sh`); the
`legal-reviewer` agent on the change; commits only as `Valerio Foddai
<326096321+foddai0@users.noreply.github.com>`; stop at a clean checkpoint when a usage limit
is near. Community and marketing work produces **drafts only**: nothing is posted, mailed or
sent in Valerio's name, and his social accounts are never used.

## Map of tracks to threads

| Track | Roadmap | Thread (project) |
|-------|---------|------------------|
| Release 1.0 / launch | M19, release | "Prepare first public release and launch" |
| OTA updates | M19 | "Make FoddiOS update itself automatically" |
| Windows 30 days | M18–M25, ADR-0040 | "Run 30-day Windows compatibility program" |
| AI core | A1–A5 | "Build the AI-native FoddiOS roadmap" |
| Security watch agent | A4, process | "Create security watch agent for FoddiOS" |
| Local LLMs | A track (new item) | "Run local LLMs on FoddiOS" |
| NAS and sharing | S2, S3, S6 | "Build file sharing and NAS server" |
| Disk manager | S1/S4 follow-ups | "Build Synology-style disk manager with Claude optimization" |
| Cloud backup | S track (new item) | "Back up FoddiOS to any cloud" |
| VMs | V3–V5 | "Run Linux virtual machines in FoddiOS" |
| Containers | V track (new item) | "Add Docker-style containers to FoddiOS" |
| Weather and calculator | Desktop | "Build weather and calculator apps" |
| Calls and chat | A11 | "Add calls and chat between devices" |
| Date and time | D9 follow-ups | "Add clock calendar and automatic time sync" |
| Nvidia | Hardware | "Write Nvidia GPU driver for FoddiOS" |
| R710 | Hardware | "Make FoddiOS run on Dell PowerEdge R710" (done, follow-ups) |
| Website | — | foddios-website, branches only, grouped releases to `main` |

## Four phases

1. **Days 1–7 (18–24 Dec): land and ship 1.0 quietly.** Merge the open work (release prep,
   OTA redirect, date/time, A1–A3 steps, disk manager), cut `v1.0.0` as soon as the gate is
   green and OTA works from GitHub Releases. No public launch yet: early testers only (Valerio,
   friends he chooses). Finish A1–A3.
2. **Days 8–14 (25–31 Dec): the AI that protects you.** A4 Security Center and A5 network map
   to a demo-able state; backup to the first cloud; first container; Linux guest to a shell.
   Holidays mean little traffic online: the right time to build, not to launch.
3. **Days 15–24 (1–10 Jan): make the demo undeniable.** `v1.1.0` release candidate with
   self-healing, Security Center, network map, backup, VM and container in the panel, local
   model; record the launch video; contributor docs, good first issues, the dev blog.
4. **Days 25–30 (11–16 Jan): launch and listen.** `v1.1.0` on 11 Jan; Show HN on Tuesday 12
   Jan; r/osdev, OSDev.org forum and other communities through the week (posted by Valerio from
   the drafts); every run answers issues and fixes what launch users hit; the next 30-day plan.

## Day by day

"W" = Windows plan days (`WINDOWS_COMPAT_PLAN.md`). Each day also has its other lanes running;
the table lists the deliverable that defines the day. A day that finishes early pulls the next
day's items forward.

| Day | Date | Focus | Deliverables (done when) |
|-----|------|-------|--------------------------|
| 1 | Fri 18 Dec | Land open work | Release-prep PR, OTA redirect PR, date/time PR merged after the gate; W9–W10; vision page on the website branch |
| 2 | Sat 19 Dec | 1.0 release candidate | `1.0.0-rc` ISO built with `make release`; OTA from a test GitHub-style redirect passes in `make test`; A1 structured posts; W11 |
| 3 | Sun 20 Dec | Release hardening | Install + update + rollback run on the PC (QEMU and VirtualBox); demo video final; release notes; W12 |
| 4 | Mon 21 Dec | **v1.0.0 (quiet)** | Target date, not guaranteed: the tag waits for the new onboarding and look, the time-server PR and updates from GitHub Releases. Tag `v1.0.0` on `main`, GitHub release with ISO, SHA-256, OTA files; website download box released with the vision page (one grouped Vercel deploy); W13 |
| 5 | Tue 22 Dec | Self-healing complete | A3: Claude's diagnosis in the user's language, daily report viewer in Settings; disk manager report plugged in; W14 |
| 6 | Wed 23 Dec | Journal complete | A1: panic record kept for next boot, Settings > Events viewer; A2 network and restart-loop incidents; W15 |
| 7 | Thu 24 Dec | Week review | Week 1 report; backlog re-ordered from tester feedback; 10 good first issues drafted in `docs/good-first-issues.md`; W16 |
| 8 | Fri 25 Dec | Security Center 1 | A4: inventory of components and versions, open ports and listeners, firewall state on one page; W17 |
| 9 | Sat 26 Dec | Security Center 2 | A4: file scanner with hash lists and quarantine; test file quarantined in `make test`; W18 |
| 10 | Sun 27 Dec | Security Center 3 | A4: intrusion signs (port scan, refused traffic, failed sign-ins); stand-in NVD / CISA KEV feeds mark a component vulnerable; W19 |
| 11 | Mon 28 Dec | Network map 1 | A5: consent screen, ARP sweep, mDNS, SSDP of private networks only; W20 |
| 12 | Tue 29 Dec | Network map 2 | A5: ports and banners, naming and groups, open Telnet flagged; map app; W21 (32-bit ADR) |
| 13 | Wed 30 Dec | Backup 1 | Backup engine (snapshots of chosen folders, encrypted client-side, incremental) to S3-compatible storage; W22 |
| 14 | Thu 31 Dec | Containers 1 | Container runtime: isolated process groups with their own filesystem view and network namespace on the virtual switch; first image format ADR; W23; week 2 report |
| 15 | Fri 1 Jan | VMs | V3: Linux guest boots to a shell in `make test`; V4 switch gives it its own IP; W24 |
| 16 | Sat 2 Jan | Local models 1 | Local inference runtime (GGUF reader, quantised matmul on the CPU, tokenizer) runs a small open-weight model in a test; licence of the model checked by the legal reviewer; W25 |
| 17 | Sun 3 Jan | Local models 2 | Model routing: Settings > AI chooses Claude model per task and "local only" mode; Claude Fable for diagnosis and security, cheaper models for short answers; W26 |
| 18 | Mon 4 Jan | Server panel | VMs, containers and backups in the web panel and in a native app; Claude tools for them under the action catalog; W27 |
| 19 | Tue 5 Jan | Backup 2 + NAS | Second cloud provider for backup; restore tested; NFS/SMB shares with users (S3, S6); W28 |
| 20 | Wed 6 Jan | Apps | Weather and calculator in the Start menu; calls and chat between two FoddiOS machines in the test network; W29 |
| 21 | Thu 7 Jan | **v1.1.0-rc** | Release candidate: everything above on one ISO; OTA 1.0.0 → 1.1.0-rc in `make test`; launch video recorded from the RC; W30; week 3 report |
| 22 | Fri 8 Jan | Hardware | Nvidia: mode set and framebuffer on a supported card in its test; R710 install report; real-PC compatibility list in `docs/hardware/` |
| 23 | Sat 9 Jan | Contributor experience | `CONTRIBUTING.md` quick start (one container, one command), 20 good first issues ready to open, architecture tour, dev blog posts 1–2 |
| 24 | Sun 10 Jan | Launch kit | Launch drafts final (`docs/launch/`), website launch section on a branch, FAQ answers for expected HN questions, press kit (screenshots, video, logo, one-paragraph description) |
| 25 | Mon 11 Jan | **v1.1.0** | Tag `v1.1.0`, release published, OTA live for 1.0.0 users; website release to `main` (grouped deploy); everything ready for Valerio to post |
| 26 | Tue 12 Jan | **Show HN** | Valerio posts Show HN at 15:00 CET from the draft; runs answer issues, fix launch bugs, prepare answers for Valerio to post if he wants |
| 27 | Wed 13 Jan | r/osdev, r/rust | Valerio posts from the drafts; hot-fix release `v1.1.1` if needed (OTA) |
| 28 | Thu 14 Jan | OSDev.org forum, Lobsters | Drafts for Valerio; dev blog post 3 ("how the self-healing loop works") |
| 29 | Fri 15 Jan | Listen | Triage of every outside issue and PR; backlog re-ordered by what launch users asked for; dev blog post 4 |
| 30 | Sat 16 Jan | Retrospective | Results against the targets above, lessons, the next 30-day plan (Chromium and Electron path M24–M25, voice A7–A8, activity memory A6, own bootloader M30) |

## Launch and marketing plan

**Positioning.** "A from-scratch operating system in Rust with AI inside, not bolted on: it
finds its own problems, explains them and fixes them under your rules." Three proof points, in
this order: (1) written from scratch, microkernel with capabilities, bootable today; (2) the
self-healing and Security Center demo; (3) runs Windows programs unmodified and is a home
server too. We are honest about what is early (status words `today`, `building`, `next`, as on
the website), because these communities punish hype.

**Audiences and channels** (all posts by Valerio from drafts; we never post for him):

| Channel | Audience | Angle | When |
|---------|----------|-------|------|
| Hacker News (Show HN) | Developers, founders | AI-native OS, from scratch, try the ISO now | Tue 12 Jan, 15:00 CET |
| r/osdev | OS hobbyists | Microkernel, capabilities, Windows subsystem from docs, test-by-booting | Wed 13 Jan |
| r/rust | Rust developers | A whole OS and desktop in Rust, `unsafe` policy, host-tested crates | Wed 13 Jan |
| OSDev.org forum (Announcements) | OS developers | Technical write-up, what is original | Thu 14 Jan |
| Lobsters (needs an invite) | Systems people | Technical write-up | Thu 14 Jan, if Valerio has an account |
| r/selfhosted, r/homelab | Home server users | NAS + backups + VMs + containers + security in one box | Week after launch, once the server features hold up |
| Italian communities | Italian developers | The Italian UI, made in Italy | Valerio's choice |

**Rules we follow.** Show HN: something people can run now, no sign-up, the author is present
to answer, no asking anyone to upvote. Every subreddit: read its rules for self-promotion first;
one post per community; no cross-posting the same day. Never claim more than the ISO does.

**Assets.** ISO and SHA-256 on GitHub Releases; 90-second demo video (no voice, captions);
screenshots in English; the website with the roadmap and the vision page; a README that gets
someone from download to desktop in five minutes; a technical write-up for the blog.

**Drafts.** In [`docs/launch/`](launch/): `show-hn.md`, `reddit-osdev.md`, `reddit-rust.md`,
`osdev-forum.md`, `dev-blog-1.md`. They are drafts for Valerio to edit and post himself.

**After the launch.** Answer every issue within a day; label `good first issue` generously;
thank first contributors by name in the release notes (with their consent); a short monthly
dev-blog post; a release every two weeks through OTA.

## Risks and what we do about them

| Risk | Answer |
|------|--------|
| The local gate is slow and blocks merges | Heavy runs on Valerio's PC; group small PRs; move slow checks into dedicated boots |
| Many parallel branches conflict in shared files (Makefile, shell, STATUS, CHANGELOG) | The 22:00 run merges in a fixed order and rebases the rest; ADR numbers checked across open PRs |
| A demo feature is flaky on launch day | Feature freeze on day 21; only fixes after the RC |
| Prompt injection through web pages, mails, banners | Principle 5 of the vision: untrusted text is data, actions stay under rules; a test with a hostile page in the agent suite before 1.1 |
| Overclaiming | Every claim carries its status; the legal reviewer checks launch texts |
| Usage limits | Bounded runs, checkpoints in `docs/STATUS.md`, resume on the next run |
| Holiday days with Valerio away | Nothing in the plan needs him until the launch posts; his list waits for the morning report |

## What only Valerio can do (collected, never urgent at night)

- Post the launch drafts on Hacker News, Reddit, the OSDev forum and anywhere else he chooses,
  from his own accounts (days 26–28).
- Pick the early testers for `v1.0.0`, if any.
- Optionally record a demo segment with Claude working live with his own API key (we do not
  have one and do not fake answers).
- Lobsters invite, if he wants to post there.
- Any account, payment, domain or permission a lane turns out to need (added here as they come up).

## Daily log

Each 22:00 run adds one line: what was delivered, what slipped and why.

| Day | Date | Delivered | Slipped |
|-----|------|-----------|---------|
| 0 | Thu 17 Dec | Vision updated, this plan, launch drafts, vision page on the website branch | — |
