# ADR-0112: Encryption of the user's files

- Status: accepted (2026-12-23)
- Backlog SEC5c. Builds on the password and device key of ADR-0096.

## Context
With a password FoddiOS encrypts the saved keys, but whoever takes the disk
out of the computer can read every document. ADR-0096 left this open. The
password is known only after the shell runs, while many services read
`/disk` before that: the profile, the language, the firewall, the updates.

## Decision

### Each file on its own, in the server of the disk
- `fat` encrypts the contents of the files under `Users/` on `/disk`. The
  rest of the volume stays as it is, so the machine starts as before and the
  lock screen comes from the shell.
- **The user turns it on** in Settings > Accounts, and needs a password for
  it. It is off by default: a forgotten password together with a lost
  recovery code would mean lost documents, and the code has not been audited.
- What FoddiOS's own programs save for the user goes there too
  (`libfoddi::home`): the attachments of Mail in `Downloads`, exported
  calendars in `Calendars` and restored files in `Restored backups`, which
  no backup takes in. Files that an older version put into folders of these
  names at the root of the disk stay there.
- A restore of a whole backup puts what was in the system's own folder
  (`FoddiOS/`: calendars, mail account names, logs) into `FoddiOS/restored`,
  not into the user's folder: there the assistant, other AI programs and
  network shares could read the copies, which they cannot do with the
  originals. These copies are not encrypted, like the originals, and no
  backup takes them in.
- A bit in the file's own directory entry says that it is encrypted (`0x40`
  of byte 12, which FAT reserves; Windows uses other bits of that byte). It
  follows the file when it is renamed or moved.
- The cipher is **XTS-AES-256** (IEEE 1619, NIST SP 800-38E) for each sector
  of 512 bytes, with the sector's number in the volume. It needs no room for
  itself, so a file keeps its size and can be changed in the middle.
  `foddi_crypto::xts` is bit-sliced: no table look-up depends on the key or
  the data. On one core of the machine it was developed on it does about 90 MB
  each second.
- Before the sign-in an encrypted file answers `EACCES` when it is opened.

### The key
- 32 random bytes made when encryption is first turned on, kept in
  `FoddiOS/files-key`, sealed under the device key together with the switch.
  `authd` gives them to `fat` after the first sign-in, over a capability with
  a badge that only `authd` has. `fat` never sees the device key.
- Changing the password does not touch the files. When the password is
  removed, files stay encrypted but open for everyone, since the device key
  is then on the disk; Settings says so and offers to change them back.
- **Losing the key means losing the files**, so `files-key` and `user-keys`
  each have a second copy (`.copy`), repaired in both directions at the next
  start. A key file that does not open is never written over, and no new key
  is made while there is one. Host tests cut the power at every write. When
  a key file is there but neither copy opens, Settings says that files still
  encrypted have to come from a backup, the switch does nothing and new files
  are not encrypted. When both copies are missing, the switch first shows
  off, as if encryption had never been turned on. Turning it on makes `authd`
  ask `fat` whether any file on the volume is encrypted; if so no new key is
  made and Settings says that the key is missing. A new key would hide the
  loss, and changing the files back with it would destroy them.

### Changing the files
- Files that exist are changed in the background, one at a time, in steps of
  256 KiB between the requests of other programs. A copy is written to free
  clusters; one sector write gives the entry the new first cluster and the
  bit; the old clusters are filled with zeros and freed. A power cut leaves
  the file in the old form or in the new one.
- A file that is written, moved or removed meanwhile is started again later.
  One that does not fit into the free space stays as it is, and Settings
  tells how many are left out.
- Turning it off changes every encrypted file of the volume back.

## What this does not protect
Settings says the first four points in short, and that other systems can
damage the files.

- **Names, folders, sizes and dates** can be read, and so can everything
  outside `Users/`: the profile, logs, the calendar and mail data in
  `FoddiOS/` (their passwords, tokens and private addresses are sealed
  apart, ADR-0096), installed programs, virtual machines, folders the user makes elsewhere on the disk
  and the other volumes. A copy of a file placed there is not
  encrypted; one that is moved there stays encrypted.
- **Traces.** Files deleted before, blocks that a flash disk keeps aside and
  clusters left by a power cut can still hold old contents.
- **A computer that is on.** After the first sign-in every program of the
  computer, AI agents included, and the network shares can open the files,
  also while the screen is locked. A restart closes them.
- **Lost password and lost code**: nobody can open the files. The same holds
  when both copies of a key file are lost. Backups (S7) are the remedy; they
  hold the contents under the backup's own passphrase.
- **Changes by somebody who holds the disk.** XTS hides contents, it does not
  authenticate them: an attacker can damage a sector, put back an older
  version of it, or replace the programs of the system itself, which then
  could wait for the password.
- **Other systems and older FoddiOS versions** do not know the bit. They show
  encrypted files as unreadable data and must not write to them.
  Defragmentation by one of them destroys the contents, since the cipher
  depends on the sector. The same
  goes for going back to a version before this one from the start-up menu:
  turn the encryption off first.
- Nobody has audited the code (`SECURITY.md`).

## Alternatives
- **The whole partition** (a block layer below `fat`): hides names and logs
  too. It needs an unlock screen before nearly every service, a new
  start-up order and a conversion of a volume in use with no second copy.
  It can come later, for new installations; the cipher is ready for it.
- **An encrypted image file or a second volume** for the user: a fixed size
  to choose in advance, and files in two places.
- **ChaCha20-Poly1305 for each block**: authenticates, but needs a new nonce
  and a tag for every write, for which FAT32 has no room.
- **On by default with a password**: rejected for now, for the reasons above.

## Consequences
- FoddiFS volumes and other disks are not covered.
- `backupd` already waits for the sign-in (ADR-0096), so its runs see the
  files. A network share answers "access denied" for them before that.
- Defragmentation encrypts a file anew when it moves it, and leaves it alone
  before the sign-in.
- `make test-accounts` puts a random note into the user's folder, turns the
  encryption on, looks for the note in the whole disk image, starts again,
  copies the note in Files after the sign-in, turns the encryption off and
  compares both files with the original.
