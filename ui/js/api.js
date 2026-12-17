function invoke(cmd, args = {}) {
  const tauri = window.__TAURI__;
  if (!tauri || !tauri.core || !tauri.core.invoke) {
    return Promise.reject(new Error("Tauri API недоступен (запустите через cargo tauri dev)"));
  }
  return tauri.core.invoke(cmd, args);
}

export function listen(event, handler) {
  const tauri = window.__TAURI__;
  if (tauri && tauri.event && tauri.event.listen) {
    return tauri.event.listen(event, handler);
  }
  return Promise.resolve(() => {});
}

export const api = {
  // Settings
  getSettings: () => invoke("get_settings"),
  saveSettings: (settings) => invoke("save_settings", { settings }),

  // Vault / Notes
  getVaultTree: () => invoke("get_vault_tree"),
  listAllNotes: () => invoke("list_all_notes"),
  readNote: (path) => invoke("read_note", { path }),
  saveNote: (path, content) => invoke("save_note", { path, content }),
  createNote: (folder, name) => invoke("create_note", { folder, name }),
  createFolder: (path) => invoke("create_folder", { path }),
  renameItem: (oldPath, newName) => invoke("rename_item", { oldPath, newName }),
  deleteItem: (path) => invoke("delete_item", { path }),
  resolveWikiLink: (target) => invoke("resolve_wiki_link", { target }),
  searchNotes: (query, tagFilter = null) => invoke("search_notes", { query, tagFilter }),
  listTags: () => invoke("list_tags"),

  // Tasks
  listTasks: () => invoke("list_tasks"),
  upsertTask: (input) => invoke("upsert_task", { input }),
  moveTask: (id, status, position) => invoke("move_task", { id, status, position }),
  deleteTask: (id) => invoke("delete_task", { id }),

  // Calendar Events
  listEvents: () => invoke("list_events"),
  upsertEvent: (input) => invoke("upsert_event", { input }),
  deleteEvent: (id) => invoke("delete_event", { id }),

  // Notifications & Telegram
  testTelegram: (token, chatId) => invoke("test_telegram", { token, chatId }),
  testPcNotification: () => invoke("test_pc_notification"),
  sendNoteToTelegram: (path) => invoke("send_note_to_telegram", { path }),
  sendTaskToTelegram: (id) => invoke("send_task_to_telegram", { id }),
  sendEventToTelegram: (id) => invoke("send_event_to_telegram", { id }),

  // Synchronization (GitHub + LAN P2P)
  getSyncSettings: () => invoke("get_sync_settings"),
  saveSyncSettings: (settings) => invoke("save_sync_settings", { settings }),
  getSyncStatus: () => invoke("get_sync_status"),
  generateLanSecret: () => invoke("generate_lan_secret"),
  testGithubSync: (repo, branch, token) => invoke("test_github_sync", { repo, branch, token }),
  syncGithubNow: () => invoke("sync_github_now"),
  discoverLanPeers: () => invoke("discover_lan_peers"),
  pingLanPeer: (address, secret) => invoke("ping_lan_peer", { address, secret }),
  syncLanPeerNow: (address) => invoke("sync_lan_peer_now", { address }),
  syncAllNow: () => invoke("sync_all_now"),
};
