use crate::models::{AppSettings, CalendarEvent, CalendarEventInput, Task, TaskInput};
use crate::telegram;
use crate::vault::{default_vault_dir, validate_vault_root};
use chrono::{Duration, Local, NaiveDate, NaiveDateTime, NaiveTime};
use rusqlite::{params, Connection};
use std::path::Path;
use std::sync::Mutex;
use uuid::Uuid;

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
        let now = Local::now().format("%Y-%m-%dT%H:%M:%S").to_string();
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
        let now = Local::now().format("%Y-%m-%dT%H:%M:%S").to_string();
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
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute("DELETE FROM tasks WHERE id = ?1", params![id])
            .map_err(|e| format!("Ошибка удаления задачи: {e}"))?;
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
        let now = Local::now().format("%Y-%m-%dT%H:%M:%S").to_string();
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
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute("DELETE FROM calendar_events WHERE id = ?1", params![id])
            .map_err(|e| format!("Ошибка удаления события: {e}"))?;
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
}
