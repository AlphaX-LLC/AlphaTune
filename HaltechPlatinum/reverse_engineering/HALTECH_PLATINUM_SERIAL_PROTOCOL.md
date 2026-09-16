# Haltech Platinum (BKTheta) Serial Communications Protocol Specification

**Reverse engineered from `ECUManager.exe` v1.14 (Haltech ECU Manager 1.14)**
**Target:** Haltech Platinum Pro — internal product codename **BKTheta**
(`Products.MPC_Type_2` = 5, `Variants.BKTheta` = 21), firmware 1.11 / 1.12 / 1.13
**Method:** complete .NET decompilation (assembly is *not* obfuscated) + extraction of
611 embedded resources. See [Appendix A](#appendix-a--provenance--tooling).

> This document is an independent interoperability specification derived by
> observation and decompilation. It is not affiliated with or endorsed by Haltech.

---

## 1. Scope

Haltech Platinum ECUs are programmed through a **USB "CAN-USB" adapter that presents
itself to the host as a virtual COM port** — despite the "CAN" naming, the ECU Manager
talks to it as an ordinary RS-232 byte stream. A Silicon Labs CP210x bridge is used
(the shipped `Linkvcp.inf` / `silabser.sys` driver confirms this), so on Linux the
adapter appears as `/dev/ttyUSB0`.

Everything in this document was recovered from the host-side implementation
(`com.Haltech.ECUManager.Core.SerialComs` and `...SerialComs.Protocol`). The protocol is
a **master/slave, strictly serialised, request/response protocol** with one outstanding
request at a time.

| Property | Value |
| :--- | :--- |
| Transport | USB CDC/VCP (CP210x) → ECU UART |
| Framing | Length-prefixed binary, additive 8-bit checksum |
| Baud rate | **57 600** 8N1, no flow control |
| Max data per request | **64 bytes** (`MaxDataSize`) |
| Outstanding requests | **1** (`SimultaneousRequestLimit`) |
| Default response timeout | **1 000 ms** |
| Write timeout | 200 ms |
| Poll cadence | 30 ms loop |

---

## 2. Transport Layer

### 2.1 Serial parameters

```
Baud rate : 57600
Data bits : 8
Parity    : None
Stop bits : 1
Flow ctrl : None
```

`SerialPort` is constructed with only `BaudRate` and `WriteTimeout` set; the remaining
parameters therefore keep the .NET defaults above. Both transport classes
(`CanInterface` and `SerialInterface`) are byte-for-byte equivalent in this respect —
`CanInterface` is the one actually instantiated by `ECUCommunications`.

### 2.2 Port selection

`SerialComsSettings.ComPort` defaults to `"[Auto]"`. In auto mode the host walks
`SerialPort.GetPortNames()` and tries each at 200 ms per attempt, giving up after
4 000 ms; the last successful port is persisted to `LastComPort`.

---

## 3. Link Synchronisation

The link is a **byte-stuffed, `0xFF`-delimited** stream.

1. While the link is *not* synchronised, the host continuously writes **8 × `0xFF`**
   (`WriteSyncBytes`) at the loop cadence.
2. The host parser discards inbound bytes while
   `byte > 66 (0x42) || byte == 0 || status != Synchronised`.
3. Receiving a **`0xFF`** transitions the link to `Synchronised`
   (`ConnectionSynchronised`).
4. The next byte in the range **`1..66`** is taken as the command ID and frame parsing
   begins. This is why the entire command space is confined to `0x01`–`0x42`.

**State machine:** `NoConnection` → `OutOfSync` → `Synchronised`
plus events `SynchronisationLost` / `SynchronisationGained`.

Any byte that cannot be matched to a pending request, and any request timeout, drops the
link back to `OutOfSync` (`ConnectionOutOfSync`), which restarts the `0xFF` flush.

> **Consequence for implementers:** a request is only ever emitted while
> `status == Synchronised`. The host never queues commands onto an unsynchronised link.

---

## 4. Frame Format

There are two request shapes. Responses always use the long shape.

### 4.1 Long form

```
 Request  :  CMD  REQID  LEN  [ADDR:4]  PAYLOAD[LEN]  CHK
 Response :  CMD  REQID  LEN  [ADDR:4]  DATA[LEN]     CHK
```

| Field | Size | Notes |
| :--- | :--- | :--- |
| `CMD` | 1 | Command ID, `0x01`–`0x42` |
| `REQID` | 1 | Rolling request tag, `(byte)Interlocked.Increment(ref id)` → wraps 1..255 |
| `LEN` | 1 | **Payload length, *excluding* the 4-byte address** |
| `ADDR` | 0 or 4 | Present only for address-bearing commands. Big-endian 32-bit |
| `PAYLOAD`/`DATA` | `LEN` | Command-specific |
| `CHK` | 1 | See §4.3 |

On-wire sizes: `LEN + 4` bytes without an address, `LEN + 8` bytes with one.

### 4.2 Short form

Some requests omit `LEN` and `PAYLOAD` entirely:

```
 CMD  REQID  CHK        (3 bytes;  CHK = CMD + REQID)
```

Used by `ECUIDRequest` (1), `ResetRequest` (7), `IsFirmwareErased` (33),
`DataLogStatusRequest` (51), `ECUDescriptorsRequest` (54), `GetConsoleMessage` (64).

### 4.3 Checksum

A plain **8-bit additive sum** over every preceding byte of the frame:

```python
chk = sum(frame[:-1]) & 0xFF
```

Verified against the last byte on both TX and RX. There is no CRC and no escape
sequence — **a `0xFF` appearing inside a payload is indistinguishable from a sync
byte** to the resynchroniser, which is precisely why payload-bearing frames rely on the
`LEN` field and why the parser only resynchronises when no request is pending.

### 4.4 Inter-frame padding

Immediately after transmitting every request, the host appends **2 × `0xFF`**
(`m_serialPort.Write(new byte[]{255,255,255,255}, 0, 2)`). These give the ECU a
guard interval and keep the stream synchronised.

### 4.5 Receive path & request matching

```
while (bytesAvailable):
    ProcessSyncBytes()                       # resync on 0xFF / illegal IDs
    if bytesAvailable <= 4: break            # a frame needs >= 5 bytes
    cmd, reqid, len = buf[0], buf[1], buf[2]
    for req in pending:
        if req.RequestID != reqid: continue
        if not req.Matches(cmd, len): continue
        frameSize = len + (8 if req.HasAddress else 4)
        if frameSize > bytesAvailable: return   # not yet complete
        ...
```

`Matches()` is per-command. The default for address commands is
`responseLength == SendData.Length - 8` or `responseLength == SendData.Length - 4`.

---

## 5. Request Lifecycle

```
InQueue ──emit──> AwaitingResponse ──valid frame──> ResponseReceived
                        │
                        ├── timeout (1 s) & IsTCP=false ──> Error
                        ├── timeout (1 s) & IsTCP=true  ──> InQueue (retried)
                        ├── malformed frame              ──> Error
                        └── TrysLeft reached 0           ──> NoResponse
```

* `TrysLeft` — retry budget, set by the caller (`-1` = unlimited, otherwise decremented
  on each transmit; hitting `0` yields `NoResponse`).
* `IsTCP` — **does not mean TCP/IP.** It is a per-request flag that only selects the
  timeout behaviour: `true` → retry, `false` → fail hard. It is set inconsistently by
  command; the table in §6 records the effective value per command.
* **NACK convention:** a response whose first payload byte is `0xFE` (254) means
  "not supported / not available". Examples: `GetDTCs.IsSupported` and
  `StateMachine.IsSupported` are `ReceiveData[4] != 254`; `EEPROMRangesChangedRequest`
  reports `IsNACK` when the frame is exactly 6 bytes with `ReceiveData[4] == 0xFE`, which
  means *"no delta available, do a full download"*.

---

## 6. Command Reference

`Reqs` = request frame size, `Resps` = response frame size. `ADDR` marks address-bearing
(therefore `HasAddress == true`) commands.

### 6.1 System / identity

| CMD | Name | Request | Response |
| :--- | :--- | :--- | :--- |
| `0x01` (1) | `ECUIDRequest` | 3 B: `01 REQID (01+REQID)` | 7 B: `01 REQID 03 ProductType FirmwareSeries FirmwareVersion CHK` |
| `0x07` (7) | `ResetRequest` | 3 B: `07 REQID (07+REQID)` † | `LEN == 0` expected (see §11 item 1) |
| `0x36` (54) | `ECUDescriptorsRequest` | 3 B: `36 REQID (36+REQID)` | 18 B, see §6.2 |
| `0x33` (33) | `IsFirmwareErased` | 3 B: `21 REQID (21+REQID)` | flag |
| `0x35` (53) | `DataLogErase` | 11 B: `35 REQID 07 "HALTECH" CHK` | echo of request |
| `0x20` (32) | `FirmwareErase` | 11 B: `20 REQID 07 "HALTECH" CHK` | — |
| `0x39` (57) | `RebootToBootcode` | 11 B: `39 REQID 07 "QUARTET" CHK` | — |
| `0x37` (55) | `SetECUVariant` | 12 B: `37 REQID 08 "TRODOR" variant CHK` | `ReceiveData[3] == variant` |

† `ResetRequest.PopulateSendData` writes `SendData[1] = CommandID` and
`SendData[2] = 7 + CommandID`, i.e. it **reuses the command ID where the request tag
belongs**. It therefore only works when `REQID == 7`; treat reset as best-effort.

Magic payload strings (ASCII, no NUL terminator):

| Literal | Bytes | Used by |
| :--- | :--- | :--- |
| `HALTECH` | `48 41 4C 54 45 43 48` (7) | `DataLogErase`, `FirmwareErase` |
| `QUARTET` | `51 55 41 52 54 45 54` (7) | `RebootToBootcode` |
| `TRODOR`  | `54 52 4F 44 4F 52` (6) | `SetECUVariant` |

### 6.2 `0x36` ECU descriptors (the handshake frame)

The single most important response — it gates every other capability.
`Matches()` requires `LEN >= 14`.

| Offset | Field | Type | Notes |
| :--- | :--- | :--- | :--- |
| `[0]` | `CMD` | u8 | `0x36` |
| `[1]` | `REQID` | u8 | |
| `[2]` | `LEN` | u8 | `>= 14` |
| `[3]` | `ProductID` | u8 | `Products` enum — **5 = `MPC_Type_2` (Platinum Pro/BKTheta)** |
| `[4]` | `InBootMode` | u8 | `1` = bootloader |
| `[5]` | `BootCodeVersion` | u8 | |
| `[6]` | `FirmwareVersion.Major` | u8 | |
| `[7]` | `FirmwareVersion.Minor` | u8 | |
| `[8]` | `FirmwareVersion.Build` | u8 | |
| `[9]` | `FirmwareVersion.Revision` | u8 | |
| `[10]` | `ECUVariant` | u8 | **21 = BKTheta** |
| `[11..16]` | `SerialNo` | 6 × u8 | rendered as 6 two-digit decimals, e.g. `00`-padded |
| `[17]` | `CHK` | u8 | |

`Products`: `None=0, Interceptor=1, Reytec=2, Pro=3, MPC_Type_2=5, Sport=6,
CANDevice=7, BigFoot=8`.

`Variants` (relevant subset): `Sport2000=0, Sport1000=1, SportRE=2, Sprint500=3,
SprintRE=4, SportGM=5, E350z=1, EVO9=2, R35_GTR=3, DC5=4, R32R33=5, R34=6, S15=7,
Z32=10, Y61=12, Z33=13, EP3=14, AP1=16, WRX0105=20, **BKTheta=21**, GTiR=22,
S15V2=24, R32V2=25, R34V2=26, Z32V2=27, EP3_RS=29, R34GTt=30`.

### 6.3 EEPROM (tune) access

| CMD | Name | Request | Response |
| :--- | :--- | :--- | :--- |
| `0x03` (3) | `EepromRequest` (READ) | 8 B: `03 REQID len ADDR:4 CHK` (ADDR) | `03 REQID len ADDR:4 DATA[len] CHK` → `len + 8` bytes |
| `0x04` (4) | `EepromWrite` (WRITE) | `04 REQID len ADDR:4 DATA[len] CHK` → `len + 8` (ADDR) | **echo of the request, byte-for-byte** |
| `0x38` (56) | `DisableRAMLoad` | 5 B: `38 REQID 01 flag CHK` | echo of request |

* `EepromRequest.LEN` is the **number of bytes to return**, up to 64.
* The read response copies the echoed address back, so `DATA` starts at index 7 and
  `dataLength = ReceiveData.Length - 8`.
* `IsPasswordLocked` ⇔ a 6-byte response — the ECU refuses to dump a locked tune.
* `DisableRAMLoad` flag: **`1` = inhibit RAM load (writes go to EEPROM and stick),
  `0` = allow RAM load.** (Note the inverted-looking expression `(!ramLoadEnable) ? 1 : 0`.)

### 6.4 Multi-command `0x0C` (12)

Command `12` is a **container**: byte `[3]` is the sub-command.

| Sub | Name | Request payload (after `0C REQID LEN`) | Response |
| :--- | :--- | :--- | :--- |
| `1` | `SetPassword` | `01 password[…]` | frame with `LEN >= 2` |
| `2` | `CheckPasswordKey` | `02 key[…]` | `[4]`: `1`=match, `0`=mismatch, else no password |
| `3` | `GetDTCs` | `03` | see below |
| `4` | `EraseDTCs` | `04` | `[3]==4`, `[4] ∈ {1, 0xFE}` |
| `5` | `EEPROMRangesChanged` | `05 reset:1 counter:4` | see below |
| `6` | `ChipDescriptorsRequest` | `06` | n × 4-byte chip records |
| `7` | `DisableEnableInternalProcesses` | `07 internalWrites safeMode` | `[4]`,`[5]` status |
| `8` | `LongTermTrimReset` | `08 flags:2` | — |
| `9` | OBD-II/UDS pass-through | `09 box service …` | see §6.5 |
| `10` | `StateMachine` | `0A process function stage` | `[4]` error, `[5]` stage |
| `11` | `GetDeviceInfo` | `0B device` | see below |

All responses echo `[3] == sub-command` and validate it.

**`0x0C 05` — EEPROM range delta (change-tracking).** This is how the host avoids
re-downloading a 64 KB tune.

```
Request : 0C REQID 06 05 resetConn counter[4 BE]  CHK          (10 bytes)
Response: 0C REQID LEN 05 counter[4 BE] {addr[4] ..[2]}×n      CHK
```

* `resetConn = 1` asks the ECU to drop its change history.
* Response `counter` is the ECU's current change counter (`ReceiveData[4..7]`).
* `rangesCount = (ReceiveData.Length - 8) / 6`.
* Each 6-byte record is `{u32 address_BE, u16 length_BE}`:

  ```python
  address = (r[0] << 24) | (r[1] << 16) | (r[2] << 8) | r[3]
  length  = (r[4] << 8)  |  r[5]
  ```

  ⚠️ **The vendor tool disagrees with itself on this field** — see §11 item 3. ECU Manager
  1.14 reads the length from `r[5]`/`r[6]`, which reaches one byte into the following
  record. A driver that only ever receives a **single** range is unaffected either way;
  validate on real hardware before trusting multi-range deltas.
* `IsNACK` (`LEN == 6` AND `ReceiveData[4] == 0xFE`) ⇒ *"counter mismatch, full
  download required"*.

**`0x0C 3` — DTCs.**

```
[3]=03 sub, [4] MIL (1 = lamp on, 0xFE = unsupported)
[5] = count of stored DTCs
[6] = count of pending DTCs
stored  DTC[i] = (R[2i+7] << 8) | R[2i+8]        for i in 0..storedCount-1
pending DTC[j] = (R[2(n+j)+7] << 8) | R[2(n+j)+8]  where n = storedCount
integrity: R[5] + R[6] == (ReceiveData.Length - 7) / 2,  and ReceiveData.Length % 2 == 0
```

**`0x0C 7` — internal process control.** `InternalProcessStatus`:
`Deactivated=0, Activated=1, NoChange=2, NotAvaliable=3` (sic).
`DisableEnableSuccess` is true on NACK, otherwise every response byte from `[4]` must
equal `3` (not-available) or echo the request.

**`0x0C 11` — device info** (`Device`: `Internal`, `DumbExternal`, `SmartExternal`):

| Offset | Field |
| :--- | :--- |
| `[4..7]` | firmware `Version(major, minor, build, revision)` |
| `[8]` | `DeviceType` |
| `[9] & 0x0F` | `DeviceStatus` nibble (see below) |
| `[9] & 0x80` | `0` ⇒ device **not** recognised |
| `[10]` | `MinVersion` major/minor |
| `[12]` | `DeviceError` |
| `[13..]` | opaque `Data` |

`DeviceStatus` nibble: `0`=None, `1`=Missing, `2`=New, `3`=Working, `4`=Error,
`5`=Bootmode.

`DeviceError`: `Unknown=-1, None=0, ConflictingIDs=1, HardwareFailure=2,
FirmwareErased=3, WatchdogTimeout=4, IllegalOperation=5, VersionToNew=16,
VersionToOld=17, TXTimeout=18, OperationalIssue=19`.

`StateMachineProcess`: `InternalETCs = 1`.
`StateMachineFunction`: `RequestState=1, ExecuteState=2, Reset=3`.
`StateMachineError`: `None, UnknownFunction, UnknownProcess, Busy, Danger, NotSupported,
ConnectionError, StageMismatch, InternalTimeOut, IllegalSetStage`.

### 6.5 OBD-II / UDS tunnelling (`0x0C 09`)

`[3]=09` selects the pass-through; `[4]` is the target box; `[5]` is the raw **ISO 14229
(UDS) service ID**, sent unmodified.

| Service | Class | Request tail |
| :--- | :--- | :--- |
| `0x10` | `ObdiiDiagnosticSessionControl` | `[6]` sub-function |
| `0x11` | `ObdiiECUReset` | `[6]` reset type |
| `0x31` | `ObdiiRoutineControl` | `[6]` control type, `[7..8]` routine id, `[9..]` option record |
| `0x34` | `ObdiiRequestUpload` | `[6]=0` (dataFormatId), `[7]=0x40` (addrLenFormatId), `[8..11]` length u32 |
| `0x36` | `ObdiiTransferData` | `[6]` block sequence counter, `[7..]` data |

`RoutineIdentifier`: `SetUploadAddress=0x0200`, `EraseMemory=0xFF00`,
`CheckProgrammingDependencies=0xFF01`, `EraseMirrorMemoryDTCs=0xFF02`.

`ObdiiErrorCode` (negative response codes): `OK=0`, `SERVICE_NOT_SUPPORTED=0x11`,
`SUB_FUNCTION_NOT_SUPPORTED=0x12`, `INCORRECT_MESSAGE_LENGTH_OR_INVALID_FORMAT=0x13`,
`CONDITIONS_NOT_CORRECT=0x22`, `REQUEST_SEQUENCE_ERROR=0x24`,
`REQUEST_OUT_OF_RANGE=0x31`, `SECURITY_ACCESS_DENIED=0x33`, `INVALID_KEY=0x35`,
`EXCEEDED_NUMBER_OF_ATTEMPTS=0x36`, `TRANSFER_DATA_SUSPENDED=0x71`,
`GENERAL_PROGRAMMING_FAILURE=0x72`, `WRONG_BLOCK_SEQUENCE_COUNTER=0x73`.

`DiagnosticSessionCtrlSubfunctions`: `ISOSAEReserved=0, defaultSession=1,
programmingSession=2, extendedDiagnosticSession=3, safetySystemDiagnosticSession=4`.

### 6.6 Realtime engine data

| CMD | Name | Request | Response |
| :--- | :--- | :--- | :--- |
| `0x0B` (11) | `DataRequest` | `0B REQID 2n {channel[:2 BE]}×n CHK` | `0B REQID 2n {value…} CHK` → `2n + 4` bytes |
| `0x33` (51) | `DataLogStatusRequest` | 3 B: `33 REQID (33+REQID)` | see below |

**`0x0B` — the live-data workhorse.** Each requested channel is identified by a 16-bit
`ChannelType` (big-endian). The response packs values back **in request order**; each
channel's width is known from the request (`ChannelTypeRequest.ByteCount`, typically 2),
and multi-byte values are big-endian:

```
values[3 + Σ(byteCount of earlier channels) + j] << 8 * (byteCount - j - 1)
```

Up to **32 channels or 64 bytes** per request; `E12DataSource` automatically splits a
longer channel list into multiple `DataRequest` frames.

**`0x33` — datalogger status / aux-box presence:**

| Offset | Field |
| :--- | :--- |
| `[3]` | `DataLoggingStatus` (`NONE=0, LOGGING=1, FINISHED_LOGGING=2, FULL=3, ERASING=4`) |
| `[4..7]` | `SpaceUsed` u32 BE |
| `[8..11]` | `TotalSize` u32 BE |
| `[12]` | `RebootRequired` (`1`) |
| `[13]` | `ActiveProfile` |
| `[14] & 0x01` | flag |
| `[14] & 0x02` | unrecognised aux device present |
| `[14]` | raw device bitfield |
| `[15]` hi/lo nibble | IOBox A / IOBox B |
| `[16]` hi/lo nibble | TCA4 Box A / TCA4 Box B |
| `[17]` hi/lo nibble | TCA2 Box A / TCA2 Box B |
| `[18]` hi/lo nibble | ETC2 / Wideband Box A (only if `Length > 19`) |
| `[19]` hi nibble | Wideband Box single-channel (only if `Length > 20`) |

A zero nibble means "device absent".

### 6.7 Datalog download

| CMD | Name | Request | Response |
| :--- | :--- | :--- | :--- |
| `0x34` (52) | `DataLogRead` | 8 B: `34 REQID len ADDR:4 CHK` (ADDR) | `34 REQID len ADDR:4 DATA[len] CHK` |
| `0x35` (53) | `DataLogErase` | `35 REQID 07 "HALTECH" CHK` | echo |

`DataLogRead` matches when the response `LEN` equals the requested length **or is 0**.
`IsNull` ⇔ an 8-byte response (`LEN == 0`) means **end of log / no data at that address** —
this is the normal termination condition, not an error. Data is addressed directly by
32-bit address, so the host walks the log in ≤64-byte strides.

### 6.8 Firmware update

| CMD | Name | Request |
| :--- | :--- | :--- |
| `0x20` (32) | `FirmwareErase` | `20 REQID 07 "HALTECH" CHK` |
| `0x21` (33) | `IsFirmwareErased` | 3 B: `21 REQID (21+REQID)` |
| `0x23` (35) | `FirmwareWrite` | `23 REQID len ADDR:4 DATA[len] CHK` (ADDR) |

`FirmwareWrite` extends `ResponseMustMatchSerialRequest`, so **the ECU echoes the whole
frame back as the ACK**. The host writes in ≤64-byte blocks and must rely on
`IsFirmwareErased`/UDS `CheckProgrammingDependencies` before use. Firmware images ship
inside `.hfmp` packages (§7).

### 6.9 Console / misc

| CMD | Name | Request | Response |
| :--- | :--- | :--- | :--- |
| `0x40` (64) | `GetConsoleMessage` | 3 B: `40 REQID (40+REQID)` | see below |
| `0x41` (65) | `SendConsoleMessage` | `41 REQID len text[len] CHK` | echo |
| `0x42` (66) | `BlackListEnable` | 5 B: `42 REQID 01 (E1=on / E0=off) CHK` | `[2]==1` |

`GetConsoleMessage`:

```
[2] = LEN;  [3] flags:  bit0 = console message, bit1 = file message
message = LEN - 1 bytes of ASCII starting at [4]
HasMessage ⇔ LEN > 1
```

---

## 7. `.hfmp` Firmware/Definition Packages

Haltech ships both firmware and map definitions inside **`.hfmp` files, which are plain
ZIP archives**:

```
Haltech-BKTheta-1.13.0.hfmp
├── Haltech-BK_Theta-1.13.0.blob            # 394 304 B — PowerPC firmware image
├── Haltech-BK_Theta-1.13.0_info.xml        # <Info product="5" variant="21"> + MD5
├── Haltech-Internal_ETC-1.13.0-{1,2}.blob  # 109 376 B each
├── Haltech-IOBox-1.09.0.blob               # 36 864 B
├── Haltech-TCA-1.09.0.blob                 # 36 864 B
└── package_info.xml
```

`_info.xml` gives `product`/`variant`/`Major`/`Minor` and an **MD5** used for identity
checks. The `.blob` is **big-endian PowerPC code** (Motorola MPC5xx family, consistent
with the `MPC_Type_2` product name): e.g. at file offset `0x1000`
`7c 63 1b 38 7c 76 03 a6 … 4e 80 04 21` decodes as `or`/`mtspr`/`blr`. Analysis of the
image lives in §9.

---

## 8. Calibration / Tune Image Format

The tune is a **flat 65 536-byte (64 KiB) EEPROM image** — the shipped base maps are
exactly `65536` bytes. It is read and written wholesale in 64-byte blocks using `0x03`
/ `0x04` (§6.3); individual cells are simple byte/word offsets within that image, so a
tuning suite must maintain a **parameter map** (address, data type, scaling, axis) to
interpret it.

The map definition is not transmitted over the wire; it depends on
`(ProductID, FirmwareVersion, ECUVariant)` and is used to size the download
(`MapLoader.DetermineMapSize`) and to locate tables. Shipping base maps embedded in
ECU Manager for BKTheta 1.13:

| Resource | Size |
| :--- | :--- |
| `Pro_BKTheta-111_default.hbktheta-111` | 65 536 |
| `Pro_BKTheta-112_default.hbktheta-112` | 65 536 |
| `Pro_BKTheta-113_default.hbktheta-113` | 65 536 |
| `Pro_BKTheta-113_VE.hbktheta-113` | 65 536 |

The image also carries a **change counter** (`ECUMap.GetChangesCounter`) used to
short-circuit partial syncs against `0x0C 05`.

---

## 9. Firmware Image Notes

* `products=5 (MPC_Type_2)`, `variant=21 (BKTheta)`, firmware `1.13.0`.
* Byte order: **big-endian (PowerPC)**.
* The first ~4 KiB are a header/reset-vector region (mostly zero, with branch stubs such
  as `48 0a 0e 8a` = `b`).
* Legal entry points for a Ghidra PowerPC (`ppc32be`, `MPC5xx`-class) analysis are the
  vector stubs near `0x0000`–`0x1000` and the code at `0x1000+`.
* The firmware is the authority on undocumented behaviour: RAM datalog layout, the
  exact set of supported `ChannelType`s for this variant, and any unrecognised command
  IDs are best confirmed there once the protocol work is complete.

---

## 10. End-to-End Workflows

### 10.1 Connect & handshake

```
1. Open port @ 57600 8N1.
2. Flush 0xFF until the ECU answers 0xFF          (§3)
3. Send 0x36 (ECUDescriptorsRequest), retry up to 8× — on failure
   raise "Error handshaking" (§6.2)
4. Send 0x0C/0x06 (ChipDescriptorsRequest, TrysLeft = 2)
5. If InBootMode → enter boot/bootloader UI, discard tune
   Else → query 0x33 (datalog status + aux boxes)
```

### 10.2 Download (read) the tune

```
1. size = mapSize(productID, fwVersion, variant)
2. Ask 0x0C/0x05 with resetConnection = 1 → change counter + changed ranges
3. If NACK → full download: ranges = [(0, size)]
4. For each range, step in <= 64-byte blocks:
      0x03 (EepromRequest) → collect data into image[addr..]
5. If no ranges and counter matches → reuse the cached/backup image (0 bytes read)
6. After load: verify change counter, recompute identity hash, start the
   incremental sync loop (poll 0x0C/0x05 to pick up edits made by another tool)
```

### 10.3 Upload (burn) a tune — **RAM-load inhibit is mandatory**

```
1. 0x38 DisableRAMLoad(inhibit = 1)          # stop ECU overwriting our writes
2. 0x0C/0x07 DisableEnableInternalProcesses(Deactivated, NoChange)   (retry ≤10×)
3. For each 64-byte block that differs from what the ECU holds:
      0x04 EepromWrite(addr, block)   # echoed back as ACK
4. 0x0C/0x05 (resetConnection = 0) → refresh changed-range list
5. 0x38 DisableRAMLoad(inhibit = 0)          # re-enable RAM load
6. 0x0C/0x07 DisableEnableInternalProcesses(Activated, NoChange)     (retry ≤10×)
```

Skipping step 1/2 risks the ECU's internal processes overwriting the freshly written
EEPROM. Steps 3 is a *diff* write: only blocks that differ are transmitted.

### 10.4 Realtime polling

```
1. Build ChannelTypeRequest[] (channel id + byte width).
2. 0x0B DataRequest → values in request order.
3. Repeat; split when > 32 channels or > 64 bytes.
```

### 10.5 Reset / long-term trims / DTCs

```
0x07                       ECU reset (fire-and-forget, see §11 item 1)
0x0C/0x08 flags            reset long-term trims (LongTermTrimFlags: Fuel=1, Knock=2, All=0xFFFF)
0x0C/0x03                  read DTCs (0xFE ⇒ unsupported)
0x0C/0x04                  erase DTCs
```

---

## 11. Implementation Notes, Quirks & Hazards

1. **`ResetRequest` request-tag bug.** `SendData[1]` is set to the *command ID*, not the
   request tag, and `IsResponseValid` expects a 3-byte response while the parser can only
   ever produce ≥4 bytes. Treat `0x07` as fire-and-forget and do not wait on it.
2. **`IsTCP` is not TCP.** It only selects timeout/retry semantics. Reimplementations
   should pick retry behaviour per command deliberately rather than copying the flag.
3. **`0x0C 05` range records are ambiguous in the vendor tool.** Records are 6 bytes
   apart and counted as `(LEN - 8) / 6`, so the natural layout is
   `{u32 address, u16 length}`; but ECU Manager 1.14 reads the length from bytes
   `r[5]`/`r[6]`, one byte into the next record. Both readings cannot be right, and a
   7-byte record stride is ruled out because it would misplace the *address* of every
   record after the first. This document therefore specifies
   `{u32 address, u16 length}`, and the reference drivers follow suit — see §11 item 3.
4. **`0xFF` is not escapable.** Payloads are length-delimited; never let a resync run
   while a frame is partially received.
5. **Command space is `0x01`–`0x42`.** IDs above `0x42` are treated as noise by the
   resynchroniser, so new/undefined commands cannot be probed by naive fuzzing at the
   framing layer — use one of the container sub-commands instead.
6. **`NACK = 0xFE`** appears as the first payload byte in several responses and must be
   distinguished from a legitimate value of 254.
7. **LEN excludes the address.** Getting this wrong corrupts every EEPROM frame.
8. **Reads and writes size their frames differently.** `0x03`/`0x34` put the *return*
   length in `LEN` and transmit **no** payload (8-byte request); `0x04`/`0x23` put the
   *data* length in `LEN` and then transmit that many bytes (`LEN + 8`). Responses are
   `LEN + 8` in both cases.
9. **Only one request may be outstanding.** The ECU has no request pipelining; `0x0C`
   responses must be matched by sub-command *and* request tag.
10. **64-byte maximum payload** caps tune throughput at ~64 B per round trip; a full
    64 KiB tune is ≥1024 round trips.
11. **Change-counter arithmetic** (`UpdateRanges`) tolerates ±1 wrap-around, implying the
    counter is a rolling sequence, not an opaque token.
12. **Unverified field — validate on hardware.** The `0x0C 05` range `length` (item 3) is
    the only place where the vendor implementation is internally inconsistent. Real-hardware
    confirmation is required. Everything else in this document is directly corroborated
    by at least two independent code paths.

---

## Appendix A — Provenance & Tooling

Recovered with:

| Step | Tool |
| :--- | :--- |
| Assembly inspection | `dnfile`, `pefile` |
| IL disassembly | `ikdasm` |
| C# decompilation | `ilspycmd` 9.0.0.7889 (`dotnet tool`) |
| Embedded resource dump | custom `System.Reflection.Metadata` utility (`tools/dump_resources.cs`) |
| `.resources` unpack | custom `System.Resources.ResourceReader` utility (`tools/unpack_resources.cs`) |
| Protocol index extraction | `tools/extract_protocol.py` |

Regeneration instructions and the directory layout are in
[`README.md`](./README.md). Extracted vendor artifacts live under
`vendor/` and are **git-ignored** — see `.gitignore`.

Key decompiled classes:

| Type | Role |
| :--- | :--- |
| `…SerialComs.Protocol.SerialRequest` | Frame base type, checksum, status machine |
| `…SerialComs.Protocol.*Request` | One class per command (payload layouts above) |
| `…SerialComs.CanInterface` / `SerialInterface` | 57600-baud transport, sync, matching |
| `…SerialComs.ECUCommunications` | Workflow orchestration (connect, download, upload, poll) |
| `…SerialComs.ECUDescriptor` | Decoded `0x36` descriptor |
| `…Core.EepromHandling.Eeprom` / `EepromRange` | 64 KiB image + change ranges |
| `…Core.ECUMap.ChannelType` | ~1000-entry realtime channel ID enum |
| `…Core.ECUMap.ChannelTypeRequest` | Channel id + width pair |
| `…Core.ECUMap.ECUMap` | Change counter, hashing, map info |
