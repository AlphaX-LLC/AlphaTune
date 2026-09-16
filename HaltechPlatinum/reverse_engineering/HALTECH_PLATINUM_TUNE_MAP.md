# Haltech Platinum (BKTheta) Tune Map Layout

**Derived from Haltech `ECU Manager 1.14` (`ECUManager.exe`)**  
**Platform:** Haltech Platinum Pro — product `MPC_Type_2` (5), variant `BKTheta` (21)  
**Firmware versions covered:** 1.11, 1.12, 1.13

Companion to [`HALTECH_PLATINUM_SERIAL_PROTOCOL.md`](./HALTECH_PLATINUM_SERIAL_PROTOCOL.md).
That document covers *how to talk to* the ECU; this one covers *what the bytes mean*.

> Independent interoperability data derived by decompilation. Not affiliated with
> or endorsed by Haltech. See the repository `THIRD_PARTY_NOTICES.md`.

---

## 1. The calibration image

The tune is a **single flat 65 536-byte (64 KiB) EEPROM image**, read and written
in ≤64-byte blocks over the wire (commands `0x03` / `0x04`). Every parameter is
simply an offset into that image, so the entire map below is expressed as
`name → (address, size, type, scaling)`.

Addresses are **byte offsets into the 64 KiB image** and are identical to the
addresses used in `0x03`/`0x04`/`0x34` frames, so the map can be used directly
against the protocol driver.

### 1.1 Header (offsets 0–95)

| Field | Address | Size | Type |
| :--- | ---: | ---: | :--- |
| HEADER_FILE_HEADER | 0 | 10 | AsciiStringSetting |
| HEADER_FILE_VERSION | 10 | 8 | AsciiStringSetting |
| HEADER_CHANGES_COUNTER | 18 | 4 | NumberMapSetting |
| HEADER_BUG_FIX_VERSION | 22 | 1 | NumberMapSetting |
| HEADER_BUILD_TYPE | 23 | 1 | NumberMapSetting |
| HEADER_BLANK_SPACE | 24 | 8 | ListSetting |
| HEADER_MD5 | 64 | 32 | AsciiStringSetting |

* `HEADER_FILE_HEADER` (10 bytes) and `HEADER_FILE_VERSION` (8 bytes) are ASCII tags.
* `HEADER_CHANGES_COUNTER` (u32 at 18) is the counter the ECU reports via
  `0x0C 05` — see the protocol spec §6.4.
* `HEADER_MD5` (32 bytes at 64) is the image identity hash.

---

## 2. How the map is defined

Haltech does not ship a text/INI definition file for this platform. The map is a
**code-generated tree of `SettingObject`s**, declared per firmware version in
classes such as `EType2_01_13_Settings` (`com.Haltech.ECUManager.Core.ECUMap.Versioning`).

Each node carries:

* an **`Offset`**, which is **relative to its parent** — only the root groups hold
  absolute addresses;
* a `Name`;
* a `Settings` collection of leaf parameters.

Therefore:

```
absolute_address(setting) = setting.Offset + Σ (parent.Offset for every ancestor)
```

For example `LimpMode` has `Offset = 56576` and its child `OIL_TEMP_ENABLED` has
`Offset = 54`, giving absolute address **56630**.

Parameter types seen in the tree:

| Type | Count | Meaning |
| :--- | ---: | :--- |
| `NumberMapSetting` | 1560 |
| `OptionMapSetting` | 908 |
| `ListSetting` | 417 |
| `MapDataAdapter` | 162 |
| `AsciiStringSetting` | 4 |
| `VirtualSetting` | 1 |
| `OptionListSetting` | 1 |
| `BitsSetting` | 1 |

* `NumberMapSetting` — a signed/unsigned integer scaled by a `UnitType`.
* `OptionMapSetting` — an enumeration, optionally packed into bit fields
  (`BitStart`/`BitEnd`).
* `BitsSetting` — raw bit flags.
* `ListSetting` — an array (used for table axes).
* `MapDataAdapter` — a **table**: the 2D/3D fuel/ignition-style maps.
* `AsciiStringSetting` — text stored in the image.
* `VirtualSetting` — computed/derived, not stored.

---

## 3. Tables

A table is not a single field: it is a small group of parameters sharing a
namespace. For `Tables.BaseFuel` (the main VE/fuel map):

| Field | Address | Size | Type |
| :--- | ---: | ---: | :--- |
| TABLE_AXIS_X_LENGTH | 4096 | 1 | NumberMapSetting |
| TABLE_AXIS_Y_LENGTH | 4097 | 1 | NumberMapSetting |
| TABLE_DATASRC_X | 4098 | 2 | NumberMapSetting |
| TABLE_DATASRC_Y | 4100 | 2 | NumberMapSetting |
| TABLE_AXIS_ENABLED_X | 4102 | 1 | OptionMapSetting |
| TABLE_AXIS_ENABLED_Y | 4103 | 1 | OptionMapSetting |
| TABLE_AXIS_X | 4104 | 64 | ListSetting |
| TABLE_AXIS_Y | 4168 | 64 | ListSetting |
| TABLE_DATA | 4232 | 2048 | MapDataAdapter |

So a table is fully self-describing:

```
row_count       = u8  at TABLE_AXIS_Y_LENGTH          (1..32)
col_count       = u8  at TABLE_AXIS_X_LENGTH          (1..32)
row_axis_source = i16 at TABLE_DATASRC_Y   (ChannelType driving the rows)
col_axis_source = i16 at TABLE_DATASRC_X   (ChannelType driving the columns)
row_breakpoints = row_count × 2-byte values at TABLE_AXIS_Y
col_breakpoints = col_count × 2-byte values at TABLE_AXIS_X
cells           = row_count × col_count × 2-byte values at TABLE_DATA
```

`TABLE_AXIS_X`/`TABLE_AXIS_Y` are laid out with the full 32 slots reserved
(64 bytes each) regardless of the active length, which is why `TABLE_DATA` always
begins 64 bytes after the start of `TABLE_AXIS_Y`.

`TABLE_DATASRC_X|Y` hold a **`ChannelType` ID** (see
`HALTECH_PLATINUM_SERIAL_PROTOCOL.md` §6.6). For example `384` = `RPM` and
`385` = `Load`, and those same IDs are what you pass to the `0x0B` realtime
request — so the axis channels can be polled live for AutoTune-style workflows.

### 3.1 All 162 tables (firmware 1.13)

`MapIndex` is the index used by the `0x06` data-page request. Sizes are in bytes.

| Page | Name | Address | Rows×Cols | Elem | Bytes |
| ---: | :--- | ---: | :--- | ---: | ---: |
| 0 | BaseFuel | 4232 | 32×32 | 2 | 2048 |
| 1 | BaseIgnition | 6416 | 32×32 | 2 | 2048 |
| 4 | TargetAFR | 50782 | 16×16 | 2 | 512 |
| 5 | InjectorDeadTime | 8658 | 1×8 | 2 | 16 |
| 6 | InjectorFlowRate | 8716 | 1×16 | 2 | 32 |
| 7 | FuelFiringAngle | 8790 | 1×16 | 2 | 32 |
| 8 | FuelPrimePulse | 8864 | 1×16 | 2 | 32 |
| 9 | FuelCrankingInjectionTime | 8940 | 16×2 | 2 | 64 |
| 10 | FuelPostStartEnrichment | 9056 | 6×16 | 2 | 192 |
| 11 | FuelCoolantTempCorrection | 9320 | 16×16 | 2 | 512 |
| 12 | FuelAirTempCorrection | 9904 | 16×16 | 2 | 512 |
| 13 | ZeroThrottleFuel | 10488 | 16×16 | 2 | 512 |
| 15 | FuelBarometricCorrection | 40082 | 1×16 | 2 | 32 |
| 16 | FuelMAPCorrectiononTPS | 11072 | 16×16 | 2 | 512 |
| 17 | MAFLimit | 11626 | 1×16 | 2 | 32 |
| 18 | AsynchronousThrottlePump | 11698 | 8×8 | 2 | 128 |
| 19 | SynchronousThrottlePump | 11866 | 8×8 | 2 | 128 |
| 20 | Injector1FuelTrim | 12034 | 8×8 | 2 | 128 |
| 21 | Injector2FuelTrim | 12202 | 8×8 | 2 | 128 |
| 22 | Injector3FuelTrim | 12370 | 8×8 | 2 | 128 |
| 23 | Injector4FuelTrim | 12538 | 8×8 | 2 | 128 |
| 24 | Injector5FuelTrim | 12706 | 8×8 | 2 | 128 |
| 25 | Injector6FuelTrim | 12874 | 8×8 | 2 | 128 |
| 32 | IgnitionDwellTime | 13042 | 8×8 | 2 | 128 |
| 33 | CrankIgnitionTiming | 13214 | 2×16 | 2 | 64 |
| 34 | IgnPostStartTimingOffset | 13350 | 16×16 | 2 | 512 |
| 35 | IgnitionCoolantTempCorrection | 13934 | 16×16 | 2 | 512 |
| 36 | IgnitionAirTempCorrection | 14518 | 16×16 | 2 | 512 |
| 37 | ZeroThrottleIgnitionTiming | 15102 | 16×16 | 2 | 512 |
| 38 | Ignition1TimingTrim | 15654 | 8×8 | 2 | 128 |
| 39 | Ignition2TimingTrim | 15822 | 8×8 | 2 | 128 |
| 40 | Ignition3TimingTrim | 15990 | 8×8 | 2 | 128 |
| 41 | Ignition4TimingTrim | 16158 | 8×8 | 2 | 128 |
| 42 | Ignition5TimingTrim | 16326 | 8×8 | 2 | 128 |
| 43 | Ignition6TimingTrim | 16494 | 8×8 | 2 | 128 |
| 50 | IntakeCamTargetAngle | 16726 | 24×24 | 2 | 1152 |
| 51 | ExhaustCamTargetAngle | 17982 | 24×24 | 2 | 1152 |
| 52 | DecelCutRPM | 19174 | 8×8 | 2 | 128 |
| 53 | TargetBoost | 19342 | 8×8 | 2 | 128 |
| 54 | BoostControlOutputStartPoint | 19510 | 8×8 | 2 | 128 |
| 55 | OpenLoopBoostControl | 40186 | 16×16 | 2 | 512 |
| 56 | IdleControlTargetRPM | 19832 | 1×8 | 2 | 16 |
| 57 | IdleControlOutputStartPoint | 19888 | 8×8 | 2 | 128 |
| 58 | KnockThreshold | 20056 | 8×8 | 2 | 128 |
| 59 | TransientThrottleAccelIgnAdjustment | 20224 | 8×8 | 2 | 128 |
| 61 | TransientThrottlePercentageEnrich | 20378 | 1×8 | 2 | 16 |
| 62 | TransientThrottleDisEnrichSensitivity | 20434 | 8×8 | 2 | 128 |
| 63 | TransientThrottleEnrichDecayRate | 20582 | 1×5 | 2 | 10 |
| 64 | TransientThrottleDisEnrichDecayRate | 20612 | 1×5 | 2 | 10 |
| 65 | TransientThrottleAccelIgnDecayRate | 20642 | 1×5 | 2 | 10 |
| 66 | TransientThrottleAccelCoolantCorr | 20678 | 1×8 | 2 | 16 |
| 67 | TriggerVoltageThreshold | 20736 | 1×16 | 2 | 32 |
| 68 | HomeVoltageThreshold | 20810 | 1×16 | 2 | 32 |
| 70 | IgnitionTimingSplit | 21146 | 32×32 | 2 | 2048 |
| 71 | InjectorDeadTime_2 | 23220 | 1×8 | 2 | 16 |
| 72 | InjectorFlowRate_2 | 23278 | 1×16 | 2 | 32 |
| 73 | FuelFiringAngle_2 | 23352 | 1×16 | 2 | 32 |
| 74 | InjectorDeadTime_3 | 23410 | 1×8 | 2 | 16 |
| 75 | InjectorFlowRate_3 | 23468 | 1×16 | 2 | 32 |
| 76 | FuelFiringAngle_3 | 23542 | 1×16 | 2 | 32 |
| 77 | InjectorDeadTime_4 | 23600 | 1×8 | 2 | 16 |
| 78 | InjectorFlowRate_4 | 23658 | 1×16 | 2 | 32 |
| 79 | FuelFiringAngle_4 | 23732 | 1×16 | 2 | 32 |
| 83 | IdleControlPostStartOffset | 23930 | 8×8 | 2 | 128 |
| 84 | IdleControlMinimumOutput | 24084 | 1×8 | 2 | 16 |
| 86 | FlatShiftIgnDecay | 19678 | 8×8 | 2 | 128 |
| 92 | GenericDutyOutput | 24246 | 16×16 | 2 | 512 |
| 110 | MAFCorrectionTable | 25608 | 1×8 | 2 | 16 |
| 133 | DecelCutDelay | 26736 | 1×4 | 2 | 8 |
| 158 | LaunchControlIgnRetard | 39528 | 16×16 | 2 | 512 |
| 159 | LaunchControlFuelEnrich | 38944 | 16×16 | 2 | 512 |
| 160 | TriggerAngleOffset | 27178 | 1×16 | 2 | 32 |
| 161 | IdleControlAirConRpmOffset | 27236 | 1×8 | 2 | 16 |
| 162 | IdleControlAirConStartPointOffset | 27278 | 1×8 | 2 | 16 |
| 163 | IdleControlPowerSteeringRpmOffset | 27320 | 1×8 | 2 | 16 |
| 164 | IdleControlPowerSteeringStartPointOffset | 27362 | 1×8 | 2 | 16 |
| 165 | IdleControlOpenLoopIgnCorrection | 27410 | 4×8 | 2 | 64 |
| 166 | O2ControlTargetVoltage | 27500 | 1×8 | 2 | 16 |
| 167 | O2ControlSampleRate | 38584 | 4×8 | 2 | 64 |
| 168 | O2ControlSensorWarmUpTime | 27584 | 1×8 | 2 | 16 |
| 169 | VTECFuelBase | 27736 | 32×32 | 2 | 2048 |
| 170 | VTECIgnitionBase | 29920 | 32×32 | 2 | 2048 |
| 171 | GenericFuelCorrection1 | 32584 | 16×16 | 2 | 512 |
| 172 | GenericFuelCorrection2 | 33168 | 16×16 | 2 | 512 |
| 173 | GenericIgnCorrection1 | 33752 | 16×16 | 2 | 512 |
| 174 | GenericIgnCorrection2 | 34336 | 16×16 | 2 | 512 |
| 175 | FuelOverallTrim | 34888 | 8×8 | 2 | 128 |
| 176 | IgnOverallTrim | 35056 | 8×8 | 2 | 128 |
| 177 | RevLimit | 35224 | 8×8 | 2 | 128 |
| 178 | IgnitionGearCorrection | 35378 | 1×8 | 2 | 16 |
| 179 | FuelGearCorrection | 35420 | 1×8 | 2 | 16 |
| 180 | BoostAirTempCorrection | 35478 | 1×16 | 2 | 32 |
| 181 | BoostCoolantTempCorrection | 35552 | 1×16 | 2 | 32 |
| 182 | BoostGearCorrection | 35610 | 1×8 | 2 | 16 |
| 183 | BoostTPSCorrection | 35652 | 1×8 | 2 | 16 |
| 184 | BoostGenericCorrection | 35708 | 8×8 | 2 | 128 |
| 185 | GenericDutyOutput2 | 35908 | 16×16 | 2 | 512 |
| 186 | BoostAirTempDutyCorrection | 36462 | 1×16 | 2 | 32 |
| 187 | BoostCoolantTempDutyCorrection | 36536 | 1×16 | 2 | 32 |
| 188 | BoostGearDutyCorrection | 36594 | 1×8 | 2 | 16 |
| 189 | BoostTPSDutyCorrection | 36636 | 1×8 | 2 | 16 |
| 190 | BoostGenericDutyCorrection | 36692 | 8×8 | 2 | 128 |
| 191 | ACFOnCAMControl | 36924 | 24×24 | 2 | 1152 |
| 192 | TorqueReductionDelayTime | 38102 | 1×8 | 2 | 16 |
| 193 | TorqueReductionCutTime | 38144 | 1×8 | 2 | 16 |
| 194 | GenericFrequencyOutput | 27542 | 1×8 | 2 | 16 |
| 195 | WastegateControlTargetPressure | 38368 | 8×8 | 2 | 128 |
| 196 | O2HeaterDuty | 38520 | 4×4 | 2 | 32 |
| 197 | Thermofan1Duty | 38672 | 4×4 | 2 | 32 |
| 198 | BoostControl_P | 38728 | 4×4 | 2 | 32 |
| 199 | BoostControl_I | 38784 | 4×4 | 2 | 32 |
| 200 | BoostControl_D | 38840 | 4×4 | 2 | 32 |
| 201 | IdleControl_P | 31992 | 4×4 | 2 | 32 |
| 202 | IdleControl_I | 32048 | 4×4 | 2 | 32 |
| 203 | IdleControl_D | 32104 | 4×4 | 2 | 32 |
| 204 | O2Control_P | 32160 | 4×4 | 2 | 32 |
| 205 | O2Control_I | 32216 | 4×4 | 2 | 32 |
| 206 | TorqueReductionShift_1_2 | 40738 | 8×8 | 2 | 128 |
| 207 | TorqueReductionShift_2_3 | 40906 | 8×8 | 2 | 128 |
| 208 | TorqueReductionShift_3_4 | 41074 | 8×8 | 2 | 128 |
| 209 | TorqueReductionShift_4_5 | 41242 | 8×8 | 2 | 128 |
| 210 | TorqueReductionShift_5_6 | 41410 | 8×8 | 2 | 128 |
| 211 | TorqueReductionIgnRetardCorrection | 41578 | 8×8 | 2 | 128 |
| 212 | O2ControlOscillationHysteresis | 41732 | 1×8 | 2 | 16 |
| 213 | SpeedLimiterCut | 41788 | 8×8 | 2 | 128 |
| 214 | SpeedLimiter_P | 41940 | 4×4 | 2 | 32 |
| 215 | SpeedLimiterTarget | 42012 | 8×8 | 2 | 128 |
| 216 | CAMControlIntake_P | 42180 | 8×8 | 2 | 128 |
| 217 | CAMControlIntake_I | 42348 | 8×8 | 2 | 128 |
| 218 | CAMControlIntake_D | 42516 | 8×8 | 2 | 128 |
| 219 | CAMControlExhaust_P | 42684 | 8×8 | 2 | 128 |
| 220 | CAMControlExhaust_I | 42852 | 8×8 | 2 | 128 |
| 221 | CAMControlExhaust_D | 43020 | 8×8 | 2 | 128 |
| 224 | Thermofan1IdleOffset | 44678 | 1×8 | 2 | 16 |
| 225 | Thermofan1IdleStartPointOffset | 44720 | 1×8 | 2 | 16 |
| 226 | Thermofan2IdleOffset | 44762 | 1×8 | 2 | 16 |
| 227 | Thermofan2IdleStartPointOffset | 44804 | 1×8 | 2 | 16 |
| 228 | GenericDutyIdleOffset | 44844 | 4×4 | 2 | 32 |
| 229 | OscillationFuelStep | 44916 | 8×8 | 2 | 128 |
| 230 | RevLimitFuelCorrection | 43188 | 8×8 | 2 | 128 |
| 231 | RevLimitIgnitionCorrection | 43356 | 8×8 | 2 | 128 |
| 232 | IgnitionAdvanceAttackRate | 45736 | 8×8 | 2 | 128 |
| 233 | IgnitionAdvanceDecayRate | 45904 | 8×8 | 2 | 128 |
| 234 | WastegateControl_P | 45232 | 8×8 | 2 | 128 |
| 235 | WastegateControl_I | 45400 | 8×8 | 2 | 128 |
| 236 | WastegateControl_D | 45568 | 8×8 | 2 | 128 |
| 237 | FuelCompositionOverallFuelCorrection | 46590 | 16×16 | 2 | 512 |
| 238 | FuelCompositionOverallFuelCorrectionModifier | 47144 | 1×16 | 2 | 32 |
| 239 | FuelCompositionOverallIgnitionCorrection | 47758 | 16×16 | 2 | 512 |
| 240 | FuelCompositionOverallIgnitionCorrectionModifier | 48312 | 1×16 | 2 | 32 |
| 241 | FuelCompositionBoostTargetCorrection | 48896 | 1×16 | 2 | 32 |
| 242 | FuelCompositionBoostDutyCorrection | 48970 | 1×16 | 2 | 32 |
| 243 | OverBoostCut | 49044 | 1×16 | 2 | 32 |
| 244 | SpeedLimiterIgnitionTrim | 49158 | 8×8 | 2 | 128 |
| 246 | BoostControlClosedLoopDelay | 49396 | 1×8 | 2 | 16 |
| 248 | RecirculationValveOutput | 49494 | 8×8 | 2 | 128 |
| 249 | EvapActiveO2Duty | 49662 | 8×8 | 2 | 128 |
| 250 | EvapTPSCorrection | 49816 | 1×8 | 2 | 16 |
| 251 | EvapCoolantCorrection | 49858 | 1×8 | 2 | 16 |
| 252 | EvapFuelTankPressureCorrection | 49900 | 1×8 | 2 | 16 |
| 254 | EvapInactiveO2Duty | 49998 | 8×8 | 2 | 128 |
| 255 | TransmissionEstimatedTorque | 50198 | 16×16 | 2 | 512 |

102 of the 162 tables are true 2-D tables; the remainder are 1×N lookup curves
(which use the same row/column machinery with `row_count == 1`).

---

## 4. Parameter groups

The 1.13 map is organised into 80 top-level groups:

`ACF`, `ActiveCentreDiff`, `AirCon`, `AlternatorControl`, `AnalogueInputs`, `AnalogueOutputs`, `AntiLagLaunch`, `AntiLagRally`, `AuxFuelPump`, `AxisN`, `BatteryLight`, `BoostControl`, `CAM`, `CAN Hub`, `CANInputs`, `CANOutputs`, `CalibrationDiagnostics`, `Calibrations`, `CruiseControl`, `DataLog`, `Decel`, `Digital`, `DualIntakeRunner`, `EGTBoxes`, `EPIs`, `ETCBoxes`, `Evap`, `FlatShift`, `FuelPumpSwitchControl`, `Gear`, `GearDetectionRpmDrop`, `GearSensor`, `GearSwitch`, `GenericOutput`, `GenericSensors`, `Header`, `HomeInput`, `IOBoxes`, `Idle Control`, `Ignition`, `Injection`, `IntercoolerSpray`, `KnockControl`, `KnockLight`, `LimpMode`, `LongTermFuelTrim`, `MAF`, `Misc`, `NOS`, `O2Control`, `O2Heater`, `OBDII`, `OnboardPressureSensor`, `OverBoostCut`, `PWM`, `PassProtect`, `RevLimiter`, `RotationalIdle`, `S2000CoolantGauge`, `ScrambleBoost`, `SimpleIO`, `SpeedLimiter`, `StepperMotor`, `Switch`, `SwitchedInputs`, `SwitchedOutputFunctions`, `SwitchedOutputs`, `TCA2Boxes`, `Tables`, `TablesUsageConditions`, `Tacho`, `Thermofans`, `TorqueReduction`, `Transient Throttle`, `Trigger`, `TurboSpeed`, `VehicleSpeedInput`, `VehicleSpeedOutput`, `WastegateControl`, `WidebandBoxes`

Summary for firmware 1.13:

| Property | Value |
| :--- | ---: |
| Parameters | 3054 |
| … with an option list | 908 |
| … with a default value | 2470 |
| Tables | 162 |
| Firmware 1.11 parameters | 2973 |
| Firmware 1.12 parameters | 3044 |

Group and parameter names are the vendor's own identifiers (upper-case for
leaf parameters, mixed case for groups), so they map 1:1 onto the labels ECU
Manager displays.

---

## 5. Using the data

The full machine-readable map is written to `vendor/tunemap/tune_map.json`
(vendor-derived, git-ignored). Structure:

```jsonc
{
  "generated_from": ".../ECUManager.exe",
  "variants": {
    "BKTheta_1_13": {
      "ecu_map_type": "...EType2_01_13_ECUMap",
      "count": 3054,
      "entries": [
        {
          "path": "Settings.Tables.BaseFuel.TABLE_DATA",
          "group": "BaseFuel",
          "name": "TABLE_DATA",
          "type": "MapDataAdapter",
          "offset": 136,               // relative to parent
          "abs_address": 4232,         // byte offset into the 64 KiB image
          "size": 2048,
          "min": null, "max": null, "unit": null,
          "bit_start": ..., "bit_end": ..., "out_of_range": ...,
          "options": [ {"value": 0, "label": "Disabled"}, ... ],
          "default": "...",
          "details": { "RowCount": "32", "ColumnCount": "32",
                       "ElementWidthInBytes": "2", "Signed": "True",
                       "MapIndex": "0", "BitMask": "4294967295" }
        }
      ]
    }
  }
}
```

Typical use:

```python
import json
m = json.load(open("vendor/tunemap/tune_map.json"))["variants"]["BKTheta_1_13"]["entries"]
by_path = {e["path"]: e for e in m}

fuel = by_path["Settings.Tables.BaseFuel.TABLE_DATA"]
img  = drv.download_tune()                 # 64 KiB image, see the protocol spec
cells = img[fuel["abs_address"]:fuel["abs_address"] + fuel["size"]]
```

---

## 6. Regenerating / caveats

Regenerate with:

```bash
./tools/tunemap/gen_tune_map.sh
```

Two caveats, both deliberate:

1. **The tree is extracted unfiltered.** ECU Manager applies per-variant
   *filters* (`EType2_Filter_BKTheta_01_13.Settings`) that hide or constrain
   settings which do not apply to a given product. Those filters rely on .NET
   Framework CLR internals that do not exist under Mono, so the extraction tool
   neutralises them (`tools/tunemap/PatchAssembly.cs`) and the result is the
   **superset** of every setting the platform can express. That is the right
   input for a third-party tuner, but it means a handful of parameters may be
   inert on a specific ECU until enabled by the corresponding condition.
2. **Enable/legality conditions are not captured.** The tree also carries
   `EnableOn` / `DisableOn` conditions (e.g. "only when the oil-temp input is
   enabled"). Those are evaluated at runtime and are not serialised here; the
   `details` block gives the raw limits and bit fields instead.

Both are candidates for a follow-up pass; neither blocks reading or writing the
calibration.
