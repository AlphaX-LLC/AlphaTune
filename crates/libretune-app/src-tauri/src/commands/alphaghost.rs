//! Thin Tauri command wrappers for [`libretune_session::Session`] alphaGhost methods.
//!
//! Security invariant: passwords and derived keys are never logged.

use crate::state::AppState;
use libretune_session::alphaghost::{
    AlphaGhostAdapterInfo, AlphaGhostConnectOutcome, AlphaGhostConnectRequest,
    AlphaGhostTransportKind,
};

#[tauri::command]
pub async fn list_alphaghost_adapters(
    state: tauri::State<'_, AppState>,
) -> Result<Vec<AlphaGhostAdapterInfo>, String> {
    Ok(state.list_alphaghost_adapters())
}

#[tauri::command]
pub async fn probe_alphaghost_voltage(
    state: tauri::State<'_, AppState>,
    transport: AlphaGhostTransportKind,
) -> Result<Option<f32>, String> {
    Ok(state.probe_alphaghost_voltage(transport).await?)
}

#[tauri::command]
pub async fn connect_alphaghost(
    state: tauri::State<'_, AppState>,
    request: AlphaGhostConnectRequest,
) -> Result<AlphaGhostConnectOutcome, String> {
    Ok(state.connect_alphaghost(request).await?)
}

#[tauri::command]
pub async fn submit_alphaghost_password(
    state: tauri::State<'_, AppState>,
    password: String,
    remember: bool,
) -> Result<AlphaGhostConnectOutcome, String> {
    Ok(state.submit_alphaghost_password(password, remember).await?)
}

#[tauri::command]
pub async fn cancel_alphaghost_auth(state: tauri::State<'_, AppState>) -> Result<(), String> {
    Ok(state.cancel_alphaghost_auth().await?)
}

#[tauri::command]
pub async fn confirm_alphaghost_unprotected(
    state: tauri::State<'_, AppState>,
) -> Result<AlphaGhostConnectOutcome, String> {
    Ok(state.confirm_alphaghost_unprotected().await?)
}

#[tauri::command]
pub async fn disconnect_alphaghost(state: tauri::State<'_, AppState>) -> Result<(), String> {
    Ok(state.disconnect_alphaghost().await?)
}

#[tauri::command]
pub async fn change_alphaghost_password(
    state: tauri::State<'_, AppState>,
    old_pw: String,
    new_pw: String,
) -> Result<(), String> {
    Ok(state.change_alphaghost_password(old_pw, new_pw).await?)
}

#[tauri::command]
pub async fn burn_alphaghost(
    state: tauri::State<'_, AppState>,
    page: u8,
) -> Result<(), String> {
    Ok(state.burn_alphaghost(page).await?)
}

#[tauri::command]
pub async fn note_alphaghost_burn_succeeded(
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    Ok(state.note_alphaghost_burn_succeeded().await?)
}

#[tauri::command]
pub async fn alphaghost_realtime_interval_ms(
    state: tauri::State<'_, AppState>,
) -> Result<Option<u64>, String> {
    Ok(state.alphaghost_realtime_interval_ms().await)
}

#[tauri::command]
pub async fn alphaghost_keepalive_tick(
    state: tauri::State<'_, AppState>,
) -> Result<bool, String> {
    Ok(state.alphaghost_keepalive_tick().await?)
}

#[tauri::command]
pub async fn recover_alphaghost_link(state: tauri::State<'_, AppState>) -> Result<(), String> {
    Ok(state.recover_alphaghost_link().await.map(|_| ())?)
}

#[tauri::command]
pub async fn resolve_alphaghost_tune_revert(
    state: tauri::State<'_, AppState>,
    resend_local: bool,
) -> Result<(), String> {
    Ok(state.resolve_alphaghost_tune_revert(resend_local).await?)
}

#[tauri::command]
pub async fn save_alphaghost_tune(
    state: tauri::State<'_, AppState>,
    vpp_confirmed: bool,
) -> Result<(), String> {
    Ok(state.save_alphaghost_tune(vpp_confirmed).await?)
}
