//! Apexi Power FC projects: synthesized INI, calibration pages in the cache.
//!
//! Power FC has no INI file of its own. A project is built from a platform
//! name (or a `.dat` calibration, or a tune read from the ECU), an INI is
//! generated for it, and the calibration lives in page 0 of the `TuneCache`.

use crate::events::{Event, TuneSource};
use crate::types::{ConnectionSettingsResponse, CurrentProjectInfo};
use crate::{Session, SessionResult};
use libretune_core::ini::EcuDefinition;
use libretune_core::project::Project;
use libretune_core::protocol::powerfc::{self, PowerFcTune};
use libretune_core::tune::{TuneCache, TuneFile, TuneValue};

/// Fill `tune` with the display value of every page-0 constant in `page_bytes`.
pub(crate) fn fill_tune_constants_from_page0(
    tune: &mut TuneFile,
    def: &EcuDefinition,
    page_bytes: &[u8],
) {
    for (name, constant) in &def.constants {
        if constant.page != 0 {
            continue;
        }
        let count = constant.shape.element_count();
        let size = constant.data_type.size_bytes();
        let offset = constant.offset as usize;
        if offset + count * size > page_bytes.len() {
            continue;
        }
        let vals: Vec<f64> = (0..count)
            .filter_map(|i| {
                constant
                    .data_type
                    .read_from_bytes(page_bytes, offset + i * size, def.endianness)
            })
            .map(|raw| constant.raw_to_display(raw))
            .collect();
        if count == 1 {
            if let Some(v) = vals.first() {
                tune.set_constant_with_page(name, TuneValue::Scalar(*v), 0);
            }
        } else if !vals.is_empty() {
            tune.set_constant_with_page(name, TuneValue::Array(vals), 0);
        }
    }
}

/// Restore page 0 of a Power FC tune from the project's `calibration.dat`
/// when the saved MSQ lacks it.
pub(crate) fn restore_page0_from_calibration(
    tune: &mut TuneFile,
    def: &EcuDefinition,
    project_path: &std::path::Path,
) {
    if !def.signature.starts_with("PowerFC") || tune.pages.contains_key(&0) {
        return;
    }
    let dat_path = project_path.join("calibration.dat");
    if !dat_path.exists() {
        return;
    }
    if let Ok(dat_tune) = PowerFcTune::load(&dat_path) {
        let bytes = powerfc::powerfc_tune_to_page_bytes(&dat_tune);
        tune.set_page(0, bytes.clone());
        fill_tune_constants_from_page0(tune, def, &bytes);
    }
}

impl Session {
    /// Create a Power FC project for `ini_id` (`powerfc` or `powerfc:<platform>`),
    /// using the `.dat` at `tune_path` when given, else the platform's base tune.
    pub(crate) async fn create_powerfc_project(
        &self,
        name: &str,
        ini_id: &str,
        tune_path: Option<&str>,
    ) -> SessionResult<CurrentProjectInfo> {
        let platform_id = ini_id
            .strip_prefix("powerfc:")
            .map(str::trim)
            .unwrap_or("Universal");

        let tune = match tune_path {
            Some(tp) if tp.to_lowercase().ends_with(".dat") => PowerFcTune::from_file(tp)
                .map_err(|e| format!("Failed to read Power FC .dat file: {e}"))?,
            _ => powerfc::load_base_tune_for_platform(platform_id),
        };
        let platform_name = if tune.platform.is_empty() {
            platform_id.to_string()
        } else {
            tune.platform.clone()
        };
        self.install_powerfc_project(name, &platform_name, tune, None)
            .await
    }

    /// Download the calibration from a connected Power FC and make a project of it.
    pub async fn create_powerfc_project_from_ecu(
        &self,
        name: String,
        port_name: String,
    ) -> SessionResult<CurrentProjectInfo> {
        if name.trim().is_empty() {
            return Err("Project name cannot be empty".to_string().into());
        }
        if port_name.trim().is_empty() {
            return Err("Serial port cannot be empty".to_string().into());
        }
        let tune = powerfc::download_powerfc_tune_from_serial(&port_name)?;
        let platform_name = if tune.platform.is_empty() {
            "Apexi_PowerFC".to_string()
        } else {
            tune.platform.clone()
        };
        self.install_powerfc_project(&name, &platform_name, tune, Some(port_name))
            .await
    }

    async fn install_powerfc_project(
        &self,
        name: &str,
        platform_name: &str,
        tune: PowerFcTune,
        port: Option<String>,
    ) -> SessionResult<CurrentProjectInfo> {
        let has_trailing = tune.ign_trailing.is_some()
            || platform_name.contains("13B")
            || platform_name.contains("20B");
        let ini_text = powerfc::powerfc_generate_ini(platform_name, has_trailing);
        let signature = format!("PowerFC {platform_name}");

        let temp_ini_path = std::env::temp_dir().join(format!(
            "powerfc_{}_{}.ini",
            std::process::id(),
            chrono::Utc::now().timestamp_millis()
        ));
        std::fs::write(&temp_ini_path, &ini_text)
            .map_err(|e| format!("Failed to write temporary Power FC INI: {e}"))?;
        let created = Project::create(name, &temp_ini_path, &signature, Some(&self.projects_dir()));
        let _ = std::fs::remove_file(&temp_ini_path);
        let mut project = created.map_err(|e| format!("Failed to create project: {e}"))?;

        // Power FC is fixed at 57600 baud.
        if port.is_some() {
            project.config.connection.port = port;
        }
        project.config.connection.baud_rate = powerfc::POWERFC_BAUD_RATE;
        let _ = project.save_config();

        let def = EcuDefinition::from_file(project.ini_path())
            .map_err(|e| format!("Failed to parse project INI: {e}"))?;
        *self.definition.lock().await = Some(def.clone());
        self.stop_recording_on_definition_change().await;
        self.stop_streaming_on_definition_change().await;

        let page_bytes = powerfc::powerfc_tune_to_page_bytes(&tune);
        let mut cache = TuneCache::from_definition(&def);
        cache.load_page(0, page_bytes.clone());
        *self.tune_cache.lock().await = Some(cache);

        let mut current_tune = TuneFile::new(&signature);
        current_tune.set_page(0, page_bytes);
        let page0 = current_tune.pages.get(&0).cloned().unwrap_or_default();
        fill_tune_constants_from_page0(&mut current_tune, &def, &page0);

        let _ = tune.save(project.path.join("calibration.dat"));

        *self.current_tune.lock().await = Some(current_tune.clone());
        *self.current_tune_path.lock().await = Some(project.current_tune_path());
        project.current_tune = Some(current_tune);
        let _ = project.save_current_tune();

        let info = CurrentProjectInfo {
            name: project.config.name.clone(),
            path: project.path.to_string_lossy().to_string(),
            signature: project.config.signature.clone(),
            has_tune: true,
            tune_modified: false,
            connection: ConnectionSettingsResponse {
                port: project.config.connection.port.clone(),
                baud_rate: project.config.connection.baud_rate,
                auto_connect: project.config.settings.auto_connect,
            },
        };
        *self.current_project.lock().await = Some(project);
        Ok(info)
    }

    /// Load a Power FC `.dat` calibration into the open project's cache.
    pub async fn import_powerfc_dat(&self, path: String) -> SessionResult<()> {
        let tune = PowerFcTune::from_file(&path)
            .map_err(|e| format!("Failed to read Power FC .dat file: {e}"))?;
        let page_bytes = powerfc::powerfc_tune_to_page_bytes(&tune);

        {
            let mut cache_guard = self.tune_cache.lock().await;
            match cache_guard.as_mut() {
                Some(cache) => cache.load_page(0, page_bytes),
                None => return Err("Tune cache not initialized".to_string().into()),
            }
        }
        if let Some(project) = self.current_project.lock().await.as_mut() {
            project.current_tune = Some(TuneFile::new(&project.config.signature));
            let _ = project.save_current_tune();
        }
        self.host.emit(Event::TuneLoaded(TuneSource::PowerFcDat));
        Ok(())
    }

    /// Write the cache's Power FC calibration out as a `.dat` file.
    pub async fn export_powerfc_dat(&self, path: String) -> SessionResult<()> {
        let cache_guard = self.tune_cache.lock().await;
        let cache = cache_guard.as_ref().ok_or("Tune cache not loaded")?;
        let page = cache.get_page(0).ok_or("Page 0 not found in tune cache")?;
        if page.len() < 2134 {
            return Err("Page buffer too small for Power FC calibration"
                .to_string()
                .into());
        }
        let mut tune = {
            let project_guard = self.current_project.lock().await;
            project_guard
                .as_ref()
                .map(|p| p.path.join("calibration.dat"))
                .filter(|p| p.exists())
                .and_then(|p| PowerFcTune::load(&p).ok())
                .unwrap_or_default()
        };
        powerfc::powerfc_page_bytes_to_tune(page, &mut tune);
        tune.save_to_file(&path)
            .map_err(|e| format!("Failed to export .dat file: {e}"))?;
        Ok(())
    }
}
