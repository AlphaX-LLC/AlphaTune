//! Apexi Power FC Virtual ECU Definition Generator
//!
//! Generates a standardized LibreTune / TunerStudio compatible EcuDefinition for Apexi Power FC
//! ECUs, synthesizing the 20x20 tables, RPM/Load axis, telemetry output channels, and menus.

use crate::ini::EcuDefinition;
use super::dat_file::PowerFcTune;

/// Generate INI text for a given Power FC vehicle platform
pub fn powerfc_generate_ini(platform: &str, has_trailing: bool) -> String {
    let clean_platform = platform.trim();
    let display_name = if clean_platform.is_empty() {
        "Universal"
    } else {
        clean_platform
    };

    let mut ini = String::with_capacity(4096);

    ini.push_str("; ====================================================================\n");
    ini.push_str("; Apexi Power FC Definition - Synthesized for LibreTune\n");
    ini.push_str("; ====================================================================\n\n");

    ini.push_str("[MegaTune]\n");
    ini.push_str(&format!("   signature = \"PowerFC {}\"\n", display_name));
    ini.push_str("   queryCommand = \"V\"\n");
    ini.push_str(&format!("   versionInfo = \"Apexi Power FC - {}\"\n\n", display_name));

    ini.push_str("[Constants]\n");
    ini.push_str("   endianness = little\n");
    ini.push_str("   nPages = 1\n");
    ini.push_str("   pageSize = 4096\n");
    ini.push_str("   page = 1\n");
    ini.push_str("   ; Axis Breakpoints (20 bins each)\n");
    ini.push_str("   loadBins = array, U16, 0, [20], \"Load / PIM\", 1, 0, 0, 32000, 0\n");
    ini.push_str("   rpmBins = array, U16, 40, [20], \"RPM\", 1, 0, 0, 10000, 0\n\n");

    ini.push_str("   ; 20x20 3D Maps\n");
    ini.push_str("   ignLeading = array, U08, 80, [20x20], \"deg BTDC\", 1.0, 0.0, 0, 60, 0\n");
    ini.push_str("   injMap = array, U08, 480, [20x20], \"%\", 0.78125, 0.0, 0, 250, 1\n");
    ini.push_str("   baseFuel = array, U16, 880, [20x20], \"ms\", 0.004, 0.0, 0.0, 30.0, 3\n");
    if has_trailing {
        ini.push_str("   ignTrailing = array, U08, 1680, [20x20], \"deg BTDC\", 1.0, 0.0, 0, 60, 0\n");
    }

    ini.push_str("\n   ; Scalar limits & Idle Targets\n");
    ini.push_str("   revLimit = scalar, U16, 2080, \"RPM\", 1.0, 0.0, 0, 12000, 0\n");
    ini.push_str("   speedLimit = scalar, U16, 2082, \"km/h\", 1.0, 0.0, 0, 350, 0\n");
    ini.push_str("   idleRpmNormal = scalar, U16, 2084, \"RPM\", 1.0, 0.0, 0, 3000, 0\n");
    ini.push_str("   idleRpmAc = scalar, U16, 2086, \"RPM\", 1.0, 0.0, 0, 3000, 0\n");
    ini.push_str("   idleRpmElec = scalar, U16, 2088, \"RPM\", 1.0, 0.0, 0, 3000, 0\n");
    ini.push_str("   idleFuelCutRecovery = scalar, U16, 2090, \"RPM\", 1.0, 0.0, 0, 3000, 0\n\n");

    ini.push_str("   ; Boost Control\n");
    ini.push_str("   boostTarget1 = scalar, U16, 2092, \"kPa\", 0.1, 0.0, 0, 300, 1\n");
    ini.push_str("   boostDuty1 = scalar, U08, 2094, \"%\", 1.0, 0.0, 0, 100, 0\n");
    ini.push_str("   boostTarget2 = scalar, U16, 2095, \"kPa\", 0.1, 0.0, 0, 300, 1\n");
    ini.push_str("   boostDuty2 = scalar, U08, 2097, \"%\", 1.0, 0.0, 0, 100, 0\n\n");

    ini.push_str("   ; Warning Thresholds\n");
    ini.push_str("   knockWarnLevel = scalar, U16, 2100, \"\", 1.0, 0.0, 0, 200, 0\n");
    ini.push_str("   injWarnDuty = scalar, U08, 2102, \"%\", 1.0, 0.0, 0, 100, 0\n\n");

    ini.push_str("   ; Function Select (Switches)\n");
    ini.push_str("   boostCtrlKit = bits, U08, 2104, [0:0], \"Off\", \"On\"\n");
    ini.push_str("   injWarnEnable = bits, U08, 2105, [0:0], \"Off\", \"On\"\n");
    ini.push_str("   knockWarnEnable = bits, U08, 2106, [0:0], \"Off\", \"On\"\n");
    ini.push_str("   o2FeedbackEnable = bits, U08, 2107, [0:0], \"Off\", \"On\"\n");
    ini.push_str("   idleIgEnable = bits, U08, 2108, [0:0], \"Off\", \"On\"\n\n");

    ini.push_str("   ; Injector Settings & Cylinder Trims\n");
    ini.push_str("   injPriCc = scalar, U16, 2110, \"cc/min\", 1.0, 0.0, 0, 3000, 0\n");
    ini.push_str("   injSecCc = scalar, U16, 2112, \"cc/min\", 1.0, 0.0, 0, 3000, 0\n");
    ini.push_str("   injPriLag = scalar, U16, 2114, \"ms\", 0.004, 0.0, 0.0, 10.0, 3\n");
    ini.push_str("   injSecLag = scalar, U16, 2116, \"ms\", 0.004, 0.0, 0.0, 10.0, 3\n");
    ini.push_str("   injTrim1 = scalar, U16, 2118, \"%\", 0.0030517578125, 0.0, 0, 200, 1\n");
    ini.push_str("   injTrim2 = scalar, U16, 2120, \"%\", 0.0030517578125, 0.0, 0, 200, 1\n");
    ini.push_str("   injTrim3 = scalar, U16, 2122, \"%\", 0.0030517578125, 0.0, 0, 200, 1\n");
    ini.push_str("   injTrim4 = scalar, U16, 2124, \"%\", 0.0030517578125, 0.0, 0, 200, 1\n");
    ini.push_str("   injTrim5 = scalar, U16, 2126, \"%\", 0.0030517578125, 0.0, 0, 200, 1\n");
    ini.push_str("   injTrim6 = scalar, U16, 2128, \"%\", 0.0030517578125, 0.0, 0, 200, 1\n\n");

    ini.push_str("   ; Curves: Cranking Fuel vs CLT\n");
    ini.push_str("   crankingCltBins = array, S08, 2150, [6], \"C\", 1.0, 0.0, -50, 150, 0\n");
    ini.push_str("   crankingFuel = array, U16, 2156, [6], \"ms\", 0.004, 0.0, 0.0, 50.0, 2\n\n");

    ini.push_str("   ; Curves: Water Temp Fuel Correction\n");
    ini.push_str("   cltFuelBins = array, S08, 2170, [6], \"C\", 1.0, 0.0, -50, 150, 0\n");
    ini.push_str("   cltFuelCorr = array, U08, 2176, [6], \"%\", 1.5625, 0.0, 0, 400, 1\n\n");

    ini.push_str("   ; Curves: Air Temp Fuel Correction\n");
    ini.push_str("   iatFuelBins = array, S08, 2186, [3], \"C\", 1.0, 0.0, -50, 150, 0\n");
    ini.push_str("   iatFuelCorr = array, U08, 2192, [3], \"%\", 0.78125, 0.0, 0, 200, 1\n\n");

    ini.push_str("   ; Curves: Injector Dead Time vs Battery Voltage\n");
    ini.push_str("   batVoltageBins = array, U08, 2202, [6], \"V\", 1.0, 0.0, 0, 24, 0\n");
    ini.push_str("   injLagVsBat = array, U16, 2208, [6], \"ms\", 0.004, 0.0, 0.0, 10.0, 3\n\n");

    ini.push_str("   ; Curves: Ignition Dwell vs RPM\n");
    ini.push_str("   dwellRpmBins = array, U16, 2220, [6], \"RPM\", 1.0, 0.0, 0, 12000, 0\n");
    ini.push_str("   ignDwell = array, U08, 2232, [6], \"\", 1.0, 0.0, 0, 255, 0\n");
    if has_trailing {
        ini.push_str("   ignDwellTrailing = array, U08, 2238, [6], \"\", 1.0, 0.0, 0, 255, 0\n");
    }

    ini.push_str("\n   ; Curves: Water Temp Ignition Trim\n");
    ini.push_str("   cltIgnBins = array, S08, 2244, [4], \"C\", 1.0, 0.0, -50, 150, 0\n");
    ini.push_str("   cltIgnTrim = array, S08, 2248, [4], \"deg\", 1.0, 0.0, -30, 30, 0\n\n");

    ini.push_str("   ; Curves: Air Temp Ignition Retard\n");
    ini.push_str("   iatIgnBins = array, S08, 2256, [3], \"C\", 1.0, 0.0, -50, 150, 0\n");
    ini.push_str("   iatIgnTrim = array, S08, 2262, [3], \"deg\", 1.0, 0.0, -30, 30, 0\n\n");

    ini.push_str("   ; Curves: Throttle Pump Tip-in Fuel (Tag 93)\n");
    ini.push_str("   throttlePumpRpm = array, U16, 2270, [5], \"RPM\", 1.0, 0.0, 0, 10000, 0\n");
    ini.push_str("   throttlePumpInj = array, U16, 2280, [5], \"ms\", 0.004, 0.0, 0.0, 50.0, 3\n");
    ini.push_str("   throttlePumpDecay = array, U16, 2290, [5], \"ms\", 0.004, 0.0, 0.0, 50.0, 3\n\n");

    ini.push_str("   ; Curves: dTPS Acceleration Enrichment (Tag 94)\n");
    ini.push_str("   accelDtpsThreshold = array, U16, 2300, [3], \"V/s\", 0.0048828125, 0.0, 0.0, 50.0, 3\n");
    ini.push_str("   accelDtpsAmount = array, U16, 2306, [3], \"ms\", 0.00390625, 0.0, 0.0, 50.0, 3\n\n");

    ini.push_str("   ; Curves: Acceleration Enrichment vs CLT (Tags BA & B9)\n");
    ini.push_str("   accelCltFuel = array, U08, 2312, [6], \"%\", 0.78125, 0.0, 0, 400, 1\n");
    ini.push_str("   accelCltDuration = array, U16, 2318, [6], \"ms\", 0.00390625, 0.0, 0.0, 50.0, 3\n\n");

    ini.push_str("   ; Curves: Ignition vs TPS (Tag 99)\n");
    ini.push_str("   ignVsTpsBins = array, U08, 2330, [4], \"%\", 1.0, 0.0, 0, 100, 0\n");
    ini.push_str("   ignVsTps = array, S08, 2334, [4], \"deg\", 1.0, 0.0, -30, 30, 0\n\n");

    ini.push_str("   ; Start Fuel Decay & Decel Fuel Cut (Tags 98 & 9A)\n");
    ini.push_str("   startFuelDecay = array, U16, 2338, [2], \"ms\", 0.004, 0.0, 0.0, 50.0, 3\n");
    ini.push_str("   decelFuelCutClt = array, S08, 2342, [3], \"C\", 1.0, 0.0, -80, 120, 0\n\n");

    ini.push_str("   ; MAP / PIM Sensor Calibration (Tag BC)\n");
    ini.push_str("   pimScale1 = scalar, U16, 2350, \"mV/kPa\", 0.15, 0.0, 0, 10000, 0\n");
    ini.push_str("   pimOffset1 = scalar, U16, 2352, \"mV\", 1.0, 0.0, 0, 5000, 0\n");
    ini.push_str("   pimScale2 = scalar, U16, 2354, \"mV/kPa\", 0.15, 0.0, 0, 10000, 0\n");
    ini.push_str("   pimOffset2 = scalar, U16, 2356, \"mV\", 1.0, 0.0, 0, 5000, 0\n\n");

    ini.push_str("   ; Airflow Meter Configuration (Tags AA & CE)\n");
    ini.push_str("   airflowWarnVolts = scalar, U16, 2370, \"V\", 0.00390625, 0.0, 0.0, 6.0, 3\n");
    ini.push_str("   airflowCustomCurve = array, U16, 2372, [8], \"%\", 0.1, 0.0, 0, 500, 1\n\n");

    if has_trailing {
        ini.push_str("   ; Rotary 13B-REW Sequential Turbo & Staged Injection\n");
        ini.push_str("   turboTransRpm = array, U16, 2390, [3], \"RPM\", 1.0, 0.0, 0, 8000, 0\n");
        ini.push_str("   turboTransDuty = array, U08, 2396, [3], \"%\", 1.0, 0.0, 0, 100, 0\n");
        ini.push_str("   stagedInjPim = array, U16, 2400, [3], \"PIM\", 1.0, 0.0, 0, 30000, 0\n");
        ini.push_str("   stagedInjRpm = array, U16, 2406, [3], \"RPM\", 1.0, 0.0, 0, 10000, 0\n");
        ini.push_str("   stagedFuelClt = array, U08, 2412, [3], \"%\", 0.0078125, 0.0, 0, 200, 2\n");
        ini.push_str("   stagedFuelIat = array, U08, 2415, [3], \"%\", 1.0, 0.0, 0, 200, 0\n");
        ini.push_str("   injSecLagVsBat = array, U16, 2420, [6], \"ms\", 0.004, 0.0, 0.0, 10.0, 3\n\n");
    }

    ini.push_str("   ; Boost Control Solenoid Setup (Tag D5)\n");
    ini.push_str("   boostCtrlStartDuty = scalar, U08, 2432, \"%\", 1.0, 0.0, 0, 100, 0\n");
    ini.push_str("   boostCtrlDrop = scalar, U08, 2433, \"%\", 1.0, 0.0, 0, 100, 0\n\n");

    ini.push_str("[TableEditor]\n");
    ini.push_str("   table = ignLeadingTbl, ignLeading, \"Ignition Leading Map\"\n");
    ini.push_str("      xBins = rpmBins, rpm\n");
    ini.push_str("      yBins = loadBins, map\n");
    ini.push_str("      zBins = ignLeading\n");
    ini.push_str("      upColor = 0, 0, 255\n");
    ini.push_str("      downColor = 255, 0, 0\n\n");

    ini.push_str("   table = injMapTbl, injMap, \"Fuel Injection Map\"\n");
    ini.push_str("      xBins = rpmBins, rpm\n");
    ini.push_str("      yBins = loadBins, map\n");
    ini.push_str("      zBins = injMap\n");
    ini.push_str("      upColor = 255, 0, 0\n");
    ini.push_str("      downColor = 0, 0, 255\n\n");

    ini.push_str("   table = baseFuelTbl, baseFuel, \"Base Fuel Map\"\n");
    ini.push_str("      xBins = rpmBins, rpm\n");
    ini.push_str("      yBins = loadBins, map\n");
    ini.push_str("      zBins = baseFuel\n");
    ini.push_str("      upColor = 255, 0, 0\n");
    ini.push_str("      downColor = 0, 0, 255\n\n");

    if has_trailing {
        ini.push_str("   table = ignTrailingTbl, ignTrailing, \"Ignition Trailing Map\"\n");
        ini.push_str("      xBins = rpmBins, rpm\n");
        ini.push_str("      yBins = loadBins, map\n");
        ini.push_str("      zBins = ignTrailing\n");
        ini.push_str("      upColor = 0, 0, 255\n");
        ini.push_str("      downColor = 255, 0, 0\n\n");
    }

    ini.push_str("[CurveEditor]\n");
    ini.push_str("   curve = crankingFuelCurve, \"Cranking Fuel vs Coolant Temp\"\n");
    ini.push_str("      columnLabel = \"Coolant Temp (C)\", \"Cranking Fuel (ms)\"\n");
    ini.push_str("      xAxis = -30, 80, 6\n");
    ini.push_str("      yAxis = 0.0, 50.0, 10\n");
    ini.push_str("      xBins = crankingCltBins, clt\n");
    ini.push_str("      yBins = crankingFuel\n");
    ini.push_str("      gauge = cltGauge\n\n");

    ini.push_str("   curve = cltFuelCurve, \"Water Temp Fuel Correction\"\n");
    ini.push_str("      columnLabel = \"Coolant Temp (C)\", \"Fuel Correction (%)\"\n");
    ini.push_str("      xAxis = -30, 80, 6\n");
    ini.push_str("      yAxis = 80, 200, 10\n");
    ini.push_str("      xBins = cltFuelBins, clt\n");
    ini.push_str("      yBins = cltFuelCorr\n");
    ini.push_str("      gauge = cltGauge\n\n");

    ini.push_str("   curve = iatFuelCurve, \"Air Temp Fuel Correction\"\n");
    ini.push_str("      columnLabel = \"Air Temp (C)\", \"Fuel Correction (%)\"\n");
    ini.push_str("      xAxis = -20, 100, 6\n");
    ini.push_str("      yAxis = 80, 150, 10\n");
    ini.push_str("      xBins = iatFuelBins, iat\n");
    ini.push_str("      yBins = iatFuelCorr\n");
    ini.push_str("      gauge = iatGauge\n\n");

    ini.push_str("   curve = injLagCurve, \"Injector Dead Time vs Battery Voltage\"\n");
    ini.push_str("      columnLabel = \"Battery Voltage (V)\", \"Dead Time (ms)\"\n");
    ini.push_str("      xAxis = 6, 16, 6\n");
    ini.push_str("      yAxis = 0.0, 5.0, 10\n");
    ini.push_str("      xBins = batVoltageBins, batteryVoltage\n");
    ini.push_str("      yBins = injLagVsBat\n");
    ini.push_str("      gauge = batteryGauge\n\n");

    ini.push_str("   curve = throttlePumpCurve, \"Throttle Pump Tip-in Fuel\"\n");
    ini.push_str("      columnLabel = \"Engine Speed (RPM)\", \"Tip-in Fuel (ms)\"\n");
    ini.push_str("      xAxis = 1000, 5000, 5\n");
    ini.push_str("      yAxis = 0.0, 20.0, 10\n");
    ini.push_str("      xBins = throttlePumpRpm, rpm\n");
    ini.push_str("      yBins = throttlePumpInj\n");
    ini.push_str("      gauge = tachometer\n\n");

    ini.push_str("   curve = accelDtpsCurve, \"Accel Enrichment vs dTPS Rate\"\n");
    ini.push_str("      columnLabel = \"dTPS Rate (V/s)\", \"Accel Fuel (ms)\"\n");
    ini.push_str("      xAxis = 0.0, 1.0, 5\n");
    ini.push_str("      yAxis = 0.0, 10.0, 10\n");
    ini.push_str("      xBins = accelDtpsThreshold, tps\n");
    ini.push_str("      yBins = accelDtpsAmount\n");
    ini.push_str("      gauge = tpsGauge\n\n");

    ini.push_str("   curve = accelCltFuelCurve, \"Accel Fuel vs Coolant Temp\"\n");
    ini.push_str("      columnLabel = \"Coolant Temp (C)\", \"Accel Fuel (%)\"\n");
    ini.push_str("      xAxis = -30, 80, 6\n");
    ini.push_str("      yAxis = 50, 250, 10\n");
    ini.push_str("      xBins = cltFuelBins, clt\n");
    ini.push_str("      yBins = accelCltFuel\n");
    ini.push_str("      gauge = cltGauge\n\n");

    ini.push_str("   curve = accelCltDurCurve, \"Accel Duration vs Coolant Temp\"\n");
    ini.push_str("      columnLabel = \"Coolant Temp (C)\", \"Duration (s)\"\n");
    ini.push_str("      xAxis = -30, 80, 6\n");
    ini.push_str("      yAxis = 0.0, 5.0, 10\n");
    ini.push_str("      xBins = cltFuelBins, clt\n");
    ini.push_str("      yBins = accelCltDuration\n");
    ini.push_str("      gauge = cltGauge\n\n");

    ini.push_str("   curve = ignVsTpsCurve, \"Ignition Adjust vs TPS\"\n");
    ini.push_str("      columnLabel = \"TPS (%)\", \"Timing Adjust (deg)\"\n");
    ini.push_str("      xAxis = 0, 100, 4\n");
    ini.push_str("      yAxis = -20, 20, 10\n");
    ini.push_str("      xBins = ignVsTpsBins, tps\n");
    ini.push_str("      yBins = ignVsTps\n");
    ini.push_str("      gauge = tpsGauge\n\n");

    ini.push_str("   curve = ignDwellCurve, \"Ignition Dwell vs RPM\"\n");
    ini.push_str("      columnLabel = \"Engine Speed (RPM)\", \"Dwell Setting\"\n");
    ini.push_str("      xAxis = 0, 10000, 6\n");
    ini.push_str("      yAxis = 0, 255, 10\n");
    ini.push_str("      xBins = dwellRpmBins, rpm\n");
    ini.push_str("      yBins = ignDwell\n");
    ini.push_str("      gauge = tachometer\n\n");

    if has_trailing {
        ini.push_str("   curve = ignDwellTrailingCurve, \"Trailing Ignition Dwell vs RPM\"\n");
        ini.push_str("      columnLabel = \"Engine Speed (RPM)\", \"Trailing Dwell Setting\"\n");
        ini.push_str("      xAxis = 0, 10000, 6\n");
        ini.push_str("      yAxis = 0, 255, 10\n");
        ini.push_str("      xBins = dwellRpmBins, rpm\n");
        ini.push_str("      yBins = ignDwellTrailing\n");
        ini.push_str("      gauge = tachometer\n\n");

        ini.push_str("   curve = injSecLagCurve, \"Secondary Injector Dead Time vs Battery\"\n");
        ini.push_str("      columnLabel = \"Battery Voltage (V)\", \"Dead Time (ms)\"\n");
        ini.push_str("      xAxis = 6, 16, 6\n");
        ini.push_str("      yAxis = 0.0, 5.0, 10\n");
        ini.push_str("      xBins = batVoltageBins, batteryVoltage\n");
        ini.push_str("      yBins = injSecLagVsBat\n");
        ini.push_str("      gauge = batteryGauge\n\n");
    }

    ini.push_str("   curve = cltIgnCurve, \"Warmup Ignition Trim vs Coolant Temp\"\n");
    ini.push_str("      columnLabel = \"Coolant Temp (C)\", \"Timing Advance (deg)\"\n");
    ini.push_str("      xAxis = -30, 60, 4\n");
    ini.push_str("      yAxis = -10, 20, 6\n");
    ini.push_str("      xBins = cltIgnBins, clt\n");
    ini.push_str("      yBins = cltIgnTrim\n");
    ini.push_str("      gauge = cltGauge\n\n");

    ini.push_str("   curve = iatIgnCurve, \"Air Temp Ignition Retard\"\n");
    ini.push_str("      columnLabel = \"Air Temp (C)\", \"Retard (deg)\"\n");
    ini.push_str("      xAxis = 20, 100, 4\n");
    ini.push_str("      yAxis = 0, 20, 5\n");
    ini.push_str("      xBins = iatIgnBins, iat\n");
    ini.push_str("      yBins = iatIgnTrim\n");
    ini.push_str("      gauge = iatGauge\n\n");

    ini.push_str("[OutputChannels]\n");
    ini.push_str("   rpm = scalar, U16, 0, \"RPM\", 1.0, 0.0\n");
    ini.push_str("   map = scalar, U16, 2, \"PIM\", 1.0, 0.0\n");
    ini.push_str("   tps = scalar, U08, 4, \"%\", 0.5, 0.0\n");
    ini.push_str("   clt = scalar, U08, 5, \"C\", 1.0, -40.0\n");
    ini.push_str("   iat = scalar, U08, 6, \"C\", 1.0, -40.0\n");
    ini.push_str("   batteryVoltage = scalar, U08, 7, \"V\", 0.1, 0.0\n");
    ini.push_str("   knock = scalar, U08, 8, \"\", 1.0, 0.0\n");
    ini.push_str("   dutyCycle1 = scalar, U08, 9, \"%\", 0.5, 0.0\n");
    ini.push_str("   speed = scalar, U08, 10, \"km/h\", 1.0, 0.0\n");
    ini.push_str("   afr = scalar, U08, 11, \"AFR\", 0.1, 10.0\n\n");

    ini.push_str("[GaugeConfigurations]\n");
    ini.push_str("   tachometer = rpm, \"Engine Speed\", \"RPM\", 0, 10000, 300, 600, 7000, 8500, 0\n");
    ini.push_str("   mapGauge = map, \"Engine Load / PIM\", \"PIM\", 0, 30000, 2000, 5000, 25000, 28000, 0\n");
    ini.push_str("   tpsGauge = tps, \"Throttle Position\", \"%\", 0, 100, 0, 0, 90, 95, 1\n");
    ini.push_str("   cltGauge = clt, \"Coolant Temp\", \"C\", -40, 140, 0, 50, 100, 115, 0\n");
    ini.push_str("   iatGauge = iat, \"Intake Air Temp\", \"C\", -40, 100, 0, 10, 60, 75, 0\n");
    ini.push_str("   batteryGauge = batteryVoltage, \"Battery Voltage\", \"V\", 7, 18, 10, 11.5, 15, 16, 1\n");
    ini.push_str("   knockGauge = knock, \"Knock Level\", \"\", 0, 100, 0, 0, 30, 60, 0\n");
    ini.push_str("   dutyGauge = dutyCycle1, \"Duty Cycle\", \"%\", 0, 100, 0, 0, 85, 95, 1\n");
    ini.push_str("   speedGauge = speed, \"Vehicle Speed\", \"km/h\", 0, 300, 0, 0, 180, 250, 0\n");
    ini.push_str("   afrGauge = afr, \"Air/Fuel Ratio\", \"AFR\", 9, 20, 11, 12, 16, 17, 1\n\n");

    ini.push_str("[FrontPage]\n");
    ini.push_str("   gauge1 = tachometer\n");
    ini.push_str("   gauge2 = mapGauge\n");
    ini.push_str("   gauge3 = tpsGauge\n");
    ini.push_str("   gauge4 = cltGauge\n");
    ini.push_str("   gauge5 = iatGauge\n");
    ini.push_str("   gauge6 = batteryGauge\n");
    ini.push_str("   gauge7 = afrGauge\n");
    ini.push_str("   gauge8 = knockGauge\n\n");

    ini.push_str("[UserDefined]\n");
    ini.push_str("   dialog = revSpeedLimits, \"Rev & Speed Limits\"\n");
    ini.push_str("      field = \"Rev Limit\", revLimit\n");
    ini.push_str("      field = \"Speed Limiter\", speedLimit\n\n");

    ini.push_str("   dialog = idleSettingsDialog, \"Idle Control Settings\"\n");
    ini.push_str("      field = \"Normal Idle Target\", idleRpmNormal\n");
    ini.push_str("      field = \"A/C Active Idle Target\", idleRpmAc\n");
    ini.push_str("      field = \"Electrical Load Idle Target\", idleRpmElec\n");
    ini.push_str("      field = \"Fuel-Cut Recovery Target\", idleFuelCutRecovery\n\n");

    ini.push_str("   dialog = boostSettings, \"Boost Control Settings\"\n");
    ini.push_str("      field = \"Primary Boost Target\", boostTarget1\n");
    ini.push_str("      field = \"Primary Boost Duty\", boostDuty1\n");
    ini.push_str("      field = \"Secondary Boost Target\", boostTarget2\n");
    ini.push_str("      field = \"Secondary Boost Duty\", boostDuty2\n");
    ini.push_str("      field = \"Initial Start Duty\", boostCtrlStartDuty\n");
    ini.push_str("      field = \"Duty Drop\", boostCtrlDrop\n\n");

    ini.push_str("   dialog = injectorsDialog, \"Injector Setup & Cylinder Trims\"\n");
    ini.push_str("      field = \"Primary Injector Size\", injPriCc\n");
    ini.push_str("      field = \"Secondary Injector Size\", injSecCc\n");
    ini.push_str("      field = \"Primary Injector Dead Time\", injPriLag\n");
    ini.push_str("      field = \"Secondary Injector Dead Time\", injSecLag\n");
    ini.push_str("      field = \"Cylinder 1 Trim\", injTrim1\n");
    ini.push_str("      field = \"Cylinder 2 Trim\", injTrim2\n");
    ini.push_str("      field = \"Cylinder 3 Trim\", injTrim3\n");
    ini.push_str("      field = \"Cylinder 4 Trim\", injTrim4\n");
    ini.push_str("      field = \"Cylinder 5 Trim\", injTrim5\n");
    ini.push_str("      field = \"Cylinder 6 Trim\", injTrim6\n\n");

    ini.push_str("   dialog = accelEnrichDialog, \"Acceleration Enrichment Settings\"\n");
    ini.push_str("      field = \"Start Fuel Decay (Cold)\", startFuelDecay\n");
    ini.push_str("      field = \"Decel Fuel Cut CLT Offset\", decelFuelCutClt\n\n");

    ini.push_str("   dialog = pimSensorDialog, \"MAP / PIM Sensor Calibration\"\n");
    ini.push_str("      field = \"Sensor 1 Scale\", pimScale1\n");
    ini.push_str("      field = \"Sensor 1 Offset\", pimOffset1\n");
    ini.push_str("      field = \"Sensor 2 Scale\", pimScale2\n");
    ini.push_str("      field = \"Sensor 2 Offset\", pimOffset2\n\n");

    ini.push_str("   dialog = airflowMeterDialog, \"Airflow Meter Configuration\"\n");
    ini.push_str("      field = \"Airflow Warning Voltage\", airflowWarnVolts\n");
    ini.push_str("      field = \"Custom Curve Points\", airflowCustomCurve\n\n");

    if has_trailing {
        ini.push_str("   dialog = turboTransDialog, \"Sequential Turbo Transition (Rotary)\"\n");
        ini.push_str("      field = \"Transition RPM vs Temp\", turboTransRpm\n");
        ini.push_str("      field = \"Transition Duty Cycle\", turboTransDuty\n\n");

        ini.push_str("   dialog = stagedInjDialog, \"Staged Injection Transition (Rotary)\"\n");
        ini.push_str("      field = \"Staged Load (PIM)\", stagedInjPim\n");
        ini.push_str("      field = \"Staged Engine Speed\", stagedInjRpm\n");
        ini.push_str("      field = \"Secondary CLT Enrichment\", stagedFuelClt\n");
        ini.push_str("      field = \"Secondary IAT Enrichment\", stagedFuelIat\n\n");
    }

    ini.push_str("   dialog = warningSettingsDialog, \"Warning Thresholds\"\n");
    ini.push_str("      field = \"Knock Warning Level\", knockWarnLevel\n");
    ini.push_str("      field = \"Injector Duty Warning\", injWarnDuty\n\n");

    ini.push_str("   dialog = functionSelectDialog, \"Function Select (Switches)\"\n");
    ini.push_str("      field = \"Boost Control Kit\", boostCtrlKit\n");
    ini.push_str("      field = \"Injector Warning\", injWarnEnable\n");
    ini.push_str("      field = \"Knock Warning\", knockWarnEnable\n");
    ini.push_str("      field = \"O2 Feedback Control\", o2FeedbackEnable\n");
    ini.push_str("      field = \"Idle Ignition Control\", idleIgEnable\n\n");

    ini.push_str("[Menu]\n");
    ini.push_str("   menu = \"Power FC\"\n");
    ini.push_str("      subMenu = ignLeadingTbl, \"Ignition Leading Map\"\n");
    ini.push_str("      subMenu = injMapTbl, \"Fuel Injection Map\"\n");
    ini.push_str("      subMenu = baseFuelTbl, \"Base Fuel Map\"\n");
    if has_trailing {
        ini.push_str("      subMenu = ignTrailingTbl, \"Ignition Trailing Map\"\n");
    }
    ini.push_str("      subMenu = std_separator, \"\"\n");
    ini.push_str("      subMenu = revSpeedLimits, \"Rev & Speed Limits\"\n");
    ini.push_str("      subMenu = idleSettingsDialog, \"Idle Control Settings\"\n");
    ini.push_str("      subMenu = boostSettings, \"Boost Control Settings\"\n");
    ini.push_str("      subMenu = injectorsDialog, \"Injector Setup & Trims\"\n");
    ini.push_str("      subMenu = accelEnrichDialog, \"Acceleration Enrichment\"\n");
    ini.push_str("      subMenu = pimSensorDialog, \"MAP / PIM Sensor Calibration\"\n");
    ini.push_str("      subMenu = airflowMeterDialog, \"Airflow Meter Configuration\"\n");
    if has_trailing {
        ini.push_str("      subMenu = turboTransDialog, \"Sequential Turbo Transition\"\n");
        ini.push_str("      subMenu = stagedInjDialog, \"Staged Injection Setup\"\n");
    }
    ini.push_str("      subMenu = warningSettingsDialog, \"Warning Thresholds\"\n");
    ini.push_str("      subMenu = functionSelectDialog, \"Function Select\"\n");
    ini.push_str("      subMenu = std_separator, \"\"\n");
    ini.push_str("      subMenu = crankingFuelCurve, \"Cranking Fuel Curve\"\n");
    ini.push_str("      subMenu = cltFuelCurve, \"Water Temp Fuel Correction\"\n");
    ini.push_str("      subMenu = iatFuelCurve, \"Air Temp Fuel Correction\"\n");
    ini.push_str("      subMenu = injLagCurve, \"Injector Dead Time vs Battery\"\n");
    ini.push_str("      subMenu = throttlePumpCurve, \"Throttle Pump Tip-in Fuel\"\n");
    ini.push_str("      subMenu = accelDtpsCurve, \"Accel vs dTPS Rate\"\n");
    ini.push_str("      subMenu = accelCltFuelCurve, \"Accel Fuel vs Coolant Temp\"\n");
    ini.push_str("      subMenu = accelCltDurCurve, \"Accel Duration vs Coolant Temp\"\n");
    ini.push_str("      subMenu = ignVsTpsCurve, \"Ignition Adjust vs TPS\"\n");
    ini.push_str("      subMenu = ignDwellCurve, \"Ignition Dwell vs RPM\"\n");
    if has_trailing {
        ini.push_str("      subMenu = ignDwellTrailingCurve, \"Trailing Dwell vs RPM\"\n");
        ini.push_str("      subMenu = injSecLagCurve, \"Secondary Dead Time vs Battery\"\n");
    }
    ini.push_str("      subMenu = cltIgnCurve, \"Ignition Trim vs Coolant Temp\"\n");
    ini.push_str("      subMenu = iatIgnCurve, \"Ignition Retard vs Air Temp\"\n");
    ini.push_str("      subMenu = std_separator, \"\"\n");
    ini.push_str("      subMenu = std_realtime, \"Realtime Dashboard\"\n");

    ini
}

/// Build an EcuDefinition directly in-memory from a PowerFcTune
pub fn powerfc_build_definition(tune: &PowerFcTune) -> Result<EcuDefinition, String> {
    let has_trailing = tune.ign_trailing.is_some() || tune.platform.contains("13B") || tune.platform.contains("20B");
    let ini_text = powerfc_generate_ini(&tune.platform, has_trailing);
    EcuDefinition::from_str(&ini_text).map_err(|e| format!("Failed to parse synthesized Power FC INI: {}", e))
}

/// Convert a PowerFcTune into raw page bytes matching the virtual INI offset map
pub fn powerfc_tune_to_page_bytes(tune: &PowerFcTune) -> Vec<u8> {
    let mut page = vec![0u8; 4096];

    // Offset 0: loadBins (40 bytes = 20 * U16 LE)
    for i in 0..20 {
        let bytes = tune.load_bins[i].to_le_bytes();
        page[i * 2] = bytes[0];
        page[i * 2 + 1] = bytes[1];
    }

    // Offset 40: rpmBins (40 bytes = 20 * U16 LE)
    for i in 0..20 {
        let bytes = tune.rpm_bins[i].to_le_bytes();
        page[40 + i * 2] = bytes[0];
        page[40 + i * 2 + 1] = bytes[1];
    }

    // Offset 80: ignLeading (400 bytes = 20 * 20 * U08)
    for r in 0..20 {
        let offset = 80 + r * 20;
        page[offset..offset + 20].copy_from_slice(&tune.ign_leading[r]);
    }

    // Offset 480: injMap (400 bytes = 20 * 20 * U08)
    for r in 0..20 {
        let offset = 480 + r * 20;
        page[offset..offset + 20].copy_from_slice(&tune.inj_map[r]);
    }

    // Offset 880: baseFuel (800 bytes = 20 * 20 * U16 LE)
    for r in 0..20 {
        for c in 0..20 {
            let offset = 880 + (r * 20 + c) * 2;
            let bytes = tune.base_fuel[r][c].to_le_bytes();
            page[offset] = bytes[0];
            page[offset + 1] = bytes[1];
        }
    }

    // Offset 1680: ignTrailing (400 bytes)
    if let Some(trailing) = &tune.ign_trailing {
        for (r, row) in trailing.iter().enumerate().take(20) {
            let offset = 1680 + r * 20;
            page[offset..offset + 20].copy_from_slice(row);
        }
    }

    // Offset 2080: revLimit (U16 LE)
    if let Some(rev) = tune.rev_limit {
        page[2080..2082].copy_from_slice(&rev.to_le_bytes());
    }

    // Offset 2082: speedLimit (U16 LE)
    if let Some(spd) = tune.speed_limit {
        page[2082..2084].copy_from_slice(&spd.to_le_bytes());
    }

    // Offset 2084..2091: Idle targets (U16 LE each)
    if let Some(idle) = tune.idle_normal {
        page[2084..2086].copy_from_slice(&idle.to_le_bytes());
    }
    if let Some(ac) = tune.idle_ac {
        page[2086..2088].copy_from_slice(&ac.to_le_bytes());
    }
    if let Some(elec) = tune.idle_elec {
        page[2088..2090].copy_from_slice(&elec.to_le_bytes());
    }
    if let Some(fc) = tune.idle_fuel_cut_recovery {
        page[2090..2092].copy_from_slice(&fc.to_le_bytes());
    }

    // Offset 2092..2099: Boost targets & duties
    if let Some(tgt1) = tune.boost_target_1 {
        page[2092..2094].copy_from_slice(&tgt1.to_le_bytes());
    }
    if let Some(duty1) = tune.boost_duty_1 {
        page[2094] = duty1;
    }
    if let Some(tgt2) = tune.boost_target_2 {
        page[2095..2097].copy_from_slice(&tgt2.to_le_bytes());
    }
    if let Some(duty2) = tune.boost_duty_2 {
        page[2097] = duty2;
    }

    // Offset 2100..2103: Warnings
    if let Some(knock) = tune.knock_warn_level {
        page[2100..2102].copy_from_slice(&knock.to_le_bytes());
    }
    if let Some(duty) = tune.inj_warn_duty {
        page[2102] = duty;
    }

    // Offset 2104..2108: Function Select Switches (1 byte each: 0 or 1)
    page[2104] = if tune.boost_ctrl_kit { 1 } else { 0 };
    page[2105] = if tune.inj_warn_enabled { 1 } else { 0 };
    page[2106] = if tune.knock_warn_enabled { 1 } else { 0 };
    page[2107] = if tune.o2_feedback_enabled { 1 } else { 0 };
    page[2108] = if tune.idle_ig_enabled { 1 } else { 0 };

    // Offset 2110..2129: Injector settings & trims
    if let Some(pri_cc) = tune.inj_pri_cc {
        page[2110..2112].copy_from_slice(&pri_cc.to_le_bytes());
    }
    if let Some(sec_cc) = tune.inj_sec_cc {
        page[2112..2114].copy_from_slice(&sec_cc.to_le_bytes());
    }
    if let Some(pri_lag) = tune.inj_pri_lag {
        let raw = (pri_lag / 0.004).round() as u16;
        page[2114..2116].copy_from_slice(&raw.to_le_bytes());
    }
    if let Some(sec_lag) = tune.inj_sec_lag {
        let raw = (sec_lag / 0.004).round() as u16;
        page[2116..2118].copy_from_slice(&raw.to_le_bytes());
    }
    for i in 0..6 {
        let raw_trim = (tune.inj_trims[i] / 0.0030517578125).round().clamp(0.0, 65535.0) as u16;
        let off = 2118 + i * 2;
        page[off..off + 2].copy_from_slice(&raw_trim.to_le_bytes());
    }

    // Offset 2150..2167: Cranking fuel curve (-30, -10, 10, 30, 50, 80 deg C)
    let clt_temps: [i8; 6] = [-30, -10, 10, 30, 50, 80];
    for (i, &temp) in clt_temps.iter().enumerate() {
        page[2150 + i] = temp as u8;
        let raw_fuel = (tune.cranking_fuel[i] / 0.004).round().clamp(0.0, 65535.0) as u16;
        page[2156 + i * 2..2156 + i * 2 + 2].copy_from_slice(&raw_fuel.to_le_bytes());
    }

    // Offset 2170..2181: Water temp fuel correction
    for (i, &temp) in clt_temps.iter().enumerate() {
        page[2170 + i] = temp as u8;
        let raw_corr = (tune.clt_fuel_corr[i] / 1.5625).round().clamp(0.0, 255.0) as u8;
        page[2176 + i] = raw_corr;
    }

    // Offset 2186..2197: Air temp fuel correction
    for i in 0..3 {
        page[2186 + i] = tune.iat_fuel_bins[i] as u8;
        let raw_corr = (tune.iat_fuel_corr[i] / 0.78125).round().clamp(0.0, 255.0) as u8;
        page[2192 + i] = raw_corr;
    }

    // Offset 2202..2219: Injector lag vs Battery voltage
    let bat_volts: [u8; 6] = [6, 8, 10, 12, 14, 16];
    for (i, &v) in bat_volts.iter().enumerate() {
        page[2202 + i] = v;
        let raw_lag = (tune.inj_lag_vs_bat[i] / 0.004).round().clamp(0.0, 65535.0) as u16;
        page[2208 + i * 2..2208 + i * 2 + 2].copy_from_slice(&raw_lag.to_le_bytes());
    }

    // Offset 2220..2237: Ignition dwell vs RPM
    let dwell_rpms: [u16; 6] = [480, 1000, 2000, 4000, 8000, 10000];
    for (i, &rpm) in dwell_rpms.iter().enumerate() {
        page[2220 + i * 2..2220 + i * 2 + 2].copy_from_slice(&rpm.to_le_bytes());
        page[2232 + i] = tune.ign_dwell[i];
    }
    if let Some(dwell_trailing) = &tune.ign_dwell_trailing {
        for (i, &val) in dwell_trailing.iter().enumerate() {
            page[2238 + i] = val;
        }
    }

    // Offset 2244..2251: Water temp ignition trim
    let clt_ign_temps: [i8; 4] = [-30, -10, 0, 60];
    for (i, &temp) in clt_ign_temps.iter().enumerate() {
        page[2244 + i] = temp as u8;
        page[2248 + i] = tune.clt_ign_trim[i] as u8;
    }

    // Offset 2256..2267: Air temp ignition retard
    for i in 0..3 {
        page[2256 + i] = tune.iat_ign_bins[i] as u8;
        page[2262 + i] = tune.iat_ign_trim[i] as u8;
    }

    // Offset 2270..2299: Throttle Pump (5 RPM, 5 Inj ms, 5 Decay ms)
    for i in 0..5 {
        page[2270 + i * 2..2270 + i * 2 + 2].copy_from_slice(&tune.throttle_pump_rpm[i].to_le_bytes());
        let inj_raw = (tune.throttle_pump_inj[i] / 0.004).round().clamp(0.0, 65535.0) as u16;
        page[2280 + i * 2..2280 + i * 2 + 2].copy_from_slice(&inj_raw.to_le_bytes());
        let dec_raw = (tune.throttle_pump_decay[i] / 0.004).round().clamp(0.0, 65535.0) as u16;
        page[2290 + i * 2..2290 + i * 2 + 2].copy_from_slice(&dec_raw.to_le_bytes());
    }

    // Offset 2300..2311: dTPS Accel (3 Thresholds, 3 Amounts)
    for i in 0..3 {
        let thresh_raw = (tune.accel_dtps_threshold[i] / 0.0048828125).round().clamp(0.0, 65535.0) as u16;
        page[2300 + i * 2..2300 + i * 2 + 2].copy_from_slice(&thresh_raw.to_le_bytes());
        let amt_raw = (tune.accel_dtps_amount[i] / 0.00390625).round().clamp(0.0, 65535.0) as u16;
        page[2306 + i * 2..2306 + i * 2 + 2].copy_from_slice(&amt_raw.to_le_bytes());
    }

    // Offset 2312..2329: Accel Fuel % & Duration vs CLT
    for i in 0..6 {
        page[2312 + i] = (tune.accel_clt_fuel[i] / 0.78125).round().clamp(0.0, 255.0) as u8;
        let dur_raw = (tune.accel_clt_duration[i] / 0.00390625).round().clamp(0.0, 65535.0) as u16;
        page[2318 + i * 2..2318 + i * 2 + 2].copy_from_slice(&dur_raw.to_le_bytes());
    }

    // Offset 2330..2337: Ign vs TPS
    let tps_bins: [u8; 4] = [25, 50, 75, 100];
    page[2330..2334].copy_from_slice(&tps_bins);
    if let Some(trims) = &tune.ign_vs_tps {
        for i in 0..4 {
            page[2334 + i] = trims[i] as u8;
        }
    }

    // Offset 2338..2344: Start fuel decay & decel fuel cut
    for i in 0..2 {
        let decay_raw = (tune.start_fuel_decay[i] / 0.004).round().clamp(0.0, 65535.0) as u16;
        page[2338 + i * 2..2338 + i * 2 + 2].copy_from_slice(&decay_raw.to_le_bytes());
    }
    for i in 0..3 {
        page[2342 + i] = tune.decel_fuel_cut_clt[i] as u8;
    }

    // Offset 2350..2369: PIM Scale & Offset
    page[2350..2352].copy_from_slice(&tune.pim_scale[0].to_le_bytes());
    page[2352..2354].copy_from_slice(&tune.pim_offset[0].to_le_bytes());
    page[2354..2356].copy_from_slice(&tune.pim_scale[1].to_le_bytes());
    page[2356..2358].copy_from_slice(&tune.pim_offset[1].to_le_bytes());

    // Offset 2370..2387: Airflow warning volts & custom curve
    if let Some(volts) = tune.airflow_warn_volts {
        let raw = (volts / 0.00390625).round().clamp(0.0, 65535.0) as u16;
        page[2370..2372].copy_from_slice(&raw.to_le_bytes());
    }
    if let Some(curve) = &tune.airflow_custom_curve {
        for i in 0..8 {
            let raw = (curve[i] / 0.1).round().clamp(0.0, 65535.0) as u16;
            page[2372 + i * 2..2372 + i * 2 + 2].copy_from_slice(&raw.to_le_bytes());
        }
    }

    // Offset 2390..2431: Rotary Specific (Turbo transition & Staged injection)
    if let Some(rpm) = &tune.turbo_trans_rpm {
        for i in 0..3 {
            page[2390 + i * 2..2390 + i * 2 + 2].copy_from_slice(&rpm[i].to_le_bytes());
        }
    }
    if let Some(duty) = &tune.turbo_trans_duty {
        page[2396..2399].copy_from_slice(duty);
    }
    if let Some(pim) = &tune.staged_inj_pim {
        for i in 0..3 {
            page[2400 + i * 2..2400 + i * 2 + 2].copy_from_slice(&pim[i].to_le_bytes());
        }
    }
    if let Some(rpm) = &tune.staged_inj_rpm {
        for i in 0..3 {
            page[2406 + i * 2..2406 + i * 2 + 2].copy_from_slice(&rpm[i].to_le_bytes());
        }
    }
    if let Some(clt) = &tune.staged_fuel_clt {
        for i in 0..3 {
            page[2412 + i] = (clt[i] / 0.0078125).round().clamp(0.0, 255.0) as u8;
        }
    }
    if let Some(iat) = &tune.staged_fuel_iat {
        for i in 0..3 {
            page[2415 + i] = iat[i].round().clamp(0.0, 255.0) as u8;
        }
    }
    if let Some(lag) = &tune.inj_sec_lag_vs_bat {
        for i in 0..6 {
            let raw = (lag[i] / 0.004).round().clamp(0.0, 65535.0) as u16;
            page[2420 + i * 2..2420 + i * 2 + 2].copy_from_slice(&raw.to_le_bytes());
        }
    }

    // Offset 2432..2433: Boost solenoid start duty & drop
    if let Some(start) = tune.boost_ctrl_start_duty {
        page[2432] = start;
    }
    if let Some(drop) = tune.boost_ctrl_drop {
        page[2433] = drop;
    }

    page
}

/// Convert modified page bytes back into PowerFcTune typed fields and update raw records
pub fn powerfc_page_bytes_to_tune(page: &[u8], tune: &mut PowerFcTune) {
    if page.len() < 2270 {
        return;
    }

    // Axis
    for i in 0..20 {
        tune.load_bins[i] = u16::from_le_bytes([page[i * 2], page[i * 2 + 1]]);
        tune.rpm_bins[i] = u16::from_le_bytes([page[40 + i * 2], page[40 + i * 2 + 1]]);
    }

    // Maps
    for r in 0..20 {
        let offset = 80 + r * 20;
        tune.ign_leading[r].copy_from_slice(&page[offset..offset + 20]);
    }
    for r in 0..20 {
        let offset = 480 + r * 20;
        tune.inj_map[r].copy_from_slice(&page[offset..offset + 20]);
    }
    for r in 0..20 {
        for c in 0..20 {
            let offset = 880 + (r * 20 + c) * 2;
            tune.base_fuel[r][c] = u16::from_le_bytes([page[offset], page[offset + 1]]);
        }
    }
    if let Some(trailing) = &mut tune.ign_trailing {
        for (r, row) in trailing.iter_mut().enumerate().take(20) {
            let offset = 1680 + r * 20;
            row.copy_from_slice(&page[offset..offset + 20]);
        }
    }

    // Limits
    tune.rev_limit = Some(u16::from_le_bytes([page[2080], page[2081]]));
    tune.speed_limit = Some(u16::from_le_bytes([page[2082], page[2083]]));

    // Idle
    tune.idle_normal = Some(u16::from_le_bytes([page[2084], page[2085]]));
    tune.idle_ac = Some(u16::from_le_bytes([page[2086], page[2087]]));
    tune.idle_elec = Some(u16::from_le_bytes([page[2088], page[2089]]));
    tune.idle_fuel_cut_recovery = Some(u16::from_le_bytes([page[2090], page[2091]]));

    // Boost
    tune.boost_target_1 = Some(u16::from_le_bytes([page[2092], page[2093]]));
    tune.boost_duty_1 = Some(page[2094]);
    tune.boost_target_2 = Some(u16::from_le_bytes([page[2095], page[2096]]));
    tune.boost_duty_2 = Some(page[2097]);

    // Warnings
    tune.knock_warn_level = Some(u16::from_le_bytes([page[2100], page[2101]]));
    tune.inj_warn_duty = Some(page[2102]);

    // Function Select
    tune.boost_ctrl_kit = page[2104] != 0;
    tune.inj_warn_enabled = page[2105] != 0;
    tune.knock_warn_enabled = page[2106] != 0;
    tune.o2_feedback_enabled = page[2107] != 0;
    tune.idle_ig_enabled = page[2108] != 0;

    // Injectors
    tune.inj_pri_cc = Some(u16::from_le_bytes([page[2110], page[2111]]));
    tune.inj_sec_cc = Some(u16::from_le_bytes([page[2112], page[2113]]));
    tune.inj_pri_lag = Some(u16::from_le_bytes([page[2114], page[2115]]) as f64 * 0.004);
    tune.inj_sec_lag = Some(u16::from_le_bytes([page[2116], page[2117]]) as f64 * 0.004);
    for i in 0..6 {
        let raw = u16::from_le_bytes([page[2118 + i * 2], page[2118 + i * 2 + 1]]);
        tune.inj_trims[i] = raw as f64 * 0.0030517578125;
    }

    // Curves
    for i in 0..6 {
        tune.cranking_fuel[i] = u16::from_le_bytes([page[2156 + i * 2], page[2156 + i * 2 + 1]]) as f64 * 0.004;
        tune.clt_fuel_corr[i] = page[2176 + i] as f64 * 1.5625;
        tune.inj_lag_vs_bat[i] = u16::from_le_bytes([page[2208 + i * 2], page[2208 + i * 2 + 1]]) as f64 * 0.004;
        tune.ign_dwell[i] = page[2232 + i];
    }
    for i in 0..3 {
        tune.iat_fuel_bins[i] = page[2186 + i] as i8;
        tune.iat_fuel_corr[i] = page[2192 + i] as f64 * 0.78125;
    }
    if let Some(trailing) = &mut tune.ign_dwell_trailing {
        for (i, val) in trailing.iter_mut().enumerate() {
            *val = page[2238 + i];
        }
    }
    for i in 0..4 {
        tune.clt_ign_trim[i] = page[2248 + i] as i8;
    }
    for i in 0..3 {
        tune.iat_ign_bins[i] = page[2256 + i] as i8;
        tune.iat_ign_trim[i] = page[2262 + i] as i8;
    }

    // Extended Parameters
    if page.len() >= 2440 {
        // Throttle Pump
        for i in 0..5 {
            tune.throttle_pump_rpm[i] = u16::from_le_bytes([page[2270 + i * 2], page[2271 + i * 2]]);
            tune.throttle_pump_inj[i] = u16::from_le_bytes([page[2280 + i * 2], page[2281 + i * 2]]) as f64 * 0.004;
            tune.throttle_pump_decay[i] = u16::from_le_bytes([page[2290 + i * 2], page[2291 + i * 2]]) as f64 * 0.004;
        }

        // dTPS Accel
        for i in 0..3 {
            tune.accel_dtps_threshold[i] = u16::from_le_bytes([page[2300 + i * 2], page[2301 + i * 2]]) as f64 * 0.0048828125;
            tune.accel_dtps_amount[i] = u16::from_le_bytes([page[2306 + i * 2], page[2307 + i * 2]]) as f64 * 0.00390625;
        }

        // Accel Fuel & Duration vs CLT
        for i in 0..6 {
            tune.accel_clt_fuel[i] = page[2312 + i] as f64 * 0.78125;
            tune.accel_clt_duration[i] = u16::from_le_bytes([page[2318 + i * 2], page[2319 + i * 2]]) as f64 * 0.00390625;
        }

        // Ign vs TPS
        let mut ign_tps = [0i8; 4];
        for i in 0..4 {
            ign_tps[i] = page[2334 + i] as i8;
        }
        tune.ign_vs_tps = Some(ign_tps);

        // Start fuel decay & decel fuel cut
        for i in 0..2 {
            tune.start_fuel_decay[i] = u16::from_le_bytes([page[2338 + i * 2], page[2339 + i * 2]]) as f64 * 0.004;
        }
        for i in 0..3 {
            tune.decel_fuel_cut_clt[i] = page[2342 + i] as i8;
        }

        // PIM Scale & Offset
        tune.pim_scale[0] = u16::from_le_bytes([page[2350], page[2351]]);
        tune.pim_offset[0] = u16::from_le_bytes([page[2352], page[2353]]);
        tune.pim_scale[1] = u16::from_le_bytes([page[2354], page[2355]]);
        tune.pim_offset[1] = u16::from_le_bytes([page[2356], page[2357]]);

        // Airflow Warn Volts & Custom Curve
        let warn_raw = u16::from_le_bytes([page[2370], page[2371]]);
        if warn_raw > 0 {
            tune.airflow_warn_volts = Some(warn_raw as f64 * 0.00390625);
        }
        let mut af_curve = [0.0f64; 8];
        for i in 0..8 {
            af_curve[i] = u16::from_le_bytes([page[2372 + i * 2], page[2373 + i * 2]]) as f64 * 0.1;
        }
        tune.airflow_custom_curve = Some(af_curve);

        // Rotary
        if tune.platform.contains("13B") || tune.platform.contains("20B") {
            tune.turbo_trans_rpm = Some([
                u16::from_le_bytes([page[2390], page[2391]]),
                u16::from_le_bytes([page[2392], page[2393]]),
                u16::from_le_bytes([page[2394], page[2395]]),
            ]);
            tune.turbo_trans_duty = Some([page[2396], page[2397], page[2398]]);
            tune.staged_inj_pim = Some([
                u16::from_le_bytes([page[2400], page[2401]]),
                u16::from_le_bytes([page[2402], page[2403]]),
                u16::from_le_bytes([page[2404], page[2405]]),
            ]);
            tune.staged_inj_rpm = Some([
                u16::from_le_bytes([page[2406], page[2407]]),
                u16::from_le_bytes([page[2408], page[2409]]),
                u16::from_le_bytes([page[2410], page[2411]]),
            ]);
            tune.staged_fuel_clt = Some([
                page[2412] as f64 * 0.0078125,
                page[2413] as f64 * 0.0078125,
                page[2414] as f64 * 0.0078125,
            ]);
            tune.staged_fuel_iat = Some([
                page[2415] as f64,
                page[2416] as f64,
                page[2417] as f64,
            ]);
            let mut sec_lag = [0.0f64; 6];
            for i in 0..6 {
                sec_lag[i] = u16::from_le_bytes([page[2420 + i * 2], page[2421 + i * 2]]) as f64 * 0.004;
            }
            tune.inj_sec_lag_vs_bat = Some(sec_lag);
        }

        // Boost solenoid
        tune.boost_ctrl_start_duty = Some(page[2432]);
        tune.boost_ctrl_drop = Some(page[2433]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_synthesized_ini_parsing() {
        let ini_text = powerfc_generate_ini("3S-GTE", false);
        let def = EcuDefinition::from_str(&ini_text).expect("Failed to parse synthesized 3S-GTE INI");

        assert_eq!(def.signature, "PowerFC 3S-GTE");
        assert!(def.tables.contains_key("ignLeadingTbl"));
        assert!(def.tables.contains_key("injMapTbl"));
        assert!(def.tables.contains_key("baseFuelTbl"));
        assert!(!def.tables.contains_key("ignTrailingTbl"));

        assert!(def.frontpage.is_some(), "FrontPage should be present");
        assert!(!def.gauges.is_empty(), "Gauges should be present");
        assert!(def.dialogs.contains_key("revSpeedLimits"), "Rev/Speed limits dialog should be present");

        let leading = def.tables.get("ignLeadingTbl").unwrap();
        assert_eq!(leading.x_bins, "rpmBins");
        assert_eq!(leading.y_bins.as_deref(), Some("loadBins"));
        assert_eq!(leading.map, "ignLeading");
        assert_eq!(leading.x_size, 20);
        assert_eq!(leading.y_size, 20);
    }

    #[test]
    fn test_synthesized_ini_with_rotary_trailing() {
        let ini_text = powerfc_generate_ini("13B-REW", true);
        let def = EcuDefinition::from_str(&ini_text).expect("Failed to parse synthesized 13B-REW INI");
        assert_eq!(def.signature, "PowerFC 13B-REW");
        assert!(def.tables.contains_key("ignTrailingTbl"));
        assert!(def.curves.contains_key("ignDwellTrailingCurve"));
    }

    #[test]
    fn test_synthesized_ini_curves_and_dialogs() {
        let ini_text = powerfc_generate_ini("3S-GTE", false);
        let def = EcuDefinition::from_str(&ini_text).expect("Failed to parse synthesized 3S-GTE INI");

        assert!(def.curves.contains_key("crankingFuelCurve"));
        assert!(def.curves.contains_key("cltFuelCurve"));
        assert!(def.curves.contains_key("iatFuelCurve"));
        assert!(def.curves.contains_key("injLagCurve"));
        assert!(def.curves.contains_key("ignDwellCurve"));
        assert!(def.curves.contains_key("cltIgnCurve"));
        assert!(def.curves.contains_key("iatIgnCurve"));

        assert!(def.dialogs.contains_key("idleSettingsDialog"));
        assert!(def.dialogs.contains_key("boostSettings"));
        assert!(def.dialogs.contains_key("injectorsDialog"));
        assert!(def.dialogs.contains_key("warningSettingsDialog"));
        assert!(def.dialogs.contains_key("functionSelectDialog"));
        assert!(def.dialogs.contains_key("accelEnrichDialog"));
        assert!(def.dialogs.contains_key("pimSensorDialog"));
        assert!(def.dialogs.contains_key("airflowMeterDialog"));

        assert!(def.curves.contains_key("throttlePumpCurve"));
        assert!(def.curves.contains_key("accelDtpsCurve"));
        assert!(def.curves.contains_key("accelCltFuelCurve"));
        assert!(def.curves.contains_key("accelCltDurCurve"));
        assert!(def.curves.contains_key("ignVsTpsCurve"));

        let cranking = def.curves.get("crankingFuelCurve").unwrap();
        assert_eq!(cranking.column_labels, ("Coolant Temp (C)".to_string(), "Cranking Fuel (ms)".to_string()));
        assert_eq!(cranking.x_axis, Some((-30.0, 80.0, 6.0)));
        assert_eq!(cranking.y_axis, Some((0.0, 50.0, 10.0)));
        assert_eq!(cranking.gauge.as_deref(), Some("cltGauge"));
    }

    #[test]
    fn test_tune_to_page_bytes_and_back() {
        let mut tune = PowerFcTune::default();
        tune.idle_normal = Some(920);
        tune.boost_target_1 = Some(150);
        tune.inj_pri_cc = Some(850);
        tune.cranking_fuel[0] = 22.5;
        tune.ign_dwell[0] = 70;
        tune.boost_ctrl_kit = true;

        tune.iat_fuel_bins = [40, 60, 80];
        tune.iat_fuel_corr = [100.0, 105.0, 110.0];
        tune.iat_ign_bins = [50, 60, 70];
        tune.iat_ign_trim = [0, 3, 5];
        tune.inj_lag_vs_bat = [3.0, 2.5, 1.8, 1.3, 1.0, 0.8];

        tune.throttle_pump_inj[0] = 3.5;
        tune.throttle_pump_decay[0] = 0.8;
        tune.accel_dtps_amount[0] = 1.25;
        tune.accel_clt_fuel[0] = 200.0;
        tune.ign_vs_tps = Some([2, 4, 6, 8]);
        tune.pim_scale[0] = 6800;
        tune.pim_offset[0] = 3150;
        tune.airflow_warn_volts = Some(4.95);
        tune.boost_ctrl_start_duty = Some(55);
        tune.boost_ctrl_drop = Some(12);

        let bytes = powerfc_tune_to_page_bytes(&tune);

        let mut round_trip_tune = PowerFcTune::default();
        powerfc_page_bytes_to_tune(&bytes, &mut round_trip_tune);

        assert_eq!(round_trip_tune.idle_normal, Some(920));
        assert_eq!(round_trip_tune.boost_target_1, Some(150));
        assert_eq!(round_trip_tune.inj_pri_cc, Some(850));
        assert!((round_trip_tune.cranking_fuel[0] - 22.5).abs() < 0.01);
        assert_eq!(round_trip_tune.ign_dwell[0], 70);
        assert!(round_trip_tune.boost_ctrl_kit);

        assert_eq!(round_trip_tune.iat_fuel_bins, [40, 60, 80]);
        assert!((round_trip_tune.iat_fuel_corr[1] - 105.0).abs() < 1.0);
        assert_eq!(round_trip_tune.iat_ign_bins, [50, 60, 70]);
        assert_eq!(round_trip_tune.iat_ign_trim, [0, 3, 5]);
        assert!((round_trip_tune.inj_lag_vs_bat[0] - 3.0).abs() < 0.01);

        assert!((round_trip_tune.throttle_pump_inj[0] - 3.5).abs() < 0.01);
        assert!((round_trip_tune.throttle_pump_decay[0] - 0.8).abs() < 0.01);
        assert!((round_trip_tune.accel_dtps_amount[0] - 1.25).abs() < 0.01);
        assert!((round_trip_tune.accel_clt_fuel[0] - 200.0).abs() < 2.0);
        assert_eq!(round_trip_tune.ign_vs_tps, Some([2, 4, 6, 8]));
        assert_eq!(round_trip_tune.pim_scale[0], 6800);
        assert_eq!(round_trip_tune.pim_offset[0], 3150);
        assert!((round_trip_tune.airflow_warn_volts.unwrap() - 4.95).abs() < 0.01);
        assert_eq!(round_trip_tune.boost_ctrl_start_duty, Some(55));
        assert_eq!(round_trip_tune.boost_ctrl_drop, Some(12));
    }
}
