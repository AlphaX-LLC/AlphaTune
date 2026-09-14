# Apexi Power FC Integration & .dat Calibration Engine

## Overview
AlphaTune / LibreTune includes native support for the **Apexi Power FC** engine management system and FC-Datalogit (`FC-Box`) serial hardware interface, allowing full offline calibration editing of `.dat` files as well as live hardware communication and tune downloads.

---

## 1. System Architecture

```
┌───────────────────────────────────────────────────────────────┐
│                      AlphaTune Frontend                       │
│  - WelcomeView (Mode-Aware: Connect ECU / New Project, .dat)  │
│  - NewProjectDialog (Offline .dat / Base vs Live Download)    │
│  - TableEditor (20x20 Fuel, Ignition Leading & Trailing, Base)│
└───────────────────────────────┬───────────────────────────────┘
                                │ Tauri IPC Commands
┌───────────────────────────────▼───────────────────────────────┐
│                     Tauri Backend Glue                        │
│  - create_project (supports `powerfc:<platform>` / .dat)      │
│  - create_powerfc_project_from_ecu                            │
│  - get_powerfc_platforms                                      │
│  - import_powerfc_dat / export_powerfc_dat                    │
└───────────────────────────────┬───────────────────────────────┘
                                │ Core Protocol & Engine
┌───────────────────────────────▼───────────────────────────────┐
│                   libretune-core / powerfc                    │
│  - dat_file.rs: ASCII hex parser/serializer (sum to 0xFF)     │
│  - definition.rs: Synthesizes virtual EcuDefinition & page buf │
│  - templates.rs: 15 OEM platform baseline calibrations        │
│  - mod.rs: Packet framing, checksum, live download engine     │
└───────────────────────────────────────────────────────────────┘
```

---

## 2. Supported Platforms (15 OEM Baselines)
Built-in baseline calibrations extracted from factory Apexi calibrations are embedded directly into the binary:
1. **Mazda RX-7 (13B-REW)** — FD3S Twin Turbo Rotary (includes dual-spark Leading & Trailing 20×20 ignition maps)
2. **Nissan Skyline GT-R (RB26DETT)** — BNR32/BCNR33/BNR34 Twin Turbo
3. **Nissan Silvia / 180SX (SR20DET)** — S13/S14/S15 Turbo
4. **Toyota Supra (2JZ-GTE)** — JZA80 Twin Turbo
5. **Toyota Chaser / Mark II (1JZ-GTE)** — JZX100 Single/Twin Turbo
6. **Toyota MR2 / Celica (3S-GTE)** — SW20 / ST205 Turbo
7. **Mitsubishi Lancer Evolution (4G63)** — Evo IV–VIII
8. **Subaru Impreza WRX / STI (EJ20K)** — GC8 Turbo
9. **Nissan Skyline GTS-t / 25GT (RB25DET)** — ECR33 / ER34 Turbo
10. **Nissan Skyline (RB20DET)** — HCR32 Turbo
11. **Nissan 200SX / Silvia (CA18DET)** — S13 Turbo
12. **Toyota Altezza (3S-GE)** — SXE10 Beams NA
13. **Toyota Celica / Matrix (2ZZ-GE)** — ZZT231 VVTL-i
14. **Toyota MR2 Spyder / Corolla (1ZZ-FE / 1ZZ-FET)** — ZZW30
15. **Toyota Starlet Glanza (4E-FTE)** — EP82 / EP91 Turbo

---

## 3. Communication Protocol & Framing

### Serial Parameters
* **Baud Rate:** `57600` bps
* **Data Bits:** `8`
* **Parity:** `None` (`N`)
* **Stop Bits:** `1`
* **Flow Control:** None (`57600,8,N,1`)

### The "Sum to 0xFF" Invariant
Both command requests, responses, and records in `.dat` files adhere to the additive one's complement checksum:
$$\left(\sum_{i=0}^{N-1} \text{Packet}[i]\right) \pmod{256} = 0\text{xFF}$$

* **Request Frame:** `[Cmd] [TotalLen] [Payload...] [Checksum]`
* **Response Frame:** `[0x02 STX] [TotalLen] [Status] [EchoCmd] [Payload...] [Checksum]`
* **Single Cell Live Updates:**
  - 8-bit map update: `[0x31] [0x06] [IndexLow] [IndexHigh] [CellValue] [Checksum]`
  - 16-bit base fuel update: `[0x32] [0x07] [IndexLow] [IndexHigh] [ValLow] [ValHigh] [Checksum]`
* **Telemetry Stream (`0xDA`):** Realtime stream parsing for RPM, PIM / Boost ($kg/cm^2$), Knock index, Water Temp ($^\circ\text{C}$), Air Temp ($^\circ\text{C}$), Battery Voltage (V), Speed (km/h), and TPS (V).

---

## 4. User Workflow

### Project Creation Modes
When the app is switched to **Power FC** mode in `Settings → General → ECU Mode`:

1. **Connect ECU / New Project (`Ctrl+N`)**:
   - Opens the dedicated Power FC Setup Wizard.
2. **Option 1: Import Calibration (.dat / Base Map) — Offline Mode**:
   - **No serial connection required.**
   - Users can browse an existing `.dat` file (e.g. from dyno tuning or FC-Edit export). The parser extracts the car platform, rev limits, and load axes automatically, pre-filling the project name.
   - Alternatively, start from one of the 15 OEM platform baseline maps.
   - Click **Create Project** to immediately start tuning offline.
3. **Option 2: Connect & Download from ECU — Live Hardware Mode**:
   - Connect via FC-Box at fixed 57600 baud.
   - Select serial port (`/dev/ttyUSB0`, `COM3`, etc.).
   - Click **Connect & Download**: The engine queries the Power FC ROM, downloads active injection, leading ignition, and base fuel tables directly from the ECU, initializes the project, and establishes live connectivity.

---

## 5. Verification & Tests
- `cargo test -p libretune-core protocol::powerfc`: **15/15 unit tests passing**, covering packet building, checksum validation, 8-bit/16-bit cell updates, `.dat` parsing and round-trip serialization, and telemetry decoding.
- `cargo clippy -p libretune-core -p libretune-app -- -D warnings`: **0 warnings**.
- `npm run typecheck`: **0 errors**.
- `npm run test:run`: **336 tests passing across all 55 test files**.
