# Haltech Platinum (BKTheta) Firmware Notes

**Image analysed:** `Haltech-BK_Theta-1.13.0.blob` (394 304 bytes)
**Extracted from:** `Haltech-BKTheta-1.13.0.hfmp` (a ZIP), shipped inside `ECUManager.exe`
**Identity (`_info.xml`):** `product="5"` (`MPC_Type_2`), `variant="21"` (`BKTheta`),
version `1.13`, MD5 `B34813C8655D0FE35976C08B89A77757`

> Independent interoperability analysis. Not affiliated with or endorsed by Haltech.
> The blob is vendor-derived and is kept locally under `vendor/` (git-ignored);
> only this write-up and the analysis tooling are committed.

This is the third and least complete of the three extraction passes. Unlike the wire
protocol and the tune map — both of which are fully recovered — the firmware is a
**partial** result, and §5 states plainly what is and is not established.

---

## 1. Package contents

`.hfmp` files are ordinary ZIP archives. `Haltech-BKTheta-1.13.0.hfmp` contains:

| File | Size | Contents |
| :--- | ---: | :--- |
| `Haltech-BK_Theta-1.13.0.blob` | 394 304 | Main ECU firmware image |
| `Haltech-BK_Theta-1.13.0_info.xml` | 225 | Product/variant/version + MD5 |
| `Haltech-Internal_ETC-1.13.0-{1,2}.blob` | 109 376 ×2 | Internal electronic-throttle controllers |
| `Haltech-IOBox-1.09.0.blob` | 36 864 | I/O expansion box |
| `Haltech-TCA-1.09.0.blob` | 36 864 | Thermocouple amplifier box |
| `package_info.xml` | 451 | Build stamp (compiled 10 Oct 2013) |

Each `_info.xml` carries `product`, `variant`, `Major`/`Minor` and an **MD5** — the
same identity tuple the host builds from the `0x36` descriptor (§6.2 of the protocol
spec), which is how ECU Manager decides which `.hfmp` matches a connected ECU.

The three auxiliary `.blob` files are the firmware for the CAN sub-boxes that
`0x0C 11 GetDeviceInfo` and the `0x33` datalog-status device nibbles enumerate.

---

## 2. Image structure

| Property | Value |
| :--- | :--- |
| Architecture | **PowerPC, big-endian, 32-bit** (`PowerPC:BE:32:default`) |
| Load base | **0x00000000** |
| Size | 394 304 bytes (`0x60440`) |
| Reset entry | vector slot `0x08` → **`0x1000`** |

### 2.1 Exception vector table (0x00–0xFF)

The first 256 bytes are the standard MPC5xx-class vector table: **32 slots at 8-byte
spacing**. Only two slots are populated; the rest hold `4C000064 00000000`
(a default handler stub) and are dead entries:

| Slot | Word | Meaning |
| ---: | :--- | :--- |
| `0x08` | `48001002` | `ba 0x1000` — **reset / startup entry** |
| `0x28` | `480A0E8A` | `ba 0xA0E88` — second vector (decrementer or external IRQ) |

Everything from `0x100` to `0xFFF` is zero padding.

### 2.2 Startup code at 0x1000

The reset handler is a **copy/relocate-and-clear loop**:

```asm
7C631B38   or    r3, r3, r3
7C7603A6   mtspr <spr>, r3
3C000000   lis   r0, 0
60000000   ori   r0, r0, 0          ; nop
3C600000   lis   r3, 0
60630000   ori   r3, r3, 0          ; r3 = 0
3CE00008   lis   r7, 8
60E71400   ori   r7, r7, 0x1400     ; r7 = 0x00081400
7C033840   cmplw r3, r7
4081000C   ble   ...
7CE71A14   add   r7, r7, r3
7CE03810   subfc ...
7CE903A6   mtspr <spr>, r7
4E800421   bctrl
```

The bound `0x81400` (529 408) exceeds the blob size, which is consistent with the
image being **copied into RAM and executed from there** rather than run in place.

---

## 3. Protocol cross-check

Ghidra's string scan over the whole image finds exactly **two** genuine ASCII strings,
and both are magic payloads that the protocol spec says the host sends:

| Offset | String | Host command that sends it |
| ---: | :--- | :--- |
| `0x5E428` | `QUARTET` | `0x39 RebootToBootcode` |
| `0x5F4B4` | `HALTECH` | `0x20 FirmwareErase`, `0x35 DataLogErase` |

This is an independent confirmation of the host-side extraction: the ECU really does
carry these literals. `HALTECH` is preceded by a length-prefixed descriptor record
(`02 00 00 00 "HALTECH\0"` at `0x5F4B0`), and `QUARTET` is followed by an ascending
16-bit index table (`0,1,2,…,0x1F` from `0x5E430`).

`TRODOR` (the `0x37 SetECUVariant` payload) does **not** appear in this image.

---

## 4. Notable constants

Resolved from `lis` + `addi`/`ori` pairs (see `tools/firmware/find_constants.py`):

| Value | Sites | Interpretation |
| ---: | :--- | :--- |
| `0x00081400` | `0x1018` | startup copy/clear bound (§2.2) |
| `0x00040000` | `0x51C8C`, `0x521C4`, `0x5243C` | 256 KiB boundary — likely a RAM region base/limit |
| `0x000493E0` | 5 sites | 300 000 — timer/timeout tick count |

---

## 5. What this pass does **not** establish

Stated explicitly so the result is not over-claimed:

1. **No additional or undocumented commands were recovered.** The command reference in
   `HALTECH_PLATINUM_SERIAL_PROTOCOL.md` remains the authoritative set; nothing in the
   firmware contradicts it, but this pass did not independently enumerate the ECU-side
   dispatcher.
2. **Neither magic string is referenced by an absolute address.** The literal
   `0x0005F4B4` never appears in the image, and its low half `0xF4B4` appears **zero**
   times; no `lis`+`addi`/`ori` pair materialises either string address. Combined with
   the fact that only **0.58 %** of the image's words point back into the image
   (572 of 98 576), this image is **not a conventionally linked, position-dependent
   firmware**: the referencing code is either relocated at load time (the §2.2 loop),
   driven through a base register, or lives in a part of the firmware this blob does
   not contain.
3. **The datalog RAM layout was not recovered.** Locating the channel descriptor table
   requires resolving the relocation/addressing scheme first (item 2), which is the
   natural next step.
4. **The bootloader appears to be absent.** `FirmwareErase` / `RebootToBootcode` are
   bootload-resident operations; the `.hfmp` package ships only an application image,
   so the erase/update path is not visible here.

### Suggested next steps

* Determine the runtime load address and build a Ghidra memory map with a relocated
  block so cross-references resolve, then re-run auto-analysis.
* Locate the SCI/UART initialisation (look for the divisor written for 57 600 baud) to
  confirm the transport parameters independently, and from there walk back to the
  receive ISR and the command dispatcher.
* Diff 1.11 / 1.12 / 1.13 images to isolate version-specific behaviour.

---

## 6. Reproducing

```bash
# The blob comes out of the .hfmp ZIP extracted from the assembly's resources;
# see the "Regenerating the extracted artifacts" section of README.md.
./tools/firmware/gen_firmware_report.sh
```

Outputs (all vendor-derived, git-ignored, under `vendor/ghidra/`):

| File | Contents |
| :--- | :--- |
| `firmware_report.txt` | memory map, vector table, 1 239 functions, symbols, strings, xrefs |
| `structure.txt` | header words, zero-run map, ASCII runs |
| `layout.txt` | in-image pointer density and clusters |
| `constants.txt` | resolved `lis`+`addi`/`ori` constants |

The Ghidra project is kept at `vendor/ghidra/BKThetaFirmware` for interactive work.

> **Tooling note:** Ghidra 12 routes `.py` scripts to PyGhidra. On a headless install
> without PyGhidra, either install the bundled Jython extension **and** use `.jy`
> scripts, or — as done here — write the post-analysis script in Java
> (`tools/firmware/DumpFirmware.java`), which always compiles and runs.
