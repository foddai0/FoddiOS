# ADR-0020: Server and NAS track

_Numbered 0020 because 0015 was also taken by the virtual machines track; 0016–0019 are used by other threads._

- Status: accepted (2026-12-12)

## Context
Valerio wants FoddiOS to run not only on desktops but also on servers and NAS boxes: several disks that can be added and removed, partitions, file sharing on the local network, and administration from another computer. Until now netd only made outgoing connections, there was one disk with FAT32 on the whole disk or its first MBR partition, and everything was administered at the machine's own screen.

Other work runs at the same time: the installer and updates (M19: GPT layout, boot partition, AHCI on all ports, NVMe and real network cards) and USB (xHCI, keyboards, mice and USB sticks). This track builds on their drivers and libraries instead of duplicating them.

## Decision
A server track with its own milestones, named S1–S6 so that the numbers of the main roadmap (M19 onwards) do not move:

- **S1 Disks**: a storage manager (`storaged`) that every block driver registers its disks with (and unregisters on removal); partition tables read and edited through `libc/part` (written by the installer thread; MBR editing added here); FAT32 formatting through `libc/fatfmt`; vfs mounts that come and go at run time; Settings > Disks.
- **S2 Network services and remote administration**: listening TCP sockets in netd; `webadmin`, an HTTP administration panel; a server console screen for machines that run without a desktop.
- **S3 File sharing**: NFSv3 (RFC 1813) and SMB 2/3 ([MS-SMB2]) servers written from the public specifications.
- **S4 Several disks for a NAS**: hot-plug, RAID1 mirroring, disk health (SMART).
- Later: an own filesystem with permissions and files over 4 GB, HTTPS for the panel, users and groups.

### Listening sockets (S2)
Userspace has no threads yet (they come with M20), so servers are single-threaded and event driven: `NET_WAIT` reports which of a client's sockets are readable (data, end of stream, a connection to accept) and which have room to write, with a timeout; receive and accept have a non-blocking flag. One `NET_WAIT` per client is pending at a time. A connection accepted from a listener keeps its socket id after the peer leaves until the client closes it, so the server always learns that it ended. Sockets went from 8 to 32 (16 KiB send and receive buffers each). SYN segments now carry the MSS option, initial sequence numbers are random (RFC 6528), and segments that match no connection are answered with a reset.

### Web administration panel (S2)
- **Plain HTTP/1.1** on port 80, served by `webadmin` with `libc/http` (request parsing, URL and form decoding, HTML escaping; host tested). HTTPS needs a TLS server and signing keys, which FoddiOS does not have yet; until then the panel is meant for a trusted local network, and the docs say so.
- **First sign-in needs physical access**: at every start without a password webadmin draws an 8-digit setup code and shows it on the server's console (serial log; the console screen in a later step). Whoever sets the password must know it, so a machine plugged into a network is not taken over by the first visitor.
- **Password storage**: PBKDF2-HMAC-SHA256 (RFC 8018, added to `libc/crypto` with published vectors), 50,000 iterations and a 16-byte random salt, in `FoddiOS/admin`. Sessions are random 128-bit tokens in an `HttpOnly`, `SameSite=Strict` cookie, valid 12 hours, kept in memory. Five wrong passwords pause sign-in for a minute.
- **Request forgery**: forms must come from the panel itself (the `Origin` header, when present, must match `Host`), uploads need a custom header that other sites cannot send without a CORS preflight (which the panel never allows), and pages carry a strict Content-Security-Policy.
- **Files**: browse, download, upload (the page's script sends each file with `PUT`, streamed to the disk), new folder, delete. The system folder `FoddiOS` (API key, admin password) is never shown or reachable.
- **Languages**: English and Italian, picked from the browser's `Accept-Language`, through the `web.*` keys of the locale catalogs.

### SMB file server (S3, first part)
- **Dialects 2.0.2, 2.1, 3.0, 3.0.2 and 3.1.1** (`smbd`, port 445; `libc/smb` holds NTLM, SPNEGO, the SMB 3 key derivation and helpers, host tested with the [MS-NLMP] 4.2.4 vectors and Microsoft's published SMB 3.0 signing key example). SMB 3 signs with AES-128-CMAC under a key derived from the session key (SP 800-108 counter mode with HMAC-SHA256); 3.1.1 adds the pre-authentication integrity hash (SHA-512 over the negotiate and session setup messages) that the key depends on, and 3.0/3.0.2 clients get `FSCTL_VALIDATE_NEGOTIATE_INFO` answered. CMAC (RFC 4493 vectors) and CCM (RFC 3610 vector) are in `libc/crypto/src/aes.rs`, on top of the table-free, constant-time AES that the browser work added for TLS AES-GCM. **Encryption**: when the client supports it (SMB 3.0 capability, or AES-128-GCM or AES-128-CCM among the 3.1.1 ciphers, which every current client lists), the session is marked "encrypt data": requests and responses travel inside transform headers, sealed with AES-128-GCM on 3.1.1 when the client offers it (Windows 10 and later, macOS and Samba list it first) and AES-128-CCM otherwise (`aes::seal`/`open`, `ccm_seal`/`ccm_open`) under two keys derived from the session key, with a message counter as nonce; unencrypted requests on such a session are refused and one that does not decrypt ends the connection. AES-256 is not offered; SMB 2 sessions are signed but not encrypted.
- **Sign-in**: NTLMv2 inside SPNEGO (with the mechListMIC that Windows asks for), one user `admin` with the panel's password. NTLM needs the password's NT hash (MD4 of the UTF-16 password) itself, so webadmin stores it in `FoddiOS/smb` next to the PBKDF2 record when the password is set. That hash is as good as the password for SMB; it lives in the system folder, which neither the panel nor SMB ever shows. MD4, MD5, HMAC-MD5 and RC4 are in `libc/crypto/src/legacy.rs`, only for NTLM. No guest access, no NTLMv1.
- **Signing is required** (SecurityMode 0x3): every response of a signed-in session is signed with HMAC-SHA256, and unsigned or badly signed requests are refused (`ACCESS_DENIED`), so a machine in the middle cannot change requests. The one exception is an ECHO outside any session (session id 0), which only asks whether the server is there and reaches no data.
- **One share**, `Disk` (the data disk). `IPC$` offers one named pipe, `srvsvc`, with just enough DCE/RPC (bind, request) and [MS-SRVS] `NetrShareEnum` (levels 0 and 1) for clients to list the shares; other RPC calls get a fault. The `FoddiOS` folder is hidden and refused, as in the panel. No locks, leases, oplocks or change notifications yet; reads and writes are at most 64 KiB (no multi-credit requests).
- **Free space**: a new file protocol request, `FS_STATFS`, returns the file system's size and free bytes; the FAT server counts free clusters once (reading the table 64 KiB at a time) and keeps the count current as clusters are taken and freed. SMB, NFS and the panel report it.
- **Test**: the SATA boot forwards port 445 and `tools/smb-check.py` drives the share with Samba's `smbclient` (signing required, every dialect from 2.0.2 to 3.1.1): wrong password, listing, read, folder, 200 KB upload and read back, rename, delete, non-empty folder, system folder. CI installs `smbclient`.

### NFS server (S3, second part)
- **NFS version 3 over TCP** (`nfsd`): portmapper 2 on port 111 (so standard clients find the server), MOUNT 3 and NFS 3 on port 2049. No UDP, no NFSv4 (its state, locking and Kerberos-based security are much larger); no NLM locking, so Linux clients mount with `nolock`.
- **Security**: NFS 3 with AUTH_SYS has no passwords; the server can only trust the client's address. NFS is therefore **off by default**. The panel's overview turns it on for the machine's own network (written as `allow=a.b.c.d/n` in `FoddiOS/nfs`) and off again; nfsd reads the file at every connection and closes connections from other addresses at once. User and group ids are ignored: files belong to uid 0 with modes 0777/0666, and every client may write. The `FoddiOS` folder is not exported (lookups answer "not found", mounts of it are refused).
- **File handles**: the file protocol names files by path, so a handle is (server instance, slot of a path table, tag). Renames move the paths of existing slots, so open handles keep working; handles from before a restart are stale and clients look names up again. 1024 slots, the oldest reused.
- Exports: `/Disk` and any folder inside it. READ/WRITE up to 64 KiB, writes are reported FILE_SYNC (the file server writes through). Free space comes from `FS_STATFS`.
- **Test**: in the SATA boot `tools/nfs-check.py` checks that NFS is refused while off, turns it on in the panel, uses libnfs's `nfs-ls`, `nfs-cat` and `nfs-cp` (an independent client) and a small RPC client for the portmapper, folders, rename (handle still valid), READDIRPLUS and delete. CI installs `libnfs-utils`.

## Alternatives
- A threaded server per connection: needs user threads (M20). The event loop with `NET_WAIT` works now and keeps memory fixed.
- An SSH-like remote shell instead of a web panel: needs a terminal (M29) and SSH's key exchange and signatures; a browser is available on every computer and phone.
- Showing the setup code only at the machine: works for servers with a screen; headless machines can read it from the serial console. A later option is to accept it from a USB stick.

## Consequences
- Passwords cross the network in clear text until the panel has HTTPS (SMB never sends the password itself, and SMB 3 sessions are encrypted).
- A server holds at most 32 sockets in total, shared by every service; enough for a home NAS, to be raised with dynamic buffers.
- netd's per-client `NET_WAIT` slot list (8) limits how many single-threaded servers can wait at once.
