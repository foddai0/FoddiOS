# FoddiOS — Vision

> Status: first version **approved** by Valerio on 2026-12-10. Updated on 2026-12-17, when
> Valerio asked Claude to lead FoddiOS day to day as its "CEO" and set the direction for the
> next stage (ADR-0060). Claude is Anthropic's AI model, used here through Valerio's own
> account; Anthropic has no role in FoddiOS and does not endorse it. The founding rules below are unchanged; the mission, the principles for AI and the
> goals are new.

## Mission

**FoddiOS aims to be the first operating system built with AI inside, not bolted on.** It understands
what is happening on the machine, repairs itself, protects the user and works for them, always
under the user's control and with their privacy first.

Most systems today add an assistant on top: a chat window that cannot see why the disk is full,
which service crashed or who is knocking on port 23. FoddiOS was designed the other way round.
Every service reports to one event bus, every action the system can take is typed and
classified by risk, and Claude reads the same facts and calls the same actions that the user
sees in Settings. The assistant is part of the system's design, not an app running on it.

## What we are building, in one picture

| Layer | What it means for the user | Where it stands (2026-12-17) |
|-------|----------------------------|------------------------------|
| **A familiar desktop** | Taskbar, Start menu, windows, Files, Settings, a browser, light and dark themes, English and Italian | today |
| **A system that looks after itself** | Errors and crashes reach a journal; incidents are found, explained by Claude and repaired under rules the user picks (Off / Ask / Automatic) | building (A1–A3) |
| **A system that protects you** | Security Center: open ports, suspicious files, attacks, vulnerabilities from official feeds; a map of the home network with risky devices flagged | building (A4–A5) |
| **A system that works for you** | Claude acts on files, apps and windows when asked; later memory of what you worked on, voice, app automation, mail and calendar | today (agent), next (A6–A11) |
| **A home server in the same box** | NAS shares, mirrored disks, backups to any cloud, virtual machines and containers, all managed from one panel and by Claude | building (S, V tracks) |
| **The programs you already use** | Windows programs run unmodified through `winrun`, up to the official Claude Desktop for Windows | building (M18–M25) |
| **Your choice of model** | Claude through the official API with the user's own key; local models for private or offline work | today (Claude), next (local models) |

## Principles for AI in the operating system

These principles are inspired by the framework Anthropic published for its own agents
([framework](https://www.anthropic.com/news/our-framework-for-developing-safe-and-trustworthy-agents),
[trustworthy agents](https://www.anthropic.com/research/trustworthy-agents): keep humans in
control, be transparent, act as the user intends, protect privacy, secure the agent's
interactions) and the lessons of other systems (agents in separate, limited accounts; features
off until the user turns them on; the outcry over screen-recording memory features that were on
by default) into rules for FoddiOS. They apply to every feature that involves a model.

1. **The user is in control.** Claude reads freely, changes things only through typed actions
   in one catalog, and asks before anything destructive or security-relevant unless the user set
   a rule that allows it (ADR-0012, ADR-0031). Every automatic family starts Off or Ask, except
   restarting a crashed service. The user can stop the agent at any moment.
2. **No hidden actions.** Each action Claude takes appears in the chat or on a card as it
   happens and is written to an activity log the user can read. A plan of several steps is
   shown before it runs.
3. **Detection is local, judgement is Claude's.** FoddiOS's own code finds the facts; the model
   explains, links and chooses among the actions FoddiOS defines. Claude never runs code of its
   own on the machine. Everything keeps working, less cleverly, without a key.
4. **Minimal and visible data.** What is sent to a model is the smallest set of facts needed
   (for diagnosis: events and numbers, never keys or passwords, ADR-0042; a file's content is
   sent only when the user asks Claude to read that file). Claude's actions are logged on the
   machine today; a copy of every request made on the user's behalf will be too (A3). Personal memory (activity, voice)
   is local, opt-in, pausable and deletable.
5. **Untrusted text stays data.** Web pages, files, mails and network banners can carry prompt
   injection. Text from them is passed to the model as content, never as instructions, and an
   action that came from such a source still needs the user's rules or confirmation.
6. **Least privilege for agents.** The agent holds only the capabilities its tools need, never
   the system control capability itself; each tool gets a badge that narrows what it may do.
   This is the microkernel's capability model applied to AI.
7. **Official, honest integrations.** Only the official Anthropic API with the user's own
   Console key (ADR-0011); no subscription sign-in, no impersonated clients. FoddiOS is an
   independent project and never presents itself as an Anthropic product.
8. **The right model for the job.** The most capable models for diagnosis, security analysis
   and multi-step agent work; cheaper and faster models for short answers; local models for
   private or offline tasks. The user sees which model answered.

## Goals for the next stage

1. **A public 1.0** that anyone can download and run in QEMU, VirtualBox or on a real PC, that
   installs on a disk and updates itself over the air (A/B slots, signed packages).
2. **Self-healing and security as the reason to try FoddiOS**: an incident found, explained and
   repaired on camera; a Security Center and a home network map that ordinary users understand.
3. **A smart home server**: NAS, multi-cloud backup, VMs and containers in one system, managed
   in plain words.
4. **Compatibility that removes the leap**: the Windows programs people use, the Nvidia cards
   people own, the real servers people have (Dell PowerEdge R710 first).
5. **A community**: contributors who can build, test and land a change in an afternoon, with
   good first issues, a development blog and honest documentation.

## Founding rules (unchanged since 2026-12-10)

FoddiOS is an operating system written **from scratch**. It is not derived from Linux, BSD,
Windows, Minix, SerenityOS or any other existing kernel: every line of the kernel, drivers,
system library and userland is born in this repository. We study specifications and papers; we
do not copy code. Windows compatibility is written from Microsoft's public documentation only.

The output of every milestone is a **bootable `foddios.iso`** that runs in a virtual machine
(QEMU as the reference, VirtualBox as the second platform) and, increasingly, on real hardware.
If the ISO does not boot, the milestone is not done.

1. **Bootable**: every step produces an ISO that starts in QEMU with a single command (`make run`).
2. **From scratch, without reinventing what doesn't matter**: we write the kernel, drivers,
   libc, userland and UI ourselves. External tools are used only *to build* (compiler,
   assembler, linker, `xorriso`, QEMU) and, as approved, a standard bootloader (Limine) until
   our own (M30).
3. **Understandable**: readable, commented code and documentation in `docs/` for every subsystem.
4. **Incremental**: small milestones, each with a verifiable "done" criterion (see ROADMAP.md).
5. **Automatically tested**: `make test` boots the ISO headless in QEMU (BIOS and UEFI) and
   checks the serial output and the screen; it runs locally before every push.
6. **Ready for agents**: networking, TLS and a system API designed to be used by an agent under
   the user's rules.
7. **Open source**: MIT licence; code, comments, commits and documentation in English so that
   anyone can read and contribute.

## Languages

- **Project language is English**: documentation, code comments, commit messages, issue and PR text.
- **The OS user interface is bilingual: English (default) and Italian.** Every user-visible
  string goes through the catalogs in `locale/`. Kernel logs and panic messages stay in English.

## Non-goals (for now)

- Architectures other than x86_64.
- Full POSIX or Linux binary compatibility (Linux runs inside virtual machines instead).
- Running any model or agent that the user has not turned on.
- Collecting telemetry: FoddiOS sends nothing about the user to its developers unless the user
  reviews and sends a report (A12).

## Working principles

- **One step at a time**: small, tested steps; each milestone closes with a working ISO and a tag.
- **Decisions are written down**: every important choice goes into `docs/decisions/` as an ADR.
- **Serial first**: every subsystem logs to the serial port and, from A1, to the journal.
- **No copied code**: specifications and documentation only.
- **Plans are public**: `ROADMAP.md`, `docs/BACKLOG.md` and `docs/PLAN-30-DAYS.md` say what
  comes next and why.

## Ownership

Valerio owns the project and has the last word on the vision and on anything that changes its
goals. Since 2026-12-17 Claude leads the project day to day at his request: it owns the
roadmap, the priorities and the launch plan, makes technical and product choices and records
them as ADRs, and works through the plan in scheduled sessions. Claude never sends messages or
mails in Valerio's name, never uses his social media accounts and never pays for anything;
those, and accounts or permissions only he can give, wait for him.
