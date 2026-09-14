# Haltech E6K Serial Communications Protocol Specification
**Reverse Engineered from `E6Kv634.exe` (Version 6.34, Nov 2000)**  
**Developer:** INVENT Engineering (Sydney, Australia) for Haltech  
**Target ECUs:** Haltech E6K, E6X, E6S, F9

---

## 1. Physical & Serial Transport Layer

### 1.1 UART Configuration
The Haltech E6K communicates via standard asynchronous serial (RS-232, 0-12V converted to TTL inside ECU).  
In `E6Kv634.exe`, communications are driven via direct 8250/16550 UART hardware I/O in **polled mode** (Interrupt Enable Register `IER = 0x00`).

* **Data Bits:** 8
* **Stop Bits:** 1
* **Parity:** None (8N1)
* **Flow Control:** None (No RTS/CTS hardware handshake; flow control is handled entirely by the software step-and-wait ACK protocol)
* **Default Baud Rate:** **19,200 baud**

### 1.2 Baud Rate Divisor Table
The baud rate divisor is programmed via the UART Divisor Latch Access Bit (`DLAB=1` in `LCR` at `base + 3`):
$$\text{Divisor} = \frac{115200}{\text{Baud Rate}}$$

Disassembly of `Init_UART` (`FUNC 0x006c` in Segment 15):

| Baud Rate | Hex Value Checked in Binary | Divisor (DLL) | Divisor (DLM) | Command-line Switch |
| :--- | :--- | :--- | :--- | :--- |
| **38,400** | `0x9600` | `0x03` | `0x00` | `/3` ("Force 38400 buad") |
| **19,200** | `0x4B00` | `0x06` | `0x00` | **Default** |
| **9,600** | `0x2580` | `0x0C` | `0x00` | `/9` ("Force 9600 baud") |
| **4,800** | `0x12C0` | `0x18` | `0x00` | `/4` ("Force 4800 baud") |
| **2,400** | `0x0960` | `0x30` | `0x00` | N/A |
| **1,200** | `0x04B0` | `0x60` | `0x00` | N/A |

### 1.3 Port Base Addresses
* **COM1:** `0x03F8` (Line Status: `0x03FD`, Line Control: `0x03FB`, Interrupt Enable: `0x03F9`)
* **COM2:** `0x02F8` (Line Status: `0x02FD`, Line Control: `0x02FB`, Interrupt Enable: `0x02F9`)

---

## 2. Protocol Architecture & Framing

### 2.1 The Two Fundamental Protocol Constants
The Haltech E6K protocol is a **synchronous step-and-wait, byte-by-byte ACK protocol**:

| Constant | Value | Name | Role |
| :--- | :--- | :--- | :--- |
| **`ATTENTION`** | `0xFF` (`255`) | Attention / Sync | Sent by Host to request attention, initiate a command, or wake the ECU. |
| **`ACK`** | `0xFE` (`254`) | Acknowledge | Sent by receiver (ECU or Host) to acknowledge receipt of each single byte. |

### 2.2 Core Communication Rules
1. **Host initiates every conversation** with `0xFF`.
2. **ECU must respond with `0xFE`** before the host transmits any command byte or address byte.
3. **Every byte transmitted by the Host is acknowledged by the ECU with `0xFE`**.
4. **Every data byte sent by the ECU to the Host is acknowledged by the Host with `0xFE`**.
5. **Byte Timeout:** 1,000 ms (1 second). If no response byte is received within 1 second, the communication function fails with a timeout.
6. **Command Settle Delays:**
   * Write cell settle delay: **20 ms** (`0x14` ms)
   * General command settle delay: **50 ms** (`0x32` ms)

---

## 3. Disassembly Analysis of Segment 15 (`0x4778`)

Segment 15 (`file offset 0x51f00`, paragraph `0x4778`, size `0x0c30` bytes) is the **Haltech E6K Protocol Driver Object**.  
Its Virtual Method Table (VMT) is located at file offset `0x64770`.

### 3.1 Function Index & Roles

| Method Offset | File Offset | Name | Description |
| :--- | :--- | :--- | :--- |
| `0x0001` | `0x51f01` | `Driver_Create` | Constructor: initializes object fields, memory pointers, and buffer sizes. |
| `0x006c` | `0x51f6c` | `Init_UART` | Configures 8250/16550 UART registers (8N1, sets baud divisor, selects COM1/COM2). |
| `0x0165` | `0x52065` | `TX_Byte` | Waits for Transmitter Holding Register Empty (`LSR & 0x20`), then transmits 1 byte. |
| `0x01a4` | `0x520a4` | `RX_Byte` | Polls Data Ready (`LSR & 0x01`) with a 1,000ms timeout. Returns received byte. |
| `0x022d` | `0x5212d` | `Wait_Ack` | Calls `RX_Byte` and verifies that the incoming byte equals `0xFE`. |
| `0x0293` | `0x52193` | `Ping_ECU` | Sends `0xFF`, waits for `0xFE`, sends `0xFF`. Returns true if ECU responded. |
| `0x02d4` | `0x521d4` | `Interrogate_ECU` | Sync handshake loop: exchanges `0xFF` / `0xFE` and loads ECU status / serial block. |
| `0x035d` | `0x5225d` | `Write_Cell` | Writes a single data byte to a specific map memory address. |
| `0x053c` | `0x5243c` | `Dlog_Start` | Sends datalog streaming trigger sequence to ECU. |
| `0x058e` | `0x5248e` | `Send_Command` | Sends `0xFF`, waits for `0xFE`, sends Command Byte, waits for `0xFE`. |
| `0x05df` | `0x524df` | `Dlog_Read_Byte`| Reads 1 byte from ECU and immediately transmits `0xFE` ACK to ECU. |
| `0x0625` | `0x52525` | `Read_Single_Param`| Sends `0xFF`, waits `0xFE`, sends cmd, 50ms delay, reads response byte, sends `0xFE` ACK. |
| `0x06ab` | `0x525ab` | `Exec_Command_Delay`| Sends `0xFF`, waits `0xFE`, sends command byte, delays 50ms, waits for `0xFE`. |
| `0x0711` | `0x52611` | `Driver_Destroy` | Destructor: frees allocated memory buffers. |
| `0x0727` | `0x52627` | `Map_Config_Init` | Registers map parameters (dimensions, memory offset, range bars). |
| `0x07b6` | `0x526b6` | `Set_Offline` | Clears connection status flag (`this.Online = false`). |
| `0x07ce` | `0x526ce` | `Is_Online` | Returns boolean connection status (`this.Online`). |
| `0x07ef` | `0x526ef` | `Get_Min_Raw` | Returns minimum raw ADC / table value for current map. |
| `0x0810` | `0x52710` | `Get_Max_Raw` | Returns maximum raw ADC / table value for current map. |
| `0x0836` | `0x52736` | `Get_Map_Size` | Returns total number of cells/bars in current map (`[this+0x0D]`). |
| `0x0857` | `0x52757` | `Get_Map_Address`| Returns 16-bit ECU memory base address of current map (`[this+0x11]`). |
| `0x0882` | `0x52782` | `Validate_Bounds`| Checks if requested cell index is within map boundaries. |
| `0x0908` | `0x52808` | `Read_Local_Cell`| Reads cell value from local RAM cache without querying ECU. |
| `0x094b` | `0x5284b` | `Write_Local_Cell`| Updates local RAM cache and, if online, calls `Write_Cell` to ECU. |
| `0x09bb` | `0x528bb` | `Read_Map` | Bulk read: sends read cmd, loops reading all bytes (ACKing each with `0xFE`), draws progress bar. |
| `0x0b28` | `0x52a28` | `Clear_Map_Data` | Zeroes out map buffer. |
| `0x0b5e` | `0x52a5e` | `Set_Com_Port` | Switches between COM1 (`0x3F8`) and COM2 (`0x2F8`). |
| `0x0b8b` | `0x52a8b` | `Bit_Test` | Queries a bitfield flag on the ECU. |
| `0x0bd4` | `0x52ad4` | `Bit_Set_Clear` | Sets or clears a bitfield flag on the ECU. |

---

## 4. Transaction Protocols

### 4.1 Ping / Check Online (`FUNC 0x0293`)
Verifies if the Haltech E6K is connected and responsive:

```
Host                      ECU
  |                        |
  | -------- 0xFF -------> |  (Attention)
  | <------- 0xFE -------- |  (ECU Ready ACK)
  | -------- 0xFF -------> |  (Confirm)
  |                        |
```
* **Success:** ECU replied `0xFE` within 1,000ms.
* **Failure:** Timeout waiting for `0xFE`.

---

### 4.2 Interrogation & Connect Handshake (`FUNC 0x02d4`)
Called when entering "Online Mode" or upon "Reconnect Haltech":

```
Host                      ECU
  |                        |
  | -------- 0xFF -------> |  (Wakeup / Attention)
  | <------- 0xFE -------- |  (ECU ACK)
  |                        |
  |  [Loop: Interrogation Data Exchange]
  | -------- 0xFE -------> |  (Request next block byte)
  | <------- [Data] ------ |  (ECU returns firmware / serial / info byte)
  | -------- 0xFE -------> |  (Request next block byte)
  | <------- [Data] ------ |  ...
  |                        |
  | -------- 0xFF -------> |  (End of interrogation)
  | <------- 0xFE -------- |  (ECU Ready)
  |                        |
```

---

### 4.3 Read Map / Page (`FUNC 0x09bb`)
Downloads an entire tuning table/page (e.g. 32x32 Fuel Map, Ignition Map, Coolant Corr, etc.):

```
Host                                  ECU
  |                                    |
  | ------------ 0xFF ---------------> |  (Attention)
  | <----------- 0xFE ---------------- |  (ECU ACK)
  | -------- [Page/Read Cmd] --------> |  (Command opcode for this table)
  | <----------- 0xFE ---------------- |  (ECU Ready to stream)
  |                                    |
  |  ==== Loop for i = 1 to MapSize ===|
  | <----------- [Data Byte] --------- |  (ECU sends cell byte)
  | ------------ 0xFE ---------------> |  (Host ACKs byte)
  | <----------- [Data Byte] --------- |  (ECU sends next cell byte)
  | ------------ 0xFE ---------------> |  (Host ACKs byte)
  |  ==================================|
  |                                    |
  | <----------- 0xFE ---------------- |  (ECU trailing completion ACK)
  |                                    |
```

* **Data Encoding:** Raw 8-bit unsigned integer values (`0` to `255`).
* **Progress:** Host calculates percentage based on `MapSize` (`[this+0x0D]`).

---

### 4.4 Write Cell / Byte (`FUNC 0x035d`)
Updates a single tuning parameter or cell value on the ECU:

```
Host                                  ECU
  |                                    |
  | ------------ 0xFF ---------------> |  (Attention)
  | <----------- 0xFE ---------------- |  (ECU ACK)
  | -------- [Write Cmd] ------------> |  (Write command byte from table config)
  | <----------- 0xFE ---------------- |  (ECU ACK)
  | -------- [Address MSB] ----------> |  (High byte of 16-bit ECU memory address)
  | <----------- 0xFE ---------------- |  (ECU ACK)
  | -------- [Address LSB] ----------> |  (Low byte of 16-bit ECU memory address)
  | <----------- 0xFE ---------------- |  (ECU ACK)
  | -------- [Data Value] -----------> |  (Byte value to write: 0-255)
  | [Delay 20ms settle]                |
  | <----------- 0xFE ---------------- |  (ECU confirmation ACK)
  |                                    |
```

---

### 4.5 Realtime Datalog Stream (`FUNC 0x053c` + `0x05df`)
Transmits live telemetry from the engine:

```
Host                                  ECU
  |                                    |
  | ------------ 0xFF ---------------> |  (Attention)
  | <----------- 0xFE ---------------- |  (ECU ACK)
  | -------- [Dlog Command] ---------> |  (Datalog trigger byte)
  | <----------- 0xFE ---------------- |  (ECU ACK)
  |                                    |
  |  ==== Continuous Telemetry Stream =|
  | <----------- [RPM / MAP / Temp] -- |  (ECU sends sensor byte)
  | ------------ 0xFE ---------------> |  (Host ACKs byte)
  | <----------- [Next Sensor Byte] -- |  (ECU sends sensor byte)
  | ------------ 0xFE ---------------> |  (Host ACKs byte)
  |  ==================================|
```

---

## 5. Map & Page Identification

The binary references 11 distinct maps and calibration pages:
1. **Main Fuel Map** (`Fuel Map`)
2. **Main Ignition Map** (`Ignition Map`)
3. **Fuel Coolant Temperature Correction** (`HALTECH E6K Fuel Coolant`)
4. **Fuel Air Temperature Correction** (`HALTECH E6K Fuel Air Temp`)
5. **Battery Voltage Correction** (`HALTECH E6K Battery Correction`)
6. **Cold Primer Map** (`HALTECH E6K Cold Primer`)
7. **Closed Throttle Correction** (`HALTECH E6K Closed Throttle`)
8. **Full Throttle Correction** (`HALTECH E6K Full Throttle`)
9. **Post Start Enrichment** (`HALTECH E6K Post Start`)
10. **PWM Output Options** (`PWM OUTPUT OPTIONS`)
11. **Engine Data / Setup** (`ENGINE DATA`)

---

## 6. Testing & Emulation with DOSBox-X

To sniff or test with `E6Kv634.exe` inside DOSBox-X without real ECU hardware:

1. In your `dosbox-x.conf` (or via the DOSBox-X GUI menu `DOS` → `Serial ports`):
   ```ini
   [serial]
   serial1=nullmodem port:5000 server:1 transparent:1
   ```
2. Run the included Python test harness `haltech_e6k.py --mock-ecu --port 5000`.
3. Launch `E6Kv634.exe` in DOSBox-X and hit `Y` when prompted:
   ```
   HALTECH Programming Software can be used in either Online Mode or OffLine Mode
   Press <Y> to select Online Mode.
   ```
4. The Python server will log and answer the `0xFF` / `0xFE` handshakes and map downloads in real time.
