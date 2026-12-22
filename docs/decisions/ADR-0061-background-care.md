# ADR-0061: Background care: automatic fixes, notifications, undo

- Status: accepted (2026-12-18, A track: A3 self-repair and A4 Security Center); all steps done (2026-12-21)

## Context
Valerio does not want to ask Claude about security or performance (2026-12-18): FoddiOS should
find and fix problems by itself, in the background, and tell the user afterwards through the
notification centre, for example "Claude improved your system's security: fixed 2 issues" or
"Claude freed 600 MB of memory: 2 background programs were not using it". Everything it does must
follow the user's rules (Off / Ask / Automatic, ADR-0033) and be undoable from a history.

Today healthd ends runaway programs under the repair rules (A3), securityd quarantines known
malicious files and reports the rest (A4), and the Security page shows a score with advice. The
notification centre (D8, ADR-0044 on its branch) is about to land.

## Decision
1. **One action history** (`foddi-health::history`, host-tested): every automatic or accepted
   action is a line in `FoddiOS/actions.log`: time, family, what was done, why, and how to undo it
   (`undo=restore <quarantine name>`, `undo=allow tcp 445 local`, `undo=start <program>`). healthd
   owns the file; securityd sends its actions to healthd, so there is one writer. Settings >
   System > Health gets a **History** list with an **Undo** button per line; undoing is itself
   logged. The history keeps only the newest actions: past 16 KiB healthd rewrites the file with
   the last 8 KiB (whole lines), so older lines are dropped.
2. **Notifications, batched**: healthd posts one notice per run of actions to the notification
   centre (at most one every 10 minutes per family), in the user's language from the catalogs:
   "FoddiOS freed 600 MB of memory (2 programs)", "FoddiOS fixed 2 security issues". The notice
   opens the History. With the Claude diagnosis switch on (ADR-0034), Claude writes one sentence of
   explanation for the notice; without it the notice is plain text. Claude never acts outside the
   rules: it explains and, for problems without a rule, proposes (an Ask card). Notices name
   FoddiOS as the one that acted; Claude is named only for its explanation sentence. The
   explanation request is sent only while the diagnosis switch is on and holds the family, the
   counts and the program names (no pids, paths or file names); the switch's description in
   Settings says it also covers these explanations.
3. **New repair families**, each Off / Ask / Automatic in Settings > System > Health, default Ask:
   - `idle-memory`: a user program (never a system service) with no visible window for 15 minutes
     that holds 128 MiB or more. Fix: end it; undo: start it again (its unsaved state is gone, so
     the rule's text says so, and programs with an open document are only proposed).
   - `suspicious-file`: a disguised program in a downloads folder. Fix: move it to the quarantine
     (known malicious files already are, always); undo: restore it.
   - `exposed-service`: a firewall rule that opens a FoddiOS service nobody uses (SMB or NFS with
     no shared folder, the web panel never signed in to for 30 days). Fix: remove the rule; undo:
     add it back.
   - Risks on other devices of the home network cannot be fixed from here: they stay findings on
     the Security page, with a notice once when a new one appears.
4. **Security page**: the line that asks the user to ask Claude goes; in its place the last
   automatic fix and a link to the History ("Last fix by FoddiOS: ...").

## Steps
1. History file, healthd's writer and Settings' History list (no new families yet: the
   existing end-program repairs are logged). Done. An ended program has no Undo button: healthd
   cannot start a desktop app with the handles the shell gives it, so the line says "To undo
   this, open it again". The Undo button and healthd's undo call come with the first families
   whose fixes can be undone exactly (step 4: restore from quarantine, put a firewall rule back).
2. Notifications from healthd through the notification centre. Done: healthd keeps its newest
   automatic fix (`HEALTH_LAST_FIX`) and signals the desktop, whose notification centre shows
   "FoddiOS fixed a security problem" or "FoddiOS improved performance" with what was done; a click
   opens the History. Batching is done in the notification centre: within ten minutes further fixes
   of the same family update the notification in the list instead of showing another card. The card
   asks for nothing, so it goes away after 12 seconds; the list keeps it.
3. `idle-memory` (healthd knows memory per process; the display knows which have visible windows).
   Done: the display's `WINDOW_LIST` names each window's owner; the shell tells healthd
   (`HEALTH_APP_WINDOW`) whenever one of its programs gets or loses its last window on the
   screen, so only programs the shell started are ever candidates. healthd times how long each
   stays out of sight; 15 minutes and 128 MiB start the incident (20 s and 2 MiB in the
   `healthtest` boot). It ends when a window is shown again or half the memory is given back.
   The installer is never reported. The family defaults to Ask; its Settings row and its card
   say that unsaved work in the program is lost. FoddiOS
   cannot yet tell whether a program has unsaved work, so the rule's Automatic setting is the
   user's explicit choice. Programs with long-running work (a Windows program in the middle of a
   job) are a known gap until programs can say they are busy or have unsaved work.
4. `suspicious-file` and `exposed-service` (securityd proposes, healthd applies under the rules).
   `suspicious-file` done (step 4a): securityd reads the repair rules itself and, under
   `suspicious-file=auto`, moves a disguised program in a downloads folder to the quarantine (Ask,
   the default, keeps today's behaviour: it is reported on the Security page and left in place).
   securityd sends each move to healthd (`HEALTH_LOG`, badge `BADGE_SECURITY`), which checks the
   line and appends it, so healthd stays the only writer. Known malicious files are logged too
   (family `malicious-file`) and cannot be undone. The History page shows **Undo** on undoable
   lines: Settings asks securityd (`SECURITY_RESTORE`) to put the file back; the file's hash goes
   to `FoddiOS/quarantine/allowed`, so it is not moved again, and the restore is logged; the
   original line then says "Undone". `HEALTH_RULES` now packs the modes 2 bits a family, so there
   is room for more families.
   `exposed-service` done (step 4b), for NFS first: NFS serves nobody while `FoddiOS/nfs` has no
   `allow=` line, yet the default firewall opens its ports (111 and 2049) to the local network.
   Under `exposed-service=auto` securityd closes them after each full scan (with a netd
   capability made for this, below) and logs one line whose undo (`allow:...`) puts back exactly
   the rules it removed; Ask reports it once on the Security page. Once `FoddiOS/nfs` allows a
   network, securityd opens the ports again by itself (logged) unless the user already undid it.
   Its netd capability (`BADGE_FIREWALL_CARE`) can only close rules and put back exactly the rules
   it closed: netd keeps that list itself (`FoddiOS/firewall-closed`) and refuses any other rule,
   so a flaw in securityd, which reads untrusted files and network answers, cannot open a port.
   (Ports closed by an earlier version are opened again from Settings > Network > Firewall.) Settings' Undo sends the line's
   undo to securityd (`SECURITY_UNDO`, which replaces `SECURITY_RESTORE`). SMB is left alone: it
   always shares the disk with the administrators, so an open SMB port is not proof of waste.
5. Claude's one-line explanations of notices, and the Security page's "Last fix" line.
   The "Last fix" line is done (step 5a): the score card's last line shows the newest
   `suspicious-file`, `malicious-file` or `exposed-service` fix (not the user's own undos) with
   its time, or says that FoddiOS fixes what it can under the repair rules; a History button
   beside the score opens Settings > System > Health > History. The line that told the user to
   ask Claude is gone. Step 5b done: while "An AI agent explains
   problems and fixes" is on, claude-d asks the agent of the analysis task for one sentence
   about each automatic fix (`explain.rs`, at most 12 a day, the same fix not again within 7 days,
   counted in the usage ledger and under the budget). It sends the family, the action and a
   program's name, never a file's name, a path or a pid. The sentence comes a few seconds after the
   notice, so it is shown where the notice leads: under the fix in the History (an `explain` line
   in `FoddiOS/actions.log`), marked "AI:" because it is not a fact FoddiOS knows. The consent is
   saved apart from the one for incidents (`explain-fixes=on`, ADR-0034).

Each step extends `make test` in the `healthtest` boots.

## Alternatives
- *Claude decides each fix*: needs the network and a key for every action and is harder to
  predict; plain rules decide, Claude explains.
- *A separate history per service*: one file is what the user sees and undoes; one writer avoids
  two programs racing on it.

## Consequences
- healthd grows a small IPC for other services' actions and for undo; securityd gets a healthd
  badge.
- Some fixes cannot be undone completely (an ended program loses unsaved work): those default to
  Ask and say so in their rule's description.
