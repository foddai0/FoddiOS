# FoddiOS

![The FoddiOS desktop](docs/screenshots/desktop.png)

**[Watch the 1.0.0 demo video](docs/media/foddios-1.0.0-demo.mp4)** (1 min 48 s, also attached to the [latest release](https://github.com/foddai0/foddios/releases/latest)).

> I'm Valerio, a product designer with no background in writing code. FoddiOS is
> my free-time project: an operating system built from scratch together with
> Claude, to learn how an OS really works and what it becomes when AI is part of
> it from the start. I used to spend my days looking at pixels in Figma; now I
> spend more time writing what I want. I'd like an operating system that works
> the same way: less interface, more writing. You say what you need, it does it.

The project website, with the roadmap and progress, is at
[foddios.valeriofoddai.com](https://foddios.valeriofoddai.com) (in Italian for now).

## What it is

FoddiOS is an operating system written from scratch in Rust: a microkernel for
x86_64 with its own drivers, file system, network stack, TLS, desktop and apps.
It boots from an ISO in QEMU or VirtualBox. An AI assistant is part of the
system: it answers, searches the web and works with your files and apps, and it
can watch over the system's health and security. You choose the model behind it.
Today it works with Anthropic's Claude models through your own API key; models
that run locally on your own machine are in development. The interface is in
English and Italian.

The code is written by Claude through Claude Code. Every feature is asked for,
directed and tested by me.

| Files | A Windows program (Win32, built with MinGW) |
|---|---|
| ![Files](docs/screenshots/files.png) | ![A Windows program](docs/screenshots/windows-program.png) |
| **Web browser** | **Task Manager** |
| ![Browser](docs/screenshots/browser.png) | ![Task Manager](docs/screenshots/task-manager.png) |
| **Calendar** | **Quick panel** |
| ![Calendar](docs/screenshots/calendar.png) | ![Quick panel](docs/screenshots/quick-panel.png) |
| **Signed automatic updates** | |
| ![Updates](docs/screenshots/updates.png) | |

The screenshots show FoddiOS 1.3.0 (the browser and the Windows program:
1.0.0) with its default look, the Maestrale theme in dark mode. The files,
events, songs and cover art in them are made up.

### Themes

Settings > Appearance switches between light and dark mode and three colour
themes (Orange, Maestrale, Violet), built on design tokens and checked for
WCAG AA contrast.

| Dark mode | Light mode |
|---|---|
| ![Maestrale theme, dark mode](docs/screenshots/appearance-dark.png) | ![Maestrale theme, light mode](docs/screenshots/appearance-light.png) |

## Download

From 1.0.0 every release has a ready-to-boot ISO, with its version in the file name and
its SHA-256 sum next to it:
**[latest release](https://github.com/foddai0/foddios/releases/latest)** ·
[all releases](https://github.com/foddai0/foddios/releases).

```sh
sha256sum -c foddios-X.Y.Z-x86_64.iso.sha256
qemu-system-x86_64 -M q35 -m 1G -cdrom foddios-X.Y.Z-x86_64.iso
```

In VirtualBox: a new VM of type "Other/Unknown (64-bit)" with 1 GB of memory
and the ISO as its optical drive; see [docs/BUILDING.md](docs/BUILDING.md).
Try it in a virtual machine, not on a computer you care about.

The installer can erase a whole disk or use the free space next to another
system (GUID partition table, at least 1 GiB free; see
[ADR-0098](docs/decisions/ADR-0098-install-next-to-another-system.md)). The
second way has been tried on virtual disks only: back up your files first.

Secure Boot must be off. Turning it off lowers the protection of the other
system too, and can make Windows ask for the BitLocker recovery key: have the
key at hand before you change it.

## Build it

```sh
make iso    # build/foddios.iso
make run    # boot it in QEMU
make test   # headless boot test (BIOS + UEFI)
```

What a computer needs to run FoddiOS is in [docs/REQUIREMENTS.md](docs/REQUIREMENTS.md). Build requirements and VirtualBox notes are in [docs/BUILDING.md](docs/BUILDING.md);
publishing updates is in [docs/RELEASING.md](docs/RELEASING.md).

## Where it's going

[Vision](VISION.md) · [Architecture](ARCHITECTURE.md) · [Roadmap](ROADMAP.md) ·
[Status](docs/STATUS.md) · [Changelog](CHANGELOG.md)

## Open source

FoddiOS is open source and anyone who wants to take part is welcome: try it,
open an issue, suggest an idea or send a pull request. See
[CONTRIBUTING.md](CONTRIBUTING.md).

## Privacy

FoddiOS has no telemetry. By itself it only asks an internet time server for
the time, about once an hour: Cloudflare's time.cloudflare.com by default, or
Google's time.google.com if that does not answer. Like any connection, this
shows the server your IP address (see Cloudflare's
[privacy policy](https://www.cloudflare.com/privacypolicy/) and Google's
[privacy policy](https://policies.google.com/privacy)). You can pick another
server or turn this off in Settings > Date & time. When you
connect Claude, what you write to it, and the files and folders Claude reads
for you, are sent to Anthropic with your own API key and handled under your
agreement with Anthropic and its [privacy policy](https://www.anthropic.com/legal/privacy).
So is the system information Claude looks at for you (window titles, events,
health, security, network devices, backups, Windows programs' missing
functions) and the names of your music (songs, artists, playlists). If you turn on "An AI agent
explains problems and fixes", Claude also gets each incident with the health
report and recent warnings, and for each automatic fix its kind, what was done
and the name of the program it ended; if you turn on "Plan with an AI agent",
the disk report at each run. You can give these tasks to another agent.
The model of the chat, Claude Opus 5.6, requires Anthropic to keep requests and
answers for 30 days, longer if its safety systems flag them.
When Claude searches the web for you, the search is run by Anthropic and its
search partners.
If you set up backups to a cloud account (Dropbox, Google Drive or OneDrive,
in builds that offer them) or to another server, FoddiOS sends the encrypted
backup files straight there. Whoever runs it sees your internet address, your
account, the size of the backups and when they change, under their own privacy
policy. None of it goes to the FoddiOS project; the provider may show whoever
registered the app overall usage figures.
If you add another AI service in Settings > AI agents > Agents and tasks and
give it a task, what that task sends goes to that service: for the chat your
messages and the files, folders, window titles and system information
(events, health, security, network devices, backups, Windows programs'
missing functions) and the names of your music (songs, artists, playlists)
the assistant reads for
you; for a diagnosis the incident with the health report and recent warnings;
for the explanation of an automatic fix its kind and the name of the program
it ended; for the storage optimization the disk report. It goes with your own
key for it and under its terms and privacy policy, not
Anthropic's. Before the agent is saved, Settings says where the requests go:
for OpenAI and Kimi (Moonshot AI) the company and what its terms say, as read
on the date shown; for any other host, that FoddiOS does not know who runs it.
An agent written into `FoddiOS/agents.conf` by hand gets no such notice.
An agent can also be a model on this computer (see Models): what that model is
asked stays on the computer. If it cannot answer a task of the system, such as
a diagnosis, and the task has other agents after it, the task goes on to the
next one, under that agent's notice; a chat question is never passed on. The
assistant can also ask a model on this computer to work on a file: the file is
read on the computer only, but the model's answer, which may repeat parts of
the file, goes to the assistant you are talking to.
If you turn on the weekly security review (off by default), once a week the
agent of that task gets the Security Center's report, the health report and
recent warnings, without your name, your personal paths or the map of your
network. Claude gets it as a message batch, which Anthropic keeps for up to 29
days unless it is deleted: FoddiOS deletes it after reading the answer and
tries again if that fails, but it cannot if you disconnect Claude first.
FoddiOS does not send your name or settings anywhere by itself. Your name is
also the name of your folder in `Users`, so the assistant you chose for the
chat (Claude or another AI service) sees it when it lists or opens files
there, and backups include it, encrypted. If you set a password, the keys of
Claude and other AI services, the sign-ins of Calendar and Mail, the backup
passphrase and the passwords, keys and sign-in tokens of backup destinations,
cloud accounts included, are encrypted with it on the disk. After a restart
scheduled backups, and the AI work FoddiOS does in the background, then wait
until you have signed in. Without a password, whoever has the disk can read
all of these and open your backups.
The password alone does not encrypt your files. You can turn that on in
Settings > Accounts for the files in your folder in `Users`; it is off by
default. The attachments you save, the calendars you export and restored
backups go into that folder too. The names, sizes and dates of these files stay
readable, and so do the files outside `Users`, such as calendar events, the
names and addresses of your mail accounts and the logs. So do the copies of
such data from a restored backup, in `FoddiOS/restored`. Files restored with
version 1.1.0 or earlier are outside it too, in `Restored backups` at the root
of the disk. From the sign-in until the next restart, every program, AI agents
and network shares included, can open the encrypted files, also while the
screen is locked. If you lose both the password and the recovery code, the
encrypted files are lost, so keep a backup. If you remove the password, whoever
has the disk can open them. Older FoddiOS versions and other systems cannot
open them and can damage them.
FoddiOS keeps a local record of how many tokens each AI feature used
(Mail's questions count as chat) and
their estimated cost (`FoddiOS/ai-usage.txt`, 62 days); it holds no content
and no key and is never sent anywhere.
To look for updates, an installed FoddiOS downloads a small signed file from
the project's GitHub Releases (github.com, which redirects to GitHub's storage
server release-assets.githubusercontent.com) when it starts and then every six
hours, and then the signed system and bundled-app packages it lists when they
are newer. It sends no data about you or your computer: each request carries only
the file name and the program name "FoddiOS". Like any connection, it shows
GitHub (GitHub, Inc., a Microsoft company in the US) your IP address, handled
under the [GitHub Privacy Statement](https://docs.github.com/en/site-policy/privacy-policies/github-general-privacy-statement).
The live system from the ISO does not check. A different update server can be
set in `/system/foddios/server`, checks are turned off by writing `off` there,
and an image built with `make UPDATE_URL=` never checks. If you turn on network
discovery (Settings > Network > Devices), FoddiOS asks the devices of your own
private network who they are and which common ports they open; the names they
give and the ones you choose stay on this computer, unless you ask an AI agent
about your network or security, or back up the `FoddiOS` folder to another
place, and turning discovery off deletes the map. The Security Center also
downloads CISA's public catalog of known exploited vulnerabilities once a day
and searches the NVD for the makers and programs of your devices: only those
names are sent, never your devices' own names or addresses; like any web request,
CISA's and NIST's servers (US government) see your internet address. This
product uses the NVD API but is not endorsed or certified by the NVD.
On a PC with a supported NVIDIA card, the driver contacts gitlab.com only
when you ask to see NVIDIA's firmware licence, and downloads the firmware
(up to about 64 MB, from the linux-firmware project) only after you accept
it; gitlab.com (run by GitLab Inc., a US company, under its own privacy
statement) sees your internet address. You start this from Settings >
About > Graphics card.
The Weather app sends Open-Meteo.com only the names you search for, the
places you save or open, and the area of the map you are looking at (as
coordinates rounded to about a kilometre); it never looks up where you are. Open-Meteo sees your internet address and, by its own
policy, keeps request logs for up to 90 days.
The Calendar app contacts only the calendar servers you add, over an
encrypted connection, when it opens, every 15 minutes while it is open and
when you change an event there: your account's service (for Microsoft
accounts login.microsoftonline.com and graph.microsoft.com, for iCloud
Apple's CalDAV servers) gets your sign-in, the events you add, change or
delete and your internet address, under its own privacy policy
([Microsoft](https://www.microsoft.com/en-us/privacy/privacystatement),
[Apple](https://www.apple.com/legal/privacy/en-ww/)). The site of a published
calendar (for example Google's) gets the calendar's address and your internet
address. FoddiOS sends your calendars to nobody else, except inside your own
encrypted backups if you set them up. A calendar you export and an attachment
you save (to `Calendars` and `Downloads` in your folder in `Users`) are
ordinary files: the assistant can read them when it works for you, and so can
another AI program if you allow it that folder. Through FoddiOS's tools neither
can open your mailboxes or the calendars kept in the `FoddiOS` folder. When you
restore a backup, the copies of what was in that folder (calendars, the names
and addresses of your mail accounts, logs) go to `FoddiOS/restored`, where the
same holds; delete them when you no longer need them. What you export and save
is encrypted only if you encrypt the files in your folder; the calendars in the
`FoddiOS` folder are never encrypted, since it is outside yours. Passwords,
sign-in tokens and the private addresses of published calendars are kept there
encrypted, so that you stay signed in, until you remove the account in the app.
If you have not set a FoddiOS password, the
key that opens them is on the same disk: whoever takes the disk, or a
program that can read all of it, could read them. Disconnecting a Microsoft account here does
not withdraw the permission at Microsoft: do that at
[account.live.com](https://account.live.com/consent/Manage) or, for a work
account, [myapps.microsoft.com](https://myapps.microsoft.com).
The Mail app contacts only the mail services you add, over an encrypted
connection, when it opens, every 5 minutes while it is open and when you
use it. If you say yes when Mail asks whether to tell you about new mail,
FoddiOS also looks for it every 5 minutes while Mail is closed, except while
the screen is locked, and shows on the desktop who wrote and the subject. The
list under the bell keeps the last notifications in memory, not on the disk,
until you clear it or restart. You can turn this off in Mail, under the
folders. The mail services are, for Microsoft accounts,
login.microsoftonline.com and graph.microsoft.com; for Gmail, iCloud, Yahoo, Fastmail and Libero their
published IMAP and SMTP servers (listed in
[outbound-hosts.txt](tools/respect/outbound-hosts.txt)); for the others the
servers you confirm when you add the account. Your service gets your
sign-in, what you write and search for, the changes you make to your messages
and your internet address, under its own privacy policy. It delivers what you
send to the receivers, and may add your internet address to the message.
FoddiOS loads nothing from the internet that a message points to and answers
no read receipts. Messages are not written to your disk, except the
attachments you save and the events you make out of a message, which Calendar
keeps there. Your accounts' names, addresses and servers are kept on the disk,
not encrypted, and so are, for the notifications, numbers computed from the
newest messages' ids and the date of the newest one; passwords and sign-in tokens are kept as Calendar's are. If you
choose "Ask Claude" to make an event out of a message, and only then, the
subject, the date and the text of that one message (up to its first 6,000
bytes) are sent to Anthropic, a US company, also when you chose another agent
for the chat, with your API key, under your
agreement with Anthropic and its privacy policy. They can hold personal data
of the person who wrote the message and of others: do not send messages you
may not share, such as confidential ones from work. "Ask Claude"
is not offered for messages of Microsoft accounts. The permission of a
Microsoft account is withdrawn as for Calendar.
If you download a model in the Local models app, FoddiOS fetches it from the
publisher's repository on Hugging Face (huggingface.co, a US company, and its
storage servers). Like any web request, Hugging Face sees your internet
address and which model files you download, under its
[privacy policy](https://huggingface.co/privacy). Nothing else is sent: no
account, no key, only the request for the file. What you write to a local
model never leaves your computer. The Models app can also let other programs on
this computer ask the models (off by default): the address, 127.0.0.1:11435,
cannot be reached from the network and FoddiOS keeps no record of what is asked,
but any program running on the computer may use it while it is on.

A Windows program can record from the microphone only after you allow it. The
taskbar shows a red microphone while anything records, and Settings > System >
Sound takes the permission back or turns the microphone off for every program.
FoddiOS itself does not send recordings anywhere, but a program you allow can
also use the network, and what it does with a recording is up to that program.

You can let other AI programs on this computer use FoddiOS's tools through the
Model Context Protocol (Settings > AI agents > Other AI programs, off by
default, at 127.0.0.1:11436, which cannot be reached from the network). Each
program needs its own access key and gets only what you allow: the state of the
computer and of your network's devices, the files in the folders you choose,
the titles of the open windows. These limits hold for what it asks FoddiOS
through this protocol: a program that runs on this computer can also open files
by itself, like any other program, so install only programs you trust. If those folders are in `Users`, it also sees
your name, which is the name of your folder there. FoddiOS does not know who
makes such a program or where it sends what it receives; many send it to a service on the internet, under their own terms.
Every change waits for your answer, and before you sign in or while the screen
is locked these tools neither read nor change anything. The actions they run or ask you to allow, and
their attempts to leave those folders, are recorded in
`FoddiOS/claude-activity.log`.

## Security

FoddiOS contains its own, unaudited implementations of cryptography (TLS,
AES, ChaCha20, X25519, P-256, Ed25519 and others, and the WPA2 and WPA3
sign-in, although no Wi-Fi card is supported yet), and the encryption of
its backups is experimental and unaudited too. So are the user password
(Argon2id), the store it protects and the encryption of your files. The cryptography offered to
Windows programs (bcrypt, CryptoAPI, crypt32, DPAPI) runs on the same code;
DPAPI's key is stored unencrypted in the user's registry hive and its data cannot
be exchanged with Windows. Do not rely on them to
protect real data. Remote administration (the web panel) and file sharing
(SMB, NFS) are off until you turn them on in Settings > System. Please report vulnerabilities privately, as described in
[SECURITY.md](SECURITY.md).

The source code, including the cryptography, is publicly available.
Publicly available open-source encryption is generally excluded from EU
dual-use export controls (Regulation (EU) 2021/821) and is not subject to the
US Export Administration Regulations (15 CFR 742.15(b); FoddiOS uses only
standard, published algorithms, so no notification under 742.15(b)(2) is
needed). Check your own
country's rules before redistributing it. NVIDIA's firmware, which the
NVIDIA driver downloads with your agreement, is not part of FoddiOS and
comes under NVIDIA's own licence and export terms.

## Trademarks

FoddiOS is an independent project. It is not affiliated with, endorsed or
sponsored by Anthropic, PBC, Microsoft Corporation, Google LLC, Spotify AB,
NVIDIA Corporation, OpenAI or Moonshot AI (the last two are AI services
Settings can add as agents). Claude
and Anthropic are trademarks of Anthropic, PBC. Windows,
BitLocker, Direct3D, Direct2D, DirectWrite, Microsoft Edge and Visual Studio
are trademarks of the Microsoft group of companies. Google Chrome is a
trademark of Google LLC. Spotify is a trademark of Spotify AB. Dell and
PowerEdge are trademarks of Dell Inc. or its subsidiaries; Broadcom and
NetXtreme are trademarks of Broadcom Inc. Wi-Fi, WPA2 and WPA3 are
trademarks of the Wi-Fi Alliance. Intel and AMD are trademarks of their
owners. Linux is the
registered trademark of Linus Torvalds in the U.S. and other countries. NVIDIA, GeForce and RTX are trademarks of
NVIDIA Corporation. Docker and Docker Hub are trademarks or registered
trademarks of Docker, Inc. in the United States and/or other countries.
GitHub is a trademark of GitHub, Inc. GitLab is a trademark of GitLab Inc.
Qwen is a trademark of Alibaba Cloud; Hugging Face and SmolLM are trademarks
of Hugging Face, Inc. OpenAI is a trademark of OpenAI; Kimi and Moonshot AI
are trademarks of their owners. FoddiOS is not affiliated with or endorsed by
them. Other names are trademarks of their owners and are used
only to describe compatibility.
Names of storage services (for example Dropbox, Google Drive, OneDrive, MEGA,
Amazon S3, Backblaze, Wasabi, MinIO, Nextcloud) are trademarks of their owners; FoddiOS is not affiliated with or
endorsed by them and uses them only to name the services it can connect to.
Dropbox is a trademark of Dropbox, Inc. Google Drive is a trademark of Google
LLC. Google Chrome and Chromium are trademarks of Google LLC;
Spotify is a trademark of Spotify AB; Microsoft Edge and Visual Studio are
trademarks of the Microsoft group of companies. OneDrive is a trademark of the Microsoft group of companies.
Model Context Protocol (MCP) is a project of LF Projects, LLC; FoddiOS
implements its public specification and is not affiliated with, endorsed or
certified by it.

Outlook and Microsoft 365 are trademarks of the Microsoft group of companies.
Apple and iCloud are trademarks of Apple Inc. Google Calendar and Gmail are
trademarks of Google LLC. Fastmail, Libero, Nextcloud and Yahoo are trademarks
of their owners. FoddiOS is not affiliated with or endorsed by them and names
them only to say which calendars and mailboxes it can connect to.

## Disclaimer

FoddiOS is an experimental learning project. The code can and will have bugs,
it may lose data, and it is not meant for computers or disks you care about.
It is provided "as is", without warranty of any kind, and I take no
responsibility for any damage or loss that comes from using it.

## License

[MIT](LICENSE). Third-party components (bootloader, fonts, icons) keep their own
licenses, listed in [docs/THIRD_PARTY.md](docs/THIRD_PARTY.md); every ISO and
update package carries their notices in `NOTICES.txt`.
