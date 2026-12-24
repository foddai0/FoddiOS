# ADR-0092: Calendar, and the accounts of Calendar and Mail

- Status: accepted (2026-12-21)

## Context
Roadmap A10. Valerio asked for mail and calendar as two separate apps, the
calendar first, with import and with several accounts connected at the same
time: a company's Microsoft account, Google and personal ones. How an app
may sign in differs per service, and FoddiOS's browser cannot run the
services' sign-in pages. Checked on the services' own pages on 2026-12-21:

- **Microsoft**: the OAuth device grant (RFC 8628, a code typed on another
  device) covers calendars for personal and work accounts, through Microsoft
  Graph. A company may block this kind of sign-in, and Microsoft advises
  companies to. Under the consent policy Microsoft recommends, people of a
  company cannot approve `Calendars.ReadWrite` themselves: an administrator
  approves the app for them.
- **Google**: the device grant covers neither calendars nor mail. The grant
  for desktop programs needs a full browser on the same computer. Every
  Google calendar has a "secret address in iCal format", which can be read
  without signing in.
- **iCloud, Fastmail, Nextcloud and many others**: CalDAV (RFC 4791) with
  the user's name and a password made for the app.

## Decision
- **Two apps**, `apps/calendar` now and `apps/mail` next, over shared,
  host-tested libraries without I/O: `libc/calendar` (iCalendar RFC 5545,
  repeats, time zones, CalDAV, Graph) and `libc/online` (requests, the
  device grant, a small XML reader; with the feature `system` also the HTTPS
  connection and a worker thread).
- **Accounts**: Microsoft through Graph, both ways; CalDAV, both ways;
  published calendars (`.ics`, `webcal:`), to read. Google calendars, and
  Microsoft accounts whose company blocks the code, come as published
  calendars (for a work calendar, only if the company allows it). The app says so where the account is added.
- **The server decides.** A change to an online calendar goes to the server
  first and appears here once it was accepted. CalDAV changes name the
  version they were made from (`If-Match`), so a change made elsewhere is
  never overwritten: the user is told and sees the new state. A calendar
  that the account may only read cannot be changed here.
- **What FoddiOS does not understand stays.** Unknown properties of an
  event, its guests and other alarms are kept when it is changed and saved.
  Before changing an event with guests, the form says that their service may
  write to them. FoddiOS itself never writes to anyone.
- **Google in both directions waits** for a sign-in that works in FoddiOS.
  Asking users for their Google password, or passing for another program, is
  not an option.
- **Secrets**: passwords, tokens and private addresses are never written in
  the settings, the log or the calendar files. `authd` keeps them encrypted for
  the next start, for Calendar only (ADR-0096), which the connection dialog
  says; removing the account deletes them. The settings are a plain file, so
  each secret is stored with the kind, server and user it is for: after a
  change to that file the app asks to sign in again instead of sending the
  password to another server. Without a disk they stay in memory and the app
  asks again after it is closed. A password only goes to the site it was
  typed for, over TLS, also after a redirect.
- **On the disk**, in `FoddiOS/calendar`: the settings, one `.ics` file per
  calendar (of online ones, the copy shown offline) and the reminders of the
  next 400 days. They are not encrypted, even when the user encrypts
  the files in their folder (ADR-0112), because they are outside `Users/`.
  A calendar the user exports goes to `Calendars` in their folder, which that
  covers.
  Titles, names and addresses never go into the system log.
- **Reminders while the app is closed**: the shell reads the reminders file
  once a minute and shows a notification; at the start of the desktop it
  shows those missed while the computer was off, for events still to start.
- **The registration** with Microsoft is Calendar's own
  (`CALENDAR_OAUTH_MICROSOFT_ID`, `docs/MICROSOFT-REGISTRATION.md`), with the
  delegated permissions `Calendars.ReadWrite` and `offline_access` (to stay
  signed in) only. Microsoft ties a refresh
  token to the user and the client id, not to one permission: with an id
  shared between apps, the token of the backup could also open calendars,
  and taking back the access of one app would cut off the others. A build without the id offers the
  published link instead. Before a build carries the id, the website's
  privacy notice and terms cover Calendar too (FoddiOS receives no data; tokens stay
  on the device), and Valerio accepts Microsoft's API terms himself.

## Alternatives
- *One program for mail, calendar and contacts*: Valerio does not want it.
- *EWS or CalDAV for Microsoft*: Microsoft offers no CalDAV and is retiring
  EWS for its cloud in favour of Graph.
- *A service that keeps calendars in sync in the background*: later, if
  people miss it. Today calendars are brought up to date while the app is
  open: at the start, every 15 minutes, and when asked.

## Consequences
- An imported or synced calendar is untrusted input: sizes, numbers of
  events, repeats and nesting are limited in the libraries.
- Graph hands out a series day by day: from FoddiOS a change to a repeated
  Microsoft event changes that day only.
- The boot test signs in to stand-ins (`tools/calendar_standin.py`), never
  to a real account. The first check against the real services is by hand.
