use crate::db::{now_utc_iso, validate_github_branch, validate_github_repo, Db};
use crate::models::{CalendarEvent, SyncReport, SyncSettings, SyncTombstone, Task};
use crate::sync::merge::{
    apply_merge_to_local, collect_local_snapshot, format_sync_summary, is_valid_sync_note_path,
    merge_snapshots, sha256_hex, SyncNote, SyncSnapshot, SYNC_SCHEMA_VERSION,
};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use chrono::{DateTime, Utc};
use reqwest::header::{HeaderMap, HeaderValue, ACCEPT, AUTHORIZATION, USER_AGENT};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::time::Duration;

const GITHUB_API_BASE: &str = "https://api.github.com";
const NOTES_PREFIX: &str = "notes/";
const DATA_JSON_PATH: &str = ".notesreminder/data.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoteNoteMeta {
    updated_at: i64,
    sha256: String,
    blob_sha: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoteDataFile {
    schema_version: u32,
    updated_at: i64,
    device_id: String,
    device_name: String,
    #[serde(default)]
    notes_meta: BTreeMap<String, RemoteNoteMeta>,
    #[serde(default)]
    tasks: Vec<Task>,
    #[serde(default)]
    events: Vec<CalendarEvent>,
    #[serde(default)]
    tombstones: Vec<SyncTombstone>,
}

#[derive(Deserialize)]
struct RepoInfoResp {
    full_name: Option<String>,
    private: Option<bool>,
    default_branch: Option<String>,
    permissions: Option<RepoPermissions>,
}

#[derive(Deserialize)]
struct RepoPermissions {
    push: Option<bool>,
}

#[derive(Deserialize)]
struct RefResp {
    object: RefObject,
}

#[derive(Deserialize)]
struct RefObject {
    sha: String,
}

#[derive(Deserialize)]
struct CommitResp {
    tree: CommitTreeRef,
    committer: Option<CommitAuthor>,
}

#[derive(Deserialize)]
struct CommitTreeRef {
    sha: String,
}

#[derive(Deserialize)]
struct CommitAuthor {
    date: Option<String>,
}

#[derive(Deserialize)]
struct TreeResp {
    tree: Vec<TreeEntryResp>,
}

#[derive(Deserialize)]
struct TreeEntryResp {
    path: String,
    mode: String,
    #[serde(rename = "type")]
    entry_type: String,
    sha: String,
}

#[derive(Deserialize)]
struct BlobResp {
    content: String,
    encoding: String,
}

#[derive(Serialize)]
struct CreateBlobReq<'a> {
    content: &'a str,
    encoding: &'a str,
}

#[derive(Deserialize)]
struct CreateBlobResp {
    sha: String,
}

#[derive(Serialize)]
struct CreateTreeEntry<'a> {
    path: &'a str,
    mode: &'a str,
    #[serde(rename = "type")]
    entry_type: &'a str,
    sha: &'a str,
}

#[derive(Serialize)]
struct CreateTreeReq<'a> {
    tree: Vec<CreateTreeEntry<'a>>,
}

#[derive(Deserialize)]
struct CreateTreeResp {
    sha: String,
}

#[derive(Serialize)]
struct CreateCommitReq<'a> {
    message: &'a str,
    tree: &'a str,
    parents: Vec<&'a str>,
}

#[derive(Deserialize)]
struct CreateCommitResp {
    sha: String,
}

#[derive(Serialize)]
struct UpdateRefReq<'a> {
    sha: &'a str,
    force: bool,
}

#[derive(Serialize)]
struct CreateContentsReq<'a> {
    message: &'a str,
    content: String,
    branch: &'a str,
}

#[derive(Serialize)]
struct CreateRefReq<'a> {
    #[serde(rename = "ref")]
    ref_name: String,
    sha: &'a str,
}

fn build_github_client(token: &str) -> Result<reqwest::Client, String> {
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return Err("Укажите GitHub Personal Access Token".to_string());
    }
    let mut headers = HeaderMap::new();
    headers.insert(USER_AGENT, HeaderValue::from_static("NotesReminder-Sync/1.0"));
    headers.insert(
        ACCEPT,
        HeaderValue::from_static("application/vnd.github+json"),
    );
    headers.insert(
        "X-GitHub-Api-Version",
        HeaderValue::from_static("2022-11-28"),
    );
    let auth_val = HeaderValue::from_str(&format!("Bearer {trimmed}"))
        .map_err(|_| "Некорректный формат GitHub токена".to_string())?;
    headers.insert(AUTHORIZATION, auth_val);

    reqwest::Client::builder()
        .default_headers(headers)
        .timeout(Duration::from_secs(25))
        .build()
        .map_err(|e| format!("Ошибка создания HTTP клиента: {}", e.without_url()))
}

fn decode_github_blob(blob: &BlobResp) -> Result<String, String> {
    if blob.encoding == "base64" {
        let cleaned: String = blob.content.chars().filter(|c| !c.is_whitespace()).collect();
        let bytes = BASE64
            .decode(cleaned.as_bytes())
            .map_err(|e| format!("Ошибка декодирования base64 из GitHub: {e}"))?;
        String::from_utf8(bytes).map_err(|e| format!("Файл в GitHub не в кодировке UTF-8: {e}"))
    } else {
        Ok(blob.content.clone())
    }
}

async fn github_err(resp: reqwest::Response, context: &str) -> String {
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    let msg = serde_json::from_str::<serde_json::Value>(&body)
        .ok()
        .and_then(|v| v.get("message").and_then(|m| m.as_str()).map(String::from))
        .unwrap_or_else(|| body.chars().take(200).collect());
    format!("{context} (HTTP {status}): {msg}")
}

pub async fn test_connection(repo: &str, branch: &str, token: &str) -> Result<String, String> {
    let repo = validate_github_repo(repo)?;
    if repo.is_empty() {
        return Err("Укажите репозиторий GitHub в формате owner/repo".to_string());
    }
    let branch = validate_github_branch(branch)?;
    let client = build_github_client(token)?;

    let url = format!("{GITHUB_API_BASE}/repos/{repo}");
    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("Не удалось подключиться к GitHub API: {}", e.without_url()))?;

    if !resp.status().is_success() {
        return Err(github_err(resp, "Ошибка доступа к репозиторию GitHub").await);
    }

    let info: RepoInfoResp = resp
        .json()
        .await
        .map_err(|e| format!("Ошибка разбора ответа GitHub: {e}"))?;

    if let Some(perms) = info.permissions {
        if perms.push == Some(false) {
            return Err("У токена нет прав на запись (Contents: Read and write) в этот репозиторий".to_string());
        }
    }

    let visibility = if info.private.unwrap_or(false) {
        "приватный"
    } else {
        "публичный"
    };
    let name = info.full_name.unwrap_or(repo);
    Ok(format!(
        "Подключение к {name} успешно ({visibility} репозиторий, ветка «{branch}»)"
    ))
}

async fn fetch_blob_text(
    client: &reqwest::Client,
    repo: &str,
    blob_sha: &str,
) -> Result<String, String> {
    let url = format!("{GITHUB_API_BASE}/repos/{repo}/git/blobs/{blob_sha}");
    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("Ошибка загрузки файла из GitHub: {}", e.without_url()))?;
    if !resp.status().is_success() {
        return Err(github_err(resp, "Не удалось загрузить файл из GitHub").await);
    }
    let blob: BlobResp = resp
        .json()
        .await
        .map_err(|e| format!("Ошибка разбора blob GitHub: {e}"))?;
    decode_github_blob(&blob)
}

async fn upload_blob(
    client: &reqwest::Client,
    repo: &str,
    content: &str,
) -> Result<String, String> {
    let url = format!("{GITHUB_API_BASE}/repos/{repo}/git/blobs");
    let resp = client
        .post(&url)
        .json(&CreateBlobReq {
            content,
            encoding: "utf-8",
        })
        .send()
        .await
        .map_err(|e| format!("Ошибка отправки файла в GitHub: {}", e.without_url()))?;
    if !resp.status().is_success() {
        return Err(github_err(resp, "Не удалось загрузить файл в GitHub").await);
    }
    let created: CreateBlobResp = resp
        .json()
        .await
        .map_err(|e| format!("Ошибка разбора ответа blob GitHub: {e}"))?;
    Ok(created.sha)
}

async fn ensure_branch_head(
    client: &reqwest::Client,
    repo: &str,
    branch: &str,
    device_id: &str,
    device_name: &str,
) -> Result<String, String> {
    let ref_url = format!("{GITHUB_API_BASE}/repos/{repo}/git/ref/heads/{branch}");
    let resp = client
        .get(&ref_url)
        .send()
        .await
        .map_err(|e| format!("Ошибка подключения к GitHub: {}", e.without_url()))?;

    if resp.status().is_success() {
        let parsed: RefResp = resp
            .json()
            .await
            .map_err(|e| format!("Ошибка разбора ref GitHub: {e}"))?;
        return Ok(parsed.object.sha);
    }

    let status = resp.status();
    if status.as_u16() != 404 && status.as_u16() != 409 {
        return Err(github_err(resp, "Не удалось получить ветку в GitHub").await);
    }

    // Check repo info to see if repo is empty or if default branch exists
    let repo_resp = client
        .get(format!("{GITHUB_API_BASE}/repos/{repo}"))
        .send()
        .await
        .map_err(|e| format!("Ошибка проверки репозитория GitHub: {}", e.without_url()))?;
    if !repo_resp.status().is_success() {
        return Err(github_err(repo_resp, "Репозиторий GitHub недоступен").await);
    }
    let repo_info: RepoInfoResp = repo_resp
        .json()
        .await
        .map_err(|e| format!("Ошибка разбора информации о репозитории: {e}"))?;

    // If another default branch already has commits, branch off from it
    if let Some(default_branch) = repo_info.default_branch.as_deref() {
        if default_branch != branch {
            let def_resp = client
                .get(format!(
                    "{GITHUB_API_BASE}/repos/{repo}/git/ref/heads/{default_branch}"
                ))
                .send()
                .await
                .map_err(|e| format!("Ошибка проверки основной ветки GitHub: {}", e.without_url()))?;
            if def_resp.status().is_success() {
                let def_ref: RefResp = def_resp
                    .json()
                    .await
                    .map_err(|e| format!("Ошибка разбора основной ветки: {e}"))?;
                let create_resp = client
                    .post(format!("{GITHUB_API_BASE}/repos/{repo}/git/refs"))
                    .json(&CreateRefReq {
                        ref_name: format!("refs/heads/{branch}"),
                        sha: &def_ref.object.sha,
                    })
                    .send()
                    .await
                    .map_err(|e| format!("Ошибка создания ветки в GitHub: {}", e.without_url()))?;
                if create_resp.status().is_success() {
                    return Ok(def_ref.object.sha);
                }
            }
        }
    }

    // Empty repository: bootstrap branch using Contents API
    let init_data = RemoteDataFile {
        schema_version: SYNC_SCHEMA_VERSION,
        updated_at: Utc::now().timestamp(),
        device_id: device_id.to_string(),
        device_name: device_name.to_string(),
        notes_meta: BTreeMap::new(),
        tasks: Vec::new(),
        events: Vec::new(),
        tombstones: Vec::new(),
    };
    let init_json = serde_json::to_string_pretty(&init_data).map_err(|e| e.to_string())?;
    let put_url = format!("{GITHUB_API_BASE}/repos/{repo}/contents/{DATA_JSON_PATH}");
    let put_resp = client
        .put(&put_url)
        .json(&CreateContentsReq {
            message: "Initialize NotesReminder sync storage",
            content: BASE64.encode(init_json.as_bytes()),
            branch,
        })
        .send()
        .await
        .map_err(|e| format!("Ошибка инициализации репозитория GitHub: {}", e.without_url()))?;

    if !put_resp.status().is_success() {
        return Err(github_err(put_resp, "Не удалось инициализировать репозиторий GitHub").await);
    }

    // Re-fetch head SHA
    let ref_resp = client
        .get(&ref_url)
        .send()
        .await
        .map_err(|e| format!("Ошибка получения ветки после инициализации: {}", e.without_url()))?;
    if !ref_resp.status().is_success() {
        return Err(github_err(ref_resp, "Ветка GitHub недоступна после инициализации").await);
    }
    let parsed: RefResp = ref_resp
        .json()
        .await
        .map_err(|e| format!("Ошибка разбора ref GitHub: {e}"))?;
    Ok(parsed.object.sha)
}

pub async fn sync_with_github(
    db: &Db,
    vault_root: &Path,
    settings: &SyncSettings,
) -> Result<SyncReport, String> {
    let repo = validate_github_repo(&settings.github_repo)?;
    if repo.is_empty() {
        return Err("Укажите репозиторий GitHub (owner/repo) в настройках синхронизации".to_string());
    }
    let branch = validate_github_branch(&settings.github_branch)?;
    let client = build_github_client(&settings.github_token)?;

    let target_key = format!("github:{repo}:{branch}");
    let local_snapshot = collect_local_snapshot(
        db,
        vault_root,
        &settings.device_id,
        &settings.device_name,
    )?;
    let base_hashes = db.get_base_hashes(&target_key)?;

    // 1. Resolve HEAD commit & recursive tree
    let head_commit_sha = ensure_branch_head(
        &client,
        &repo,
        &branch,
        &settings.device_id,
        &settings.device_name,
    )
    .await?;

    let commit_resp = client
        .get(format!("{GITHUB_API_BASE}/repos/{repo}/git/commits/{head_commit_sha}"))
        .send()
        .await
        .map_err(|e| format!("Ошибка загрузки коммита GitHub: {}", e.without_url()))?;
    if !commit_resp.status().is_success() {
        return Err(github_err(commit_resp, "Не удалось прочитать коммит GitHub").await);
    }
    let commit_info: CommitResp = commit_resp
        .json()
        .await
        .map_err(|e| format!("Ошибка разбора коммита GitHub: {e}"))?;

    let head_commit_ts = commit_info
        .committer
        .and_then(|c| c.date)
        .and_then(|d| DateTime::parse_from_rfc3339(&d).ok())
        .map(|dt| dt.timestamp())
        .unwrap_or_else(|| Utc::now().timestamp());

    let tree_resp = client
        .get(format!(
            "{GITHUB_API_BASE}/repos/{repo}/git/trees/{}?recursive=1",
            commit_info.tree.sha
        ))
        .send()
        .await
        .map_err(|e| format!("Ошибка чтения дерева файлов GitHub: {}", e.without_url()))?;
    if !tree_resp.status().is_success() {
        return Err(github_err(tree_resp, "Не удалось прочитать дерево файлов GitHub").await);
    }
    let tree_info: TreeResp = tree_resp
        .json()
        .await
        .map_err(|e| format!("Ошибка разбора дерева GitHub: {e}"))?;

    // Partition tree blobs: notes/, .notesreminder/data.json, and unrelated repo files
    let mut remote_note_blobs: BTreeMap<String, String> = BTreeMap::new(); // rel_path -> blob_sha
    let mut data_json_blob_sha: Option<String> = None;
    let mut preserved_entries: Vec<(String, String, String)> = Vec::new(); // (path, mode, sha)

    for entry in tree_info.tree {
        if entry.entry_type != "blob" {
            continue;
        }
        if entry.path == DATA_JSON_PATH {
            data_json_blob_sha = Some(entry.sha);
        } else if let Some(rel) = entry.path.strip_prefix(NOTES_PREFIX) {
            if is_valid_sync_note_path(rel) {
                remote_note_blobs.insert(rel.to_string(), entry.sha);
            } else {
                preserved_entries.push((entry.path, entry.mode, entry.sha));
            }
        } else {
            preserved_entries.push((entry.path, entry.mode, entry.sha));
        }
    }

    // 2. Load remote metadata/tasks/events/tombstones
    let had_data_json = data_json_blob_sha.is_some();
    let remote_data: RemoteDataFile = if let Some(ref sha) = data_json_blob_sha {
        let text = fetch_blob_text(&client, &repo, sha).await?;
        serde_json::from_str(&text)
            .map_err(|e| format!("Повреждён файл синхронизации {DATA_JSON_PATH} в GitHub: {e}"))?
    } else {
        RemoteDataFile {
            schema_version: SYNC_SCHEMA_VERSION,
            updated_at: head_commit_ts,
            device_id: "github".to_string(),
            device_name: repo.clone(),
            notes_meta: BTreeMap::new(),
            tasks: Vec::new(),
            events: Vec::new(),
            tombstones: Vec::new(),
        }
    };

    // 3. Build remote notes map (only downloading blobs whose content isn't already known locally)
    let mut remote_notes: BTreeMap<String, SyncNote> = BTreeMap::new();
    for (rel_path, blob_sha) in &remote_note_blobs {
        if let Some(meta) = remote_data.notes_meta.get(rel_path) {
            if meta.blob_sha == *blob_sha {
                if let Some(local_note) = local_snapshot.notes.get(rel_path) {
                    if local_note.sha256 == meta.sha256 {
                        remote_notes.insert(
                            rel_path.clone(),
                            SyncNote {
                                path: rel_path.clone(),
                                content: local_note.content.clone(),
                                updated_at: meta.updated_at,
                                sha256: meta.sha256.clone(),
                            },
                        );
                        continue;
                    }
                }
            }
        }

        let content = fetch_blob_text(&client, &repo, blob_sha).await?;
        let hash = sha256_hex(content.as_bytes());
        let updated_at = remote_data
            .notes_meta
            .get(rel_path)
            .filter(|m| m.blob_sha == *blob_sha && m.sha256 == hash)
            .map(|m| m.updated_at)
            .unwrap_or(head_commit_ts);

        remote_notes.insert(
            rel_path.clone(),
            SyncNote {
                path: rel_path.clone(),
                content,
                updated_at,
                sha256: hash,
            },
        );
    }

    let remote_snapshot = SyncSnapshot {
        schema_version: remote_data.schema_version,
        device_id: remote_data.device_id.clone(),
        device_name: remote_data.device_name.clone(),
        generated_at: remote_data.updated_at,
        notes: remote_notes,
        tasks: remote_data.tasks.clone(),
        events: remote_data.events.clone(),
        tombstones: remote_data.tombstones.clone(),
    };

    // 4. Run 3-way merge & apply to local vault + SQLite
    let now_epoch = Utc::now().timestamp();
    let outcome = merge_snapshots(&local_snapshot, &remote_snapshot, &base_hashes, now_epoch);
    apply_merge_to_local(db, vault_root, &target_key, &outcome)?;

    // 5. Push single atomic commit to GitHub if anything changed on remote
    let needs_meta_refresh = !had_data_json
        || outcome.merged_notes.iter().any(|(path, note)| {
            remote_data
                .notes_meta
                .get(path)
                .map(|m| m.sha256 != note.sha256)
                .unwrap_or(true)
        })
        || remote_data.notes_meta.len() != outcome.merged_notes.len();

    if outcome.remote_needs_update || needs_meta_refresh {
        let mut final_blob_shas: HashMap<String, String> = HashMap::new();
        let upload_paths: std::collections::HashSet<&str> = outcome
            .notes_to_upload_remote
            .iter()
            .map(|n| n.path.as_str())
            .collect();

        for (rel_path, note) in &outcome.merged_notes {
            let can_reuse = !upload_paths.contains(rel_path.as_str())
                && remote_note_blobs.contains_key(rel_path);
            if can_reuse {
                if let Some(existing_sha) = remote_note_blobs.get(rel_path) {
                    final_blob_shas.insert(rel_path.clone(), existing_sha.clone());
                    continue;
                }
            }
            let sha = upload_blob(&client, &repo, &note.content).await?;
            final_blob_shas.insert(rel_path.clone(), sha);
        }

        let mut next_notes_meta = BTreeMap::new();
        for (rel_path, note) in &outcome.merged_notes {
            if let Some(blob_sha) = final_blob_shas.get(rel_path) {
                next_notes_meta.insert(
                    rel_path.clone(),
                    RemoteNoteMeta {
                        updated_at: note.updated_at,
                        sha256: note.sha256.clone(),
                        blob_sha: blob_sha.clone(),
                    },
                );
            }
        }

        let next_data = RemoteDataFile {
            schema_version: SYNC_SCHEMA_VERSION,
            updated_at: now_epoch,
            device_id: settings.device_id.clone(),
            device_name: settings.device_name.clone(),
            notes_meta: next_notes_meta,
            tasks: outcome.merged_tasks.clone(),
            events: outcome.merged_events.clone(),
            tombstones: outcome.merged_tombstones.clone(),
        };
        let next_data_json =
            serde_json::to_string_pretty(&next_data).map_err(|e| e.to_string())?;
        let data_blob_sha = upload_blob(&client, &repo, &next_data_json).await?;

        // Build complete tree (preserving all unrelated repo files)
        let mut owned_paths: Vec<(String, String, String)> = preserved_entries;
        for (rel_path, blob_sha) in &final_blob_shas {
            owned_paths.push((
                format!("{NOTES_PREFIX}{rel_path}"),
                "100644".to_string(),
                blob_sha.clone(),
            ));
        }
        owned_paths.push((
            DATA_JSON_PATH.to_string(),
            "100644".to_string(),
            data_blob_sha,
        ));

        let tree_entries: Vec<CreateTreeEntry<'_>> = owned_paths
            .iter()
            .map(|(path, mode, sha)| CreateTreeEntry {
                path: path.as_str(),
                mode: mode.as_str(),
                entry_type: "blob",
                sha: sha.as_str(),
            })
            .collect();

        let create_tree_resp = client
            .post(format!("{GITHUB_API_BASE}/repos/{repo}/git/trees"))
            .json(&CreateTreeReq { tree: tree_entries })
            .send()
            .await
            .map_err(|e| format!("Ошибка создания дерева коммита в GitHub: {}", e.without_url()))?;
        if !create_tree_resp.status().is_success() {
            return Err(github_err(create_tree_resp, "Не удалось создать дерево в GitHub").await);
        }
        let new_tree: CreateTreeResp = create_tree_resp
            .json()
            .await
            .map_err(|e| format!("Ошибка разбора нового дерева GitHub: {e}"))?;

        let commit_msg = format!("NotesReminder sync ({})", settings.device_name);
        let create_commit_resp = client
            .post(format!("{GITHUB_API_BASE}/repos/{repo}/git/commits"))
            .json(&CreateCommitReq {
                message: &commit_msg,
                tree: &new_tree.sha,
                parents: vec![&head_commit_sha],
            })
            .send()
            .await
            .map_err(|e| format!("Ошибка создания коммита в GitHub: {}", e.without_url()))?;
        if !create_commit_resp.status().is_success() {
            return Err(github_err(create_commit_resp, "Не удалось создать коммит в GitHub").await);
        }
        let new_commit: CreateCommitResp = create_commit_resp
            .json()
            .await
            .map_err(|e| format!("Ошибка разбора нового коммита GitHub: {e}"))?;

        let update_ref_resp = client
            .patch(format!(
                "{GITHUB_API_BASE}/repos/{repo}/git/refs/heads/{branch}"
            ))
            .json(&UpdateRefReq {
                sha: &new_commit.sha,
                force: false,
            })
            .send()
            .await
            .map_err(|e| format!("Ошибка обновления ветки GitHub: {}", e.without_url()))?;
        if !update_ref_resp.status().is_success() {
            if update_ref_resp.status().as_u16() == 422 {
                return Err("Ветка в GitHub была обновлена другим устройством во время синхронизации. Повторите синхронизацию.".to_string());
            }
            return Err(github_err(update_ref_resp, "Не удалось обновить ветку GitHub").await);
        }
    }

    let synced_at = now_utc_iso();
    let _ = db.set_github_last_sync(&synced_at);

    let notes_downloaded = outcome
        .notes_to_write_local
        .len()
        .saturating_sub(outcome.conflict_files.len());
    let notes_uploaded = outcome
        .notes_to_upload_remote
        .len()
        .saturating_sub(outcome.conflict_files.len());
    let tasks_merged = outcome.tasks_changed_local + usize::from(outcome.tasks_changed_remote);
    let events_merged = outcome.events_changed_local + usize::from(outcome.events_changed_remote);

    let message = format_sync_summary(
        notes_uploaded,
        notes_downloaded,
        outcome.notes_to_delete_local.len(),
        outcome.notes_to_delete_remote.len(),
        outcome.conflict_files.len(),
        tasks_merged,
        events_merged,
    );

    Ok(SyncReport {
        target: "github".to_string(),
        target_label: format!("GitHub ({repo}:{branch})"),
        notes_uploaded,
        notes_downloaded,
        notes_deleted_local: outcome.notes_to_delete_local.len(),
        notes_deleted_remote: outcome.notes_to_delete_remote.len(),
        conflict_files: outcome.conflict_files,
        tasks_merged,
        events_merged,
        synced_at,
        message,
    })
}
