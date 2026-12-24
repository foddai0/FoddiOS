# `authd`: the user's password and the key of the secrets

Design in ADR-0096. The client side is `libfoddi::auth`. A caller's badge
says what it may ask; everything else is refused with `EPERM` and logged.

| Badge | Who | May ask |
|---|---|---|
| 0 | the shell | status, sign-in, set, change, remove, recover |
| 1 | Settings | status, set, change, remove, encryption of the files |
| 2, 3 | `claude-d`, `backupd` | the device key, watch |
| bit 62 and a hash of the program's name | an app or service (`auth::app_badge("mail")`) | its own secrets, watch |

Text and secrets travel in a memory object of 16 KiB that the caller passes
with the request. `authd` zeroes it before it answers, except for the
answer. `data[0]` is the length of the first part and `data[1]` of the
second, which follows it. The reply's label is 0 or a negative error code.

| Label | Name | Parts | Reply |
|---|---|---|---|
| 1 | `AUTH_STATUS` | – | `data[0]` bit 0 there is a password, bit 1 the device key is open; `data[1]` how long sign-in is still paused (ms); `data[2]` 1 when there is a disk to keep a password on; `data[3]` (known after the sign-in) bit 0 the user's files are encrypted, bit 1 their key does not open, or `AUTH_ENCRYPT_FILES` found since the start that it is missing |
| 2 | `AUTH_SIGN_IN` | password | `EACCES` wrong (`data[1]` the pause it brought, ms), `EBUSY` paused (`data[1]`) |
| 3 | `AUTH_SET` | password there is (empty without one), new password | the new recovery code, `data[1]` its length |
| 4 | `AUTH_REMOVE` | password | |
| 5 | `AUTH_RECOVER` | recovery code, new password | the new recovery code; also signs in |
| 6 | `AUTH_KEY` | – | `data[0..4]` the device key; `EAGAIN` before the first sign-in |
| 7 | `AUTH_WATCH` | `cap` a notification, `data[0]` bits | signals the bits at the sign-in that opens the device key; `data[0]` 1 if it is open already. One for each badge |
| 8 | `AUTH_ENCRYPT_FILES` | `data[0]` 1 on, 0 off; no object | `ENOENT` on without a password, `EAGAIN` before the sign-in, `EACCES` when the files' key does not open, or is missing while there are encrypted files (ADR-0112) |
| 16 | `SECRET_PUT` | name (at most 64 bytes), value (at most 8 KiB) | `ENOSPC` past 32 secrets |
| 17 | `SECRET_GET` | name | the value, `data[1]` its length; `ENOENT` |
| 18 | `SECRET_DELETE` | name | `ENOENT` |

The calls on secrets answer `EAGAIN` before the first sign-in; without a
disk nothing is kept and they answer `ENODEV`. A bundled app gets the capability as its last one: at handle 3, after the
display server, `netd` and `vfs`, when its `app.txt` says
`service accounts`, at handle 5 with `service mail`.

## Files

All in `FoddiOS/` on the disk; numbers are little endian.

- `device-key`: the 32 bytes of the key, only while there is no password.
- `user-keys`: `FUK1`, then memory (KiB), passes and lanes of Argon2id as
  32-bit numbers, then two copies of the key, the password's and the
  recovery code's: salt (16 bytes), sealed key (32), tag (16). The header
  and which copy it is are authenticated.
- `user-keys.copy`: a second copy, used when the first is damaged.
- `files-key` and `files-key.copy`: the key of the encrypted files
  (ADR-0112): `FFK1`, nonce (12), the sealed key (32) and switch (1, 1 for
  on), tag (16).
- `secrets/<16 hex digits>.bin`: `FVS1`, then for each secret the length of
  the name (1 byte) and of the value (2 bytes), nonce (12), the sealed name
  and value, tag (16).
- `lock`: `after=<minutes>` without input before the screens lock, 0 for
  never. Written by Settings, read by the shell.
- `screens`: the arrangement of the screens (`libfoddi::screens`).
