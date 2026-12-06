//! create_project and open_project commands (extracted from lib.rs).
//!
//! The work is in `libretune_session::project_lifecycle`.

use crate::state::AppState;
use libretune_session::types::CurrentProjectInfo;

#[tauri::command]
pub async fn create_project(
    state: tauri::State<'_, AppState>,
    name: String,
    ini_id: String,
    tune_path: Option<String>,
) -> Result<CurrentProjectInfo, String> {
    Ok(state.create_project(name, ini_id, tune_path).await?)
}

#[tauri::command]
pub async fn open_project(
    state: tauri::State<'_, AppState>,
    path: String,
) -> Result<CurrentProjectInfo, String> {
    Ok(state.open_project(path).await?)
}

#[tauri::command]
pub async fn get_powerfc_platforms(
) -> Result<Vec<libretune_core::protocol::powerfc::PowerFcPlatformInfo>, String> {
    Ok(libretune_core::protocol::powerfc::get_supported_platforms().to_vec())
}

#[tauri::command]
pub async fn import_powerfc_dat(
    state: tauri::State<'_, AppState>,
    path: String,
) -> Result<(), String> {
    Ok(state.import_powerfc_dat(path).await?)
}

#[tauri::command]
pub async fn export_powerfc_dat(
    state: tauri::State<'_, AppState>,
    path: String,
) -> Result<(), String> {
    Ok(state.export_powerfc_dat(path).await?)
}

#[tauri::command]
pub async fn create_powerfc_project_from_ecu(
    state: tauri::State<'_, AppState>,
    name: String,
    port_name: String,
) -> Result<CurrentProjectInfo, String> {
    Ok(state.create_powerfc_project_from_ecu(name, port_name).await?)
}
