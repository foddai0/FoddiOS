#!/usr/bin/env python3
"""Writes tiny speech-to-text models with random weights for the tests of
the speech engine (ADR-0109), a test sound, and the answers that a
reference implementation written here, in plain Python, gives for them.

Usage: mktiny.py OUTDIR

For each model NAME it writes OUTDIR/NAME.gguf and OUTDIR/NAME.expect, and
OUTDIR/sound.f32 (the test sound, little-endian f32 at 16 kHz). The weights
are random, so the models transcribe nothing useful, but every step runs:
the log-mel front end, both convolutions, the encoder and decoder blocks,
the vocabulary and the greedy decoding with its rules.

The reference follows the paper of the model family (Radford et al.,
"Robust Speech Recognition via Large-Scale Weak Supervision", 2022) and the
textbook definitions of the short-time Fourier transform, the Hann window
and the Slaney mel scale, independently of the Rust code. It uses only the
standard library (and the GGUF writer of tools/llm/mktiny.py).

Lines of NAME.expect:
  mel FRAMES SUM i=v ...        the spectrogram: frame count, sum, samples
  encode POSITIONS SUM i=v ...  the encoder's output
  logits id=v ...               the 5 best scores after the prompt
  greedy IDS                    the greedy transcription's tokens
  text HEX                      its text (UTF-8, hex)
"""

import importlib.util
import math
import os
import random
import struct
import sys

_spec = importlib.util.spec_from_file_location(
    "llm_mktiny", os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "llm", "mktiny.py"))
llm = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(llm)

SR, N_FFT, HOP = 16000, 400, 160
BINS = N_FFT // 2 + 1


# ------------------------------------------------------- the front end ---

def hz_to_mel(hz):
    step = 200 / 3
    return hz / step if hz < 1000 else 1000 / step + math.log(hz / 1000) / (math.log(6.4) / 27)


def mel_to_hz(m):
    step = 200 / 3
    lin = 1000 / step
    return m * step if m < lin else 1000 * math.exp(math.log(6.4) / 27 * (m - lin))


def filters(n_mels):
    top = hz_to_mel(SR / 2)
    hz = [mel_to_hz(top * i / (n_mels + 1)) for i in range(n_mels + 2)]
    out = []
    for m in range(n_mels):
        lo, mid, hi = hz[m], hz[m + 1], hz[m + 2]
        row = []
        for k in range(BINS):
            f = k * SR / N_FFT
            row.append(max(0.0, min((f - lo) / (mid - lo), (hi - f) / (hi - mid))) * 2 / (hi - lo))
        out.append(row)
    return out


def log_mel(x, n_mels):
    n = len(x)
    half = N_FFT // 2
    padded = x[1:half + 1][::-1] + x + x[-half - 1:-1][::-1]   # reflection
    window = [0.5 - 0.5 * math.cos(2 * math.pi * i / N_FFT) for i in range(N_FFT)]
    cos = [[math.cos(2 * math.pi * k * i / N_FFT) for i in range(N_FFT)] for k in range(BINS)]
    sin = [[math.sin(2 * math.pi * k * i / N_FFT) for i in range(N_FFT)] for k in range(BINS)]
    bank = filters(n_mels)
    frames = n // HOP   # the transform gives n // HOP + 1 frames; the last is dropped
    out = []
    for t in range(frames):
        seg = [padded[t * HOP + i] * window[i] for i in range(N_FFT)]
        power = []
        for k in range(BINS):
            re = sum(c * s for c, s in zip(cos[k], seg))
            im = sum(c * s for c, s in zip(sin[k], seg))
            power.append(re * re + im * im)
        out.append([math.log10(max(sum(w * p for w, p in zip(row, power)), 1e-10)) for row in bank])
    top = max(max(r) for r in out)
    return [[(max(v, top - 8) + 4) / 4 for v in r] for r in out]


# ----------------------------------------------------------- the model ---

def gelu(v):
    return 0.5 * v * (1 + math.erf(v / math.sqrt(2)))


def layer_norm(x, w, b):
    d = len(x)
    mean = sum(x) / d
    var = sum((v - mean) ** 2 for v in x) / d
    inv = 1 / math.sqrt(var + 1e-5)
    return [(x[i] - mean) * inv * w[i] + b[i] for i in range(d)]


def linear(p, name, x):
    y = p[name + ".weight"](x)
    if name + ".bias" in p:
        y = [a + b for a, b in zip(y, p[name + ".bias"])]
    return y


def attention(q, k, v, heads):
    d = len(q[0])
    hd = d // heads
    out = []
    for qi in q:
        o = [0.0] * d
        for h in range(heads):
            sl = slice(h * hd, (h + 1) * hd)
            s = [sum(a * b for a, b in zip(qi[sl], kj[sl])) / math.sqrt(hd) for kj in k]
            top = max(s)
            e = [math.exp(z - top) for z in s]
            tot = sum(e)
            for j, vj in enumerate(v):
                for i in range(hd):
                    o[h * hd + i] += e[j] / tot * vj[sl][i]
        out.append(o)
    return out


def sinusoids(n, d):
    half = d // 2
    inc = math.log(10000) / (half - 1)
    return [[math.sin(t * math.exp(-inc * i)) for i in range(half)] +
            [math.cos(t * math.exp(-inc * i)) for i in range(half)] for t in range(n)]


def block(p, pre, x, heads, cross=None):
    h = [layer_norm(r, p[pre + ".attn_ln.weight"], p[pre + ".attn_ln.bias"]) for r in x]
    q = [linear(p, pre + ".attn.q", r) for r in h]
    k = [linear(p, pre + ".attn.k", r) for r in h]
    v = [linear(p, pre + ".attn.v", r) for r in h]
    a = attention(q, k, v, heads)
    x = [[s + t for s, t in zip(r, linear(p, pre + ".attn.o", ar))] for r, ar in zip(x, a)]
    if cross is not None:
        h = [layer_norm(r, p[pre + ".cross_ln.weight"], p[pre + ".cross_ln.bias"]) for r in x]
        q = [linear(p, pre + ".cross.q", r) for r in h]
        a = attention(q, cross[0], cross[1], heads)
        x = [[s + t for s, t in zip(r, linear(p, pre + ".cross.o", ar))] for r, ar in zip(x, a)]
    h = [layer_norm(r, p[pre + ".mlp_ln.weight"], p[pre + ".mlp_ln.bias"]) for r in x]
    m = [linear(p, pre + ".mlp.down", [gelu(z) for z in linear(p, pre + ".mlp.up", r)]) for r in h]
    return [[s + t for s, t in zip(r, mr)] for r, mr in zip(x, m)]


def encode(p, cfg, mel):
    frames = len(mel)
    nm, d = cfg["n_mels"], cfg["d"]
    x = []
    for t in range(frames):
        col = [0.0] * (3 * nm)
        for k in range(3):
            s = t + k - 1
            if 0 <= s < frames:
                for c in range(nm):
                    col[c * 3 + k] = mel[s][c]
        x.append([gelu(v) for v in linear(p, "enc.conv1", col)])
    pos = (frames - 1) // 2 + 1
    y = []
    for t in range(pos):
        col = [0.0] * (3 * d)
        for k in range(3):
            s = 2 * t + k - 1
            if 0 <= s < frames:
                for c in range(d):
                    col[c * 3 + k] = x[s][c]
        y.append([gelu(v) for v in linear(p, "enc.conv2", col)])
    y = [[a + b for a, b in zip(r, s)] for r, s in zip(y, sinusoids(pos, d))]
    for i in range(cfg["layers"]):
        y = block(p, f"enc.blk.{i}", y, cfg["heads"])
    return [layer_norm(r, p["enc.ln_post.weight"], p["enc.ln_post.bias"]) for r in y]


def decode_logits(p, cfg, audio, tokens):
    """Scores of the next token after `tokens` (the whole sequence again:
    the reference has no cache)."""
    d = cfg["d"]
    x = [[a + b for a, b in zip(p["dec.tok_emb.rows"][t], p["dec.pos_emb.rows"][i])] for i, t in enumerate(tokens)]
    for i in range(cfg["layers"]):
        pre = f"dec.blk.{i}"
        ck = [linear(p, pre + ".cross.k", r) for r in audio]
        cv = [linear(p, pre + ".cross.v", r) for r in audio]
        # Causal self-attention: each position sees itself and earlier ones.
        h = [layer_norm(r, p[pre + ".attn_ln.weight"], p[pre + ".attn_ln.bias"]) for r in x]
        q = [linear(p, pre + ".attn.q", r) for r in h]
        k = [linear(p, pre + ".attn.k", r) for r in h]
        v = [linear(p, pre + ".attn.v", r) for r in h]
        a = [attention([q[j]], k[:j + 1], v[:j + 1], cfg["heads"])[0] for j in range(len(q))]
        x = [[s + t for s, t in zip(r, linear(p, pre + ".attn.o", ar))] for r, ar in zip(x, a)]
        h = [layer_norm(r, p[pre + ".cross_ln.weight"], p[pre + ".cross_ln.bias"]) for r in x]
        q = [linear(p, pre + ".cross.q", r) for r in h]
        a = attention(q, ck, cv, cfg["heads"])
        x = [[s + t for s, t in zip(r, linear(p, pre + ".cross.o", ar))] for r, ar in zip(x, a)]
        h = [layer_norm(r, p[pre + ".mlp_ln.weight"], p[pre + ".mlp_ln.bias"]) for r in x]
        m = [linear(p, pre + ".mlp.down", [gelu(z) for z in linear(p, pre + ".mlp.up", r)]) for r in h]
        x = [[s + t for s, t in zip(r, mr)] for r, mr in zip(x, m)]
    last = layer_norm(x[-1], p["dec.ln.weight"], p["dec.ln.bias"])
    del d
    return p["dec.tok_emb"](last)


# ------------------------------------------------------- vocabulary ---

def vocab():
    """256 byte tokens, some merged pieces, then the special tokens."""
    toks = [llm.BYTE[b] for b in range(256)]
    for piece in [" ciao", " Foddi", " apri", " File", " metti", " in", " ordine", " i", " file",
                  "zione", " la", " mia", " playlist", " grazie", " sì", " vai", " e", " il",
                  " computer", " lento", " Hello", " open", " the", " music"]:
        toks.append("".join(llm.BYTE[b] for b in piece.encode()))
    eot = len(toks)
    # The order of the published tokenizer, without the timestamp tokens.
    special = ["<|endoftext|>", "<|startoftranscript|>", "<|en|>", "<|it|>", "<|translate|>",
               "<|transcribe|>", "<|startoflm|>", "<|startofprev|>", "<|nospeech|>", "<|notimestamps|>"]
    ids = dict(eot=eot, sot=eot + 1, translate=eot + 4, transcribe=eot + 5, no_timestamps=eot + 9)
    return toks + special, ids, ["en", "it"]


def build(name, rng, types, d, heads, layers, n_mels, audio_ctx, text_ctx):
    toks, ids, langs = vocab()
    n_vocab = len(toks)
    meta = [("general.architecture", "whisper"), ("general.name", name),
            ("whisper.n_mels", n_mels), ("whisper.n_audio_ctx", audio_ctx), ("whisper.n_audio_state", d),
            ("whisper.n_audio_head", heads), ("whisper.n_audio_layer", layers),
            ("whisper.n_text_ctx", text_ctx), ("whisper.n_text_state", d), ("whisper.n_text_head", heads),
            ("whisper.n_text_layer", layers), ("whisper.n_vocab", n_vocab),
            ("tokenizer.ggml.model", "gpt2"), ("tokenizer.ggml.tokens", (llm.T_STR, toks)),
            ("whisper.languages", (llm.T_STR, langs))]
    for k in ("eot", "sot", "transcribe", "translate", "no_timestamps"):
        meta.append((f"whisper.token.{k}", ids[k]))
    tensors, p = [], {}

    def mat(tname, ty, rows, cols, size):
        data, vals = llm.random_matrix(rng, ty, rows, cols, size)
        tensors.append((tname, [cols, rows], ty, data))
        p[tname] = llm.Mat(ty, vals)
        p[tname + ".rows"] = vals

    def vec(tname, n, mean, size):
        vals = [mean + rng.gauss(0, size) for _ in range(n)]
        tensors.append((tname, [n], "F32", struct.pack(f"<{n}f", *vals)))
        p[tname] = list(struct.unpack(f"<{n}f", struct.pack(f"<{n}f", *vals)))

    def norm(pre):
        vec(pre + ".weight", d, 1.0, 0.1)
        vec(pre + ".bias", d, 0.0, 0.1)

    def attn(pre):
        for k in "qkvo":
            mat(f"{pre}.{k}.weight", types["attn"], d, d, 1 / math.sqrt(d))
            if k != "k":
                vec(f"{pre}.{k}.bias", d, 0.0, 0.05)

    def mlp(pre):
        mat(pre + ".up.weight", types["mlp"], 4 * d, d, 1 / math.sqrt(d))
        vec(pre + ".up.bias", 4 * d, 0.0, 0.05)
        mat(pre + ".down.weight", types["mlp"], d, 4 * d, 1 / math.sqrt(4 * d))
        vec(pre + ".down.bias", d, 0.0, 0.05)

    mat("enc.conv1.weight", types["conv"], d, 3 * n_mels, 1 / math.sqrt(3 * n_mels))
    vec("enc.conv1.bias", d, 0.0, 0.05)
    mat("enc.conv2.weight", types["conv"], d, 3 * d, 1 / math.sqrt(3 * d))
    vec("enc.conv2.bias", d, 0.0, 0.05)
    for i in range(layers):
        pre = f"enc.blk.{i}"
        norm(pre + ".attn_ln")
        attn(pre + ".attn")
        norm(pre + ".mlp_ln")
        mlp(pre + ".mlp")
    norm("enc.ln_post")
    mat("dec.tok_emb", types["emb"], n_vocab, d, 0.3)
    pe, pv = llm.random_matrix(rng, "F32", text_ctx, d, 1.0)
    tensors.append(("dec.pos_emb", [d, text_ctx], "F32", pe))
    p["dec.pos_emb.rows"] = pv
    for i in range(layers):
        pre = f"dec.blk.{i}"
        norm(pre + ".attn_ln")
        attn(pre + ".attn")
        norm(pre + ".cross_ln")
        attn(pre + ".cross")
        norm(pre + ".mlp_ln")
        mlp(pre + ".mlp")
    norm("dec.ln")
    return meta, tensors, p, ids, toks


def sound(rng, n):
    """A rising tone with a second voice and some noise, faded in and out."""
    out = []
    for i in range(n):
        t = i / SR
        f = 300 + 900 * t
        v = 0.4 * math.sin(2 * math.pi * f * t) + 0.15 * math.sin(2 * math.pi * 2.5 * f * t)
        v += rng.gauss(0, 0.02)
        fade = min(1.0, i / 800, (n - i) / 800)
        out.append(struct.unpack("<f", struct.pack("<f", v * fade))[0])
    return out


SAMPLES = [0, 7, 33, 101, 250, 511, 777, 1023, 1500, 2047, 3001, 4095]


def summary(rows):
    flat = [v for r in rows for v in r]
    return f"{math.fsum(flat):.6f} " + " ".join(f"{i}={flat[i]:.6f}" for i in SAMPLES if i < len(flat))


def main():
    out = sys.argv[1]
    rng = random.Random(2109)
    x = sound(rng, 9600)
    with open(f"{out}/sound.f32", "wb") as f:
        f.write(struct.pack(f"<{len(x)}f", *x))
    mel = log_mel(x, 80)
    specs = [("tiny-whisper-f32", 21, dict(conv="F32", attn="F32", mlp="F32", emb="F32")),
             ("tiny-whisper-mixed", 22, dict(conv="F16", attn="Q8_0", mlp="Q8_0", emb="F16"))]
    for name, seed, types in specs:
        cfg = dict(d=64, heads=4, layers=2, n_mels=80)
        meta, tensors, p, ids, toks = build(name, random.Random(seed), types, 64, 4, 2, 80, 40, 24)
        llm.write_gguf(f"{out}/{name}.gguf", meta, tensors)
        audio = encode(p, cfg, mel)
        lines = [f"mel {len(mel)} {summary(mel)}", f"encode {len(audio)} {summary(audio)}"]
        prompt = [ids["sot"], ids["sot"] + 2, ids["transcribe"], ids["no_timestamps"]]  # Italian
        logits = decode_logits(p, cfg, audio, prompt)
        best = sorted(range(len(logits)), key=lambda i: -logits[i])[:5]
        lines.append("logits " + " ".join(f"{i}={logits[i]:.5f}" for i in best))
        space = toks.index(llm.BYTE[32])
        got = []
        while len(got) < 10:
            lg = logits
            cand = [i for i in range(len(lg)) if i <= ids["eot"] and not (not got and i in (ids["eot"], space))]
            nxt = max(cand, key=lambda i: lg[i])
            if nxt == ids["eot"]:
                break
            got.append(nxt)
            logits = decode_logits(p, cfg, audio, prompt + got)
        lines.append("greedy " + " ".join(map(str, got)))
        text = b"".join(bytes(llm.UNBYTE[c] for c in toks[i]) for i in got)
        lines.append("text " + text.decode("utf-8", "replace").strip().encode().hex())
        with open(f"{out}/{name}.expect", "w") as f:
            f.write("\n".join(lines) + "\n")


if __name__ == "__main__":
    main()
