#!/usr/bin/env python3
"""Characterise a Haltech .hfmp firmware blob (PowerPC BE): structure, entropy/zero layout and strings."""
import struct
import sys

path = sys.argv[1]
d = open(path, 'rb').read()
print("file:", path)
print("size:", len(d), hex(len(d)))

print("\n--- first 64 bytes as (u32, u32) pairs ---")
for i in range(0, 64, 8):
    a, b = struct.unpack('>II', d[i:i + 8])
    print(f"  {i:#06x}: {a:#010x} {b:#010x}")

print("\n--- word histogram, first 4 KiB ---")
w = struct.unpack('>%dI' % (4096 // 4), d[:4096])
for word, n in collections.Counter(w).most_common(6):
    print(f"  {word:#010x}  x{n}")

print("\n--- hex dump 0x800..0x1200 ---")
for i in range(0x800, 0x1200, 0x40):
    print(f"  {i:#06x}: " + " ".join(f"{b:02x}" for b in d[i:i + 16]))

runs = []
start = None
for i, b in enumerate(d):
    if b == 0:
        if start is None:
            start = i
    else:
        if start is not None and i - start > 64:
            runs.append((start, i - start))
        start = None
if start is not None and len(d) - start > 64:
    runs.append((start, len(d) - start))

print(f"\n--- zero runs > 64 bytes ({len(runs)} total, first 12) ---")
for s, l in runs[:12]:
    print(f"  {s:#08x}  len {l} ({l / 1024:.1f}K)")

# Printable ASCII runs (candidate strings)
print("\n--- ASCII strings >= 8 chars (first 30) ---")
cur = bytearray()
found = 0
for i, b in enumerate(d):
    if 0x20 <= b < 0x7f:
        cur.append(b)
    else:
        if len(cur) >= 8:
            print(f"  {i - len(cur):#08x}: {cur.decode('ascii')}")
            found += 1
            if found >= 30:
                break
        cur = bytearray()
