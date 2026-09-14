# Session Progress & Implementation Report: Apexi Power FC Integration

**Date:** 2026-09-13  
**Branch:** `feat/alphadash-wifi-tuning-bridge`  
**Repository:** `AlphaX-LLC/AlphaTune`  
**Status:** All core implementation, UI workflows, backend commands, and test suites completed and verified.

---

## Executive Summary

This session implemented full end-to-end support for the **Apexi Power FC** standalone engine management system and **FC-Datalogit (FC-Box)** serial interface within AlphaTune / LibreTune.

Key accomplishments:
1. **Offline `.dat` Calibration Engine**: Built an ASCII hex parser and serializer for native Apexi `.dat` files with additive checksum validation $\left(0x02 + \text{tag} + \text{len} + \sum \text{payload} + \text{checksum}\right) \pmod{256} == 0\text{xFF}$, preserving UI headers and auxiliary tags for lossless round-tripping.
2. **Virtual `EcuDefinition` & Memory Engine**: Synthesized a virtual TunerStudio/LibreTune compatible definition and 4KB page memory buffer from `.dat` calibrations or live ROM data, allowing standard 2D/3D table editors to edit 20×20 Injection, Leading Ignition, Trailing Ignition, and Base Fuel tables seamlessly.
3. **15 OEM Platform Basemaps**: Embedded factory basemaps for iconic JDM platforms (RX-7 13B-REW, Skyline GT-R RB26DETT, Silvia SR20DET, Supra 2JZ-GTE, Chaser 1JZ-GTE, MR2 3S-GTE, Lancer Evo 4G63, Impreza WRX EJ20K, RB25DET, RB20DET, CA18DET, 3S-GE, 2ZZ-GE, 1ZZ-FE, 4E-FTE).
4. **Live Serial Protocol & ROM Download**: Implemented fixed 57600 baud packet framing, request/response transceive, single-cell live updates (`0x31` 8-bit, `0x32` 16-bit), telemetry stream decoding (`0xDA`), and live ROM downloading directly from the ECU via serial.
5. **UI Consistency with `main` & Mode-Aware Workflow**:
   - Researched and aligned with commit `a2cee32` on `main` ("feat(ui): unify connect/new project entry points into unified wizard").
   - Preserved the clean 2-card Welcome screen layout (`Connect ECU / New Project` + `Import Project`) and global shortcut `Ctrl+N`.
   - In Power FC mode (`ecu_mode === 'powerfc'`), the wizard provides two distinct, non-confusing workflows:
     - **Option 1: Import Calibration (.dat / Base Map)** — 100% offline, **no serial port or ECU connection required**.
     - **Option 2: Connect & Download from ECU** — Connects to FC-Box at fixed 57600 baud and downloads the active tune directly from ECU ROM.

---

## Architecture Overview

```mermaid
graph TD
    subgraph UI ["Frontend (React / TypeScript)"]
        WV["WelcomeView (Mode-Aware 2-Card Layout)"]
        MB["MenuBar (Ctrl+N Unified Entry)"]
        SD["SettingsDialog (ECU Mode: Standard vs Power FC)"]
        NPD["NewProjectDialog (Power FC Wizard)"]
        NPD_OFF["Tab 1: Import .dat / 15 OEM Basemaps (Offline)"]
        NPD_LIVE["Tab 2: Connect & Download from ECU (57600 baud)"]
        TE["TableEditor (20x20 Fuel, Lead/Trail Ign, Base)"]
    end

    subgraph Backend ["Tauri Backend Glue (Rust)"]
        CMD_CP["create_project (powerfc:platform / .dat)"]
        CMD_DL["create_powerfc_project_from_ecu (Serial Download)"]
        CMD_IMP["import_powerfc_dat / export_powerfc_dat"]
        CMD_PLT["get_powerfc_platforms (15 Baselines)"]
    end

    subgraph Core ["libretune-core / protocol / powerfc"]
        DAT["dat_file.rs: ASCII Hex Parser & Serializer"]
        DEF["definition.rs: Virtual EcuDefinition & 4KB Page"]
        TMP["templates.rs: 15 Factory Baselines"]
        SER["mod.rs: 57600 Baud Packet Framing & Serial Engine"]
    end

    WV -->|Click New Project| NPD
    MB -->|Ctrl+N| NPD
    NPD --> NPD_OFF
    NPD --> NPD_LIVE
    NPD_OFF -->|IPC| CMD_CP
    NPD_LIVE -->|IPC| CMD_DL
    CMD_CP --> DEF
    CMD_CP --> DAT
    CMD_DL --> SER
    CMD_DL --> DAT
    CMD_DL --> DEF
    CMD_PLT --> TMP
    CMD_IMP --> DAT
    CMD_CP --> TE
```

---

## File Changes & Additions

### 1. Rust Core (`crates/libretune-core/`)

| File | Type | Description |
|------|------|-------------|
| [`src/protocol/powerfc/dat_file.rs`](file:///home/normanpaulino/Documents/GitHub/AlphaTune/crates/libretune-core/src/protocol/powerfc/dat_file.rs) | **New** | ASCII hex parser and serializer for `.dat` files. Handles tag headers (`[TAG]`), payload byte lengths, additive one's complement checksums, 20×20 fuel/ignition maps, axis bins, boost settings, and limits. Lossless round-trip preserving metadata. |
| [`src/protocol/powerfc/definition.rs`](file:///home/normanpaulino/Documents/GitHub/AlphaTune/crates/libretune-core/src/protocol/powerfc/definition.rs) | **New** | Virtual `EcuDefinition` and page buffer generator. Maps Power FC data into LibreTune internal table definitions (`ignLeadingTbl`, `injMapTbl`, `baseFuelTbl`, `ignTrailingTbl`), axis channels, and dialog structures. |
| [`src/protocol/powerfc/templates.rs`](file:///home/normanpaulino/Documents/GitHub/AlphaTune/crates/libretune-core/src/protocol/powerfc/templates.rs) | **New** | 15 built-in OEM vehicle baseline calibrations extracted from factory Apexi Power FC maps. |
| [`src/protocol/powerfc/mod.rs`](file:///home/normanpaulino/Documents/GitHub/AlphaTune/crates/libretune-core/src/protocol/powerfc/mod.rs) | **New** | Fixed 57600 baud serial protocol implementation, request framing (`[Cmd] [Len] [Payload...] [Csum]`), response framing (`[0x02] [Len] [Status] [Echo] [Payload...] [Csum]`), 8/16-bit cell update builders, 32-byte telemetry decoder (`0xDA`), and `download_powerfc_tune_from_serial`. |
| [`src/protocol/mod.rs`](file:///home/normanpaulino/Documents/GitHub/AlphaTune/crates/libretune-core/src/protocol/mod.rs) | **Modified** | Exposed `pub mod powerfc;` subsystem. |
| [`src/ini/types.rs`](file:///home/normanpaulino/Documents/GitHub/AlphaTune/crates/libretune-core/src/ini/types.rs) | **Modified** | Added optional platform tags and support structures. |

### 2. Tauri Backend (`crates/libretune-app/src-tauri/`)

| File | Type | Description |
|------|------|-------------|
| [`src/commands/project_lifecycle.rs`](file:///home/normanpaulino/Documents/GitHub/AlphaTune/crates/libretune-app/src-tauri/src/commands/project_lifecycle.rs) | **Modified** | Added `get_powerfc_platforms`, `import_powerfc_dat`, `export_powerfc_dat`, and `create_powerfc_project_from_ecu`. Enhanced `create_project` to handle `powerfc:<platform>` ECU types and `.dat` calibration files offline. |
| [`src/commands/settings.rs`](file:///home/normanpaulino/Documents/GitHub/AlphaTune/crates/libretune-app/src-tauri/src/commands/settings.rs) | **Modified** | Added `ecu_mode` setting support (`"standard"` vs `"powerfc"`). |
| [`src/commands/app_settings.rs`](file:///home/normanpaulino/Documents/GitHub/AlphaTune/crates/libretune-app/src-tauri/src/commands/app_settings.rs) | **Modified** | Persisted ECU mode preference in application settings. |
| [`src/lib.rs`](file:///home/normanpaulino/Documents/GitHub/AlphaTune/crates/libretune-app/src-tauri/src/lib.rs) | **Modified** | Registered Power FC commands with Tauri invoke handler. |

### 3. Frontend (`crates/libretune-app/src/`)

| File | Type | Description |
|------|------|-------------|
| [`src/components/dialogs/NewProjectDialog.tsx`](file:///home/normanpaulino/Documents/GitHub/AlphaTune/crates/libretune-app/src/components/dialogs/NewProjectDialog.tsx) | **Modified** | Implemented Power FC wizard with 2 tabs: 1. *Import Calibration (.dat / Base Map)* (offline, no ECU needed) and 2. *Connect & Download from ECU* (serial download at 57600 baud). |
| [`src/components/dialogs/NewProjectDialog.css`](file:///home/normanpaulino/Documents/GitHub/AlphaTune/crates/libretune-app/src/components/dialogs/NewProjectDialog.css) | **Modified** | Modern dark glass styling for the Power FC tabs, platform selector, and baud rate badges. |
| [`src/components/WelcomeView.tsx`](file:///home/normanpaulino/Documents/GitHub/AlphaTune/crates/libretune-app/src/components/WelcomeView.tsx) | **Modified** | Retained 2-card layout matching `main`, with dynamic mode-aware labels (`Connect ECU / New Project` & `Import Power FC .dat`). |
| [`src/components/TabContentRouter.tsx`](file:///home/normanpaulino/Documents/GitHub/AlphaTune/crates/libretune-app/src/components/TabContentRouter.tsx) | **Modified** | Routed `onNewProject` dynamically based on `ecuMode`: opens `NewProjectDialog` in Power FC mode, and `ConnectEcuWizard` in standard INI mode. |
| [`src/App.tsx`](file:///home/normanpaulino/Documents/GitHub/AlphaTune/crates/libretune-app/src/App.tsx) | **Modified** | Managed `showNewProject` vs `showConnectWizard` state according to `ecuMode`. |
| [`src/menus/buildMenuItems.ts`](file:///home/normanpaulino/Documents/GitHub/AlphaTune/crates/libretune-app/src/menus/buildMenuItems.ts) | **Modified** | Maintained single unified `Connect ECU / New Project…` menu item with `Ctrl+N` accelerator. |
| [`src/hooks/useGlobalShortcuts.ts`](file:///home/normanpaulino/Documents/GitHub/AlphaTune/crates/libretune-app/src/hooks/useGlobalShortcuts.ts) | **Modified** | Ensured `Ctrl+N` triggers `onNewProject` uniformly across the application. |
| [`src/components/tuner-ui/dialogs/SettingsDialog.tsx`](file:///home/normanpaulino/Documents/GitHub/AlphaTune/crates/libretune-app/src/components/tuner-ui/dialogs/SettingsDialog.tsx) | **Modified** | Added ECU Mode selector (`Standard INI` vs `Apexi Power FC`). |
| [`src/components/SettingsView.tsx`](file:///home/normanpaulino/Documents/GitHub/AlphaTune/crates/libretune-app/src/components/SettingsView.tsx) | **Modified** | Added ECU Mode configuration to the full-page settings view. |
| [`src/components/dialogs/__tests__/NewProjectDialog.test.tsx`](file:///home/normanpaulino/Documents/GitHub/AlphaTune/crates/libretune-app/src/components/dialogs/__tests__/NewProjectDialog.test.tsx) | **New** | Vitest unit tests verifying Power FC tab switching, offline creation, file import, and error states. |

### 4. Documentation

| File | Type | Description |
|------|------|-------------|
| [`docs/POWERFC_INTEGRATION.md`](file:///home/normanpaulino/Documents/GitHub/AlphaTune/docs/POWERFC_INTEGRATION.md) | **New** | Comprehensive technical guide detailing the Power FC architecture, communication protocols, checksum invariants, 15 basemaps, and user workflows. |
| [`docs/PROGRESS.md`](file:///home/normanpaulino/Documents/GitHub/AlphaTune/docs/PROGRESS.md) | **New** | Complete implementation and session progress report (this document). |
| [`AGENTS.md`](file:///home/normanpaulino/Documents/GitHub/AlphaTune/AGENTS.md) | **Modified** | Added Apexi Power FC to the Supported ECU Platforms table and architectural notes. |
| [`CHANGELOG.md`](file:///home/normanpaulino/Documents/GitHub/AlphaTune/CHANGELOG.md) | **Modified** | Added `2026-09-13 — Apexi Power FC subsystem, .dat calibration engine, offline & live ECU workflow` under `[Unreleased]`. |

---

## Test & Verification Results

All automated test suites and linters pass with zero errors and zero warnings:

1. **Rust Unit Tests (Power FC Protocol & Parser)**:
   ```bash
   cargo test -p libretune-core protocol::powerfc
   # Result: 15 passed; 0 failed; 0 ignored; finished in 0.04s
   ```
   - Packet builder & checksum validation: **Passed**
   - 8-bit & 16-bit single cell update commands: **Passed**
   - Lossless ASCII hex `.dat` parsing and re-serialization: **Passed**
   - 15 OEM baseline template synthesis: **Passed**
   - 32-byte telemetry packet parsing (`0xDA`): **Passed**

2. **Rust Linter**:
   ```bash
   cargo clippy -p libretune-core -p libretune-app -- -D warnings
   # Result: 0 warnings, 0 errors
   ```

3. **Frontend TypeScript Type Checking**:
   ```bash
   cd crates/libretune-app && npm run typecheck
   # Result: 0 errors
   ```

4. **Frontend Vitest Test Suite**:
   ```bash
   cd crates/libretune-app && npm run test:run
   # Result: 336 passed across 55 test files
   ```

### 5. Verification Matrix
- **Unit & Protocol Tests**: 16/16 tests passing in `protocol::powerfc`.
- **Cargo Check & Clippy**: 0 warnings with `-D warnings`.
- **Frontend Typecheck**: `npm run typecheck` passed (0 errors).
- **Frontend Vitest Suite**: 55 test files, 336 tests passed.

---

## 6. Comprehensive Parameter & Curve Expansion (Full .dat & FC-Edit Parity)

Following in-depth reverse-engineering of `FC-Edit v2.129` (`FC-Edit.exe`) and inspection of 16 real OEM `.dat` files in `powerfc/`:

### 6.1 Exposed Tuning Parameters & Controls
1. **Primary 3D Maps (20×20)**:
   - `ignLeadingTbl`: Ignition Timing Leading Map (deg BTDC)
   - `injMapTbl`: Fuel Injection Correction Map (%)
   - `baseFuelTbl`: Base Fuel Map (pulse width in ms, 0.004 ms/LSB)
   - `ignTrailingTbl`: Ignition Trailing Map (for rotary 13B-REW or VVT cam timing)
2. **Rev & Speed Limits**:
   - `revLimit`: Engine RPM rev limiter
   - `speedLimit`: Vehicle speed limiter in km/h
3. **Idle Control Settings Dialog (`idleSettingsDialog`)**:
   - `idleRpmNormal`: Normal idle target RPM (Tag B8)
   - `idleRpmAc`: A/C active idle target RPM (Tag B8)
   - `idleRpmElec`: Electrical load idle target RPM (Tag B8)
   - `idleFuelCutRecovery`: Deceleration fuel-cut recovery RPM (Tag B8)
4. **Boost Control Settings Dialog (`boostSettings`)**:
   - `boostTarget1`: Primary boost target (kPa) (Tag 8F / AB)
   - `boostDuty1`: Primary wastegate solenoid duty cycle (%) (Tag 8F / AB)
   - `boostTarget2`: Secondary boost target (kPa) (Tag 8F / AB)
   - `boostDuty2`: Secondary wastegate solenoid duty cycle (%) (Tag 8F / AB)
5. **Injector Setup & Trims Dialog (`injectorsDialog`)**:
   - `injPriCc`: Primary injector flow rate (cc/min) (Tag 8D)
   - `injSecCc`: Secondary injector flow rate (cc/min) (Tag 8D)
   - `injPriLag`: Primary injector dead time / latency (ms) (Tag 8D)
   - `injSecLag`: Secondary injector dead time / latency (ms) (Tag 8D)
   - `injTrim1` .. `injTrim6`: Individual cylinder fuel trim multipliers (%) (Tag 8D)
6. **Warning Thresholds Dialog (`warningSettingsDialog`)**:
   - `knockWarnLevel`: Knock level check-engine warning threshold (Tag A9)
   - `injWarnDuty`: Injector duty cycle warning threshold (%) (Tag A8)
7. **Function Select Switches Dialog (`functionSelectDialog`)**:
   - `boostCtrlKit`: Apexi boost control solenoid kit toggle (Tag D6)
   - `injWarnEnable`: Injector duty warning flash toggle (Tag D6)
   - `knockWarnEnable`: Knock warning flash toggle (Tag D6)
   - `o2FeedbackEnable`: Closed-loop narrow-band O2 feedback control toggle (Tag D6)
   - `idleIgEnable`: Idle ignition timing stabilization control toggle (Tag D6)
8. **Interactive 2D Curve Editors**:
   - `crankingFuelCurve`: Cranking pulse width vs Coolant Temp (-30°C to 80°C) (Tag 8E)
   - `cltFuelCurve`: Water temperature fuel enrichment % vs Coolant Temp (-30°C to 80°C) (Tag 8F)
   - `iatFuelCurve`: Intake air temperature fuel trim % vs IAT (-20°C to 80°C) (Tag 91)
   - `injLagCurve`: Injector dead time in ms vs battery voltage (6V to 16V) (Tag 92)
   - `ignDwellCurve`: Ignition coil dwell time vs RPM (480 to 10,000 RPM) (Tag 9B)
   - `ignDwellTrailingCurve`: Trailing ignition coil dwell time vs RPM (for rotary platforms) (Tag 9E)
   - `cltIgnCurve`: Warmup ignition timing trim vs Coolant Temp (Tag 96)
   - `iatIgnCurve`: High air temp ignition retard vs Intake Air Temp (Tag 9C)
9. **Acceleration Enrichment & Throttle Tip-in**:
   - `throttlePumpCurve`: Throttle tip-in fuel enrichment pulse width vs RPM (Tag 93)
   - `throttlePumpDecay`: Throttle pump decay duration in ms vs RPM (Tag 93)
   - `accelDtpsCurve`: dTPS rate acceleration enrichment amount vs opening velocity (Tag 94)
   - `accelCltFuelCurve`: Acceleration fuel correction multiplier vs Coolant Temp (Tag BA)
   - `accelCltDurCurve`: Acceleration enrichment duration vs Coolant Temp (Tag B9)
   - `accelEnrichDialog`: Start fuel decay & decel fuel cut recovery settings (Tags 98, 9A)
10. **L-Jetro Ignition vs TPS**:
   - `ignVsTpsCurve`: Ignition timing retard/advance degrees vs Throttle Position (Tag 99)
11. **MAP / PIM Sensor Calibration (D-Jetro)**:
   - `pimSensorDialog`: Sensor scale (mV/kPa) and offset (mV) for 5 sensor presets (Tags BC, CB)
12. **Airflow Meter Configuration (L-Jetro)**:
   - `airflowMeterDialog`: Voltage warning threshold & 8-point custom transfer curve (Tags AA, CE)
13. **Rotary 13B-REW Sequential Turbo & Staged Injection**:
   - `turboTransDialog`: Twin-turbo sequential transition RPM vs Coolant Temp and duty cycle (Tags 7C, 7D)
   - `stagedInjDialog`: Primary/Secondary staged injection staging PIM load and RPM thresholds (Tag 7B)
   - Secondary fuel enrichments vs CLT (Tag 7E) and IAT (Tag 7F)
   - `injSecLagCurve`: Secondary injector dead time vs battery voltage (Tag 9F)
14. **Boost Control Solenoid Setup**:
   - Solenoid initial start duty % and drop % (Tag D5)

### 6.2 Bidirectional Page & Calibration Synchronization
- Added `powerfc_page_bytes_to_tune(&[u8], &mut PowerFcTune)` to deserialize modified page 0 bytes back into `PowerFcTune`'s typed fields and update `tune.raw_records`.
- Updated `export_powerfc_dat` to merge page edits into the existing `.dat` record structure.
- Updated `save_tune_to_project_internal` to keep `calibration.dat` automatically synchronized whenever project tunes are saved.

---

## 7. Verification Matrix

| Suite | Scope | Result |
|---|---|---|
| `cargo check -p libretune-core` | Rust Core library | **PASS (0 errors)** |
| `cargo check -p libretune-app` | Tauri Backend application | **PASS (0 errors)** |
| `cargo test -p libretune-core protocol::powerfc` | Power FC Unit Test Suite (16 tests) | **PASS (16/16 tests passed)** |
| `cargo clippy -p libretune-core -p libretune-app -- -D warnings` | Clippy Linter | **PASS (0 warnings)** |
| `npm run typecheck` | TypeScript Frontend Typecheck | **PASS (0 errors)** |
| `npm run test:run` | Vitest Unit & Integration Suite (55 test files) | **PASS (336/336 tests passed)** |

---

## User Workflow Summary

### Offline Tuning Workflow (.dat / Base Map)
1. Switch to **Apexi Power FC** mode in `Settings → General → ECU Mode`.
2. Click **Connect ECU / New Project** (or press `Ctrl+N`).
3. Select **Import Calibration (.dat / Base Map)**:
   - **Browse .dat**: Pick any existing `.dat` file. The platform and rev limit are automatically parsed.
   - **Select OEM Base Map**: Pick from 15 factory calibrations (e.g. 13B-REW, RB26DETT, 2JZ-GTE).
4. Click **Create Project**: The project opens immediately for offline 2D/3D table editing. **No serial connection is needed or requested.**

### Live ECU Workflow (FC-Box)
1. Connect the FC-Datalogit FC-Box to the laptop via USB/serial.
2. Click **Connect ECU / New Project** (`Ctrl+N`).
3. Select **Connect & Download from ECU**:
   - Choose serial port (e.g., `/dev/ttyUSB0` or `COM3`).
   - Baud rate is fixed to `57600` (badged in UI).
4. Click **Connect & Download**: AlphaTune connects over serial, retrieves active ROM tables (`0x40` injection, `0x41` leading ignition, `0x42` base fuel), synthesizes project data, saves the `.dat` calibration, and opens the tune.

---

## Resolved Issues: Table Rendering & Realtime Dashboard

### 1. Issue: `'rpmBins' lives on page 0, which the loaded tune does not contain`
- **Cause:** When creating a project from a `.dat` file, raw page bytes were loaded into `TuneCache`, but `current_tune.pages` (page 0) and `current_tune.constants` were left empty in `TuneFile`. When `get_table_data` queried the tune file, `read_const_values` threw this error because page 0 was not stored in `TuneFile`. Additionally, `definition.rs` had mismatched table map names (`baseFuelMap` vs `baseFuel`).
- **Fix:**
  1. Updated `powerfc_generate_ini` in [`crates/libretune-core/src/protocol/powerfc/definition.rs`](file:///home/normanpaulino/Documents/GitHub/AlphaTune/crates/libretune-core/src/protocol/powerfc/definition.rs) so table definitions match constant names (`ignLeading`, `injMap`, `baseFuel`, `ignTrailing`).
  2. In [`crates/libretune-app/src-tauri/src/commands/project_lifecycle.rs`](file:///home/normanpaulino/Documents/GitHub/AlphaTune/crates/libretune-app/src-tauri/src/commands/project_lifecycle.rs), populated `current_tune.pages` (page 0) and all named constants during project creation.
  3. Added auto-healing in `open_project`: if a Power FC project tune is missing page 0, it automatically reads `calibration.dat` from the project directory and restores page 0 and all constants.
  4. In [`crates/libretune-app/src-tauri/src/commands/table_internals.rs`](file:///home/normanpaulino/Documents/GitHub/AlphaTune/crates/libretune-app/src-tauri/src/commands/table_internals.rs), enhanced `read_const_values_with_cache` and `read_scalar_from_tune` with fallback to `state.tune_cache` if the tune file page is missing.

### 2. Issue: `Realtime dashboard is not available for this ECU definition`
- **Cause:** The synthesized Power FC INI previously lacked `[GaugeConfigurations]` and `[FrontPage]` sections, resulting in `iniCapabilities.has_frontpage = false` and `has_gauges = false`.
- **Fix:**
  1. Added `[GaugeConfigurations]` declaring gauges for RPM, PIM Load, TPS, CLT, IAT, Battery, Knock, Duty Cycle, Speed, and AFR.
  2. Added `[FrontPage]` assigning gauges 1–8.
  3. Added `[UserDefined]` dialogs for Rev & Speed Limits and Boost Control Settings, wiring them into the `[Menu]` section.

### 3. Issue: 2D Curve Axes Inversion & Missing Curve Metadata (Reverse-Engineered from FC-Edit)
- **Reported Symptom:**
  "the axes on cranking fuel curve, water temp correction, air temp correction, injector dead time vs battery, throttle tip in, accel vs dtps, and a few others have their axes flipped"
- **Reverse-Engineering Analysis (`FC-Edit.exe` PE & UTF-16LE Tag Inspection):**
  - In Apexi Power FC firmware ROM records, 1D curve data is packed in descending order (e.g. from hot +80°C down to cold -30°C, high battery 16V down to low 6V, 5000 RPM down to 1000 RPM, high dTPS down to low dTPS).
  - FC-Edit handles this by specifying a negative stride (`-1`, `-2`, or `-3`) starting from the high byte in every curve definition:
    - **Cranking Fuel (`Tag 8E`)**: `80;&H8E, 11, -2, 2, 0.004` $\rightarrow$ word 5 (bytes 10..11) is -30°C (21.0 ms), word 0 is +80°C (7.0 ms).
    - **Water Temp Correction (`Tag 8F`)**: `80;&H8F, 6, -1, 1, 0.015625` $\rightarrow$ byte 5 is -30°C (148% fuel), byte 0 is +80°C (100% fuel).
    - **Inj Lag vs BatV (`Tag 92`)**: `86;Const: 6..16V;&H92, 11, -2, 2, 0.004` $\rightarrow$ word 5 is 6V (3.00 ms), word 0 is 16V (0.804 ms).
    - **Air Temp Fuel Trim (`Tag 91`)**: `33;&H91, 5, -2, 1, 1, -80;&H91, 6, -2, 1, 0.0078125` $\rightarrow$ 3 pairs of tunable Temp/Correction points in ascending order (60..80°C).
    - **Air Temp Ignition Retard (`Tag 9A`)**: `3;&H9A, 5, -2, 1, 1, -80;&H9A, 6, -2, 1, 1, 0, 0` $\rightarrow$ 3 pairs of tunable Temp/Retard points in ascending order (50..70°C).
    - **Throttle Pump Tip-in (`Tag 93`)**: RPM stride -1 (bytes 4..0 = 1000..5000 RPM), Inj amount stride -2 (words at 13..14 down to 5..6 = 1.7..6.0 ms).
    - **dTPS Accel (`Tag 94`)**: `3;&H94, 7, -3, 1, 0.0048828125;&H94, 8, -3, 2, 0.00390625` $\rightarrow$ thresholds ascending 0.029, 0.161, 0.293 V/s.
    - **Warmup Ignition Trim (`Tag 96`)**: `4;Const: -30..60C;&H96, 4, -1, 1, 1, 0, 0` $\rightarrow$ byte 3 is -30°C (12 deg advance), byte 0 is 60°C (0 deg).
    - **Accel Duration vs CLT (`Tag B9`)**: Stride -2 $\rightarrow$ cold -30°C (1.05s) down to warm +80°C (1.00s).
    - **Ignition vs TPS (`Tag BB`/`99`)**: Stride -2 $\rightarrow$ TPS 1.0V, 2.0V, 3.0V, 4.0V ascending.
- **Fixes Applied:**
  1. **Core Deserialization & Serialization (`dat_file.rs`)**:
     - Updated all curve parsers to deserialize into physical ascending bins matching FC-Edit.
     - Updated `powerfc_tune_to_dat_file` with inverted indexing and stride symmetry so written `.dat` files match factory calibrations byte-for-byte.
     - Stored raw 16-bit PIM scale word without floating-point division loss, guaranteeing lossless serialization.
     - Fixed `i8` underflow when casting raw IAT temperature bytes prior to offset subtraction.
  2. **Virtual INI Definitions (`definition.rs`)**:
     - Added `columnLabel`, `xAxis`, `yAxis`, and `gauge` to all 14 curves in `[CurveEditor]`.
     - Updated `iatFuelBins`/`iatFuelCorr` and `iatIgnBins`/`iatIgnTrim` from 6-element fixed dummy arrays to 3-element tunable arrays with `0.78125%` scaling.
     - Updated `accelCltFuel` scaling to `0.78125%` to match factory calibrations.
     - Updated `powerfc_tune_to_page_bytes` and `powerfc_page_bytes_to_tune` for the 3-point curves.
  3. **Verification**:
     - Added `test_all_sample_dats_round_trip` asserting lossless, idempotent round-trip across all 15+ factory calibrations and newest dyno tune.
     - 17/17 tests passing in `protocol::powerfc`. All frontend and backend suites green.
