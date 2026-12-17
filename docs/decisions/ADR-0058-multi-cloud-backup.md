# ADR-0058: System backups to any storage, with redundancy

- Status: accepted (2026-12-17; milestone S7, asked by Valerio)

## Context
Valerio wants a backup of the whole system that does not tie the user to one vendor's cloud: Windows pushes OneDrive, Android Google Drive, macOS iCloud. In FoddiOS each user picks where their system and files go (Dropbox, MEGA, Google Drive, OneDrive, an S3 bucket, a NAS, a USB disk...) and can keep more than one copy: a first destination and one or more others that hold the same backup for redundancy.

What a backup must give, whatever the destination:
- the provider sees only encrypted data: file names, sizes of single files and contents stay private, with a key only the user holds;
- a second run stores only what changed, and many versions (snapshots) can be kept;
- any destination alone is enough to restore;
- every destination is reached through the provider's official, public interface, with the user's own account.

## Decision

### A repository format of our own, the same on every destination
Written from scratch in the host-tested crate `libc/backup` (`foddi-backup`). Content-defined chunking and content-addressed, encrypted packs are well-known techniques (the FastCDC paper by Xia et al., 2016; the designs of deduplicating backup tools); no code of other projects is used.

- **The store is a flat set of immutable named objects.** A destination only needs five operations: put, get (whole or a byte range), list a prefix, delete, and a `config` object that is never rewritten. Everything else is built on top, so the same code runs on a folder, WebDAV, S3 and the cloud APIs. Names:
  - `config` — repository id, format version, chunker parameters (not secret);
  - `keys/<id>` — the master key, wrapped (below);
  - `data/<xx>/<id>` — packs of encrypted chunks and trees, about 16 MiB each;
  - `index/<id>` — which pack holds which blob;
  - `snapshots/<id>` — one per backup run.
  Each id is the SHA-256 of the stored object, so a copy can be checked against its name.
- **Chunking.** Files are cut at content-defined boundaries (gear rolling hash with the two masks of "normalized chunking", 512 KiB to 8 MiB, about 1 MiB on average), so an insertion in a big file changes only the chunks around it. The gear table is drawn from the repository's own secret key, so chunk boundaries do not reveal known contents.
- **Deduplication.** A chunk's id is HMAC-SHA256 with a key of the repository over its plain bytes; a chunk already in the index is not stored again. The keyed id means the provider cannot test whether the user has a given file.
- **Encryption.** A random 32-byte master secret; HKDF-SHA256 derives the encryption, id and chunker keys from it. Every blob is sealed with ChaCha20-Poly1305 (RFC 8439) under a key of its own, derived with HKDF from the encryption key and a random 32-byte salt stored with the blob; the nonce is then never reused. The blob's kind and id are additional data, so blobs cannot be swapped. Pack headers, indexes, trees and snapshots are encrypted the same way.
- **Keys.** `keys/<id>` holds the master secret wrapped with a key from the user's passphrase (PBKDF2-HMAC-SHA256, 600,000 iterations, random salt; the iteration count is in the file so it can grow). A second key file is made from a random **recovery code** of 26 Base32 characters, shown once (also as a QR code) for the user to write down. Either unlocks the repository; FoddiOS never sends either anywhere. Without both the data cannot be recovered, by design, and the setup says so.
- **Trees and snapshots.** A directory is a tree blob: per entry name, kind, size, modification time and either the chunk ids (files) or the subtree id (folders). Identical folders are stored once. A snapshot records the time, the machine name, the backed-up paths and the root tree. A new run reuses the chunk list of a file whose size and time match the previous snapshot without reading it.
- **Retention.** "Keep the last N, and one per day, week and month for N days, weeks, months" (weeks start on Monday). `prune` forgets the other snapshots and deletes packs that nothing uses any more, then rewrites the indexes.
- **Verification.** `check` reads every index and snapshot and makes sure every blob they name is in a pack that exists; `check --read-data` downloads the packs and verifies their hashes and tags.

### Several destinations: one primary, any number of replicas
- A **backup plan** lists sources (by default the data disk with the user's files and settings in `FoddiOS/`; the system image itself is not copied because it is restored from the ISO or an update, ADR-0018), exclusions, a schedule, the retention and the destinations in order: the first is the **primary**, the others are **replicas**.
- All destinations of a plan are the same repository (same id and keys). A run writes the snapshot to the primary, then **replicates**: it lists each replica and copies the objects it lacks (keys, packs, indexes, snapshots, in that order, then the config). Because objects are immutable and named by their hash, copying is safe to stop and restart, and a replica is a complete repository on its own.
- **Failover.** If the primary cannot be reached, the run writes to the first replica that can. Every run first pulls into the destination it writes to whatever the other reachable ones have that it lacks (a snapshot written while it was away), then backs up and prunes that one destination only, and finally **mirrors** it to the others (copies what they lack, deletes what it no longer has). Only one destination is pruned per run, so the copies never diverge; a replica that was away comes back in line at the next run, and an old snapshot it brings back is pruned again by the policy.
- Each destination shows its own state in Settings: last successful copy, size, and an error if it is behind.

### Destinations
In order of implementation; each is a small module behind the store interface, written from the provider's public documentation:
1. **A folder on a FoddiOS volume**: a USB disk, a second disk or a mirror (through vfs; storaged's volumes, ADR-0024/0026).
2. **WebDAV** (RFC 4918) over HTTPS: Nextcloud, ownCloud, many NAS boxes (Synology, QNAP), Infomaniak kDrive, pCloud... Basic or app-password authentication.
3. **S3-compatible object storage** with Signature Version 4: Amazon S3, MEGA S4, Backblaze B2, Cloudflare R2, Wasabi, MinIO on a home NAS. Access key and secret typed by the user.
4. **SMB** shares on another machine (client side of `libc/smb`, which already speaks SMB 2/3 for the server).
5. **Dropbox** (API v2, app folder), **Google Drive** (API v3, `drive.file` scope: the app sees only the files it made), **OneDrive** (Microsoft Graph, app folder), signed in with OAuth 2.0: the device authorization grant (RFC 8628) where the provider offers it (Google, Microsoft) and the authorization code with PKCE (RFC 7636) shown as a code to paste otherwise (Dropbox). These are public clients: no client secret exists, and **no OAuth client id, secret or token is ever committed**; client ids are registered by the maintainer and set at build time (`BACKUP_OAUTH_*` in the Makefile), so a build without them simply hides these destinations.
6. **MEGA** through MEGA S4 (S3-compatible, item 3); MEGA's own cloud drive protocol is only published as its SDK, so it waits until MEGA documents a public API.
Credentials (passwords, access keys, refresh tokens) stay on the machine in `FoddiOS/backup/` and are never part of a backup.

### Where it runs
A service `backupd` holds the plans and credentials, runs the schedule and talks to destinations through netd and `foddi-tls`. Settings gets a **Backup** page: destinations with a sign-in or address form each, the passphrase and recovery code, the schedule, "Back up now", the history of snapshots, restoring a whole snapshot or single files to a chosen folder. Claude can report the backup state (read-only tool, ADR-0012); starting a restore over existing files asks first.

## Steps
1. `foddi-backup`: chunker, keys, blob encryption, packs, indexes, trees, snapshots, backup, restore, replication, retention and prune, check; host tests with an in-memory store and a folder store (this ADR).
2. `backupd` with the folder destination, the Backup page in Settings, a boot test that backs up the test disk to a USB image, changes a file, backs up again, restores the first snapshot and compares.
3. WebDAV and S3 (SigV4) destinations, tested against stand-in servers in `tools/nethelper.py`; the boot test replicates to both and restores from a replica after the primary is removed.
4. SMB client destination.
5. OAuth destinations (Dropbox, Google Drive, OneDrive) with stand-in servers in the tests; real sign-in once Valerio registers the apps.
6. Schedule, notifications of failed runs (ADR-0044), Claude's tool.

## Alternatives
- *Using one provider's sync client (OneDrive-style)*: exactly the lock-in Valerio wants to avoid, and a sync is not a backup (a deleted file is deleted everywhere).
- *Plain file copies on each destination*: no history without keeping full copies, no privacy from the provider, and every provider needs its own conflict handling.
- *An existing backup format*: reading other formats would mean depending on their exact layout and, with no third-party code allowed, reimplementing it bit for bit; a format of our own is simpler and can grow with FoddiOS.
- *Argon2 for the passphrase*: memory-hard and better against GPU guessing, but not in `foddi-crypto` yet; PBKDF2 with a high count is the standard choice (NIST SP 800-132, OWASP) and the key file records the method, so Argon2id can replace it later.
- *AES-256-GCM*: also in `foddi-crypto`, but constant-time AES without tables is slow there; ChaCha20-Poly1305 is fast in software.
- *Compression*: worth having, but `foddi-image` only inflates; a DEFLATE or LZ4-style compressor can be added later, with a flag per blob.

## Consequences
- Backups are useless without the passphrase or the recovery code; FoddiOS cannot reset them. The setup says it in plain words and asks the user to confirm they saved the code.
- Only one machine should write to a repository at a time (no lock objects yet); two plans on two machines need two repositories.
- Providers' terms apply to the user's own account; FoddiOS uses only documented APIs, stores data in the user's space (app folders where they exist) and sends nothing to the FoddiOS project. Provider names in the UI are only descriptive ("Dropbox", "Google Drive"), never their logos, and the site and README say FoddiOS is not affiliated with them.
- Personal data: the backup holds the user's files, so it is personal data under the GDPR, but the user is the controller and the data is end-to-end encrypted; the provider only stores ciphertext. Nothing reaches the FoddiOS project.
- Encryption with standard primitives (ChaCha20-Poly1305, HKDF, PBKDF2) is mass-market cryptography; publishing the source is covered by the same exemptions as the rest of `foddi-crypto` (README, "Cryptography and export": Regulation (EU) 2021/821, 15 CFR 742.15(b)).
- The cryptography of `foddi-crypto` is FoddiOS's own and unaudited (README, "Security"). Until it is reviewed, the Backup page says so next to the encryption, and the user is told to keep an independent copy of anything irreplaceable.
