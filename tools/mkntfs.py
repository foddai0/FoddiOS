#!/usr/bin/env python3
"""Makes the NTFS test disk (ADR-0108): our own small volume, for `make
test` and the tests of libc/ntfs, so that no other software is needed.

The volume holds the files of files() below, stored in each of the ways
the reader knows: in the file record, in pieces, with holes, compressed,
in a directory of several levels, over several file records. It is meant
to be read only: there is no log and no security data in it.

Usage: tools/mkntfs.py volume <out.img>   the volume alone
       tools/mkntfs.py disk <out.img> [label]   in the partition of a GPT disk
       tools/mkntfs.py tree <directory>   the same files, to compare with
"""
import os
import random
import struct
import sys
import uuid
import zlib

SECTOR, CLUSTER, RECORD, BLOCK = 512, 4096, 1024, 4096
CLUSTERS = 4096  # 16 MiB
UNIT = 16  # clusters compressed together
LABEL = "Disco Windows"
# 2026-12-21 10:30:00 UTC, in 100 ns units since 1601.
TIME = (1797849000 + 11644473600) * 10**7

DIRECTORY, HIDDEN_SYSTEM = 0x10000000, 0x06
COMPRESSED, SPARSE, ENCRYPTED, REPARSE = 0x800, 0x200, 0x4000, 0x400


def files():
    """Path -> (contents, how it is stored)."""
    r = random.Random(37)
    words = [b"disco", b"cartella", b"file", b"Windows", b"FoddiOS", b"legge", b"soltanto"]
    text = b" ".join(r.choice(words) for _ in range(40000))
    big = bytes(i % 251 for i in range(200000))
    out = {
        "leggimi.txt": (b"Scritto su un disco Windows\n", "resident"),
        "vuoto.txt": (b"", "resident"),
        "Documenti/grande.bin": (big, "plain"),
        "Documenti/a pezzi.bin": (r.randbytes(300 * CLUSTER - 77), "pieces"),
        "Documenti/compresso.txt": (text[:200001], "compressed"),
        # A unit of zeros, one that does not shrink, one that does.
        "Documenti/misto.bin": (bytes(65536) + r.randbytes(65536) + text[:70000], "compressed"),
        "Documenti/buchi.bin": (b"inizio" + bytes(400000) + b"fine", "sparse"),
        "Documenti/Città già vista 日本.txt": ("Perché no?\n".encode(), "resident"),
        # Only its first 5000 bytes were ever written.
        "Documenti/non scritto.bin": (big[:5000] + bytes(20000), "short"),
    }
    for i in range(1200):
        out[f"Molti/File numero {i:04} di una cartella grande.txt"] = (b"%d\n" % i, "resident")
    return out


# What the reader must refuse instead of giving wrong bytes.
REFUSED = {"segreto.txt": "encrypted", "collegamento": "link", "altrove.dll": "elsewhere"}


def pad(b, n):
    return b + bytes(-len(b) % n)


def upcase():
    """Capitals of every UTF-16 unit, where that is one unit."""
    table = []
    for i in range(65536):
        c = i if 0xD800 <= i < 0xE000 else ord(chr(i).upper()) if len(chr(i).upper()) == 1 else i
        table.append(c if c < 65536 else i)
    return table


UPCASE = upcase()


def units(name):
    raw = name.encode("utf-16-le")
    return struct.unpack(f"<{len(raw) // 2}H", raw)


def collate(name):
    return [UPCASE[u] for u in units(name)], units(name)


def protect(b, at, count_at):
    """The update sequence: the last two bytes of each 512 move to `at`."""
    b = bytearray(b)
    n = len(b) // 512
    struct.pack_into("<HH", b, count_at, at, n + 1)
    struct.pack_into("<H", b, at, 0x0137)
    for i in range(n):
        end = i * 512 + 510
        b[at + 2 + 2 * i : at + 4 + 2 * i] = b[end : end + 2]
        struct.pack_into("<H", b, end, 0x0137)
    return bytes(b)


def lznt1(data):
    """Compresses a unit; None when it does not get smaller."""
    out = b""
    for start in range(0, len(data), 4096):
        chunk = data[start : start + 4096]
        body, group, flags, n = b"", b"", 0, 0
        seen = {}
        i = 0
        while i < len(chunk):
            m = max(4, (i - 1).bit_length()) if i else 4
            longest = min((1 << (16 - m)) + 2, len(chunk) - i)
            at, length = seen.get(chunk[i : i + 3]), 0
            if at is not None and i - at <= 1 << m:
                while length < longest and chunk[at + length] == chunk[i + length]:
                    length += 1
            if length >= 3:
                group += struct.pack("<H", (i - at - 1) << (16 - m) | (length - 3))
                flags |= 1 << n
            else:
                length = 1
                group += chunk[i : i + 1]
            for k in range(i, i + length):
                seen[chunk[k : k + 3]] = k
            i += length
            n += 1
            if n == 8 or i == len(chunk):
                body += bytes([flags]) + group
                group, flags, n = b"", 0, 0
        if len(body) < 4096:
            out += struct.pack("<H", 0xB000 | len(body) - 1) + body
        else:
            out += struct.pack("<H", 0x3000 | len(chunk) - 1) + chunk
    out += b"\0\0"
    return out if len(out) <= len(data) - CLUSTER else None


def signed(n):
    size = 1
    while not -(1 << (8 * size - 1)) <= n < 1 << (8 * size - 1):
        size += 1
    return n.to_bytes(size, "little", signed=True)


def pairs(runs):
    """Mapping pairs of (clusters, place or None) runs."""
    out, last = b"", 0
    for count, lcn in runs:
        c = signed(count)
        p = b"" if lcn is None else signed(lcn - last)
        out += bytes([len(c) | len(p) << 4]) + c + p
        last = last if lcn is None else lcn
    return out + b"\0"


def attribute(kind, form, name="", flags=0):
    """An attribute record; `form` is bytes, or the fields of one stored
    in clusters: (runs, lowest cluster, size, valid size, unit)."""
    raw = name.encode("utf-16-le")
    if isinstance(form, bytes):
        at = 24 + len(pad(raw, 8))
        body = struct.pack("<IHH", len(form), at, 0) + pad(raw, 8) + form
    else:
        runs, lowest, size, valid, unit = form
        count = sum(n for n, _ in runs)
        real = sum(n for n, at in runs if at is not None)
        head = 72 if unit else 64
        body = struct.pack("<QqHHI", lowest, lowest + count - 1, head + len(pad(raw, 8)), unit, 0)
        body += struct.pack("<QQQ", count * CLUSTER, size, valid)
        body += struct.pack("<Q", real * CLUSTER) if unit else b""
        body += pad(raw, 8) + pairs(runs)
        at = head
    name_at = 24 if isinstance(form, bytes) else at
    body = pad(body, 8)
    return struct.pack(
        "<IIBBHHH", kind, 16 + len(body), not isinstance(form, bytes), len(raw) // 2, name_at, flags, 0
    ) + body


class Volume:
    def __init__(self):
        self.data = bytearray(CLUSTERS * CLUSTER)
        self.used = bytearray(CLUSTERS)
        self.records = {}
        self.next = 24
        self.place(0, 2)  # the boot sector

    def place(self, at, count):
        assert not any(self.used[at : at + count]), "cluster used twice"
        self.used[at : at + count] = b"\1" * count
        return at

    def room(self, count, start=700):
        """The first free run of `count` clusters."""
        at = self.used.find(bytes(count), start)
        assert at >= 0, "the volume is full"
        return self.place(at, count)

    def store(self, data, at=None):
        data = pad(data, CLUSTER)
        count = len(data) // CLUSTER
        at = self.room(count) if at is None else self.place(at, count)
        self.data[at * CLUSTER : (at + count) * CLUSTER] = data
        return at

    def new(self):
        self.next += 1
        return self.next - 1

    def record(self, number, attributes, flags=1, base=0):
        body = b"".join(attributes) + b"\xff\xff\xff\xff\0\0\0\0"
        links = 0 if base else 1
        head = struct.pack(
            "<4sHHQHHHHIIQHHI", b"FILE", 0, 0, 0, self.sequence(number), links, 56, flags,
            56 + len(body), RECORD, base, 100, 0, number,
        )
        whole = pad(head, 56) + body
        assert len(whole) <= RECORD, f"record {number} is too long: {len(whole)}"
        self.records[number] = protect(whole.ljust(RECORD, b"\0"), 48, 4)

    @staticmethod
    def sequence(number):
        return number if 0 < number < 16 else 1

    def reference(self, number):
        return number | self.sequence(number) << 48

    def name(self, parent, name, size, flags, space=1):
        u = name.encode("utf-16-le")
        return struct.pack(
            "<QQQQQQQIIBB", self.reference(parent), TIME, TIME, TIME, TIME,
            -(-size // CLUSTER) * CLUSTER, size, flags, 0, len(u) // 2, space,
        ) + u

    @staticmethod
    def info(flags):
        return struct.pack("<QQQQIIIIII", TIME, TIME, TIME, TIME, flags, 0, 0, 0, 0, 0) + bytes(16)

    def contents(self, data, how):
        """The $DATA attributes for `data`: more than one when they do not
        fit one record. And the flags of the file."""
        size = len(data)
        if how == "resident":
            return [attribute(0x80, data)], 0
        if isinstance(how, int):
            # Already there, from this cluster on.
            return [attribute(0x80, ([(-(-size // CLUSTER), how)], 0, size, size, 0))], 0
        if how in ("plain", "encrypted"):
            at = self.store(data)
            flag = ENCRYPTED if how == "encrypted" else 0
            count = -(-size // CLUSTER)
            return [attribute(0x80, ([(count, at)], 0, size, size, 0), flags=flag)], flag
        if how == "short":
            at = self.store(data[:5000] + b"\xee" * (size - 5000))
            return [attribute(0x80, ([(-(-size // CLUSTER), at)], 0, size, 5000, 0))], 0
        if how == "sparse":
            runs = []
            for i in range(0, size, CLUSTER):
                part = data[i : i + CLUSTER]
                runs.append((1, self.store(part) if any(part) else None))
            joined = []
            for n, at in runs:
                if at is None and joined and joined[-1][1] is None:
                    joined[-1] = (joined[-1][0] + 1, None)
                else:
                    joined.append((n, at))
            return [attribute(0x80, (joined, 0, size, size, 4), flags=0x8000)], SPARSE
        if how == "compressed":
            runs = []
            for i in range(0, size, UNIT * CLUSTER):
                part = data[i : i + UNIT * CLUSTER].ljust(UNIT * CLUSTER, b"\0")
                if not any(part):
                    runs.append((UNIT, None))
                    continue
                small = lznt1(part)
                at = self.store(small or part)
                count = -(-len(small or part) // CLUSTER)
                runs.append((count, at))
                if count < UNIT:
                    runs.append((UNIT - count, None))
            return [attribute(0x80, (runs, 0, size, size, 4), flags=1)], COMPRESSED
        assert how == "pieces"
        # Every second cluster, backwards: 300 pieces in several records.
        count = -(-size // CLUSTER)
        base = 3300
        places = [base + 2 * (i ^ 1) for i in range(count)]
        for i, at in enumerate(places):
            self.store(data[i * CLUSTER : (i + 1) * CLUSTER], at)
        out = []
        for first in range(0, count, 120):
            part = [(1, p) for p in places[first : first + 120]]
            form = (part, first, size, size, 0) if first == 0 else (part, first, 0, 0, 0)
            out.append(attribute(0x80, form))
        return out, 0

    def file(self, parent, name, data, how, number=None, space=1, extra=(), flags=0):
        number = self.new() if number is None else number
        parts, own = self.contents(data, how)
        flags |= own
        key = self.name(parent, name, len(data), flags, space)
        head = [attribute(0x10, self.info(flags))]
        names = [attribute(0x30, key)]
        if len(parts) == 1:
            self.record(number, head + names + parts + list(extra))
        else:
            # An attribute list, and a record for each part.
            entries = [(0x10, 0, number), (0x30, 0, number)]
            for part in parts:
                other = self.new()
                self.record(other, [part], base=self.reference(number))
                entries.append((0x80, struct.unpack_from("<Q", part, 16)[0], other))
            listed = b"".join(
                struct.pack("<IHBBQQH", kind, 32, 0, 26, lowest, self.reference(n), 0) + bytes(6)
                for kind, lowest, n in entries
            )
            self.record(number, head + [attribute(0x20, listed)] + names)
        return number, key

    def directory(self, number, parent, name, children, flags=0):
        """A directory with `children`: (record, name key) pairs."""
        key = self.name(parent, name, 0, DIRECTORY | flags)
        order = sorted(children, key=lambda c: collate(c[1][66:].decode("utf-16-le")))
        entries = [(self.reference(n), k, None) for n, k in order]
        blocks = []

        def node(entries, last, header, start):
            out = b""
            for ref, k, child in entries + [(0, b"", last)]:
                body = pad(struct.pack("<QHHI", ref, 0, len(k), 0) + k, 8)
                body += b"" if child is None else struct.pack("<Q", child)
                kind = (child is not None) | (2 if not k else 0)
                out += body[:8] + struct.pack("<HHH", len(body), len(k), kind) + body[14:]
            size = start + len(out)
            has = any(c is not None for _, _, c in entries) or last is not None
            return struct.pack("<IIII", start, size, max(size, header), has) + bytes(start - 16) + out

        def length(entries):
            return sum(len(pad(bytes(16) + k, 8)) + 8 for _, k, _ in entries) + 24

        last = None
        while length(entries) > 500:
            # Full blocks; the name between two of them goes one level up.
            up, group = [], []
            for i, e in enumerate(entries):
                if length(group + [e]) > BLOCK - 64 and i < len(entries) - 1:
                    vcn = len(blocks)
                    blocks.append(node(group, e[2], BLOCK - 24, 40))
                    up.append((e[0], e[1], vcn))
                    group = []
                else:
                    group.append(e)
            blocks.append(node(group, last, BLOCK - 24, 40))
            entries, last = up, len(blocks) - 1
        root = struct.pack("<IIIBBH", 0x30, 1, BLOCK, 1, 0, 0) + node(entries, last, 0, 16)
        parts = [attribute(0x10, self.info(flags)), attribute(0x30, key), attribute(0x90, root, "$I30")]
        if blocks:
            whole = b""
            for vcn, b in enumerate(blocks):
                b = (struct.pack("<4sHHQQ", b"INDX", 0, 0, 0, vcn) + b).ljust(BLOCK, b"\0")
                whole += protect(b, 40, 4)
            # A block that is not in use any more, with what it held.
            whole += whole[-BLOCK:]
            count = len(whole) // CLUSTER
            at = self.store(whole)
            parts.append(attribute(0xA0, ([(count, at)], 0, len(whole), len(whole), 0), "$I30"))
            bits = pad(((1 << len(blocks)) - 1).to_bytes(len(blocks) // 8 + 1, "little"), 8)
            parts.append(attribute(0xB0, bits, "$I30"))
        self.record(number, parts, flags=3)
        return number, key

    def finish(self):
        names = ["$MFT", "$MFTMirr", "$LogFile", "$Volume", "$AttrDef", ".", "$Bitmap", "$Boot",
                 "$BadClus", "$Secure", "$UpCase", "$Extend"]
        hidden = HIDDEN_SYSTEM
        top, folders = [], {}
        for path, (data, how) in files().items():
            folder, _, name = path.rpartition("/")
            if folder and folder not in folders:
                folders[folder] = (self.new(), [])
            number, children = folders.get(folder, (5, top))
            children.append(self.file(number, name, data, how))
        for folder, (number, children) in folders.items():
            top.append(self.directory(number, 5, folder, children))
        # A second name of the 8.3 kind, which listings leave out.
        top.append((top[0][0], self.name(5, "LEGGIM~1.TXT", 28, 0, 2)))
        for name, how in REFUSED.items():
            if how == "encrypted":
                top.append(self.file(5, name, b"x" * 600, "encrypted"))
                continue
            tag = 0xA000000C if how == "link" else 0x80000017
            point = attribute(0xC0, struct.pack("<IHH", tag, 8, 0) + bytes(8))
            top.append(self.file(5, name, b"", "resident", extra=[point], flags=REPARSE))

        def system(number, how="resident", data=b"", extra=()):
            top.append(self.file(5, names[number], data, how, number, 3, extra, hidden))

        mirror = self.place(CLUSTERS // 2, 1)
        system(1, mirror, bytes(CLUSTER))
        system(7, 0, bytes(2 * CLUSTER))
        for number in (2, 4, 8, 9):
            system(number)
        info = struct.pack("<QBBHI", 0, 3, 1, 0, 0)
        name = attribute(0x60, LABEL.encode("utf-16-le"))
        self.records[3] = None
        number, key = self.file(5, "$Volume", b"", "resident", 3, 3, (), hidden)
        self.record(3, [attribute(0x10, self.info(hidden)), attribute(0x30, key), name, attribute(0x70, info)])
        top.append((number, key))
        system(10, "plain", struct.pack("<65536H", *UPCASE))
        top.append(self.directory(11, 5, "$Extend", [], hidden))

        # The MFT in two far pieces; the first holds the first 16 records.
        count = self.next + 8
        size = -(-count * RECORD // CLUSTER)
        pieces = [(8, self.place(4, 8)), (size - 8, self.room(size - 8))]
        bits = bytearray(size * 4 // 8 + 8)
        for n in list(self.records) + [0, 5, 6]:
            bits[n // 8] |= 1 << n % 8
        bitmap = attribute(0xB0, bytes(pad(bytes(bits), 8)))
        bytes_ = size * CLUSTER
        key = self.name(5, "$MFT", bytes_, hidden, 3)
        mft = attribute(0x80, (pieces, 0, bytes_, bytes_, 0))
        top.append((0, key))
        mapped = self.room(1)
        at = attribute(0x80, ([(1, mapped)], 0, CLUSTERS // 8, CLUSTERS // 8, 0))
        bitmap_key = self.name(5, "$Bitmap", CLUSTERS // 8, hidden, 3)
        self.record(6, [attribute(0x10, self.info(hidden)), attribute(0x30, bitmap_key), at])
        top.append((6, bitmap_key))
        top.append((5, self.name(5, ".", 0, DIRECTORY | hidden, 3)))
        self.directory(5, 5, ".", top, hidden)
        if len(bitmap) > 400:
            where = self.store(bytes(bits))
            n = -(-len(bits) // CLUSTER)
            bitmap = attribute(0xB0, ([(n, where)], 0, len(bits), len(bits), 0))
        self.record(0, [attribute(0x10, self.info(hidden)), attribute(0x30, key), mft, bitmap])

        table = bytearray(bytes_)
        for n in range(bytes_ // RECORD):
            if n not in self.records:
                # Never used, or freed: whatever is in it is not a file.
                self.record(n, [], flags=0)
            table[n * RECORD : (n + 1) * RECORD] = self.records[n]
        done = 0
        for n, at in pieces:
            self.data[at * CLUSTER : (at + n) * CLUSTER] = table[done : done + n * CLUSTER]
            done += n * CLUSTER
        self.data[mirror * CLUSTER : (mirror + 1) * CLUSTER] = table[:CLUSTER]
        for i in range(CLUSTERS):
            self.data[mapped * CLUSTER + i // 8] |= self.used[i] << i % 8
        boot = struct.pack(
            "<3s8sHBHBHHBHHHIIIQQQbxxxbxxxQI", b"\xeb\xfe\x90", b"NTFS    ", SECTOR, CLUSTER // SECTOR,
            0, 0, 0, 0, 0xF8, 0, 63, 255, 0, 0, 0x800080, CLUSTERS * CLUSTER // SECTOR, 4, mirror,
            -10, 1, 0x37F0DD105, 0,
        )
        self.data[:512] = boot.ljust(510, b"\0") + b"\x55\xaa"
        # The copy of the boot sector goes right after the last cluster.
        return bytes(self.data) + bytes(self.data[:512])


def disk(volume):
    """A GPT disk with the volume in its one partition, at 1 MiB."""
    first, sectors = 2048, len(volume) // SECTOR
    total = first + sectors + 2048
    basic = uuid.UUID("ebd0a0a2-b9e5-4433-87c0-68b6b72699c7").bytes_le
    ids = [uuid.uuid5(uuid.NAMESPACE_DNS, n).bytes_le for n in ("disk.ntfs.test", "part.ntfs.test")]
    name = "Basic data partition".encode("utf-16-le").ljust(72, b"\0")
    entry = basic + ids[1] + struct.pack("<QQQ", first, first + sectors - 1, 0) + name
    entries = entry.ljust(128 * 128, b"\0")

    def header(at, other, table):
        def pack(crc):
            return struct.pack(
                "<8sIIIIQQQQ16sQIII", b"EFI PART", 0x10000, 92, crc, 0, at, other, 34, total - 34,
                ids[0], table, 128, 128, zlib.crc32(entries),
            )
        return pack(zlib.crc32(pack(0))).ljust(SECTOR, b"\0")

    mbr = bytes(446) + struct.pack("<B3sB3sII", 0, b"\0\2\0", 0xEE, b"\xff\xff\xff", 1, total - 1)
    out = mbr.ljust(510, b"\0") + b"\x55\xaa" + header(1, total - 1, 2) + entries
    out = out.ljust(first * SECTOR, b"\0") + volume
    out = out.ljust((total - 33) * SECTOR, b"\0") + entries + header(total - 1, 1, total - 33)
    return out


def main():
    global LABEL
    what, out, *label = sys.argv[1:]
    LABEL = label[0] if label else LABEL
    if what == "tree":
        for path, (data, _) in files().items():
            path = os.path.join(out, path)
            os.makedirs(os.path.dirname(path), exist_ok=True)
            with open(path, "wb") as f:
                f.write(data)
        return
    volume = Volume().finish()
    with open(out, "wb") as f:
        f.write(disk(volume) if what == "disk" else volume)


main()
