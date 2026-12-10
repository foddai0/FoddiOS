# Filesystem and block protocols

Implemented in `libc/libfoddi/src/fs.rs` (constants, client `Mount`, server
helper `Clients`). See ADR-0006 for the design. Messages use the layout in
`syscalls.md`; a reply's label is 0 on success or a negative error code
(`ENOENT` -2, `EIO` -5, `EBADF` -9, `ENOMEM` -12, `ENOTDIR` -20, `EISDIR`
-21, `EINVAL` -22).

## vfs

| Label | Request | Reply |
|-------|---------|-------|
| 1 `LOOKUP` | `data[0..5]` mount name bytes, `data[5]` length (≤ 40) | `cap`: badged capability (send + grant) to the filesystem server |

Mounts: `boot` (initfs over the initrd, read-only) and `disk` (fat on the
first virtio disk).

## Filesystem servers

Paths are relative to the mount; `""` or `"/"` is the root directory.
Every request after `ATTACH` uses the client's shared buffer (64 KiB).

| Label | Request | Reply |
|-------|---------|-------|
| 1 `ATTACH` | `cap`: memory object to share | – |
| 2 `OPEN` | path in the buffer, `data[0]` its length | `data[0]` file id, `data[1]` size, `data[2]` 1 for a directory |
| 3 `READ` | `data[0]` file id, `data[1]` offset, `data[2]` length | bytes in the buffer, `data[0]` count (0 at the end) |
| 4 `READDIR` | `data[0]` directory id, `data[1]` entry index | name in the buffer, `data[0]` name length, `data[1]` size, `data[2]` 1 for a directory, `data[3]` 0 past the last entry |
| 5 `CLOSE` | `data[0]` file id | – |

File ids belong to the client (badge) that opened them.

## Block drivers

| Label | Request | Reply |
|-------|---------|-------|
| 1 `ATTACH` | `cap`: memory object to share | – |
| 2 `INFO` | – | `data[0]` number of 512-byte sectors |
| 3 `READ` | `data[0]` first sector, `data[1]` count | sectors in the buffer, `data[0]` count |
| 4 `WRITE` | `data[0]` first sector, `data[1]` count, data in the buffer | `data[0]` count |
