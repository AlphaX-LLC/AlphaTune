//! Events a session sends to the UI.
//!
//! Each variant is one event the Tauri frontend listens for. [`Event::name`]
//! and [`Event::payload`] are exactly what the frontend has always received,
//! so the Tauri shell forwards them unchanged; the GPUI shell will match on
//! the variants instead. Variants are added as the code that sends them moves
//! into this crate.

use serde::Serialize;

use crate::types::SignatureMismatchInfo;
use libretune_core::tune::MigrationReport;
use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// The hotkey bindings in the settings changed.
    HotkeysChanged,
    /// A project finished loading; how many problems its audit found.
    LoadAudit(LoadAuditSummary),
    /// A new ECU definition is fully loaded.
    DefinitionLoaded(DefinitionSummary),
    /// The tune values changed under the open views, which must re-read them.
    TuneLoaded(TuneSource),
    /// The project's INI was replaced while connected: the ECU pages must be
    /// synced again.
    IniResyncRequired,
    /// A tune (or ECU) signature differs from the loaded INI's, and the INI
    /// repository has better matches to offer.
    SignatureMismatch(SignatureMismatchInfo),
    /// A loaded tune was saved with a different INI layout; what changed.
    MigrationNeeded(MigrationReport),
    /// Connected alphaGhost ECU is password-locked (`~K 0x01`).
    AlphaGhostAuthRequired {
        target: String,
        proto_ver: u8,
        attempts_left: u8,
    },
    /// Password attempt failed during alphaGhost login.
    AlphaGhostAuthFailed {
        attempts_left: u8,
        warning: Option<String>,
    },
    /// ECU locked out after 3 failed password attempts (`0x92`).
    AlphaGhostAuthLockedOut,
    /// ECU has no password protection (`0x83`) on a target where `allow_unprotected` is false.
    AlphaGhostAuthUnprotectedPrompt { target: String },
    /// Logged in using the default `"alphax"` password.
    AlphaGhostDefaultPasswordInUse,
    /// Link supervisor detected an outage and is reconnecting / re-authenticating.
    AlphaGhostReconnecting,
    /// ECU RAM CRC differed from local tune after recovery (e.g. ECU power-cycled).
    AlphaGhostTuneReverted { ecu_crc: u32, local_crc: u32 },
    /// Current tune storage persistence status (`ram_only` vs saved to ECU storage).
    AlphaGhostTuneStorageState {
        ram_only: bool,
        status_text: String,
    },
    /// Progress update during `save_alphaghost_tune`.
    AlphaGhostSaveTuneProgress {
        stage: String,
        percent: u8,
        message: String,
    },
}

/// Where a newly loaded tune came from (the `tune:loaded` payload).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TuneSource {
    /// Re-applied after another INI was loaded.
    IniChanged,
    /// Re-applied after the project's INI was updated.
    IniUpdated,
    /// Loaded with the project.
    Project,
    /// Loaded from a tune file the user picked.
    File,
    /// A Power FC `.dat` calibration was imported.
    PowerFcDat,
}

impl TuneSource {
    pub fn as_str(self) -> &'static str {
        match self {
            TuneSource::IniChanged => "ini_changed",
            TuneSource::IniUpdated => "ini_updated",
            TuneSource::Project => "project",
            TuneSource::File => "file",
            TuneSource::PowerFcDat => "powerfc_dat",
        }
    }
}

/// What a newly loaded definition contains (the `definition:loaded` payload).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DefinitionSummary {
    pub signature: String,
    pub tables: usize,
    pub curves: usize,
    pub dialogs: usize,
    pub constants: usize,
}

/// How many problems the project-load audit found.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LoadAuditSummary {
    pub errors: usize,
    pub warnings: usize,
}

impl Event {
    /// The event name the frontend listens on.
    pub fn name(&self) -> &'static str {
        match self {
            Event::HotkeysChanged => "settings:hotkeys_changed",
            Event::LoadAudit(_) => "project:load_audit",
            Event::DefinitionLoaded(_) => "definition:loaded",
            Event::TuneLoaded(_) => "tune:loaded",
            Event::IniResyncRequired => "ini:changed",
            Event::SignatureMismatch(_) => "signature:mismatch",
            Event::MigrationNeeded(_) => "tune:migration_needed",
            Event::AlphaGhostAuthRequired { .. } => "alphaghost:auth_required",
            Event::AlphaGhostAuthFailed { .. } => "alphaghost:auth_failed",
            Event::AlphaGhostAuthLockedOut => "alphaghost:auth_locked_out",
            Event::AlphaGhostAuthUnprotectedPrompt { .. } => "alphaghost:auth_unprotected_prompt",
            Event::AlphaGhostDefaultPasswordInUse => "alphaghost:default_password_in_use",
            Event::AlphaGhostReconnecting => "alphaghost:reconnecting",
            Event::AlphaGhostTuneReverted { .. } => "alphaghost:tune_reverted",
            Event::AlphaGhostTuneStorageState { .. } => "alphaghost:tune_storage_state",
            Event::AlphaGhostSaveTuneProgress { .. } => "alphaghost:save_tune_progress",
        }
    }

    /// The event's payload as the frontend receives it.
    pub fn payload(&self) -> Value {
        match self {
            Event::HotkeysChanged => Value::Null,
            Event::LoadAudit(summary) => to_value(summary),
            Event::DefinitionLoaded(summary) => to_value(summary),
            Event::TuneLoaded(source) => Value::from(source.as_str()),
            Event::IniResyncRequired => Value::from("resync_required"),
            Event::SignatureMismatch(info) => to_value(info),
            Event::MigrationNeeded(report) => to_value(report),
            Event::AlphaGhostAuthRequired {
                target,
                proto_ver,
                attempts_left,
            } => serde_json::json!({
                "target": target,
                "proto_ver": proto_ver,
                "attempts_left": attempts_left,
            }),
            Event::AlphaGhostAuthFailed {
                attempts_left,
                warning,
            } => serde_json::json!({
                "attempts_left": attempts_left,
                "warning": warning,
            }),
            Event::AlphaGhostAuthLockedOut => Value::Null,
            Event::AlphaGhostAuthUnprotectedPrompt { target } => {
                serde_json::json!({ "target": target })
            }
            Event::AlphaGhostDefaultPasswordInUse => Value::Null,
            Event::AlphaGhostReconnecting => Value::Null,
            Event::AlphaGhostTuneReverted {
                ecu_crc,
                local_crc,
            } => serde_json::json!({
                "ecu_crc": ecu_crc,
                "local_crc": local_crc,
            }),
            Event::AlphaGhostTuneStorageState {
                ram_only,
                status_text,
            } => serde_json::json!({
                "ram_only": ram_only,
                "status_text": status_text,
            }),
            Event::AlphaGhostSaveTuneProgress {
                stage,
                percent,
                message,
            } => serde_json::json!({
                "stage": stage,
                "percent": percent,
                "message": message,
            }),
        }
    }
}

fn to_value(payload: &impl Serialize) -> Value {
    // Payloads are plain structs of numbers and strings; serialising them
    // cannot fail.
    serde_json::to_value(payload).unwrap_or(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::SignatureMatchType;
    use serde_json::json;

    /// The frontend's `listen(...)` calls depend on these exact names and
    /// payload shapes.
    #[test]
    fn events_keep_the_names_and_payloads_the_frontend_listens_for() {
        let cases = [
            (
                Event::HotkeysChanged,
                "settings:hotkeys_changed",
                json!(null),
            ),
            (
                Event::LoadAudit(LoadAuditSummary {
                    errors: 2,
                    warnings: 5,
                }),
                "project:load_audit",
                json!({ "errors": 2, "warnings": 5 }),
            ),
            (
                Event::DefinitionLoaded(DefinitionSummary {
                    signature: "speeduino 202103".into(),
                    tables: 30,
                    curves: 31,
                    dialogs: 120,
                    constants: 750,
                }),
                "definition:loaded",
                json!({ "signature": "speeduino 202103", "tables": 30, "curves": 31,
                        "dialogs": 120, "constants": 750 }),
            ),
            (
                Event::TuneLoaded(TuneSource::IniChanged),
                "tune:loaded",
                json!("ini_changed"),
            ),
            (
                Event::TuneLoaded(TuneSource::IniUpdated),
                "tune:loaded",
                json!("ini_updated"),
            ),
            (
                Event::TuneLoaded(TuneSource::Project),
                "tune:loaded",
                json!("project"),
            ),
            (
                Event::IniResyncRequired,
                "ini:changed",
                json!("resync_required"),
            ),
            (
                Event::TuneLoaded(TuneSource::File),
                "tune:loaded",
                json!("file"),
            ),
            (
                Event::SignatureMismatch(SignatureMismatchInfo {
                    ecu_signature: "speeduino 202501".into(),
                    ini_signature: "speeduino 202310".into(),
                    match_type: SignatureMatchType::Partial,
                    current_ini_path: Some("/defs/speeduino.ini".into()),
                    matching_inis: vec![],
                }),
                "signature:mismatch",
                json!({ "ecu_signature": "speeduino 202501", "ini_signature": "speeduino 202310",
                        "match_type": "partial", "current_ini_path": "/defs/speeduino.ini",
                        "matching_inis": [] }),
            ),
            (
                Event::MigrationNeeded(MigrationReport {
                    missing_in_tune: vec!["newThing".into()],
                    severity: "low".into(),
                    ..Default::default()
                }),
                "tune:migration_needed",
                serde_json::to_value(MigrationReport {
                    missing_in_tune: vec!["newThing".into()],
                    severity: "low".into(),
                    ..Default::default()
                })
                .unwrap(),
            ),
            (
                Event::AlphaGhostAuthRequired {
                    target: "sh7055".into(),
                    proto_ver: 1,
                    attempts_left: 3,
                },
                "alphaghost:auth_required",
                json!({ "target": "sh7055", "proto_ver": 1, "attempts_left": 3 }),
            ),
            (
                Event::AlphaGhostAuthFailed {
                    attempts_left: 1,
                    warning: Some("One try left before lockout".into()),
                },
                "alphaghost:auth_failed",
                json!({ "attempts_left": 1, "warning": "One try left before lockout" }),
            ),
            (
                Event::AlphaGhostAuthLockedOut,
                "alphaghost:auth_locked_out",
                json!(null),
            ),
            (
                Event::AlphaGhostAuthUnprotectedPrompt {
                    target: "sh7055".into(),
                },
                "alphaghost:auth_unprotected_prompt",
                json!({ "target": "sh7055" }),
            ),
            (
                Event::AlphaGhostDefaultPasswordInUse,
                "alphaghost:default_password_in_use",
                json!(null),
            ),
            (
                Event::AlphaGhostReconnecting,
                "alphaghost:reconnecting",
                json!(null),
            ),
            (
                Event::AlphaGhostTuneReverted {
                    ecu_crc: 0x11223344,
                    local_crc: 0xAABBCCDD,
                },
                "alphaghost:tune_reverted",
                json!({ "ecu_crc": 0x11223344u32, "local_crc": 0xAABBCCDDu32 }),
            ),
            (
                Event::AlphaGhostTuneStorageState {
                    ram_only: true,
                    status_text: "In ECU RAM — not saved to ECU storage".into(),
                },
                "alphaghost:tune_storage_state",
                json!({ "ram_only": true, "status_text": "In ECU RAM — not saved to ECU storage" }),
            ),
            (
                Event::AlphaGhostSaveTuneProgress {
                    stage: "flash".into(),
                    percent: 50,
                    message: "Writing...".into(),
                },
                "alphaghost:save_tune_progress",
                json!({ "stage": "flash", "percent": 50, "message": "Writing..." }),
            ),
        ];
        for (event, name, payload) in cases {
            assert_eq!(event.name(), name);
            assert_eq!(event.payload(), payload, "{name}");
        }
    }
}
