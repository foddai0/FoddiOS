#!/usr/bin/env python3
"""Checks that a Windows disk is not exported over NFS (ADR-0108), except
for a folder shared from it on purpose.

Usage: ntfs-nfs-check.py SERIAL_LOG NFS_PORT

Runs while `make test-ntfs` has QEMU up: /vol1 is the Windows disk "Disco
Windows", /vol2 the stick "Chiavetta", whose folder Documenti is shared as
"DaWindows". Ends after the stick has been pulled out.
"""
import importlib.util
import os
import struct
import sys
import time

os.environ.setdefault("FODDIOS_TEST_PASSWORD", "unused")  # nfs-check asks for one
spec = importlib.util.spec_from_file_location(
    "nfs_check", os.path.join(os.path.dirname(os.path.abspath(__file__)), "nfs-check.py"))
nfs = importlib.util.module_from_spec(spec)
spec.loader.exec_module(nfs)
check, opaque, u32 = nfs.check, nfs.opaque, nfs.u32


def main():
    log, port = sys.argv[1], int(sys.argv[2])
    if not (nfs.wait_for(log, "mounted as /vol2", 120) and nfs.wait_for(log, "nfsd: ready, export", 60)):
        print("FAIL: nfsd or the volumes did not start")
        return 1
    rpc = nfs.Rpc(port)

    def mount(path):
        r = rpc.call(nfs.MOUNT, 3, 1, opaque(path))
        return r[8:8 + u32(r, 4)] if u32(r, 0) == 0 else None

    def lookup(folder, name):
        r = rpc.call(nfs.NFS, 3, 3, opaque(folder) + opaque(name))
        return r[8:8 + u32(r, 4)] if u32(r, 0) == 0 else None

    exports = rpc.call(nfs.MOUNT, 3, 5)
    check(b"/Disk" in exports and b"/DaWindows" in exports, "EXPORT lists the disk and the shared folder")
    check(b"Disco Windows" not in exports and b"Chiavetta" not in exports and b"/vol" not in exports,
          "EXPORT does not list the Windows disks")
    for path in (b"/vol1", b"/vol2", b"/Disco Windows", b"/Chiavetta", b"/Disk/:vol1", b"/Disk/:vol1/Documenti",
                 b"/Disk/:vol2"):
        check(mount(path) is None, f"MOUNT of {path.decode()} refused")
    root = mount(b"/Disk")
    check(root is not None, "MOUNT /Disk")
    check(lookup(root, b":vol1") is None and lookup(root, b":vol2") is None, "LOOKUP of :volN in the disk refused")

    shared = mount(b"/DaWindows")
    check(shared is not None, "MOUNT of the shared folder")
    file = lookup(shared, b"grande.bin")
    r = rpc.call(nfs.NFS, 3, 6, opaque(file or b"") + struct.pack(">QI", 0, 1000))
    check(u32(r, 0) == 0 and bytes(i % 251 for i in range(1000)) in r, "READ of a file in the shared folder")
    check(lookup(shared, b"..") in (None, shared), "'..' does not leave the shared folder")
    r = rpc.call(nfs.NFS, 3, 12, opaque(shared) + opaque(b"grande.bin"))
    check(u32(r, 0) != 0, "REMOVE in the shared folder refused")

    check(nfs.wait_for(log, "storaged: /vol2 unmounted", 180), "the stick was pulled out")
    time.sleep(6)  # nfsd looks at the volumes again after 5 s
    rpc = nfs.Rpc(port)
    r = rpc.call(nfs.NFS, 3, 1, opaque(shared))
    check(u32(r, 0) != 0, "the handle of the shared folder is stale")
    print("ntfs-nfs-check: %d failure(s)" % nfs.failures)
    return 1 if nfs.failures else 0


if __name__ == "__main__":
    sys.exit(main())
