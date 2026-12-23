# ADR-0108: Opening Windows (NTFS) disks, read-only

- Status: accepted (2026-12-21)

## Context
Milestone M37. Almost every disk of a Windows computer, and many external
ones, hold NTFS volumes. Whoever tries FoddiOS next to Windows, or plugs in
such a disk, expects to find their files in Files. Until now `storaged`
(ADR-0024) listed these partitions as "other" and nothing opened them.

NTFS has no complete official specification, and a wrong write can destroy
somebody's only copy of their files.

## Decision
- **Read only, by construction.** `libc/ntfs` (`foddi-ntfs`) sees the disk
  through a trait with one call, `read`; it has no code that writes. The
  server `userland/servers/ntfs` runs one volume, speaks the FS protocol
  and answers `EROFS` to every request that would change it. Nothing is
  repaired, no log is replayed, no "in use" mark is set: a disk that was
  opened in FoddiOS is byte for byte what it was, which `make test-ntfs`
  checks.
- **Mounting.** `storaged` recognizes the boot sector, reads the label from
  the volume's file table and mounts the volume as `/volN`, like the
  volumes of other disks. NTFS volumes are also mounted from the disk
  FoddiOS runs from (a computer with both systems) and from the USB disk,
  whose FAT32 volumes keep their own servers (`/disk`, `/system`, `/usb`).
  The recovery partition Windows hides is listed but not opened.
  `FORMAT` cannot make an NTFS volume; formatting or deleting an NTFS
  partition stays possible where it was, when the user asks for it.
- **What is read.** NTFS 3.0 and 3.1 with file records of 1 to 4 KiB and
  clusters up to 64 KiB; fragmented, sparse and compressed (LZNT1) files,
  attributes spread over several records, directories of any size. If the
  first file record is damaged, its copy (`$MFTMirr`) is used.
- **What is refused, with a reason.** Encrypted files (EFS): `EACCES`.
  Links and junctions, files Windows keeps compressed in its newer format or
  deduplicated, and cloud files that are not on the disk: `ENOTSUP`
  (-95, new). Files says "protected or encrypted" or "cannot read this kind
  of file yet" instead of showing wrong bytes. BitLocker volumes are not
  recognized as NTFS and stay "other".
- **Access rights.** The access lists written by Windows are not enforced:
  they name accounts of another computer, and whoever holds the disk can
  read it anyway. Encryption is never worked around.
- **Volumes that were not closed.** After a crash, or with Windows' fast
  startup, the latest changes may still be in the log or in the hibernation
  file. The volume is opened as it is on the disk. The server logs a
  warning only when the volume's own "dirty" flag is set; it does not detect
  hibernation or an unfinished log, and Files does not show the warning yet
  (backlog M37f). The changelog tells users to shut Windows down fully.
- **Damaged disks.** The disk is not trusted: every offset, length and
  count is checked, loops are bounded, and a damaged file gives an error.
  The tests change bytes of a volume at random and read everything again.
- **Sharing.** A Windows volume is not exported over NFS as a whole: an NFS
  export is open to every allowed computer, and whoever plugs a disk in did
  not choose that. `nfsd` checks it where paths are resolved, whatever way a
  client got to one. The NFS handles of a volume that went are forgotten, so
  none can reach a disk that takes its name. Over SMB it is visible to
  administrators, who sign in, as every volume is; a folder shared on purpose
  works in both. When the share is removed, `nfsd` stops serving its files
  within about five seconds, also to clients that already hold a handle.
- **Names.** Names that FoddiOS paths cannot hold (over 255 bytes in UTF-8,
  a `/`, unpaired surrogates) are shown with a stand-in that ends in the
  file's record number, so the file can still be opened.

## Sources
Written from published descriptions and from our own test volumes. No
source code of an NTFS driver (Linux, NTFS-3G or others) was opened.

- Microsoft, *Master File Table* developer notes: [file record segment
  header](https://learn.microsoft.com/en-us/windows/win32/devnotes/file-record-segment-header),
  [attribute record header](https://learn.microsoft.com/en-us/windows/win32/devnotes/attribute-record-header)
  (with the mapping pairs), [attribute list
  entry](https://learn.microsoft.com/en-us/windows/win32/devnotes/attribute-list-entry),
  [multi-sector header](https://learn.microsoft.com/en-us/windows/win32/devnotes/multi-sector-header).
- Microsoft, *Windows 2000 Server* documentation: [NTFS boot
  sector](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-2000-server/cc976796(v=technet.10)).
- Microsoft, [MS-XCA] *Xpress Compression Algorithm*, section 2.5
  ([LZNT1](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-xca/5655f4a3-6ba4-489b-959f-e1f407c52f15))
  and its example 3.3.
- Microsoft, [MS-FSCC] *File System Control Codes*, section 2.1.2.1
  ([reparse tags](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-fscc/c8e77b37-3909-4fe6-a4ea-2b9d423b1ee4)).
- Microsoft, [*Deploy Windows
  RE*](https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/deploy-windows-re?view=windows-11),
  for the partition types of the recovery tools.
- Joachim Metz, *New Technologies File System (NTFS)* format description
  (GNU FDL 1.3 or later), for the encoding of the record size, the volume
  information, compression units, directory indexes and name spaces: facts
  about the format only, no text of it is copied.

The test volume is made by our own `tools/mkntfs.py`. NTFS-3G was used only
as a separate program, never linked or shipped: `tools/ntfs-reference.sh`
(run by hand) has it make volumes with five cluster and sector sizes that
our reader must read identically, and it read our own test volume.

## Alternatives
- **Port NTFS-3G or a kernel driver**: GPL code, and against the rule that
  FoddiOS is written from scratch.
- **Writing too**: much more risk for the user's files (log, indexes,
  security data). Only after the reader has been used on many disks.
- **exFAT together with NTFS**: left out until a lawyer has looked at
  Microsoft's patent statements (LEG14).

## Consequences
- Files of a Windows disk open and can be copied to FoddiOS.
- No volume made by Windows itself has been read yet, only volumes made by
  NTFS-3G and by our tool. Until that is done on disk images, the feature is
  new and its documentation says so.
- The server's capability for the block driver still allows writes, as for
  every filesystem server; the server has no code that asks for one. A
  read-only block capability would let the driver enforce it (backlog
  M37a).
- Copying a folder stops at the first file that cannot be read (M37b).
- Clusters over 64 KiB (Windows 10 can make them) are not read: the volume
  stays "other" until a published description of them is found.
- Patents: [MS-XCA] grants no patent licence, and neither it nor NTFS was
  found on the covered lists of Microsoft's Open Specifications Promise
  (checked 2026-12-21). The original designs date from the 1990s; no patent
  search was made. FoddiOS contains only an LZNT1 decompressor (a small
  compressor is in the test tool `tools/mkntfs.py`) and no EFS decryption.
  Open question for a lawyer: LEG14.
