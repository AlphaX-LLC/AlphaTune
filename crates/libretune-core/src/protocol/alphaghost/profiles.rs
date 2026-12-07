//! Per-MCU K-line link profiles ported from `alphaGhost/tools/ecu_targets.py`.

use crate::ini::Endianness;

/// How a target persists RAM tune changes to non-volatile flash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TuneSaveVia {
    /// SH7055 boot kernel (`write_slot`).
    Kernel,
    /// H8/539F stock boot loader (`write_slot`).
    Loader,
    /// Firmware writes its own flash on burn/save (`~Y` returns 0x83, e.g. SH7052 Eclipse).
    FirmwareSelf,
    /// Target does not currently support host-driven tune save (e.g. SIMK41 C167).
    None,
}

/// K-line transport characteristics for a specific alphaGhost MCU target.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TargetProfile {
    pub key: &'static str,
    pub label: &'static str,
    pub aliases: &'static [&'static str],
    pub envs: &'static [&'static str],
    pub endianness: Endianness,
    pub default_baud: u32,
    pub preferred_baud: u32,
    pub switchable_bauds: &'static [u32],
    pub start_baud: u32,
    pub max_frame: usize,
    pub max_realtime_hz: Option<f64>,
    pub turnaround_ms: u64,
    pub turnaround_ms_fast: u64,
    pub fast_baud_threshold: Option<u32>,
    pub allow_unprotected: bool,
    pub boot_baud: Option<u32>,
    pub tune_save_via: TuneSaveVia,
}

impl TargetProfile {
    /// Whether the ECU will fall back to `default_baud` on idle and therefore
    /// needs periodic keepalive frames while running at `current_baud`.
    pub fn needs_keepalive(&self, current_baud: u32) -> bool {
        current_baud != self.default_baud && self.switchable_bauds.contains(&current_baud)
    }

    /// Half-duplex turnaround delay (ms) between the last RX byte and next TX
    /// byte for the given baud rate.
    pub fn turnaround_for_baud(&self, baud: u32) -> u64 {
        if let Some(threshold) = self.fast_baud_threshold {
            if baud >= threshold {
                return self.turnaround_ms_fast;
            }
        }
        self.turnaround_ms
    }
}

/// SH7055 (MH8305F / MH8306F, 512 KB) — ported from `_SH7055_BRIDGE`.
pub static SH7055: TargetProfile = TargetProfile {
    key: "sh7055",
    label: "SH7055 — MH8305F Mirage/Lancer, MH8306F Evo IX (512 KB)",
    aliases: &["Mitsubishi SH705x", "sh705x", "sh7055_bringup"],
    envs: &["sh7055", "sh7055_bringup"],
    endianness: Endianness::Big,
    default_baud: 62_500,
    preferred_baud: 125_000,
    switchable_bauds: &[62_500, 125_000, 38_400, 9_600],
    start_baud: 62_500,
    max_frame: 256,
    max_realtime_hz: None,
    turnaround_ms: 0,
    turnaround_ms_fast: 0,
    fast_baud_threshold: None,
    allow_unprotected: false,
    boot_baud: Some(62_500),
    tune_save_via: TuneSaveVia::Kernel,
};

/// SH7052 Eclipse (JM9091, MH8206F, 256 KB) — firmware saves to flash itself.
pub static SH7052_ECLIPSE: TargetProfile = TargetProfile {
    key: "sh7052_eclipse",
    label: "SH7052 — MH8206F Eclipse / Evo VII/VIII (256 KB)",
    aliases: &["sh7052", "sh7052_bringup", "eclipse", "SH7052"],
    envs: &["sh7052_eclipse", "sh7052", "sh7052_bringup"],
    endianness: Endianness::Big,
    default_baud: 62_500,
    preferred_baud: 125_000,
    switchable_bauds: &[62_500, 125_000, 38_400, 9_600],
    start_baud: 62_500,
    max_frame: 256,
    max_realtime_hz: None,
    turnaround_ms: 0,
    turnaround_ms_fast: 0,
    fast_baud_threshold: None,
    allow_unprotected: false,
    boot_baud: Some(62_500),
    tune_save_via: TuneSaveVia::FirmwareSelf,
};

/// Mitsubishi H8/539F (MH7202F, 128 KB) — ported from `_H8_BRIDGE`.
pub static MITSU_H8539: TargetProfile = TargetProfile {
    key: "mitsu_h8539",
    label: "H8/539F — MH7202F DSM/RVR (128 KB)",
    aliases: &["h8539", "Mitsubishi H8/539F"],
    envs: &["mitsu_h8539"],
    endianness: Endianness::Big,
    default_baud: 62_500,
    preferred_baud: 62_500,
    switchable_bauds: &[62_500, 125_000, 38_400, 9_600],
    start_baud: 62_500,
    max_frame: 64,
    max_realtime_hz: Some(10.0),
    turnaround_ms: 0,
    turnaround_ms_fast: 0,
    fast_baud_threshold: None,
    allow_unprotected: false,
    boot_baud: Some(9_600),
    tune_save_via: TuneSaveVia::Loader,
};

/// Hyundai SIMK41 (C167) — ported from `_SIMK41_BRIDGE`.
pub static SIMK41: TargetProfile = TargetProfile {
    key: "simk41",
    label: "Hyundai SIMK41 (C167)",
    aliases: &["Hyundai SIMK41 (C167)", "c167_simk41"],
    envs: &["c167_simk41"],
    endianness: Endianness::Little,
    default_baud: 10_417,
    preferred_baud: 10_417,
    switchable_bauds: &[10_417, 38_462, 62_500, 125_000],
    start_baud: 10_417,
    max_frame: 517,
    max_realtime_hz: None,
    turnaround_ms: 10,
    turnaround_ms_fast: 3,
    fast_baud_threshold: Some(38_462),
    allow_unprotected: true,
    boot_baud: Some(10_417),
    tune_save_via: TuneSaveVia::None,
};

static ALL_PROFILES: &[&TargetProfile] = &[&SH7055, &SH7052_ECLIPSE, &MITSU_H8539, &SIMK41];

/// Return all registered alphaGhost K-line target profiles.
pub fn all_profiles() -> &'static [&'static TargetProfile] {
    ALL_PROFILES
}

/// Unique `start_baud` values across all profiles, in declaration order, for
/// "Auto" target probing before a signature has been read.
pub fn auto_probe_bauds() -> Vec<u32> {
    let mut bauds = Vec::new();
    for p in ALL_PROFILES {
        if !bauds.contains(&p.start_baud) {
            bauds.push(p.start_baud);
        }
    }
    bauds
}

/// Look up a profile by canonical key, alias, or PlatformIO env name.
pub fn profile_by_key_or_alias(name: &str) -> Option<&'static TargetProfile> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Exact match first, then case-insensitive fallback.
    if let Some(&p) = ALL_PROFILES
        .iter()
        .find(|p| p.key == trimmed || p.aliases.contains(&trimmed) || p.envs.contains(&trimmed))
    {
        return Some(p);
    }
    ALL_PROFILES
        .iter()
        .copied()
        .find(|p| {
            p.key.eq_ignore_ascii_case(trimmed)
                || p.aliases.iter().any(|a| a.eq_ignore_ascii_case(trimmed))
                || p.envs.iter().any(|e| e.eq_ignore_ascii_case(trimmed))
        })
}

/// Extract `<env>` from an `alphaGhost.<branch>.<YYYY>.<MM>.<DD>.<env>.<hash>`
/// signature string and resolve it to the matching [`TargetProfile`].
pub fn profile_for_signature(sig: &str) -> Option<&'static TargetProfile> {
    let parts: Vec<&str> = sig.trim().split('.').collect();
    if parts.len() != 7 {
        return None;
    }
    if parts[0] != "alphaGhost" || parts[1].is_empty() || parts[5].is_empty() {
        return None;
    }
    if parts[2].len() != 4
        || !parts[2].bytes().all(|b| b.is_ascii_digit())
        || parts[3].len() != 2
        || !parts[3].bytes().all(|b| b.is_ascii_digit())
        || parts[4].len() != 2
        || !parts[4].bytes().all(|b| b.is_ascii_digit())
        || parts[6].is_empty()
        || !parts[6].bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    profile_by_key_or_alias(parts[5])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_resolution_covers_all_targets_and_rejects_malformed() {
        assert_eq!(
            profile_for_signature("alphaGhost.gamma.2026.12.06.sh7055.2584195076")
                .map(|p| p.key),
            Some("sh7055")
        );
        assert_eq!(
            profile_for_signature("alphaGhost.gamma.2026.12.06.sh7052_eclipse.2584195076")
                .map(|p| p.key),
            Some("sh7052_eclipse")
        );
        assert_eq!(
            profile_for_signature("alphaGhost.alpha.2026.12.06.mitsu_h8539.12345")
                .map(|p| p.key),
            Some("mitsu_h8539")
        );
        assert_eq!(
            profile_for_signature("alphaGhost.gamma.2026.12.06.c167_simk41.999")
                .map(|p| p.key),
            Some("simk41")
        );
        assert_eq!(profile_for_signature("speeduino 202501"), None);
        assert_eq!(
            profile_for_signature("alphaGhost.gamma.2026.12.06.unknown_env.123"),
            None
        );
    }

    #[test]
    fn aliases_and_keepalive_match_ecu_targets() {
        let sh = profile_by_key_or_alias("Mitsubishi SH705x").unwrap();
        assert_eq!(sh.key, "sh7055");
        assert!(!sh.needs_keepalive(62_500));
        assert!(sh.needs_keepalive(125_000));

        let eclipse = profile_by_key_or_alias("sh7052_eclipse").unwrap();
        assert_eq!(eclipse.tune_save_via, TuneSaveVia::FirmwareSelf);
        assert_eq!(eclipse.max_frame, 256);
        assert_eq!(eclipse.endianness, Endianness::Big);

        let h8 = profile_by_key_or_alias("h8539").unwrap();
        assert_eq!(h8.max_frame, 64);
        assert_eq!(h8.max_realtime_hz, Some(10.0));
        assert_eq!(h8.boot_baud, Some(9_600));
        assert_eq!(h8.tune_save_via, TuneSaveVia::Loader);

        let c167 = profile_by_key_or_alias("c167_simk41").unwrap();
        assert_eq!(c167.endianness, Endianness::Little);
        assert_eq!(c167.start_baud, 10_417);
        assert_eq!(c167.max_frame, 517);
        assert!(c167.allow_unprotected);
        assert_eq!(c167.turnaround_for_baud(10_417), 10);
        assert_eq!(c167.turnaround_for_baud(38_462), 3);
        assert_eq!(c167.turnaround_for_baud(125_000), 3);
        assert_eq!(c167.tune_save_via, TuneSaveVia::None);
    }
}
