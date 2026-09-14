//! Built-in Apexi Power FC Platform Calibrations and Templates
//!
//! Provides authentic factory baseline calibrations extracted from Apexi Power FC
//! ROM definitions for all major JDM platforms.

use serde::{Deserialize, Serialize};
use super::dat_file::PowerFcTune;

/// Power FC vehicle and engine platform descriptor
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PowerFcPlatformInfo {
    /// Identifier code matching the Power FC tag F3 (e.g. "3S-GTE", "13B-REW")
    pub id: &'static str,
    /// User-facing display name
    pub name: &'static str,
    /// Engine details and vehicle applications
    pub description: &'static str,
    /// Whether this engine has trailing ignition (e.g. Rotary 13B-REW)
    pub has_trailing: bool,
}

pub const SUPPORTED_POWERFC_PLATFORMS: &[PowerFcPlatformInfo] = &[
    PowerFcPlatformInfo {
        id: "3S-GTE",
        name: "Toyota MR2 / Celica (3S-GTE)",
        description: "SW20 MR2 Turbo / ST205 Celica GT-Four (Gen 3 2.0L Turbo I4)",
        has_trailing: false,
    },
    PowerFcPlatformInfo {
        id: "13B-REW",
        name: "Mazda RX-7 (13B-REW)",
        description: "FD3S RX-7 (Sequential Twin Turbo 1.3L Rotary, Dual Spark)",
        has_trailing: true,
    },
    PowerFcPlatformInfo {
        id: "RB26DETT",
        name: "Nissan Skyline GT-R (RB26DETT)",
        description: "BNR32 / BCNR33 / BNR34 GT-R (2.6L Twin Turbo I6)",
        has_trailing: false,
    },
    PowerFcPlatformInfo {
        id: "SR20DET",
        name: "Nissan Silvia / 180SX (SR20DET)",
        description: "S14 / S15 / RPS13 Silvia (2.0L Turbo I4)",
        has_trailing: false,
    },
    PowerFcPlatformInfo {
        id: "2JZ-GTE",
        name: "Toyota Supra (2JZ-GTE)",
        description: "JZA80 Supra Turbo / JZS147 Aristo (3.0L Twin Turbo I6)",
        has_trailing: false,
    },
    PowerFcPlatformInfo {
        id: "1JZ-GTE",
        name: "Toyota Chaser / Mark II (1JZ-GTE)",
        description: "JZX100 Chaser / Soarer (2.5L Single/Twin Turbo I6)",
        has_trailing: false,
    },
    PowerFcPlatformInfo {
        id: "4G63",
        name: "Mitsubishi Lancer Evolution (4G63)",
        description: "CN9A / CP9A / CT9A Evo 4-8 (2.0L Turbo I4 AWD)",
        has_trailing: false,
    },
    PowerFcPlatformInfo {
        id: "EJ20K",
        name: "Subaru Impreza WRX STI (EJ20K/EJ207)",
        description: "GC8 / GDB Impreza WRX STI (2.0L Turbo Boxer-4)",
        has_trailing: false,
    },
    PowerFcPlatformInfo {
        id: "RB25DET",
        name: "Nissan Skyline GTS25-t (RB25DET)",
        description: "ECR33 / ER34 Skyline (2.5L Turbo I6)",
        has_trailing: false,
    },
    PowerFcPlatformInfo {
        id: "RB20DET",
        name: "Nissan Skyline GTS-t (RB20DET)",
        description: "HCR32 Skyline (2.0L Turbo I6)",
        has_trailing: false,
    },
    PowerFcPlatformInfo {
        id: "CA18DET",
        name: "Nissan 180SX / Silvia (CA18DET)",
        description: "RS13 / S13 (1.8L Turbo I4)",
        has_trailing: false,
    },
    PowerFcPlatformInfo {
        id: "3S-GE",
        name: "Toyota Altezza (3S-GE)",
        description: "SXE10 Altezza RS200 (Dual VVT-i Beams 2.0L NA I4)",
        has_trailing: false,
    },
    PowerFcPlatformInfo {
        id: "2ZZ-GE",
        name: "Toyota Celica GT-S / Lotus (2ZZ-GE)",
        description: "ZZT231 Celica / Lotus Elise (1.8L VVTL-i NA I4)",
        has_trailing: false,
    },
    PowerFcPlatformInfo {
        id: "1ZZ-FET",
        name: "Toyota MR-S / Celica GT (1ZZ-FE)",
        description: "ZZW30 MR-S / ZZT230 Celica (1.8L VVT-i Turbo/NA I4)",
        has_trailing: false,
    },
    PowerFcPlatformInfo {
        id: "4E-FTE",
        name: "Toyota Starlet GT (4E-FTE)",
        description: "EP82 / EP91 Starlet GT Turbo (1.3L Turbo I4)",
        has_trailing: false,
    },
    PowerFcPlatformInfo {
        id: "Universal",
        name: "Universal / Custom Power FC",
        description: "Generic 20x20 fuel and ignition maps for custom installations",
        has_trailing: false,
    },
];

/// Retrieve the static list of all supported Power FC platforms
pub fn get_supported_platforms() -> &'static [PowerFcPlatformInfo] {
    SUPPORTED_POWERFC_PLATFORMS
}

/// Load the authentic OEM base tune for a specified platform ID
pub fn load_base_tune_for_platform(platform_id: &str) -> PowerFcTune {
    let clean = platform_id.trim().to_uppercase();

    let raw_dat = match clean.as_str() {
        "13B-REW" | "13B" | "FD3S" => {
            Some(include_str!("sample_dats/sample 13B-REW v5.08.dat"))
        }
        "3S-GTE" | "3SGTE" | "SW20" | "ST205" => {
            Some(include_str!("sample_dats/sample 3S-GTE3 v3.20 .dat"))
        }
        "RB26DETT" | "RB26" | "R32GTR" | "R33GTR" | "R34GTR" => {
            Some(include_str!("sample_dats/sample RB26DETT v8.04a.dat"))
        }
        "SR20DET" | "SR20" | "S14" | "S15" => {
            Some(include_str!("sample_dats/sample SR20DET1 v5.03.dat"))
        }
        "2JZ-GTE" | "2JZ" | "JZA80" => {
            Some(include_str!("sample_dats/sample 2JZ-GTE1 v4.10 .dat"))
        }
        "1JZ-GTE" | "1JZ" | "JZX100" => {
            Some(include_str!("sample_dats/sample 1JZ-GTE v4.03 .dat"))
        }
        "4G63" | "EVO" => {
            Some(include_str!("sample_dats/sample 4G63 v5.28.dat"))
        }
        "EJ20K" | "EJ20" | "WRX" | "STI" => {
            Some(include_str!("sample_dats/sample EJ20K   v7.20 .dat"))
        }
        "RB25DET" | "RB25" | "R33" | "R34" => {
            Some(include_str!("sample_dats/sample RB25DET  v5.11 .dat"))
        }
        "RB20DET" | "RB20" | "R32" => {
            Some(include_str!("sample_dats/sample RB20DET  v2.32B.dat"))
        }
        "CA18DET" | "CA18" | "S13" => {
            Some(include_str!("sample_dats/sample CA18DET  v3.13 .dat"))
        }
        "3S-GE" | "3SGE" | "ALTEZZA" => {
            Some(include_str!("sample_dats/sample 3S-GE v4.09A.dat"))
        }
        "2ZZ-GE" | "2ZZ" => {
            Some(include_str!("sample_dats/sample 2ZZ-GE v2.71A.dat"))
        }
        "1ZZ-FET" | "1ZZ-FE" | "1ZZ" | "MRS" => {
            Some(include_str!("sample_dats/sample 1ZZ-FET v4.12 .dat"))
        }
        "4E-FTE" | "4E" | "STARLET" => {
            Some(include_str!("sample_dats/sample 4E-FTE2  v1.31 .dat"))
        }
        _ => None,
    };

    if let Some(dat_content) = raw_dat {
        if let Ok(tune) = PowerFcTune::from_str(dat_content) {
            return tune;
        }
    }

    // Default universal tune
    PowerFcTune {
        platform: platform_id.to_string(),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_load_all_supported_platforms() {
        for platform in SUPPORTED_POWERFC_PLATFORMS {
            if platform.id == "Universal" {
                continue;
            }
            let tune = load_base_tune_for_platform(platform.id);
            assert!(
                !tune.platform.is_empty(),
                "Platform {} failed to produce a valid platform name",
                platform.id
            );
            assert_eq!(tune.rpm_bins.len(), 20);
            assert_eq!(tune.load_bins.len(), 20);
            assert_eq!(tune.ign_leading.len(), 20);
            assert_eq!(tune.inj_map.len(), 20);
            assert_eq!(tune.base_fuel.len(), 20);
        }
    }

    #[test]
    fn test_load_13b_rotary_has_trailing() {
        let tune = load_base_tune_for_platform("13B-REW");
        assert!(tune.ign_trailing.is_some());
    }
}
