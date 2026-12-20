#!/usr/bin/env python3
"""Writes tiny language models with random weights for the tests of the
local model engine (ADR-0055), and the answers a reference implementation
written here, in plain Python, gives for them.

Usage: mktiny.py OUTDIR

For each model NAME it writes OUTDIR/NAME.gguf and OUTDIR/NAME.expect. The
weights are random (from a fixed seed), so the models say nothing useful,
but every part of the engine is exercised: the GGUF reader, every weight
format (F32, F16, BF16, Q4_0, Q4_1, Q5_0, Q5_1, Q8_0, Q4_K, Q5_K, Q6_K), the
SentencePiece and byte-level BPE tokenizers, both rotary layouts, grouped
attention, biases and tied output weights.

The reference follows the GGUF format description and the models' papers,
independently of the Rust code; it uses only the standard library, so the
local gate needs nothing more than Python 3.

Lines of NAME.expect:
  tokenize HEX SPECIALS BOS : IDS        text (UTF-8, hex) and its tokens
  generate HEX : PROMPT_IDS | GREEDY_IDS 12 tokens chosen greedily
  logits ID=VALUE ...                    the 8 best scores after the prompt
"""

import math
import random
import re
import struct
import sys

# ---------------------------------------------------------------- GGUF ---

T_U32, T_I32, T_F32, T_BOOL, T_STR, T_ARR, T_U64 = 4, 5, 6, 7, 8, 9, 10
GG = {"F32": 0, "F16": 1, "Q4_0": 2, "Q4_1": 3, "Q5_0": 6, "Q5_1": 7, "Q8_0": 8,
      "Q4_K": 12, "Q5_K": 13, "Q6_K": 14, "BF16": 30}
BLOCK = {"F32": (1, 4), "F16": (1, 2), "BF16": (1, 2), "Q4_0": (32, 18), "Q4_1": (32, 20),
         "Q5_0": (32, 22), "Q5_1": (32, 24), "Q8_0": (32, 34), "Q4_K": (256, 144),
         "Q5_K": (256, 176), "Q6_K": (256, 210)}


def gstr(s):
    b = s.encode()
    return struct.pack("<Q", len(b)) + b


def gvalue(v):
    if isinstance(v, bool):
        return struct.pack("<I", T_BOOL) + struct.pack("<B", v)
    if isinstance(v, int):
        return struct.pack("<I", T_U32) + struct.pack("<I", v)
    if isinstance(v, float):
        return struct.pack("<I", T_F32) + struct.pack("<f", v)
    if isinstance(v, str):
        return struct.pack("<I", T_STR) + gstr(v)
    if isinstance(v, tuple):  # (element type, values)
        et, items = v
        out = struct.pack("<IIQ", T_ARR, et, len(items))
        for x in items:
            if et == T_STR:
                out += gstr(x)
            elif et == T_F32:
                out += struct.pack("<f", x)
            elif et == T_I32:
                out += struct.pack("<i", x)
        return out
    raise TypeError(v)


def write_gguf(path, meta, tensors):
    """tensors: list of (name, dims (innermost first), type name, bytes)."""
    head = b"GGUF" + struct.pack("<IQQ", 3, len(tensors), len(meta))
    for k, v in meta:
        head += gstr(k) + gvalue(v)
    offset = 0
    infos = b""
    for name, dims, ty, data in tensors:
        infos += gstr(name) + struct.pack("<I", len(dims))
        for d in dims:
            infos += struct.pack("<Q", d)
        infos += struct.pack("<IQ", GG[ty], offset)
        offset += (len(data) + 31) // 32 * 32
    head += infos
    head += b"\0" * ((-len(head)) % 32)
    with open(path, "wb") as f:
        f.write(head)
        for _, _, _, data in tensors:
            f.write(data)
            f.write(b"\0" * ((-len(data)) % 32))


# ------------------------------------------------------- weight formats ---

def f16(x):
    return struct.unpack("<e", struct.pack("<e", x))[0]


def half_bytes(x):
    return struct.pack("<e", x)


def read_half(b, at):
    return struct.unpack_from("<e", b, at)[0]


def dequant_block(ty, b):
    """The values of one block, from the format description."""
    if ty == "Q8_0":
        d = read_half(b, 0)
        return [d * struct.unpack_from("<b", b, 2 + i)[0] for i in range(32)]
    if ty in ("Q4_0", "Q4_1"):
        d = read_half(b, 0)
        m = read_half(b, 2) if ty == "Q4_1" else 0.0
        qs = b[4:20] if ty == "Q4_1" else b[2:18]
        lo = [q & 15 for q in qs]
        hi = [q >> 4 for q in qs]
        off = 0 if ty == "Q4_1" else 8
        return [d * (q - off) + m for q in lo + hi]
    if ty in ("Q5_0", "Q5_1"):
        d = read_half(b, 0)
        m = read_half(b, 2) if ty == "Q5_1" else 0.0
        hb = 4 if ty == "Q5_1" else 2
        qh = struct.unpack_from("<I", b, hb)[0]
        qs = b[hb + 4:hb + 20]
        off = 0 if ty == "Q5_1" else 16
        vals = []
        for j in range(32):
            nib = qs[j % 16] & 15 if j < 16 else qs[j % 16] >> 4
            vals.append(d * ((nib | (((qh >> j) & 1) << 4)) - off) + m)
        return vals
    if ty in ("Q4_K", "Q5_K"):
        d, dmin = read_half(b, 0), read_half(b, 2)
        sc = b[4:16]

        def scale_min(j):
            if j < 4:
                return sc[j] & 63, sc[j + 4] & 63
            return (sc[j + 4] & 15) | ((sc[j - 4] >> 6) << 4), (sc[j + 4] >> 4) | ((sc[j] >> 6) << 4)
        qh = b[16:48] if ty == "Q5_K" else None
        qs = b[48:176] if ty == "Q5_K" else b[16:144]
        vals = []
        for g in range(8):
            s, m = scale_min(g)
            chunk, upper = g // 2, g % 2
            for l in range(32):
                q = qs[32 * chunk + l]
                q = (q >> 4) if upper else (q & 15)
                if qh is not None:
                    q |= ((qh[l] >> g) & 1) << 4
                vals.append(d * s * q - dmin * m)
        return vals
    if ty == "Q6_K":
        ql, qh, scales = b[0:128], b[128:192], struct.unpack_from("<16b", b, 192)
        d = read_half(b, 208)
        vals = [0.0] * 256
        for n in range(2):
            for l in range(32):
                h = qh[32 * n + l]
                a, c = ql[64 * n + l], ql[64 * n + l + 32]
                qv = [(a & 15) | ((h & 3) << 4), (c & 15) | (((h >> 2) & 3) << 4),
                      (a >> 4) | (((h >> 4) & 3) << 4), (c >> 4) | (((h >> 6) & 3) << 4)]
                for k in range(4):
                    i = 128 * n + l + 32 * k
                    vals[i] = d * scales[i // 16] * (qv[k] - 32)
        return vals
    raise ValueError(ty)


def random_matrix(rng, ty, rows, cols, size):
    """A random matrix of `rows` rows of `cols` values in format `ty`, with
    values of roughly `size`. Returns (file bytes, values as rows)."""
    bl, bb = BLOCK[ty]
    if ty in ("F32", "F16", "BF16"):
        vals = [[rng.gauss(0, size) for _ in range(cols)] for _ in range(rows)]
        data = b""
        out = []
        for row in vals:
            if ty == "F32":
                data += struct.pack(f"<{cols}f", *row)
                out.append(list(struct.unpack(f"<{cols}f", struct.pack(f"<{cols}f", *row))))
            elif ty == "F16":
                data += b"".join(half_bytes(v) for v in row)
                out.append([f16(v) for v in row])
            else:
                bits = [struct.unpack("<I", struct.pack("<f", v))[0] >> 16 for v in row]
                data += struct.pack(f"<{cols}H", *bits)
                out.append([struct.unpack("<f", struct.pack("<I", x << 16))[0] for x in bits])
        return data, out
    data = bytearray()
    out = []
    for _ in range(rows):
        row = []
        for _ in range(cols // bl):
            blk = bytearray(rng.getrandbits(8) for _ in range(bb))
            if ty == "Q8_0":
                blk[0:2] = half_bytes(size / 73)
            elif ty in ("Q4_0", "Q5_0"):
                blk[0:2] = half_bytes(size / (4.6 if ty == "Q4_0" else 9.2))
            elif ty in ("Q4_1", "Q5_1"):
                blk[0:2] = half_bytes(size / (4.6 if ty == "Q4_1" else 9.2))
                blk[2:4] = half_bytes(-size * (1.7 if ty == "Q4_1" else 1.7))
            elif ty in ("Q4_K", "Q5_K"):
                blk[0:2] = half_bytes(size / (150 if ty == "Q4_K" else 300))
                blk[2:4] = half_bytes(size / 80)
            elif ty == "Q6_K":
                blk[208:210] = half_bytes(size / 1300)
            data += blk
            row += dequant_block(ty, bytes(blk))
        out.append(row)
    return bytes(data), out


# ---------------------------------------------------------- the model ---

def quant8(x):
    """The engine quantizes a vector to 8 bits in blocks of 32 before a
    product with quantized weights; the reference does the same."""
    out = []
    for b in range(0, len(x), 32):
        blk = x[b:b + 32]
        amax = max(abs(v) for v in blk)
        d = amax / 127
        idd = 1 / d if d else 0.0
        for v in blk:
            t = v * idd
            q = math.floor(abs(t) + 0.5) * (1 if t >= 0 else -1)
            out.append(d * q)
    return out


class Mat:
    def __init__(self, ty, rows):
        self.ty, self.rows = ty, rows

    def __call__(self, x):
        if self.ty not in ("F32", "F16", "BF16"):
            x = quant8(x)
        return [math.fsum(w * v for w, v in zip(r, x)) for r in self.rows]


def rmsnorm(x, w, eps):
    s = 1 / math.sqrt(sum(v * v for v in x) / len(x) + eps)
    return [v * s * g for v, g in zip(x, w)]


class Model:
    def __init__(self, cfg, w):
        self.c, self.w = cfg, w
        self.reset()

    def reset(self):
        self.k = [[] for _ in range(self.c["layers"])]
        self.v = [[] for _ in range(self.c["layers"])]

    def rope(self, x, pos):
        c = self.c
        hd = c["head_dim"]
        half = hd // 2
        out = list(x)
        for h in range(len(x) // hd):
            for i in range(half):
                th = pos * c["base"] ** (-2 * i / hd)
                a, b = (h * hd + i, h * hd + i + half) if c["neox"] else (h * hd + 2 * i, h * hd + 2 * i + 1)
                x0, x1 = x[a], x[b]
                out[a] = x0 * math.cos(th) - x1 * math.sin(th)
                out[b] = x0 * math.sin(th) + x1 * math.cos(th)
        return out

    def forward(self, tok):
        c, w = self.c, self.w
        hd, nh, nkv = c["head_dim"], c["heads"], c["kv_heads"]
        x = list(w["embed"][tok])
        pos = len(self.k[0])
        for l in range(c["layers"]):
            L = w["layers"][l]
            xb = rmsnorm(x, L["attn_norm"], c["eps"])
            q, k, v = L["wq"](xb), L["wk"](xb), L["wv"](xb)
            if "bq" in L:
                q = [a + b for a, b in zip(q, L["bq"])]
                k = [a + b for a, b in zip(k, L["bk"])]
                v = [a + b for a, b in zip(v, L["bv"])]
            q, k = self.rope(q, pos), self.rope(k, pos)
            self.k[l].append(k)
            self.v[l].append(v)
            out = []
            for h in range(nh):
                g = h // (nh // nkv)
                qh = q[h * hd:(h + 1) * hd]
                sc = [sum(a * b for a, b in zip(qh, kk[g * hd:(g + 1) * hd])) / math.sqrt(hd) for kk in self.k[l]]
                m = max(sc)
                e = [math.exp(s - m) for s in sc]
                z = sum(e)
                out += [sum(e[t] / z * self.v[l][t][g * hd + i] for t in range(len(e))) for i in range(hd)]
            x = [a + b for a, b in zip(x, L["wo"](out))]
            xb = rmsnorm(x, L["ffn_norm"], c["eps"])
            g1, g3 = L["gate"](xb), L["up"](xb)
            hmid = [a / (1 + math.exp(-a)) * b for a, b in zip(g1, g3)]
            x = [a + b for a, b in zip(x, L["down"](hmid))]
        x = rmsnorm(x, w["out_norm"], c["eps"])
        return w["output"](x)


# ---------------------------------------------------------- tokenizers ---

def spm_encode(vocab, text, specials, bos):
    """SentencePiece-style merging by score, byte fallback."""
    ids = {t: i for i, (t, _, _) in reversed(list(enumerate(vocab)))}
    out = [1] if bos else []
    parts = [text]
    if specials:
        sp = sorted([t for t, _, ty in vocab if ty in (3, 4)], key=len, reverse=True)
        if sp:
            parts = [p for p in re.split("(" + "|".join(re.escape(s) for s in sp) + ")", text) if p]
    first = True
    for p in parts:
        if specials and p in ids and vocab[ids[p]][2] in (3, 4):
            out.append(ids[p])
            first = False
            continue
        s = ("\u2581" if first else "") + p.replace(" ", "\u2581")
        first = False
        sym = list(s)
        while True:
            best = None
            for i in range(len(sym) - 1):
                j = sym[i] + sym[i + 1]
                if j in ids:
                    sc = vocab[ids[j]][1]
                    if best is None or sc > best[0]:
                        best = (sc, i)
            if best is None:
                break
            i = best[1]
            sym[i:i + 2] = [sym[i] + sym[i + 1]]
        for s_ in sym:
            if s_ in ids:
                out.append(ids[s_])
            else:
                out += [ids["<0x%02X>" % b] for b in s_.encode()]
    return out


def spm_decode(vocab, toks):
    b = b""
    for t in toks:
        s, _, ty = vocab[t]
        if ty == 3:
            continue
        if ty == 6:
            b += bytes([int(s[3:5], 16)])
        else:
            b += s.replace("\u2581", " ").encode()
    return b.decode("utf-8", "replace")


def byte_chars():
    bs = list(range(ord("!"), ord("~") + 1)) + list(range(0xa1, 0xad)) + list(range(0xae, 0x100))
    cs = bs[:]
    n = 0
    for b in range(256):
        if b not in bs:
            bs.append(b)
            cs.append(256 + n)
            n += 1
    return {b: chr(c) for b, c in zip(bs, cs)}


BYTE = byte_chars()
UNBYTE = {c: b for b, c in BYTE.items()}
# Word pattern of the Qwen 2 tokenizer (the pre-tokenizer of its tokenizer.json,
# Apache-2.0), rewritten for Python's re: Qwen 2's pattern, with \p{L} written [^\W\d_] and \p{N} written \d (Python's
# re has no Unicode classes; the test texts use ASCII digits only).
QWEN2 = re.compile(r"(?i:'s|'t|'re|'ve|'m|'ll|'d)|(?:[^\r\n\w]|_)?[^\W\d_]+|\d| ?(?:[^\s\w]|_)+[\r\n]*|\s*[\r\n]+|\s+(?!\S)|\s+")


def qwen2_words(text):
    words = []
    pos = 0
    while pos < len(text):
        m = QWEN2.match(text, pos)
        words.append(m.group(0))
        pos = m.end()
    return words


def bpe_encode(vocab, merges, text, specials):
    ids = {t: i for i, (t, _, _) in reversed(list(enumerate(vocab)))}
    rank = {pair: r for r, pair in enumerate(merges)}
    out = []
    parts = [text]
    if specials:
        sp = sorted([t for t, _, ty in vocab if ty in (3, 4)], key=len, reverse=True)
        parts = [p for p in re.split("(" + "|".join(re.escape(s) for s in sp) + ")", text) if p]
    for p in parts:
        if specials and p in ids and vocab[ids[p]][2] in (3, 4):
            out.append(ids[p])
            continue
        for word in qwen2_words(p):
            sym = [BYTE[b] for b in word.encode()]
            if "".join(sym) in ids:
                out.append(ids["".join(sym)])
                continue
            while True:
                best = None
                for i in range(len(sym) - 1):
                    r = rank.get((sym[i], sym[i + 1]))
                    if r is not None and (best is None or r < best[0]):
                        best = (r, i)
                if best is None:
                    break
                i = best[1]
                sym[i:i + 2] = [sym[i] + sym[i + 1]]
            out += [ids[s] for s in sym]
    return out


def bpe_decode(vocab, toks):
    b = b""
    for t in toks:
        s, _, ty = vocab[t]
        if ty == 3:
            continue
        b += bytes(UNBYTE[c] for c in s)
    return b.decode("utf-8", "replace")


WORDS = ["ciao", "mondo", "come", "stai", "oggi", "bene", "grazie", "caffè", "Hello", "world",
         "FoddiOS", "modello", "locale", "risposta", "domanda", "the", "and", "is"]


def spm_vocab():
    v = [("<unk>", 0.0, 2), ("<s>", 0.0, 3), ("</s>", 0.0, 3)]
    v += [("<0x%02X>" % b, 0.0, 6) for b in range(256)]
    pieces = {}
    for w in WORDS:
        s = "\u2581" + w
        for a in range(len(s)):
            for b in range(a + 1, len(s) + 1):
                p = s[a:b]
                if len(p) <= 4 or b - a == len(s):
                    pieces.setdefault(p, -(len(pieces) % 97) - 10.0 / len(p))
    for p, sc in pieces.items():
        v.append((p, sc, 1))
    v.append(("<|user|>", 0.0, 4))
    return v


def bpe_vocab():
    v = [(BYTE[b], 0.0, 1) for b in range(256)]
    merges = []
    have = {t for t, _, _ in v}
    for w in WORDS + ["\u0120" + x for x in WORDS]:
        sym = [BYTE[b] for b in (w.encode() if not w.startswith("\u0120") else b" " + w[1:].encode())]
        cur = sym[0]
        for s in sym[1:]:
            if (cur, s) not in merges:
                merges.append((cur, s))
            cur = cur + s
            if cur not in have:
                have.add(cur)
                v.append((cur, 0.0, 1))
    v += [("<|endoftext|>", 0.0, 3), ("<|im_start|>", 0.0, 3), ("<|im_end|>", 0.0, 3)]
    return v, merges


# ------------------------------------------------------------- models ---

def build(name, rng, arch, tok, types, dim, heads, kv_heads, ffn, layers, base, tied, context=128):
    hd = dim // heads
    if tok == "spm":
        vocab = spm_vocab()
        merges = None
    else:
        vocab, merges = bpe_vocab()
    nv = len(vocab)
    meta = [("general.architecture", arch), ("general.name", name),
            (f"{arch}.context_length", context), (f"{arch}.embedding_length", dim),
            (f"{arch}.block_count", layers), (f"{arch}.feed_forward_length", ffn),
            (f"{arch}.attention.head_count", heads), (f"{arch}.attention.head_count_kv", kv_heads),
            (f"{arch}.attention.layer_norm_rms_epsilon", 1e-5), (f"{arch}.rope.freq_base", float(base)),
            (f"{arch}.rope.dimension_count", hd),
            ("tokenizer.ggml.model", "llama" if tok == "spm" else "gpt2"),
            ("tokenizer.ggml.tokens", (T_STR, [t for t, _, _ in vocab])),
            ("tokenizer.ggml.scores", (T_F32, [s for _, s, _ in vocab])),
            ("tokenizer.ggml.token_type", (T_I32, [ty for _, _, ty in vocab]))]
    if tok == "spm":
        meta += [("tokenizer.ggml.bos_token_id", 1), ("tokenizer.ggml.eos_token_id", 2),
                 ("tokenizer.ggml.unknown_token_id", 0), ("tokenizer.ggml.add_bos_token", True),
                 ("tokenizer.chat_template", "{% for m in messages %}<|{{ m.role }}|>\n{{ m.content }}</s>\n{% endfor %}")]
    else:
        meta += [("tokenizer.ggml.pre", "qwen2"),
                 ("tokenizer.ggml.merges", (T_STR, [a + " " + b for a, b in merges])),
                 ("tokenizer.ggml.eos_token_id", nv - 1), ("tokenizer.ggml.add_bos_token", False),
                 ("tokenizer.chat_template", "{% for m in messages %}<|im_start|>{{ m.role }}\n{{ m.content }}<|im_end|>\n{% endfor %}")]
    tensors = []

    def mat(tname, ty, rows, cols, size):
        data, vals = random_matrix(rng, ty, rows, cols, size)
        tensors.append((tname, [cols, rows], ty, data))
        return Mat(ty, vals)

    def vec(tname, n, mean, size):
        vals = [mean + rng.gauss(0, size) for _ in range(n)]
        data = struct.pack(f"<{n}f", *vals)
        tensors.append((tname, [n], "F32", data))
        return list(struct.unpack(f"<{n}f", data))

    w = {"layers": []}
    emb = mat("token_embd.weight", types["embed"], nv, dim, 1.0)
    w["embed"] = emb.rows
    for l in range(layers):
        p = f"blk.{l}."
        L = {"attn_norm": vec(p + "attn_norm.weight", dim, 1.0, 0.1),
             "wq": mat(p + "attn_q.weight", types["q"], heads * hd, dim, 0.3),
             "wk": mat(p + "attn_k.weight", types["k"], kv_heads * hd, dim, 0.3),
             "wv": mat(p + "attn_v.weight", types["v"], kv_heads * hd, dim, 0.3)}
        if arch == "qwen2":
            L["bq"] = vec(p + "attn_q.bias", heads * hd, 0.0, 0.2)
            L["bk"] = vec(p + "attn_k.bias", kv_heads * hd, 0.0, 0.2)
            L["bv"] = vec(p + "attn_v.bias", kv_heads * hd, 0.0, 0.2)
        L["wo"] = mat(p + "attn_output.weight", types["o"], dim, heads * hd, 0.2)
        L["ffn_norm"] = vec(p + "ffn_norm.weight", dim, 1.0, 0.1)
        L["gate"] = mat(p + "ffn_gate.weight", types["gate"], ffn, dim, 0.3)
        L["up"] = mat(p + "ffn_up.weight", types["up"], ffn, dim, 0.3)
        L["down"] = mat(p + "ffn_down.weight", types["down"], dim, ffn, 0.2)
        w["layers"].append(L)
    w["out_norm"] = vec("output_norm.weight", dim, 1.0, 0.1)
    if tied:
        w["output"] = Mat(types["embed"], emb.rows)
    else:
        w["output"] = mat("output.weight", types["output"], nv, dim, 0.5)
    cfg = {"layers": layers, "heads": heads, "kv_heads": kv_heads, "head_dim": hd, "eps": 1e-5,
           "base": base, "neox": arch == "qwen2"}
    return meta, tensors, Model(cfg, w), vocab, merges


def main():
    out = sys.argv[1]
    specs = [
        ("tiny-llama-f32", 11, "llama", "spm",
         dict(embed="F32", q="F32", k="F32", v="F32", o="F32", gate="F32", up="F32", down="F32", output="F32"),
         64, 4, 2, 96, 2, 10000, False),
        ("tiny-llama-mixed", 12, "llama", "spm",
         dict(embed="F16", q="Q8_0", k="Q4_0", v="Q4_1", o="Q5_0", gate="Q5_1", up="Q8_0", down="Q4_0", output="BF16"),
         64, 4, 2, 96, 2, 10000, False),
        ("tiny-qwen2-k", 13, "qwen2", "bpe",
         dict(embed="Q6_K", q="Q4_K", k="Q5_K", v="Q4_K", o="Q6_K", gate="Q4_K", up="Q5_K", down="Q6_K"),
         256, 4, 2, 512, 1, 1000000, True),
    ]
    texts = ["ciao mondo", "Hello world, come stai oggi?", "  bene  grazie\n\nFoddiOS 2026",
             "un caffè ☕ e il modello locale", "<|user|>\nciao</s>", "<|im_start|>user\nciao<|im_end|>"]
    for name, seed, arch, tok, types, dim, heads, kvh, ffn, layers, base, tied in specs:
        rng = random.Random(seed)
        meta, tensors, model, vocab, merges = build(name, rng, arch, tok, types, dim, heads, kvh, ffn, layers, base, tied)
        write_gguf(f"{out}/{name}.gguf", meta, tensors)
        lines = []

        def enc(t, specials, bos):
            if tok == "spm":
                return spm_encode(vocab, t, specials, bos)
            return bpe_encode(vocab, merges, t, specials)
        dec = (lambda t: spm_decode(vocab, t)) if tok == "spm" else (lambda t: bpe_decode(vocab, t))
        for t in texts:
            for specials in (0, 1):
                ids = enc(t, specials, True)
                if specials == 0 or "<|" in t:
                    lines.append(f"tokenize {t.encode().hex()} {specials} 1 : {' '.join(map(str, ids))}")
                if not specials:
                    assert dec(ids) == (" " + t if tok == "spm" else t), (name, t, dec(ids))
        if tok == "spm":
            prompt = "<|user|>\nciao come stai</s>\n<|assistant|>\n"
        else:
            prompt = "<|im_start|>user\nciao come stai<|im_end|>\n<|im_start|>assistant\n"
        ids = enc(prompt, 1, True)
        model.reset()
        for t in ids:
            logits = model.forward(t)
        best = sorted(range(len(logits)), key=lambda i: -logits[i])[:8]
        lines.append("logits " + " ".join(f"{i}={logits[i]:.6f}" for i in best))
        gen = []
        for _ in range(12):
            order = sorted(logits, reverse=True)
            gap = order[0] - order[1]
            assert gap > 1e-3 * max(1.0, abs(order[0])), f"{name}: near tie ({gap}), pick another seed"
            t = max(range(len(logits)), key=lambda i: logits[i])
            gen.append(t)
            logits = model.forward(t)
        lines.append(f"generate {prompt.encode().hex()} : {' '.join(map(str, ids))} | {' '.join(map(str, gen))}")
        with open(f"{out}/{name}.expect", "w") as f:
            f.write("\n".join(lines) + "\n")
        print(f"mktiny: {name}: {len(vocab)} tokens, {sum(len(t[3]) for t in tensors)} bytes of weights")

    # A model with room for a whole incident report, for the boot test of a
    # local model as an AI agent (ADR-0064). It has no reference answers:
    # the engine is checked on the models above. It goes into its own
    # folder so that the engine tests do not pick it up.
    import os
    os.makedirs(f"{out}-long", exist_ok=True)
    name, seed, arch, tok, types, dim, heads, kvh, ffn, layers, base, tied = specs[0]
    meta, tensors, _, vocab, _ = build("tiny-long", random.Random(21), arch, tok, types, dim, heads, kvh, ffn, 1, base, tied, context=4096)
    write_gguf(f"{out}-long/tiny-long.gguf", meta, tensors)
    print(f"mktiny: tiny-long: {len(vocab)} tokens, context 4096")


if __name__ == "__main__":
    main()
