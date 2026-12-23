# ADR-0042: Privacy of what Claude sees from the system

- Status: accepted
- Date: 2026-12-17

## Context
Since the A track, FoddiOS sends system data to Claude (through the Anthropic API with the user's
own key): incident diagnoses (ADR-0034) and the results of the system tools `system_events`,
`system_health`, `security_status`, `network_devices` and `name_device`. These can contain the
MAC addresses of other people's devices on the home network, the user's name (the journal records
the sign-in) and the paths of the user's files. A legal review of the A1–A5 work asked that this
data be reduced before it leaves the computer, and that the consent texts say what is sent.

## Decision
- `foddi_events::redact` (host-tested) rewrites text before it goes to Claude:
  - MAC addresses keep their first three bytes (the maker's OUI, which tells Claude what kind of
    device it is) and lose the rest: `52:55:0a:xx:xx:xx`;
  - the user's name, read from the shell's profile (`FoddiOS/profile`, `name=`), becomes `<user>`;
  - quoted paths outside the `FoddiOS` folder (`'Downloads/fattura.pdf.exe'`) become
    `'<path removed>'`; FoddiOS's own files (quarantine, reports) stay, so Claude can point to them.
  - (2026-12-20, backlog LEG11) paths in double quotes and quoted Windows paths
    (`"C:\a b\x.pdf"`, `'C:\xnote.txt'`) the same way, and unquoted paths on the user's volumes
    (`/disk/...`, `/usb/...`, `/vol2/...`) or Windows drives (`C:\...`, `C:/...`) that do not
    follow a letter, digit or `/`, become `<path removed>`. Since names hold spaces, an unquoted
    path ends only at a line end, a quote, a closing bracket, `,` `;` `|` `>`, or ` (` or `: `
    (so some text after it may go too). The bare roots and `FoddiOS/` under them stay, unless the
    path holds `..`.
  - (2026-12-20, backlog LEG12) network paths (`\\host\share\x`) like drive paths; and in a
    line from the file-sharing and remote-access servers (smbd, nfsd, remoted, webadmin), every
    quoted text becomes `'<name removed>'` (or `'<path removed>'`), an unclosed quote takes the
    rest of the line with it, and every IPv4 or IPv6 address becomes `<address>`, since file,
    share, account and machine names and client addresses there may belong to other people in
    the household. Addresses in other lines (the Security Center's network map) stay when the
    user asks a question, because the answer needs them; a diagnosis, which is sent without
    asking, loses every IPv4 and IPv6 address (2026-12-21, `redact_addresses`). A quote closes only where no letter or digit follows it, so a name
    with an apostrophe (`'Mario's notes.pdf'`) goes whole, and a quote right after a letter
    (`it's`) opens nothing. Not covered, since nothing logs them today: `//host/share`, `smb://`
    and `file://` addresses, and volume roots in capitals (`/DISK/`).
  - (2026-12-23, backlog LEG16) an apostrophe before a space no longer ends a quoted file
    name: in a quoted path (a slash or backslash before that last quote) or a file-sharing line the name ends at the last quote of the same kind on
    the line that follows text and is not followed by a letter or digit, unless a quote after a
    space (the opening of another name) comes first. So `'Downloads/Mario' notes.pdf'` goes
    whole, and two names on one line stay two. A line with such a name and a later quote may
    lose a little more text than the name; that errs on the side of privacy.
- claude-d applies it to the results of the system tools above and to the whole diagnosis
  question. Every quoted name in the
  Security Center's lines goes too (2026-12-21): it is a file, also when it has no folder. Files the user asks Claude to read (`read_file`, `list_folder`) are not changed: the
  user chose to show them.
- Consent texts: the diagnosis switch says the data goes to Anthropic with the user's key and that
  other devices' addresses are removed; the discovery switch says to scan only networks the user
  owns or may scan, what goes to CISA and the NVD, and that Claude sees the devices with their names,
  groups and addresses when asked about the network or security.
- The Security Center's probes check again that each device is on a private network
  (`foddi_lan::private`) before connecting, besides netd sweeping only its own /24.
- When the NVD feed arrives (A4 step 4), the Security Center shows "This product uses the NVD API
  but is not endorsed or certified by the NVD.", as the NVD's terms of use ask.

## Consequences
- Claude can no longer name a device by its full MAC address from the tool results; it uses the IP
  address (`name_device` accepts both).
- The desktop test's stand-in API refuses tool results that contain the test user's name or a whole
  MAC address, and the diagnosis stand-in refuses a question with a whole MAC address.
