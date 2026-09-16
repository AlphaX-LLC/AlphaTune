#!/usr/bin/env python3
"""Assemble HALTECH_PLATINUM_TUNE_MAP.md from the extracted tune_map.json."""
import json
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))          # tools/tunemap
ROOT = os.path.dirname(os.path.dirname(HERE))              # reverse_engineering
JSON = os.path.join(ROOT, "vendor", "tunemap", "tune_map.json")
OUT = os.path.join(ROOT, "HALTECH_PLATINUM_TUNE_MAP.md")

if not os.path.exists(JSON):
    sys.exit(f"{JSON} not found - run tools/tunemap/gen_tune_map.sh first")

data = json.load(open(JSON))
v13 = data["variants"]["BKTheta_1_13"]["entries"]
v11 = data["variants"]["BKTheta_1_11"]["entries"]
v12 = data["variants"]["BKTheta_1_12"]["entries"]

tables = [e for e in v13 if e["type"] == "MapDataAdapter"]
tables.sort(key=lambda e: int(e["details"]["MapIndex"]))


def rows_for(prefix):
    out = []
    for e in v13:
        if e["path"].startswith(prefix):
            out.append((int(e["abs_address"]), e))
    out.sort()
    return out


table_rows = "\n".join(
    "| {} | {} | {} | {}×{} | {} | {} |".format(
        e["details"]["MapIndex"], e["path"].split(".")[2], e["abs_address"],
        e["details"]["RowCount"], e["details"]["ColumnCount"],
        e["details"]["ElementWidthInBytes"], e["size"])
    for e in tables
)

axis_rows = "\n".join(
    "| {} | {} | {} | {} |".format(e["path"].split(".")[3], addr, e["size"], e["type"])
    for addr, e in rows_for("Settings.Tables.BaseFuel.")
)

header_rows = "\n".join(
    "| {} | {} | {} | {} |".format(e["path"].split(".")[2], addr, e["size"], e["type"])
    for addr, e in rows_for("Settings.Header.")
)

groups = sorted({e["path"].split(".")[1] for e in v13})
group_list = ", ".join(f"`{g}`" for g in groups)

n2d = sum(1 for e in tables if int(e["details"]["RowCount"]) > 1)
typed = {}
for e in v13:
    typed[e["type"]] = typed.get(e["type"], 0) + 1
type_rows = "\n".join(
    "| `{}` | {} |".format(k, v) for k, v in sorted(typed.items(), key=lambda kv: -kv[1]))
with_opts = sum(1 for e in v13 if e.get("options"))
with_default = sum(1 for e in v13 if e.get("default") is not None)

DOC = f"""# Haltech Platinum (BKTheta) Tune Map Layout

**Derived from Haltech `ECU Manager 1.14` (`ECUManager.exe`)**  
**Platform:** Haltech Platinum Pro — product `MPC_Type_2` (5), variant `BKTheta` (21)  
**Firmware versions covered:** 1.11, 1.12, 1.13

Companion to [`HALTECH_PLATINUM_SERIAL_PROTOCOL.md`](./HALTECH_PLATINUM_SERIAL_PROTOCOL.md).
That document covers *how to talk to* the ECU; this one covers *what the bytes mean*.

> Independent interoperability data derived by decompilation. Not affiliated with
> or endorsed by Haltech. See the repository `THIRD_PARTY_NOTICES.md`.

---

## 1. The calibration image

The tune is a **single flat 65 536-byte (64 KiB) EEPROM image**, read and written
in ≤64-byte blocks over the wire (commands `0x03` / `0x04`). Every parameter is
simply an offset into that image, so the entire map below is expressed as
`name → (address, size, type, scaling)`.

Addresses are **byte offsets into the 64 KiB image** and are identical to the
addresses used in `0x03`/`0x04`/`0x34` frames, so the map can be used directly
against the protocol driver.

### 1.1 Header (offsets 0–95)

| Field | Address | Size | Type |
| :--- | ---: | ---: | :--- |
{header_rows}

* `HEADER_FILE_HEADER` (10 bytes) and `HEADER_FILE_VERSION` (8 bytes) are ASCII tags.
* `HEADER_CHANGES_COUNTER` (u32 at 18) is the counter the ECU reports via
  `0x0C 05` — see the protocol spec §6.4.
* `HEADER_MD5` (32 bytes at 64) is the image identity hash.

---

## 2. How the map is defined

Haltech does not ship a text/INI definition file for this platform. The map is a
**code-generated tree of `SettingObject`s**, declared per firmware version in
classes such as `EType2_01_13_Settings` (`com.Haltech.ECUManager.Core.ECUMap.Versioning`).

Each node carries:

* an **`Offset`**, which is **relative to its parent** — only the root groups hold
  absolute addresses;
* a `Name`;
* a `Settings` collection of leaf parameters.

Therefore:

```
absolute_address(setting) = setting.Offset + Σ (parent.Offset for every ancestor)
```

For example `LimpMode` has `Offset = 56576` and its child `OIL_TEMP_ENABLED` has
`Offset = 54`, giving absolute address **56630**.

Parameter types seen in the tree:

| Type | Count | Meaning |
| :--- | ---: | :--- |
{type_rows}

* `NumberMapSetting` — a signed/unsigned integer scaled by a `UnitType`.
* `OptionMapSetting` — an enumeration, optionally packed into bit fields
  (`BitStart`/`BitEnd`).
* `BitsSetting` — raw bit flags.
* `ListSetting` — an array (used for table axes).
* `MapDataAdapter` — a **table**: the 2D/3D fuel/ignition-style maps.
* `AsciiStringSetting` — text stored in the image.
* `VirtualSetting` — computed/derived, not stored.

---

## 3. Tables

A table is not a single field: it is a small group of parameters sharing a
namespace. For `Tables.BaseFuel` (the main VE/fuel map):

| Field | Address | Size | Type |
| :--- | ---: | ---: | :--- |
{axis_rows}

So a table is fully self-describing:

```
row_count       = u8  at TABLE_AXIS_Y_LENGTH          (1..32)
col_count       = u8  at TABLE_AXIS_X_LENGTH          (1..32)
row_axis_source = i16 at TABLE_DATASRC_Y   (ChannelType driving the rows)
col_axis_source = i16 at TABLE_DATASRC_X   (ChannelType driving the columns)
row_breakpoints = row_count × 2-byte values at TABLE_AXIS_Y
col_breakpoints = col_count × 2-byte values at TABLE_AXIS_X
cells           = row_count × col_count × 2-byte values at TABLE_DATA
```

`TABLE_AXIS_X`/`TABLE_AXIS_Y` are laid out with the full 32 slots reserved
(64 bytes each) regardless of the active length, which is why `TABLE_DATA` always
begins 64 bytes after the start of `TABLE_AXIS_Y`.

`TABLE_DATASRC_X|Y` hold a **`ChannelType` ID** (see
`HALTECH_PLATINUM_SERIAL_PROTOCOL.md` §6.6). For example `384` = `RPM` and
`385` = `Load`, and those same IDs are what you pass to the `0x0B` realtime
request — so the axis channels can be polled live for AutoTune-style workflows.

### 3.1 All 162 tables (firmware 1.13)

`MapIndex` is the index used by the `0x06` data-page request. Sizes are in bytes.

| Page | Name | Address | Rows×Cols | Elem | Bytes |
| ---: | :--- | ---: | :--- | ---: | ---: |
{table_rows}

{n2d} of the 162 tables are true 2-D tables; the remainder are 1×N lookup curves
(which use the same row/column machinery with `row_count == 1`).

---

## 4. Parameter groups

The 1.13 map is organised into {len(groups)} top-level groups:

{group_list}

Summary for firmware 1.13:

| Property | Value |
| :--- | ---: |
| Parameters | {len(v13)} |
| … with an option list | {with_opts} |
| … with a default value | {with_default} |
| Tables | {len(tables)} |
| Firmware 1.11 parameters | {len(v11)} |
| Firmware 1.12 parameters | {len(v12)} |

Group and parameter names are the vendor's own identifiers (upper-case for
leaf parameters, mixed case for groups), so they map 1:1 onto the labels ECU
Manager displays.

---

## 5. Using the data

The full machine-readable map is written to `vendor/tunemap/tune_map.json`
(vendor-derived, git-ignored). Structure:

```jsonc
{{
  "generated_from": ".../ECUManager.exe",
  "variants": {{
    "BKTheta_1_13": {{
      "ecu_map_type": "...EType2_01_13_ECUMap",
      "count": {len(v13)},
      "entries": [
        {{
          "path": "Settings.Tables.BaseFuel.TABLE_DATA",
          "group": "BaseFuel",
          "name": "TABLE_DATA",
          "type": "MapDataAdapter",
          "offset": 136,               // relative to parent
          "abs_address": 4232,         // byte offset into the 64 KiB image
          "size": 2048,
          "min": null, "max": null, "unit": null,
          "bit_start": ..., "bit_end": ..., "out_of_range": ...,
          "options": [ {{"value": 0, "label": "Disabled"}}, ... ],
          "default": "...",
          "details": {{ "RowCount": "32", "ColumnCount": "32",
                       "ElementWidthInBytes": "2", "Signed": "True",
                       "MapIndex": "0", "BitMask": "4294967295" }}
        }}
      ]
    }}
  }}
}}
```

Typical use:

```python
import json
m = json.load(open("vendor/tunemap/tune_map.json"))["variants"]["BKTheta_1_13"]["entries"]
by_path = {{e["path"]: e for e in m}}

fuel = by_path["Settings.Tables.BaseFuel.TABLE_DATA"]
img  = drv.download_tune()                 # 64 KiB image, see the protocol spec
cells = img[fuel["abs_address"]:fuel["abs_address"] + fuel["size"]]
```

---

## 6. Regenerating / caveats

Regenerate with:

```bash
./tools/tunemap/gen_tune_map.sh
```

Two caveats, both deliberate:

1. **The tree is extracted unfiltered.** ECU Manager applies per-variant
   *filters* (`EType2_Filter_BKTheta_01_13.Settings`) that hide or constrain
   settings which do not apply to a given product. Those filters rely on .NET
   Framework CLR internals that do not exist under Mono, so the extraction tool
   neutralises them (`tools/tunemap/PatchAssembly.cs`) and the result is the
   **superset** of every setting the platform can express. That is the right
   input for a third-party tuner, but it means a handful of parameters may be
   inert on a specific ECU until enabled by the corresponding condition.
2. **Enable/legality conditions are not captured.** The tree also carries
   `EnableOn` / `DisableOn` conditions (e.g. "only when the oil-temp input is
   enabled"). Those are evaluated at runtime and are not serialised here; the
   `details` block gives the raw limits and bit fields instead.

Both are candidates for a follow-up pass; neither blocks reading or writing the
calibration.
"""

open(OUT, "w").write(DOC)
print(f"wrote {OUT} ({len(DOC)} bytes)")
