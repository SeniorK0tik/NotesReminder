use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    pub vault_path: String,
    pub theme: String,
    #[serde(default)]
    pub telegram_bot_token: String,
    #[serde(default)]
    pub has_telegram_bot_token: bool,
    #[serde(default)]
    pub clear_telegram_bot_token: bool,
    pub telegram_chat_id: String,
    pub telegram_enabled: bool,
    pub pc_notifications_enabled: bool,
    pub minimize_to_tray: bool,
    pub editor_mode: String,
    pub font_size: u32,
}

impl AppSettings {
    pub fn default_with_vault(vault_path: String) -> Self {
        Self {
            vault_path,
            theme: "obsidian".to_string(),
            telegram_bot_token: String::new(),
            has_telegram_bot_token: false,
            clear_telegram_bot_token: false,
            telegram_chat_id: String::new(),
            telegram_enabled: false,
            pc_notifications_enabled: true,
            minimize_to_tray: true,
            editor_mode: "split".to_string(),
            font_size: 15,
        }
    }

    pub fn redacted_for_frontend(mut self) -> Self {
        self.has_telegram_bot_token = !self.telegram_bot_token.trim().is_empty();
        self.telegram_bot_token.clear();
        self.clear_telegram_bot_token = false;
        self
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultNode {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub children: Vec<VaultNode>,
    pub updated_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BacklinkInfo {
    pub path: String,
    pub title: String,
    pub snippet: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NoteContent {
    pub path: String,
    pub title: String,
    pub content: String,
    pub tags: Vec<String>,
    pub wiki_links: Vec<String>,
    pub backlinks: Vec<BacklinkInfo>,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResult {
    pub path: String,
    pub title: String,
    pub snippet: String,
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TagCount {
    pub tag: String,
    pub count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    pub id: String,
    pub title: String,
    pub description: String,
    pub status: String,   // "todo" | "in_progress" | "done"
    pub priority: String, // "low" | "medium" | "high" | "urgent"
    pub due_date: Option<String>,
    pub reminder_at: Option<String>, // "YYYY-MM-DDTHH:MM"
    pub notify_pc: bool,
    pub notify_telegram: bool,
    pub notified: bool,
    pub tags: Vec<String>,
    pub linked_note: Option<String>,
    pub position: i32,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskInput {
    pub id: Option<String>,
    pub title: String,
    pub description: String,
    pub status: String,
    pub priority: String,
    pub due_date: Option<String>,
    pub reminder_at: Option<String>,
    pub notify_pc: bool,
    pub notify_telegram: bool,
    pub tags: Vec<String>,
    pub linked_note: Option<String>,
    pub position: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CalendarEvent {
    pub id: String,
    pub title: String,
    pub description: String,
    pub date: String,         // "YYYY-MM-DD"
    pub time: Option<String>, // "HH:MM"
    pub reminder_minutes_before: i32,
    pub notify_pc: bool,
    pub notify_telegram: bool,
    pub notified: bool,
    pub color: String,
    pub linked_note: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CalendarEventInput {
    pub id: Option<String>,
    pub title: String,
    pub description: String,
    pub date: String,
    pub time: Option<String>,
    pub reminder_minutes_before: i32,
    pub notify_pc: bool,
    pub notify_telegram: bool,
    pub color: String,
    pub linked_note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReminderNotification {
    pub kind: String, // "event" | "task"
    pub id: String,
    pub title: String,
    pub body: String,
    pub telegram_sent: bool,
}
