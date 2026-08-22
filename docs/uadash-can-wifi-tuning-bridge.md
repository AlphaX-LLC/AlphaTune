# AlphaDash CAN↔WiFi Tuning Bridge — Implementation Plan

## 1. Overview

This document plans a "PC Connection Mode" for **AlphaDash** (the ESP32-S3 digital dash; repo folder on disk is still `uaDASH-X`) that lets a laptop running **AlphaTune** tune a rusEFI ECU over WiFi, with AlphaDash acting as a transparent CAN↔WiFi gateway:

```
 rusEFI ECU  --CAN bus, ISO-TP (0x710/0x720)-->  AlphaDash (ESP32-S3)  --WiFi SoftAP + TCP-->  Laptop (AlphaTune)
   (already                                        (needs: ISO-TP lib,                          (already has a
   implements                                        WiFi AP + TCP server,                        generic TCP
   ISO-TP over CAN)                                   exclusive bridge mode)                       transport)
```

rusEFI already tunnels the full TunerStudio binary protocol over CAN via ISO-TP (see [`rusefi/CAN_TUNING.md`](../../rusefi/CAN_TUNING.md) §2). AlphaTune already has a generic TCP transport that carries that exact same protocol. The only genuinely new engineering is on **AlphaDash**: it has no ISO-TP implementation and no WiFi/networking code at all today. AlphaDash's job is to terminate ISO-TP on the CAN side and re-expose the identical byte stream over a WiFi TCP socket, so AlphaTune sees "TCP connection" and behaves exactly as it does today when talking to a real ECU or the simulator over TCP — no protocol-level changes needed on the AlphaTune side.

**Hard constraint: this plan makes zero code changes to the rusEFI repository.** Every mechanism this bridge relies on — ISO-TP over CAN, the `0x710`/`0x720` IDs, `EFI_CAN_SERIAL` — already exists in rusEFI firmware today (see [`CAN_TUNING.md`](../../rusefi/CAN_TUNING.md) §2). All new work is confined to AlphaDash (new firmware) and AlphaTune (UX/docs polish on existing code). §3 below is explicitly a *verification* checklist against existing rusEFI configuration, not a to-do list of rusEFI changes — if any item there turns out to be unmet on a given board, that is logged as a blocker to raise with the rusEFI project, not something this plan or its implementers touch directly.

**Key design decision (per product direction): PC Connection Mode is exclusive, not a background feature.** When activated, AlphaDash stops being a dash — it stops parsing gauge broadcasts, stops rendering gauge screens, stops sending its heartbeat and bench-test traffic — and becomes purely a CAN⇄WiFi transceiver until the user explicitly exits the mode. This is a deliberate simplification: it removes any need for CAN-ID dispatch/coexistence logic or shared-resource contention between "dash" and "tuning" traffic, and frees up CPU/timing headroom on the ESP32 for the ISO-TP flow-control timing constraints.

**Rebranding while we're in there: `uaDASH-X` → `AlphaDash`.** The product has been renamed AlphaDash, but the repo folder on disk (and its internal directory layout — `firmware/`, `firmware_waveshare_480x480/`, `squareline_prj/`, `connector_adapter/`, etc.) stays exactly as-is; **do not rename folders/paths as part of this work.** What *should* change opportunistically, in any file this plan already has us touching (new files use the name outright; existing files get updated only where the diff naturally passes through them — this is not a standalone repo-wide rename sweep): user-facing strings and identifiers that currently say "uaDASH"/"UADASH"/"ua_dash" — e.g. the SoftAP SSID (§4.3 already uses `AlphaDash-XXXX`), any on-screen product/splash text in the SquareLine UI, comments/log strings in files we're editing for PC Connection Mode, and this doc's own new source comments. Leave untouched files, the repo name, and unrelated existing code as they are; a full rename of every remaining `uaDASH` reference in files this feature doesn't otherwise touch is out of scope here.

## 2. Component summary

| Component | Current state | Work needed |
|---|---|---|
| **rusEFI ECU** | Already implements ISO-TP tuning over CAN (`firmware/controllers/can/isotp/isotp.cpp`, `firmware/console/binary/ts_can_channel.cpp`, feature flag `EFI_CAN_SERIAL`) | **None — no code changes.** Verification/config check only (§3) |
| **AlphaDash** | Pure CAN broadcast consumer today (`firmware/twai_lib.{h,cpp}`, `firmware/updaters.cpp`); zero WiFi/networking code anywhere in the repo | New ISO-TP module, new WiFi AP/TCP module, new exclusive "PC Connection Mode" state machine + UI screen |
| **AlphaTune** (`libretune-core`/`libretune-app`) | Already has a generic `TcpChannel` transport (`crates/libretune-core/src/protocol/stream.rs`, `connection.rs`), selectable in `ConnectionDialog.tsx` as "TCP / WiFi (Sim)", default `127.0.0.1:29001` | No protocol changes; UX/defaults/docs polish only |

## 3. rusEFI-side prerequisites (verification only — no rusEFI code changes)

Nothing here is implementation work. This is a checklist to *verify* against whatever ECU firmware/board the AlphaDash unit is paired with, using rusEFI's existing, unmodified ISO-TP support:

1. Confirm `EFI_CAN_SERIAL` is enabled for the target board (`grep EFI_CAN_SERIAL firmware/config/boards/<board>/prepend.txt` or `board.mk`). Per rusEFI's `CLAUDE.md` module-flag convention, this must be declared in `prepend.txt`, not `board.mk`/`efifeatures.h` — if it's missing, that's a rusEFI-repo change (out of scope here, but worth flagging back to that project).
2. Agree on the CAN identifiers AlphaDash's ISO-TP layer will target: standard 11-bit `CAN_ECU_SERIAL_RX_ID = 0x710` (host→ECU) / `CAN_ECU_SERIAL_TX_ID = 0x720` (ECU→host) by default. Small-CAN boards use 29-bit extended IDs instead (`0x300100`/`0x300102` per `CAN_TUNING.md`) — AlphaDash's ISO-TP config should be a compile-time or NVS-stored option, not hardcoded, so the same firmware supports both families.
3. Confirm CAN bitrate matches AlphaDash's existing bus configuration (500 kbit, `CAN_BAUDRATE` in `firmware/twai_lib.h`) — rusEFI's ISO-TP stack runs over the same physical bus AlphaDash already listens on for gauge broadcasts, so no bitrate change is expected.

## 4. AlphaDash firmware plan

This is the bulk of the implementation work. Designed around PC Connection Mode as an **exclusive mode** with a clean state machine:

```
        [confirm]                                    [exit / TCP-drop
DASH_MODE ────────► ENTERING_PC_MODE ──► PC_BRIDGE_MODE ────timeout] ──► EXITING_PC_MODE ──► DASH_MODE
   ▲                                                                                              │
   └──────────────────────────────────────────────────────────────────────────────────────────────┘
```

### 4.1 Activation & deactivation

- **Entry point**: a button on the existing settings UI (`ui_settingsScreen`, alongside the existing bench-test/engine-config controls in `firmware/updaters.cpp` / `firmware/events.cpp`), e.g. "Enter PC Connection Mode". Because entering the mode stops live gauges while the vehicle may be running, gate it behind a confirmation dialog — reuse the existing SquareLine confirmation-dialog pattern already used for bench-test/start-stop actions.
- **On entry** (`ENTERING_PC_MODE`):
  1. Stop `TaskCANReceiver`'s gauge-broadcast parsing path (the `0x201/0x203/0x204/0x207` decode in `firmware/updaters.cpp`).
  2. Stop the heartbeat task's periodic `DASH_ALIVE` CAN TX (`TaskHeartbeat` in `firmware/updaters.cpp`).
  3. Stop LVGL redraw of gauge/bench/settings screens; switch to a new minimal static "PC Connection Mode" status screen.
  4. Start the WiFi SoftAP + TCP server (§4.3) and the ISO-TP bridge task (§4.4).
  5. Transition to `PC_BRIDGE_MODE`.
- **On exit** (`EXITING_PC_MODE`, triggered by an explicit "Exit" button, or a TCP client disconnect + idle timeout):
  1. Stop and tear down the TCP server and WiFi AP.
  2. Stop the ISO-TP bridge task, flush any in-flight framing state.
  3. Resume `TaskCANReceiver` gauge parsing and `TaskHeartbeat`.
  4. Restore normal gauge/dash screens.
  5. Transition back to `DASH_MODE`.

  Entry/exit must be symmetric and idempotent — a crash or forced reset mid-bridge-session should not leave the device stuck unable to resume normal dash operation (e.g. force `DASH_MODE` on boot; PC Connection Mode is never persisted across a reboot).

- **Safety/UX note**: since gauges become unavailable to the driver while active, consider restricting entry to key-on/engine-off conditions (if AlphaDash can infer engine state from its last-known RPM broadcast before entering), or at minimum making the confirmation dialog explicit that gauges will go dark. This is a product decision to confirm before implementation, not something this plan presumes.

### 4.2 ISO-TP transport module (new)

New files, e.g. `firmware/isotp_lib.h` / `firmware/isotp_lib.cpp`, implementing ISO 15765-2 framing directly from the public specification — **not** ported from rusEFI's `isotp.cpp`. This is a deliberate licensing choice (and reinforces the "no rusEFI code changes/copying" constraint from §1): rusEFI has no root `LICENSE` file in this workspace (ambiguous/likely restrictive), while AlphaDash is MIT-licensed. ISO-TP's single-frame/first-frame/consecutive-frame/flow-control framing is simple and well-documented enough (roughly 150–300 lines) to implement fresh without needing to reference rusEFI's implementation.

Responsibilities:
- **TX (fragmentation)**: given an arbitrary-length byte buffer (a TunerStudio protocol message from the TCP client), split it into CAN frames per ISO-TP rules (single frame if ≤7 bytes, else first-frame + consecutive-frames honoring the peer's flow-control block-size/separation-time), transmit via the existing `ESP32S3_TWAI` wrapper (`firmware/twai_lib.h`).
- **RX (reassembly)**: given incoming CAN frames on the configured RX ID, reassemble multi-frame ISO-TP messages, send flow-control frames as required, and hand a complete byte buffer to the bridge task.
- Configurable target IDs (standard vs. extended, per §3) and timeouts per the ISO-TP spec (N_As, N_Bs, N_Cr).

### 4.3 WiFi SoftAP + TCP server module (new)

New files, e.g. `firmware/pc_bridge_wifi.h` / `firmware/pc_bridge_wifi.cpp`, using Arduino-ESP32's built-in `WiFi.h`/`WiFiServer` (already bundled in the Arduino-ESP32 core v3.2.1 that AlphaDash's Arduino build uses — no new IDF component or dependency needed, unlike the rest of the firmware which currently has zero networking code).

- **SoftAP**: SSID derived from the ESP32's chip ID (e.g. `AlphaDash-XXXX`), WPA2 password stored in NVS via the existing `Preferences` usage pattern already established in `firmware/updaters.cpp` for warning thresholds (configurable from the settings screen, with a sane default). Default AP gateway IP `192.168.4.1` (ESP32 SoftAP default).
- **TCP server**: single-client `WiFiServer` listening on **port 29001** — chosen specifically to match AlphaTune's existing default TCP port (`crates/libretune-core/src/protocol/connection.rs`), so the out-of-box experience for a user is: connect laptop to the `AlphaDash-XXXX` WiFi network, open AlphaTune, choose "TCP / WiFi", enter host `192.168.4.1` (port already defaults correctly), connect.
- Started only on entering PC Connection Mode; fully torn down on exit (§4.1).

### 4.4 Bridge task (new)

A new FreeRTOS task, e.g. `TaskPcBridge`, created only while `PC_BRIDGE_MODE` is active. Since gauge/heartbeat/bench-test traffic is fully suspended for the duration (§4.1), this task can claim generous CPU/priority — there's no steady-state coexistence budget to protect, which meaningfully de-risks meeting ISO-TP's flow-control timing (N_Cr, etc.) on a platform that's also running LVGL.

Responsibilities:
- TCP client bytes → `isotp_lib` TX (fragment) → CAN TX (via `ESP32S3_TWAI`).
- CAN RX (via `ESP32S3_TWAI`, on the configured RX ID) → `isotp_lib` RX (reassemble) → TCP client bytes.
- Detect TCP client disconnect and drive the exit transition (§4.1) after a short idle timeout, so a dropped laptop connection doesn't strand the device in bridge mode indefinitely.

### 4.5 UI

A new SquareLine Studio screen (`squareline_prj/`, alongside the existing `ui_settingsScreen`/`ui_benchScreen`/`ui_engineConfigScreen`), shown for the duration of `PC_BRIDGE_MODE`:
- SSID and password (for the user to join from their laptop).
- IP address and port (`192.168.4.1:29001` by default).
- Live status: AP up / client connected / bridging active / idle.
- An explicit "Exit PC Connection Mode" control.

## 5. AlphaTune-side plan

Because AlphaDash's bridge exposes the exact same TunerStudio-protocol byte stream that AlphaTune's existing `TcpChannel` already speaks to the rusEFI simulator, **no transport or protocol-layer code changes are expected**. The work here is UX polish, defaults, and documentation:

1. **UI wording**: `crates/libretune-app/src/components/tuner-ui/dialogs/ConnectionDialog.tsx` currently labels the TCP option "TCP / WiFi (Sim)", implying simulator-only. Relabel to something like "TCP / WiFi" now that it's also a real hardware bridge path.
2. **Quick-connect preset (nice-to-have)**: since the default port already matches (`29001`), consider a one-click "AlphaDash WiFi Bridge" preset in the connection dialog that just prefills host `192.168.4.1` — the user still has to join the WiFi network manually.
3. **Discovery (stretch goal, optional)**: `crates/libretune-core/src/protocol/discovery.rs` is currently serial-port-focused only. A UDP broadcast or mDNS responder on the AlphaDash side plus a matching probe here would let AlphaTune auto-find the bridge instead of the user typing the IP. Not required for a working MVP — flag as future work.
4. **Slow-link/timeout behavior**: `is_slow_link()` (`crates/libretune-core/src/protocol/connection.rs`) already treats any `tcp`/`wifi` port name as a slow link, which is directionally correct here, but a CAN-ISO-TP bridge is likely *slower* than the loopback TCP-to-simulator case this logic was built/tuned against (extra hops: TCP → WiFi → ISO-TP fragmentation → 500 kbit CAN, and back). Before shipping, re-validate polling cadence and command timeouts against real hardware — don't assume the existing "slow link" thresholds are conservative enough.
5. **Docs**: `docs/src/getting-started/connecting.md` is currently written entirely for serial/USB; add a section covering the AlphaDash WiFi bridge (join WiFi network, enter host/port, connect). `docs/src/technical/ecu-protocol.md`'s "Transport Layer" section is stale — it doesn't mention the TCP channel at all today; update it to cover both TCP-to-simulator and TCP-to-WiFi-bridge cases.

## 6. Phased milestones

1. **AlphaDash ISO-TP library**, standalone-testable against a CAN sniffer / known-good rusEFI PCAN or console connection, without any WiFi or mode-switch integration yet.
2. **WiFi AP + TCP server skeleton**, standalone-testable with `netcat`/`telnet` (raw echo, no ISO-TP yet) — validates AP setup, client connect/disconnect handling, port choice.
3. **PC Connection Mode state machine**: wire up clean entry/exit between normal dash mode and bridge mode (§4.1), before hooking in real ISO-TP traffic — validates the mode switch itself is reliable (gauges stop/resume correctly, no crashes on rapid enter/exit).
4. **Full bridge integration**: connect the ISO-TP library and WiFi/TCP server through `TaskPcBridge`, targeting a real rusEFI ECU.
5. **UI**: the PC Connection Mode screen, confirmation dialog, and exit control.
6. **AlphaTune UX/docs polish** (§5).
7. **End-to-end hardware validation** (§7).

## 7. End-to-end test plan

Real hardware is required throughout — the rusEFI PC simulator has no real CAN bus, so this path can't be validated against it. Needed: a rusEFI-powered ECU or bench board, an AlphaDash unit, and a laptop running AlphaTune.

1. **ISO-TP correctness**: compare AlphaDash's ISO-TP framing against a known-good baseline (e.g. a PCAN-USB + rusEFI console connection sniffed in parallel) to confirm frame-level correctness before trusting it end-to-end.
2. **WiFi/TCP standalone**: confirm AP join + raw TCP echo works reliably (signal range, reconnect behavior) independent of ISO-TP.
3. **Full-stack connect**: AlphaTune connects, completes handshake, reads ECU signature.
4. **Live data**: read a live table (e.g. VE table) and confirm values match a simultaneous direct (USB) connection.
5. **Write + burn**: modify a value, burn to flash, confirm persistence.
6. **Mode-switch check**: confirm entering PC Connection Mode cleanly stops gauge rendering/heartbeat, and exiting (both via UI button and via TCP-drop timeout) cleanly restores normal dash operation with no leaked tasks/handles.
7. **Stress test**: a large burn (full tune write) over the WiFi/CAN path, watching for ISO-TP flow-control timeouts under sustained load.
8. **Recovery test**: forcibly disconnect the laptop mid-session (WiFi out of range, AlphaTune killed) and confirm AlphaDash's idle timeout correctly returns it to normal dash mode.

## 8. Risks & open questions

- **Driving-while-tuning safety/UX**: entering PC Connection Mode blanks the driver's gauges. Recommend restricting entry to key-on/engine-off, or at least making this unambiguous in the confirmation dialog — needs a product decision before implementation.
- **Bus isolation**: PC Connection Mode's exclusivity removes the need for CAN-ID dispatch, but tuning traffic still shares the physical bus with any *other* CAN nodes in the vehicle (not just AlphaDash's own broadcast traffic). If the target board has a second CAN bus, consider whether isolating tuning traffic there is worth recommending — out of scope to decide here, but worth flagging.
- **Single vs. multi TCP client**: this plan assumes exactly one TCP client at a time (matches real-world usage — one laptop, one tuner). Confirm this is an acceptable constraint rather than a limitation to design around.
- **Licensing**: reiterating §4.2 — implement ISO-TP fresh from the ISO 15765-2 spec; do not port/copy rusEFI's `isotp.cpp`, since rusEFI's licensing in this workspace is unresolved (no root `LICENSE` file) and AlphaDash is MIT.
- **`EFI_CAN_SERIAL` availability**: if the target rusEFI board doesn't have this flag enabled, that's a prerequisite gap to raise with the rusEFI project — **not** something this plan or its implementers fix by editing the rusEFI repo (§1 hard constraint).

## 9. Critical files referenced

- rusEFI (read-only reference — no changes made here): [`CAN_TUNING.md`](../../rusefi/CAN_TUNING.md), `firmware/controllers/can/isotp/isotp.cpp`, `firmware/console/binary/ts_can_channel.cpp`
- AlphaDash (repo folder `uaDASH-X`): `firmware/twai_lib.h/.cpp`, `firmware/updaters.cpp`, `firmware/can_common.h`, `firmware/firmware.ino`, `firmware/mutex.h/.cpp`, `squareline_prj/`
- AlphaTune: `crates/libretune-core/src/protocol/stream.rs`, `crates/libretune-core/src/protocol/connection.rs`, `crates/libretune-core/src/protocol/discovery.rs`, `crates/libretune-app/src-tauri/src/commands/connect_to_ecu.rs`, `crates/libretune-app/src/components/tuner-ui/dialogs/ConnectionDialog.tsx`, `docs/architecture.md`, `docs/src/getting-started/connecting.md`, `docs/src/technical/ecu-protocol.md`
