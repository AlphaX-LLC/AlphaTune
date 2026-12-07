# alphaGhost ECU User Guide (LibreTune / AlphaTune)

> **Experimental Status:** Native alphaGhost K-line support in LibreTune is currently gated behind the experimental setting `alphaghost_native_enabled` (off by default) until the physical bench and Phase 1 vehicle test matrix passes across SH7055, H8/539F, SH7052, and SIMK41 targets.

---

## 1. Supported Adapters & Platform Support

| Adapter | Platforms | Capabilities | Notes |
|---|---|---|---|
| **Tactrix OpenPort 2.0 (or clone)** | Linux, macOS (native CDC-ACM USB serial) | Full tuning, realtime, baud switching, keepalive, OBD pin 16 battery voltage check, **Save Tune** (18 V flash wire) | Detected automatically via `/dev/serial/by-id/*OpenPort*` / `/dev/ttyACM*`. |
| **Plain KKL USB-serial cable** (FTDI / K-line transceiver) | Linux, macOS, Windows | Tuning, realtime, auth, baud switching, keepalive (half-duplex echo removal + C167 turnaround timing) | **Cannot** read battery voltage or drive the 18 V flash wire — **Save Tune is not available over KKL**. |
| **Windows + OpenPort 2.0 (interim)** | Windows | Full tuning + Save Tune via Python bridge | On Windows, OpenPort 2.0 uses Tactrix's J2534 driver (`op20pt32.dll`) rather than CDC-ACM. Until J2534 support lands in LibreTune, run `python3 tools/kline_bridge/kline_bridge.py --tcp 29001` from the `alphaGhost` repository and connect LibreTune using **TCP / WiFi** (`127.0.0.1:29001`). |

> **Single-owner rule:** Only one program may hold the adapter port at a time. Close `kline_bridge`, the rusEFI console, or any flasher before connecting with LibreTune native K-line.

---

## 2. Enabling the Experimental Native K-line Feature Flag

Native K-line transport is disabled by default (`alphaghost_native_enabled = false`) while hardware validation is in progress.

1. Open **Settings**.
2. Scroll to **alphaGhost Native K-line (Experimental / Advanced)**.
3. Check **Enable native alphaGhost K-line transport (OpenPort 2.0 / KKL) [Experimental]** and save settings.
4. *(Optional)* Leave **SH7055 Boot Kernel Path** and **H8/539F RAM Loader Path** blank to use the bundled clean-room binaries.

Once enabled, **Communications → Connect** (**ECU Connection**) displays a third **Connection Mode**: **alphaGhost K-line**, with:
- **K-line Adapter** selector (discovered OpenPort 2.0 devices and KKL serial ports)
- **Target ECU** selector (`Auto`, `SH7055`, `SH7052`, `H8/539F`, `SIMK41`)
- **OpenPort 2.0 Battery Voltage** readout (`Check Vbatt`; warns `NO 12 V` if below `11.0 V`)

---

## 3. Which INI to Load

Always load the target's generated INI from your `alphaGhost` build:

```text
reference/generated/speeduino_<env>.ini
```

For example:
- `reference/generated/speeduino_sh7055.ini`
- `reference/generated/speeduino_sh7052_eclipse.ini` (or `speeduino_sh7052.ini`)
- `reference/generated/speeduino_mitsu_h8539.ini`
- `reference/generated/speeduino_c167_simk41.ini`

**Rules:**
- **Never use an older pre-pepper INI** (such as legacy `reference/speeduino_sh705x.ini` or `reference/speeduino.ini`). Every current generated INI carries the matching firmware signature (`alphaGhost.<branch>.<YYYY.MM.DD>.<env>.<hash>`) and the `;@alphaGhost.authPepper = <32 hex>` metadata tag.
- If the INI is missing `;@alphaGhost.authPepper`, LibreTune refuses to attempt authentication and displays **"Load the INI that matches this firmware build"** (there is no fallback pepper).
- **No online INI search:** alphaGhost INIs are built locally alongside the firmware and are not hosted in the online Speeduino/rusEFI/FOME repositories. When a signature mismatch occurs, LibreTune skips online GitHub INI search and instructs you to import `reference/generated/speeduino_<env>.ini` from your `alphaGhost` build.

---

## 4. Password Authentication & Change Password

Protected alphaGhost ECUs start **locked** after every reset or key cycle and reject tuning/realtime commands (`0x90`) until authenticated with `~K` challenge-response.

### Login Modal
When connecting to a locked ECU, LibreTune opens **alphaGhost ECU Authentication**:
- Enter the ECU password (4–32 printable ASCII characters, `0x20`–`0x7E`, case-sensitive) with optional **Show/Hide** toggle.
- Optionally check **Remember on this computer** to store the password in your OS keychain (keyed by ECU signature environment). Passwords and derived keys are never written to logs.
- **Rate limit & lockout:** The ECU enforces a ~1 second cooldown after a wrong password and locks out further login attempts after **3 failed tries** until the ECU is power-cycled (`"Key off, wait, key on, then connect again"`).
- **Unprotected ECUs:** SIMK41 (`allow_unprotected`) connects without a password prompt; other targets that report no auth support (`0x83`) prompt for confirmation before continuing.

### Default Password Warning & Change Password
- New or blank tune stores ship with the factory default password **`alphax`**.
- When connected with `alphax`, LibreTune displays a persistent top warning banner:
  > **Default ECU password in use:** Change the default `alphax` password to protect this ECU. — **[Change password…]**
- Click **Change password…** to open **Change alphaGhost ECU Password**:
  - **Engine must be stopped (`0 RPM`)** — if the engine is running, the ECU rejects the change (`0x95`: `"Stop the engine first"`).
  - Enter your current password and a new password (**4–32 printable ASCII characters**; **at least 10 characters** is recommended).
  - On success, the new password record is persisted to ECU storage and survives key cycles.

---

## 5. Burn vs. Save Tune (RAM vs. Non-Volatile ECU Storage)

On alphaGhost targets, **Burn** and **Save Tune** have distinct roles:

| Action | What it does | Persistence across key cycle | Requirements |
|---|---|---|---|
| **Burn** (`B`) | Commits table/constant edits into **ECU RAM** (`SH7055`, `H8/539F`). | **Lost on key cycle** (except `SH7052` self-save). | Normal K-line connection (OpenPort 2.0, KKL, or TCP bridge). |
| **Save Tune** (`cmdSaveTune`) | Writes the prepared tune slot into **non-volatile ECU flash**. | **Survives key cycle / power off.** | Engine stopped (`0 RPM`), OpenPort 2.0, battery `>= 11.0 V`, **18 V flash wire connected** (`SH7055` / `H8/539F`). |

### Status Indicator
After burning on RAM-only targets (`SH7055`, `H8/539F`), LibreTune displays a warning indicator in the status bar and toolbar:
> **`In ECU RAM — not saved to ECU storage`**

### Per-Target Save Tune Behavior & Flash Wire
- **SH7055:** Requires **OpenPort 2.0** with battery `>= 11.0 V` and the **18 V flash wire** connected (OpenPort aux → ECU reflash pin, e.g., pin 113 on Mirage/Lancer AT, pin 79 on Evo). LibreTune enters boot mode, uploads the clean-room open kernel, writes both tune-slot halves, and reboots (~15 s).
- **H8/539F:** Requires **OpenPort 2.0** with battery `>= 11.0 V`, the **18 V flash wire on ECU pin 79**, and **OBD pin 1 pulled to ground**. LibreTune prompts **Confirm 18 V & Save Tune**, enters the stock loader at `9600` baud, uploads the clean-room RAM loader, erases/programs only changed 512-byte blocks, verifies all blocks, and resets (~15 s).
- **SH7052 (Eclipse):** The firmware saves to flash itself (`~Y 0x01` returns `0x83`); LibreTune sends `cmdSaveTune` without a separate boot-loader upload.
- **SIMK41 (C167):** Host-driven Save Tune is not supported (`tune_save_via = None`).
- **KKL cables:** Cannot read battery voltage or drive the 18 V flash wire; Save Tune is unavailable over KKL.

> **Do not unplug the flash lead** if Save Tune fails to enter boot mode — turn ignition off/on (key cycle) to reset the ECU cleanly.

---

## 6. Key-Cycle & Link-Recovery Behavior

If the ECU resets or power-cycles while connected (cranking voltage dip, key cycle, or Save Tune reboot):

1. **Reconnecting Banner:** LibreTune enters `Reconnecting` state, pauses/greys gauges (never faking live data), and shows:
   > **`Reconnecting to alphaGhost ECU…` Gauges are paused while the link recovers.**
2. **Baud Probe & Automatic Relogin:** Because the ECU wakes up locked at its default K-line baud (`62,500` on SH705x/H8; `10,417` on SIMK41), LibreTune probes across switchable bauds, automatically re-authenticates with the current session's in-memory password (re-opening the modal only if relogin fails), and restores the preferred baud rate (`125,000` on SH7055/SH7052; `62,500` on H8/539F; `10,417` on SIMK41, kept alive via `F` frames).
3. **Unsaved RAM Edit Protection (`ECU Tune Changed During Reconnect`):**
   - Upon reconnect, LibreTune verifies the ECU's page CRC against your local tune image.
   - If you had **Burn**ed changes to RAM that were **not** persisted with **Save Tune**, the ECU reboots with its older stored tune. LibreTune detects the CRC mismatch and prompts you explicitly (never silently overwriting either side):
     - **`Send my changes again`** — writes your differing local changes back to ECU RAM and burns them.
     - **`Use the ECU's tune`** — discards the local RAM-only delta and re-reads the ECU's tune.
