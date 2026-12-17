pub mod github;
pub mod lan;
pub mod merge;

use crate::db::{now_utc_iso, Db};
use crate::models::{SyncReport, SyncStatusInfo};
use crate::sync::lan::LanServerController;
use crate::sync::merge::format_sync_summary;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};
use tokio::sync::Mutex;
use uuid::Uuid;

pub struct SyncManager {
    pub sync_lock: Arc<Mutex<()>>,
    pub lan_server: Arc<LanServerController>,
}

impl SyncManager {
    pub fn new() -> Self {
        Self {
            sync_lock: Arc::new(Mutex::new(())),
            lan_server: Arc::new(LanServerController::new()),
        }
    }

    pub async fn reconfigure_lan(
        &self,
        db: Arc<Db>,
        app_handle: Option<AppHandle>,
    ) -> Result<(), String> {
        self.lan_server
            .reconfigure(db, Arc::clone(&self.sync_lock), app_handle)
            .await
    }

    pub fn status_info(&self, db: &Db) -> Result<SyncStatusInfo, String> {
        let s = db.get_sync_settings()?;
        Ok(SyncStatusInfo {
            local_ips: lan::get_local_ips(),
            lan_server_running: self.lan_server.is_running(),
            lan_port: if self.lan_server.is_running() {
                self.lan_server.current_port()
            } else {
                s.lan_port
            },
            device_id: s.device_id,
            device_name: s.device_name,
        })
    }

    pub async fn sync_github(&self, db: &Db) -> Result<SyncReport, String> {
        let _guard = self.sync_lock.lock().await;
        let app_settings = db.get_settings()?;
        let sync_settings = db.get_sync_settings()?;
        let vault_root = PathBuf::from(&app_settings.vault_path);
        github::sync_with_github(db, &vault_root, &sync_settings).await
    }

    pub async fn sync_lan_peer(&self, db: &Db, peer_address: &str) -> Result<SyncReport, String> {
        let _guard = self.sync_lock.lock().await;
        let app_settings = db.get_settings()?;
        let sync_settings = db.get_sync_settings()?;
        let vault_root = PathBuf::from(&app_settings.vault_path);
        lan::sync_with_lan_peer(db, &vault_root, &sync_settings, peer_address).await
    }

    pub async fn sync_all(&self, db: &Db, quiet_offline_lan: bool) -> Result<Vec<SyncReport>, String> {
        let settings = db.get_sync_settings()?;
        let mut reports = Vec::new();
        let mut errors = Vec::new();

        if settings.github_enabled
            && !settings.github_repo.trim().is_empty()
            && !settings.github_token.trim().is_empty()
        {
            match self.sync_github(db).await {
                Ok(rep) => reports.push(rep),
                Err(e) => errors.push(format!("GitHub: {e}")),
            }
        }

        if settings.lan_enabled && settings.lan_secret.trim().len() >= 6 {
            for peer in &settings.lan_peers {
                match self.sync_lan_peer(db, &peer.address).await {
                    Ok(rep) => reports.push(rep),
                    Err(e) => {
                        if !quiet_offline_lan {
                            errors.push(format!("LAN ({}): {e}", peer.name));
                        }
                    }
                }
            }
        }

        if reports.is_empty() && !errors.is_empty() {
            return Err(errors.join(" | "));
        }

        if reports.is_empty() && !quiet_offline_lan {
            return Err(
                "Нет активных целей синхронизации. Включите GitHub или добавьте локальное устройство."
                    .to_string(),
            );
        }

        Ok(reports)
    }
}

pub fn generate_pairing_secret() -> String {
    let raw = Uuid::new_v4().simple().to_string().to_uppercase();
    format!(
        "{}-{}-{}-{}",
        &raw[0..4],
        &raw[4..8],
        &raw[8..12],
        &raw[12..16]
    )
}

pub fn start_auto_sync_loop(app: AppHandle, db: Arc<Db>, manager: Arc<SyncManager>) {
    tauri::async_runtime::spawn(async move {
        // Reconfigure LAN server on startup if enabled
        let _ = manager
            .reconfigure_lan(Arc::clone(&db), Some(app.clone()))
            .await;

        let mut last_auto_run: Option<Instant> = None;
        let mut ticker = tokio::time::interval(Duration::from_secs(30));
        ticker.tick().await; // skip immediate first tick; wait 30s after startup

        loop {
            ticker.tick().await;
            let Ok(settings) = db.get_sync_settings() else {
                continue;
            };
            if !settings.auto_sync_enabled {
                continue;
            }
            let interval = Duration::from_secs(u64::from(settings.auto_sync_interval_minutes.clamp(1, 1440)) * 60);
            let should_run = match last_auto_run {
                None => true,
                Some(prev) => prev.elapsed() >= interval,
            };
            if !should_run {
                continue;
            }
            last_auto_run = Some(Instant::now());

            if let Ok(reports) = manager.sync_all(&db, true).await {
                if !reports.is_empty() {
                    let mut notes_uploaded = 0;
                    let mut notes_downloaded = 0;
                    let mut notes_deleted_local = 0;
                    let mut notes_deleted_remote = 0;
                    let mut tasks_merged = 0;
                    let mut events_merged = 0;
                    let mut conflict_files = Vec::new();
                    for r in &reports {
                        notes_uploaded += r.notes_uploaded;
                        notes_downloaded += r.notes_downloaded;
                        notes_deleted_local += r.notes_deleted_local;
                        notes_deleted_remote += r.notes_deleted_remote;
                        tasks_merged += r.tasks_merged;
                        events_merged += r.events_merged;
                        conflict_files.extend(r.conflict_files.clone());
                    }
                    let any_changes = notes_uploaded > 0
                        || notes_downloaded > 0
                        || notes_deleted_local > 0
                        || notes_deleted_remote > 0
                        || tasks_merged > 0
                        || events_merged > 0
                        || !conflict_files.is_empty();

                    if any_changes {
                        let summary = SyncReport {
                            target: "all".to_string(),
                            target_label: "Автосинхронизация".to_string(),
                            notes_uploaded,
                            notes_downloaded,
                            notes_deleted_local,
                            notes_deleted_remote,
                            conflict_files: conflict_files.clone(),
                            tasks_merged,
                            events_merged,
                            synced_at: now_utc_iso(),
                            message: format_sync_summary(
                                notes_uploaded,
                                notes_downloaded,
                                notes_deleted_local,
                                notes_deleted_remote,
                                conflict_files.len(),
                                tasks_merged,
                                events_merged,
                            ),
                        };
                        let _ = app.emit("sync-completed", summary);
                    }
                }
            }
        }
    });
}
