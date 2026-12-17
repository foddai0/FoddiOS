#!/usr/bin/env python3
"""Rewrite the C++ exception tables of a PE image into the FH4 format.

Visual C++ 2019 and later describe C++ exception handling with compressed
tables (`FuncInfo4`) read by `__CxxFrameHandler4` from vcruntime140_1.dll.
clang only writes the older format (`FuncInfo`, `__CxxFrameHandler3`). To
test winrun's FH4 decoder without Visual C++, this tool takes an image
built by clang and, for every function whose unwind data names the
`__CxxFrameHandler3` import thunk:

- encodes its `FuncInfo` as a `FuncInfo4` (with an IP-to-state map per
  funclet, "separated"), written into a reserved array of the image that
  starts with the signature ``FH4SPACE``;
- points its unwind data at the `__CxxFrameHandler4` import thunk and the
  new table.

The encoding follows the published description of the format (see
`userland/win/winrun/src/api/cxx.rs` and ADR-0013). Usage:

    fh4conv.py image.exe
"""

import struct
import sys

UNW_FLAG_EHANDLER = 1
UNW_FLAG_UHANDLER = 2
UNW_FLAG_CHAININFO = 4

FI4_IS_CATCH = 0x01
FI4_SEPARATED = 0x02
FI4_UNWIND_MAP = 0x08
FI4_TRY_MAP = 0x10
FI4_EHS = 0x20
FI4_NOEXCEPT = 0x40

HT4_ADJECTIVES = 0x01
HT4_TYPE = 0x02
HT4_CATCH_OBJ = 0x04


def compressed(value):
    """A compressed unsigned integer, as `Reader::unsigned` reads it."""
    if value < 0:
        raise ValueError(f"cannot compress {value}")
    for length in range(1, 5):
        if value < 1 << (7 * length):
            word = (value << length) | ((1 << (length - 1)) - 1)
            return word.to_bytes(length, "little")
    return b"\x0f" + struct.pack("<I", value)


class Image:
    def __init__(self, data):
        self.data = data
        pe = struct.unpack_from("<I", data, 0x3C)[0]
        if data[pe : pe + 4] != b"PE\0\0":
            raise ValueError("not a PE image")
        nsections, = struct.unpack_from("<H", data, pe + 6)
        opt_size, = struct.unpack_from("<H", data, pe + 20)
        opt = pe + 24
        if struct.unpack_from("<H", data, opt)[0] != 0x20B:
            raise ValueError("not a 64-bit image")
        self.dirs = [struct.unpack_from("<II", data, opt + 112 + 8 * i) for i in range(16)]
        self.sections = []
        for i in range(nsections):
            s = opt + opt_size + 40 * i
            name = data[s : s + 8].rstrip(b"\0").decode()
            vsize, va, raw_size, raw = struct.unpack_from("<IIII", data, s + 8)
            self.sections.append((name, va, max(vsize, raw_size), raw, raw_size))

    def offset(self, rva):
        for _, va, size, raw, raw_size in self.sections:
            if va <= rva < va + size:
                if rva - va >= raw_size:
                    raise ValueError(f"RVA {rva:#x} has no file data")
                return raw + rva - va
        raise ValueError(f"RVA {rva:#x} is not in a section")

    def rva_of(self, offset):
        for _, va, _, raw, raw_size in self.sections:
            if raw <= offset < raw + raw_size:
                return va + offset - raw
        raise ValueError(f"file offset {offset:#x} is not in a section")

    def u32(self, rva):
        return struct.unpack_from("<I", self.data, self.offset(rva))[0]

    def i32(self, rva):
        return struct.unpack_from("<i", self.data, self.offset(rva))[0]

    def put_u32(self, rva, value):
        struct.pack_into("<I", self.data, self.offset(rva), value)

    def cstr(self, rva):
        o = self.offset(rva)
        return bytes(self.data[o : self.data.index(b"\0", o)])

    def iat_slot(self, dll, name):
        """The RVA of the import address table slot of `dll!name`."""
        rva, _ = self.dirs[1]
        while self.u32(rva + 12):
            if self.cstr(self.u32(rva + 12)).lower() == dll:
                lookup, iat = self.u32(rva), self.u32(rva + 16)
                lookup = lookup or iat
                i = 0
                while True:
                    entry = struct.unpack_from("<Q", self.data, self.offset(lookup + 8 * i))[0]
                    if entry == 0:
                        break
                    if not entry >> 63 and self.cstr((entry & 0x7FFFFFFF) + 2) == name:
                        return iat + 8 * i
                    i += 1
            rva += 20
        raise ValueError(f"{dll.decode()}!{name.decode()} is not imported")

    def thunk(self, slot):
        """The RVA of the `jmp [slot]` import thunk."""
        for name, va, _, raw, raw_size in self.sections:
            if name != ".text":
                continue
            text = self.data[raw : raw + raw_size]
            at = text.find(b"\xff\x25")
            while at >= 0:
                disp, = struct.unpack_from("<i", text, at + 2)
                if va + at + 6 + disp == slot:
                    return va + at
                at = text.find(b"\xff\x25", at + 1)
        raise ValueError(f"no import thunk for slot {slot:#x}")


def read_funcinfo(img, rva):
    magic = img.u32(rva) & 0x1FFFFFFF
    if not 0x19930520 <= magic <= 0x19930522:
        raise ValueError(f"bad FuncInfo magic at {rva:#x}")
    max_state = img.i32(rva + 4)
    unwind_map, ntry, try_map = img.u32(rva + 8), img.u32(rva + 12), img.u32(rva + 16)
    nip, ip_map = img.u32(rva + 20), img.u32(rva + 24)
    flags = img.u32(rva + 36) if magic >= 0x19930522 else 0
    unwind = [(img.i32(unwind_map + 8 * i), img.u32(unwind_map + 8 * i + 4)) for i in range(max_state)]
    tries = []
    for i in range(ntry):
        t = try_map + 20 * i
        count, array = img.u32(t + 12), img.u32(t + 16)
        handlers = []
        for j in range(count):
            h = array + 20 * j
            handlers.append(
                {
                    "adjectives": img.u32(h),
                    "type": img.u32(h + 4),
                    "catch_obj": img.i32(h + 8),
                    "funclet": img.u32(h + 12),
                    "frame": img.u32(h + 16),
                }
            )
        tries.append((img.i32(t), img.i32(t + 4), img.i32(t + 8), handlers))
    ip = [(img.u32(ip_map + 8 * i), img.i32(ip_map + 8 * i + 4)) for i in range(nip)]
    return {"unwind": unwind, "tries": tries, "ip": ip, "flags": flags}


class Space:
    """The reserved array the new tables go into."""

    def __init__(self, img, size):
        at = img.data.find(b"FH4SPACE\0")
        if at < 0:
            raise ValueError("no FH4SPACE array in the image")
        self.img, self.rva, self.used, self.size = img, img.rva_of(at), 16, size

    def put(self, blob):
        if self.used + len(blob) > self.size:
            raise ValueError("the FH4SPACE array is too small")
        rva = self.rva + self.used
        o = self.img.offset(rva)
        self.img.data[o : o + len(blob)] = blob
        self.used += len(blob)
        return rva


def encode_unwind(unwind):
    out = bytearray(compressed(len(unwind)))
    offsets = []
    for state, (next_state, action) in enumerate(unwind):
        offsets.append(len(out))
        if next_state >= state:
            raise ValueError(f"state {state} unwinds forward to {next_state}")
        target = 0 if next_state < 0 else offsets[next_state]
        kind = 3 if action else 0
        out += compressed(((offsets[state] - target) << 2) | kind)
        if action:
            out += struct.pack("<I", action)
    return bytes(out)


def encode_handlers(handlers):
    out = bytearray(compressed(len(handlers)))
    for h in handlers:
        flags = (
            (HT4_ADJECTIVES if h["adjectives"] else 0)
            | (HT4_TYPE if h["type"] else 0)
            | (HT4_CATCH_OBJ if h["catch_obj"] else 0)
        )
        out.append(flags)
        if h["adjectives"]:
            out += compressed(h["adjectives"])
        if h["type"]:
            out += struct.pack("<I", h["type"])
        if h["catch_obj"]:
            out += compressed(h["catch_obj"])
        out += struct.pack("<I", h["funclet"])
    return bytes(out)


def encode_ip(ip, begin, end):
    """The IP-to-state map of one function or funclet."""
    entries = [(a, s) for a, s in ip if begin <= a < end]
    before = [s for a, s in ip if a < begin]
    if (not entries or entries[0][0] > begin) and before:
        # The state the FH3 map gives at the start: its last earlier entry.
        entries.insert(0, (begin, before[-1]))
    out = bytearray(compressed(len(entries)))
    at = begin
    for a, s in entries:
        out += compressed(a - at) + compressed(s + 1)
        at = a
    return bytes(out)


def convert(path):
    img = Image(bytearray(open(path, "rb").read()))
    fh3 = img.thunk(img.iat_slot(b"vcruntime140.dll", b"__CxxFrameHandler3"))
    fh4 = img.thunk(img.iat_slot(b"vcruntime140_1.dll", b"__CxxFrameHandler4"))
    space = Space(img, 16384)
    # The functions whose language handler is __CxxFrameHandler3, grouped by
    # their FuncInfo: (begin, end, unwind info, handler slot).
    groups = {}
    seen = set()
    pdata, psize = img.dirs[3]
    for i in range(psize // 12):
        begin, end, info = struct.unpack_from("<III", img.data, img.offset(pdata + 12 * i))
        if info & 1 or info in seen:
            continue
        flags = img.data[img.offset(info)] >> 3
        if flags & UNW_FLAG_CHAININFO or not flags & (UNW_FLAG_EHANDLER | UNW_FLAG_UHANDLER):
            continue
        ncodes = img.data[img.offset(info) + 2]
        slot = info + 4 + 2 * ((ncodes + 1) & ~1)
        if img.u32(slot) != fh3:
            continue
        seen.add(info)
        groups.setdefault(img.u32(slot + 4), []).append((begin, end, slot))
    converted = 0
    for fi_rva, funcs in groups.items():
        fi = read_funcinfo(img, fi_rva)
        unwind = space.put(encode_unwind(fi["unwind"])) if fi["unwind"] else 0
        try_map = 0
        catches = {}
        if fi["tries"]:
            blob = bytearray(compressed(len(fi["tries"])))
            for low, high, catch_high, handlers in fi["tries"]:
                array = space.put(encode_handlers(handlers))
                blob += compressed(low) + compressed(high) + compressed(catch_high)
                blob += struct.pack("<I", array)
                for h in handlers:
                    catches[h["funclet"]] = h["frame"]
            try_map = space.put(bytes(blob))
        table = bytearray(compressed(len(funcs)))
        for begin, end, _ in funcs:
            table += struct.pack("<II", begin, space.put(encode_ip(fi["ip"], begin, end)))
        ip_map = space.put(bytes(table))
        for begin, _, slot in funcs:
            header = FI4_SEPARATED
            header |= FI4_UNWIND_MAP if unwind else 0
            header |= FI4_TRY_MAP if try_map else 0
            header |= FI4_EHS if fi["flags"] & 1 else 0
            header |= FI4_NOEXCEPT if fi["flags"] & 4 else 0
            header |= FI4_IS_CATCH if begin in catches else 0
            blob = bytearray([header])
            if unwind:
                blob += struct.pack("<I", unwind)
            if try_map:
                blob += struct.pack("<I", try_map)
            blob += struct.pack("<I", ip_map)
            if begin in catches:
                blob += compressed(catches[begin])
            img.put_u32(slot, fh4)
            img.put_u32(slot + 4, space.put(bytes(blob)))
            converted += 1
    if not converted:
        raise ValueError("no function uses __CxxFrameHandler3")
    open(path, "wb").write(img.data)
    print(f"fh4conv: {path}: {converted} functions in {len(groups)} groups, {space.used} bytes of tables")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    try:
        convert(sys.argv[1])
    except ValueError as e:
        sys.exit(f"fh4conv: {sys.argv[1]}: {e}")
