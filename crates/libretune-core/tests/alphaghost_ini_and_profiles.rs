//! Verifies that `profiles.rs` stays in sync with `alphaGhost/tools/ecu_targets.py`
//! (`ecu_targets.json`) and that all 4 synced alphaGhost INIs parse as
//! `EcuType::AlphaGhost` with `alphaghost_auth_pepper` and valid `TargetProfile` resolution.

use std::path::PathBuf;

use libretune_core::ini::{EcuDefinition, EcuType};
use libretune_core::protocol::alphaghost::{
    profile_by_key_or_alias, profile_for_signature, TuneSaveVia,
};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
struct EcuTargetJson {
    key: String,
    aliases: Vec<String>,
    envs: Vec<String>,
    bridge: Option<BridgeJson>,
}

#[derive(Debug, Deserialize)]
struct BridgeJson {
    default_baud: u32,
    preferred_baud: Option<u32>,
    switchable_bauds: Vec<u32>,
    start_baud: Option<u32>,
    max_frame: usize,
    max_realtime_hz: Option<f64>,
    turnaround_ms: Option<u64>,
    turnaround_ms_fast: Option<u64>,
    fast_baud_threshold: Option<u32>,
    allow_unprotected: Option<bool>,
    boot_baud: Option<u32>,
    tune_save_via: Option<String>,
}

fn fixture_path(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/alphaghost")
        .join(rel)
}

#[test]
fn profiles_match_ecu_targets_json() {
    let raw = std::fs::read_to_string(fixture_path("ecu_targets.json"))
        .expect("ecu_targets.json should exist");
    let targets: Vec<EcuTargetJson> =
        serde_json::from_str(&raw).expect("ecu_targets.json should parse");

    let mut checked_bridge_keys = Vec::new();
    for t in &targets {
        let Some(bridge) = &t.bridge else {
            // Targets without K-line bridge (e.g. ford_spanish_oak) are intentionally absent.
            assert_eq!(t.key, "ford_spanish_oak");
            continue;
        };

        let profile = profile_by_key_or_alias(&t.key)
            .unwrap_or_else(|| panic!("missing TargetProfile for key {}", t.key));

        for alias in &t.aliases {
            assert_eq!(
                profile_by_key_or_alias(alias).map(|p| p.key),
                Some(profile.key),
                "alias {alias} mismatch"
            );
        }
        for env in &t.envs {
            assert_eq!(
                profile_by_key_or_alias(env).map(|p| p.key),
                Some(profile.key),
                "env {env} mismatch"
            );
        }

        assert_eq!(profile.default_baud, bridge.default_baud, "default_baud for {}", t.key);
        let expected_preferred = bridge.preferred_baud.unwrap_or(bridge.default_baud);
        assert_eq!(profile.preferred_baud, expected_preferred, "preferred_baud for {}", t.key);
        assert_eq!(
            profile.switchable_bauds,
            bridge.switchable_bauds.as_slice(),
            "switchable_bauds for {}",
            t.key
        );
        let expected_start = bridge.start_baud.unwrap_or(bridge.default_baud);
        assert_eq!(profile.start_baud, expected_start, "start_baud for {}", t.key);
        assert_eq!(profile.max_frame, bridge.max_frame, "max_frame for {}", t.key);
        assert_eq!(
            profile.max_realtime_hz, bridge.max_realtime_hz,
            "max_realtime_hz for {}",
            t.key
        );
        assert_eq!(
            profile.turnaround_ms,
            bridge.turnaround_ms.unwrap_or(0),
            "turnaround_ms for {}",
            t.key
        );
        assert_eq!(
            profile.turnaround_ms_fast,
            bridge.turnaround_ms_fast.unwrap_or(0),
            "turnaround_ms_fast for {}",
            t.key
        );
        assert_eq!(
            profile.fast_baud_threshold, bridge.fast_baud_threshold,
            "fast_baud_threshold for {}",
            t.key
        );
        assert_eq!(
            profile.allow_unprotected,
            bridge.allow_unprotected.unwrap_or(false),
            "allow_unprotected for {}",
            t.key
        );
        assert_eq!(profile.boot_baud, bridge.boot_baud, "boot_baud for {}", t.key);

        let expected_save_via = match bridge.tune_save_via.as_deref() {
            Some("kernel") => TuneSaveVia::Kernel,
            Some("loader") => TuneSaveVia::Loader,
            Some("firmware_self") => TuneSaveVia::FirmwareSelf,
            None => TuneSaveVia::None,
            other => panic!("unexpected tune_save_via {other:?} for {}", t.key),
        };
        if profile.key == "sh7052_eclipse" && t.key == "sh7052" {
            // `sh7052` in ecu_targets.json is Evo VII/VIII (kernel); SH7052_ECLIPSE models the
            // Eclipse firmware-self-saving variant (`~Y 0x01` -> 0x83).
            assert_eq!(profile.tune_save_via, TuneSaveVia::FirmwareSelf);
        } else {
            assert_eq!(profile.tune_save_via, expected_save_via, "tune_save_via for {}", t.key);
        }

        checked_bridge_keys.push(t.key.as_str());
    }

    assert_eq!(
        checked_bridge_keys,
        vec!["mitsu_h8539", "sh7052", "sh7055", "simk41"]
    );
}

#[test]
fn synced_inis_parse_as_alphaghost_with_auth_pepper_and_profile() {
    let cases = [
        ("inis/speeduino_sh7055.ini", "sh7055"),
        ("inis/speeduino_sh7052_eclipse.ini", "sh7052_eclipse"),
        ("inis/speeduino_mitsu_h8539.ini", "mitsu_h8539"),
        ("inis/speeduino_c167_simk41.ini", "simk41"),
    ];

    for (rel_path, expected_profile_key) in cases {
        let def = EcuDefinition::from_file(fixture_path(rel_path))
            .unwrap_or_else(|e| panic!("failed to parse {rel_path}: {e}"));
        assert_eq!(
            def.ecu_type,
            EcuType::AlphaGhost,
            "expected EcuType::AlphaGhost for {rel_path}"
        );
        let pepper = def
            .alphaghost_auth_pepper
            .unwrap_or_else(|| panic!("expected alphaghost_auth_pepper for {rel_path}"));
        assert_ne!(pepper, [0u8; 16], "pepper should not be all zeros in {rel_path}");

        let resolved = profile_for_signature(&def.signature).unwrap_or_else(|| {
            panic!(
                "signature {:?} in {rel_path} did not resolve to a TargetProfile",
                def.signature
            )
        });
        assert_eq!(resolved.key, expected_profile_key, "profile mismatch for {rel_path}");
    }
}
