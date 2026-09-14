# FC-Edit Reverse Engineering Report & Protocol Analysis

**Target Executable:** `FC-Edit v2.129 - update/FC-Edit.exe`  
**Target Hardware Ecosystem:** Apexi Power FC ECU / FC-Datalogit FC-Box  
**Document Status:** Complete Protocol Specification & Verification  

---

## 1. Executive Summary

This document details the reverse engineering of **FC-Edit v2.129** to understand and document the serial protocol used to interface with the **Apexi Power FC** engine management system via the **FC-Datalogit (FC-Box)** interface.

Through comprehensive disassembly of the binary's native x86 routines in `ModuleUtil`, `ModuleData`, and the communication engine, the packet framing, checksum algorithm, error handling, command sets, memory buffering, "Read All" / "Write All" bulk transfers, single-cell live updates, and telemetry stream decoding have been fully extracted and verified with a working C reference implementation (`powerfc_serial.c`).

---

## 2. Binary Architecture & Metadata

| Property | Value / Description |
| :--- | :--- |
| **Executable Name** | `FC-Edit.exe` (Version 2.1.2.9) |
| **File Format** | PE32 (Portable Executable 32-bit, GUI, Intel 80386) |
| **Image Base** | `0x00400000` |
| **Entry Point** | `0x00404C20` (invokes `ThunRTMain` with VBHeader at `0x00453504`) |
| **Compilation Model** | Microsoft Visual Basic 6.0 — **Native Code** (MSVC x86 backend) |
| **Runtime Engine** | `msvbvm60.dll` |
| **Serial Communications** | `MSCOMM32.OCX` (Microsoft Comm Control 6.0) via direct vtable calls |
| **Key Routine Addresses**| `0x00523224`: `SendPacketInternal` (frame formatting & checksum)<br>`0x00521577`: `TransceivePacket` (receiving, chunk concatenation & validation)<br>`0x00522f4f`: `SendMapChunkOrReadPacket` (packet size verification & extraction)<br>`0x00523635`: Command mapping lookup table<br>`0x00483d05`: `ReadAll` command dispatcher loop ($0 \dots 255$)<br>`0x0047f653`: `WriteAll` block writer loop<br>`0x0047e715` / `0x0047e8b9`: Single-cell 8-bit & 16-bit live update builder<br>`0x004a85fe`: Real-time telemetry polling engine |

---

## 3. Physical & Link Layer Specifications

### 3.1 Hardware Topology

```mermaid
flowchart LR
    PC["PC (FC-Edit)"] -- "RS-232 / USB Serial\n(57600 baud, 8-N-1)" --> FCBox["FC-Box (FC-Datalogit Interface)"]
    FCBox -- "Synchronous / Serial Bus\n(8-Pin Mini-DIN Port)" --> PowerFC["Apexi Power FC ECU"]
    Commander["FC Commander (Handheld)"] -. "Optional / Alternative" .-> PowerFC
```

### 3.2 Serial Port Parameters
* **Baud Rate:** `57600` bps
* **Data Bits:** `8`
* **Parity:** `None` (`N`)
* **Stop Bits:** `1`
* **Flow Control:** None (hardware handshaking disabled; software packet ACK/NACK)
* **Configuration String:** `"57600,N,8,1"`

### 3.3 Handshake & Auto-Detection
1. The host software opens the serial port and purges input/output buffers.
2. An initial probe character / wake-up byte (`0x00` or `'?'`) is transmitted.
3. The FC-Box firmware answers with an identification banner:
   ```text
   FCV: <version_string>
   ```
   Known firmware signatures recognized:
   * `FCV: V1.x`
   * `FCV: V1K`
   * `FCV: V2K`
   * `FCV: V2.0`

---

## 4. Packet Framing & Checksum Algorithm

Both outgoing commands and incoming responses use a framed byte packet with an **additive one's complement checksum**.

### 4.1 Checksum Rule: The "Sum to 0xFF" Invariant
The checksum is calculated such that **the sum of all bytes in the complete packet modulo 256 equals `0xFF` (255)**:

$$\left(\sum_{i=0}^{N-1} \text{Packet}[i]\right) \pmod{256} = 0\text{xFF}$$

#### Transmission Checksum Calculation (`0x00523224`):
$$\text{ChecksumByte} = 0\text{xFF} - \left(\sum \text{all preceding bytes} \pmod{256}\right)$$

#### Reception Validation (`0x00522582`):
$$\text{Valid} \iff \left(\sum_{i=0}^{\text{Length}-1} \text{Packet}[i]\right) \pmod{256} == 0\text{xFF}$$

---

### 4.2 Request Packet Structure (Host $\to$ FC-Box / ECU)

| Byte Offset | Field Name | Description |
| :---: | :--- | :--- |
| `0` | **Command Byte** | Identifies target table, map, or operation (e.g., `0x40` for Inj Map, `0x31` for cell write) |
| `1` | **Total Packet Length** | Total byte count of this frame including command, length, payload, and checksum ($N$) |
| `2 .. N-2` | **Payload / Arguments** | Optional sub-command, cell row/column offsets, or data to write |
| `N-1` | **Checksum Byte** | $0\text{xFF} - \sum(\text{Bytes } 0 \dots N-2) \pmod{256}$ |

*Example (Read Fuel Injection Map `0x40`):*
```text
Raw Bytes:  40 03 BC
Byte 0:     0x40  (CMD_MAP_INJ)
Byte 1:     0x03  (Total length = 3 bytes)
Byte 2:     0xBC  (Checksum: 0xFF - (0x40 + 0x03) = 0xBC)
Sum check:  0x40 + 0x03 + 0xBC = 0xFF (Valid)
```

---

### 4.3 Response Packet Structure (FC-Box / ECU $\to$ Host)

Extracted directly from disassembly of `TransceivePacket` (`0x005227b1` – `0x005228a8`):

| Byte Offset | Field Name | Description |
| :---: | :--- | :--- |
| `0` | **STX Header** | Fixed Start-of-Packet delimiter: **`0x02`** (ASCII STX) |
| `1` | **Total Packet Length** | Total byte count of the response packet ($M$) |
| `2` | **Status / ACK Byte** | Execution status code (see below) |
| `3` | **Echoed Command Byte** | Echo of Byte 0 of the sent request; verified against original command |
| `4 .. M-2` | **Response Data** | Raw map cells, calibration bytes, or sensor readings ($M - 5$ payload bytes) |
| `M-1` | **Checksum Byte** | Final byte ensuring sum across all $M$ bytes mod 256 equals `0xFF` |

#### Status Byte Definition (`Byte 2`):
* **`0x00` (`STATUS_OK`):** Command accepted, valid payload follows.
* **`0x01` (`STATUS_ERROR_RETRY`):** Controller busy; retry request.
* **`0x02` (`STATUS_ERROR_INVALID`):** Invalid command or out-of-range table index.
* **`0x03` (`STATUS_ERROR_TIMEOUT`):** Power FC ECU did not respond across the mini-DIN bus.
* **`0xF2` (`STATUS_BOX_INTERNAL_ERR`):** FC-Box hardware interface error.

---

## 5. Memory Architecture & Calibration Table Protocol

### 5.1 Global Memory Structures in FC-Edit
Disassembly of `0x00483d05` (Read All) and `0x0047f653` (Write All) revealed the global arrays managing all ECU communications:
* `g_MapBuffers` (`[0x5bf020]`): Array of 256 strings/byte buffers storing raw payloads for commands `0x00` through `0xFF`.
* `g_ExpectedLengths` (`[0x5bf03c]`): 256-byte lookup table specifying the expected response payload length for each command.
* `g_EnabledCommands` (`[0x5bf058]`): 256 16-bit flags indicating which commands are active for the currently connected ECU model.
* `g_DirtyCellFlags` (`[0x5bf094]`): Array tracking modified cells across tables to optimize live writes.

### 5.2 Command Translation Table (`0x00523635`)
| Internal Token | Mapped Command Byte (ASCII / Hex) | Target Calibration Area |
| :---: | :---: | :--- |
| `0x5A` | `'3'` (`0x33`) | Settings Bank 3 |
| `0x5B` | `'4'` (`0x34`) | Settings Bank 4 |
| `0x5C` | `'5'` (`0x35`) | Settings Bank 5 |
| `0x5D` | `'6'` (`0x36`) | Settings Bank 6 |
| `0x5E` | `'9'` (`0x39`) | Settings Bank 9 |
| `0x5F` | `':'` (`0x3A`) | Settings Bank 10 |
| `0x60` | `';'` (`0x3B`) | Settings Bank 11 |
| `0x65` | `'K'` (`0x4B`) | Knock / Auxiliary Settings |

### 5.3 Core ECU Calibration Tables
| Command Byte | ASCII | Table Name | Dimensions | Expected Length | Units & Format |
| :---: | :---: | :--- | :---: | :---: | :--- |
| `0x40` | `'@'` | **Injection Map** | $20 \times 20$ | 24 bytes/chunk | Fuel correction multiplier (8-bit) |
| `0x41` | `'A'` | **Ignition Map** | $20 \times 20$ | 24 bytes/chunk | Leading ignition timing (deg BTDC, 8-bit) |
| `0x42` | `'B'` | **Base Map** | $20 \times 20$ | 12 words/chunk | Base fuel duration ($16\text{-bit}$, $0.004\text{ ms/LSB}$) |
| `0x43` | `'C'` | **L-AT1** | 1D Array | 12 bytes | Automatic transmission profile 1 |
| `0x44` | `'D'` | **L-AT2** | 1D Array | 8 bytes | Automatic transmission profile 2 |
| `0x51` | `'Q'` | **Dwell Table** | 1D Array | — | Coil dwell time vs RPM |
| `0xAD` | — | **Aux Analog Config** | Parameters | 8 bytes | Scaling for analog input channels AN1–AN8 |
| `0xDA` | — | **Live Telemetry** | Stream | 32 bytes | Real-time sensor and engine telemetry |

---

## 6. Write Protocols: Block Writes vs. Live Single-Cell Updates

FC-Edit uses a dual-mode write mechanism:

### 6.1 Single-Cell Live Update Write (`0x0047e715` / `0x0047e8b9`)
When tuning live on the dyno or road, modifying individual cells triggers single-cell update packets if **$\le 20$ cells** are dirty. This avoids the latency of rewriting entire 400-byte maps over serial.

#### Cell Linear Index Calculation:
For a $20 \times 20$ table with 1-indexed row ($1 \dots 20$) and column ($1 \dots 20$):
$$\text{LinearIndex} = (\text{Row} - 1) \times 20 + (\text{Col} - 1) \quad (0 \dots 399)$$

* **8-bit Map Cell Update (Fuel Injection / Ignition Leading):**
  ```text
  [0]: Command Byte = 0x31 ('1')
  [1]: Total Length = 0x06 (6 bytes)
  [2]: LinearIndex Low Byte  (LinearIndex % 256)
  [3]: LinearIndex High Byte (LinearIndex / 256)
  [4]: CellValue (8-bit value)
  [5]: Checksum Byte (0xFF - Sum mod 256)
  ```

* **16-bit Map Cell Update (Base Fuel Map):**
  ```text
  [0]: Command Byte = 0x32 ('2')
  [1]: Total Length = 0x07 (7 bytes)
  [2]: LinearIndex Low Byte  (LinearIndex % 256)
  [3]: LinearIndex High Byte (LinearIndex / 256)
  [4]: CellValue Low Byte    (CellValue % 256)
  [5]: CellValue High Byte   (CellValue / 256)
  [6]: Checksum Byte (0xFF - Sum mod 256)
  ```

### 6.2 Full Map Block Write (`0x0047f653`)
When more than 20 cells are modified or the user selects "Write All" / "Write Map", FC-Edit streams map blocks:
```text
[0]: Command Byte (e.g. 0x40, 0x41, 0x42)
[1]: Total Packet Length = N + 3
[2..N+1]: Payload Bytes (N bytes from g_MapBuffers)
[N+2]: Checksum Byte
```
FC-Box commits the chunk to ECU RAM and returns `[0x02] [0x05] [0x00] [EchoCmd] [Checksum]`.

---

## 7. Real-Time Telemetry Stream Protocol (`0xDA`)

Telemetry streaming is managed in `0x004a85fe`. Each gauge/display element in FC-Edit has an associated `.Tag` property string formatted as:
```text
<CommandID>, <ByteOffset>, <ScaleMultiplier>, <OffsetAdder>, <FormatString>
```

### Telemetry Packet Decoding Formulas

| Parameter | Byte Offset | Data Type | Scaling Formula | Unit |
| :--- | :---: | :---: | :--- | :--- |
| **Engine Speed (`RPM`)** | `0..1` | `uint16_t` (BE) | $\text{Raw}$ | RPM |
| **Injector Duty** | `2` | `uint8_t` | $\text{Raw} \times 0.1$ | $\%$ |
| **Knock Level** | `3` | `uint8_t` | $\text{Raw}$ | Index (0–100+) |
| **Coolant Temp (`WtrTemp`)**| `4` | `uint8_t` | $\text{Raw} - 80$ | $^\circ\text{C}$ |
| **Intake Air Temp (`AirTemp`)**| `5` | `uint8_t` | $\text{Raw} - 80$ | $^\circ\text{C}$ |
| **Battery Voltage (`BatV`)** | `6` | `uint8_t` | $\text{Raw} \times 0.005$ | Volts |
| **Vehicle Speed (`Speed`)** | `7` | `uint8_t` | $\text{Raw}$ | km/h |
| **Throttle Position (`TPS V`)**| `8` | `uint8_t` | $\text{Raw} \times 0.005$ | Volts |
| **Manifold Pressure (`PIM V`)**| `9` | `uint8_t` | $\text{Raw} \times 0.005$ | Volts |
| **Calculated Boost** | `9` | `uint8_t` | $(\text{Raw} \times 0.005) - 1.0$ | $\text{kg/cm}^2$ |

---

## 8. Reference C Implementation

A standalone, functional reference library demonstrating packet creation, 8-bit/16-bit single-cell live updates, response parsing with status and echo checks, and telemetry parsing is available at:
* [`powerfc_serial.c`](file:///home/normanpaulino/Downloads/Universal%20Setup%20and%20Ver%202.129%20Update/powerfc_serial.c)

To compile and verify:
```bash
gcc -Wall -Wextra -O2 powerfc_serial.c -o powerfc_serial
./powerfc_serial
```
