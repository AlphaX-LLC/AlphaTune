//! Local INI repository Tauri commands.

use crate::{Session, SessionError, SessionResult};
use libretune_core::ini::EcuType;
use libretune_core::project::{IniRepository, OnlineIniEntry};
use serde::Serialize;
use std::path::Path;

#[derive(Serialize)]
pub struct IniEntryResponse {
    id: String,
    name: String,
    signature: String,
    path: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct OnlineIniEntryResponse {
    pub source: String,
    pub name: String,
    pub signature: Option<String>,
    pub download_url: String,
    pub repo_path: String,
    pub size: Option<u64>,
}

impl From<OnlineIniEntry> for OnlineIniEntryResponse {
    fn from(entry: OnlineIniEntry) -> Self {
        Self {
            source: entry.source.display_name().to_string(),
            name: entry.name,
            signature: entry.signature,
            download_url: entry.download_url,
            repo_path: entry.repo_path,
            size: entry.size,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct OnlineIniListResponse {
    pub entries: Vec<OnlineIniEntryResponse>,
    pub last_updated: Option<String>,
    pub refreshed: bool,
}

impl Session {
    /// Initialize the INI repository for managing ECU definition files.
    pub async fn init_ini_repository(&self) -> SessionResult<String> {
        let repo = IniRepository::open(Some(&self.host.ini_repository_dir()))
            .map_err(|e| format!("Failed to open INI repository: {}", e))?;

        let path = repo.path.to_string_lossy().to_string();

        let mut guard = self.ini_repository.lock().await;
        *guard = Some(repo);

        Ok(path)
    }

    /// List INIs in the repository
    pub async fn list_repository_inis(&self) -> SessionResult<Vec<IniEntryResponse>> {
        let guard = self.ini_repository.lock().await;
        let repo = guard
            .as_ref()
            .ok_or_else(|| "INI repository not initialized".to_string())?;

        Ok(repo
            .list()
            .iter()
            .map(|e| IniEntryResponse {
                id: e.id.clone(),
                name: e.name.clone(),
                signature: e.signature.clone(),
                path: e.path.clone(),
            })
            .collect())
    }

    /// Import an INI file into the local repository.
    pub async fn import_ini(&self, source_path: String) -> SessionResult<IniEntryResponse> {
        let mut guard = self.ini_repository.lock().await;
        let repo = guard
            .as_mut()
            .ok_or_else(|| "INI repository not initialized".to_string())?;

        let id = repo
            .import(Path::new(&source_path))
            .map_err(|e| format!("Failed to import INI: {}", e))?;

        let entry = repo
            .get(&id)
            .ok_or_else(|| "Failed to get imported INI".to_string())?;

        Ok(IniEntryResponse {
            id: entry.id.clone(),
            name: entry.name.clone(),
            signature: entry.signature.clone(),
            path: entry.path.clone(),
        })
    }

    /// Scan a directory for INI files and import them all.
    pub async fn scan_for_inis(&self, directory: String) -> SessionResult<Vec<String>> {
        let mut guard = self.ini_repository.lock().await;
        let repo = guard
            .as_mut()
            .ok_or_else(|| "INI repository not initialized".to_string())?;

        Ok(repo
            .scan_directory(Path::new(&directory))
            .map_err(|e| format!("Failed to scan directory: {}", e))?)
    }

    /// Remove an INI file from the repository.
    pub async fn remove_ini(&self, id: String) -> SessionResult<()> {
        let mut guard = self.ini_repository.lock().await;
        let repo = guard
            .as_mut()
            .ok_or_else(|| "INI repository not initialized".to_string())?;

        Ok(repo
            .remove(&id)
            .map_err(|e| format!("Failed to remove INI: {}", e))?)
    }

    /// Search online Speeduino/rusEFI/epicEFI/FOME INI repositories.
    ///
    /// For `EcuType::AlphaGhost` (either via `signature` starting with
    /// `alphaGhost.`, or via the loaded definition / live connection), skips
    /// GitHub/autoindex lookup and returns a clear guidance message naming
    /// `reference/generated/speeduino_<env>.ini`.
    pub async fn search_online_inis(
        &self,
        signature: Option<String>,
    ) -> SessionResult<OnlineIniListResponse> {
        if let Some(msg) = crate::signature::alphaghost_online_ini_notice(signature.as_deref()) {
            return Err(SessionError::failed(msg));
        }

        if signature.is_none() {
            let def_sig = {
                let def_guard = self.definition.lock().await;
                def_guard
                    .as_ref()
                    .filter(|d| d.ecu_type == EcuType::AlphaGhost)
                    .map(|d| d.signature.clone())
            };
            if let Some(sig) = def_sig {
                if let Some(msg) = crate::signature::alphaghost_online_ini_notice(Some(&sig)) {
                    return Err(SessionError::failed(msg));
                }
                return Err(SessionError::failed(
                    "alphaGhost INIs are built locally per firmware target and are not hosted online. Import reference/generated/speeduino_<env>.ini from your alphaGhost build.",
                ));
            }
            let conn_sig = {
                let conn_guard = self.connection.lock().await;
                conn_guard
                    .as_ref()
                    .filter(|c| c.ecu_type() == EcuType::AlphaGhost)
                    .and_then(|c| c.signature().map(|s| s.to_string()))
            };
            if let Some(sig) = conn_sig {
                if let Some(msg) = crate::signature::alphaghost_online_ini_notice(Some(&sig)) {
                    return Err(SessionError::failed(msg));
                }
            }
        }

        let cache_path = self.app_data_dir().join("online_ini_cache.json");
        let mut repo = self.online_ini_repository.lock().await;
        if repo.entries().is_empty() {
            let _ = repo.load_cache(&cache_path);
        }
        let refreshed = if repo.is_stale() {
            match repo.refresh().await {
                Ok(()) => {
                    let _ = repo.save_cache(&cache_path);
                    true
                }
                Err(e) => {
                    if repo.entries().is_empty() {
                        return Err(SessionError::failed(format!(
                            "Failed to refresh online INIs: {e}"
                        )));
                    }
                    false
                }
            }
        } else {
            false
        };

        let results = repo
            .search(signature.as_deref())
            .await
            .map_err(|e| format!("Failed to search online INIs: {e}"))?;

        Ok(OnlineIniListResponse {
            entries: results.into_iter().map(Into::into).collect(),
            last_updated: repo.last_updated_rfc3339(),
            refreshed,
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::test_fixtures::{INI_SYMBOLS, TEST_INI};
    use crate::Session;

    #[tokio::test]
    async fn nothing_works_before_the_repository_is_opened() {
        let session = Session::for_test();
        let expected = "INI repository not initialized";

        let err = |e: crate::SessionError| e.to_string();
        assert_eq!(
            err(session.list_repository_inis().await.err().unwrap()),
            expected
        );
        assert_eq!(
            err(session.import_ini("x.ini".into()).await.err().unwrap()),
            expected
        );
        assert_eq!(
            err(session.scan_for_inis(".".into()).await.err().unwrap()),
            expected
        );
        assert_eq!(
            err(session.remove_ini("x".into()).await.unwrap_err()),
            expected
        );
        // Matching is a lookup, not an action: with no repository there is
        // simply nothing to match.
        assert!(session
            .find_matching_inis("loader test 1".into())
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn an_ini_is_imported_listed_matched_and_removed() {
        let _symbols = INI_SYMBOLS.lock().await;
        let session = Session::for_test();
        let path = session.init_ini_repository().await.unwrap();
        assert!(std::path::Path::new(&path).is_dir());
        assert!(session.list_repository_inis().await.unwrap().is_empty());
        let source = session.app_data_dir().join("loader.ini");
        std::fs::write(&source, TEST_INI).unwrap();

        let entry = session
            .import_ini(source.to_string_lossy().into_owned())
            .await
            .unwrap();

        assert_eq!(entry.signature, "loader test 1");
        let listed = session.list_repository_inis().await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, entry.id);
        let matches = session
            .find_matching_inis("loader test 1".into())
            .await
            .unwrap();
        assert!(matches.iter().any(|m| m.signature == "loader test 1"));

        session.remove_ini(entry.id.clone()).await.unwrap();
        assert!(session.list_repository_inis().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn scanning_a_folder_imports_the_inis_in_it() {
        let _symbols = INI_SYMBOLS.lock().await;
        let session = Session::for_test();
        session.init_ini_repository().await.unwrap();
        let folder = session.app_data_dir().join("downloads");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("one.ini"), TEST_INI).unwrap();
        std::fs::write(folder.join("readme.txt"), "not an ini").unwrap();

        let imported = session
            .scan_for_inis(folder.to_string_lossy().into_owned())
            .await
            .unwrap();

        assert_eq!(imported.len(), 1, "{imported:?}");
        assert_eq!(session.list_repository_inis().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn search_online_inis_skips_network_for_alphaghost_and_names_generated_ini() {
        let session = Session::for_test();
        let err = session
            .search_online_inis(Some(
                "alphaGhost.gamma.2026.12.06.sh7055.2930920473".to_string(),
            ))
            .await
            .expect_err("alphaGhost should skip online lookup");
        let msg = err.to_string();
        assert!(
            msg.contains("reference/generated/speeduino_sh7055.ini"),
            "expected generated ini hint, got: {msg}"
        );
    }

    #[tokio::test]
    async fn search_online_inis_skips_when_loaded_definition_is_alphaghost() {
        let _symbols = INI_SYMBOLS.lock().await;
        let session = Session::for_test();
        let def = libretune_core::ini::EcuDefinition::from_str(
            r#"[MegaTune]
signature = "alphaGhost.gamma.2026.12.06.mitsu_h8539.123456"
"#,
        )
        .unwrap();
        *session.definition.lock().await = Some(def);

        let err = session
            .search_online_inis(None)
            .await
            .expect_err("loaded alphaGhost definition should skip online lookup");
        assert!(
            err.to_string()
                .contains("reference/generated/speeduino_mitsu_h8539.ini"),
            "unexpected error: {err}"
        );
    }
}
