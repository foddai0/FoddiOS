#!/usr/bin/env python3
"""Drives FoddiOS's SMB server (smbd) from the host with smbclient.

Usage: smb-check.py SERIAL_LOG PORT

Runs while QEMU is up, after webadmin-check.py has set the administrator
password (smbd signs users in with it). Checks: a wrong password is
refused, the share lists the disk without the system folder, a file is
read, a folder is made, a 200 KB file goes up and comes back unchanged,
a rename, a delete, and that the system folder cannot be reached.
Then the users webadmin-check.py made (passwords in SERIAL_LOG.users):
each lists and opens only the shared folders they were given, read only
where so.
"""

import json
import os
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


def smb(port, commands, password=PASSWORD, cwd=None, dialect="SMB3_11", extra=(), share="Disk", user="admin"):
    """Runs smbclient commands against //127.0.0.1/<share>; returns (rc, output)."""
    args = [
        "smbclient", "//127.0.0.1/" + share, "-p", str(port), "-U", user + "%" + password,
        "-m", dialect, "--option=client min protocol=SMB2_02",
        "--option=client signing=required", *extra, "-c", commands,
    ]
    try:
        p = subprocess.run(args, capture_output=True, text=True, timeout=60, cwd=cwd)
    except subprocess.TimeoutExpired:
        return 1, "timeout"
    return p.returncode, p.stdout + p.stderr


def list_shares(port, user="admin", password=PASSWORD):
    """The share list as `smbclient -L` prints it ("" on failure)."""
    p = subprocess.run(
        ["smbclient", "-L", "//127.0.0.1", "-p", str(port), "-U", user + "%" + password, "-m", "SMB3_11",
         "--option=client min protocol=SMB2_02", "--option=client signing=required"],
        capture_output=True, text=True, timeout=60)
    if p.returncode != 0:
        print(p.stdout + p.stderr)
        return ""
    return p.stdout


def check_volumes(log, port):
    """The volume disk-check leaves on the scratch disk (ALPHA, /vol1) is
    shared too; the one it deleted (BETA) is not."""
    if not wait_for(log, "disk-check: done", 120):
        check(False, "disk-check finished")
        return
    check(wait_for(log, "smbd: sharing /vol1 as 'ALPHA'", 10), "volume ALPHA shared")
    # Shares follow vfs every 2 seconds.
    time.sleep(3)
    shares = list_shares(port)
    check("ALPHA" in shares and "FoddiOS volume" in shares and "BETA" not in shares,
          "volume listed, deleted one gone")
    with tempfile.TemporaryDirectory() as tmp:
        with open(os.path.join(tmp, "via-smb.txt"), "w") as f:
            f.write("Scritto sul volume via SMB\n")
        rc, out = smb(port, "get alpha.txt alpha.txt; put via-smb.txt", cwd=tmp, share="ALPHA")
        data = open(os.path.join(tmp, "alpha.txt"), "rb").read() if rc == 0 else b""
        check(rc == 0 and b"Prima partizione" in data, "file read from the volume, file written")
        if rc != 0:
            print(out)
    rc, out = smb(port, "ls", share="vol1")
    check(rc == 0 and "via-smb.txt" in out, "volume reached by its vfs name")
    rc, out = smb(port, "ls", share="BETA")
    check(rc != 0 and "BAD_NETWORK_NAME" in out, "deleted volume not reachable")


def check_users(log, port):
    """anna writes in Anna and Foto; bruno (group famiglia) reads Foto
    only; neither may open Disk."""
    try:
        users = json.load(open(log + ".users"))
    except OSError:
        check(False, "users made by webadmin-check.py")
        return
    anna, bruno = users["anna"], users["bruno"]
    shares = list_shares(port, "anna", anna)
    check("Anna" in shares and "Foto" in shares and "FoddiOS disk" not in shares, "anna lists Anna and Foto only")
    shares = list_shares(port, "bruno", bruno)
    check("Foto" in shares and "Anna" not in shares and "FoddiOS disk" not in shares, "bruno lists Foto only")
    rc, out = smb(port, "ls", user="anna", password=anna)
    check(rc != 0 and "ACCESS_DENIED" in out, "anna cannot open Disk")
    rc, out = smb(port, "ls", user="anna", password=bruno, share="Anna")
    check(rc != 0 and "LOGON_FAILURE" in out, "anna with bruno's password refused")
    with tempfile.TemporaryDirectory() as tmp:
        with open(os.path.join(tmp, "lettera.txt"), "w") as f:
            f.write("Scritto da Anna via SMB\n")
        rc, out = smb(port, "put lettera.txt; get diario.txt diario.txt; ls", cwd=tmp,
                      user="anna", password=anna, share="Anna")
        data = open(os.path.join(tmp, "diario.txt"), "rb").read() if rc == 0 else b""
        check(rc == 0 and b"Il diario di Anna" in data and "lettera.txt" in out, "anna reads and writes in Anna")
        if rc != 0:
            print(out)
        rc, out = smb(port, "get mare.txt mare.txt", cwd=tmp, user="bruno", password=bruno, share="Foto")
        data = open(os.path.join(tmp, "mare.txt"), "rb").read() if rc == 0 else b""
        check(rc == 0 and b"Foto del mare" in data, "bruno reads Foto")
        rc, out = smb(port, "put lettera.txt bruno.txt", cwd=tmp, user="bruno", password=bruno, share="Foto")
        check("ACCESS_DENIED" in out, "bruno cannot write in Foto")
        rc, out = smb(port, "del mare.txt", user="bruno", password=bruno, share="Foto")
        check("ACCESS_DENIED" in out, "bruno cannot delete in Foto")
        rc, out = smb(port, "ls", user="bruno", password=bruno, share="Anna")
        check(rc != 0 and "ACCESS_DENIED" in out, "bruno cannot open Anna")
    # The administrator opens every shared folder.
    rc, out = smb(port, "ls", share="Anna")
    check(rc == 0 and "lettera.txt" in out, "admin opens Anna")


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


def main():
    log, port = sys.argv[1], int(sys.argv[2])
    if not wait_for(log, "smbd: ready, share", 120):
        print("FAIL: smbd did not start")
        return 1

    rc, out = smb(port, "ls", password="wrong-password")
    check(rc != 0 and "LOGON_FAILURE" in out, "wrong password refused")

    shares = list_shares(port)
    check("Disk" in shares and "FoddiOS disk" in shares, "shares listed (srvsvc)")
    # Every dialect: HMAC-SHA256 signing for SMB 2, AES-CMAC for SMB 3,
    # with the pre-authentication integrity hash for 3.1.1.
    for dialect in ("SMB2_02", "SMB2_10", "SMB3_00", "SMB3_02", "SMB3_11"):
        rc, out = smb(port, "ls", dialect=dialect)
        check(rc == 0 and "hello.txt" in out, f"signed session with {dialect}")
        if rc != 0:
            print(out)
    # SMB 3.1.1 uses AES-128-GCM when the client offers it (smbclient
    # does, first); a client that only offers AES-128-CCM gets CCM.
    rc, out = smb(port, "ls", extra=("--option=client smb3 encryption algorithms=AES-128-CCM",))
    check(rc == 0 and "hello.txt" in out, "SMB3_11 session with AES-128-CCM only")
    if rc != 0:
        print(out)

    rc, out = smb(port, "ls")
    check(rc == 0 and "hello.txt" in out and "Dal web" in out, "share listed")
    # 64 MiB test disk: 129022 clusters of 512 bytes = 16127 units of 4 KiB.
    check("16127 blocks of size 4096" in out, "disk size reported")
    check("FoddiOS" not in out, "system folder hidden")
    if rc != 0:
        print(out)

    with tempfile.TemporaryDirectory() as tmp:
        rc, out = smb(port, "get hello.txt hello.txt", cwd=tmp)
        data = open(os.path.join(tmp, "hello.txt"), "rb").read() if rc == 0 else b""
        check(b"Ciao dal disco di FoddiOS!" in data, "file read")

        blob = os.urandom(200_000)
        with open(os.path.join(tmp, "archivio.bin"), "wb") as f:
            f.write(blob)
        with open(os.path.join(tmp, "leggimi.txt"), "w") as f:
            f.write("Scritto via SMB dal computer di prova\n")
        rc, out = smb(
            port,
            'mkdir "Da Windows"; cd "Da Windows"; put archivio.bin; put leggimi.txt; '
            "get archivio.bin indietro.bin",
            cwd=tmp,
        )
        back = open(os.path.join(tmp, "indietro.bin"), "rb").read() if rc == 0 else b""
        check(rc == 0 and back == blob, "200 KB file uploaded and read back")
        if rc != 0:
            print(out)

    rc, out = smb(port, 'cd "Da Windows"; rename archivio.bin copia.bin; ls')
    check(rc == 0 and "copia.bin" in out and "archivio.bin" not in out, "file renamed")
    rc, out = smb(port, 'cd "Da Windows"; del copia.bin; ls')
    check(rc == 0 and "copia.bin" not in out and "leggimi.txt" in out, "file deleted")
    rc, out = smb(port, 'rmdir "Da Windows"')
    check("NOT_EMPTY" in out, "non-empty folder kept")

    with tempfile.TemporaryDirectory() as tmp:
        rc, out = smb(port, "get FoddiOS/admin admin", cwd=tmp)
        check(not os.path.exists(os.path.join(tmp, "admin")), "system folder refused")

    check_users(log, port)
    check_volumes(log, port)

    print("smb-check: %s" % ("all checks passed" if failures == 0 else "%d failure(s)" % failures))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
