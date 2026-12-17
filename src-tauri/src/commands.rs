use crate::db::Db;
use crate::models::{
    AppSettings, CalendarEvent, CalendarEventInput, NoteContent, SearchResult, TagCount, Task,
    TaskInput, VaultNode,
};
use crate::{telegram, vault};
use std::path::PathBuf;
use std::sync::Arc;
use tauri::{AppHandle, State};
use tauri_plugin_notification::NotificationExt;

pub struct AppState {
    pub db: Arc<Db>,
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
    vault::save_note(&root, &path, &content)
}

#[tauri::command]
pub fn create_note(
    state: State<'_, AppState>,
    folder: String,
    name: String,
) -> Result<NoteContent, String> {
    let root = current_vault_path(&state.db)?;
    vault::create_note(&root, &folder, &name)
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
    vault::rename_item(&root, &old_path, &new_name)
}

#[tauri::command]
pub fn delete_item(state: State<'_, AppState>, path: String) -> Result<(), String> {
    let root = current_vault_path(&state.db)?;
    vault::delete_item(&root, &path)
}

#[tauri::command]
pub fn resolve_wiki_link(state: State<'_, AppState>, target: String) -> Result<NoteContent, String> {
    let root = current_vault_path(&state.db)?;
    vault::resolve_wiki_link(&root, &target)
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
