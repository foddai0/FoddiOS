# ADR-0093: Mail, and an event out of a message

- Status: accepted (2026-12-22)

## Context
The second app of roadmap A10 (the first is Calendar, ADR-0092): a mail
program with several accounts next to each other, separate from the
calendar, and a way to turn a message into an event with Claude's help.
Checked on the services' own pages on 2026-12-21:

- **Microsoft** ended the sign-in with a password for Outlook.com mailboxes in
  September 2024 and is retiring it for sending (SMTP) in Exchange Online,
  where it goes off by default at the end of December 2026; the sign-in with a
  code (RFC 8628) covers Microsoft Graph's mail
  permissions for personal and work accounts. As for calendars, a company
  may block the code or want an administrator to approve the app.
- **Google**: mail is a restricted permission that Google verifies app by
  app, and the sign-in with a code does not cover it.
  IMAP and SMTP work with an app password. It needs two-step verification,
  Google does not recommend it where "Sign in with Google" is possible, and it
  is not available to work or school accounts, to accounts with Advanced
  Protection or to those whose only second step is a security key.
- **iCloud, Yahoo, Fastmail**: IMAP and SMTP with an app password. Most
  other providers: IMAP and SMTP with the mailbox's password.

## Decision
- **One app**, `apps/mail`, over the host-tested library `libc/mail`: IMAP
  (RFC 9051 and RFC 3501), message submission (RFC 6409), MIME, character
  sets, HTML to text, writing a message, Graph. The sign-in with a code, the
  connections and the worker thread are those of `libc/online`.
- **The user's address comes first.** Mail knows how the most used services
  connect; for others it suggests server names that the user can change.
  Microsoft goes through Graph, everything else through IMAP and SMTP, over
  TLS only: a server without STARTTLS on port 587 is refused, and the
  password is not sent.
- **Messages stay on the server.** They are fetched when they are shown and
  kept in memory only. On the disk are the accounts without their secrets
  (`FoddiOS/mail/accounts.conf`), the attachments the
  user saves (`Downloads` in their folder) and the events made out of messages, which Calendar keeps.
  Of these only the attachments are encrypted when the user encrypts the
  files in their folder (ADR-0112): the rest is outside `Users/`.
  Passwords and tokens are kept by `authd` (ADR-0096), encrypted, for Mail
  only and only for the servers they were given for, as in Calendar
  (ADR-0092). Addresses, subjects and texts never go
  into the system log.
- **A message cannot call home.** HTML is shown as text. Pictures, styles
  and scripts are not loaded, so FoddiOS does not tell the sender that a message
  was opened. The site a link really leads to is written next to its words.
  Read receipts are not answered.
- **Sending**: only when the user presses Send. One refused address means
  nobody gets the message. Hidden receivers are named to the server only,
  never in the message. The message names neither the computer nor its
  address, nor FoddiOS. The mail service may add the internet address the
  message came from.
- **An event from a message.** An invitation (`text/calendar`) is read here,
  without any AI. For other messages the user can ask Claude: a dialog says
  what is sent (subject, date and text, no attachments) and to whom, each
  time. The message is untrusted text, so `claude-d` answers Mail on a badge
  of its own (`BADGE_MAIL`): no tools, no web search, the small model, short
  answers, and a system prompt that Mail cannot change. The question goes to
  Claude, as the dialog says, also when the user chose another agent for the
  chat (ADR-0064). What comes back only
  fills the form of a new event in Calendar, which the user checks and
  saves. A message that tries to give orders can at worst fill the form with
  nonsense. The question is not offered for messages of Microsoft accounts
  until it is clear that Microsoft's API terms allow passing them on.
- **From Mail to Calendar**: Mail leaves `FoddiOS/calendar/incoming.ics` and
  asks the shell to open Calendar, with a badge that can open nothing else;
  Calendar reads the file once and deletes it. FoddiOS does not answer the
  organizer of an invitation.
- **New mail is told on the desktop if the user says yes** (2026-12-23).
  Mail asks once, after the first account; closing the question is a no, and
  a line under the folders changes it. While Mail is open it looks every 5
  minutes, as before, and with the notifications on also at the inboxes that
  are not on the screen, even while the screen is locked (nothing is shown
  then). While it is closed no program of its own keeps
  running: every 5 minutes the shell starts Mail without a window for one
  look at the inboxes, which ends by itself, and not while the screen is
  locked. Mail remembers the newest messages of each inbox as numbers
  computed from their ids and one date (`FoddiOS/mail/notices`,
  `libc/mail/src/notices.rs`), so each message is told once. Who wrote and
  the subject go to the shell over IPC, on Mail's badge, and from there only
  to the screen and to the bell's list, in memory until "Clear all" or a
  restart: not to the disk, not to the log, not to Claude. A click
  opens the message.
- **The registration** with Microsoft is Mail's own
  (`MAIL_OAUTH_MICROSOFT_ID`), for the reason given in ADR-0092, with the
  delegated permissions `Mail.ReadWrite`, `Mail.Send` and `offline_access`.

## Alternatives
- *Showing HTML with the browser's engine*: nicer newsletters, but a larger
  surface for hostile messages. Later, without the network.
- *A copy of the mailbox on the disk*: reading offline and a faster search,
  at the price of private messages in clear on the disk. Waits for
  storage that is encrypted for `FoddiOS/` too (SEC5e): ADR-0112 covers only
  `Users/`.
- *A mail service that always runs, or connections that wait for the server
  (IMAP IDLE)*: messages would show at once, for one more process with the
  passwords and a connection open all day for each account. Every 5 minutes
  is enough for now.
- *Handing the notifications to the shell in a file, as Calendar does with
  its reminders*: subjects and names would be in clear on the disk.
- *Letting the Claude agent read the mailbox*: a message could then give
  orders to an agent with tools. Not done: it would need
  its own decision and notice, also with the rule of A15 (ADR-0100).

## Consequences
- Messages up to 40 MB are read. Attachments up to 18 MB can be sent, about
  2 MB with Microsoft accounts (one Graph request).
- Search is the server's; there is no list of contacts, no signature, no
  rules. A notification can come up to 5 minutes after the message (later
  when the screen was locked), and an account that has to sign in again says
  so only when Mail is opened.
- The boot test talks to stand-ins (`tools/mail_standin.py`), never to a
  real mailbox. The first check against the real services is by hand.
