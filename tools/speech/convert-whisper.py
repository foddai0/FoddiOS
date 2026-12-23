#!/usr/bin/env python3
"""Converts a published Whisper checkpoint to the GGUF layout that the
FoddiOS speech engine reads (ADR-0109, libc/speech/src/model.rs).

Usage: convert-whisper.py CHECKPOINT.pt WHISPER_ASSETS_DIR OUT.gguf [f16|f32]

CHECKPOINT.pt is one of the model files that OpenAI publishes for its
Whisper models (code and weights under the MIT licence). WHISPER_ASSETS_DIR
is the `whisper/assets` folder of the same project, for the vocabulary
(`multilingual.tiktoken` or `gpt2.tiktoken`); the language list is read
from `whisper/tokenizer.py` next to it. Nothing here imports PyTorch: the
checkpoint is a zip archive with a pickle that names the tensors and raw
little-endian storages, and only the few classes such a pickle uses are
accepted when it is read.

The result keeps the published weights as they are (F16 by default; the
1-D tensors as F32) and records the sizes, the vocabulary and the special
tokens in the metadata.
"""

import ast
import base64
import importlib.util
import os
import pickle
import re
import struct
import sys
import zipfile

_spec = importlib.util.spec_from_file_location(
    "llm_mktiny", os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "llm", "mktiny.py"))
llm = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(llm)

STORAGE = {"FloatStorage": ("f", 4), "HalfStorage": ("e", 2)}


class Tensor:
    def __init__(self, storage, offset, size, stride):
        self.storage, self.offset, self.size, self.stride = storage, offset, tuple(size), tuple(stride)

    def values(self, archive):
        kind, key = self.storage
        fmt, width = STORAGE[kind]
        raw = archive[key]
        n = 1
        for s in self.size:
            n *= s
        # Published checkpoints are contiguous; anything else is refused.
        want, acc = [], 1
        for s in reversed(self.size):
            want.insert(0, acc)
            acc *= s
        if tuple(want) != self.stride and n > 1:
            raise ValueError("non-contiguous tensor")
        return list(struct.unpack_from(f"<{n}{fmt}", raw, self.offset * width))


class Reader(pickle.Unpickler):
    def find_class(self, module, name):
        if (module, name) == ("collections", "OrderedDict"):
            import collections
            return collections.OrderedDict
        if (module, name) == ("torch._utils", "_rebuild_tensor_v2"):
            return lambda storage, offset, size, stride, *rest: Tensor(storage, offset, size, stride)
        if module == "torch" and name in STORAGE:
            return name
        raise pickle.UnpicklingError(f"refused {module}.{name}")

    def persistent_load(self, pid):
        # ("storage", kind, key, location, size)
        return (pid[1], pid[2])


def load(path):
    z = zipfile.ZipFile(path)
    names = z.namelist()
    pkl = next(n for n in names if n.endswith("data.pkl"))
    root = pkl[: -len("data.pkl")]
    obj = Reader(z.open(pkl)).load()
    store = {}

    class Lazy(dict):
        def __missing__(self, key):
            v = z.read(f"{root}data/{key}")
            self[key] = v
            return v
    return obj, Lazy(store)


def languages(assets):
    src = open(os.path.join(assets, "..", "tokenizer.py"), encoding="utf-8").read()
    m = re.search(r"LANGUAGES = (\{.*?\n\})", src, re.S)
    return list(ast.literal_eval(m.group(1)).keys())


TIMESTAMPS = 1501
# The smallest vocabulary of the multilingual models (the English-only
# models have 51864 tokens).
MULTILINGUAL_VOCAB = 51865


def special_tokens(n_vocab, eot, all_languages, multilingual):
    """The languages and the special tokens after the text tokens, in the
    order of the published tokenizer."""
    n_lang = n_vocab - eot - 2 - 6 - TIMESTAMPS
    if multilingual and not 0 < n_lang <= len(all_languages):
        raise SystemExit(f"unexpected vocabulary size {n_vocab}")
    langs = all_languages[:n_lang] if multilingual else []
    return langs, (["<|endoftext|>", "<|startoftranscript|>"] + [f"<|{c}|>" for c in langs] +
                   ["<|translate|>", "<|transcribe|>", "<|startoflm|>", "<|startofprev|>", "<|nospeech|>",
                    "<|notimestamps|>"] + [f"<|{i * 0.02:.2f}|>" for i in range(TIMESTAMPS)])


def main():
    ckpt, assets, out = sys.argv[1:4]
    ty = sys.argv[4].upper() if len(sys.argv) > 4 else "F16"
    obj, archive = load(ckpt)
    dims, state = obj["dims"], obj["model_state_dict"]
    multilingual = dims["n_vocab"] >= MULTILINGUAL_VOCAB
    vocab_file = "multilingual.tiktoken" if multilingual else "gpt2.tiktoken"
    ranks = {}
    for line in open(os.path.join(assets, vocab_file)):
        if line.strip():
            tok, rank = line.split()
            ranks[int(rank)] = base64.b64decode(tok)
    toks = ["".join(llm.BYTE[b] for b in ranks[i]) for i in range(len(ranks))]
    eot = len(toks)
    langs, specials = special_tokens(dims["n_vocab"], eot, languages(assets), multilingual)
    toks += specials
    if len(toks) != dims["n_vocab"]:
        raise SystemExit(f"vocabulary {len(toks)} != {dims['n_vocab']}")
    sot = eot + 1
    meta = [("general.architecture", "whisper"), ("general.name", os.path.basename(ckpt)),
            ("general.author", "OpenAI"), ("general.license", "MIT"),
            ("general.license.name", "MIT License, Copyright (c) 2022 OpenAI")]
    for k in ("n_mels", "n_audio_ctx", "n_audio_state", "n_audio_head", "n_audio_layer",
              "n_text_ctx", "n_text_state", "n_text_head", "n_text_layer", "n_vocab"):
        meta.append((f"whisper.{k}", int(dims[k])))
    meta += [("tokenizer.ggml.model", "gpt2"), ("tokenizer.ggml.tokens", (llm.T_STR, toks)),
             ("whisper.languages", (llm.T_STR, langs)),
             ("whisper.token.eot", eot), ("whisper.token.sot", sot),
             ("whisper.token.translate", sot + 1 + len(langs)), ("whisper.token.transcribe", sot + 2 + len(langs)),
             ("whisper.token.no_timestamps", sot + 6 + len(langs))]

    rename = [(r"^encoder\.conv(\d)\.", r"enc.conv\1."), (r"^encoder\.ln_post\.", "enc.ln_post."),
              (r"^encoder\.blocks\.(\d+)\.", r"enc.blk.\1."), (r"^decoder\.blocks\.(\d+)\.", r"dec.blk.\1."),
              (r"^decoder\.ln\.", "dec.ln."), (r"\.cross_attn_ln\.", ".cross_ln."), (r"\.cross_attn\.", ".cross."),
              (r"\.query\.", ".q."), (r"\.key\.", ".k."), (r"\.value\.", ".v."), (r"\.out\.", ".o."),
              (r"\.mlp\.0\.", ".mlp.up."), (r"\.mlp\.2\.", ".mlp.down.")]
    tensors = []
    for name, t in state.items():
        if name == "encoder.positional_embedding":
            continue   # computed by the engine (sinusoids)
        if name == "decoder.token_embedding.weight":
            new = "dec.tok_emb"
        elif name == "decoder.positional_embedding":
            new = "dec.pos_emb"
        elif name == "alignment_heads":
            continue
        else:
            new = name
            for a, b in rename:
                new = re.sub(a, b, new)
        vals = t.values(archive)
        size = list(t.size)
        if len(size) == 3:          # convolution (out, in, width): rows of in * width
            size = [size[0], size[1] * size[2]]
        dims_ = list(reversed(size))
        if len(size) == 1 or ty == "F32":
            data, tname = struct.pack(f"<{len(vals)}f", *vals), "F32"
        else:
            data, tname = struct.pack(f"<{len(vals)}e", *vals), "F16"
        tensors.append((new, dims_, tname, data))
        print(f"{name} -> {new} {size} {tname}", file=sys.stderr)
    llm.write_gguf(out, meta, tensors)


if __name__ == "__main__":
    main()
