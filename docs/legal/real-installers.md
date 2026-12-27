# Real Windows installers in the tests: legal review

- Date: 2026-12-24
- Scope: ADR-0140, `tools/fetch-winapp.sh`, `tools/real-apps/installers.txt`,
  the real-apps rows of `docs/THIRD_PARTY.md`
- Programs: Google Chrome for Windows x64 (`ChromeStandaloneSetup64.exe`,
  dl.google.com) and Spotify for Windows (`SpotifySetup.exe`, download.scdn.co)

Not legal advice from a lawyer; reviewed by the project's automated legal reviewer.

## What is being done

The developer's own PC downloads each official installer from the maker's own
address, checks its SHA-256, keeps it in the git-ignored `build/real-apps/`
folder, copies it onto a FAT test disk image that is used only by a local QEMU
virtual machine, and runs it there unmodified under winrun to see whether it
installs and starts. The tests watch the program from the outside: which
Windows API calls it makes and which files and registry keys it touches. Nothing
is patched, disassembled or decompiled; no DRM, licence check or ad is worked
around; no real account is used in an automated test. Nothing is committed,
put on an ISO or passed on. Once, by hand, the developer may sign in to Spotify
with his own account to hear music.

## Sources read

- Directive 2009/24/EC, arts. 4, 5, 6 and 8:
  https://eur-lex.europa.eu/eli/dir/2009/24/oj (read through
  https://www.legislation.gov.uk/eudr/2009/24/body/adopted?view=plain)
- Italian law 633/1941, arts. 64-bis, 64-ter, 64-quater:
  https://brocardi.it/legge-diritto-autore/titolo-i/capo-iv/sezione-vi/art64ter.html
  and
  https://brocardi.it/legge-diritto-autore/titolo-i/capo-iv/sezione-vi/art64quater.html
- Google Chrome and ChromeOS Additional Terms of Service (last modified
  2025-09-30): https://www.google.com/intl/en/chrome/terms/
- Google Terms of Service (effective 2026-07-30), which the Chrome terms
  build on: https://policies.google.com/terms
- Spotify Terms of Use (UK version, updated 2025-08-26; US version, updated
  2026-09-04): https://spotify.com/uk/legal/end-user-agreement/ and
  https://www.spotify.com/us/legal/end-user-agreement/
- Spotify User Guidelines, part of the Spotify agreements (the Italian
  version, read and accepted by the developer on 2026-12-27; the page shows
  no version date): https://www.spotify.com/it/legal/user-guidelines

The Italian/EU version of the Spotify Terms of Use was not read word for word
by this review; the UK and US versions and the guidelines say the same on the
points below. Check it when this review is next updated.

What the terms say, in short:

- Google: the software licence is personal, non-exclusive and non-assignable;
  "You may not copy, modify, distribute, sell, or lease any part of our
  services or software"; no reverse engineering "except as allowed by
  applicable law"; "By law, you have certain rights that can't be limited by a
  contract like these terms of service." The Chrome additional terms add no
  platform or reverse-engineering clause of their own; the AVC patent notice
  allows only personal, non-commercial use of the H.264 codec.
- Spotify: "By signing up for, or otherwise using, the Spotify Service, you
  agree to these Terms"; the apps are "licensed, not sold"; use is
  "personal, non-commercial"; no use "in any manner not expressly permitted";
  the guidelines forbid copying, "ripping", recording, reverse-engineering,
  decompiling, disassembling, modifying the software and circumventing any
  technology used by Spotify, "except where such restriction is expressly
  prohibited by applicable law"; the Italian guidelines also forbid crawling
  or scraping the service, by hand or by automated means, and using the
  service or its content to train or feed a machine-learning or AI model;
  Spotify may suspend access at any time;
  "Under applicable law, you may have certain rights that can't be limited by
  a contract."

## Question 1: do arts. 5(3), 6 and 8 let a lawful user observe and test these programs even where the terms forbid it, and what makes a "lawful user"?

**Yes, for what the harness does, within limits.**

- Art. 5(3) of the Directive (art. 64-ter(3) l. 633/1941) lets the person
  having a right to use a copy of a program "observe, study or test the
  functioning of the program in order to determine the ideas and principles
  which underlie any element of the program", without the rightholder's
  permission, *while doing the acts of loading, displaying, running,
  transmitting or storing the program that he is entitled to do*. Watching
  which API calls an unmodified program makes and which files and keys it
  touches, while it installs and runs, is exactly this. The Court of Justice
  confirmed in *SAS Institute v World Programming* (C-406/10, 2012) that a
  licensee may do this to write an independent, compatible program, and that
  the licence cannot stop it.
- Art. 8, second paragraph (art. 64-ter(3) last sentence and art.
  64-quater(3)) makes any contract term contrary to art. 5(2), 5(3) or 6
  null and void. So a clause in Google's or Spotify's terms that, read
  broadly, would forbid observation and testing cannot be enforced against
  this. Both companies' terms also say so themselves ("except as allowed by
  applicable law", "except where such restriction is expressly prohibited by
  applicable law").
- Art. 6 (art. 64-quater) is the decompilation exception: reproducing and
  translating the code itself, only when indispensable for interoperability,
  only for the parts needed, only when the information is not readily
  available, and never passed on or used for a substantially similar program.
  **The harness does not need art. 6 and must not rely on it.** API tracing at
  the boundary winrun itself implements is observation (art. 5(3)), not
  decompilation, because it does not reproduce or translate the program's
  code. Disassembling, decompiling or dumping the programs' code would need
  art. 6 and its conditions, and a fresh review first (ADR-0140 already says
  so).

Limits of the shield:

- Art. 5(3) protects only the acts the user is already *entitled* to do
  (load, run, store). It does not widen the licence; it only stops the
  licence from forbidding the observing and testing done while using it.
- It protects acts restricted by **copyright in the program**. It does not
  cover other terms: the rules for using Spotify's online service, the music
  (separate copyrights and neighbouring rights of labels and artists), DRM
  (protected separately by arts. 6-7 of Directive 2001/29/EC and arts.
  102-quater and 171-ter l. 633/1941), trademarks, or abuse of the makers'
  servers.

**What "lawful user" means here.** The Directive speaks of the "lawful
acquirer" (art. 5(1)) and "a person having a right to use a copy" (arts. 5(2),
5(3)); art. 6 of "the licensee or another person having a right to use a
copy". In practice that means a person who got the copy from the rightholder
or with its permission, and holds a licence to use it. The developer meets
this when:

1. the installer comes from the maker's own official address (dl.google.com,
   download.scdn.co), which the pinned SHA-256 and the Authenticode signature
   check confirm, not from a mirror, a re-pack or another person;
2. he has accepted the maker's terms (a free licence is still a licence); and
3. he stays within that licence: personal, non-commercial use, one person,
   his own machine.

The weak point is item 2: `fetch-winapp.sh` fetches the file directly and
never shows the terms that Google's download page shows. The rule below fixes
this by having the developer read and accept them by hand.

## Question 2: is copying the installer onto a test disk image (and the installed files inside the VM) a "copy" the licences forbid, or a copy necessary for use?

**A copy necessary for use, which the licences cannot sensibly forbid,
provided it stays on the developer's machine.**

- Every download, every load into memory, every copy onto a disk and every
  installation is a reproduction in the sense of art. 4(1)(a) of the Directive
  (art. 64-bis(a)). Art. 5(1) (art. 64-ter(1)) says such acts need no
  permission when they are "necessary for the use of the computer program by
  the lawful acquirer in accordance with its intended purpose". Art. 5(1)
  gives way to "specific contractual provisions" ("salvo patto contrario"),
  but the Court of Justice holds that a contract cannot take away the acts
  without which the program cannot be used at all (recital 13; *UsedSoft*,
  C-128/11, 2012; *Top System*, C-13/20, 2021).
- An installer's intended purpose is to be copied onto a disk and run so that
  it can write the program onto that disk. Putting the downloaded file on the
  FAT image is the same as putting it on a USB stick to install it on another
  disk of the same person: a transfer copy, in the course of installation.
  The files the installer writes inside the VM are the installation itself,
  the very use the licence grants. A virtual machine on one's own PC is one's
  own computer; neither set of terms limits the hardware, the operating
  system or virtualisation. Google itself publishes the standalone installer
  so that it can be copied and installed elsewhere without network.
- Google's "You may not copy ... any part of our services or software" read
  literally would forbid even the download and the installation that Google
  invites. It is read, as a whole, as a ban on copies beyond use and on
  copies for others. For a consumer in Italy, unclear terms are read in the
  consumer's favour (art. 35(2) Codice del Consumo, d.lgs. 206/2005; art. 1370
  c.c.).
- What is not covered: copies **for anyone else**. Uploading the test disk
  image, a VM snapshot, a Docker layer or a CI artifact that holds the
  installer or the installed program; sharing it with a tester; putting it on
  a public server. That would be distribution, which both terms forbid and no
  exception allows. Back-up copies are allowed by art. 5(2) only where
  necessary; here they are not (the file can be downloaded again).

## Question 3: do Spotify's terms bind someone who installs the app without an account, and what changes if FoddiOS becomes commercial?

**Treat them as binding.** Spotify's terms apply "by signing up for, or
otherwise using, the Spotify Service", and the "Service" includes Spotify's
software applications. Downloading and running the client is using it. Under
Italian and EU law a term that a consumer has never seen may fail to bind him
(art. 1341 c.c., Unfair Terms Directive 93/13/EEC), so it is arguable that a
person who only runs the installer without network, and never sees or accepts
the terms, is bound only by copyright law. The conservative answer is not to
rely on that: read and accept the terms by hand once, and act as a party to
them. Little follows from it without an account: the only terms that matter
are the ban on reverse engineering and modification (not done), on
circumvention (not done), on redistribution (not done) and the personal,
non-commercial limit. Art. 5(3) still protects the black-box observation
whatever the terms say.

**If FoddiOS became commercial** (sold, paid support, a company behind it, or
paid work tied to Windows compatibility), several things change:

1. Spotify's licence is for "personal, non-commercial use"; Chrome's AVC
   codec notice is personal and non-commercial too. Running them in a
   business's test lab is then outside the licence. As art. 5(3) only covers
   acts the user is *entitled* to do, the shield becomes much weaker for
   Spotify: the business would no longer be a lawful user of that copy.
2. The developer would act as a professional, not a consumer, so the
   consumer-law protections (unclear terms read in his favour, unfair terms
   void, mandatory Italian law and courts) mostly fall away, and the makers'
   choice of law and courts applies in full.
3. Saying in marketing that FoddiOS "runs Spotify" or "runs Chrome" would be
   commercial use of their trademarks; it must stay factual and descriptive,
   with no logos, and might draw objections.

So, before any commercial step: stop the Spotify tests and get written
permission from Spotify (or a business licence covering testing), check the
Google terms for business use, and have a lawyer review the whole real-apps
harness. Unpaid donations to a personal, non-commercial project do not by
themselves change this, but tell the legal reviewer before accepting any.

## Working rules

1. **Accept the terms by hand.** Before the first fetch on a machine, the
   developer opens the official download page and the terms (the Chrome page
   with the Google Terms and the Chrome additional terms; the Spotify Terms of
   Use and User Guidelines for Italy), reads and accepts them, and notes the
   date in `docs/STATUS.md` or the PR. Re-read them when this review is
   updated or a maker announces new terms.
   The developer may instead authorize an AI session in writing to accept the
   terms in his name; he is meant to be the party to them, as if he had
   clicked himself (agency; not checked by a lawyer). The authorization covers
   only what it names (on 2026-12-25: the Chrome and Spotify installers, run
   only inside FoddiOS in a test VM), it is recorded with its date in
   `docs/STATUS.md`, and it is not a standing permission for other programs or
   uses. The session may accept the terms, install the program and start it up
   to its first window. It accepts only terms the installer itself shows
   inside the VM; terms offered only on a web page are accepted by the
   developer by hand. It never creates an account, signs in, enters or sees a
   password, or plays, browses or collects content (the Spotify User
   Guidelines forbid automated access): the developer does those steps by
   hand, as in (b) below. The session records the date and the version of the
   terms it accepted in `docs/STATUS.md`.
2. **Only the official file.** Download only from the address in
   `installers.txt`, keep the SHA-256 pin, and check the Authenticode signer
   (Google LLC; Spotify AB) before pinning a new sum. Never use a mirror, a
   re-pack, a "portable" build or a file from someone else.
3. **One user, one machine.** The installer, the test disk image and any VM
   snapshot holding the installed program stay on the developer's own PC.
   Never commit, upload, attach to an issue, put in a Docker image, a CI
   artifact or a release, or share them with another person. Each person who
   runs the tests downloads the files themselves. Delete the disk image when
   it is no longer needed.
4. **Unmodified programs, black-box observation only.** Install and run the
   files as they come. Watch them only at the boundary winrun implements (API
   calls, file and registry access, exit codes, the screen). No patching, no
   memory patching, no disassembling, decompiling or code dumping, no
   debugger stepping through their code. Anything more goes to the legal
   reviewer first, under art. 6 and its conditions.
5. **No circumvention.** Never defeat a licence check, integrity check, code
   signature check, anti-tamper measure, DRM (Spotify's stream protection,
   Chrome's Widevine) or ads. winrun may implement Windows APIs, including
   crypto and audio APIs, so that the program's own protection works as
   designed; it must never fake an attestation, a TPM, a hardware ID or a
   check result in order to get past a protection. Reporting a Windows version
   number for compatibility is fine. If a program only runs by getting around
   such a measure, stop and ask.
6. **No content capture.** Never record, save or publish Spotify music or
   other streamed content. Automated audio tests use the project's own sound
   files, never Spotify content. Screenshots for the tests or the website
   show no album art, track names, account names or other content beyond what
   is needed to show that the app started. AI sessions never receive Spotify
   content (tracks, art, lyrics, metadata) beyond the app's first window, in
   line with the User Guidelines' ban on feeding Spotify content to AI models.
7. **Be kind to the servers.** Automated runs are offline. The fetch runs only
   when the pinned file is missing. Network inside the VM only for single
   manual runs, never in a loop, never as a load or scraping test, never to
   create accounts.
8. **No accounts in automated tests; personal data out of the repository.**
   Credentials, tokens, cookies and account names never go into the repository,
   scripts, logs or traces. Trace logs from a run where the developer is
   signed in stay local and are not committed or attached anywhere; delete
   the VM's user profile after the manual run.
9. **Wording.** On the website and in docs, say only what is true and with
   its status ("the Chrome installer starts under winrun", "building"); no
   Google or Spotify logos; keep the "not affiliated with or endorsed by"
   line from `docs/THIRD_PARTY.md` wherever the programs are named.
10. **New program, new review.** Each program added to `installers.txt` gets
    its own review of its download and use terms first (ADR-0140 already says
    so). Re-review if FoddiOS becomes commercial, if a maker objects, or if a
    test needs more than black-box observation.

## Risk levels

**(a) Downloading and running the installers on the developer's PC, as
described: LOW.** The files come from the makers, are used by one person for
the use they were made for, are observed only from the outside (art. 5(3),
which no contract can exclude) and are never passed on. Residual points:
accepting the terms by hand (rule 1) and keeping every copy on the one
machine (rule 3).

**(b) One manual Spotify sign-in with the developer's own account to hear
music: LOW.** It is ordinary personal use of the official, unmodified client
with a lawful account; the terms do not restrict the operating system or the
hardware. The practical risk is that Spotify, by its own choice, suspends the
account if its systems see an unusual client; that is a contractual risk to
the account, not a legal exposure, and is acceptable for a single manual
run. It stays LOW only under rules 5 to 8: if hearing music needed any
protection to be faked or bypassed, it would become **HIGH**
(anti-circumvention, arts. 102-quater and 171-ter l. 633/1941) and must be
stopped; recording the music would be a copyright infringement.

Nothing in the plan as described is HIGH. No step needs to be held.

Questions for a lawyer: none for the current personal, non-commercial plan.
Any commercial use of FoddiOS, or any objection from Google or Spotify, should
go to a lawyer before going on.
