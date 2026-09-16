# Haltech Platinum (BKTheta) Reverse Engineering

Interoperability work for the **Haltech Platinum Pro**, whose internal product
codename is **BKTheta** (`Products.MPC_Type_2` = 5, `Variants.BKTheta` = 21).

The vendor tool `ECU Manager 1.14` (`ECUManager.exe`) is a **.NET Framework 2.0
assembly that is not obfuscated**, so the entire host-side protocol
implementation decompiles cleanly to C#. All findings below come from that
decompilation plus the 611 embedded resources inside the assembly.

## Deliverables

| Artifact | Description |
| :--- | :--- |
| [`HALTECH_PLATINUM_SERIAL_PROTOCOL.md`](./HALTECH_PLATINUM_SERIAL_PROTOCOL.md) | Full wire specification: sync, framing, checksums, every command, all workflows |
| [`HALTECH_PLATINUM_TUNE_MAP.md`](./HALTECH_PLATINUM_TUNE_MAP.md) | Calibration layout: the 64 KiB image, all 162 tables, parameter/axis model |
| [`HALTECH_PLATINUM_FIRMWARE.md`](./HALTECH_PLATINUM_FIRMWARE.md) | Firmware image structure, vector table, protocol cross-check, open questions |
| [`haltech_platinum.py`](./haltech_platinum.py) | Reference driver + mock ECU server (no hardware needed) |
| [`haltech_platinum.rs`](./haltech_platinum.rs) | Reference driver for AlphaTune / LibreTune core |
| [`test_haltech_platinum.py`](./test_haltech_platinum.py) | End-to-end driver ↔ mock-ECU test suite |
| [`TODO.md`](./TODO.md) | Consolidated open items: correctness, hardware validation, integration |
| [`tools/`](./tools) | The extraction tooling used to produce all of the above |

## Key findings

* **Transport is not really CAN.** The "CAN-USB" adapter is a Silicon Labs
  **CP210x USB-serial bridge**; ECU Manager just opens it as a COM port at
  **57 600 8N1**. On Linux it is `/dev/ttyUSB0`.
* **Framing:** `CMD REQID LEN [ADDR:4] PAYLOAD CHK`, additive 8-bit checksum.
  Command IDs live in `0x01`–`0x42`; `LEN` never counts the 4 address bytes.
* **Synchronisation:** flush `0xFF`; the ECU answers `0xFF`, then a 2-byte
  `0xFF` guard follows every request.
* **One outstanding request at a time**, 1 000 ms response timeout, 64-byte
  maximum payload.
* **The tune is a flat 64 KiB EEPROM image**, read/written in ≤64-byte blocks,
  with a server-side change counter so tooling can fetch only deltas.
* **Burning a tune requires inhibiting RAM load first** (`0x38`), otherwise the
  ECU's own processes can overwrite the freshly written calibration.
* **Firmware and base maps ship inside `.hfmp` files, which are just ZIPs** —
  containing a big-endian **PowerPC (MPC5xx)** firmware blob plus the
  `_info.xml` identity/MD5 records.

## Using the Python driver

```bash
# Terminal A — a fake ECU, so nothing can be damaged by experimenting
python3 haltech_platinum.py --mock-ecu --listen 5000

# Terminal B — talk to it
python3 haltech_platinum.py --tcp localhost:5000 --info
python3 haltech_platinum.py --tcp localhost:5000 --dump-tune tune.bin
python3 haltech_platinum.py --tcp localhost:5000 --realtime 384,385,230

# Against real hardware
python3 haltech_platinum.py --port /dev/ttyUSB0 --info
```

Requires `pyserial` only for `--port`.

Run the test suite (driver against the mock, over a real socket):

```bash
python3 test_haltech_platinum.py
```

## Using the Rust driver

`haltech_platinum.rs` is a standalone reference module, mirroring the
conventions of the sibling `E6Kv634/reverse_engineering/haltech_e6k.rs`. It is
generic over `Read + Write`, depends only on `thiserror`, and carries its own
scripted-ECU unit tests:

```bash
cargo test          # 15 tests
```

## Regenerating the extracted artifacts

Everything vendor-derived lives under `vendor/`, which is **git-ignored** — it
is kept locally for analysis only. To rebuild it from the vendor install:

```bash
export DOTNET_ROOT="$HOME/.dotnet"
export PATH="$DOTNET_ROOT:$HOME/.dotnet/tools:$PATH"

# 1. Decompile the assembly to C#.
dotnet tool install --global ilspycmd --version 9.0.0.7889
ilspycmd "ECU Manager 1.14/ECUManager.exe" -o vendor/decompiled

# 2. Dump the 611 embedded resources, then unpack the .resources containers.
dotnet run --project tools/dump_resources/dump_resources.csproj -c Release -- \
    "ECU Manager 1.14/ECUManager.exe" vendor/resources
dotnet run --project tools/unpack_resources/unpack_resources.csproj -c Release -- \
    vendor/resources vendor/unpacked

# 3. The BKTheta firmware package is a ZIP of its own; extract it flat into
#    vendor/firmware/ (that is where tools/firmware/ expects the blob).
unzip -j vendor/unpacked/com.Haltech.ECUManager.Resources.Firmware.Firmware.resources/\
'Haltech-BKTheta-1.13.0.hfmp' -d vendor/firmware
```

Helper scripts for indexing the decompiled source and tabulating every protocol
class are in `tools/`:

```bash
python3 tools/index_types.py vendor/decompiled/ECUManager.decompiled.cs SerialComs
python3 tools/extract_protocol.py vendor/decompiled/ECUManager.decompiled.cs
```

Extract the tune map (patches a *local copy* of the vendor assembly so the
settings tree can be built under Mono, then serialises it to JSON):

```bash
./tools/tunemap/gen_tune_map.sh          # -> vendor/tunemap/tune_map.json
python3 tools/tunemap/gen_tune_map_doc.py # -> HALTECH_PLATINUM_TUNE_MAP.md
```

Analyse the firmware image with Ghidra headless (imports the blob at base 0 as
big-endian PowerPC and emits a structural report):

```bash
./tools/firmware/gen_firmware_report.sh   # -> vendor/ghidra/*.txt
```

## Status

- [x] Wire protocol fully specified and implemented (Python + Rust)
- [x] Round-trip tested against a mock ECU (29 Python / 15 Rust assertions)
- [x] Tune map layout decoded: 3054 parameters and 162 tables for fw 1.13
- [x] Firmware image characterised: vector table, 1239 functions, protocol
      strings cross-checked — see `HALTECH_PLATINUM_FIRMWARE.md` §5 for what is
      deliberately left open (datalog RAM layout, command dispatcher)

### Open item requiring hardware validation

The `0x0C 05` change-range `length` field is the **only** place where the vendor
implementation is internally inconsistent: records are 6 bytes apart and counted
as `(LEN - 8) / 6` (so `{u32 address, u16 length}`), yet ECU Manager reads the
length from bytes `r[5]`/`r[6]` — one byte into the next record. The drivers here
implement the self-consistent interpretation. See
`HALTECH_PLATINUM_SERIAL_PROTOCOL.md` §11 item 3.

## Legal

This is an independent interoperability effort: the protocol was determined by
observing and decompiling the vendor tool for the purpose of writing original,
compatible software. No vendor code or binaries are redistributed here — the
`vendor/` directory is local-only and git-ignored. See the repository
`THIRD_PARTY_NOTICES.md`.
