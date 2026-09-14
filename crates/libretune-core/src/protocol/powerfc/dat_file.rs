//! Apexi Power FC / FC-Edit .dat Calibration File Parser & Writer
//!
//! Parses and serializes ASCII hexadecimal .dat calibration files used by FC-Edit
//! and Apexi Power FC ECUs. Corroborated against real OEM calibration files and
//! reverse-engineered FC-Edit binary routines.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::Path;
use serde::{Deserialize, Serialize};

/// 20x20 table of single-byte values (Ignition timing in deg BTDC, or Fuel injection correction)
pub type Table20x20U8 = [[u8; 20]; 20];

/// 20x20 table of 16-bit values (Base fuel pulse width in 0.004 ms units)
pub type Table20x20U16 = [[u16; 20]; 20];

/// Parsed Power FC calibration tune
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PowerFcTune {
    /// Vehicle / Engine platform name (from tag F3, e.g. "3S-GTE", "13B-REW", "RB26DETT")
    pub platform: String,

    /// Platform ID bytes (from tag F4, e.g. [0x04], [0x06, 0x02])
    pub platform_id: Vec<u8>,

    /// Firmware version string (from tag F5, e.g. "1.61", "5.08")
    pub version: String,

    /// 20 Load / PIM axis bins (tag 8A, first 40 bytes = 20 * uint16 LE)
    pub load_bins: [u16; 20],

    /// 20 RPM axis bins (tag 8A, next 40 bytes = 20 * uint16 LE)
    pub rpm_bins: [u16; 20],

    /// Ignition Leading Map (tags 81..84, 400 bytes, row-major 20x20 in degrees BTDC)
    pub ign_leading: Table20x20U8,

    /// Fuel Injection Map (tags 86..89, 400 bytes, row-major 20x20 correction factor, 128 = 1.000 / 100%)
    pub inj_map: Table20x20U8,

    /// Base Fuel Map (tags B0..B7, 800 bytes = 400 * uint16 LE, 0.004 ms/LSB)
    pub base_fuel: Table20x20U16,

    /// Ignition Trailing Map (tags 76..79, for rotary 13B-REW or VVT cam timing)
    pub ign_trailing: Option<Table20x20U8>,

    /// Rev limit in RPM (e.g. 8500)
    pub rev_limit: Option<u16>,

    /// Speed limiter in km/h (e.g. 180 or 190)
    pub speed_limit: Option<u16>,

    /// Normal idle target in RPM (tag B8)
    pub idle_normal: Option<u16>,

    /// A/C on idle target in RPM (tag B8)
    pub idle_ac: Option<u16>,

    /// Electrical load idle target in RPM (tag B8)
    pub idle_elec: Option<u16>,

    /// Fuel cut recovery target in RPM (tag B8)
    pub idle_fuel_cut_recovery: Option<u16>,

    /// Primary Boost Target in kPa (tag 8F / AB)
    pub boost_target_1: Option<u16>,

    /// Primary Boost Duty in % (tag 8F / AB)
    pub boost_duty_1: Option<u8>,

    /// Secondary Boost Target in kPa (tag 8F / AB)
    pub boost_target_2: Option<u16>,

    /// Secondary Boost Duty in % (tag 8F / AB)
    pub boost_duty_2: Option<u8>,

    /// Primary injector size in cc/min (tag 8D)
    pub inj_pri_cc: Option<u16>,

    /// Secondary injector size in cc/min (tag 8D)
    pub inj_sec_cc: Option<u16>,

    /// Primary injector latency in ms (tag 8D)
    pub inj_pri_lag: Option<f64>,

    /// Secondary injector latency in ms (tag 8D)
    pub inj_sec_lag: Option<f64>,

    /// Cylinder trims (1..8) in % (100.0 = stock, 32768) (tag 8D)
    pub inj_trims: [f64; 8],

    /// Cylinder lag adjustments (1..8) in ms (tag 8D)
    pub inj_lag_adj: [f64; 8],

    /// Cranking fuel pulse width in ms vs CLT: [-30, -10, 10, 30, 50, 80] deg C (tag 8E)
    pub cranking_fuel: [f64; 6],

    /// Water temperature fuel correction % vs CLT: [-30, -10, 10, 30, 50, 80] deg C (tag 8F)
    pub clt_fuel_corr: [f64; 6],

    /// Air temperature fuel correction breakpoints in deg C (tag 91)
    pub iat_fuel_bins: [i8; 3],

    /// Air temperature fuel correction % vs IAT (tag 91)
    pub iat_fuel_corr: [f64; 3],

    /// Injector dead time in ms vs battery voltage: [6, 8, 10, 12, 14, 16] V (tag 92)
    pub inj_lag_vs_bat: [f64; 6],

    /// Ignition dwell duty/time vs RPM: [480, 1000, 2000, 4000, 8000, 10000] RPM (tag 9B)
    pub ign_dwell: [u8; 6],

    /// Trailing ignition dwell vs RPM (rotary) (tag 9E)
    pub ign_dwell_trailing: Option<[u8; 6]>,

    /// Warmup ignition trim in deg vs CLT: [-30, -10, 0, 60] deg C (tag 96)
    pub clt_ign_trim: [i8; 4],

    /// Intake air temperature ignition retard breakpoints in deg C (tag 9A)
    pub iat_ign_bins: [i8; 3],

    /// Intake air temperature ignition retard in deg vs IAT (tag 9A)
    pub iat_ign_trim: [i8; 3],

    /// Knock warning threshold (tag A9)
    pub knock_warn_level: Option<u16>,

    /// Injector duty warning threshold in % (tag A8)
    pub inj_warn_duty: Option<u8>,

    /// Function select: Boost Control Kit switch (tag D6)
    pub boost_ctrl_kit: bool,

    /// Function select: Injector Warning switch (tag D6)
    pub inj_warn_enabled: bool,

    /// Function select: Knock Warning switch (tag D6)
    pub knock_warn_enabled: bool,

    /// Function select: O2 Feedback Control switch (tag D6)
    pub o2_feedback_enabled: bool,

    /// Function select: Idle Ignition Timing Control switch (tag D6)
    pub idle_ig_enabled: bool,

    // --- Acceleration Enrichment & Throttle Tip-in ---
    /// Throttle pump RPM breakpoints (tag 93, 5 values: e.g. [1000, 2000, 3000, 4000, 5000] RPM)
    pub throttle_pump_rpm: [u16; 5],

    /// Throttle pump tip-in fuel enrichment in ms (tag 93, 5 values, 0.004 ms/LSB)
    pub throttle_pump_inj: [f64; 5],

    /// Throttle pump tip-in decay duration in ms (tag 93, 5 values, 0.004 ms/LSB)
    pub throttle_pump_decay: [f64; 5],

    /// dTPS acceleration enrichment opening rate threshold (tag 94, 3 values in V/s)
    pub accel_dtps_threshold: [f64; 3],

    /// dTPS acceleration enrichment pulse width in ms (tag 94, 3 values)
    pub accel_dtps_amount: [f64; 3],

    /// Acceleration enrichment coolant temperature multiplier % (tag BA, 6 values vs CLT)
    pub accel_clt_fuel: [f64; 6],

    /// Acceleration enrichment duration vs coolant temperature in ms (tag B9, 6 values vs CLT)
    pub accel_clt_duration: [f64; 6],

    // --- L-Jetro Ignition vs TPS ---
    /// Ignition timing trim vs TPS in degrees (tag 99, 4 values)
    pub ign_vs_tps: Option<[i8; 4]>,

    // --- MAP / PIM Sensor Setup (D-Jetro) ---
    /// PIM / MAP sensor calibration scale for 5 sensor presets (tag BC, in mV/kg/cm2 or mV/kPa)
    pub pim_scale: [u16; 5],

    /// PIM / MAP sensor calibration offset in mV for 5 sensor presets (tag BC)
    pub pim_offset: [u16; 5],

    /// Currently selected PIM sensor preset index (0..4) (tag CB)
    pub pim_select: u8,

    // --- Airflow Meter Calibration (L-Jetro) ---
    /// Airflow meter voltage warning threshold in Volts (tag AA / A7)
    pub airflow_warn_volts: Option<f64>,

    /// Airflow meter 8-point custom voltage curve (tag CE, % vs [0, 0.64, 1.28, 1.92, 2.56, 3.2, 3.84, 4.48, 5.12] V)
    pub airflow_custom_curve: Option<[f64; 8]>,

    /// Currently selected airflow meter preset index (0..4) (tag CE)
    pub airflow_meter_select: u8,

    // --- Rotary 13B-REW Sequential Turbo & Staged Injection ---
    /// Sequential turbo transition RPM vs CLT [-30, 10, 80] deg C (tag 7C)
    pub turbo_trans_rpm: Option<[u16; 3]>,

    /// Sequential turbo transition control duty % (tag 7D)
    pub turbo_trans_duty: Option<[u8; 3]>,

    /// Staged injection transition PIM load threshold (tag 7B)
    pub staged_inj_pim: Option<[u16; 3]>,

    /// Staged injection transition RPM threshold (tag 7B)
    pub staged_inj_rpm: Option<[u16; 3]>,

    /// Staged injection secondary fuel enrichment vs CLT % (tag 7E)
    pub staged_fuel_clt: Option<[f64; 3]>,

    /// Staged injection secondary fuel enrichment vs IAT % (tag 7F)
    pub staged_fuel_iat: Option<[f64; 3]>,

    /// Secondary injector dead time vs Battery voltage in ms (tag 9F, rotary)
    pub inj_sec_lag_vs_bat: Option<[f64; 6]>,

    // --- Cranking Decay & Decel Fuel Cut ---
    /// Start fuel decay duration in ms vs CLT (tag 98)
    pub start_fuel_decay: [f64; 2],

    /// Decel fuel cut recovery coolant temperature offset in deg C (tag 9A)
    pub decel_fuel_cut_clt: [i8; 3],

    // --- Boost Control Solenoid Duty ---
    /// Boost control solenoid initial start duty in % (tag D5)
    pub boost_ctrl_start_duty: Option<u8>,

    /// Boost control solenoid duty drop in % (tag D5)
    pub boost_ctrl_drop: Option<u8>,

    /// Injector settings payload (tag 8D, 24 bytes)
    pub injectors_raw: Option<Vec<u8>>,

    /// Idle settings payload (tag 8E, 12 bytes)
    pub idle_raw: Option<Vec<u8>>,

    /// Boost control settings payload (tag 8F, 14 bytes)
    pub boost_raw: Option<Vec<u8>>,

    /// All raw tag records preserved for lossless round-trip serialization
    pub raw_records: HashMap<u8, Vec<u8>>,

    /// UI section headers preserved from FC-Edit (e.g. "TTSetting:", "TTMonitor:")
    pub ui_headers: Vec<String>,
}

impl Default for PowerFcTune {
    fn default() -> Self {
        let mut load_bins = [0u16; 20];
        let mut rpm_bins = [0u16; 20];
        for i in 0..20 {
            // Default load bins: 3500 to 30000
            load_bins[i] = (3500 + i as u32 * 1394) as u16;
            // Default RPM bins: 400 to 8000
            rpm_bins[i] = 400 + i as u16 * 400;
        }

        Self {
            platform: "Universal".to_string(),
            platform_id: vec![0x00],
            version: "1.00".to_string(),
            load_bins,
            rpm_bins,
            ign_leading: [[15u8; 20]; 20],
            inj_map: [[128u8; 20]; 20],
            base_fuel: [[500u16; 20]; 20], // 2.0 ms base
            ign_trailing: None,
            rev_limit: Some(8000),
            speed_limit: Some(180),
            idle_normal: Some(850),
            idle_ac: Some(1050),
            idle_elec: Some(1100),
            idle_fuel_cut_recovery: Some(1000),
            boost_target_1: Some(100),
            boost_duty_1: Some(50),
            boost_target_2: Some(120),
            boost_duty_2: Some(60),
            inj_pri_cc: Some(550),
            inj_sec_cc: Some(550),
            inj_pri_lag: Some(0.70),
            inj_sec_lag: Some(0.70),
            inj_trims: [100.0; 8],
            inj_lag_adj: [0.0; 8],
            cranking_fuel: [80.0, 55.0, 35.0, 20.0, 12.0, 7.0],
            clt_fuel_corr: [160.0, 140.0, 120.0, 110.0, 105.0, 100.0],
            iat_fuel_bins: [60, 70, 80],
            iat_fuel_corr: [100.0, 105.0, 108.0],
            inj_lag_vs_bat: [3.00, 2.50, 1.60, 1.20, 0.95, 0.80],
            ign_dwell: [139, 139, 91, 54, 33, 18],
            ign_dwell_trailing: None,
            clt_ign_trim: [12, 6, 3, 0],
            iat_ign_bins: [50, 60, 70],
            iat_ign_trim: [0, 3, 5],
            knock_warn_level: Some(60),
            inj_warn_duty: Some(95),
            boost_ctrl_kit: false,
            inj_warn_enabled: true,
            knock_warn_enabled: true,
            o2_feedback_enabled: false,
            idle_ig_enabled: true,
            throttle_pump_rpm: [1000, 2000, 3000, 4000, 5000],
            throttle_pump_inj: [1.70, 2.70, 2.80, 3.10, 6.00],
            throttle_pump_decay: [0.40, 0.50, 0.60, 0.70, 1.00],
            accel_dtps_threshold: [0.03, 0.16, 0.30],
            accel_dtps_amount: [0.50, 0.75, 1.00],
            accel_clt_fuel: [180.0, 160.0, 140.0, 120.0, 100.0, 80.0],
            accel_clt_duration: [1.10, 1.05, 1.03, 1.02, 1.00, 1.00],
            ign_vs_tps: None,
            pim_scale: [45000, 45000, 45000, 45000, 45000],
            pim_offset: [3200, 3200, 3200, 3200, 3200],
            pim_select: 0,
            airflow_warn_volts: Some(5.10),
            airflow_custom_curve: None,
            airflow_meter_select: 0,
            turbo_trans_rpm: None,
            turbo_trans_duty: None,
            staged_inj_pim: None,
            staged_inj_rpm: None,
            staged_fuel_clt: None,
            staged_fuel_iat: None,
            inj_sec_lag_vs_bat: None,
            start_fuel_decay: [4.0, 2.0],
            decel_fuel_cut_clt: [10, 5, 0],
            boost_ctrl_start_duty: Some(50),
            boost_ctrl_drop: Some(10),
            injectors_raw: None,
            idle_raw: None,
            boost_raw: None,
            raw_records: HashMap::new(),
            ui_headers: Vec::new(),
        }
    }
}

impl PowerFcTune {
    /// Parse a .dat file from the given filesystem path
    pub fn from_file<P: AsRef<Path>>(path: P) -> io::Result<Self> {
        let content = fs::read_to_string(path)?;
        Self::from_str(&content).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    /// Alias for `from_file` matching `TuneFile::load`
    pub fn load<P: AsRef<Path>>(path: P) -> io::Result<Self> {
        Self::from_file(path)
    }

    /// Parse .dat file contents from an ASCII string
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(content: &str) -> Result<Self, String> {
        let mut tune = PowerFcTune::default();
        let mut records: HashMap<u8, Vec<u8>> = HashMap::new();
        let mut ui_headers = Vec::new();

        for line_raw in content.lines() {
            let line = line_raw.trim();
            if line.is_empty() {
                continue;
            }

            if line.starts_with("TT") {
                ui_headers.push(line.to_string());
                continue;
            }

            if line.len() < 2 {
                continue;
            }

            let tag_hex = &line[0..2];
            let tag = u8::from_str_radix(tag_hex, 16)
                .map_err(|e| format!("Invalid hex tag '{}': {}", tag_hex, e))?;

            let hex_payload = &line[2..];
            let data = hex_to_bytes(hex_payload)
                .map_err(|e| format!("Invalid hex data for tag {:02X}: {}", tag, e))?;

            // Determine if the line includes a trailing checksum byte.
            // Power FC serial packet framing: (0x02 + tag + len + sum(payload) + checksum) & 0xFF == 0xFF.
            let payload = if data.len() > 1 {
                let tag_val = tag as u32;
                let payload_len = (data.len() - 1) as u32;
                let total_sum: u32 = tag_val + payload_len + data.iter().map(|&b| b as u32).sum::<u32>() + 2;
                if (total_sum & 0xFF) == 0xFF {
                    // Last byte is the valid packet checksum
                    &data[..data.len() - 1]
                } else {
                    &data[..]
                }
            } else {
                &data[..]
            };

            records.insert(tag, payload.to_vec());
        }

        tune.raw_records = records.clone();
        tune.ui_headers = ui_headers;

        // 1. Platform Name (Tag F3)
        if let Some(data) = records.get(&0xF3) {
            let s = String::from_utf8_lossy(data).trim().to_string();
            if !s.is_empty() {
                tune.platform = s;
            }
        }

        // 2. Platform ID (Tag F4)
        if let Some(data) = records.get(&0xF4) {
            tune.platform_id = data.clone();
        }

        // 3. Firmware Version (Tag F5)
        if let Some(data) = records.get(&0xF5) {
            let s = String::from_utf8_lossy(data).trim().to_string();
            if !s.is_empty() {
                tune.version = s;
            }
        }

        // 4. Axis Breakpoints (Tag 8A, 80 bytes: 40 bytes Load + 40 bytes RPM)
        if let Some(data) = records.get(&0x8A) {
            if data.len() >= 80 {
                for i in 0..20 {
                    tune.load_bins[i] = u16::from_le_bytes([data[i * 2], data[i * 2 + 1]]);
                    tune.rpm_bins[i] = u16::from_le_bytes([data[40 + i * 2], data[40 + i * 2 + 1]]);
                }
            }
        }

        // 5. Ignition Leading Map (Tags 81, 82, 83, 84 = 4 x 100 bytes = 400 bytes)
        let ign_tags = [0x81, 0x82, 0x83, 0x84];
        let mut has_ign = false;
        for (chunk_idx, &tag) in ign_tags.iter().enumerate() {
            if let Some(data) = records.get(&tag) {
                if data.len() >= 100 {
                    has_ign = true;
                    let start_row = chunk_idx * 5;
                    for r in 0..5 {
                        let row = start_row + r;
                        let offset = r * 20;
                        tune.ign_leading[row].copy_from_slice(&data[offset..offset + 20]);
                    }
                }
            }
        }
        if !has_ign {
            // Check if full 400 bytes stored in single tag or fallback
        }

        // 6. Fuel Injection Map (Tags 86, 87, 88, 89 = 4 x 100 bytes = 400 bytes)
        let inj_tags = [0x86, 0x87, 0x88, 0x89];
        for (chunk_idx, &tag) in inj_tags.iter().enumerate() {
            if let Some(data) = records.get(&tag) {
                if data.len() >= 100 {
                    let start_row = chunk_idx * 5;
                    for r in 0..5 {
                        let row = start_row + r;
                        let offset = r * 20;
                        tune.inj_map[row].copy_from_slice(&data[offset..offset + 20]);
                    }
                }
            }
        }

        // 7. Base Fuel Map (Tags B0..B7 = 8 x 100 bytes = 800 bytes = 400 uint16 LE)
        let mut base_words = [0u16; 400];
        let mut words_loaded = 0;
        for tag in 0xB0..=0xB7 {
            if let Some(data) = records.get(&tag) {
                let words_in_chunk = data.len() / 2;
                for w in 0..words_in_chunk {
                    if words_loaded + w < 400 {
                        base_words[words_loaded + w] = u16::from_le_bytes([data[w * 2], data[w * 2 + 1]]);
                    }
                }
                words_loaded += words_in_chunk;
            }
        }
        if words_loaded >= 400 {
            for row in 0..20 {
                for col in 0..20 {
                    tune.base_fuel[row][col] = base_words[row * 20 + col];
                }
            }
        }

        // 8. Ignition Trailing Map (Tags 76, 77, 78, 79 = 4 x 100 bytes = 400 bytes)
        let trail_tags = [0x76, 0x77, 0x78, 0x79];
        let mut trail_map = [[0u8; 20]; 20];
        let mut has_trailing = false;
        for (chunk_idx, &tag) in trail_tags.iter().enumerate() {
            if let Some(data) = records.get(&tag) {
                if data.len() >= 100 {
                    let start_row = chunk_idx * 5;
                    for r in 0..5 {
                        let row = start_row + r;
                        let offset = r * 20;
                        trail_map[row].copy_from_slice(&data[offset..offset + 20]);
                        // If any value is non-zero, trailing is active
                        if data[offset..offset + 20].iter().any(|&b| b > 0) {
                            has_trailing = true;
                        }
                    }
                }
            }
        }
        if has_trailing || tune.platform.contains("13B") || tune.platform.contains("20B") {
            tune.ign_trailing = Some(trail_map);
        }

        // 9. Idle Settings & Rev Limit (Tag B8)
        if let Some(data) = records.get(&0xB8) {
            if data.len() >= 10 {
                let rev = u16::from_le_bytes([data[0], data[1]]);
                if rev > 2000 {
                    tune.rev_limit = Some(rev);
                }
                tune.idle_fuel_cut_recovery = Some(u16::from_le_bytes([data[2], data[3]]));
                tune.idle_ac = Some(u16::from_le_bytes([data[4], data[5]]));
                tune.idle_elec = Some(u16::from_le_bytes([data[6], data[7]]));
                tune.idle_normal = Some(u16::from_le_bytes([data[8], data[9]]));
            }
        }

        // 10. Rev Limit & Speed Limit fallback (Tag 90)
        if let Some(data) = records.get(&0x90) {
            if data.len() >= 6 {
                // Byte 0: speed limit in km/h
                tune.speed_limit = Some(data[0] as u16);
                // Byte 2: rev limit factor (* 50 RPM) if not loaded from B8
                if tune.rev_limit.is_none() {
                    tune.rev_limit = Some(data[2] as u16 * 50);
                }
            }
        }

        // 11. Injector Setup & Cylinder Trims (Tag 8D, 24 bytes)
        if let Some(data) = records.get(&0x8D) {
            tune.injectors_raw = Some(data.clone());
            if data.len() >= 24 {
                // Per-cylinder trim multipliers (uint16 LE, 32768 = 100.0%)
                for i in 0..6 {
                    let raw_trim = u16::from_le_bytes([data[i * 2], data[i * 2 + 1]]);
                    tune.inj_trims[i] = (raw_trim as f64 * 0.0030517578125).clamp(0.0, 300.0);
                }
                // Per-cylinder lag adjustments (uint16 LE, offset 32768, 0.004 ms/LSB)
                for i in 0..6 {
                    let raw_lag = u16::from_le_bytes([data[12 + i * 2], data[12 + i * 2 + 1]]);
                    tune.inj_lag_adj[i] = ((raw_lag as i32 - 32768) as f64 * 0.004).clamp(-10.0, 10.0);
                }
                // Primary / Secondary injector sizes and lag
                let pri_cc = u16::from_le_bytes([data[12], data[13]]);
                let sec_cc = u16::from_le_bytes([data[14], data[15]]);
                if (100..=3000).contains(&pri_cc) {
                    tune.inj_pri_cc = Some(pri_cc);
                }
                if (100..=3000).contains(&sec_cc) {
                    tune.inj_sec_cc = Some(sec_cc);
                }
                let pri_lag_raw = u16::from_le_bytes([data[16], data[17]]);
                if pri_lag_raw > 0 && pri_lag_raw < 10000 {
                    tune.inj_pri_lag = Some(pri_lag_raw as f64 * 0.004);
                }
                let sec_lag_raw = u16::from_le_bytes([data[18], data[19]]);
                if sec_lag_raw > 0 && sec_lag_raw < 10000 {
                    tune.inj_sec_lag = Some(sec_lag_raw as f64 * 0.004);
                }
            }
        }

        // 12. Cranking Fuel vs Coolant Temp (Tag 8E, 12 bytes = 6 x uint16 LE, 0.004 ms/LSB)
        // FC-Edit: 6;Const: -30, -10, 10, 30, 50, 80 C; &H8E, 11, -2, 2, 0.004
        // Stride -2 from offset 11: index 0 (-30C cold) is word 5 (bytes 10..11); index 5 (+80C warm) is word 0 (bytes 0..1).
        if let Some(data) = records.get(&0x8E) {
            tune.idle_raw = Some(data.clone());
            if data.len() >= 12 {
                for i in 0..6 {
                    tune.cranking_fuel[i] = u16::from_le_bytes([data[(5 - i) * 2], data[(5 - i) * 2 + 1]]) as f64 * 0.004;
                }
            }
        }

        // 13. Boost Control & Water Temp Fuel Enrichment (Tag 8F)
        // FC-Edit: 6;Const: -30, -10, 10, 30, 50, 80 C; &H8F, 6, -1, 1, 0.015625 (1.5625%)
        // Stride -1 from offset 6: index 0 (-30C cold) is byte 5; index 5 (+80C warm) is byte 0.
        if let Some(data) = records.get(&0x8F) {
            tune.boost_raw = Some(data.clone());
            if data.len() >= 6 {
                for i in 0..6 {
                    tune.clt_fuel_corr[i] = data[5 - i] as f64 * 1.5625;
                }
            }
            if data.len() >= 4 {
                tune.boost_target_1 = Some(data[0] as u16 * 10);
                tune.boost_duty_1 = Some(data[1]);
                tune.boost_target_2 = Some(data[2] as u16 * 10);
                tune.boost_duty_2 = Some(data[3]);
            }
        }
        if let Some(ab) = records.get(&0xAB) {
            if ab.len() >= 11 {
                tune.boost_target_1 = Some(ab[3] as u16 * 10);
                tune.boost_duty_1 = Some(ab[7]);
                tune.boost_target_2 = Some(ab[4] as u16 * 10);
                tune.boost_duty_2 = Some(ab[8]);
            }
        }

        // 14. Air Temp Fuel Trim (Tag 91, 8 bytes: 3 pairs of (Temp C = raw - 80, Corr % = raw * 0.78125))
        // FC-Edit: 33;&H91, 5, -2, 1, 1, -80; &H91, 6, -2, 1, 0.0078125 (0.78125%)
        // Stride -2: index 0 (lowest temp) is byte 4 (temp) and byte 5 (corr); index 2 is byte 0 and byte 1.
        if let Some(data) = records.get(&0x91) {
            if data.len() >= 6 {
                for i in 0..3 {
                    let temp_idx = 4 - i * 2;
                    let corr_idx = 5 - i * 2;
                    tune.iat_fuel_bins[i] = (data[temp_idx] as i16 - 80) as i8;
                    tune.iat_fuel_corr[i] = data[corr_idx] as f64 * 0.78125;
                }
            }
        }

        // 15. Injector Dead Time vs Battery Voltage (Tag 92, 12 bytes = 6 x uint16 LE, 0.004 ms/LSB)
        // FC-Edit: 86;Const: 6, 8, 10, 12, 14, 16 V; &H92, 11, -2, 2, 0.004
        // Stride -2 from offset 11: index 0 (6V) is word 5 (bytes 10..11); index 5 (16V) is word 0 (bytes 0..1).
        if let Some(data) = records.get(&0x92) {
            if data.len() >= 12 {
                for i in 0..6 {
                    tune.inj_lag_vs_bat[i] = u16::from_le_bytes([data[(5 - i) * 2], data[(5 - i) * 2 + 1]]) as f64 * 0.004;
                }
            }
        }

        // 16. Warmup Ignition Trim vs Coolant Temp (Tag 96, 4 bytes)
        // FC-Edit: 4;Const: -30, -10, 0, 60 C; &H96, 4, -1, 1, 1, 0, 0
        // Stride -1 from offset 4: index 0 (-30C) is byte 3; index 3 (60C) is byte 0.
        if let Some(data) = records.get(&0x96) {
            if data.len() >= 4 {
                for i in 0..4 {
                    tune.clt_ign_trim[i] = data[3 - i] as i8;
                }
            }
        }

        // 17. Ignition Dwell vs RPM (Tag 9B, 6 bytes)
        if let Some(data) = records.get(&0x9B) {
            if data.len() >= 6 {
                tune.ign_dwell.copy_from_slice(&data[0..6]);
            }
        }

        // 18. Trailing Ignition Dwell vs RPM (Tag 9E, 6 bytes, rotary)
        if let Some(data) = records.get(&0x9E) {
            if data.len() >= 6 {
                let mut dwell_trail = [0u8; 6];
                dwell_trail.copy_from_slice(&data[0..6]);
                tune.ign_dwell_trailing = Some(dwell_trail);
            }
        }

        // 19. Intake Air Temp Ignition Retard (Tag 9A, 6 bytes: 3 pairs of (Temp C = raw - 80, Retard deg = raw))
        // FC-Edit: 3;&H9A, 5, -2, 1, 1, -80; &H9A, 6, -2, 1, 1, 0, 0
        // Stride -2: index 0 (lowest temp) is byte 4 (temp) and byte 5 (retard); index 2 is byte 0 and byte 1.
        if let Some(data) = records.get(&0x9A) {
            if data.len() >= 6 {
                for i in 0..3 {
                    let temp_idx = (2 - i) * 2;
                    let trim_idx = (2 - i) * 2 + 1;
                    tune.iat_ign_bins[i] = (data[temp_idx] as i16 - 80) as i8;
                    tune.iat_ign_trim[i] = data[trim_idx] as i8;
                }
            }
        }

        // 20. Warning Thresholds (Tags A8 & A9)
        if let Some(data) = records.get(&0xA9) {
            if data.len() >= 2 {
                tune.knock_warn_level = Some(u16::from_le_bytes([data[0], data[1]]));
            }
        }
        if let Some(data) = records.get(&0xA8) {
            if !data.is_empty() {
                tune.inj_warn_duty = Some(data[0]);
            }
        }

        // 21. Function Select Switches (Tag D6, 85 bytes)
        if let Some(data) = records.get(&0xD6) {
            if data.len() >= 5 {
                tune.boost_ctrl_kit = data[0] != 0;
                tune.inj_warn_enabled = data[1] != 0;
                tune.knock_warn_enabled = data[2] != 0;
                tune.o2_feedback_enabled = data[3] != 0;
                tune.idle_ig_enabled = data[4] != 0;
            }
        }

        // 22. Acceleration Enrichment / Throttle Pump (Tag 93)
        if let Some(data) = records.get(&0x93) {
            if data.len() >= 25 {
                for i in 0..5 {
                    tune.throttle_pump_rpm[i] = data[4 - i] as u16 * 40;
                    tune.throttle_pump_inj[i] = u16::from_le_bytes([data[5 + (4 - i) * 2], data[6 + (4 - i) * 2]]) as f64 * 0.004;
                    tune.throttle_pump_decay[i] = u16::from_le_bytes([data[15 + (4 - i) * 2], data[16 + (4 - i) * 2]]) as f64 * 0.004;
                }
            }
        }

        // 23. dTPS Acceleration Enrichment (Tag 94)
        // FC-Edit: 3;&H94, 7, -3, 1, 0.0048828125; &H94, 8, -3, 2, 0.00390625
        // Stride -3 from offset 7/8: index 0 (lowest rate) is byte 6 (threshold) and bytes 7..8 (amount).
        if let Some(data) = records.get(&0x94) {
            if data.len() >= 9 {
                for i in 0..3 {
                    let th_idx = (2 - i) * 3;
                    let amt_idx = (2 - i) * 3 + 1;
                    tune.accel_dtps_threshold[i] = data[th_idx] as f64 * 0.0048828125;
                    tune.accel_dtps_amount[i] = u16::from_le_bytes([data[amt_idx], data[amt_idx + 1]]) as f64 * 0.00390625;
                }
            }
        }

        // 24. Acceleration Enrichment vs Coolant Temp (Tags BA & B9)
        if let Some(data) = records.get(&0xBA) {
            if data.len() >= 12 {
                for i in 0..6 {
                    tune.accel_clt_fuel[i] = data[i * 2] as f64 * 0.78125;
                }
            }
        }
        if let Some(data) = records.get(&0xB9) {
            if data.len() >= 12 {
                for i in 0..6 {
                    tune.accel_clt_duration[i] = u16::from_le_bytes([data[(5 - i) * 2], data[(5 - i) * 2 + 1]]) as f64 * 0.00390625;
                }
            }
        }

        // 25. Ignition vs TPS (Tag 99 or Tag BB)
        if let Some(data) = records.get(&0xBB).or_else(|| records.get(&0x99)) {
            if data.len() >= 8 {
                let mut trims = [0i8; 4];
                let is_bb = records.contains_key(&0xBB);
                for i in 0..4 {
                    let raw = data[(3 - i) * 2 + 1];
                    trims[i] = if is_bb {
                        (raw as i16 - 128) as i8
                    } else {
                        raw as i8
                    };
                }
                tune.ign_vs_tps = Some(trims);
            }
        }

        // 26. MAP / PIM Sensor Calibration (Tags BC & CB)
        if let Some(data) = records.get(&0xBC) {
            if data.len() >= 20 {
                for i in 0..5 {
                    let raw_scale = u16::from_le_bytes([data[i * 4], data[i * 4 + 1]]);
                    tune.pim_scale[i] = raw_scale;
                    tune.pim_offset[i] = u16::from_le_bytes([data[i * 4 + 2], data[i * 4 + 3]]);
                }
            }
        }
        if let Some(data) = records.get(&0xCB) {
            if !data.is_empty() {
                tune.pim_select = data[0];
            }
        }

        // 27. Airflow Meter Warning & Custom Curve (Tags AA & CE)
        if let Some(data) = records.get(&0xAA) {
            if data.len() >= 3 {
                tune.airflow_warn_volts = Some(u16::from_le_bytes([data[1], data[2]]) as f64 * 0.00390625);
            }
        }
        if let Some(data) = records.get(&0xCE) {
            if !data.is_empty() {
                tune.airflow_meter_select = data[0];
            }
            if data.len() >= 107 {
                let mut curve = [0.0f64; 8];
                for (i, val) in curve.iter_mut().enumerate() {
                    let off = 91 + i * 2;
                    *val = u16::from_le_bytes([data[off], data[off + 1]]) as f64 * 0.1;
                }
                tune.airflow_custom_curve = Some(curve);
            }
        }

        // 28. Rotary 13B-REW Parameters (Tags 7C, 7D, 7B, 7E, 7F, 9F)
        if let Some(data) = records.get(&0x7C) {
            if data.len() >= 9 {
                tune.turbo_trans_rpm = Some([
                    u16::from_le_bytes([data[1], data[2]]),
                    u16::from_le_bytes([data[4], data[5]]),
                    u16::from_le_bytes([data[7], data[8]]),
                ]);
            }
        }
        if let Some(data) = records.get(&0x7D) {
            if data.len() >= 6 {
                tune.turbo_trans_duty = Some([data[3], data[4], data[5]]);
            }
        }
        if let Some(data) = records.get(&0x7B) {
            if data.len() >= 4 {
                tune.staged_inj_pim = Some([
                    u16::from_le_bytes([data[0], data[1]]),
                    u16::from_le_bytes([data[0], data[1]]),
                    u16::from_le_bytes([data[0], data[1]]),
                ]);
                tune.staged_inj_rpm = Some([
                    u16::from_le_bytes([data[2], data[3]]),
                    u16::from_le_bytes([data[2], data[3]]),
                    u16::from_le_bytes([data[2], data[3]]),
                ]);
            }
        }
        if let Some(data) = records.get(&0x7E) {
            if data.len() >= 6 {
                tune.staged_fuel_clt = Some([
                    data[1] as f64 * 0.0078125,
                    data[3] as f64 * 0.0078125,
                    data[5] as f64 * 0.0078125,
                ]);
            }
        }
        if let Some(data) = records.get(&0x7F) {
            if data.len() >= 3 {
                tune.staged_fuel_iat = Some([
                    data[0] as f64,
                    data[1] as f64,
                    data[2] as f64,
                ]);
            }
        }
        if let Some(data) = records.get(&0x9F) {
            if data.len() >= 12 {
                let mut lag = [0.0f64; 6];
                for i in 0..6 {
                    lag[i] = u16::from_le_bytes([data[i * 2], data[i * 2 + 1]]) as f64 * 0.004;
                }
                tune.inj_sec_lag_vs_bat = Some(lag);
            }
        }

        // 29. Start Fuel Decay & Decel Fuel Cut (Tags 98, 9A)
        if let Some(data) = records.get(&0x98) {
            if data.len() >= 4 {
                tune.start_fuel_decay = [
                    u16::from_le_bytes([data[0], data[1]]) as f64 * 0.004,
                    u16::from_le_bytes([data[2], data[3]]) as f64 * 0.004,
                ];
            }
        }
        if let Some(data) = records.get(&0x9A) {
            if data.len() >= 6 {
                tune.decel_fuel_cut_clt = [
                    (data[0] as i16 - 80) as i8,
                    (data[2] as i16 - 80) as i8,
                    (data[4] as i16 - 80) as i8,
                ];
            }
        }

        // 30. Boost Control Kit Solenoid Duty (Tag D5)
        if let Some(data) = records.get(&0xD5) {
            if data.len() >= 12 {
                tune.boost_ctrl_start_duty = Some(data[10]);
                tune.boost_ctrl_drop = Some(data[11]);
            }
        }

        Ok(tune)
    }

    /// Serialize this tune to the FC-Edit .dat file format (with standard checksums)
    pub fn to_dat_string(&self) -> String {
        let mut output = String::new();

        // 1. Output UI headers if present
        for header in &self.ui_headers {
            output.push_str(header);
            output.push_str("\r\n");
        }

        // Assemble updated records map
        let mut records = self.raw_records.clone();

        // Update Platform (F3)
        let mut f3_bytes = Vec::new();
        f3_bytes.push(b' ');
        f3_bytes.extend_from_slice(self.platform.as_bytes());
        f3_bytes.push(b' ');
        records.insert(0xF3, f3_bytes);

        // Update Platform ID (F4)
        if !self.platform_id.is_empty() {
            records.insert(0xF4, self.platform_id.clone());
        }

        // Update Version (F5)
        let mut f5_bytes = self.version.as_bytes().to_vec();
        if !f5_bytes.ends_with(b" ") {
            f5_bytes.push(b' ');
        }
        records.insert(0xF5, f5_bytes);

        // Update Axis (8A)
        let mut axis_data = vec![0u8; 80];
        for i in 0..20 {
            let load_bytes = self.load_bins[i].to_le_bytes();
            axis_data[i * 2] = load_bytes[0];
            axis_data[i * 2 + 1] = load_bytes[1];

            let rpm_bytes = self.rpm_bins[i].to_le_bytes();
            axis_data[40 + i * 2] = rpm_bytes[0];
            axis_data[40 + i * 2 + 1] = rpm_bytes[1];
        }
        records.insert(0x8A, axis_data);

        // Update Ignition Leading (81..84)
        let ign_tags = [0x81, 0x82, 0x83, 0x84];
        for (chunk_idx, &tag) in ign_tags.iter().enumerate() {
            let mut chunk = vec![0u8; 100];
            let start_row = chunk_idx * 5;
            for r in 0..5 {
                let row = start_row + r;
                let offset = r * 20;
                chunk[offset..offset + 20].copy_from_slice(&self.ign_leading[row]);
            }
            records.insert(tag, chunk);
        }

        // Update Fuel Injection Map (86..89)
        let inj_tags = [0x86, 0x87, 0x88, 0x89];
        for (chunk_idx, &tag) in inj_tags.iter().enumerate() {
            let mut chunk = vec![0u8; 100];
            let start_row = chunk_idx * 5;
            for r in 0..5 {
                let row = start_row + r;
                let offset = r * 20;
                chunk[offset..offset + 20].copy_from_slice(&self.inj_map[row]);
            }
            records.insert(tag, chunk);
        }

        // Update Base Fuel Map (B0..B7)
        let mut base_words = [0u16; 400];
        for row in 0..20 {
            for col in 0..20 {
                base_words[row * 20 + col] = self.base_fuel[row][col];
            }
        }
        for (chunk_idx, tag) in (0xB0..=0xB7).enumerate() {
            let mut chunk = vec![0u8; 100];
            let start_word = chunk_idx * 50;
            for w in 0..50 {
                let bytes = base_words[start_word + w].to_le_bytes();
                chunk[w * 2] = bytes[0];
                chunk[w * 2 + 1] = bytes[1];
            }
            records.insert(tag, chunk);
        }

        // Update Trailing Ignition if present (76..79)
        if let Some(trailing) = &self.ign_trailing {
            let trail_tags = [0x76, 0x77, 0x78, 0x79];
            for (chunk_idx, &tag) in trail_tags.iter().enumerate() {
                let mut chunk = vec![0u8; 100];
                let start_row = chunk_idx * 5;
                for r in 0..5 {
                    let row = start_row + r;
                    let offset = r * 20;
                    chunk[offset..offset + 20].copy_from_slice(&trailing[row]);
                }
                records.insert(tag, chunk);
            }
        }

        // Update Idle Settings & Rev Limit (B8)
        if let (Some(rev), Some(fc), Some(ac), Some(el), Some(norm)) = (
            self.rev_limit,
            self.idle_fuel_cut_recovery,
            self.idle_ac,
            self.idle_elec,
            self.idle_normal,
        ) {
            let mut b8 = records.get(&0xB8).cloned().unwrap_or_else(|| vec![0u8; 14]);
            if b8.len() >= 10 {
                b8[0..2].copy_from_slice(&rev.to_le_bytes());
                b8[2..4].copy_from_slice(&fc.to_le_bytes());
                b8[4..6].copy_from_slice(&ac.to_le_bytes());
                b8[6..8].copy_from_slice(&el.to_le_bytes());
                b8[8..10].copy_from_slice(&norm.to_le_bytes());
                records.insert(0xB8, b8);
            }
        }

        // Update Rev/Speed limits fallback (90)
        if let Some(spd) = self.speed_limit {
            let mut t90 = records.get(&0x90).cloned().unwrap_or_else(|| vec![0u8; 6]);
            if !t90.is_empty() {
                t90[0] = spd as u8;
                if let Some(rev) = self.rev_limit {
                    if t90.len() >= 3 {
                        t90[2] = (rev / 50) as u8;
                    }
                }
                records.insert(0x90, t90);
            }
        }

        // Update Function Select Switches (D6)
        let mut d6 = records.get(&0xD6).cloned().unwrap_or_else(|| vec![0u8; 85]);
        if d6.len() >= 5 {
            d6[0] = if self.boost_ctrl_kit { 0xFF } else { 0x00 };
            d6[1] = if self.inj_warn_enabled { 0xFF } else { 0x00 };
            d6[2] = if self.knock_warn_enabled { 0xFF } else { 0x00 };
            d6[3] = if self.o2_feedback_enabled { 0xFF } else { 0x00 };
            d6[4] = if self.idle_ig_enabled { 0xFF } else { 0x00 };
            records.insert(0xD6, d6);
        }

        // Update Cranking Fuel vs CLT (8E)
        let mut e8 = records.get(&0x8E).cloned().unwrap_or_else(|| vec![0u8; 12]);
        if e8.len() >= 12 {
            for i in 0..6 {
                let val_raw = (self.cranking_fuel[i] / 0.004).round() as u16;
                e8[(5 - i) * 2..(5 - i) * 2 + 2].copy_from_slice(&val_raw.to_le_bytes());
            }
            records.insert(0x8E, e8);
        }

        // Update Water Temp Fuel Correction (8F)
        let mut t8f = records.get(&0x8F).cloned().unwrap_or_else(|| vec![0u8; 14]);
        if t8f.len() >= 6 {
            for i in 0..6 {
                t8f[5 - i] = (self.clt_fuel_corr[i] / 1.5625).round().clamp(0.0, 255.0) as u8;
            }
            records.insert(0x8F, t8f);
        }

        // Update Air Temp Fuel Trim (91)
        let mut t91 = records.get(&0x91).cloned().unwrap_or_else(|| vec![0u8; 8]);
        if t91.len() >= 6 {
            for i in 0..3 {
                let temp_idx = 4 - i * 2;
                let corr_idx = 5 - i * 2;
                t91[temp_idx] = (self.iat_fuel_bins[i] as i16 + 80).clamp(0, 255) as u8;
                t91[corr_idx] = (self.iat_fuel_corr[i] / 0.78125).round().clamp(0.0, 255.0) as u8;
            }
            records.insert(0x91, t91);
        }

        // Update Injector Dead Time vs Battery Voltage (92)
        let mut t92 = records.get(&0x92).cloned().unwrap_or_else(|| vec![0u8; 12]);
        if t92.len() >= 12 {
            for i in 0..6 {
                let val_raw = (self.inj_lag_vs_bat[i] / 0.004).round() as u16;
                t92[(5 - i) * 2..(5 - i) * 2 + 2].copy_from_slice(&val_raw.to_le_bytes());
            }
            records.insert(0x92, t92);
        }

        // Update Secondary Injector Dead Time vs Battery Voltage (9F)
        if let Some(sec_lag) = &self.inj_sec_lag_vs_bat {
            let mut t9f = records.get(&0x9F).cloned().unwrap_or_else(|| vec![0u8; 12]);
            if t9f.len() >= 12 {
                for i in 0..6 {
                    let val_raw = (sec_lag[i] / 0.004).round() as u16;
                    t9f[(5 - i) * 2..(5 - i) * 2 + 2].copy_from_slice(&val_raw.to_le_bytes());
                }
                records.insert(0x9F, t9f);
            }
        }

        // Update Warmup Ignition Trim vs Coolant Temp (96)
        let mut t96 = records.get(&0x96).cloned().unwrap_or_else(|| vec![0u8; 4]);
        if t96.len() >= 4 {
            for i in 0..4 {
                t96[3 - i] = self.clt_ign_trim[i] as u8;
            }
            records.insert(0x96, t96);
        }

        // Update Intake Air Temp Ignition Retard (9A)
        let mut t9a = records.get(&0x9A).cloned().unwrap_or_else(|| vec![0u8; 6]);
        if t9a.len() >= 6 {
            for i in 0..3 {
                let temp_idx = (2 - i) * 2;
                let trim_idx = (2 - i) * 2 + 1;
                t9a[temp_idx] = (self.iat_ign_bins[i] as i16 + 80).clamp(0, 255) as u8;
                t9a[trim_idx] = self.iat_ign_trim[i] as u8;
            }
            records.insert(0x9A, t9a);
        }

        // Update Ignition Dwell vs RPM (9B)
        records.insert(0x9B, self.ign_dwell.to_vec());

        // Update Trailing Ignition Dwell (9E)
        if let Some(dwell_trailing) = &self.ign_dwell_trailing {
            records.insert(0x9E, dwell_trailing.to_vec());
        }

        // Update Warning Thresholds (A8, A9)
        if let Some(duty) = self.inj_warn_duty {
            let mut a8 = records.get(&0xA8).cloned().unwrap_or_else(|| vec![0u8; 4]);
            if !a8.is_empty() {
                a8[0] = duty;
                records.insert(0xA8, a8);
            }
        }
        if let Some(knock) = self.knock_warn_level {
            let mut a9 = records.get(&0xA9).cloned().unwrap_or_else(|| vec![0u8; 4]);
            if a9.len() >= 2 {
                a9[0..2].copy_from_slice(&knock.to_le_bytes());
                records.insert(0xA9, a9);
            }
        }

        // Update Throttle Pump / Tip-in (93)
        let mut t93 = records.get(&0x93).cloned().unwrap_or_else(|| vec![0u8; 25]);
        if t93.len() >= 25 {
            for i in 0..5 {
                t93[4 - i] = (self.throttle_pump_rpm[i] / 40) as u8;
                let inj_raw = (self.throttle_pump_inj[i] / 0.004).round() as u16;
                t93[5 + (4 - i) * 2..5 + (4 - i) * 2 + 2].copy_from_slice(&inj_raw.to_le_bytes());
                let dec_raw = (self.throttle_pump_decay[i] / 0.004).round() as u16;
                t93[15 + (4 - i) * 2..15 + (4 - i) * 2 + 2].copy_from_slice(&dec_raw.to_le_bytes());
            }
            records.insert(0x93, t93);
        }

        // Update dTPS Accel (94)
        let mut t94 = records.get(&0x94).cloned().unwrap_or_else(|| vec![0u8; 9]);
        if t94.len() >= 9 {
            for i in 0..3 {
                let th_idx = (2 - i) * 3;
                let amt_idx = (2 - i) * 3 + 1;
                t94[th_idx] = (self.accel_dtps_threshold[i] / 0.0048828125).round().clamp(0.0, 255.0) as u8;
                let amt_raw = (self.accel_dtps_amount[i] / 0.00390625).round().clamp(0.0, 65535.0) as u16;
                t94[amt_idx..amt_idx + 2].copy_from_slice(&amt_raw.to_le_bytes());
            }
            records.insert(0x94, t94);
        }

        // Update Accel Fuel vs CLT (BA)
        let mut tba = records.get(&0xBA).cloned().unwrap_or_else(|| vec![0u8; 12]);
        if tba.len() >= 12 {
            for i in 0..6 {
                tba[i * 2] = (self.accel_clt_fuel[i] / 0.78125).round().clamp(0.0, 255.0) as u8;
            }
            records.insert(0xBA, tba);
        }

        // Update Accel Duration vs CLT (B9)
        let mut tb9 = records.get(&0xB9).cloned().unwrap_or_else(|| vec![0u8; 12]);
        if tb9.len() >= 12 {
            for i in 0..6 {
                let dur = (self.accel_clt_duration[i] / 0.00390625).round().clamp(0.0, 65535.0) as u16;
                tb9[(5 - i) * 2..(5 - i) * 2 + 2].copy_from_slice(&dur.to_le_bytes());
            }
            records.insert(0xB9, tb9);
        }

        // Update Ign vs TPS (BB or 99)
        if let Some(trims) = &self.ign_vs_tps {
            if records.contains_key(&0xBB) {
                let mut tbb = records.get(&0xBB).cloned().unwrap_or_else(|| vec![0u8; 8]);
                if tbb.len() >= 8 {
                    for i in 0..4 {
                        tbb[(3 - i) * 2 + 1] = (trims[i] as i16 + 128).clamp(0, 255) as u8;
                    }
                    records.insert(0xBB, tbb);
                }
            } else {
                let mut t99 = records.get(&0x99).cloned().unwrap_or_else(|| vec![0u8; 8]);
                if t99.len() >= 8 {
                    for i in 0..4 {
                        t99[(3 - i) * 2 + 1] = trims[i] as u8;
                    }
                    records.insert(0x99, t99);
                }
            }
        }

        // Update PIM Calibration (BC)
        let mut tbc = records.get(&0xBC).cloned().unwrap_or_else(|| vec![0u8; 20]);
        if tbc.len() >= 20 {
            for i in 0..5 {
                tbc[i * 4..i * 4 + 2].copy_from_slice(&self.pim_scale[i].to_le_bytes());
                tbc[i * 4 + 2..i * 4 + 4].copy_from_slice(&self.pim_offset[i].to_le_bytes());
            }
            records.insert(0xBC, tbc);
        }

        // Update PIM Select (CB)
        if let Some(tcb) = records.get_mut(&0xCB) {
            if !tcb.is_empty() {
                tcb[0] = self.pim_select;
            }
        }

        // Update Airflow Warning (AA)
        if let Some(volts) = self.airflow_warn_volts {
            let mut taa = records.get(&0xAA).cloned().unwrap_or_else(|| vec![0u8; 3]);
            if taa.len() >= 3 {
                let raw = (volts / 0.00390625).round() as u16;
                taa[1..3].copy_from_slice(&raw.to_le_bytes());
                records.insert(0xAA, taa);
            }
        }

        // Update Airflow Custom Curve & Select (CE)
        if let Some(tce) = records.get_mut(&0xCE) {
            if !tce.is_empty() {
                tce[0] = self.airflow_meter_select;
            }
            if let Some(curve) = &self.airflow_custom_curve {
                if tce.len() >= 107 {
                    for (i, &val) in curve.iter().enumerate() {
                        let off = 91 + i * 2;
                        let raw = (val / 0.1).round() as u16;
                        tce[off..off + 2].copy_from_slice(&raw.to_le_bytes());
                    }
                }
            }
        }

        // Update Rotary Parameters (7C, 7D, 7E, 7F, 9F)
        if let Some(rpm) = &self.turbo_trans_rpm {
            let mut t7c = records.get(&0x7C).cloned().unwrap_or_else(|| vec![0u8; 9]);
            if t7c.len() >= 9 {
                t7c[1..3].copy_from_slice(&rpm[0].to_le_bytes());
                t7c[4..6].copy_from_slice(&rpm[1].to_le_bytes());
                t7c[7..9].copy_from_slice(&rpm[2].to_le_bytes());
                records.insert(0x7C, t7c);
            }
        }
        if let Some(duty) = &self.turbo_trans_duty {
            let mut t7d = records.get(&0x7D).cloned().unwrap_or_else(|| vec![0u8; 6]);
            if t7d.len() >= 6 {
                t7d[3] = duty[0];
                t7d[4] = duty[1];
                t7d[5] = duty[2];
                records.insert(0x7D, t7d);
            }
        }
        if let Some(clt) = &self.staged_fuel_clt {
            let mut t7e = records.get(&0x7E).cloned().unwrap_or_else(|| vec![0u8; 6]);
            if t7e.len() >= 6 {
                t7e[1] = (clt[0] / 0.0078125).round().clamp(0.0, 255.0) as u8;
                t7e[3] = (clt[1] / 0.0078125).round().clamp(0.0, 255.0) as u8;
                t7e[5] = (clt[2] / 0.0078125).round().clamp(0.0, 255.0) as u8;
                records.insert(0x7E, t7e);
            }
        }
        if let Some(iat) = &self.staged_fuel_iat {
            let mut t7f = records.get(&0x7F).cloned().unwrap_or_else(|| vec![0u8; 3]);
            if t7f.len() >= 3 {
                t7f[0] = iat[0].round().clamp(0.0, 255.0) as u8;
                t7f[1] = iat[1].round().clamp(0.0, 255.0) as u8;
                t7f[2] = iat[2].round().clamp(0.0, 255.0) as u8;
                records.insert(0x7F, t7f);
            }
        }
        if let Some(lag) = &self.inj_sec_lag_vs_bat {
            let mut t9f = records.get(&0x9F).cloned().unwrap_or_else(|| vec![0u8; 12]);
            if t9f.len() >= 12 {
                for i in 0..6 {
                    let val_raw = (lag[i] / 0.004).round() as u16;
                    t9f[i * 2..i * 2 + 2].copy_from_slice(&val_raw.to_le_bytes());
                }
                records.insert(0x9F, t9f);
            }
        }

        // Update Start Fuel Decay (98)
        let mut t98 = records.get(&0x98).cloned().unwrap_or_else(|| vec![0u8; 4]);
        if t98.len() >= 4 {
            let r0 = (self.start_fuel_decay[0] / 0.004).round() as u16;
            t98[0..2].copy_from_slice(&r0.to_le_bytes());
            let r1 = (self.start_fuel_decay[1] / 0.004).round() as u16;
            t98[2..4].copy_from_slice(&r1.to_le_bytes());
            records.insert(0x98, t98);
        }

        // Update Decel Fuel Cut (9A)
        let mut t9a = records.get(&0x9A).cloned().unwrap_or_else(|| vec![0u8; 6]);
        if t9a.len() >= 6 {
            t9a[0] = (self.decel_fuel_cut_clt[0] as i16 + 80) as u8;
            t9a[2] = (self.decel_fuel_cut_clt[1] as i16 + 80) as u8;
            t9a[4] = (self.decel_fuel_cut_clt[2] as i16 + 80) as u8;
            records.insert(0x9A, t9a);
        }

        // Update Boost Control Kit Solenoid Settings (D5)
        if let Some(d5) = records.get_mut(&0xD5) {
            if d5.len() >= 12 {
                if let Some(start) = self.boost_ctrl_start_duty {
                    d5[10] = start;
                }
                if let Some(drop) = self.boost_ctrl_drop {
                    d5[11] = drop;
                }
            }
        }

        // Sort tags in canonical order (matching FC-Edit save order)
        let mut sorted_tags: Vec<u8> = records.keys().copied().collect();
        sorted_tags.sort();

        for tag in sorted_tags {
            if let Some(payload) = records.get(&tag) {
                let line = format_dat_line(tag, payload);
                output.push_str(&line);
                output.push_str("\r\n");
            }
        }

        output
    }

    /// Save this tune to a .dat file
    pub fn save_to_file<P: AsRef<Path>>(&self, path: P) -> io::Result<()> {
        let content = self.to_dat_string();
        fs::write(path, content)
    }

    /// Alias for `save_to_file` matching `TuneFile::save`
    pub fn save<P: AsRef<Path>>(&self, path: P) -> io::Result<()> {
        self.save_to_file(path)
    }

    /// Convert the 20x20 ignition leading map into a 2D float matrix (degrees BTDC)
    pub fn ign_leading_to_floats(&self) -> Vec<Vec<f64>> {
        self.ign_leading
            .iter()
            .map(|row| row.iter().map(|&v| v as f64).collect())
            .collect()
    }

    /// Convert the 20x20 fuel injection map into a 2D float matrix (percentage: 128 = 100.0%)
    pub fn inj_map_to_floats(&self) -> Vec<Vec<f64>> {
        self.inj_map
            .iter()
            .map(|row| row.iter().map(|&v| (v as f64 / 128.0) * 100.0).collect())
            .collect()
    }

    /// Convert the 20x20 base fuel map into a 2D float matrix (pulse width in ms: 0.004 ms/bit)
    pub fn base_fuel_to_floats(&self) -> Vec<Vec<f64>> {
        self.base_fuel
            .iter()
            .map(|row| row.iter().map(|&v| v as f64 * 0.004).collect())
            .collect()
    }

    /// Convert the 20x20 trailing ignition map into a 2D float matrix
    pub fn ign_trailing_to_floats(&self) -> Option<Vec<Vec<f64>>> {
        self.ign_trailing.as_ref().map(|trailing| {
            trailing
                .iter()
                .map(|row| row.iter().map(|&v| v as f64).collect())
                .collect()
        })
    }
}

/// Compute FC-Edit line checksum byte for a tag and payload:
/// `(0x02 + tag + payload.len() + sum(payload) + checksum) & 0xFF == 0xFF`
pub fn compute_dat_checksum(tag: u8, payload: &[u8]) -> u8 {
    let sum: u32 = 2 + tag as u32 + payload.len() as u32 + payload.iter().map(|&b| b as u32).sum::<u32>();
    (0xFF - (sum & 0xFF)) as u8
}

/// Format a tag and payload into an ASCII line with trailing checksum
pub fn format_dat_line(tag: u8, payload: &[u8]) -> String {
    let checksum = compute_dat_checksum(tag, payload);
    let mut line = format!("{:02X}", tag);
    for &b in payload {
        line.push_str(&format!("{:02X}", b));
    }
    line.push_str(&format!("{:02X}", checksum));
    line
}

/// Helper to decode an ASCII hex string into raw bytes
fn hex_to_bytes(hex_str: &str) -> Result<Vec<u8>, String> {
    if !hex_str.len().is_multiple_of(2) {
        return Err(format!("Hex string length {} is not even", hex_str.len()));
    }
    let mut bytes = Vec::with_capacity(hex_str.len() / 2);
    for i in (0..hex_str.len()).step_by(2) {
        let byte = u8::from_str_radix(&hex_str[i..i + 2], 16)
            .map_err(|e| format!("Byte at {}: {}", i, e))?;
        bytes.push(byte);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_newestdyno_dat() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../powerfc/newestdyno.dat");
        if !Path::new(path).exists() {
            eprintln!("Skipping test: {} not found", path);
            return;
        }

        let tune = PowerFcTune::from_file(path).expect("Failed to parse newestdyno.dat");
        assert_eq!(tune.platform, "3S-GTE");
        assert_eq!(tune.version, "1.61");
        assert_eq!(tune.platform_id, vec![0x04]);

        // Verify axis
        assert_eq!(tune.rpm_bins[0], 400);
        assert_eq!(tune.rpm_bins[19], 8000);
        assert_eq!(tune.load_bins[0], 3500);
        assert_eq!(tune.load_bins[19], 30000);

        // Verify leading ignition map shape and values
        assert_eq!(tune.ign_leading[0][0], 12); // Row 0 Col 0 = 12 deg
        assert_eq!(tune.ign_leading[4][0], 30); // Row 4 (2000 RPM) cruise = 30 deg (0x1E)

        // Verify inj map
        assert_eq!(tune.inj_map[0][0], 123); // 0x7B
        assert_eq!(tune.inj_map[0][7], 128); // 0x80 = 100%

        // Verify base fuel
        assert_eq!(tune.base_fuel[0][0], 220); // 0x00DC -> 220 * 0.004 = 0.88 ms

        // Verify corrected curve orientations and values
        // Cranking: cold (-30C) receives 21.0 ms, warm (+80C) receives 7.0 ms
        assert!((tune.cranking_fuel[0] - 21.0).abs() < 0.01);
        assert!((tune.cranking_fuel[5] - 7.0).abs() < 0.01);

        // Water temp fuel correction: cold (-30C) is ~148.4%, warm (+80C) is 100.0%
        assert!((tune.clt_fuel_corr[0] - 148.4375).abs() < 0.01);
        assert!((tune.clt_fuel_corr[5] - 100.0).abs() < 0.01);

        // Injector lag vs Battery voltage: 6V is 3.00 ms, 16V is 0.804 ms
        assert!((tune.inj_lag_vs_bat[0] - 3.00).abs() < 0.01);
        assert!((tune.inj_lag_vs_bat[5] - 0.804).abs() < 0.01);

        // Water temp ignition advance: cold (-30C) is 12 deg, warm (+60C) is 0 deg
        assert_eq!(tune.clt_ign_trim, [12, 6, 3, 0]);

        // Air temp fuel correction: bins are ascending [60, 70, 80 C]
        assert_eq!(tune.iat_fuel_bins, [60, 70, 80]);
        assert!((tune.iat_fuel_corr[0] - 100.0).abs() < 0.01);
        assert!((tune.iat_fuel_corr[2] - 107.8125).abs() < 0.01);

        // Air temp ignition retard: bins are ascending [50, 60, 70 C], retard is [0, 3, 5 deg]
        assert_eq!(tune.iat_ign_bins, [50, 60, 70]);
        assert_eq!(tune.iat_ign_trim, [0, 3, 5]);

        // Throttle pump tip-in: RPM bins are ascending [1000, 2000, 3000, 4000, 5000]
        assert_eq!(tune.throttle_pump_rpm, [1000, 2000, 3000, 4000, 5000]);

        // dTPS Accel: thresholds are ascending ~[0.029, 0.161, 0.293] V/s
        assert!(tune.accel_dtps_threshold[0] < tune.accel_dtps_threshold[1]);
        assert!(tune.accel_dtps_threshold[1] < tune.accel_dtps_threshold[2]);
        assert!((tune.accel_dtps_threshold[0] - 0.0293).abs() < 0.001);
        assert!((tune.accel_dtps_threshold[2] - 0.2930).abs() < 0.001);
    }

    #[test]
    fn test_parse_sample_13b_rew() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../powerfc/samples/sample 13B-REW v5.08.dat"
        );
        if !Path::new(path).exists() {
            eprintln!("Skipping test: {} not found", path);
            return;
        }

        let tune = PowerFcTune::from_file(path).expect("Failed to parse sample 13B-REW");
        assert!(tune.platform.contains("13B-REW"));
        assert_eq!(tune.version, "5.08");

        // Rotary should have trailing ignition
        assert!(tune.ign_trailing.is_some(), "13B-REW must have trailing ignition map");
        let trailing = tune.ign_trailing.unwrap();
        assert_eq!(trailing[0][0], 0x21); // 33 deg
    }

    #[test]
    fn test_round_trip_serialization() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../powerfc/newestdyno.dat");
        if !Path::new(path).exists() {
            return;
        }

        let tune1 = PowerFcTune::from_file(path).unwrap();
        let dat_str = tune1.to_dat_string();
        let tune2 = PowerFcTune::from_str(&dat_str).unwrap();

        assert_eq!(tune1.platform, tune2.platform);
        assert_eq!(tune1.version, tune2.version);
        assert_eq!(tune1.load_bins, tune2.load_bins);
        assert_eq!(tune1.rpm_bins, tune2.rpm_bins);
        assert_eq!(tune1.ign_leading, tune2.ign_leading);
        assert_eq!(tune1.inj_map, tune2.inj_map);
        assert_eq!(tune1.base_fuel, tune2.base_fuel);
    }

    #[test]
    fn test_all_sample_dats_round_trip() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/src/protocol/powerfc/sample_dats");
        if !Path::new(dir).exists() {
            return;
        }

        let entries = std::fs::read_dir(dir).expect("Failed to read sample_dats directory");
        let mut count = 0;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) == Some("dat") {
                let tune1 = PowerFcTune::from_file(&path)
                    .unwrap_or_else(|e| panic!("Failed to parse {}: {}", path.display(), e));
                let dat_str = tune1.to_dat_string();
                let tune2 = PowerFcTune::from_str(&dat_str)
                    .unwrap_or_else(|e| panic!("Failed to reparse {}: {}", path.display(), e));

                assert_eq!(tune1.platform, tune2.platform, "Platform mismatch in {}", path.display());
                assert_eq!(tune1.version, tune2.version, "Version mismatch in {}", path.display());
                assert_eq!(tune1.load_bins, tune2.load_bins, "Load bins mismatch in {}", path.display());
                assert_eq!(tune1.rpm_bins, tune2.rpm_bins, "RPM bins mismatch in {}", path.display());
                assert_eq!(tune1.ign_leading, tune2.ign_leading, "Ignition mismatch in {}", path.display());
                assert_eq!(tune1.inj_map, tune2.inj_map, "Inj map mismatch in {}", path.display());
                assert_eq!(tune1.base_fuel, tune2.base_fuel, "Base fuel mismatch in {}", path.display());
                assert_eq!(tune1.iat_fuel_bins, tune2.iat_fuel_bins, "IAT fuel bins mismatch in {}", path.display());
                assert_eq!(tune1.clt_ign_trim, tune2.clt_ign_trim, "CLT ign mismatch in {}", path.display());
                assert_eq!(tune1.iat_ign_bins, tune2.iat_ign_bins, "IAT ign bins mismatch in {}", path.display());
                assert_eq!(tune1.iat_ign_trim, tune2.iat_ign_trim, "IAT ign trim mismatch in {}", path.display());
                assert_eq!(tune1.throttle_pump_rpm, tune2.throttle_pump_rpm, "Throttle pump RPM mismatch in {}", path.display());

                for i in 0..6 {
                    assert!((tune1.cranking_fuel[i] - tune2.cranking_fuel[i]).abs() < 0.01);
                    assert!((tune1.clt_fuel_corr[i] - tune2.clt_fuel_corr[i]).abs() < 1.6);
                    assert!((tune1.accel_clt_fuel[i] - tune2.accel_clt_fuel[i]).abs() < 0.8);
                    assert!((tune1.accel_clt_duration[i] - tune2.accel_clt_duration[i]).abs() < 0.01);
                }
                for i in 0..3 {
                    assert!((tune1.iat_fuel_corr[i] - tune2.iat_fuel_corr[i]).abs() < 0.8);
                    assert!((tune1.accel_dtps_threshold[i] - tune2.accel_dtps_threshold[i]).abs() < 0.01);
                    assert!((tune1.accel_dtps_amount[i] - tune2.accel_dtps_amount[i]).abs() < 0.01);
                }

                // Verify idempotent serialization: tune2 serialized should match dat_str
                let dat_str2 = tune2.to_dat_string();
                if dat_str != dat_str2 {
                    let lines1: Vec<&str> = dat_str.lines().collect();
                    let lines2: Vec<&str> = dat_str2.lines().collect();
                    for (idx, (l1, l2)) in lines1.iter().zip(lines2.iter()).enumerate() {
                        if l1 != l2 {
                            panic!("Mismatch at line {} in {}:\n  L1: {}\n  L2: {}", idx, path.display(), l1, l2);
                        }
                    }
                    if lines1.len() != lines2.len() {
                        panic!("Line count mismatch in {}: {} vs {}", path.display(), lines1.len(), lines2.len());
                    }
                }
                count += 1;
            }
        }
        assert!(count >= 15, "Expected to test at least 15 sample .dat calibrations, tested {}", count);
    }
}
