# Show HN draft

**Title** (under 80 characters):

Show HN: FoddiOS – a from-scratch OS in Rust that diagnoses and repairs itself

**URL:** https://github.com/foddai0/foddios

**Text:**

Hi HN, I'm Valerio. FoddiOS is an x86_64 operating system written from scratch in Rust: a
capability-based microkernel, drivers and servers in user space, and a desktop with a
taskbar, Files, Settings and a small web browser. It boots in QEMU, VirtualBox and on some real
machines, and installs on a disk <add "and updates itself over the air with signed A/B
packages" only if OTA ships in the release>.

The part I care most about: AI is designed into the system instead of added on top. Every
service reports to one event bus and journal; a health service finds incidents (a crash loop,
a memory leak, a full disk); and Claude, through the official API with your own key, explains
them and picks a repair from a fixed catalog of typed actions. You decide per family of
repairs whether it is Off, Ask or Automatic. Claude never runs its own code on the machine,
and you can read every request that was sent on your behalf.

Other things that work today: a firewall that denies inbound by default, TLS 1.3/1.2 written
from the RFCs, USB, NAS shares, mirrored disks, and a Windows subsystem written from
Microsoft's public documentation that runs unmodified Win32 console and GUI test programs so far
(list: <link>). What is
still being built: <list from the release notes: e.g. the Security Center, the home network
map, local models, Chromium and Electron apps on the Windows layer>.

Download the ISO (no sign-up): <release URL>. `make test` boots every image in QEMU, BIOS and
UEFI, and drives the desktop with scripted clicks and screenshot checks; that is how the
project is tested.

MIT licensed. Much of the
code was written with Claude Code working as the project's lead developer; I review and
steer. Happy to answer anything about the design, the testing, or what it is like to build an
OS this way.

_FoddiOS is an independent project, not affiliated with or endorsed by Anthropic. Claude is a
trademark of Anthropic, PBC. Windows is a trademark of Microsoft; FoddiOS is not affiliated with
Microsoft._
