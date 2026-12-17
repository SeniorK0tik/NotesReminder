use crate::db::{parse_timestamp_utc, Db};
use crate::models::{CalendarEvent, SyncTombstone, Task};
use crate::vault;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::Path;
use std::time::UNIX_EPOCH;
use walkdir::WalkDir;

pub const SYNC_SCHEMA_VERSION: u32 = 1;
const MAX_NOTE_SIZE: u64 = 10 * 1024 * 1024;
const MAX_TREE_DEPTH: usize = 32;
const TOMBSTONE_RETENTION_SECS: i64 = 90 * 24 * 3600;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SyncNote {
    pub path: String,
    pub content: String,
    pub updated_at: i64,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncSnapshot {
    pub schema_version: u32,
    pub device_id: String,
    pub device_name: String,
    pub generated_at: i64,
    pub notes: BTreeMap<String, SyncNote>,
    pub tasks: Vec<Task>,
    pub events: Vec<CalendarEvent>,
    pub tombstones: Vec<SyncTombstone>,
}

#[derive(Debug, Clone)]
pub struct MergeOutcome {
    pub merged_notes: BTreeMap<String, SyncNote>,
    pub notes_to_write_local: Vec<SyncNote>,
    pub notes_to_delete_local: Vec<String>,
    pub notes_to_upload_remote: Vec<SyncNote>,
    pub notes_to_delete_remote: Vec<String>,
    pub conflict_files: Vec<String>,

    pub merged_tasks: Vec<Task>,
    pub tasks_to_upsert_local: Vec<Task>,
    pub tasks_to_delete_local: Vec<(String, i64)>,
    pub tasks_changed_local: usize,
    pub tasks_changed_remote: bool,

    pub merged_events: Vec<CalendarEvent>,
    pub events_to_upsert_local: Vec<CalendarEvent>,
    pub events_to_delete_local: Vec<(String, i64)>,
    pub events_changed_local: usize,
    pub events_changed_remote: bool,

    pub merged_tombstones: Vec<SyncTombstone>,
    pub next_base_hashes: HashMap<String, String>,
    pub remote_needs_update: bool,
}

pub fn sha256_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    hex::encode(digest)
}

pub fn hmac_sha256_hex(secret: &[u8], data: &[u8]) -> String {
    const BLOCK_SIZE: usize = 64;
    let mut key_block = [0u8; BLOCK_SIZE];
    if secret.len() > BLOCK_SIZE {
        let hashed = Sha256::digest(secret);
        key_block[..hashed.len()].copy_from_slice(&hashed);
    } else {
        key_block[..secret.len()].copy_from_slice(secret);
    }

    let mut ipad = [0x36u8; BLOCK_SIZE];
    let mut opad = [0x5cu8; BLOCK_SIZE];
    for i in 0..BLOCK_SIZE {
        ipad[i] ^= key_block[i];
        opad[i] ^= key_block[i];
    }

    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(data);
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    hex::encode(outer.finalize())
}

pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn is_valid_sync_note_path(rel_path: &str) -> bool {
    if vault::normalize_rel_path(rel_path).is_err() {
        return false;
    }
    Path::new(rel_path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("md"))
        .unwrap_or(false)
}

pub fn build_conflict_path(orig_path: &str, now_epoch: i64, existing: &BTreeSet<String>) -> String {
    let dt = DateTime::<Utc>::from_timestamp(now_epoch, 0).unwrap_or_else(Utc::now);
    let stamp = dt.format("%Y%m%d-%H%M%S").to_string();

    let stem = orig_path
        .strip_suffix(".md")
        .or_else(|| orig_path.strip_suffix(".MD"))
        .unwrap_or(orig_path);

    let mut candidate = format!("{stem}.conflict-{stamp}.md");
    let mut counter = 2usize;
    while existing.contains(&candidate) {
        candidate = format!("{stem}.conflict-{stamp}-{counter}.md");
        counter += 1;
    }
    candidate
}

pub fn collect_local_snapshot(
    db: &Db,
    vault_root: &Path,
    device_id: &str,
    device_name: &str,
) -> Result<SyncSnapshot, String> {
    vault::validate_vault_root(vault_root)?;
    fs::create_dir_all(vault_root)
        .map_err(|e| format!("Не удалось открыть хранилище: {e}"))?;

    let mut notes = BTreeMap::new();
    let canon_root = fs::canonicalize(vault_root).unwrap_or_else(|_| vault_root.to_path_buf());

    for entry in WalkDir::new(&canon_root)
        .max_depth(MAX_TREE_DEPTH)
        .follow_links(false)
        .into_iter()
        .filter_map(|e| e.ok())
    {
        if entry.path_is_symlink() {
            continue;
        }
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Ok(rel_os) = path.strip_prefix(&canon_root) else {
            continue;
        };
        if rel_os
            .components()
            .any(|c| c.as_os_str().to_string_lossy().starts_with('.'))
        {
            continue;
        }
        let rel = rel_os.to_string_lossy().replace('\\', "/");
        if !is_valid_sync_note_path(&rel) {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(path) else {
            continue;
        };
        if meta.file_type().is_symlink() || meta.len() > MAX_NOTE_SIZE {
            continue;
        }
        let Ok(content) = fs::read_to_string(path) else {
            continue;
        };
        let updated_at = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let hash = sha256_hex(content.as_bytes());
        notes.insert(
            rel.clone(),
            SyncNote {
                path: rel,
                content,
                updated_at,
                sha256: hash,
            },
        );
    }

    let tasks = db.list_tasks()?;
    let events = db.list_events()?;
    let tombstones = db.list_tombstones()?;

    Ok(SyncSnapshot {
        schema_version: SYNC_SCHEMA_VERSION,
        device_id: device_id.to_string(),
        device_name: device_name.to_string(),
        generated_at: Utc::now().timestamp(),
        notes,
        tasks,
        events,
        tombstones,
    })
}

fn tombstone_map(list: &[SyncTombstone], entity_type: &str) -> HashMap<String, i64> {
    let mut map = HashMap::new();
    for t in list {
        if t.entity_type == entity_type {
            map.entry(t.entity_id.clone())
                .and_modify(|v| {
                    if t.deleted_at > *v {
                        *v = t.deleted_at;
                    }
                })
                .or_insert(t.deleted_at);
        }
    }
    map
}

fn tasks_equal_content(a: &Task, b: &Task) -> bool {
    a.title == b.title
        && a.description == b.description
        && a.status == b.status
        && a.priority == b.priority
        && a.due_date == b.due_date
        && a.reminder_at == b.reminder_at
        && a.notify_pc == b.notify_pc
        && a.notify_telegram == b.notify_telegram
        && a.notified == b.notified
        && a.tags == b.tags
        && a.linked_note == b.linked_note
        && a.position == b.position
        && a.updated_at == b.updated_at
}

fn events_equal_content(a: &CalendarEvent, b: &CalendarEvent) -> bool {
    a.title == b.title
        && a.description == b.description
        && a.date == b.date
        && a.time == b.time
        && a.reminder_minutes_before == b.reminder_minutes_before
        && a.notify_pc == b.notify_pc
        && a.notify_telegram == b.notify_telegram
        && a.notified == b.notified
        && a.color == b.color
        && a.linked_note == b.linked_note
        && a.updated_at == b.updated_at
}

pub fn merge_snapshots(
    local: &SyncSnapshot,
    remote: &SyncSnapshot,
    base_hashes: &HashMap<String, String>,
    now_epoch: i64,
) -> MergeOutcome {
    let local_note_tombs = tombstone_map(&local.tombstones, "note");
    let remote_note_tombs = tombstone_map(&remote.tombstones, "note");
    let local_task_tombs = tombstone_map(&local.tombstones, "task");
    let remote_task_tombs = tombstone_map(&remote.tombstones, "task");
    let local_event_tombs = tombstone_map(&local.tombstones, "event");
    let remote_event_tombs = tombstone_map(&remote.tombstones, "event");

    let mut all_note_paths: BTreeSet<String> = BTreeSet::new();
    for p in local.notes.keys() {
        if is_valid_sync_note_path(p) {
            all_note_paths.insert(p.clone());
        }
    }
    for p in remote.notes.keys() {
        if is_valid_sync_note_path(p) {
            all_note_paths.insert(p.clone());
        }
    }

    let mut merged_notes: BTreeMap<String, SyncNote> = BTreeMap::new();
    let mut notes_to_write_local: Vec<SyncNote> = Vec::new();
    let mut notes_to_delete_local: Vec<String> = Vec::new();
    let mut notes_to_upload_remote: Vec<SyncNote> = Vec::new();
    let mut notes_to_delete_remote: Vec<String> = Vec::new();
    let mut conflict_files: Vec<String> = Vec::new();
    let mut merged_note_tombs: HashMap<String, i64> = HashMap::new();

    // Seed tombstones with union of both sides; surviving notes will remove their tombstone below
    for (id, ts) in &local_note_tombs {
        merged_note_tombs.insert(id.clone(), *ts);
    }
    for (id, ts) in &remote_note_tombs {
        merged_note_tombs
            .entry(id.clone())
            .and_modify(|v| *v = (*v).max(*ts))
            .or_insert(*ts);
    }

    let mut existing_paths_for_conflict = all_note_paths.clone();

    for path in &all_note_paths {
        let local_note = local.notes.get(path);
        let remote_note = remote.notes.get(path);
        let base_hash = base_hashes.get(path).map(|s| s.as_str());

        match (local_note, remote_note) {
            (Some(ln), Some(rn)) => {
                merged_note_tombs.remove(path);
                if ln.sha256 == rn.sha256 {
                    let chosen = if rn.updated_at > ln.updated_at {
                        rn.clone()
                    } else {
                        ln.clone()
                    };
                    merged_notes.insert(path.clone(), chosen);
                } else if base_hash == Some(ln.sha256.as_str()) {
                    // Only remote changed since last sync -> take remote cleanly
                    notes_to_write_local.push(rn.clone());
                    merged_notes.insert(path.clone(), rn.clone());
                } else if base_hash == Some(rn.sha256.as_str()) {
                    // Only local changed since last sync -> upload local cleanly
                    notes_to_upload_remote.push(ln.clone());
                    merged_notes.insert(path.clone(), ln.clone());
                } else {
                    // Both sides diverged -> LWW + save conflict copy of losing version
                    let remote_wins = rn.updated_at > ln.updated_at;
                    let (winner, loser) = if remote_wins {
                        (rn.clone(), ln.clone())
                    } else {
                        (ln.clone(), rn.clone())
                    };

                    if remote_wins {
                        notes_to_write_local.push(winner.clone());
                    } else {
                        notes_to_upload_remote.push(winner.clone());
                    }
                    merged_notes.insert(path.clone(), winner);

                    // Save loser as .conflict-*.md (avoid chaining conflict files)
                    if !path.contains(".conflict-") {
                        let conflict_path = build_conflict_path(
                            path,
                            now_epoch,
                            &existing_paths_for_conflict,
                        );
                        existing_paths_for_conflict.insert(conflict_path.clone());
                        let conflict_note = SyncNote {
                            path: conflict_path.clone(),
                            content: loser.content,
                            updated_at: now_epoch,
                            sha256: loser.sha256,
                        };
                        notes_to_write_local.push(conflict_note.clone());
                        notes_to_upload_remote.push(conflict_note.clone());
                        merged_notes.insert(conflict_path.clone(), conflict_note);
                        conflict_files.push(conflict_path);
                    }
                }
            }
            (Some(ln), None) => {
                let remote_del = remote_note_tombs.get(path).copied();
                let local_unchanged_since_base = base_hash == Some(ln.sha256.as_str());
                let should_delete_local = match remote_del {
                    Some(del_ts) if del_ts >= ln.updated_at && (base_hash.is_none() || local_unchanged_since_base) => true,
                    Some(_) if base_hash.is_some() && local_unchanged_since_base => true,
                    _ => false,
                };

                if should_delete_local {
                    notes_to_delete_local.push(path.clone());
                    if let Some(del_ts) = remote_del {
                        merged_note_tombs.insert(path.clone(), del_ts);
                    }
                } else {
                    // Keep local note and upload to remote
                    merged_note_tombs.remove(path);
                    notes_to_upload_remote.push(ln.clone());
                    merged_notes.insert(path.clone(), ln.clone());
                }
            }
            (None, Some(rn)) => {
                let local_del = local_note_tombs.get(path).copied();
                let remote_unchanged_since_base = base_hash == Some(rn.sha256.as_str());
                let should_delete_remote = match local_del {
                    Some(del_ts) if del_ts >= rn.updated_at && (base_hash.is_none() || remote_unchanged_since_base) => true,
                    Some(_) if base_hash.is_some() && remote_unchanged_since_base => true,
                    _ => false,
                };

                if should_delete_remote {
                    notes_to_delete_remote.push(path.clone());
                    if let Some(del_ts) = local_del {
                        merged_note_tombs.insert(path.clone(), del_ts);
                    }
                } else {
                    // Download remote note to local
                    merged_note_tombs.remove(path);
                    notes_to_write_local.push(rn.clone());
                    merged_notes.insert(path.clone(), rn.clone());
                }
            }
            (None, None) => {}
        }
    }

    // ==================== MERGE TASKS ====================
    let local_tasks_map: HashMap<&str, &Task> =
        local.tasks.iter().map(|t| (t.id.as_str(), t)).collect();
    let remote_tasks_map: HashMap<&str, &Task> =
        remote.tasks.iter().map(|t| (t.id.as_str(), t)).collect();

    let mut all_task_ids: BTreeSet<String> = BTreeSet::new();
    for id in local_tasks_map.keys() {
        all_task_ids.insert((*id).to_string());
    }
    for id in remote_tasks_map.keys() {
        all_task_ids.insert((*id).to_string());
    }

    let mut merged_task_tombs: HashMap<String, i64> = local_task_tombs.clone();
    for (id, ts) in &remote_task_tombs {
        merged_task_tombs
            .entry(id.clone())
            .and_modify(|v| *v = (*v).max(*ts))
            .or_insert(*ts);
    }

    let mut merged_tasks = Vec::new();
    let mut tasks_to_upsert_local = Vec::new();
    let mut tasks_to_delete_local = Vec::new();
    let mut tasks_changed_local = 0usize;
    let mut tasks_changed_remote = false;

    for id in &all_task_ids {
        let lt = local_tasks_map.get(id.as_str()).copied();
        let rt = remote_tasks_map.get(id.as_str()).copied();

        match (lt, rt) {
            (Some(l), Some(r)) => {
                merged_task_tombs.remove(id);
                let l_ts = parse_timestamp_utc(&l.updated_at);
                let r_ts = parse_timestamp_utc(&r.updated_at);
                let mut winner = if r_ts > l_ts { r.clone() } else { l.clone() };
                if l.reminder_at == r.reminder_at {
                    winner.notified = l.notified || r.notified;
                }
                if !tasks_equal_content(l, &winner) {
                    tasks_to_upsert_local.push(winner.clone());
                    tasks_changed_local += 1;
                }
                if !tasks_equal_content(r, &winner) {
                    tasks_changed_remote = true;
                }
                merged_tasks.push(winner);
            }
            (Some(l), None) => {
                let l_ts = parse_timestamp_utc(&l.updated_at);
                if let Some(&del_ts) = remote_task_tombs.get(id) {
                    if del_ts >= l_ts {
                        tasks_to_delete_local.push((id.clone(), del_ts));
                        tasks_changed_local += 1;
                        merged_task_tombs.insert(id.clone(), del_ts);
                        continue;
                    }
                }
                merged_task_tombs.remove(id);
                tasks_changed_remote = true;
                merged_tasks.push(l.clone());
            }
            (None, Some(r)) => {
                let r_ts = parse_timestamp_utc(&r.updated_at);
                if let Some(&del_ts) = local_task_tombs.get(id) {
                    if del_ts >= r_ts {
                        tasks_changed_remote = true;
                        merged_task_tombs.insert(id.clone(), del_ts);
                        continue;
                    }
                }
                merged_task_tombs.remove(id);
                tasks_to_upsert_local.push(r.clone());
                tasks_changed_local += 1;
                merged_tasks.push(r.clone());
            }
            (None, None) => {}
        }
    }

    // ==================== MERGE CALENDAR EVENTS ====================
    let local_events_map: HashMap<&str, &CalendarEvent> =
        local.events.iter().map(|e| (e.id.as_str(), e)).collect();
    let remote_events_map: HashMap<&str, &CalendarEvent> =
        remote.events.iter().map(|e| (e.id.as_str(), e)).collect();

    let mut all_event_ids: BTreeSet<String> = BTreeSet::new();
    for id in local_events_map.keys() {
        all_event_ids.insert((*id).to_string());
    }
    for id in remote_events_map.keys() {
        all_event_ids.insert((*id).to_string());
    }

    let mut merged_event_tombs: HashMap<String, i64> = local_event_tombs.clone();
    for (id, ts) in &remote_event_tombs {
        merged_event_tombs
            .entry(id.clone())
            .and_modify(|v| *v = (*v).max(*ts))
            .or_insert(*ts);
    }

    let mut merged_events = Vec::new();
    let mut events_to_upsert_local = Vec::new();
    let mut events_to_delete_local = Vec::new();
    let mut events_changed_local = 0usize;
    let mut events_changed_remote = false;

    for id in &all_event_ids {
        let le = local_events_map.get(id.as_str()).copied();
        let re = remote_events_map.get(id.as_str()).copied();

        match (le, re) {
            (Some(l), Some(r)) => {
                merged_event_tombs.remove(id);
                let l_ts = parse_timestamp_utc(&l.updated_at);
                let r_ts = parse_timestamp_utc(&r.updated_at);
                let mut winner = if r_ts > l_ts { r.clone() } else { l.clone() };
                if l.date == r.date
                    && l.time == r.time
                    && l.reminder_minutes_before == r.reminder_minutes_before
                {
                    winner.notified = l.notified || r.notified;
                }
                if !events_equal_content(l, &winner) {
                    events_to_upsert_local.push(winner.clone());
                    events_changed_local += 1;
                }
                if !events_equal_content(r, &winner) {
                    events_changed_remote = true;
                }
                merged_events.push(winner);
            }
            (Some(l), None) => {
                let l_ts = parse_timestamp_utc(&l.updated_at);
                if let Some(&del_ts) = remote_event_tombs.get(id) {
                    if del_ts >= l_ts {
                        events_to_delete_local.push((id.clone(), del_ts));
                        events_changed_local += 1;
                        merged_event_tombs.insert(id.clone(), del_ts);
                        continue;
                    }
                }
                merged_event_tombs.remove(id);
                events_changed_remote = true;
                merged_events.push(l.clone());
            }
            (None, Some(r)) => {
                let r_ts = parse_timestamp_utc(&r.updated_at);
                if let Some(&del_ts) = local_event_tombs.get(id) {
                    if del_ts >= r_ts {
                        events_changed_remote = true;
                        merged_event_tombs.insert(id.clone(), del_ts);
                        continue;
                    }
                }
                merged_event_tombs.remove(id);
                events_to_upsert_local.push(r.clone());
                events_changed_local += 1;
                merged_events.push(r.clone());
            }
            (None, None) => {}
        }
    }

    // ==================== COLLECT TOMBSTONES & BASE HASHES ====================
    let cutoff = now_epoch.saturating_sub(TOMBSTONE_RETENTION_SECS);
    let mut merged_tombstones = Vec::new();
    for (id, ts) in merged_note_tombs {
        if ts >= cutoff {
            merged_tombstones.push(SyncTombstone {
                entity_type: "note".to_string(),
                entity_id: id,
                deleted_at: ts,
            });
        }
    }
    for (id, ts) in merged_task_tombs {
        if ts >= cutoff {
            merged_tombstones.push(SyncTombstone {
                entity_type: "task".to_string(),
                entity_id: id,
                deleted_at: ts,
            });
        }
    }
    for (id, ts) in merged_event_tombs {
        if ts >= cutoff {
            merged_tombstones.push(SyncTombstone {
                entity_type: "event".to_string(),
                entity_id: id,
                deleted_at: ts,
            });
        }
    }
    merged_tombstones.sort_by(|a, b| {
        a.entity_type
            .cmp(&b.entity_type)
            .then_with(|| a.entity_id.cmp(&b.entity_id))
    });

    let mut remote_tombs_sorted = remote.tombstones.clone();
    remote_tombs_sorted.sort_by(|a, b| {
        a.entity_type
            .cmp(&b.entity_type)
            .then_with(|| a.entity_id.cmp(&b.entity_id))
    });
    let tombstones_changed_remote = merged_tombstones != remote_tombs_sorted;

    let next_base_hashes: HashMap<String, String> = merged_notes
        .iter()
        .map(|(p, n)| (p.clone(), n.sha256.clone()))
        .collect();

    let remote_needs_update = !notes_to_upload_remote.is_empty()
        || !notes_to_delete_remote.is_empty()
        || tasks_changed_remote
        || events_changed_remote
        || tombstones_changed_remote;

    MergeOutcome {
        merged_notes,
        notes_to_write_local,
        notes_to_delete_local,
        notes_to_upload_remote,
        notes_to_delete_remote,
        conflict_files,
        merged_tasks,
        tasks_to_upsert_local,
        tasks_to_delete_local,
        tasks_changed_local,
        tasks_changed_remote,
        merged_events,
        events_to_upsert_local,
        events_to_delete_local,
        events_changed_local,
        events_changed_remote,
        merged_tombstones,
        next_base_hashes,
        remote_needs_update,
    }
}

pub fn apply_merge_to_local(
    db: &Db,
    vault_root: &Path,
    target_key: &str,
    outcome: &MergeOutcome,
) -> Result<(), String> {
    vault::validate_vault_root(vault_root)?;
    fs::create_dir_all(vault_root)
        .map_err(|e| format!("Не удалось открыть хранилище: {e}"))?;

    for note in &outcome.notes_to_write_local {
        if !is_valid_sync_note_path(&note.path) {
            continue;
        }
        if note.content.len() as u64 > MAX_NOTE_SIZE {
            continue;
        }
        let full = vault::safe_join(vault_root, &note.path)?;
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Ошибка создания папки при синхронизации: {e}"))?;
        }
        fs::write(&full, &note.content)
            .map_err(|e| format!("Ошибка записи заметки {} при синхронизации: {e}", note.path))?;
        let _ = db.remove_tombstone("note", &note.path);
    }

    for rel_path in &outcome.notes_to_delete_local {
        if !is_valid_sync_note_path(rel_path) {
            continue;
        }
        if let Ok(full) = vault::safe_join(vault_root, rel_path) {
            if full.exists() && full.is_file() {
                let _ = fs::remove_file(&full);
            }
        }
    }

    for task in &outcome.tasks_to_upsert_local {
        if let Err(e) = db.apply_synced_task(task) {
            eprintln!("Skipping invalid synced task {}: {e}", task.id);
        }
    }
    for (id, deleted_at) in &outcome.tasks_to_delete_local {
        let _ = db.delete_task_with_tombstone(id, *deleted_at);
    }

    for ev in &outcome.events_to_upsert_local {
        if let Err(e) = db.apply_synced_event(ev) {
            eprintln!("Skipping invalid synced event {}: {e}", ev.id);
        }
    }
    for (id, deleted_at) in &outcome.events_to_delete_local {
        let _ = db.delete_event_with_tombstone(id, *deleted_at);
    }

    for tomb in &outcome.merged_tombstones {
        let _ = db.record_tombstone(&tomb.entity_type, &tomb.entity_id, tomb.deleted_at);
    }
    let cutoff = Utc::now().timestamp().saturating_sub(TOMBSTONE_RETENTION_SECS);
    let _ = db.prune_old_tombstones(cutoff);

    db.save_base_hashes(target_key, &outcome.next_base_hashes)?;
    Ok(())
}

pub fn format_sync_summary(
    notes_uploaded: usize,
    notes_downloaded: usize,
    notes_deleted_local: usize,
    notes_deleted_remote: usize,
    conflicts: usize,
    tasks_merged: usize,
    events_merged: usize,
) -> String {
    let mut parts = Vec::new();
    if notes_uploaded > 0 {
        parts.push(format!("↑ {notes_uploaded} зам."));
    }
    if notes_downloaded > 0 {
        parts.push(format!("↓ {notes_downloaded} зам."));
    }
    let deleted = notes_deleted_local + notes_deleted_remote;
    if deleted > 0 {
        parts.push(format!("🗑 {deleted} уд."));
    }
    if tasks_merged > 0 {
        parts.push(format!("✓ {tasks_merged} зад."));
    }
    if events_merged > 0 {
        parts.push(format!("📅 {events_merged} соб."));
    }
    if conflicts > 0 {
        parts.push(format!("⚠ {conflicts} конфл. (.conflict.md)"));
    }
    if parts.is_empty() {
        "Все данные уже актуальны".to_string()
    } else {
        parts.join(" · ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{CalendarEvent, Task};

    fn make_note(path: &str, content: &str, updated_at: i64) -> SyncNote {
        SyncNote {
            path: path.to_string(),
            content: content.to_string(),
            updated_at,
            sha256: sha256_hex(content.as_bytes()),
        }
    }

    fn empty_snapshot(device: &str) -> SyncSnapshot {
        SyncSnapshot {
            schema_version: SYNC_SCHEMA_VERSION,
            device_id: device.to_string(),
            device_name: device.to_string(),
            generated_at: 1_700_000_000,
            notes: BTreeMap::new(),
            tasks: Vec::new(),
            events: Vec::new(),
            tombstones: Vec::new(),
        }
    }

    #[test]
    fn test_sha256_and_hmac_vectors() {
        // Standard NIST / RFC 4231 test vectors
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        // RFC 4231 Test Case 2: Key = "Jefe", Data = "what do ya want for nothing?"
        assert_eq!(
            hmac_sha256_hex(b"Jefe", b"what do ya want for nothing?"),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        assert!(constant_time_eq(b"secret123", b"secret123"));
        assert!(!constant_time_eq(b"secret123", b"secret124"));
        assert!(!constant_time_eq(b"short", b"longer"));
    }

    #[test]
    fn test_three_way_merge_no_conflict_when_one_side_changed() {
        let base_content = "# Shared\nBase version";
        let base_hash = sha256_hex(base_content.as_bytes());

        let mut local = empty_snapshot("dev-a");
        local
            .notes
            .insert("Shared.md".into(), make_note("Shared.md", base_content, 100));

        let mut remote = empty_snapshot("dev-b");
        remote.notes.insert(
            "Shared.md".into(),
            make_note("Shared.md", "# Shared\nRemote edit", 200),
        );

        let mut base = HashMap::new();
        base.insert("Shared.md".to_string(), base_hash);

        let outcome = merge_snapshots(&local, &remote, &base, 300);
        assert!(outcome.conflict_files.is_empty());
        assert_eq!(outcome.notes_to_write_local.len(), 1);
        assert_eq!(outcome.notes_to_write_local[0].content, "# Shared\nRemote edit");
        assert!(outcome.notes_to_upload_remote.is_empty());
    }

    #[test]
    fn test_three_way_merge_creates_conflict_copy_when_both_modified() {
        let base_hash = sha256_hex(b"Original");

        let mut local = empty_snapshot("dev-a");
        local.notes.insert(
            "Ideas.md".into(),
            make_note("Ideas.md", "Local version", 150),
        );

        let mut remote = empty_snapshot("dev-b");
        remote.notes.insert(
            "Ideas.md".into(),
            make_note("Ideas.md", "Remote newer version", 250),
        );

        let mut base = HashMap::new();
        base.insert("Ideas.md".to_string(), base_hash);

        let outcome = merge_snapshots(&local, &remote, &base, 1_700_000_000);
        assert_eq!(outcome.conflict_files.len(), 1);
        let conflict_path = &outcome.conflict_files[0];
        assert!(conflict_path.starts_with("Ideas.conflict-"));
        assert!(conflict_path.ends_with(".md"));

        // Winner at original path is remote (newer timestamp)
        assert_eq!(
            outcome.merged_notes.get("Ideas.md").unwrap().content,
            "Remote newer version"
        );
        // Loser is preserved in conflict file on both local and remote
        assert_eq!(
            outcome.merged_notes.get(conflict_path).unwrap().content,
            "Local version"
        );
        assert!(outcome
            .notes_to_upload_remote
            .iter()
            .any(|n| &n.path == conflict_path));
    }

    #[test]
    fn test_merge_propagates_deletion_and_rejects_traversal() {
        let orig_content = "To be deleted";
        let orig_hash = sha256_hex(orig_content.as_bytes());

        let mut local = empty_snapshot("dev-a");
        local
            .notes
            .insert("Old.md".into(), make_note("Old.md", orig_content, 100));

        let mut remote = empty_snapshot("dev-b");
        remote.tombstones.push(SyncTombstone {
            entity_type: "note".into(),
            entity_id: "Old.md".into(),
            deleted_at: 200,
        });
        // Malicious traversal path must be ignored
        remote.notes.insert(
            "../../etc/passwd.md".into(),
            make_note("../../etc/passwd.md", "evil", 300),
        );

        let mut base = HashMap::new();
        base.insert("Old.md".to_string(), orig_hash);

        let outcome = merge_snapshots(&local, &remote, &base, 300);
        assert_eq!(outcome.notes_to_delete_local, vec!["Old.md"]);
        assert!(!outcome.merged_notes.contains_key("Old.md"));
        assert!(!outcome.merged_notes.contains_key("../../etc/passwd.md"));
    }

    #[test]
    fn test_merge_tasks_and_events_lww_and_notified() {
        let mut local = empty_snapshot("dev-a");
        let mut remote = empty_snapshot("dev-b");

        local.tasks.push(Task {
            id: "t1".into(),
            title: "Old title".into(),
            description: "".into(),
            status: "todo".into(),
            priority: "medium".into(),
            due_date: None,
            reminder_at: Some("2026-12-20T10:00".into()),
            notify_pc: true,
            notify_telegram: false,
            notified: true,
            tags: vec![],
            linked_note: None,
            position: 0,
            created_at: "2026-12-10T10:00:00Z".into(),
            updated_at: "2026-12-10T10:00:00Z".into(),
        });

        remote.tasks.push(Task {
            id: "t1".into(),
            title: "Updated title".into(),
            description: "Details".into(),
            status: "in_progress".into(),
            priority: "high".into(),
            due_date: None,
            reminder_at: Some("2026-12-20T10:00".into()),
            notify_pc: true,
            notify_telegram: false,
            notified: false,
            tags: vec!["work".into()],
            linked_note: None,
            position: 1,
            created_at: "2026-12-10T10:00:00Z".into(),
            updated_at: "2026-12-12T10:00:00Z".into(),
        });

        remote.events.push(CalendarEvent {
            id: "e1".into(),
            title: "Standup".into(),
            description: "".into(),
            date: "2026-12-21".into(),
            time: Some("10:00".into()),
            reminder_minutes_before: 15,
            notify_pc: true,
            notify_telegram: false,
            notified: false,
            color: "#a882ff".into(),
            linked_note: None,
            created_at: "2026-12-11T10:00:00Z".into(),
            updated_at: "2026-12-11T10:00:00Z".into(),
        });

        let outcome = merge_snapshots(&local, &remote, &HashMap::new(), 1_800_000_000);
        assert_eq!(outcome.merged_tasks.len(), 1);
        assert_eq!(outcome.merged_tasks[0].title, "Updated title");
        // notified flag preserved because reminder_at did not change!
        assert!(outcome.merged_tasks[0].notified);
        assert_eq!(outcome.merged_events.len(), 1);
        assert_eq!(outcome.merged_events[0].title, "Standup");
    }
}
