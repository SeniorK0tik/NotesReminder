use crate::models::{
    AppSettings, CalendarEvent, CalendarEventInput, LanPeerConfig, SyncSettings, SyncTombstone,
    Task, TaskInput,
};
use crate::telegram;
use crate::vault::{default_vault_dir, validate_vault_root};
use chrono::{DateTime, Duration, Local, NaiveDate, NaiveDateTime, NaiveTime, SecondsFormat, TimeZone, Utc};
use regex::Regex;
use rusqlite::{params, Connection};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use uuid::Uuid;

fn github_repo_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^[A-Za-z0-9_.-]{1,100}/[A-Za-z0-9_.-]{1,100}$").expect("valid repo regex")
    })
}

fn github_branch_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^[A-Za-z0-9._/\-]{1,120}$").expect("valid branch regex")
    })
}

pub fn validate_github_repo(repo: &str) -> Result<String, String> {
    let trimmed = repo.trim().trim_end_matches(".git").trim_matches('/');
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.contains("..") || !github_repo_regex().is_match(trimmed) {
        return Err("Некорректный формат репозитория GitHub (ожидается owner/repo)".to_string());
    }
    Ok(trimmed.to_string())
}

pub fn validate_github_branch(branch: &str) -> Result<String, String> {
    let trimmed = branch.trim();
    if trimmed.is_empty() {
        return Ok("main".to_string());
    }
    if trimmed.contains("..")
        || trimmed.starts_with('/')
        || trimmed.ends_with('/')
        || !github_branch_regex().is_match(trimmed)
    {
        return Err("Некорректное имя ветки GitHub".to_string());
    }
    Ok(trimmed.to_string())
}

pub fn validate_lan_address(addr: &str) -> Result<String, String> {
    let trimmed = addr.trim();
    let trimmed = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"))
        .unwrap_or(trimmed)
        .trim_end_matches('/');
    if trimmed.is_empty() || trimmed.contains('/') || trimmed.contains(' ') || trimmed.contains('\0')
    {
        return Err("Некорректный адрес устройства (ожидается IP:порт)".to_string());
    }
    let (host, port_str) = trimmed
        .rsplit_once(':')
        .ok_or_else(|| "Укажите адрес в формате IP:порт (например, 192.168.1.10:48731)".to_string())?;
    if host.is_empty() {
        return Err("Не указан IP или хост устройства".to_string());
    }
    let port: u16 = port_str
        .parse()
        .map_err(|_| "Некорректный порт устройства (1024–65535)".to_string())?;
    if port < 1024 {
        return Err("Порт должен быть в диапазоне 1024–65535".to_string());
    }
    Ok(format!("{host}:{port}"))
}

pub fn now_utc_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true)
}

pub fn parse_timestamp_utc(s: &str) -> i64 {
    let trimmed = s.trim();
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return dt.timestamp();
    }
    if let Some(naive) = parse_local_datetime(trimmed) {
        if let Some(local_dt) = Local.from_local_datetime(&naive).earliest() {
            return local_dt.timestamp();
        }
        return naive.and_utc().timestamp();
    }
    0
}

fn default_device_name() -> String {
    if let Ok(h) = std::fs::read_to_string("/etc/hostname") {
        let h = h.trim();
        if !h.is_empty() {
            return h.to_string();
        }
    }
    if let Ok(h) = std::env::var("HOSTNAME").or_else(|_| std::env::var("COMPUTERNAME")) {
        let h = h.trim();
        if !h.is_empty() {
            return h.to_string();
        }
    }
    "NotesReminder PC".to_string()
}

fn validate_task_status(status: &str) -> Result<&str, String> {
    match status {
        "todo" | "in_progress" | "done" => Ok(status),
        _ => Err("Недопустимый статус задачи".to_string()),
    }
}

fn validate_task_priority(priority: &str) -> Result<&str, String> {
    match priority {
        "low" | "medium" | "high" | "urgent" => Ok(priority),
        _ => Err("Недопустимый приоритет задачи".to_string()),
    }
}

fn validate_hex_color(color: &str) -> Result<&str, String> {
    let trimmed = color.trim();
    let bytes = trimmed.as_bytes();
    if bytes.len() == 7 && bytes[0] == b'#' && bytes[1..].iter().all(|b| b.is_ascii_hexdigit()) {
        Ok(trimmed)
    } else {
        Err("Недопустимый формат цвета (ожидается #RRGGBB)".to_string())
    }
}

fn validate_iso_date(date: &str) -> Result<(), String> {
    if NaiveDate::parse_from_str(date.trim(), "%Y-%m-%d").is_ok() {
        Ok(())
    } else {
        Err("Недопустимый формат даты (ожидается ГГГГ-ММ-ДД)".to_string())
    }
}

fn validate_time_str(time: &str) -> Result<(), String> {
    let t = time.trim();
    if NaiveTime::parse_from_str(t, "%H:%M").is_ok()
        || NaiveTime::parse_from_str(t, "%H:%M:%S").is_ok()
    {
        Ok(())
    } else {
        Err("Недопустимый формат времени (ожидается ЧЧ:ММ)".to_string())
    }
}

fn sanitize_theme(theme: &str) -> &str {
    match theme {
        "obsidian" | "catppuccin" | "tokyo-night" | "nord" | "dracula" => theme,
        _ => "obsidian",
    }
}

fn sanitize_editor_mode(mode: &str) -> &str {
    match mode {
        "edit" | "split" | "preview" => mode,
        _ => "split",
    }
}

#[cfg(unix)]
fn restrict_path_permissions(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    if path.exists() {
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
    }
}

pub struct Db {
    conn: Mutex<Connection>,
}

impl Db {
    pub fn open(db_path: &Path) -> Result<Self, String> {
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Не удалось создать директорию БД: {e}"))?;
            #[cfg(unix)]
            restrict_path_permissions(parent, 0o700);
        }
        let conn = Connection::open(db_path)
            .map_err(|e| format!("Не удалось открыть SQLite БД: {e}"))?;
        let db = Self {
            conn: Mutex::new(conn),
        };
        db.init_schema()?;
        #[cfg(unix)]
        {
            restrict_path_permissions(db_path, 0o600);
            let wal = Path::new(&format!("{}-wal", db_path.display())).to_path_buf();
            let shm = Path::new(&format!("{}-shm", db_path.display())).to_path_buf();
            restrict_path_permissions(&wal, 0o600);
            restrict_path_permissions(&shm, 0o600);
        }
        Ok(db)
    }

    fn init_schema(&self) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            CREATE TABLE IF NOT EXISTS settings (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS tasks (
                id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                description TEXT NOT NULL DEFAULT '',
                status TEXT NOT NULL DEFAULT 'todo',
                priority TEXT NOT NULL DEFAULT 'medium',
                due_date TEXT,
                reminder_at TEXT,
                notify_pc INTEGER NOT NULL DEFAULT 1,
                notify_telegram INTEGER NOT NULL DEFAULT 0,
                notified INTEGER NOT NULL DEFAULT 0,
                tags TEXT NOT NULL DEFAULT '[]',
                linked_note TEXT,
                position INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS calendar_events (
                id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                description TEXT NOT NULL DEFAULT '',
                date TEXT NOT NULL,
                time TEXT,
                reminder_minutes_before INTEGER NOT NULL DEFAULT 0,
                notify_pc INTEGER NOT NULL DEFAULT 1,
                notify_telegram INTEGER NOT NULL DEFAULT 0,
                notified INTEGER NOT NULL DEFAULT 0,
                color TEXT NOT NULL DEFAULT '#a882ff',
                linked_note TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS sync_tombstones (
                entity_type TEXT NOT NULL,
                entity_id TEXT NOT NULL,
                deleted_at INTEGER NOT NULL,
                PRIMARY KEY (entity_type, entity_id)
            );

            CREATE TABLE IF NOT EXISTS sync_base_state (
                target TEXT NOT NULL,
                rel_path TEXT NOT NULL,
                content_hash TEXT NOT NULL,
                synced_at INTEGER NOT NULL,
                PRIMARY KEY (target, rel_path)
            );
            ",
        )
        .map_err(|e| format!("Ошибка инициализации схемы БД: {e}"))?;
        Ok(())
    }

    pub fn get_settings(&self) -> Result<AppSettings, String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let default_vault = default_vault_dir().to_string_lossy().to_string();
        let mut settings = AppSettings::default_with_vault(default_vault);

        let mut stmt = conn
            .prepare("SELECT key, value FROM settings")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|e| e.to_string())?;

        for row in rows.flatten() {
            let (k, v) = row;
            match k.as_str() {
                "vault_path" if !v.trim().is_empty() => settings.vault_path = v,
                "theme" => settings.theme = v,
                "telegram_bot_token" => settings.telegram_bot_token = v,
                "telegram_chat_id" => settings.telegram_chat_id = v,
                "telegram_enabled" => settings.telegram_enabled = v == "true",
                "pc_notifications_enabled" => settings.pc_notifications_enabled = v == "true",
                "minimize_to_tray" => settings.minimize_to_tray = v == "true",
                "editor_mode" => settings.editor_mode = v,
                "font_size" => {
                    if let Ok(sz) = v.parse::<u32>() {
                        settings.font_size = sz.clamp(12, 24);
                    }
                }
                _ => {}
            }
        }
        settings.has_telegram_bot_token = !settings.telegram_bot_token.trim().is_empty();
        Ok(settings)
    }

    pub fn save_settings(&self, settings: &AppSettings) -> Result<AppSettings, String> {
        let vault_path = settings.vault_path.trim();
        validate_vault_root(Path::new(vault_path))?;

        let existing_token: String = {
            let conn = self.conn.lock().map_err(|e| e.to_string())?;
            conn.query_row(
                "SELECT value FROM settings WHERE key = 'telegram_bot_token'",
                [],
                |r| r.get(0),
            )
            .unwrap_or_default()
        };

        let next_token = if settings.clear_telegram_bot_token {
            String::new()
        } else if !settings.telegram_bot_token.trim().is_empty() {
            telegram::validate_bot_token(&settings.telegram_bot_token)?.to_string()
        } else {
            existing_token
        };

        let next_chat_id = if settings.telegram_chat_id.trim().is_empty() {
            String::new()
        } else {
            telegram::validate_chat_id(&settings.telegram_chat_id)?.to_string()
        };

        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let pairs = [
            ("vault_path", vault_path.to_string()),
            ("theme", sanitize_theme(&settings.theme).to_string()),
            ("telegram_bot_token", next_token),
            ("telegram_chat_id", next_chat_id),
            ("telegram_enabled", settings.telegram_enabled.to_string()),
            (
                "pc_notifications_enabled",
                settings.pc_notifications_enabled.to_string(),
            ),
            ("minimize_to_tray", settings.minimize_to_tray.to_string()),
            (
                "editor_mode",
                sanitize_editor_mode(&settings.editor_mode).to_string(),
            ),
            ("font_size", settings.font_size.clamp(12, 24).to_string()),
        ];

        for (k, v) in pairs {
            conn.execute(
                "INSERT INTO settings (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![k, v],
            )
            .map_err(|e| format!("Ошибка сохранения настройки {k}: {e}"))?;
        }
        drop(conn);
        self.get_settings()
    }

    // ==================== TASKS ====================

    pub fn list_tasks(&self) -> Result<Vec<Task>, String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let mut stmt = conn
            .prepare(
                "SELECT id, title, description, status, priority, due_date, reminder_at,
                        notify_pc, notify_telegram, notified, tags, linked_note, position,
                        created_at, updated_at
                 FROM tasks
                 ORDER BY position ASC, created_at DESC",
            )
            .map_err(|e| e.to_string())?;

        let rows = stmt
            .query_map([], |row| {
                let tags_json: String = row.get(10)?;
                let tags: Vec<String> = serde_json::from_str(&tags_json).unwrap_or_default();
                Ok(Task {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    description: row.get(2)?,
                    status: row.get(3)?,
                    priority: row.get(4)?,
                    due_date: row.get(5)?,
                    reminder_at: row.get(6)?,
                    notify_pc: row.get::<_, i32>(7)? != 0,
                    notify_telegram: row.get::<_, i32>(8)? != 0,
                    notified: row.get::<_, i32>(9)? != 0,
                    tags,
                    linked_note: row.get(11)?,
                    position: row.get(12)?,
                    created_at: row.get(13)?,
                    updated_at: row.get(14)?,
                })
            })
            .map_err(|e| e.to_string())?;

        let mut tasks = Vec::new();
        for r in rows {
            tasks.push(r.map_err(|e| e.to_string())?);
        }
        Ok(tasks)
    }

    pub fn upsert_task(&self, input: TaskInput) -> Result<Task, String> {
        if input.title.trim().is_empty() {
            return Err("Название задачи не может быть пустым".to_string());
        }
        validate_task_status(&input.status)?;
        validate_task_priority(&input.priority)?;
        if let Some(ref d) = input.due_date {
            if !d.trim().is_empty() {
                validate_iso_date(d)?;
            }
        }
        if let Some(ref r) = input.reminder_at {
            if !r.trim().is_empty() && parse_local_datetime(r).is_none() {
                return Err("Недопустимый формат времени напоминания".to_string());
            }
        }
        let now = now_utc_iso();
        let tags_json = serde_json::to_string(&input.tags).unwrap_or_else(|_| "[]".to_string());
        let conn = self.conn.lock().map_err(|e| e.to_string())?;

        if let Some(id) = input.id.filter(|s| !s.is_empty()) {
            let prev_reminder: Option<String> = conn
                .query_row("SELECT reminder_at FROM tasks WHERE id = ?1", params![&id], |r| r.get(0))
                .ok()
                .flatten();
            let reset_notified = prev_reminder != input.reminder_at;

            if reset_notified {
                conn.execute(
                    "UPDATE tasks SET title=?1, description=?2, status=?3, priority=?4,
                     due_date=?5, reminder_at=?6, notify_pc=?7, notify_telegram=?8,
                     notified=0, tags=?9, linked_note=?10, updated_at=?11
                     WHERE id=?12",
                    params![
                        input.title.trim(),
                        input.description,
                        input.status,
                        input.priority,
                        input.due_date,
                        input.reminder_at,
                        input.notify_pc as i32,
                        input.notify_telegram as i32,
                        tags_json,
                        input.linked_note,
                        now,
                        &id
                    ],
                )
                .map_err(|e| format!("Ошибка обновления задачи: {e}"))?;
            } else {
                conn.execute(
                    "UPDATE tasks SET title=?1, description=?2, status=?3, priority=?4,
                     due_date=?5, reminder_at=?6, notify_pc=?7, notify_telegram=?8,
                     tags=?9, linked_note=?10, updated_at=?11
                     WHERE id=?12",
                    params![
                        input.title.trim(),
                        input.description,
                        input.status,
                        input.priority,
                        input.due_date,
                        input.reminder_at,
                        input.notify_pc as i32,
                        input.notify_telegram as i32,
                        tags_json,
                        input.linked_note,
                        now,
                        &id
                    ],
                )
                .map_err(|e| format!("Ошибка обновления задачи: {e}"))?;
            }
            let _ = conn.execute(
                "DELETE FROM sync_tombstones WHERE entity_type = 'task' AND entity_id = ?1",
                params![&id],
            );
            drop(conn);
            self.get_task_by_id(&id)
        } else {
            let id = Uuid::new_v4().to_string();
            let max_pos: i32 = conn
                .query_row(
                    "SELECT COALESCE(MAX(position), -1) FROM tasks WHERE status = ?1",
                    params![&input.status],
                    |r| r.get(0),
                )
                .unwrap_or(-1);
            let pos = input.position.unwrap_or(max_pos + 1);
            conn.execute(
                "INSERT INTO tasks (id, title, description, status, priority, due_date, reminder_at,
                 notify_pc, notify_telegram, notified, tags, linked_note, position, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0, ?10, ?11, ?12, ?13, ?14)",
                params![
                    &id,
                    input.title.trim(),
                    input.description,
                    input.status,
                    input.priority,
                    input.due_date,
                    input.reminder_at,
                    input.notify_pc as i32,
                    input.notify_telegram as i32,
                    tags_json,
                    input.linked_note,
                    pos,
                    &now,
                    &now
                ],
            )
            .map_err(|e| format!("Ошибка создания задачи: {e}"))?;
            let _ = conn.execute(
                "DELETE FROM sync_tombstones WHERE entity_type = 'task' AND entity_id = ?1",
                params![&id],
            );
            drop(conn);
            self.get_task_by_id(&id)
        }
    }

    pub fn get_task_by_id(&self, id: &str) -> Result<Task, String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.query_row(
            "SELECT id, title, description, status, priority, due_date, reminder_at,
                    notify_pc, notify_telegram, notified, tags, linked_note, position,
                    created_at, updated_at
             FROM tasks WHERE id = ?1",
            params![id],
            |row| {
                let tags_json: String = row.get(10)?;
                let tags: Vec<String> = serde_json::from_str(&tags_json).unwrap_or_default();
                Ok(Task {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    description: row.get(2)?,
                    status: row.get(3)?,
                    priority: row.get(4)?,
                    due_date: row.get(5)?,
                    reminder_at: row.get(6)?,
                    notify_pc: row.get::<_, i32>(7)? != 0,
                    notify_telegram: row.get::<_, i32>(8)? != 0,
                    notified: row.get::<_, i32>(9)? != 0,
                    tags,
                    linked_note: row.get(11)?,
                    position: row.get(12)?,
                    created_at: row.get(13)?,
                    updated_at: row.get(14)?,
                })
            },
        )
        .map_err(|e| format!("Задача не найдена: {e}"))
    }

    pub fn move_task(&self, id: &str, new_status: &str, new_position: i32) -> Result<Task, String> {
        validate_task_status(new_status)?;
        let now = now_utc_iso();
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute(
            "UPDATE tasks SET status = ?1, position = ?2, updated_at = ?3 WHERE id = ?4",
            params![new_status, new_position, now, id],
        )
        .map_err(|e| format!("Ошибка перемещения задачи: {e}"))?;
        drop(conn);
        self.get_task_by_id(id)
    }

    pub fn delete_task(&self, id: &str) -> Result<(), String> {
        let deleted_at = Utc::now().timestamp();
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute("DELETE FROM tasks WHERE id = ?1", params![id])
            .map_err(|e| format!("Ошибка удаления задачи: {e}"))?;
        conn.execute(
            "INSERT INTO sync_tombstones (entity_type, entity_id, deleted_at) VALUES ('task', ?1, ?2)
             ON CONFLICT(entity_type, entity_id) DO UPDATE SET deleted_at = excluded.deleted_at",
            params![id, deleted_at],
        )
        .map_err(|e| format!("Ошибка записи маркера удаления задачи: {e}"))?;
        Ok(())
    }

    pub fn get_due_tasks(&self, now: NaiveDateTime) -> Result<Vec<Task>, String> {
        let all = self.list_tasks()?;
        let mut due = Vec::new();
        for task in all {
            if task.notified || task.status == "done" {
                continue;
            }
            if !task.notify_pc && !task.notify_telegram {
                continue;
            }
            if let Some(ref rem) = task.reminder_at {
                if let Some(dt) = parse_local_datetime(rem) {
                    if dt <= now {
                        due.push(task);
                    }
                }
            }
        }
        Ok(due)
    }

    pub fn mark_task_notified(&self, id: &str) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute("UPDATE tasks SET notified = 1 WHERE id = ?1", params![id])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    // ==================== CALENDAR EVENTS ====================

    pub fn list_events(&self) -> Result<Vec<CalendarEvent>, String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let mut stmt = conn
            .prepare(
                "SELECT id, title, description, date, time, reminder_minutes_before,
                        notify_pc, notify_telegram, notified, color, linked_note,
                        created_at, updated_at
                 FROM calendar_events
                 ORDER BY date ASC, COALESCE(time, '99:99') ASC",
            )
            .map_err(|e| e.to_string())?;

        let rows = stmt
            .query_map([], |row| {
                Ok(CalendarEvent {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    description: row.get(2)?,
                    date: row.get(3)?,
                    time: row.get(4)?,
                    reminder_minutes_before: row.get(5)?,
                    notify_pc: row.get::<_, i32>(6)? != 0,
                    notify_telegram: row.get::<_, i32>(7)? != 0,
                    notified: row.get::<_, i32>(8)? != 0,
                    color: row.get(9)?,
                    linked_note: row.get(10)?,
                    created_at: row.get(11)?,
                    updated_at: row.get(12)?,
                })
            })
            .map_err(|e| e.to_string())?;

        let mut events = Vec::new();
        for r in rows {
            events.push(r.map_err(|e| e.to_string())?);
        }
        Ok(events)
    }

    pub fn upsert_event(&self, input: CalendarEventInput) -> Result<CalendarEvent, String> {
        if input.title.trim().is_empty() {
            return Err("Название события не может быть пустым".to_string());
        }
        validate_iso_date(&input.date)?;
        if let Some(ref t) = input.time {
            if !t.trim().is_empty() {
                validate_time_str(t)?;
            }
        }
        let color = validate_hex_color(&input.color)?.to_string();
        let now = now_utc_iso();
        let conn = self.conn.lock().map_err(|e| e.to_string())?;

        if let Some(id) = input.id.filter(|s| !s.is_empty()) {
            let prev: Option<(String, Option<String>, i32)> = conn
                .query_row(
                    "SELECT date, time, reminder_minutes_before FROM calendar_events WHERE id = ?1",
                    params![&id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .ok();
            let reset_notified = prev
                .map(|(d, t, m)| d != input.date || t != input.time || m != input.reminder_minutes_before)
                .unwrap_or(true);

            if reset_notified {
                conn.execute(
                    "UPDATE calendar_events SET title=?1, description=?2, date=?3, time=?4,
                     reminder_minutes_before=?5, notify_pc=?6, notify_telegram=?7, notified=0,
                     color=?8, linked_note=?9, updated_at=?10
                     WHERE id=?11",
                    params![
                        input.title.trim(),
                        input.description,
                        input.date,
                        input.time,
                        input.reminder_minutes_before,
                        input.notify_pc as i32,
                        input.notify_telegram as i32,
                        color,
                        input.linked_note,
                        now,
                        &id
                    ],
                )
                .map_err(|e| format!("Ошибка обновления события: {e}"))?;
            } else {
                conn.execute(
                    "UPDATE calendar_events SET title=?1, description=?2, date=?3, time=?4,
                     reminder_minutes_before=?5, notify_pc=?6, notify_telegram=?7,
                     color=?8, linked_note=?9, updated_at=?10
                     WHERE id=?11",
                    params![
                        input.title.trim(),
                        input.description,
                        input.date,
                        input.time,
                        input.reminder_minutes_before,
                        input.notify_pc as i32,
                        input.notify_telegram as i32,
                        color,
                        input.linked_note,
                        now,
                        &id
                    ],
                )
                .map_err(|e| format!("Ошибка обновления события: {e}"))?;
            }
            let _ = conn.execute(
                "DELETE FROM sync_tombstones WHERE entity_type = 'event' AND entity_id = ?1",
                params![&id],
            );
            drop(conn);
            self.get_event_by_id(&id)
        } else {
            let id = Uuid::new_v4().to_string();
            conn.execute(
                "INSERT INTO calendar_events (id, title, description, date, time, reminder_minutes_before,
                 notify_pc, notify_telegram, notified, color, linked_note, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0, ?9, ?10, ?11, ?12)",
                params![
                    &id,
                    input.title.trim(),
                    input.description,
                    input.date,
                    input.time,
                    input.reminder_minutes_before,
                    input.notify_pc as i32,
                    input.notify_telegram as i32,
                    color,
                    input.linked_note,
                    &now,
                    &now
                ],
            )
            .map_err(|e| format!("Ошибка создания события: {e}"))?;
            let _ = conn.execute(
                "DELETE FROM sync_tombstones WHERE entity_type = 'event' AND entity_id = ?1",
                params![&id],
            );
            drop(conn);
            self.get_event_by_id(&id)
        }
    }

    pub fn get_event_by_id(&self, id: &str) -> Result<CalendarEvent, String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.query_row(
            "SELECT id, title, description, date, time, reminder_minutes_before,
                    notify_pc, notify_telegram, notified, color, linked_note,
                    created_at, updated_at
             FROM calendar_events WHERE id = ?1",
            params![id],
            |row| {
                Ok(CalendarEvent {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    description: row.get(2)?,
                    date: row.get(3)?,
                    time: row.get(4)?,
                    reminder_minutes_before: row.get(5)?,
                    notify_pc: row.get::<_, i32>(6)? != 0,
                    notify_telegram: row.get::<_, i32>(7)? != 0,
                    notified: row.get::<_, i32>(8)? != 0,
                    color: row.get(9)?,
                    linked_note: row.get(10)?,
                    created_at: row.get(11)?,
                    updated_at: row.get(12)?,
                })
            },
        )
        .map_err(|e| format!("Событие не найдено: {e}"))
    }

    pub fn delete_event(&self, id: &str) -> Result<(), String> {
        let deleted_at = Utc::now().timestamp();
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute("DELETE FROM calendar_events WHERE id = ?1", params![id])
            .map_err(|e| format!("Ошибка удаления события: {e}"))?;
        conn.execute(
            "INSERT INTO sync_tombstones (entity_type, entity_id, deleted_at) VALUES ('event', ?1, ?2)
             ON CONFLICT(entity_type, entity_id) DO UPDATE SET deleted_at = excluded.deleted_at",
            params![id, deleted_at],
        )
        .map_err(|e| format!("Ошибка записи маркера удаления события: {e}"))?;
        Ok(())
    }

    pub fn get_due_events(&self, now: NaiveDateTime) -> Result<Vec<CalendarEvent>, String> {
        let all = self.list_events()?;
        let mut due = Vec::new();
        for ev in all {
            if ev.notified {
                continue;
            }
            if !ev.notify_pc && !ev.notify_telegram {
                continue;
            }
            if let Ok(date) = NaiveDate::parse_from_str(&ev.date, "%Y-%m-%d") {
                let time = ev
                    .time
                    .as_deref()
                    .filter(|t| !t.trim().is_empty())
                    .and_then(|t| {
                        NaiveTime::parse_from_str(t, "%H:%M")
                            .or_else(|_| NaiveTime::parse_from_str(t, "%H:%M:%S"))
                            .ok()
                    })
                    .unwrap_or_else(|| NaiveTime::from_hms_opt(9, 0, 0).unwrap());

                let event_dt = NaiveDateTime::new(date, time);
                let trigger_dt = event_dt - Duration::minutes(ev.reminder_minutes_before as i64);
                if trigger_dt <= now {
                    due.push(ev);
                }
            }
        }
        Ok(due)
    }

    pub fn mark_event_notified(&self, id: &str) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute(
            "UPDATE calendar_events SET notified = 1 WHERE id = ?1",
            params![id],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    // ==================== SYNC SETTINGS & METADATA ====================

    pub fn get_sync_settings(&self) -> Result<SyncSettings, String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let existing_device_id: Option<String> = conn
            .query_row(
                "SELECT value FROM settings WHERE key = 'sync_device_id'",
                [],
                |r| r.get(0),
            )
            .ok();

        let device_id = match existing_device_id.filter(|s| !s.trim().is_empty()) {
            Some(id) => id,
            None => {
                let id = Uuid::new_v4().to_string();
                let _ = conn.execute(
                    "INSERT INTO settings (key, value) VALUES ('sync_device_id', ?1)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    params![&id],
                );
                id
            }
        };

        let mut s = SyncSettings::default_with_device(device_id, default_device_name());

        let mut stmt = conn
            .prepare("SELECT key, value FROM settings WHERE key LIKE 'sync_%'")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|e| e.to_string())?;

        for row in rows.flatten() {
            let (k, v) = row;
            match k.as_str() {
                "sync_device_name" if !v.trim().is_empty() => s.device_name = v,
                "sync_auto_enabled" => s.auto_sync_enabled = v == "true",
                "sync_auto_interval_minutes" => {
                    if let Ok(m) = v.parse::<u32>() {
                        s.auto_sync_interval_minutes = m.clamp(1, 1440);
                    }
                }
                "sync_github_enabled" => s.github_enabled = v == "true",
                "sync_github_repo" => s.github_repo = v,
                "sync_github_branch" if !v.trim().is_empty() => s.github_branch = v,
                "sync_github_token" => s.github_token = v,
                "sync_github_last_sync_at" if !v.trim().is_empty() => {
                    s.github_last_sync_at = Some(v);
                }
                "sync_lan_enabled" => s.lan_enabled = v == "true",
                "sync_lan_port" => {
                    if let Ok(p) = v.parse::<u16>() {
                        if p >= 1024 {
                            s.lan_port = p;
                        }
                    }
                }
                "sync_lan_secret" => s.lan_secret = v,
                "sync_lan_peers" => {
                    if let Ok(peers) = serde_json::from_str::<Vec<LanPeerConfig>>(&v) {
                        s.lan_peers = peers;
                    }
                }
                "sync_lan_last_sync_at" if !v.trim().is_empty() => {
                    s.lan_last_sync_at = Some(v);
                }
                _ => {}
            }
        }

        s.has_github_token = !s.github_token.trim().is_empty();
        s.has_lan_secret = !s.lan_secret.trim().is_empty();
        Ok(s)
    }

    pub fn save_sync_settings(&self, input: &SyncSettings) -> Result<SyncSettings, String> {
        let current = self.get_sync_settings()?;

        let device_name = input.device_name.trim();
        let next_device_name = if device_name.is_empty() {
            default_device_name()
        } else {
            device_name.chars().take(64).collect()
        };

        let next_repo = validate_github_repo(&input.github_repo)?;
        let next_branch = validate_github_branch(&input.github_branch)?;

        let next_github_token = if input.clear_github_token {
            String::new()
        } else if !input.github_token.trim().is_empty() {
            let t = input.github_token.trim();
            if t.chars().any(|c| c.is_control() || c.is_whitespace()) || t.len() < 10 {
                return Err("Некорректный формат GitHub Personal Access Token".to_string());
            }
            t.to_string()
        } else {
            current.github_token.clone()
        };

        if input.lan_port < 1024 {
            return Err("Порт LAN-синхронизации должен быть в диапазоне 1024–65535".to_string());
        }

        let next_lan_secret = if input.clear_lan_secret {
            String::new()
        } else if !input.lan_secret.trim().is_empty() {
            let sec = input.lan_secret.trim();
            if sec.len() < 6 {
                return Err(
                    "Общий ключ / PIN для локальной синхронизации должен содержать не менее 6 символов"
                        .to_string(),
                );
            }
            if sec.chars().any(|c| c.is_control()) {
                return Err("Общий ключ содержит недопустимые символы".to_string());
            }
            sec.to_string()
        } else {
            current.lan_secret.clone()
        };

        let mut clean_peers = Vec::new();
        for peer in &input.lan_peers {
            let addr = validate_lan_address(&peer.address)?;
            let id = if peer.id.trim().is_empty() {
                Uuid::new_v4().to_string()
            } else {
                peer.id.trim().chars().take(80).collect()
            };
            let name = if peer.name.trim().is_empty() {
                addr.clone()
            } else {
                peer.name.trim().chars().take(64).collect()
            };
            if !clean_peers.iter().any(|p: &LanPeerConfig| p.address == addr) {
                clean_peers.push(LanPeerConfig {
                    id,
                    name,
                    address: addr,
                    last_sync_at: peer.last_sync_at.clone(),
                });
            }
        }
        let peers_json =
            serde_json::to_string(&clean_peers).unwrap_or_else(|_| "[]".to_string());

        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let pairs = [
            ("sync_device_name", next_device_name),
            ("sync_auto_enabled", input.auto_sync_enabled.to_string()),
            (
                "sync_auto_interval_minutes",
                input.auto_sync_interval_minutes.clamp(1, 1440).to_string(),
            ),
            ("sync_github_enabled", input.github_enabled.to_string()),
            ("sync_github_repo", next_repo),
            ("sync_github_branch", next_branch),
            ("sync_github_token", next_github_token),
            ("sync_lan_enabled", input.lan_enabled.to_string()),
            ("sync_lan_port", input.lan_port.to_string()),
            ("sync_lan_secret", next_lan_secret),
            ("sync_lan_peers", peers_json),
        ];

        for (k, v) in pairs {
            conn.execute(
                "INSERT INTO settings (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![k, v],
            )
            .map_err(|e| format!("Ошибка сохранения настройки синхронизации {k}: {e}"))?;
        }
        drop(conn);
        self.get_sync_settings()
    }

    pub fn set_github_last_sync(&self, iso_time: &str) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT INTO settings (key, value) VALUES ('sync_github_last_sync_at', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![iso_time],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn set_lan_last_sync(&self, iso_time: &str, peer_address: Option<&str>) -> Result<(), String> {
        {
            let conn = self.conn.lock().map_err(|e| e.to_string())?;
            conn.execute(
                "INSERT INTO settings (key, value) VALUES ('sync_lan_last_sync_at', ?1)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![iso_time],
            )
            .map_err(|e| e.to_string())?;
        }
        if let Some(addr) = peer_address {
            let mut settings = self.get_sync_settings()?;
            let mut changed = false;
            for peer in &mut settings.lan_peers {
                if peer.address == addr {
                    peer.last_sync_at = Some(iso_time.to_string());
                    changed = true;
                }
            }
            if changed {
                let peers_json =
                    serde_json::to_string(&settings.lan_peers).unwrap_or_else(|_| "[]".to_string());
                let conn = self.conn.lock().map_err(|e| e.to_string())?;
                conn.execute(
                    "INSERT INTO settings (key, value) VALUES ('sync_lan_peers', ?1)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    params![peers_json],
                )
                .map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }

    pub fn record_tombstone(&self, entity_type: &str, entity_id: &str, deleted_at: i64) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT INTO sync_tombstones (entity_type, entity_id, deleted_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(entity_type, entity_id) DO UPDATE SET deleted_at = MAX(deleted_at, excluded.deleted_at)",
            params![entity_type, entity_id, deleted_at],
        )
        .map_err(|e| format!("Ошибка записи маркера удаления: {e}"))?;
        Ok(())
    }

    pub fn remove_tombstone(&self, entity_type: &str, entity_id: &str) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute(
            "DELETE FROM sync_tombstones WHERE entity_type = ?1 AND entity_id = ?2",
            params![entity_type, entity_id],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn list_tombstones(&self) -> Result<Vec<SyncTombstone>, String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let mut stmt = conn
            .prepare("SELECT entity_type, entity_id, deleted_at FROM sync_tombstones")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |row| {
                Ok(SyncTombstone {
                    entity_type: row.get(0)?,
                    entity_id: row.get(1)?,
                    deleted_at: row.get(2)?,
                })
            })
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    pub fn prune_old_tombstones(&self, older_than_epoch: i64) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute(
            "DELETE FROM sync_tombstones WHERE deleted_at < ?1",
            params![older_than_epoch],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn get_base_hashes(&self, target: &str) -> Result<HashMap<String, String>, String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let mut stmt = conn
            .prepare("SELECT rel_path, content_hash FROM sync_base_state WHERE target = ?1")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![target], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|e| e.to_string())?;
        let mut map = HashMap::new();
        for r in rows.flatten() {
            map.insert(r.0, r.1);
        }
        Ok(map)
    }

    pub fn save_base_hashes(&self, target: &str, hashes: &HashMap<String, String>) -> Result<(), String> {
        let now = Utc::now().timestamp();
        let mut conn = self.conn.lock().map_err(|e| e.to_string())?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        tx.execute("DELETE FROM sync_base_state WHERE target = ?1", params![target])
            .map_err(|e| e.to_string())?;
        for (rel_path, hash) in hashes {
            tx.execute(
                "INSERT INTO sync_base_state (target, rel_path, content_hash, synced_at)
                 VALUES (?1, ?2, ?3, ?4)",
                params![target, rel_path, hash, now],
            )
            .map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn apply_synced_task(&self, task: &Task) -> Result<(), String> {
        if task.id.trim().is_empty() || task.title.trim().is_empty() {
            return Err("Некорректная синхронизируемая задача".to_string());
        }
        validate_task_status(&task.status)?;
        validate_task_priority(&task.priority)?;
        if let Some(ref d) = task.due_date {
            if !d.trim().is_empty() {
                validate_iso_date(d)?;
            }
        }
        if let Some(ref r) = task.reminder_at {
            if !r.trim().is_empty() && parse_local_datetime(r).is_none() {
                return Err("Недопустимый формат времени напоминания задачи".to_string());
            }
        }
        let tags_json = serde_json::to_string(&task.tags).unwrap_or_else(|_| "[]".to_string());
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT INTO tasks (id, title, description, status, priority, due_date, reminder_at,
             notify_pc, notify_telegram, notified, tags, linked_note, position, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
             ON CONFLICT(id) DO UPDATE SET
               title = excluded.title,
               description = excluded.description,
               status = excluded.status,
               priority = excluded.priority,
               due_date = excluded.due_date,
               reminder_at = excluded.reminder_at,
               notify_pc = excluded.notify_pc,
               notify_telegram = excluded.notify_telegram,
               notified = excluded.notified,
               tags = excluded.tags,
               linked_note = excluded.linked_note,
               position = excluded.position,
               created_at = excluded.created_at,
               updated_at = excluded.updated_at",
            params![
                &task.id,
                task.title.trim(),
                &task.description,
                &task.status,
                &task.priority,
                &task.due_date,
                &task.reminder_at,
                task.notify_pc as i32,
                task.notify_telegram as i32,
                task.notified as i32,
                tags_json,
                &task.linked_note,
                task.position,
                &task.created_at,
                &task.updated_at,
            ],
        )
        .map_err(|e| format!("Ошибка применения синхронизированной задачи: {e}"))?;
        let _ = conn.execute(
            "DELETE FROM sync_tombstones WHERE entity_type = 'task' AND entity_id = ?1",
            params![&task.id],
        );
        Ok(())
    }

    pub fn delete_task_with_tombstone(&self, id: &str, deleted_at: i64) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute("DELETE FROM tasks WHERE id = ?1", params![id])
            .map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT INTO sync_tombstones (entity_type, entity_id, deleted_at) VALUES ('task', ?1, ?2)
             ON CONFLICT(entity_type, entity_id) DO UPDATE SET deleted_at = MAX(deleted_at, excluded.deleted_at)",
            params![id, deleted_at],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn apply_synced_event(&self, ev: &CalendarEvent) -> Result<(), String> {
        if ev.id.trim().is_empty() || ev.title.trim().is_empty() {
            return Err("Некорректное синхронизируемое событие".to_string());
        }
        validate_iso_date(&ev.date)?;
        if let Some(ref t) = ev.time {
            if !t.trim().is_empty() {
                validate_time_str(t)?;
            }
        }
        let color = validate_hex_color(&ev.color)?;
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT INTO calendar_events (id, title, description, date, time, reminder_minutes_before,
             notify_pc, notify_telegram, notified, color, linked_note, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT(id) DO UPDATE SET
               title = excluded.title,
               description = excluded.description,
               date = excluded.date,
               time = excluded.time,
               reminder_minutes_before = excluded.reminder_minutes_before,
               notify_pc = excluded.notify_pc,
               notify_telegram = excluded.notify_telegram,
               notified = excluded.notified,
               color = excluded.color,
               linked_note = excluded.linked_note,
               created_at = excluded.created_at,
               updated_at = excluded.updated_at",
            params![
                &ev.id,
                ev.title.trim(),
                &ev.description,
                &ev.date,
                &ev.time,
                ev.reminder_minutes_before,
                ev.notify_pc as i32,
                ev.notify_telegram as i32,
                ev.notified as i32,
                color,
                &ev.linked_note,
                &ev.created_at,
                &ev.updated_at,
            ],
        )
        .map_err(|e| format!("Ошибка применения синхронизированного события: {e}"))?;
        let _ = conn.execute(
            "DELETE FROM sync_tombstones WHERE entity_type = 'event' AND entity_id = ?1",
            params![&ev.id],
        );
        Ok(())
    }

    pub fn delete_event_with_tombstone(&self, id: &str, deleted_at: i64) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute("DELETE FROM calendar_events WHERE id = ?1", params![id])
            .map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT INTO sync_tombstones (entity_type, entity_id, deleted_at) VALUES ('event', ?1, ?2)
             ON CONFLICT(entity_type, entity_id) DO UPDATE SET deleted_at = MAX(deleted_at, excluded.deleted_at)",
            params![id, deleted_at],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }
}

pub fn parse_local_datetime(s: &str) -> Option<NaiveDateTime> {
    let trimmed = s.trim();
    NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%dT%H:%M")
        .or_else(|_| NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%dT%H:%M:%S"))
        .or_else(|_| NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M"))
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_db_tasks_and_events_roundtrip() {
        let tmp = std::env::temp_dir().join(format!("notes_rem_test_{}.db", Uuid::new_v4()));
        let db = Db::open(&tmp).expect("open db");

        let task = db
            .upsert_task(TaskInput {
                id: None,
                title: "Протестировать Rust бэкенд".into(),
                description: "Проверить SQLite".into(),
                status: "todo".into(),
                priority: "high".into(),
                due_date: Some("2026-12-20".into()),
                reminder_at: Some("2026-12-15T10:00".into()),
                notify_pc: true,
                notify_telegram: true,
                tags: vec!["rust".into()],
                linked_note: Some("Добро пожаловать.md".into()),
                position: None,
            })
            .expect("insert task");

        assert_eq!(task.status, "todo");
        let moved = db.move_task(&task.id, "in_progress", 0).expect("move");
        assert_eq!(moved.status, "in_progress");

        let due = db
            .get_due_tasks(NaiveDateTime::parse_from_str("2026-12-15T12:00", "%Y-%m-%dT%H:%M").unwrap())
            .expect("due tasks");
        assert_eq!(due.len(), 1);

        db.mark_task_notified(&task.id).expect("mark");
        let due_after = db
            .get_due_tasks(NaiveDateTime::parse_from_str("2026-12-15T12:00", "%Y-%m-%dT%H:%M").unwrap())
            .expect("due after");
        assert!(due_after.is_empty());

        let _ = std::fs::remove_file(tmp);
    }

    #[test]
    fn test_db_security_validation() {
        let tmp = std::env::temp_dir().join(format!("notes_rem_sec_db_{}.db", Uuid::new_v4()));
        let db = Db::open(&tmp).expect("open db");

        // Reject invalid status / priority / date
        assert!(db
            .upsert_task(TaskInput {
                id: None,
                title: "Bad status".into(),
                description: "".into(),
                status: "<img src=x>".into(),
                priority: "medium".into(),
                due_date: None,
                reminder_at: None,
                notify_pc: true,
                notify_telegram: false,
                tags: vec![],
                linked_note: None,
                position: None,
            })
            .is_err());

        // Reject CSS injection in event color
        assert!(db
            .upsert_event(CalendarEventInput {
                id: None,
                title: "Bad color".into(),
                description: "".into(),
                date: "2026-12-20".into(),
                time: Some("10:00".into()),
                reminder_minutes_before: 15,
                notify_pc: true,
                notify_telegram: false,
                color: "red; background: url(https://evil.test)".into(),
                linked_note: None,
            })
            .is_err());

        // Preserve saved Telegram token when saving settings with redacted empty token
        let vault_tmp = std::env::temp_dir().join(format!("notes_rem_v_{}", Uuid::new_v4()));
        let mut s = AppSettings::default_with_vault(vault_tmp.to_string_lossy().to_string());
        s.telegram_bot_token = "123456789:ABCDEFGHIJKLMNOPQRSTUVWXYZ1234".into();
        s.telegram_chat_id = "123456789".into();
        let saved = db.save_settings(&s).expect("save token");
        assert!(saved.has_telegram_bot_token);
        let redacted = saved.redacted_for_frontend();
        assert!(redacted.telegram_bot_token.is_empty());
        assert!(redacted.has_telegram_bot_token);

        let saved_again = db.save_settings(&redacted).expect("keep token");
        assert_eq!(
            saved_again.telegram_bot_token,
            "123456789:ABCDEFGHIJKLMNOPQRSTUVWXYZ1234"
        );

        let _ = std::fs::remove_file(tmp);
    }

    #[test]
    fn test_sync_settings_validation_and_redaction() {
        let tmp = std::env::temp_dir().join(format!("notes_rem_sync_db_{}.db", Uuid::new_v4()));
        let db = Db::open(&tmp).expect("open db");

        let mut s = db.get_sync_settings().expect("default sync settings");
        assert!(!s.device_id.is_empty());

        // Reject invalid repo / short secret / low port
        let mut bad_repo = s.clone();
        bad_repo.github_repo = "owner/../evil".into();
        assert!(db.save_sync_settings(&bad_repo).is_err());

        let mut bad_secret = s.clone();
        bad_secret.lan_secret = "123".into();
        assert!(db.save_sync_settings(&bad_secret).is_err());

        let mut bad_port = s.clone();
        bad_port.lan_port = 80;
        assert!(db.save_sync_settings(&bad_port).is_err());

        // Valid save + redaction preserves stored GitHub token and LAN secret
        s.github_enabled = true;
        s.github_repo = "alice/private-notes".into();
        s.github_branch = "main".into();
        s.github_token = "github_pat_1234567890abcdef".into();
        s.lan_enabled = true;
        s.lan_port = 48731;
        s.lan_secret = "ABCD-1234-EFGH".into();
        s.lan_peers = vec![LanPeerConfig {
            id: "peer-1".into(),
            name: "Work PC".into(),
            address: "192.168.1.50:48731".into(),
            last_sync_at: None,
        }];

        let saved = db.save_sync_settings(&s).expect("save valid sync settings");
        assert!(saved.has_github_token);
        assert!(saved.has_lan_secret);

        let redacted = saved.redacted_for_frontend();
        assert!(redacted.github_token.is_empty());
        assert!(redacted.lan_secret.is_empty());

        let saved_again = db.save_sync_settings(&redacted).expect("preserve secrets");
        assert_eq!(saved_again.github_token, "github_pat_1234567890abcdef");
        assert_eq!(saved_again.lan_secret, "ABCD-1234-EFGH");

        let mut clear_req = saved_again.redacted_for_frontend();
        clear_req.clear_github_token = true;
        clear_req.clear_lan_secret = true;
        let cleared = db.save_sync_settings(&clear_req).expect("clear secrets");
        assert!(!cleared.has_github_token);
        assert!(!cleared.has_lan_secret);

        let _ = std::fs::remove_file(tmp);
    }
}
