# ADR-0058: System backups to any storage, with redundancy

- Status: accepted (2026-12-17; milestone S7, asked by Valerio)

## Context
Valerio wants a backup of the whole system that does not tie the user to one vendor's cloud: Windows pushes OneDrive, Android Google Drive, macOS iCloud. In FoddiOS each user picks where their system and files go (Dropbox, MEGA, Google Drive, OneDrive, an S3 bucket, a NAS, a USB disk...) and can keep more than one copy: a first destination and one or more others that hold the same backup for redundancy.

What a backup must give, whatever the destination:
- the provider stores only encrypted data: file names, single-file sizes and contents are encrypted with a key only the user holds (the provider can still see how much is stored, when backups run and how much changes);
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
- **Deduplication.** A chunk's id is HMAC-SHA256 with a key of the repository over its plain bytes; a chunk already in the index is not stored again. The keyed id is meant to stop the provider from testing whether the user has a given file.
- **Encryption.** A random 32-byte master secret; HKDF-SHA256 derives the encryption, id and chunker keys from it. Every blob is sealed with ChaCha20-Poly1305 (RFC 8439) under a key of its own, derived with HKDF from the encryption key and a random 32-byte salt stored with the blob; the nonce is then never reused. The blob's kind and id are additional data, so blobs cannot be swapped. Pack headers, indexes, trees and snapshots are encrypted the same way.
- **Keys.** `keys/<id>` holds the master secret wrapped with a key from the user's passphrase (PBKDF2-HMAC-SHA256, 600,000 iterations, random salt; the iteration count is in the file so it can grow). A second key file is made from a random **recovery code** of 26 Base32 characters (shown in groups, 30 characters with the dashes), shown once (also as a QR code) for the user to write down. Either unlocks the repository; FoddiOS never sends either anywhere. If both the passphrase and the recovery code are lost, the data cannot be recovered, by design, and the setup says so.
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
5. **Dropbox** (API v2, app folder), **Google Drive** (API v3, `drive.file` scope: the app sees only the files it made), **OneDrive** (Microsoft Graph, app folder), signed in with OAuth 2.0: the device authorization grant (RFC 8628) where the provider offers it (Google, Microsoft) and the authorization code with PKCE (RFC 7636) shown as a code to paste otherwise (Dropbox). These are installed-app clients. Dropbox and Microsoft need no client secret with PKCE or the device grant. Google's device flow sends a client secret that Google does not treat as confidential for installed apps, but it is still never committed. **No OAuth client id, client secret or token is ever committed to the repository.** Client ids (and Google's client secret) are registered by the maintainer and set at build time (to be added as `BACKUP_OAUTH_*` in the Makefile in step 5), so a build without them simply hides these destinations; forks and redistributors register their own.
6. **MEGA** through MEGA S4 (S3-compatible, item 3); MEGA's own cloud drive protocol is only published as its SDK, so it waits until MEGA documents a public API.
Credentials (passwords, access keys, refresh tokens) stay on the machine in `FoddiOS/backup/`, which `foddi-backup` always leaves out of every backup, whatever the plan says. So that scheduled backups can run unattended, `backupd` also keeps the backup passphrase in `FoddiOS/backup/passphrase` on the data disk, not encrypted (FoddiOS has no disk encryption yet). Anyone who can read that disk can open the backups. The Backup page says so, and "Forget" removes the saved passphrase. The passwords and secret keys of WebDAV and S3 destinations are saved the same way, in `FoddiOS/backup/secrets`, apart from the plan; WebDAV is used only over HTTPS, because Basic authentication sends the password with every request. A network destination's address carries its non-secret options (`user=`, `region=`, `key=` for the S3 access key id), and S3 buckets are addressed path-style (`https://endpoint/bucket/prefix`), which the providers above accept (checked 2026-12; AWS has announced, then postponed, the deprecation of path-style URLs, so virtual-hosted addressing may be needed later). Plans made in Settings also leave out `FoddiOS/claude-key` and `FoddiOS/tls` (the Claude API key and the web panel's private key), which only make sense on this machine and should not reach a third-party cloud; an address with user info (`https://user:pass@host`) is refused, so no password ends up in the plan or the log; "Forget" asks for a second click, because without the passphrase or the recovery code the backups cannot be opened.

### Where it runs
A service `backupd` holds the plans and credentials, runs the schedule and talks to destinations through netd and `foddi-tls`. Settings gets a **Backup** page: destinations with a sign-in or address form each, the passphrase and recovery code, the schedule, "Back up now", the history of snapshots, restoring a whole snapshot or single files to a chosen folder. Claude can report the backup state (read-only tool, ADR-0012); starting a restore over existing files asks first.

## Steps
1. `foddi-backup`: chunker, keys, blob encryption, packs, indexes, trees, snapshots, backup, restore, replication, retention and prune, check; host tests with an in-memory store and a folder store (this ADR).
2. `backupd` with the folder destination, the Backup page in Settings, a boot test that backs up the test disk to a USB image, changes a file, backs up again, restores the first snapshot and compares.
3. WebDAV and S3 (SigV4) destinations, tested against stand-in servers in `tools/nethelper.py`; the boot test replicates to both and restores from a replica after the primary is removed.
4. SMB client destination.
5. OAuth destinations (Dropbox, Google Drive, OneDrive) with stand-in servers in the tests; real sign-in once Valerio registers the apps. Before registering them: read and accept each provider's developer terms (Dropbox API Terms and Branding Guidelines, Google API Services User Data Policy, Microsoft APIs Terms of Use); publish a privacy notice for the backup feature on the website (FoddiOS receives no user data, tokens stay on the device); complete Google brand verification and Microsoft publisher verification; `tools/check-private.sh` also catches Google client-secret patterns. Legal review before step 5 is merged.
6. Schedule, notifications of failed runs (ADR-0044), Claude's tool.

## Alternatives
- *Using one provider's sync client (OneDrive-style)*: exactly the lock-in Valerio wants to avoid, and a sync is not a backup (a deleted file is deleted everywhere).
- *Plain file copies on each destination*: no history without keeping full copies, no privacy from the provider, and every provider needs its own conflict handling.
- *An existing backup format*: reading other formats would mean depending on their exact layout and, with no third-party code allowed, reimplementing it bit for bit; a format of our own is simpler and can grow with FoddiOS.
- *Argon2 for the passphrase*: memory-hard and better against GPU guessing, but not in `foddi-crypto` yet; PBKDF2-HMAC-SHA256 with 600,000 iterations follows OWASP's minimum for PBKDF2 and NIST SP 800-132 and the key file records the method, so Argon2id can replace it later.
- *AES-256-GCM*: also in `foddi-crypto`, but constant-time AES without tables is slow there; ChaCha20-Poly1305 is fast in software.
- *Compression*: worth having, but `foddi-image` only inflates; a DEFLATE or LZ4-style compressor can be added later, with a flag per blob.

## Consequences
- Backups are useless without the passphrase or the recovery code; FoddiOS cannot reset them. The setup says it in plain words and asks the user to confirm they saved the code.
- Only one machine should write to a repository at a time (no lock objects yet); two plans on two machines need two repositories.
- Providers' terms apply to the user's own account; FoddiOS uses only documented APIs, stores data in the user's space (app folders where they exist) and sends nothing to the FoddiOS project. Provider names in the UI are only descriptive ("Dropbox", "Google Drive"), never their logos and never part of a FoddiOS app name; the README says FoddiOS is not affiliated with them, and the website will say it when the feature appears there.
- Personal data: the backup holds the user's files, which may include personal data of the user and of others. FoddiOS acts only as software on the user's machine: the user (or their organisation) decides what is backed up and where, and is responsible for that choice, including any agreement with the provider when the backup holds other people's data. The provider stores only ciphertext and the keys never leave the machine; nothing reaches the FoddiOS project.
- The backup code uses only standard, published primitives (ChaCha20-Poly1305, HKDF, PBKDF2, HMAC-SHA256); as publicly available open-source code it falls under the same export position as the rest of `foddi-crypto` (README, "Security": Regulation (EU) 2021/821, 15 CFR 734.3(b)(3) and 742.15(b)).
- The cryptography of `foddi-crypto` is FoddiOS's own and unaudited (README, "Security"). Until it is reviewed, the Backup page says so next to the encryption, and the user is told to keep an independent copy of anything irreplaceable.
