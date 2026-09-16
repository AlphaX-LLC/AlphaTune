#!/usr/bin/env python3
"""Characterise the BKTheta firmware image layout.

If the image is linked at base 0, the code should contain many 4-byte values
that point back into the image (a vector table, function-pointer tables, jump
tables). A relocated/partial image shows almost none.
"""
import collections
import struct
import sys

path = sys.argv[1]
data = open(path, 'rb').read()
size = len(data)
n = size // 4
words = struct.unpack('>%dI' % n, data[:n * 4])

in_range = [i for i, w in enumerate(words) if 0x1000 <= w < size]
print("file size            :", hex(size))
print("words                :", n)
print("words pointing into image (0x1000..size):", len(in_range),
      f"({100.0 * len(in_range) / n:.2f}%)")

# Cluster the in-image pointers to find tables.
offsets = [i * 4 for i in in_range]
clusters = []
cur = [offsets[0]] if offsets else []
for o in offsets[1:]:
    if o - cur[-1] <= 16:
        cur.append(o)
    else:
        clusters.append(cur)
        cur = [o]
if cur:
    clusters.append(cur)
big = [c for c in clusters if len(c) >= 8]
big.sort(key=len, reverse=True)
print(f"\npointer clusters (>=8 entries, adjacency <=16B): {len(big)}")
for c in big[:12]:
    vals = [struct.unpack_from('>I', data, o)[0] for o in c]
    print(f"  at {c[0]:#08x}..{c[-1]:#08x}  n={len(c):<5} "
          f"targets {min(vals):#08x}..{max(vals):#08x}")

# Where do pointers target?
targets = collections.Counter()
for i in in_range:
    targets[words[i] >> 12] += 1
print("\ntop target pages (4 KiB):")
for page, cnt in targets.most_common(10):
    print(f"  {page << 12:#08x}  {cnt}")

# Is the tail region (strings) reachable as data?
print("\nstring region 0x5E428 / 0x5F4B4: any in-image pointer within +/-4 KiB?")
for name, addr in (("QUARTET", 0x5E428), ("HALTECH", 0x5F4B4)):
    near = [hex(i * 4) for i in in_range if abs(words[i] - addr) <= 0x1000]
    print(f"  {name}: {len(near)} pointer(s) near it {near[:6]}")
