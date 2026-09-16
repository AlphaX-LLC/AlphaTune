# Haltech Platinum (BKTheta) — TODO / Open Items

Consolidated follow-up list for the reverse-engineering work in this directory.
Items are grouped by whether they block real use, need hardware, or are
nice-to-have. Context for each lives in the linked document.

Legend: 🔴 blocks real use · 🟡 needs a physical ECU · 🔵 independent follow-up

---

## 🔴 Correctness

- [ ] **Validate the `0x0C 05` change-range `length` field on real hardware.**
      Records are 6 bytes apart and counted as `(LEN - 8) / 6`, so the natural
      layout is `{u32 address, u16 length}`; but ECU Manager 1.14 reads the length
      from bytes `r[5]`/`r[6]`, one byte into the next record. Both readings cannot
      be right, and a 7-byte stride is ruled out because it would misplace the
      *address* of every record after the first.
      The drivers implement `{u32 address, u16 length}`.
      A driver that only ever sees a **single** range is unaffected either way —
      the bug only shows up on multi-range deltas.
      → `HALTECH_PLATINUM_SERIAL_PROTOCOL.md` §6.4, §11 item 3
      → `haltech_platinum.py` `get_eeprom_ranges()`, `haltech_platinum.rs` same
- [ ] **Confirm the response `LEN` semantics for `0x03`/`0x34` reads against a real
      ECU.** The spec says the request carries the *return* length and no payload
      (8-byte request), while writes carry the *data* length (`LEN + 8`). This is
      derived from two independent code paths but has not been seen on the wire.
- [ ] **Verify `ResetRequest` (0x07) behaviour.** The vendor tool writes the command
      ID where the request tag belongs, and its response validation expects a 3-byte
      frame the parser can never produce. Currently treated as fire-and-forget —
      confirm whether the ECU actually answers.

## 🔴 Firmware write / reflash — **not implemented, not tested**

Writing a **modified firmware image** back to the ECU is a different code path from
burning a tune, and it is currently the largest untested area of this work. The
firmware update commands are documented (`HALTECH_PLATINUM_SERIAL_PROTOCOL.md` §6.8)
but **nothing implements or exercises them**, and the brick risk is real.

Status of what exists today:

| Piece | State |
| :--- | :--- |
| Command definitions (`0x20` erase, `0x21` is-erased, `0x23` write) | constants only, in both drivers |
| `reboot_to_bootcode()` (`0x39`) | implemented (Python + Rust) |
| `set_ecu_variant()` (`0x37`) | implemented |
| Firmware **erase / write / verify** methods | ❌ absent from `haltech_platinum.py` **and** `haltech_platinum.rs` |
| Firmware update workflow in the spec (§10) | ❌ absent — §10 covers handshake, tune download, tune burn, realtime, reset |
| Any test coverage for the firmware path | ❌ none |

- [ ] **Implement the firmware update path in both drivers.**
      `erase_firmware()` (`0x20` + `"HALTECH"`), `is_firmware_erased()` (`0x21`),
      `write_firmware(address, block)` (`0x23`, ≤64-byte blocks, echo-ACK), and the
      UDS `CheckProgrammingDependencies` routine (`0x0C 09`, routine `0xFF01`).
      Note the asymmetry versus tune writes: firmware blocks go to the firmware's own
      address space, **not** the 64 KiB calibration image.
- [ ] **Determine the firmware address space.** `0x23` takes a 32-bit address, but we
      have not established what address the `.hfmp` blob is written *to*. The Ghidra
      analysis put the image at load base 0, and the first 256 bytes look like a
      vector table — but the flash/flash-block layout, sector size and the mapping
      between file offset and `0x23` address are all unknown. **Resolve this before
      attempting any write.**
- [ ] **Document the full firmware-update workflow in the spec (new §10.6).**
      Expected shape: enter boot/programming mode → `0x20` erase → poll `0x21` until
      erased → stream `0x23` blocks with echo-ACK → dependency check → reboot.
      Mark every step that is inferred rather than observed.
- [ ] **Understand the `bspatch.exe` / `BSDIFF40` patch flow.** ECU Manager 1.14 ships
      `bspatch.exe`, and its strings contain the `BSDIFF40` magic, so Haltech very
      likely distributes **binary diffs** against a known-good base image and patches
      in place via bspatch before flashing — rather than shipping whole `.blob`
      files. That flow (which base image, where patches come from, how the result is
      verified) is undocumented, and it is probably the mechanism to follow if the
      goal is *modified* firmware rather than stock updates. No patch files are
      present locally; ECU Manager has updater dialogs and an HTTP client, so they
      appear to be fetched on demand.
- [ ] **Establish a brick-recovery procedure first.** Before writing anything:
      confirm how to force bootcode entry (`0x39` over serial, a hardware pin/button,
      or a recovery mode), and confirm that the bootloader accepts a known-good stock
      image. Keep an unmodified `.hfmp` and a verified full read-back to hand.
- [ ] **Test the write on sacrificial hardware only — and in that order:**
      1. read back the installed firmware and diff it against the shipped `.blob`
         (does the ECU expose firmware reads at all? no read command is documented);
      2. verify `0x21` transitions correctly across an erase;
      3. write **unmodified** firmware first and confirm the ECU still boots;
      4. only then write a modified image, changing one safe, verifiable byte.
- [ ] **Check whether firmware write is gated.** Determine if it requires boot mode
      (descriptor `InBootMode`), a password (`0x0C 01/02`), a matching variant
      (`0x37`), or a specific `0x36` product/variant tuple. ECU Manager refuses
      mismatched `.hfmp` packages by product/variant/MD5 — replicate that guard.
- [ ] **Confirm `IsFirmwareErased` (`0x21`) semantics.** Its response layout is not
      documented here (only "flag") and was not recovered from the host code path.
- [ ] **Verify the MD5 identity check.** Each `_info.xml` carries an MD5 of its blob;
      confirm it is over the raw blob (so it can be used to verify an image before
      flashing) and reproduce ECU Manager's rejection behaviour.
- [ ] **Add a firmware-specific dry-run mode.** A `--dry-run`/plan-only path that
      computes every frame, address and block without transmitting, so a reflash can
      be reviewed before it is armed.

## 🟡 Hardware validation / live ECU

- [ ] **End-to-end smoke test against a Platinum Pro.** Connect, handshake, download
      a tune, verify the 64 KiB image round-trips byte-for-byte.
- [ ] **Verify the burn sequence.** Confirm that `0x38 DisableRAMLoad` + `0x0C 07`
      halt internal writes as described, and that writes stick after re-enabling.
      Use a sacrificial/bench ECU and keep a known-good tune to reflash.
      (This is the **tune** path, not firmware — see the section above.)
- [ ] **Measure real-world throughput.** A full 64 KiB tune is ≥1024 round trips at
      64 bytes each; record actual wall-clock time to size progress UI.
- [ ] **Check the 57 600 baud / 8N1 assumption** on the actual adapter (CP210x
      enumeration and any flow-control behaviour).
- [ ] **Log a real datalog download** to confirm the end-of-log signal really is a
      zero-length response (`DataLogRead.IsNull`) and not an error path.
- [ ] **Confirm the `0x0B` realtime channel IDs** for this variant, and whether
      undocumented IDs return `0xFE` or garbage.

## 🔵 Tune map completeness

- [ ] **Capture enable/legality conditions.** The settings tree carries `EnableOn` /
      `DisableOn` conditions (e.g. "only when the oil-temp input is enabled") that are
      evaluated at runtime and are not serialised into `tune_map.json`. Needed for a
      UI that greys out inapplicable parameters.
      → `HALTECH_PLATINUM_TUNE_MAP.md` §6
- [ ] **Apply the variant filters.** The extraction neutralises
      `EType2_Filter_BKTheta_01_1x.Settings` to make the tree constructible under Mono,
      so the result is the **superset** of expressible settings; a handful may be inert
      on a specific ECU. Either re-run under real .NET Framework, or port the filter
      logic.
- [ ] **Add the remaining variants.** Only the BKTheta `EType2` chain (1.11/1.12/1.13)
      is extracted. The same tooling covers the other `ZProSettings` / `ZSportSettings`
      families (`AP1`, `DC5`, `EVO9`, `R32R33`, `R34`, `S15`, `Z32`, `Z33`, `WRX0105`,
      `Sport1000/2000`, …) — worth doing for Sport/Platinum coverage.
- [ ] **Decode the `UnitType` enum into scaling factors** (raw ↔ engineering units),
      rather than just naming the unit. Needed for display and for AutoTune maths.
- [ ] **Map `BitMask` / `BitsSetting` fields** into named flag sets so bitfield
      parameters can be edited as checkboxes.
- [ ] **Resolve the `Slot`/`AxisN` and `TablesUsageConditions` groups** — currently
      captured as raw addresses but not interpreted.

## 🔵 Firmware (PowerPC)

- [ ] **Resolve the relocation / addressing scheme.** The image is not conventionally
      linked at base 0: only 0.58 % of its words point back into the image, and neither
      magic string is reachable via an absolute `lis`+`addi`/`ori` constant (the literal
      `0x0005F4B4` never appears; its low half `0xF4B4` appears **zero** times). The
      `0x1000` startup loop bounded by `0x81400` suggests copy-to-RAM. Determine the
      runtime load address and rebuild the Ghidra memory map so cross-references resolve.
      → `HALTECH_PLATINUM_FIRMWARE.md` §5 item 2
- [ ] **Find the SCI/UART initialisation** and the baud divisor written for 57 600, then
      walk back to the receive ISR and the **command dispatcher**. This would
      independently confirm the full command set and could reveal undocumented commands.
- [ ] **Recover the datalog RAM layout** (channel descriptor table) — blocked on the
      relocation work above.
- [ ] **Diff the 1.11 / 1.12 / 1.13 images** to isolate version-specific behaviour.
- [ ] **Analyse the auxiliary blobs** (`Internal_ETC`, `IOBox`, `TCA`) — currently only
      inventoried, not analysed. These correspond to the devices enumerated by
      `0x0C 11 GetDeviceInfo` and the `0x33` status nibbles.
- [ ] **Note:** the bootloader appears absent from this package, so the
      erase/update path (`0x20`, `0x39`) is not visible here. Look for a separate
      bootloader image if that path matters.

## 🔵 Integration & wiring

- [ ] **Wire `haltech_platinum.rs` into `libretune-core`** alongside the existing
      Power FC driver (`crates/libretune-core/src/protocol/powerfc/`), and add a
      `protocol/platinum/` module.
- [ ] **Generate an `EcuDefinition` from `tune_map.json`**, mirroring what
      `powerfc/definition.rs` does, so tables and constants appear in the normal
      table editor / dashboard / AutoTune UI.
- [ ] **Add a project template** ("Haltech Platinum Pro") to
      `libretune-core/src/project/templates.rs`, in line with the Speeduino / rusEFI /
      epicEFI entries.
- [ ] **Decide the tune file extension** for import/export (`.hbktheta-113` is the
      vendor's base-map naming; a distinct extension avoids confusion with firmware
      `.hfmp` packages).
- [ ] **CI**: add `test_haltech_platinum.py` to the test workflow so the protocol
      implementation cannot silently regress.

## 🔵 Provenance / hygiene

- [ ] **Re-check `THIRD_PARTY_NOTICES.md`** covers the Haltech reverse-engineering
      directory (no vendor binaries are committed; `vendor/` is git-ignored).
- [ ] **Consider committing a compact derived tune map.** The full
      `tune_map.json` is 6 MB and stays local; a trimmed table of
      `name → address/size/unit` (or just the 162-table layout) could be committed so
      the map is reproducible from a clean checkout without the vendor install.
- [ ] **Re-run the tune-map doc generator after any `tune_map.json` regeneration** —
      `HALTECH_PLATINUM_TUNE_MAP.md` is generated, not hand-written.

---

## Tooling notes / gotchas discovered

- **Ghidra script engine.** Ghidra 12 routes `.py` scripts to **PyGhidra**; a plain
  headless install without PyGhidra will fail with *"Ghidra was not started with
  PyGhidra."* Options: install the bundled Jython extension and use `.jy` scripts, or
  write the script in **Java** — which is what `tools/firmware/DumpFirmware.java` does.
  (An earlier `DumpFirmware.py` was replaced by this `.java` script; if you are looking
  for the Python version, it no longer exists — the Java one supersedes it.)
- **`Activator.CreateInstance` refuses the vendor's internal constructors** under Mono.
  `tools/tunemap/DumpTuneMap.cs` resolves the matching `ConstructorInfo` and invokes it
  directly instead.
- **Non-DeclaredOnly property lookups throw `AmbiguousMatchException`** on the vendor
  types, because subclasses hide base properties with `new` (e.g.
  `OptionMapSetting.Size` hides `Setting.Size`). Walk from most-derived with
  `DeclaredOnly`.
- **`OptionMapSetting.Item` exposes `Text`/`Value` as fields, not properties** — the
  extractor needs both reflection paths.
- **Mono.Cecil keeps the input file open while writing**, so
  `tools/tunemap/PatchAssembly.cs` must patch to a *distinct* output path.
- **The `IsTCP` flag in the vendor code does not mean TCP/IP.** It only selects
  timeout/retry behaviour, and is set inconsistently per command.
