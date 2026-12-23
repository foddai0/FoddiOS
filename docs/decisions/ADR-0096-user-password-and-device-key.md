# ADR-0096: The user's account: setup, password and the key of the secrets

- Status: accepted (2026-12-21)
- Milestone M28, backlog SEC5 and WF1. Changes the key store of ADR-0064.

## Context
FoddiOS greeted the user by name, but anyone in front of the machine could
open the desktop. The Claude key was sealed with a device key kept on the
same disk, which ADR-0064 says plainly is no protection against somebody
who holds the disk. The setup asked for the language and the name only, the
keyboard could be chosen only afterwards, and the arrangement of the
screens was lost at every start.

## Decision

### One device key, opened by the password
- One random 32-byte **device key** seals the keys of Claude and the
  other AI services, the backup passphrase and credentials, and the apps'
  secrets. The new
  service `authd` is the only one that reads or writes it. Services that
  seal files with it (`claude-d`, `backupd`) ask `authd` for it over a
  capability with their own badge (`docs/abi/auth.md`).
- **Without a password** the key is in `FoddiOS/device-key`, as before, and
  what ADR-0064 says about that still holds.
- **With a password** the plain file is overwritten with zeros and removed.
  Only `FoddiOS/user-keys` remains, which holds the device key sealed twice
  with ChaCha20-Poly1305 (RFC 8439): once under a key derived from the
  password with Argon2id (RFC 9106; 32 MiB, three passes, a random 16-byte
  salt), once under one derived from the recovery code with HKDF-SHA256.
  The costs are in the file, so later versions can raise them.
- **No password hash is kept.** The password is right when it opens the key.
- The **recovery code** is 128 random bits, shown once as 26 letters and
  digits. Every change of the password makes a new one. Without both, the
  secrets are gone: FoddiOS and its author cannot open them.
- A change writes `user-keys.new`, reads it back, removes the old file and
  renames the new one. `authd` finishes an interrupted change when it
  starts. A host test cuts the power at every write.

The password is 8 to 128 bytes long (at least 8 characters). It is optional:
a computer that nobody else touches does not need one, and nothing is
hidden behind having one.

### Apps' secrets
Apps and services that sign in somewhere can keep their passwords and tokens
with `authd` too (Calendar and Mail do, ADR-0092 and
ADR-0093; Wi-Fi does not use it yet, see
ADR-0097): `FoddiOS/secrets/<app>.bin`, sealed
under a key derived from the device key and the app. The badge of the
capability says which app is asking, so an app reaches its own secrets and
no others.

### The lock screen
- The shell draws it, at the start, from the padlock in the Start menu and
  after some minutes without input (10 unless changed in Settings >
  Accounts, "Never" is a choice; it needs a password).
- The **display server enforces it** (`SCREEN_LOCK`): only the lock's
  surface is shown, every other screen is black, and no other program gets
  keys or the pointer. If the shell ends, the screens stay locked.
- While the screen is locked, Claude cannot open or list windows, and other
  AI programs can use no tool at all (ADR-0101).
- After five wrong passwords there is a pause of 30 seconds, which doubles
  up to five minutes. The count starts again when the machine restarts;
  against somebody with the disk Argon2id is what counts, not the pause.
- The device key stays open to the services after the first sign-in, also
  while the screen is locked: backups and the diagnosis of incidents go on.
  A restart closes it.
- If `authd` does not answer, the shell takes it that there is a password.

### Setup
Full-screen steps with one main action each: language, keyboard and name;
a password ("Not now" goes on without; the step is left out when there is
no disk to keep it on); its recovery code; Claude ("Later" goes on without).
Nothing needs a network card or an account (WF1). The name is saved before
the password step, so a machine turned off half way starts from the lock
screen. If the profile is lost but there is a password, the shell asks for
the password before anything else.

The setup makes `Users/<name>/Desktop` and `Users/<name>/Documents`, the
folders Windows programs already see as `C:\Users\<name>`. Settings saves
the arrangement of the screens in `FoddiOS/screens`; the shell puts it back
at the start, and when screens of the same number and sizes come back.

## What this does not protect
The interface says before the password is set that files are not encrypted by
it; the rest is documented here.

- **Programs that can read the whole disk.** `authd` keeps apps apart by
  their capability, but the file system does not guard `FoddiOS/` from a
  native program that was given the disk. Without a password such a program
  can read the device key, and with it every app's secrets.
- **Files are not encrypted by the password alone.** Whoever holds the disk
  can read documents, the profile and the logs. The files in the user's
  folder can be encrypted since ADR-0112, when the user turns that on.
- **Older copies of the backup secrets.** FoddiOS 1.1.0 kept the backup
  passphrase and the credentials (passwords, keys, cloud sign-in tokens) in
  `FoddiOS/backup/` in plain text; later builds sealed them with a key of
  `backupd`'s own beside them. When `backupd` first gets the device key it
  seals these files again with it and overwrites the old ones. It overwrites
  and removes its old key once both files open with the new one. What the
  next points say about flash disks and old copies holds for these files
  too: a passphrase or token that matters should be replaced if the disk
  leaves the user's hands.
- **Somebody who can change the disk** can delete `user-keys`: FoddiOS then
  starts without a password. The secrets stay closed, since their key is
  gone with the file and its copy (ADR-0112). The same happens when both are
  damaged beyond reading: an unreadable file is not a reason to lock the
  user out of files that are readable on the disk anyway. Files encrypted
  under ADR-0112 are the exception: without both copies nobody can open
  them, and only a backup brings them back.
- **Backups made before this version** can contain the device key and the
  sealed keys. After setting a password, replace the API keys at the
  provider or delete those backups. From this version a backup of the
  disk or of the `FoddiOS` folder leaves them out, even if the plan does
  not say so (`foddi_backup::repo::NEVER`).
- **Changing the password does not change the device key.** An old copy of
  `user-keys` still opens with the old password or the old code.
- **Overwriting is not erasing** on flash disks, which write new data
  elsewhere: a device key saved before there was a password may survive in
  the medium's spare blocks. A key that matters should be replaced at the
  provider if the disk leaves the user's hands.
- Remote sessions, SMB, NFS and the administration page have their own
  passwords and are not closed by the lock screen.
- The code was written from the standards and checked against their test
  vectors, but nobody has audited it (`SECURITY.md`).

## Alternatives
- **A password hash and a separate key**: two things to keep in step, and
  the hash gives an attacker a second target. Opening the key is the check.
- **A key for each service derived from the password**: a change would mean
  sealing everything again, with a power cut possible in the middle.
- **scrypt or PBKDF2**: Argon2id is what RFC 9106 recommends and costs a
  graphics card more. PBKDF2 needs no memory at all. The costs are below the
  RFC's 64 MiB option, so that machines with 256 MiB of memory work, and
  above OWASP's minimum.
- **A TPM**: none of the machines FoddiOS is tested on can be counted on to
  have one. It can become a third way to wrap the key.
- **A mandatory password**: rejected; the user decides.
- **A window that covers the screens** instead of a rule in the display
  server: a window that opens afterwards, a crash or a second screen would
  show what is behind it.

## Consequences
- `claude-d` starts without a key when there is a password and loads it at
  the sign-in; background work with any AI agent waits until then.
- `backupd` waits for the first sign-in too: until then no backup runs. One
  that was due in the meantime runs within a minute of the sign-in. A
  computer that restarts at night and that nobody signs in to makes no
  backups; the Backup page says so before a backup is set up.
- `make test-accounts` goes through it on two screens: the password from the
  setup, the lock after a minute, a wrong password, a wrong recovery code,
  the test key, the password and the backup passphrase not readable anywhere
  in the disk image, a scheduled backup that waits for the sign-in.
