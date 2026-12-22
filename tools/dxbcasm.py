#!/usr/bin/env python3
"""A small assembler for Direct3D shader bytecode (DXBC, Shader Model 4).

Test programs on FoddiOS need compiled shaders, and the HLSL compiler
runs only on Windows. This tool writes the bytecode of the shaders in a
text file, in the assembly syntax Microsoft documents for Shader Model 4
(``dcl_input v0.xy``, ``mad r0.xyz, v1.xyzx, cb0[0].xyzx, l(0.5, 0.5, 0.5, 0)``),
into a C header of byte arrays. Written from Microsoft's public
documentation of the tokenized program format and the assembly
instructions; the container and signature layouts are the interface facts
published in Microsoft's open-source DirectXShaderCompiler
(DxilContainer.h), no code copied (ADR-0090). The container's checksum is
left zero: FoddiOS does not check it, so the blobs are for FoddiOS tests
only and are not valid on Windows.

Usage: dxbcasm.py shaders.dxasm out.h

The input holds shaders between ``shader NAME vs_4_0`` (or ``ps_4_0``) and
``end``; signature lines come first in each:

    isgn POSITION 0 v0 xyz float
    osgn SV_Position 0 o0 xyzw float position
"""

import re
import struct
import sys

OPCODES = {
    "add": 0, "and": 1, "break": 2, "breakc": 3, "continue": 7, "continuec": 8,
    "deriv_rtx": 11, "deriv_rty": 12, "discard": 13, "div": 14, "dp2": 15,
    "dp3": 16, "dp4": 17, "else": 18, "endif": 21, "endloop": 22, "eq": 24,
    "exp": 25, "frc": 26, "ftoi": 27, "ftou": 28, "ge": 29, "iadd": 30, "if": 31,
    "ieq": 32, "ige": 33, "ilt": 34, "imad": 35, "imax": 36, "imin": 37,
    "imul": 38, "ine": 39, "ineg": 40, "ishl": 41, "ishr": 42, "itof": 43,
    "log": 47, "loop": 48, "lt": 49, "mad": 50, "min": 51, "max": 52, "mov": 54,
    "movc": 55, "mul": 56, "ne": 57, "nop": 58, "not": 59, "or": 60, "ret": 62,
    "retc": 63, "round_ne": 64, "round_ni": 65, "round_pi": 66, "round_z": 67,
    "rsq": 68, "sqrt": 75, "sincos": 77, "udiv": 78, "ult": 79, "uge": 80,
    "umul": 81, "umad": 82, "umax": 83, "umin": 84, "ushr": 85, "utof": 86,
    "xor": 87, "ld": 45, "resinfo": 61, "sample": 69, "sample_c": 70,
    "sample_c_lz": 71, "sample_l": 72, "sample_d": 73, "sample_b": 74,
}
DCL = {
    "dcl_resource_texture2d": 88, "dcl_resource_texture2darray": 88,
    "dcl_sampler": 90, "dcl_constantbuffer": 89, "dcl_input": 95, "dcl_input_sgv": 96,
    "dcl_input_siv": 97, "dcl_input_ps": 98, "dcl_input_ps_sgv": 99,
    "dcl_input_ps_siv": 100, "dcl_output": 101, "dcl_output_sgv": 102,
    "dcl_output_siv": 103, "dcl_temps": 104, "dcl_globalflags": 106,
}
NAMES = {
    "position": 1, "clip_distance": 2, "cull_distance": 3,
    "rendertarget_array_index": 4, "viewport_array_index": 5, "vertex_id": 6,
    "primitive_id": 7, "instance_id": 8, "is_front_face": 9, "sampleindex": 10,
}
INTERPOLATION = {
    "constant": 1, "linear": 2, "linear_centroid": 3, "linear_noperspective": 4,
    "linear_noperspective_centroid": 5, "linear_sample": 6,
    "linear_noperspective_sample": 7,
}
TYPES = {"uint": 1, "int": 2, "float": 3}
REGS = {"r": 0, "v": 1, "o": 2, "x": 3, "s": 6, "t": 7, "cb": 8, "icb": 9}
RETURN_TYPES = {"unorm": 1, "snorm": 2, "sint": 3, "uint": 4, "float": 5}
RESINFO_TYPES = {"": 0, "_rcpfloat": 1, "_uint": 2}
COMP = "xyzw"


class Error(Exception):
    pass


def split_operands(text):
    """Splits at commas outside parentheses and brackets."""
    out, depth, cur = [], 0, ""
    for ch in text:
        if ch in "([":
            depth += 1
        elif ch in ")]":
            depth -= 1
        if ch == "," and depth == 0:
            out.append(cur.strip())
            cur = ""
        else:
            cur += ch
    if cur.strip():
        out.append(cur.strip())
    return out


def number(s):
    s = s.strip()
    if re.fullmatch(r"[-+]?0x[0-9a-fA-F]+", s):
        return int(s, 16) & 0xFFFFFFFF
    if re.search(r"[.eE]|inf|nan", s):
        return struct.unpack("<I", struct.pack("<f", float(s)))[0]
    return int(s) & 0xFFFFFFFF


def operand(text, dest):
    """The tokens of one operand."""
    neg = text.startswith("-")
    if neg:
        text = text[1:]
    ab = text.startswith("|") and text.endswith("|")
    if ab:
        text = text[1:-1]
    m = re.fullmatch(r"l\((.*)\)", text)
    if m:
        vals = [number(v) for v in m.group(1).split(",")]
        if len(vals) not in (1, 4):
            raise Error("an immediate has 1 or 4 values: " + text)
        comps = 1 if len(vals) == 1 else 2
        tok = comps | (4 << 12)
        if comps == 2:
            tok |= (1 << 2) | (0xE4 << 4)
        return modifiers(tok, neg, ab) + vals
    m = re.fullmatch(r"(oDepth|null)(?:\.(\w+))?", text)
    if m:
        ty = 12 if m.group(1) == "oDepth" else 13
        return modifiers((1 if ty == 12 else 0) | (ty << 12), neg, ab)
    m = re.fullmatch(r"([a-z]+)(\d+)((?:\[[^\]]+\])*)(?:\.([xyzw]+))?", text)
    if not m:
        raise Error("cannot read operand " + text)
    kind, reg, rest, comps = m.groups()
    if kind not in REGS:
        raise Error("unknown register " + text)
    indices = [("imm", int(reg))]
    for ix in re.findall(r"\[([^\]]+)\]", rest):
        rel = re.fullmatch(r"(\w+\.[xyzw])(?:\s*\+\s*(\d+))?", ix.strip())
        if rel and not ix.strip().isdigit():
            indices.append(("rel", rel.group(1), int(rel.group(2) or 0)))
        else:
            indices.append(("imm", int(ix)))
    if kind == "s":
        return modifiers((6 << 12) | (1 << 20), neg, ab) + [int(reg)]
    tok = 2 | (REGS[kind] << 12) | (len(indices) << 20)
    if dest:
        mask = sum(1 << COMP.index(c) for c in (comps or "xyzw"))
        tok |= mask << 4
    elif comps and len(comps) == 1:
        tok |= (2 << 2) | (COMP.index(comps) << 4)
    else:
        sw = comps or "xyzw"
        if len(sw) != 4:
            raise Error("a source swizzle has 1 or 4 components: " + text)
        tok |= (1 << 2) | (sum(COMP.index(c) << (2 * i) for i, c in enumerate(sw)) << 4)
    words = []
    for d, ix in enumerate(indices):
        if ix[0] == "imm":
            words.append(ix[1])
        else:
            if ix[2]:
                tok |= 3 << (22 + 3 * d)
                words.append(ix[2])
            else:
                tok |= 2 << (22 + 3 * d)
            words += operand(ix[1], False)
    return modifiers(tok, neg, ab) + words


def modifiers(tok, neg, ab):
    if not (neg or ab):
        return [tok]
    mod = (1 if neg else 0) | (2 if ab else 0)
    return [tok | 0x80000000, 1 | (mod << 6)]


def instruction(line):
    head, _, rest = line.partition(" ")
    ops = split_operands(rest)
    name = head.lower()
    sat = name.endswith("_sat")
    if sat:
        name = name[:-4]
    controls = 0
    if sat:
        controls |= 1 << 13
    for test in ("_nz", "_z"):
        if name.endswith(test) and name[: -len(test)] in OPCODES:
            if test == "_nz":
                controls |= 1 << 18
            name = name[: -len(test)]
            break
    if name == "dcl_temps":
        return [DCL[name] | (2 << 24), int(ops[0])]
    if name == "dcl_globalflags":
        return [DCL[name] | (1 << 11) | (1 << 24)]
    if name.startswith("dcl_resource_"):
        # dcl_resource_texture2d (float,float,float,float) t0
        m = re.fullmatch(r"\(([a-z,]+)\)\s+t(\d+)", rest.strip())
        if not m:
            raise Error("dcl_resource_texture2d (type,type,type,type) tN")
        kinds = m.group(1).split(",")
        ret = sum(RETURN_TYPES[k] << (4 * i) for i, k in enumerate(kinds))
        dim = 3 if name.endswith("texture2d") else 5
        body = [(7 << 12) | (1 << 20), int(m.group(2)), ret]
        return [88 | (dim << 11) | ((1 + len(body)) << 24)] + body
    if name == "dcl_sampler":
        m = re.fullmatch(r"s(\d+)\s*,\s*mode_(default|comparison)", rest.strip())
        if not m:
            raise Error("dcl_sampler sN, mode_default")
        mode = 1 if m.group(2) == "comparison" else 0
        return [90 | (mode << 11) | (3 << 24), (6 << 12) | (1 << 20), int(m.group(1))]
    if name.startswith("resinfo"):
        suffix = name[len("resinfo"):]
        controls |= RESINFO_TYPES[suffix] << 11
        name = "resinfo"
    if name == "dcl_constantbuffer":
        m = re.fullmatch(r"cb(\d+)\[(\d+)\]", ops[0])
        if not m:
            raise Error("dcl_constantbuffer cbN[size]")
        dynamic = len(ops) > 1 and ops[1].lower() == "dynamicindexed"
        body = [2 | (1 << 2) | (0xE4 << 4) | (8 << 12) | (2 << 20), int(m.group(1)), int(m.group(2))]
        return [DCL[name] | (int(dynamic) << 11) | ((1 + len(body)) << 24)] + body
    if name in DCL:
        words = ops[0].split()
        mode = 0
        if name.startswith("dcl_input_ps"):
            mode = INTERPOLATION[words[0]]
            words = words[1:]
        body = operand(words[0], True)
        for extra in ops[1:]:
            body.append(NAMES[extra.lower()])
        return [DCL[name] | (mode << 11) | ((1 + len(body)) << 24)] + body
    if name not in OPCODES:
        raise Error("unknown instruction " + head)
    body = []
    offsets = re.fullmatch(r"(\w+)_aoffimmi\((-?\d+),(-?\d+)(?:,(-?\d+))?\)", name)
    ext = []
    if offsets:
        name = offsets.group(1)
        u, v, w = (int(offsets.group(i) or 0) for i in (2, 3, 4))
        ext = [1 | ((u & 15) << 9) | ((v & 15) << 13) | ((w & 15) << 17)]
    for i, o in enumerate(ops):
        dest = i == 0 and name not in ("if", "discard", "breakc", "continuec", "retc")
        if name in ("sincos", "imul", "umul", "udiv") and i == 1:
            dest = True
        body += operand(o, dest)
    head = OPCODES[name] | controls | ((1 + len(ext) + len(body)) << 24)
    if ext:
        head |= 0x80000000
    return [head] + ext + body


def signature(elems, fourcc):
    names = b""
    table = b""
    base = 8 + 24 * len(elems)
    offsets = {}
    for e in elems:
        n = e["name"].encode() + b"\0"
        if n not in offsets:
            offsets[n] = base + len(names)
            names += n
    for e in elems:
        mask = e["mask"]
        rw = mask if fourcc == b"ISGN" else 0
        table += struct.pack("<IIIIIBBH", offsets[e["name"].encode() + b"\0"], e["index"],
                             e["system"], e["type"], e["register"], mask, rw, 0)
    body = struct.pack("<II", len(elems), 8) + table + names
    while len(body) % 4:
        body += b"\0"
    return fourcc, body


def container(chunks):
    head = 32 + 4 * len(chunks)
    offsets, blob = [], b""
    for fourcc, body in chunks:
        offsets.append(head + len(blob))
        blob += fourcc + struct.pack("<I", len(body)) + body
    total = head + len(blob)
    return (b"DXBC" + b"\0" * 16 + struct.pack("<III", 1, total, len(chunks))
            + b"".join(struct.pack("<I", o) for o in offsets) + blob)


def sig_line(parts):
    # NAME INDEX REGISTER MASK TYPE [SYSTEM]
    name, index, reg, mask, ty = parts[:5]
    system = NAMES.get(parts[5].lower(), 0) if len(parts) > 5 else 0
    if name.upper() == "SV_TARGET":
        system = 0
    return {
        "name": name, "index": int(index), "register": int(reg[1:]),
        "mask": sum(1 << COMP.index(c) for c in mask), "type": TYPES[ty], "system": system,
    }


def assemble(text):
    shaders, cur = [], None
    for n, raw in enumerate(text.splitlines(), 1):
        line = raw.split("//")[0].split(";")[0].strip()
        if not line:
            continue
        try:
            if line.startswith("shader "):
                _, name, model = line.split()
                m = re.fullmatch(r"(vs|ps)_(\d)_(\d)", model)
                if not m:
                    raise Error("only vs_4_x and ps_4_x shaders")
                kind = 1 if m.group(1) == "vs" else 0
                version = (kind << 16) | (int(m.group(2)) << 4) | int(m.group(3))
                cur = {"name": name, "version": version, "isgn": [], "osgn": [], "code": []}
            elif line == "end":
                shaders.append(cur)
                cur = None
            elif line.startswith("isgn ") or line.startswith("osgn "):
                cur[line[:4]].append(sig_line(line.split()[1:]))
            else:
                cur["code"] += instruction(line)
        except (Error, KeyError, ValueError, IndexError, TypeError) as e:
            raise SystemExit(f"line {n}: {raw.strip()}: {e}")
    out = []
    for s in shaders:
        words = [s["version"], 2 + len(s["code"])] + s["code"]
        code = b"".join(struct.pack("<I", w & 0xFFFFFFFF) for w in words)
        blob = container([signature(s["isgn"], b"ISGN"), signature(s["osgn"], b"OSGN"),
                          (b"SHDR", code)])
        out.append((s["name"], blob))
    return out


def main():
    if len(sys.argv) != 3:
        raise SystemExit(__doc__)
    with open(sys.argv[1]) as f:
        shaders = assemble(f.read())
    with open(sys.argv[2], "w") as f:
        f.write("/* Written by tools/dxbcasm.py; do not edit. */\n")
        for name, blob in shaders:
            f.write(f"static const unsigned char {name}[{len(blob)}] = {{\n")
            for i in range(0, len(blob), 16):
                f.write("    " + ", ".join(f"0x{b:02x}" for b in blob[i:i + 16]) + ",\n")
            f.write("};\n")


if __name__ == "__main__":
    main()
