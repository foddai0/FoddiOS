#!/usr/bin/env python3
"""Checks a WAV file that QEMU recorded from the sound card (the sound
test, ADR-0083 and ADR-0084): the loud part must be made of the expected
sounds, one after the other. Each sound is a group of frequencies played
together (written HZ,HZ...); in a clean 100 ms window one group is
strong and nothing much is heard at its control frequencies (between and
around its own, and the other groups' frequencies).

Usage: tools/wavcheck.py FILE.wav GROUP [GROUP...]
       tools/wavcheck.py FILE.wav --levels HZ LEVEL [LEVEL...]

With --levels, one tone plays while its volume changes (the sound
controls test, ADR-0090): the recording must hold each LEVEL (the tone's
peak in sample units, 0 for silence) for at least 300 ms, in that order.

QEMU writes the header's sizes when it ends; if it was stopped hard they
are zero, so the samples are read to the end of the file. Plain Python
(a Goertzel filter per frequency), no libraries.
"""
import math
import struct
import sys


def read_wav(path):
    data = open(path, "rb").read()
    if data[:4] != b"RIFF" or data[8:12] != b"WAVE":
        sys.exit(f"wavcheck: {path} is not a WAV file")
    at, rate, channels, bits, pcm = 12, 0, 0, 0, b""
    while at + 8 <= len(data):
        tag, size = data[at:at + 4], struct.unpack("<I", data[at + 4:at + 8])[0]
        body = at + 8
        if tag == b"fmt ":
            _, channels, rate, _, _, bits = struct.unpack("<HHIIHH", data[body:body + 16])
        elif tag == b"data":
            end = body + size if size else len(data)
            pcm = data[body:end]
            break
        at = body + size + (size & 1)
    if bits != 16 or not rate or not channels:
        sys.exit(f"wavcheck: unsupported format ({bits} bits, {rate} Hz, {channels} channels)")
    frames = len(pcm) // (2 * channels)
    left = struct.unpack(f"<{frames * channels}h", pcm[:frames * channels * 2])[::channels]
    return rate, left


def power(block, rate, hz):
    w = 2 * math.pi * hz / rate
    c = 2 * math.cos(w)
    s1 = s2 = 0.0
    for x in block:
        s1, s2 = x + c * s1 - s2, s1
    return (s1 * s1 + s2 * s2 - c * s1 * s2) / len(block)


def controls_of(group, others):
    marks = sorted(group)
    mids = [(a + b) / 2 for a, b in zip(marks, marks[1:])]
    return mids + [marks[-1] * 1.7, marks[0] * 0.6] + [f for f in others if f not in group]


def check_levels(path, hz, levels):
    rate, samples = read_wav(path)
    window = rate // 10
    # A tone of peak A has the power A * A * window / 4 at its frequency.
    peaks = [
        2 * math.sqrt(power(samples[at:at + window], rate, hz) / window)
        for at in range(0, len(samples) - window + 1, window)
    ]
    at = 0
    for n, level in enumerate(levels):
        run = 0
        while at < len(peaks) and run < 3:
            near = abs(peaks[at] - level) <= max(0.12 * level, 60)
            run = run + 1 if near else 0
            at += 1
        if run < 3:
            seen = " ".join(f"{p:.0f}" for p in peaks)
            sys.exit(f"wavcheck: level {n + 1} of {levels} at {hz:g} Hz was not found, after the others; levels: {seen}")
    print(f"wavcheck: {hz:g} Hz played at the levels {', '.join(f'{x:g}' for x in levels)}, in this order")


def main():
    if len(sys.argv) < 3:
        sys.exit(__doc__)
    path = sys.argv[1]
    if sys.argv[2] == "--levels":
        if len(sys.argv) < 5:
            sys.exit(__doc__)
        return check_levels(path, float(sys.argv[3]), [float(x) for x in sys.argv[4:]])
    groups = [[float(f) for f in arg.split(",")] for arg in sys.argv[2:]]
    every = [f for g in groups for f in g]
    rate, samples = read_wav(path)
    window = rate // 10
    loud = []
    for at in range(0, len(samples) - window + 1, window):
        block = samples[at:at + window]
        if max(abs(x) for x in block) > 1000:
            loud.append(block)
    if len(loud) < 5 * len(groups):
        sys.exit(f"wavcheck: only {len(loud) * 100} ms of sound in {path} ({len(samples) / rate:.1f} s recorded)")
    controls = [controls_of(g, every) for g in groups]
    clean = [0] * len(groups)
    for block in loud:
        for i, group in enumerate(groups):
            tones = [power(block, rate, f) for f in group]
            noise = max(power(block, rate, f) for f in controls[i])
            if min(tones) > 100 * max(noise, 1.0):
                clean[i] += 1
                break
    names = ["+".join(f"{f:g}" for f in g) + " Hz" for g in groups]
    for name, n in zip(names, clean):
        if n < 5:
            sys.exit(f"wavcheck: {name} clean in only {n} loud 100 ms windows")
    good = sum(clean)
    if good < 0.8 * len(loud):
        sys.exit(f"wavcheck: only {good} of {len(loud)} loud 100 ms windows are clean")
    found = ", ".join(f"{name} in {n}" for name, n in zip(names, clean))
    print(f"wavcheck: {found} of {len(loud)} loud 100 ms windows ({rate} Hz recording)")


if __name__ == "__main__":
    main()
