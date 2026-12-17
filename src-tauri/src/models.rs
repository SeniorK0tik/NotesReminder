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

// ==================== SYNC MODELS ====================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LanPeerConfig {
    pub id: String,
    pub name: String,
    pub address: String, // "host:port"
    pub last_sync_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredPeer {
    pub device_id: String,
    pub device_name: String,
    pub ip: String,
    pub port: u16,
    pub address: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncSettings {
    pub device_id: String,
    pub device_name: String,
    pub auto_sync_enabled: bool,
    pub auto_sync_interval_minutes: u32,

    // GitHub sync
    pub github_enabled: bool,
    pub github_repo: String,
    pub github_branch: String,
    #[serde(default)]
    pub github_token: String,
    #[serde(default)]
    pub has_github_token: bool,
    #[serde(default)]
    pub clear_github_token: bool,
    pub github_last_sync_at: Option<String>,

    // LAN sync
    pub lan_enabled: bool,
    pub lan_port: u16,
    #[serde(default)]
    pub lan_secret: String,
    #[serde(default)]
    pub has_lan_secret: bool,
    #[serde(default)]
    pub clear_lan_secret: bool,
    #[serde(default)]
    pub lan_peers: Vec<LanPeerConfig>,
    pub lan_last_sync_at: Option<String>,
}

impl SyncSettings {
    pub fn default_with_device(device_id: String, device_name: String) -> Self {
        Self {
            device_id,
            device_name,
            auto_sync_enabled: false,
            auto_sync_interval_minutes: 15,
            github_enabled: false,
            github_repo: String::new(),
            github_branch: "main".to_string(),
            github_token: String::new(),
            has_github_token: false,
            clear_github_token: false,
            github_last_sync_at: None,
            lan_enabled: false,
            lan_port: 48731,
            lan_secret: String::new(),
            has_lan_secret: false,
            clear_lan_secret: false,
            lan_peers: Vec::new(),
            lan_last_sync_at: None,
        }
    }

    pub fn redacted_for_frontend(mut self) -> Self {
        self.has_github_token = !self.github_token.trim().is_empty();
        self.github_token.clear();
        self.clear_github_token = false;
        self.has_lan_secret = !self.lan_secret.trim().is_empty();
        self.lan_secret.clear();
        self.clear_lan_secret = false;
        self
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncReport {
    pub target: String, // "github" | "lan" | "all"
    pub target_label: String,
    pub notes_uploaded: usize,
    pub notes_downloaded: usize,
    pub notes_deleted_local: usize,
    pub notes_deleted_remote: usize,
    pub conflict_files: Vec<String>,
    pub tasks_merged: usize,
    pub events_merged: usize,
    pub synced_at: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncStatusInfo {
    pub local_ips: Vec<String>,
    pub lan_server_running: bool,
    pub lan_port: u16,
    pub device_id: String,
    pub device_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SyncTombstone {
    pub entity_type: String, // "note" | "task" | "event"
    pub entity_id: String,
    pub deleted_at: i64,
}
