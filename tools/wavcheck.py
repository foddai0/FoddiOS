#!/usr/bin/env python3
"""Checks a WAV file that QEMU recorded from the sound card (the sound
test, ADR-0083): the loud part must hold every expected frequency and
nothing much at the control frequencies between them.

Usage: tools/wavcheck.py FILE.wav HZ [HZ...]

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


def main():
    if len(sys.argv) < 3:
        sys.exit(__doc__)
    path, want = sys.argv[1], [float(f) for f in sys.argv[2:]]
    rate, samples = read_wav(path)
    window = rate // 10
    loud = []
    for at in range(0, len(samples) - window + 1, window):
        block = samples[at:at + window]
        if max(abs(x) for x in block) > 1000:
            loud.append(block)
    if len(loud) < 5:
        sys.exit(f"wavcheck: only {len(loud) * 100} ms of sound in {path} ({len(samples) / rate:.1f} s recorded)")
    # Control frequencies: halfway between the expected ones, and above.
    marks = sorted(want)
    controls = [(a + b) / 2 for a, b in zip(marks, marks[1:])] + [marks[-1] * 1.7, marks[0] * 0.6]
    good = 0
    for block in loud:
        tones = [power(block, rate, f) for f in want]
        noise = max(power(block, rate, f) for f in controls)
        if min(tones) > 100 * max(noise, 1.0):
            good += 1
    share = good / len(loud)
    names = " and ".join(f"{f:g} Hz" for f in want)
    if share < 0.8:
        sys.exit(f"wavcheck: {names} clean in only {good} of {len(loud)} loud 100 ms windows")
    print(f"wavcheck: {names} found in {good} of {len(loud)} loud 100 ms windows ({rate} Hz recording)")


if __name__ == "__main__":
    main()
