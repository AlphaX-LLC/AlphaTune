#!/usr/bin/env python3
"""Windowed search for PowerPC `lis` + `addi/ori` address materialisation.

Absolute-only matching misses the common base+offset idiom:

    lis  r31, 0x0006                 ; 3C ... 00 06
    ...
    addi r3, r31, -2892              ; -> 0x0005F4B4  ("HALTECH")

This scans each `lis` and looks ahead N instructions for a dependent
`addi`/`ori` on the same register, resolving the final 32-bit constant.
"""
import struct
import sys

path = sys.argv[1]
window = int(sys.argv[2]) if len(sys.argv) > 2 else 24
lo_range = 0x40000
hi_range = 0x60440
interesting_targets = {
    0x5F4B4: "'HALTECH' string",
    0x5E428: "'QUARTET' string",
    0x10000: "64 KiB (EEPROM size)",
    0x81400: "startup region end",
}

data = open(path, 'rb').read()
n = len(data) // 4
words = list(struct.unpack('>%dI' % n, data[:n * 4]))


def signed16(v):
    return v - 0x10000 if v & 0x8000 else v


found = []
for i in range(n):
    w = words[i]
    if (w >> 26) != 15 or ((w >> 16) & 0x1F) != 0:
        continue
    rd = (w >> 21) & 0x1F
    hi = (w & 0xFFFF) << 16
    for j in range(i + 1, min(i + 1 + window, n)):
        w2 = words[j]
        op2 = w2 >> 26
        ra = (w2 >> 16) & 0x1F
        if ra != rd:
            continue
        if op2 == 24:                       # ori
            val = hi | (w2 & 0xFFFF)
        elif op2 == 14:                     # addi
            val = (hi + signed16(w2 & 0xFFFF)) & 0xFFFFFFFF
        else:
            continue
        if val in interesting_targets or (lo_range <= val <= hi_range):
            found.append((i * 4, j * 4, rd, val))
        break

seen = set()
print(f"=== resolved constants in 0x{lo_range:X}..0x{hi_range:X} (window={window}) ===")
for off, off2, rd, val in found:
    key = (val, off)
    if key in seen:
        continue
    seen.add(key)
    tag = interesting_targets.get(val, "")
    print(f"  {off:#08x} (pair@{off2:#08x})  r{rd:<2} = {val:#010x}  {val:<8} {tag}")

print(f"  ({len(found)} sites, {len(seen)} unique)")

print()
print("=== all sites forming the protocol strings ===")
for off, off2, rd, val in found:
    if val in (0x5F4B4, 0x5E428):
        print(f"  {off:#08x}: r{rd} = {val:#010x} -> {interesting_targets[val]}")
