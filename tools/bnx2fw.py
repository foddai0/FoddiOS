#!/usr/bin/env python3
"""Builds the BCM5709 firmware image for the bnx2 driver (ADR-0102).

The NetXtreme II controllers run five small MIPS processors and two RV2P
engines whose code the host driver loads at every start. Broadcom (later
QLogic) published that code as data with permission to redistribute it;
FreeBSD carries it in sys/dev/bce/if_bcefw.h. This tool reads that file and
writes the parts for the BCM5709 ("b09" processor images, "xi" and "xi90"
RV2P code) into one little-endian file the driver embeds:

    magic "BNX2", format 1, then for RXP, TXP, TPAT, COM, CP (in order):
        start address, then text, data, sbss, bss, rodata, each as
        (address, length in bytes, offset in this file or 0 = zeros)
    then RV2P: xi proc1, xi proc2, xi90 proc1, xi90 proc2, each as
        (offset, length in bytes)
    then the data words.

Usage: tools/bnx2fw.py path/to/if_bcefw.h userland/drivers/bnx2/firmware/bcm5709.bin
"""
import re
import struct
import sys

CPUS = ["RXP", "TXP", "TPAT", "COM", "CP"]
SECTIONS = ["Text", "Data", "Sbss", "Bss", "Rodata"]
RV2P = ["bce_xi_rv2p_proc1", "bce_xi_rv2p_proc2", "bce_xi90_rv2p_proc1", "bce_xi90_rv2p_proc2"]


def main():
    src = open(sys.argv[1]).read()

    def scalar(name):
        m = re.search(r"\b%s\s*=\s*(0x[0-9a-fA-F]+|\d+)\s*;" % re.escape(name), src)
        if not m:
            sys.exit("missing %s" % name)
        return int(m.group(1), 0)

    def array(name):
        m = re.search(r"\b%s\s*\[[^\]]*\]\s*=\s*\{([^}]*)\}" % re.escape(name), src)
        if not m:
            sys.exit("missing %s" % name)
        return [int(w, 16) for w in re.findall(r"0x[0-9a-fA-F]+", m.group(1))]

    header_words = 2 + len(CPUS) * (1 + 3 * len(SECTIONS)) + 2 * len(RV2P)
    data = []
    offset = 4 * header_words

    def add(words):
        nonlocal offset
        at = offset
        data.extend(words)
        offset += 4 * len(words)
        return at

    header = [0x32584E42, 1]  # "BNX2"
    for cpu in CPUS:
        p = "bce_%s_b09Fw" % cpu
        header.append(scalar(p + "StartAddr"))
        for s in SECTIONS:
            addr, length = scalar(p + s + "Addr"), scalar(p + s + "Len")
            words = array(p + s)[: length // 4] if length else []
            at = add(words) if any(words) else 0
            header += [addr, length, at]
    for name in RV2P:
        words = array(name)
        header += [add(words), 4 * len(words)]
    assert len(header) == header_words
    with open(sys.argv[2], "wb") as f:
        f.write(struct.pack("<%dI" % len(header), *header))
        f.write(struct.pack("<%dI" % len(data), *data))


main()
