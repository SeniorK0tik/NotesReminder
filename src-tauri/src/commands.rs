use crate::db::Db;
use crate::models::{
    AppSettings, CalendarEvent, CalendarEventInput, DiscoveredPeer, NoteContent, SearchResult,
    SyncReport, SyncSettings, SyncStatusInfo, TagCount, Task, TaskInput, VaultNode,
};
use crate::sync::lan::LanPingResponse;
use crate::sync::SyncManager;
use crate::{sync, telegram, vault};
use chrono::Utc;
use std::path::PathBuf;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, State};
use tauri_plugin_notification::NotificationExt;

pub struct AppState {
    pub db: Arc<Db>,
    pub sync: Arc<SyncManager>,
}

fn current_vault_path(db: &Db) -> Result<PathBuf, String> {
    let settings = db.get_settings()?;
    Ok(PathBuf::from(settings.vault_path))
}

// ==================== SETTINGS ====================

#[tauri::command]
pub fn get_settings(state: State<'_, AppState>) -> Result<AppSettings, String> {
    state.db.get_settings().map(AppSettings::redacted_for_frontend)
}

#[tauri::command]
pub fn save_settings(
    state: State<'_, AppState>,
    settings: AppSettings,
) -> Result<AppSettings, String> {
    let saved = state.db.save_settings(&settings)?;
    vault::init_vault_if_empty(&PathBuf::from(&saved.vault_path))?;
    Ok(saved.redacted_for_frontend())
}

// ==================== VAULT / NOTES ====================

#[tauri::command]
pub fn get_vault_tree(state: State<'_, AppState>) -> Result<Vec<VaultNode>, String> {
    let root = current_vault_path(&state.db)?;
    vault::init_vault_if_empty(&root)?;
    vault::list_tree(&root)
}

#[tauri::command]
pub fn list_all_notes(state: State<'_, AppState>) -> Result<Vec<String>, String> {
    let root = current_vault_path(&state.db)?;
    vault::list_all_notes_flat(&root)
}

#[tauri::command]
pub fn read_note(state: State<'_, AppState>, path: String) -> Result<NoteContent, String> {
    let root = current_vault_path(&state.db)?;
    vault::read_note(&root, &path)
}

#[tauri::command]
pub fn save_note(
    state: State<'_, AppState>,
    path: String,
    content: String,
) -> Result<NoteContent, String> {
    let root = current_vault_path(&state.db)?;
    let note = vault::save_note(&root, &path, &content)?;
    let _ = state.db.remove_tombstone("note", &note.path);
    Ok(note)
}

#[tauri::command]
pub fn create_note(
    state: State<'_, AppState>,
    folder: String,
    name: String,
) -> Result<NoteContent, String> {
    let root = current_vault_path(&state.db)?;
    let note = vault::create_note(&root, &folder, &name)?;
    let _ = state.db.remove_tombstone("note", &note.path);
    Ok(note)
}

#[tauri::command]
pub fn create_folder(state: State<'_, AppState>, path: String) -> Result<(), String> {
    let root = current_vault_path(&state.db)?;
    vault::create_folder(&root, &path)
}

#[tauri::command]
pub fn rename_item(
    state: State<'_, AppState>,
    old_path: String,
    new_name: String,
) -> Result<String, String> {
    let root = current_vault_path(&state.db)?;
    let affected_old = vault::list_notes_under_path(&root, &old_path).unwrap_or_default();
    let new_rel = vault::rename_item(&root, &old_path, &new_name)?;
    let deleted_at = Utc::now().timestamp();
    for old_note in affected_old {
        let _ = state.db.record_tombstone("note", &old_note, deleted_at);
    }
    for new_note in vault::list_notes_under_path(&root, &new_rel).unwrap_or_default() {
        let _ = state.db.remove_tombstone("note", &new_note);
    }
    Ok(new_rel)
}

#[tauri::command]
pub fn delete_item(state: State<'_, AppState>, path: String) -> Result<(), String> {
    let root = current_vault_path(&state.db)?;
    let affected = vault::list_notes_under_path(&root, &path).unwrap_or_default();
    vault::delete_item(&root, &path)?;
    let deleted_at = Utc::now().timestamp();
    for note_path in affected {
        let _ = state.db.record_tombstone("note", &note_path, deleted_at);
    }
    Ok(())
}

#[tauri::command]
pub fn resolve_wiki_link(state: State<'_, AppState>, target: String) -> Result<NoteContent, String> {
    let root = current_vault_path(&state.db)?;
    let note = vault::resolve_wiki_link(&root, &target)?;
    let _ = state.db.remove_tombstone("note", &note.path);
    Ok(note)
}

#[tauri::command]
pub fn search_notes(
    state: State<'_, AppState>,
    query: String,
    tag_filter: Option<String>,
) -> Result<Vec<SearchResult>, String> {
    let root = current_vault_path(&state.db)?;
    vault::search_notes(&root, &query, tag_filter.as_deref())
}

#[tauri::command]
pub fn list_tags(state: State<'_, AppState>) -> Result<Vec<TagCount>, String> {
    let root = current_vault_path(&state.db)?;
    vault::list_all_tags(&root)
}

// ==================== TASKS ====================

#[tauri::command]
pub fn list_tasks(state: State<'_, AppState>) -> Result<Vec<Task>, String> {
    state.db.list_tasks()
}

#[tauri::command]
pub fn upsert_task(state: State<'_, AppState>, input: TaskInput) -> Result<Task, String> {
    state.db.upsert_task(input)
}

#[tauri::command]
pub fn move_task(
    state: State<'_, AppState>,
    id: String,
    status: String,
    position: i32,
) -> Result<Task, String> {
    state.db.move_task(&id, &status, position)
}

#[tauri::command]
pub fn delete_task(state: State<'_, AppState>, id: String) -> Result<(), String> {
    state.db.delete_task(&id)
}

// ==================== CALENDAR EVENTS ====================

#[tauri::command]
pub fn list_events(state: State<'_, AppState>) -> Result<Vec<CalendarEvent>, String> {
    state.db.list_events()
}

#[tauri::command]
pub fn upsert_event(
    state: State<'_, AppState>,
    input: CalendarEventInput,
) -> Result<CalendarEvent, String> {
    state.db.upsert_event(input)
}

#[tauri::command]
pub fn delete_event(state: State<'_, AppState>, id: String) -> Result<(), String> {
    state.db.delete_event(&id)
}

// ==================== NOTIFICATIONS & TELEGRAM ====================

#[tauri::command]
pub async fn test_telegram(
    state: State<'_, AppState>,
    token: String,
    chat_id: String,
) -> Result<String, String> {
    let effective_token = if token.trim().is_empty() {
        state.db.get_settings()?.telegram_bot_token
    } else {
        token
    };
    let effective_chat = if chat_id.trim().is_empty() {
        state.db.get_settings()?.telegram_chat_id
    } else {
        chat_id
    };
    telegram::test_connection(&effective_token, &effective_chat).await
}

#[tauri::command]
pub fn test_pc_notification(app: AppHandle) -> Result<String, String> {
    app.notification()
        .builder()
        .title("NotesReminder")
        .body("Уведомления на ПК работают отлично!")
        .show()
        .map_err(|e| format!("Ошибка отправки уведомления: {e}"))?;
    Ok("Уведомление отправлено на ПК".to_string())
}

#[tauri::command]
pub async fn send_note_to_telegram(
    state: State<'_, AppState>,
    path: String,
) -> Result<String, String> {
    let settings = state.db.get_settings()?;
    let root = PathBuf::from(&settings.vault_path);
    let note = vault::read_note(&root, &path)?;
    let html = telegram::format_note_for_telegram(&note.title, &note.content);
    telegram::send_message(
        &settings.telegram_bot_token,
        &settings.telegram_chat_id,
        &html,
    )
    .await?;
    Ok(format!("Заметка «{}» отправлена в Telegram", note.title))
}

#[tauri::command]
pub async fn send_task_to_telegram(
    state: State<'_, AppState>,
    id: String,
) -> Result<String, String> {
    let settings = state.db.get_settings()?;
    let task = state.db.get_task_by_id(&id)?;
    let html = telegram::format_task_reminder(&task);
    telegram::send_message(
        &settings.telegram_bot_token,
        &settings.telegram_chat_id,
        &html,
    )
    .await?;
    Ok(format!("Задача «{}» отправлена в Telegram", task.title))
}

#[tauri::command]
pub async fn send_event_to_telegram(
    state: State<'_, AppState>,
    id: String,
) -> Result<String, String> {
    let settings = state.db.get_settings()?;
    let ev = state.db.get_event_by_id(&id)?;
    let html = telegram::format_event_reminder(&ev);
    telegram::send_message(
        &settings.telegram_bot_token,
        &settings.telegram_chat_id,
        &html,
    )
    .await?;
    Ok(format!("Событие «{}» отправлено в Telegram", ev.title))
}

// ==================== SYNC (GITHUB + LAN P2P) ====================

#[tauri::command]
pub fn get_sync_settings(state: State<'_, AppState>) -> Result<SyncSettings, String> {
    state
        .db
        .get_sync_settings()
        .map(SyncSettings::redacted_for_frontend)
}

#[tauri::command]
pub async fn save_sync_settings(
    app: AppHandle,
    state: State<'_, AppState>,
    settings: SyncSettings,
) -> Result<SyncSettings, String> {
    let saved = state.db.save_sync_settings(&settings)?;
    state
        .sync
        .reconfigure_lan(Arc::clone(&state.db), Some(app))
        .await?;
    Ok(saved.redacted_for_frontend())
}

#[tauri::command]
pub fn get_sync_status(state: State<'_, AppState>) -> Result<SyncStatusInfo, String> {
    state.sync.status_info(&state.db)
}

#[tauri::command]
pub fn generate_lan_secret() -> String {
    sync::generate_pairing_secret()
}

#[tauri::command]
pub async fn test_github_sync(
    state: State<'_, AppState>,
    repo: String,
    branch: String,
    token: String,
) -> Result<String, String> {
    let saved = state.db.get_sync_settings()?;
    let eff_repo = if repo.trim().is_empty() {
        saved.github_repo
    } else {
        repo
    };
    let eff_branch = if branch.trim().is_empty() {
        saved.github_branch
    } else {
        branch
    };
    let eff_token = if token.trim().is_empty() {
        saved.github_token
    } else {
        token
    };
    sync::github::test_connection(&eff_repo, &eff_branch, &eff_token).await
}

#[tauri::command]
pub async fn sync_github_now(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<SyncReport, String> {
    let report = state.sync.sync_github(&state.db).await?;
    let _ = app.emit("sync-completed", report.clone());
    Ok(report)
}

#[tauri::command]
pub async fn discover_lan_peers(state: State<'_, AppState>) -> Result<Vec<DiscoveredPeer>, String> {
    let settings = state.db.get_sync_settings()?;
    sync::lan::discover_lan_peers(&settings.device_id).await
}

#[tauri::command]
pub async fn ping_lan_peer(
    state: State<'_, AppState>,
    address: String,
    secret: String,
) -> Result<LanPingResponse, String> {
    let eff_secret = if secret.trim().is_empty() {
        state.db.get_sync_settings()?.lan_secret
    } else {
        secret
    };
    sync::lan::ping_lan_peer(&address, &eff_secret).await
}

#[tauri::command]
pub async fn sync_lan_peer_now(
    app: AppHandle,
    state: State<'_, AppState>,
    address: String,
) -> Result<SyncReport, String> {
    let report = state.sync.sync_lan_peer(&state.db, &address).await?;
    let _ = app.emit("sync-completed", report.clone());
    Ok(report)
}

#[tauri::command]
pub async fn sync_all_now(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<SyncReport>, String> {
    let reports = state.sync.sync_all(&state.db, false).await?;
    for rep in &reports {
        let _ = app.emit("sync-completed", rep.clone());
    }
    Ok(reports)
}
