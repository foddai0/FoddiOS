#!/usr/bin/env python3
"""Drives FoddiOS's NFS server (nfsd) from the host.

Usage: nfs-check.py SERIAL_LOG PANEL_PORT PORTMAP_PORT NFS_PORT

Runs while QEMU is up, after webadmin-check.py has set the password.
Checks that NFS refuses connections until it is turned on in the web
panel, then uses libnfs's tools (nfs-ls, nfs-cat, nfs-cp: an independent
client) to list, read and copy files both ways, and a small NFSv3 client
below for what those tools cannot do: portmapper lookups, folders,
rename and delete.
"""

import http.client
import os
import random
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import time

# The administrator password of the test machine: made up for each run by
# the Makefile, never kept in the repository.
PASSWORD = os.environ.get("FODDIOS_TEST_PASSWORD") or sys.exit("set FODDIOS_TEST_PASSWORD (the Makefile does)")
failures = 0


def check(ok, what):
    global failures
    print(("ok: " if ok else "FAIL: ") + what, flush=True)
    if not ok:
        failures += 1


def wait_for(log, text, seconds):
    end = time.time() + seconds
    while time.time() < end:
        try:
            with open(log, errors="replace") as f:
                if text in f.read():
                    return True
        except OSError:
            pass
        time.sleep(0.5)
    return False


def panel_nfs(port, value):
    """Signs in to the web panel and turns NFS on or off."""
    c = http.client.HTTPConnection("127.0.0.1", port, timeout=90)
    c.request("POST", "/login", f"password={PASSWORD}",
              {"Content-Type": "application/x-www-form-urlencoded", "Origin": f"http://127.0.0.1:{port}",
               "Host": f"127.0.0.1:{port}"})
    r = c.getresponse()
    r.read()
    cookie = (r.getheader("Set-Cookie") or "").split(";")[0]
    c.request("POST", "/sharing", f"nfs={value}",
              {"Content-Type": "application/x-www-form-urlencoded", "Origin": f"http://127.0.0.1:{port}",
               "Host": f"127.0.0.1:{port}", "Cookie": cookie})
    r = c.getresponse()
    r.read()
    ok = r.status == 303
    c.request("GET", "/", headers={"Cookie": cookie, "Host": f"127.0.0.1:{port}"})
    page = c.getresponse().read()
    c.close()
    return ok, page


class Rpc:
    """ONC RPC over TCP with AUTH_SYS credentials."""

    def __init__(self, port):
        self.s = socket.create_connection(("127.0.0.1", port), timeout=20)
        self.xid = random.randrange(1 << 30)

    def call(self, prog, vers, proc, args=b""):
        self.xid += 1
        stamp = struct.pack(">I", 0) + opaque(b"nfs-check") + struct.pack(">III", 1000, 1000, 0)
        msg = struct.pack(">IIIIII", self.xid, 0, 2, prog, vers, proc)
        msg += struct.pack(">I", 1) + opaque(stamp) + struct.pack(">II", 0, 0) + args
        self.s.sendall(struct.pack(">I", 0x80000000 | len(msg)) + msg)
        reply = b""
        while True:
            mark = struct.unpack(">I", self.recv(4))[0]
            reply += self.recv(mark & 0x7FFFFFFF)
            if mark & 0x80000000:
                break
        xid, mtype, stat = struct.unpack(">III", reply[:12])
        assert xid == self.xid and mtype == 1 and stat == 0, "rpc denied"
        flavor, vlen = struct.unpack(">II", reply[12:20])
        off = 20 + (vlen + 3) // 4 * 4
        accept = struct.unpack(">I", reply[off:off + 4])[0]
        assert accept == 0, "rpc accept_stat %d" % accept
        return reply[off + 4:]

    def recv(self, n):
        data = b""
        while len(data) < n:
            chunk = self.s.recv(n - len(data))
            if not chunk:
                raise EOFError("connection closed")
            data += chunk
        return data


def opaque(b):
    return struct.pack(">I", len(b)) + b + b"\0" * ((4 - len(b) % 4) % 4)


def u32(b, at):
    return struct.unpack(">I", b[at:at + 4])[0]


NFS, MOUNT = 100003, 100005
NO_SATTR = struct.pack(">IIIIII", 0, 0, 0, 0, 0, 0)


def skip_post_attr(b, at):
    return at + 4 + (84 if u32(b, at) else 0)


def skip_wcc(b, at):
    at = at + 4 + (24 if u32(b, at) else 0)
    return skip_post_attr(b, at)


def new_object(r):
    """(status, handle) of a CREATE or MKDIR result."""
    status = u32(r, 0)
    if status != 0 or not u32(r, 4):
        return status, None
    n = u32(r, 8)
    return 0, r[12:12 + n]


def libnfs(args, port, cwd=None):
    p = subprocess.run(args, capture_output=True, timeout=60, cwd=cwd)
    return p.returncode, p.stdout + p.stderr


def check_kernel_mount(nfs_port):
    """Linux's own NFS client mounts the shared folder Foto, reads a file
    and writes one. Needs root and an NFS-capable kernel (a container may
    have neither): then it is skipped, not failed."""
    if os.geteuid() != 0 or not shutil.which("mount.nfs"):
        print("skip: Linux kernel mount (needs root and mount.nfs)")
        return
    with tempfile.TemporaryDirectory() as where:
        opts = f"vers=3,proto=tcp,nolock,port={nfs_port},mountport={nfs_port},mountproto=tcp,soft,timeo=50,retrans=2"
        p = subprocess.run(["mount", "-t", "nfs", "-o", opts, "127.0.0.1:/Foto", where],
                           capture_output=True, text=True, timeout=60)
        if p.returncode != 0:
            print("skip: Linux kernel mount not possible here: " + (p.stderr or p.stdout).strip())
            return
        try:
            data = open(os.path.join(where, "mare.txt"), "rb").read()
            check(b"Foto del mare" in data, "Linux kernel mount reads a file")
            with open(os.path.join(where, "da-linux.txt"), "w") as f:
                f.write("Scritto da Linux con mount -t nfs\n")
            check("da-linux.txt" in os.listdir(where), "Linux kernel mount writes a file")
        finally:
            subprocess.run(["umount", "-f", where], capture_output=True, timeout=60)


def check_volume(nfs_port):
    rpc = Rpc(nfs_port)
    r = rpc.call(MOUNT, 3, 5, b"")
    check(b"/Disk" in r and b"/ALPHA" in r and b"/BETA" not in r, "EXPORT lists the volume")
    url = f"nfs://127.0.0.1/ALPHA?nfsport={nfs_port}&mountport={nfs_port}&version=3"
    rc, out = libnfs(["nfs-ls", url], nfs_port)
    check(rc == 0 and b"alpha.txt" in out and b"hello.txt" not in out, "nfs-ls lists the volume")
    with tempfile.TemporaryDirectory() as tmp:
        src = os.path.join(tmp, "via-nfs.txt")
        with open(src, "w") as f:
            f.write("Scritto sul volume via NFS\n")
        up = f"nfs://127.0.0.1/ALPHA/via-nfs.txt?nfsport={nfs_port}&mountport={nfs_port}&version=3"
        rc, out = libnfs(["nfs-cp", src, up], nfs_port)
        check(rc == 0, "nfs-cp writes to the volume")
    file_url = f"nfs://127.0.0.1/vol1/alpha.txt?nfsport={nfs_port}&mountport={nfs_port}&version=3"
    rc, out = libnfs(["nfs-cat", file_url], nfs_port)
    check(rc == 0 and b"Prima partizione" in out, "volume reached by its vfs name")
    r = rpc.call(MOUNT, 3, 1, opaque(b"/BETA"))
    check(u32(r, 0) != 0, "MOUNT of the deleted volume refused")
    root = rpc.call(MOUNT, 3, 1, opaque(b"/ALPHA"))
    handle = root[8:8 + u32(root, 4)] if u32(root, 0) == 0 else b""
    r = rpc.call(NFS, 3, 3, opaque(handle) + opaque(b".."))
    check(u32(r, 0) == 0 and r[8:8 + u32(r, 4)] == handle, "'..' of the volume root stays there")


def main():
    log, panel, pm_port, nfs_port = sys.argv[1], int(sys.argv[2]), int(sys.argv[3]), int(sys.argv[4])
    if not wait_for(log, "nfsd: ready, export", 120):
        print("FAIL: nfsd did not start")
        return 1
    url = f"nfs://127.0.0.1/Disk?nfsport={nfs_port}&mountport={nfs_port}&version=3"

    # Off by default: the connection is closed at once.
    rc, out = libnfs(["nfs-ls", url], nfs_port)
    check(rc != 0, "NFS refused while it is off")
    check(wait_for(log, "nfsd: connection from 10.0.2.2 refused", 10), "refusal logged")

    ok, page = panel_nfs(panel, "on")
    check(ok and b"10.0.2.0/24" in page and b"10.0.2.15:/Disk" in page, "NFS turned on in the panel")

    # The portmapper points to port 2049 for NFS and MOUNT.
    rpc = Rpc(pm_port)
    for prog in (NFS, MOUNT):
        r = rpc.call(100000, 2, 3, struct.pack(">IIII", prog, 3, 6, 0))
        check(u32(r, 0) == 2049, f"portmapper: program {prog} on port 2049")

    rc, out = libnfs(["nfs-ls", url], nfs_port)
    check(rc == 0 and b"hello.txt" in out and b"Dal web" in out, "nfs-ls lists the disk")
    check(b"FoddiOS" not in out, "system folder hidden")
    if rc != 0:
        print(out.decode(errors="replace"))
    file_url = f"nfs://127.0.0.1/Disk/hello.txt?nfsport={nfs_port}&mountport={nfs_port}&version=3"
    rc, out = libnfs(["nfs-cat", file_url], nfs_port)
    check(rc == 0 and b"Ciao dal disco di FoddiOS!" in out, "nfs-cat reads a file")
    # The shared folder Foto is marked for NFS in the panel (S6).
    foto = f"nfs://127.0.0.1/Foto?nfsport={nfs_port}&mountport={nfs_port}&version=3"
    rc, out = libnfs(["nfs-ls", foto], nfs_port)
    check(rc == 0 and b"mare.txt" in out, "shared folder Foto exported")
    if rc != 0:
        print(out.decode(errors="replace"))

    with tempfile.TemporaryDirectory() as tmp:
        blob = os.urandom(150_000)
        src = os.path.join(tmp, "linux.bin")
        with open(src, "wb") as f:
            f.write(blob)
        up = f"nfs://127.0.0.1/Disk/linux.bin?nfsport={nfs_port}&mountport={nfs_port}&version=3"
        rc, out = libnfs(["nfs-cp", src, up], nfs_port)
        check(rc == 0, "nfs-cp uploads 150 KB")
        back = os.path.join(tmp, "back.bin")
        rc, out = libnfs(["nfs-cp", up, back], nfs_port)
        data = open(back, "rb").read() if rc == 0 and os.path.exists(back) else b""
        check(data == blob, "nfs-cp downloads it unchanged")

    rpc = Rpc(nfs_port)
    r = rpc.call(MOUNT, 3, 1, opaque(b"/Disk"))
    root = r[8:8 + u32(r, 4)] if u32(r, 0) == 0 else None
    check(root is not None, "MOUNT /Disk")
    r = rpc.call(MOUNT, 3, 1, opaque(b"/Disk/FoddiOS"))
    check(u32(r, 0) != 0, "MOUNT of the system folder refused")
    r = rpc.call(NFS, 3, 3, opaque(root) + opaque(b"FoddiOS"))
    check(u32(r, 0) == 2, "LOOKUP of the system folder: not found")

    status, folder = new_object(rpc.call(NFS, 3, 9, opaque(root) + opaque(b"Da Linux") + NO_SATTR))
    check(status == 0 and folder, "MKDIR 'Da Linux'")
    args = opaque(folder) + opaque(b"nota.txt") + struct.pack(">I", 0) + NO_SATTR
    status, note = new_object(rpc.call(NFS, 3, 8, args))
    check(status == 0 and note, "CREATE nota.txt")
    text = b"Scritto via NFS dal computer di prova\n"
    r = rpc.call(NFS, 3, 7, opaque(note) + struct.pack(">QII", 0, len(text), 2) + opaque(text))
    check(u32(r, 0) == 0 and u32(r, skip_wcc(r, 4)) == len(text), "WRITE")
    r = rpc.call(NFS, 3, 14, opaque(folder) + opaque(b"nota.txt") + opaque(folder) + opaque(b"leggimi.txt"))
    check(u32(r, 0) == 0, "RENAME nota.txt to leggimi.txt")
    # The handle still works after the rename.
    r = rpc.call(NFS, 3, 1, opaque(note))
    check(u32(r, 0) == 0 and struct.unpack(">Q", r[24:32])[0] == len(text), "GETATTR after rename")
    r = rpc.call(NFS, 3, 17, opaque(folder) + struct.pack(">Q", 0) + b"\0" * 8 + struct.pack(">II", 4096, 8192))
    check(u32(r, 0) == 0 and b"leggimi.txt" in r and b"nota.txt" not in r, "READDIRPLUS")
    r = rpc.call(NFS, 3, 13, opaque(root) + opaque(b"Da Linux"))
    check(u32(r, 0) == 66, "RMDIR of a non-empty folder refused")
    r = rpc.call(NFS, 3, 12, opaque(root) + opaque(b"linux.bin"))
    check(u32(r, 0) == 0, "REMOVE linux.bin")
    r = rpc.call(NFS, 3, 3, opaque(root) + opaque(b"linux.bin"))
    check(u32(r, 0) == 2, "removed file is gone")

    # The volume disk-check leaves on the scratch disk (ALPHA): listed by
    # the web panel, exported over NFS.
    if wait_for(log, "disk-check: done", 120):
        ok, page = panel_nfs(panel, "on")
        check(ok and b"Volumes on other disks" in page and b"<dt>ALPHA</dt>" in page
              and b"\\\\10.0.2.15\\ALPHA" in page and b"BETA" not in page, "panel lists the volumes")
        check(b"<h2>Disks</h2>" in page and b"FoddiOS scratch" in page and b"FoddiOS runs from it" in page
              and b'class="ok">Healthy' in page and b"\xc2\xb0C" in page, "panel lists the disks and their health")
        check_volume(nfs_port)
        check_kernel_mount(nfs_port)
    else:
        check(False, "disk-check finished")

    print("nfs-check: %s" % ("all checks passed" if failures == 0 else "%d failure(s)" % failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
