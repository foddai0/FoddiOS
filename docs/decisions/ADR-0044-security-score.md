# ADR-0044: The Security page and its score

- Status: accepted
- Date: 2026-12-17

## Context
A4 step 5 (ADR-0035) asks for a Security app: one place where the user sees how safe the computer
and the home network are, without reading the journal. securityd already knows everything (file
findings, quarantine, firewall, port scans, the home network's risks, CISA KEV and NVD matches)
and writes it as English text for Claude. The interface must be bilingual (catalogs), so it cannot
show that text.

## Decision
- The page lives in Settings, as the last sidebar entry ("Security"), not as a new app: Settings
  already has the window, the fonts and the Network pages it points to, and a Start menu tile
  would move the positions the boot tests click.
- securityd answers a new `SECURITY_SUMMARY` (3) with counts only, packed in three IPC words
  (`foddi_scan::score::Summary`): known, disguised and script files since start, port scans in the
  journal's tail, high and medium network risks, KEV matches, devices with a critical NVD record
  (CVSS 9.0 or more), firewall ports open to anyone, and whether the disk was scanned and the
  network probed. It needs no shared buffer. Settings gets badge 2 (`BADGE_SETTINGS`) at handle 7,
  passed on by the shell (handle 12), which gets it from init.
- The score (`foddi_scan::score`, host-tested) starts at 100 and takes points off per finding, with
  a cap per kind so one kind cannot hide the others: KEV 20 (max 40), high network risk 15 (45),
  disguised program 10 (30), critical NVD record 10 (30), port scan 10 (20), known malicious file 5
  (20), port open to anyone 5 (15), medium network risk 5 (15), script in downloads 3 (15). Bands:
  90 or more Good, 70 or more Fair, else At risk. It is a rough guide, and the page says what to do
  for each kind of finding rather than presenting the number as a measurement.
- The report Claude reads starts with the same score, so Claude's advice ("how is my security?",
  `security_status`) matches what the user sees.
- The user's name in text sent to Claude (ADR-0042) is masked as a whole word when it is shorter
  than four letters, so a short name does not mangle longer words; longer names are masked
  wherever they appear ("valerio1990"), in any ASCII case.
- The page says under its list that the score is a rough guide from the checks that ran, not a
  guarantee; the empty list says "No problems found by the checks that ran", and keyword matches
  against KEV and NVD are worded as possible, not certain.

## Alternatives
- A separate Security app: more code for the same page, and a new Start menu tile.
- Parsing securityd's English report in Settings: fragile, and the page could not be translated.
- Letting Claude compute the score: needs a key and a network round trip for a number that simple
  rules give at once, offline.

## Consequences
- init's service table holds up to 16 grants (the kernel's limit); the shell now has 13.
- Claude's advice is given on request in the Claude app; a button that asks Claude from the page,
  and the rest of step 3 (inventory of versions and listeners), are later steps.
