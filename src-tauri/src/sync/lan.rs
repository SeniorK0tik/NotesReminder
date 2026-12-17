use crate::db::{now_utc_iso, validate_lan_address, Db};
use crate::models::{DiscoveredPeer, SyncReport, SyncSettings};
use crate::sync::merge::{
    apply_merge_to_local, collect_local_snapshot, constant_time_eq, format_sync_summary,
    hmac_sha256_hex, is_valid_sync_note_path, merge_snapshots, sha256_hex, MergeOutcome,
    SyncSnapshot, SYNC_SCHEMA_VERSION,
};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr, UdpSocket as StdUdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Emitter};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::{watch, Mutex};
use uuid::Uuid;

pub const LAN_DISCOVERY_PORT: u16 = 48732;
pub const LAN_PROTOCOL_VERSION: u32 = 1;
const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_BODY_BYTES: usize = 32 * 1024 * 1024; // 32 MiB
const TIMESTAMP_SKEW_SECS: i64 = 300;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LanPingResponse {
    pub device_id: String,
    pub device_name: String,
    pub protocol_version: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LanExchangeResponse {
    pub device_id: String,
    pub device_name: String,
    pub protocol_version: u32,
    pub snapshot: SyncSnapshot,
    pub conflict_files: Vec<String>,
    pub server_notes_received: usize,
    pub server_notes_deleted: usize,
    pub server_tasks_changed: usize,
    pub server_events_changed: usize,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiscoveryPacket {
    #[serde(rename = "type")]
    packet_type: String,
    device_id: String,
    #[serde(default)]
    device_name: String,
    #[serde(default)]
    port: u16,
}

pub struct LanServerController {
    shutdown_tx: Mutex<Option<watch::Sender<bool>>>,
    running: Arc<AtomicBool>,
    bound_port: Arc<AtomicU16>,
}

impl LanServerController {
    pub fn new() -> Self {
        Self {
            shutdown_tx: Mutex::new(None),
            running: Arc::new(AtomicBool::new(false)),
            bound_port: Arc::new(AtomicU16::new(48731)),
        }
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    pub fn current_port(&self) -> u16 {
        self.bound_port.load(Ordering::SeqCst)
    }

    pub async fn stop(&self) {
        let mut guard = self.shutdown_tx.lock().await;
        if let Some(tx) = guard.take() {
            let _ = tx.send(true);
        }
        self.running.store(false, Ordering::SeqCst);
    }

    pub async fn reconfigure(
        &self,
        db: Arc<Db>,
        sync_lock: Arc<Mutex<()>>,
        app_handle: Option<AppHandle>,
    ) -> Result<(), String> {
        self.stop().await;

        let settings = db.get_sync_settings()?;
        self.bound_port.store(settings.lan_port, Ordering::SeqCst);
        if !settings.lan_enabled || settings.lan_secret.trim().len() < 6 {
            return Ok(());
        }

        let bind_addr = format!("0.0.0.0:{}", settings.lan_port);
        let listener = TcpListener::bind(&bind_addr)
            .await
            .map_err(|e| format!("Не удалось запустить LAN-сервер на порту {}: {e}", settings.lan_port))?;

        let (tx, rx) = watch::channel(false);
        {
            let mut guard = self.shutdown_tx.lock().await;
            *guard = Some(tx);
        }

        self.running.store(true, Ordering::SeqCst);
        let running_flag = Arc::clone(&self.running);
        let db_tcp = Arc::clone(&db);
        let lock_tcp = Arc::clone(&sync_lock);
        let rx_tcp = rx.clone();
        let app_tcp = app_handle.clone();

        tokio::spawn(async move {
            run_tcp_loop(listener, db_tcp, lock_tcp, app_tcp, rx_tcp).await;
            running_flag.store(false, Ordering::SeqCst);
        });

        // Start UDP discovery responder (best-effort; TCP sync works even if UDP port is busy)
        let db_udp = Arc::clone(&db);
        tokio::spawn(async move {
            run_udp_discovery_responder(db_udp, rx).await;
        });

        Ok(())
    }
}

pub fn sign_lan_request(
    secret: &str,
    method: &str,
    path: &str,
    timestamp: i64,
    nonce: &str,
    body: &[u8],
) -> String {
    let body_hash = sha256_hex(body);
    let canonical = format!("{method}\n{path}\n{timestamp}\n{nonce}\n{body_hash}");
    hmac_sha256_hex(secret.as_bytes(), canonical.as_bytes())
}

pub fn verify_lan_request(
    secret: &str,
    method: &str,
    path: &str,
    headers: &HashMap<String, String>,
    body: &[u8],
    now_epoch: i64,
) -> Result<(), String> {
    if secret.trim().len() < 6 {
        return Err("На сервере не настроен общий ключ LAN".to_string());
    }
    let ts_str = headers
        .get("x-nr-timestamp")
        .ok_or_else(|| "Отсутствует заголовок времени".to_string())?;
    let ts: i64 = ts_str
        .trim()
        .parse()
        .map_err(|_| "Некорректная метка времени".to_string())?;
    if (now_epoch - ts).abs() > TIMESTAMP_SKEW_SECS {
        return Err("Сильное расхождение часов между устройствами (более 5 минут)".to_string());
    }
    let nonce = headers
        .get("x-nr-nonce")
        .map(|s| s.trim())
        .filter(|s| s.len() >= 8 && s.len() <= 128)
        .ok_or_else(|| "Отсутствует nonce запроса".to_string())?;
    let provided_sig = headers
        .get("x-nr-signature")
        .map(|s| s.trim())
        .ok_or_else(|| "Отсутствует подпись запроса".to_string())?;

    let expected = sign_lan_request(secret, method, path, ts, nonce, body);
    if !constant_time_eq(expected.as_bytes(), provided_sig.as_bytes()) {
        return Err("Неверный общий ключ / PIN локальной синхронизации".to_string());
    }
    Ok(())
}

async fn run_tcp_loop(
    listener: TcpListener,
    db: Arc<Db>,
    sync_lock: Arc<Mutex<()>>,
    app_handle: Option<AppHandle>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    loop {
        tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
            }
            accept_res = listener.accept() => {
                match accept_res {
                    Ok((stream, _addr)) => {
                        let db_c = Arc::clone(&db);
                        let lock_c = Arc::clone(&sync_lock);
                        let app_c = app_handle.clone();
                        tokio::spawn(async move {
                            let _ = handle_http_connection(stream, db_c, lock_c, app_c).await;
                        });
                    }
                    Err(_) => {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                }
            }
        }
    }
}

async fn send_http_json(
    stream: &mut TcpStream,
    status_code: u16,
    status_text: &str,
    body_json: &str,
) -> Result<(), std::io::Error> {
    let bytes = body_json.as_bytes();
    let header = format!(
        "HTTP/1.1 {status_code} {status_text}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        bytes.len()
    );
    stream.write_all(header.as_bytes()).await?;
    stream.write_all(bytes).await?;
    stream.flush().await
}

async fn handle_http_connection(
    mut stream: TcpStream,
    db: Arc<Db>,
    sync_lock: Arc<Mutex<()>>,
    app_handle: Option<AppHandle>,
) -> Result<(), String> {
    // 1. Read HTTP headers with limit & timeout
    let mut buf = Vec::with_capacity(4096);
    let mut temp = [0u8; 4096];
    let header_end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        if buf.len() > MAX_HEADER_BYTES {
            let _ = send_http_json(
                &mut stream,
                431,
                "Request Header Fields Too Large",
                r#"{"error":"Заголовки запроса слишком велики"}"#,
            )
            .await;
            return Ok(());
        }
        let n = tokio::time::timeout(Duration::from_secs(15), stream.read(&mut temp))
            .await
            .map_err(|_| "Timeout reading HTTP headers".to_string())?
            .map_err(|e| e.to_string())?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&temp[..n]);
    };

    let header_bytes = &buf[..header_end];
    let header_text = String::from_utf8_lossy(header_bytes);
    let mut lines = header_text.split("\r\n");
    let request_line = lines.next().unwrap_or("");
    let mut req_parts = request_line.split_whitespace();
    let method = req_parts.next().unwrap_or("").to_uppercase();
    let raw_path = req_parts.next().unwrap_or("");
    let path = raw_path.split('?').next().unwrap_or(raw_path);

    let mut headers: HashMap<String, String> = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let content_length: usize = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);

    if content_length > MAX_BODY_BYTES {
        let _ = send_http_json(
            &mut stream,
            413,
            "Payload Too Large",
            r#"{"error":"Размер пакета синхронизации превышает лимит (32 МБ)"}"#,
        )
        .await;
        return Ok(());
    }

    // 2. Read exact body bytes
    let mut body = Vec::with_capacity(content_length);
    let already_read = &buf[(header_end + 4)..];
    body.extend_from_slice(already_read);
    while body.len() < content_length {
        let remaining = content_length - body.len();
        let to_read = remaining.min(temp.len());
        let n = tokio::time::timeout(Duration::from_secs(20), stream.read(&mut temp[..to_read]))
            .await
            .map_err(|_| "Timeout reading HTTP body".to_string())?
            .map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&temp[..n]);
    }
    if body.len() > content_length {
        body.truncate(content_length);
    }

    // 3. Authenticate using HMAC-SHA256
    let settings = match db.get_sync_settings() {
        Ok(s) => s,
        Err(e) => {
            let err_json = serde_json::json!({ "error": e }).to_string();
            let _ = send_http_json(&mut stream, 500, "Internal Server Error", &err_json).await;
            return Ok(());
        }
    };

    if !settings.lan_enabled {
        let _ = send_http_json(
            &mut stream,
            503,
            "Service Unavailable",
            r#"{"error":"Локальная синхронизация отключена на этом устройстве"}"#,
        )
        .await;
        return Ok(());
    }

    if let Err(auth_err) = verify_lan_request(
        &settings.lan_secret,
        &method,
        path,
        &headers,
        &body,
        Utc::now().timestamp(),
    ) {
        let err_json = serde_json::json!({ "error": auth_err }).to_string();
        let _ = send_http_json(&mut stream, 401, "Unauthorized", &err_json).await;
        return Ok(());
    }

    // 4. Route authenticated endpoints
    match (method.as_str(), path) {
        ("GET", "/api/sync/ping") => {
            let resp = LanPingResponse {
                device_id: settings.device_id,
                device_name: settings.device_name,
                protocol_version: LAN_PROTOCOL_VERSION,
            };
            let json = serde_json::to_string(&resp).unwrap_or_else(|_| "{}".to_string());
            let _ = send_http_json(&mut stream, 200, "OK", &json).await;
        }
        ("POST", "/api/sync/exchange") => {
            let remote_snapshot: SyncSnapshot = match serde_json::from_slice(&body) {
                Ok(s) => s,
                Err(e) => {
                    let err_json = serde_json::json!({
                        "error": format!("Некорректный формат пакета синхронизации: {e}")
                    })
                    .to_string();
                    let _ = send_http_json(&mut stream, 400, "Bad Request", &err_json).await;
                    return Ok(());
                }
            };

            if remote_snapshot.device_id == settings.device_id {
                let _ = send_http_json(
                    &mut stream,
                    400,
                    "Bad Request",
                    r#"{"error":"Нельзя синхронизировать устройство с самим собой"}"#,
                )
                .await;
                return Ok(());
            }

            let _guard = sync_lock.lock().await;
            let app_settings = match db.get_settings() {
                Ok(s) => s,
                Err(e) => {
                    let err_json = serde_json::json!({ "error": e }).to_string();
                    let _ = send_http_json(&mut stream, 500, "Internal Server Error", &err_json).await;
                    return Ok(());
                }
            };
            let vault_root = PathBuf::from(&app_settings.vault_path);
            let local_snapshot = match collect_local_snapshot(
                &db,
                &vault_root,
                &settings.device_id,
                &settings.device_name,
            ) {
                Ok(s) => s,
                Err(e) => {
                    let err_json = serde_json::json!({ "error": e }).to_string();
                    let _ = send_http_json(&mut stream, 500, "Internal Server Error", &err_json).await;
                    return Ok(());
                }
            };

            let target_key = format!("lan:{}", remote_snapshot.device_id);
            let base_hashes = db.get_base_hashes(&target_key).unwrap_or_default();
            let now_epoch = Utc::now().timestamp();
            let outcome =
                merge_snapshots(&local_snapshot, &remote_snapshot, &base_hashes, now_epoch);

            if let Err(e) = apply_merge_to_local(&db, &vault_root, &target_key, &outcome) {
                let err_json = serde_json::json!({ "error": e }).to_string();
                let _ = send_http_json(&mut stream, 500, "Internal Server Error", &err_json).await;
                return Ok(());
            }

            let synced_at = now_utc_iso();
            let _ = db.set_lan_last_sync(&synced_at, None);

            let merged_snapshot = SyncSnapshot {
                schema_version: SYNC_SCHEMA_VERSION,
                device_id: settings.device_id.clone(),
                device_name: settings.device_name.clone(),
                generated_at: now_epoch,
                notes: outcome.merged_notes.clone(),
                tasks: outcome.merged_tasks.clone(),
                events: outcome.merged_events.clone(),
                tombstones: outcome.merged_tombstones.clone(),
            };

            let server_notes_received = outcome
                .notes_to_write_local
                .len()
                .saturating_sub(outcome.conflict_files.len());
            let server_notes_deleted = outcome.notes_to_delete_local.len();
            let server_tasks_changed = outcome.tasks_changed_local;
            let server_events_changed = outcome.events_changed_local;

            let resp = LanExchangeResponse {
                device_id: settings.device_id.clone(),
                device_name: settings.device_name.clone(),
                protocol_version: LAN_PROTOCOL_VERSION,
                snapshot: merged_snapshot,
                conflict_files: outcome.conflict_files.clone(),
                server_notes_received,
                server_notes_deleted,
                server_tasks_changed,
                server_events_changed,
            };

            let json = serde_json::to_string(&resp).unwrap_or_else(|_| "{}".to_string());
            let _ = send_http_json(&mut stream, 200, "OK", &json).await;

            // Notify local UI on the receiving device to refresh notes/tasks/events
            if let Some(ref app) = app_handle {
                let report = SyncReport {
                    target: "lan".to_string(),
                    target_label: format!("LAN ← {}", remote_snapshot.device_name),
                    notes_uploaded: outcome
                        .notes_to_upload_remote
                        .len()
                        .saturating_sub(outcome.conflict_files.len()),
                    notes_downloaded: server_notes_received,
                    notes_deleted_local: server_notes_deleted,
                    notes_deleted_remote: outcome.notes_to_delete_remote.len(),
                    conflict_files: outcome.conflict_files.clone(),
                    tasks_merged: server_tasks_changed + usize::from(outcome.tasks_changed_remote),
                    events_merged: server_events_changed + usize::from(outcome.events_changed_remote),
                    synced_at,
                    message: format_sync_summary(
                        outcome
                            .notes_to_upload_remote
                            .len()
                            .saturating_sub(outcome.conflict_files.len()),
                        server_notes_received,
                        server_notes_deleted,
                        outcome.notes_to_delete_remote.len(),
                        outcome.conflict_files.len(),
                        server_tasks_changed + usize::from(outcome.tasks_changed_remote),
                        server_events_changed + usize::from(outcome.events_changed_remote),
                    ),
                };
                let _ = app.emit("sync-completed", report);
            }
        }
        _ => {
            let _ = send_http_json(
                &mut stream,
                404,
                "Not Found",
                r#"{"error":"Маршрут не найден"}"#,
            )
            .await;
        }
    }

    Ok(())
}

async fn run_udp_discovery_responder(db: Arc<Db>, mut shutdown_rx: watch::Receiver<bool>) {
    let Ok(socket) = UdpSocket::bind(("0.0.0.0", LAN_DISCOVERY_PORT)).await else {
        return;
    };
    let _ = socket.set_broadcast(true);
    let mut buf = [0u8; 2048];

    loop {
        tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
            }
            recv_res = socket.recv_from(&mut buf) => {
                let Ok((len, src_addr)) = recv_res else {
                    continue;
                };
                let Ok(pkt) = serde_json::from_slice::<DiscoveryPacket>(&buf[..len]) else {
                    continue;
                };
                if pkt.packet_type != "NR_DISCOVER" {
                    continue;
                }
                let Ok(settings) = db.get_sync_settings() else {
                    continue;
                };
                if !settings.lan_enabled || pkt.device_id == settings.device_id {
                    continue;
                }
                let reply = DiscoveryPacket {
                    packet_type: "NR_ANNOUNCE".to_string(),
                    device_id: settings.device_id,
                    device_name: settings.device_name,
                    port: settings.lan_port,
                };
                if let Ok(bytes) = serde_json::to_vec(&reply) {
                    let _ = socket.send_to(&bytes, src_addr).await;
                }
            }
        }
    }
}

pub async fn discover_lan_peers(my_device_id: &str) -> Result<Vec<DiscoveredPeer>, String> {
    let socket = UdpSocket::bind("0.0.0.0:0")
        .await
        .map_err(|e| format!("Ошибка создания UDP сокета для поиска: {e}"))?;
    socket
        .set_broadcast(true)
        .map_err(|e| format!("Не удалось включить UDP broadcast: {e}"))?;

    let probe = DiscoveryPacket {
        packet_type: "NR_DISCOVER".to_string(),
        device_id: my_device_id.to_string(),
        device_name: String::new(),
        port: 0,
    };
    let probe_bytes = serde_json::to_vec(&probe).map_err(|e| e.to_string())?;
    let broadcast_target: SocketAddr = format!("255.255.255.255:{LAN_DISCOVERY_PORT}")
        .parse()
        .map_err(|e: std::net::AddrParseError| e.to_string())?;

    let _ = socket.send_to(&probe_bytes, broadcast_target).await;

    let mut found: HashMap<String, DiscoveredPeer> = HashMap::new();
    let mut buf = [0u8; 2048];
    let deadline = tokio::time::Instant::now() + Duration::from_millis(1400);
    let second_probe_at = tokio::time::Instant::now() + Duration::from_millis(450);
    let mut sent_second = false;

    loop {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            break;
        }
        if !sent_second && now >= second_probe_at {
            let _ = socket.send_to(&probe_bytes, broadcast_target).await;
            sent_second = true;
        }
        let wait_until = if !sent_second {
            second_probe_at.min(deadline)
        } else {
            deadline
        };
        let remaining = wait_until.saturating_duration_since(now);
        match tokio::time::timeout(remaining, socket.recv_from(&mut buf)).await {
            Ok(Ok((len, src_addr))) => {
                if let Ok(pkt) = serde_json::from_slice::<DiscoveryPacket>(&buf[..len]) {
                    if pkt.packet_type == "NR_ANNOUNCE"
                        && !pkt.device_id.is_empty()
                        && pkt.device_id != my_device_id
                        && pkt.port >= 1024
                    {
                        let ip = src_addr.ip().to_string();
                        let address = format!("{ip}:{}", pkt.port);
                        let name = if pkt.device_name.trim().is_empty() {
                            address.clone()
                        } else {
                            pkt.device_name
                        };
                        found.insert(
                            pkt.device_id.clone(),
                            DiscoveredPeer {
                                device_id: pkt.device_id,
                                device_name: name,
                                ip,
                                port: pkt.port,
                                address,
                            },
                        );
                    }
                }
            }
            _ => {}
        }
    }

    let mut list: Vec<DiscoveredPeer> = found.into_values().collect();
    list.sort_by(|a, b| a.device_name.to_lowercase().cmp(&b.device_name.to_lowercase()));
    Ok(list)
}

pub fn get_local_ips() -> Vec<String> {
    let mut ips = HashSet::new();
    for probe in ["192.0.2.1:80", "10.255.255.255:80", "8.8.8.8:80"] {
        if let Ok(sock) = StdUdpSocket::bind("0.0.0.0:0") {
            if sock.connect(probe).is_ok() {
                if let Ok(local_addr) = sock.local_addr() {
                    let ip = local_addr.ip();
                    if !ip.is_loopback() && !ip.is_unspecified() {
                        if let IpAddr::V4(v4) = ip {
                            ips.insert(v4.to_string());
                        }
                    }
                }
            }
        }
    }
    let mut out: Vec<String> = ips.into_iter().collect();
    out.sort();
    out
}

pub async fn ping_lan_peer(address: &str, secret: &str) -> Result<LanPingResponse, String> {
    let addr = validate_lan_address(address)?;
    if secret.trim().len() < 6 {
        return Err("Укажите общий ключ / PIN (минимум 6 символов)".to_string());
    }
    let path = "/api/sync/ping";
    let ts = Utc::now().timestamp();
    let nonce = Uuid::new_v4().simple().to_string();
    let sig = sign_lan_request(secret.trim(), "GET", path, ts, &nonce, b"");

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .build()
        .map_err(|e| format!("Ошибка HTTP клиента: {}", e.without_url()))?;

    let url = format!("http://{addr}{path}");
    let resp = client
        .get(&url)
        .header("X-NR-Timestamp", ts.to_string())
        .header("X-NR-Nonce", nonce)
        .header("X-NR-Signature", sig)
        .send()
        .await
        .map_err(|e| format!("Не удалось подключиться к {addr}: {}", e.without_url()))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        let msg = serde_json::from_str::<serde_json::Value>(&body)
            .ok()
            .and_then(|v| v.get("error").and_then(|m| m.as_str()).map(String::from))
            .unwrap_or_else(|| body.chars().take(200).collect());
        return Err(format!("Устройство ответило ошибкой {status}: {msg}"));
    }

    resp.json::<LanPingResponse>()
        .await
        .map_err(|e| format!("Некорректный ответ устройства: {e}"))
}

pub async fn sync_with_lan_peer(
    db: &Db,
    vault_root: &std::path::Path,
    settings: &SyncSettings,
    peer_address: &str,
) -> Result<SyncReport, String> {
    let addr = validate_lan_address(peer_address)?;
    let secret = settings.lan_secret.trim();
    if secret.len() < 6 {
        return Err("Укажите и сохраните общий ключ / PIN для локальной синхронизации".to_string());
    }

    let local_snapshot = collect_local_snapshot(
        db,
        vault_root,
        &settings.device_id,
        &settings.device_name,
    )?;

    let body_bytes =
        serde_json::to_vec(&local_snapshot).map_err(|e| format!("Ошибка сериализации: {e}"))?;
    let path = "/api/sync/exchange";
    let ts = Utc::now().timestamp();
    let nonce = Uuid::new_v4().simple().to_string();
    let sig = sign_lan_request(secret, "POST", path, ts, &nonce, &body_bytes);

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| format!("Ошибка HTTP клиента: {}", e.without_url()))?;

    let url = format!("http://{addr}{path}");
    let resp = client
        .post(&url)
        .header("Content-Type", "application/json")
        .header("X-NR-Timestamp", ts.to_string())
        .header("X-NR-Nonce", nonce)
        .header("X-NR-Signature", sig)
        .body(body_bytes)
        .send()
        .await
        .map_err(|e| format!("Не удалось подключиться к {addr}: {}", e.without_url()))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        let msg = serde_json::from_str::<serde_json::Value>(&body)
            .ok()
            .and_then(|v| v.get("error").and_then(|m| m.as_str()).map(String::from))
            .unwrap_or_else(|| body.chars().take(200).collect());
        return Err(format!("Ошибка синхронизации с {addr} ({status}): {msg}"));
    }

    let exchange: LanExchangeResponse = resp
        .json()
        .await
        .map_err(|e| format!("Ошибка разбора ответа синхронизации от {addr}: {e}"))?;

    // Apply authoritative merged snapshot returned by peer so no duplicate conflicts are created
    let merged = &exchange.snapshot;
    let mut notes_to_write_local = Vec::new();
    let mut notes_to_delete_local = Vec::new();

    for (rel_path, remote_note) in &merged.notes {
        if !is_valid_sync_note_path(rel_path) {
            continue;
        }
        let matches_local = local_snapshot
            .notes
            .get(rel_path)
            .map(|ln| ln.sha256 == remote_note.sha256)
            .unwrap_or(false);
        if !matches_local {
            notes_to_write_local.push(remote_note.clone());
        }
    }

    let merged_note_tombs: HashSet<&str> = merged
        .tombstones
        .iter()
        .filter(|t| t.entity_type == "note")
        .map(|t| t.entity_id.as_str())
        .collect();

    for local_path in local_snapshot.notes.keys() {
        if !merged.notes.contains_key(local_path) && merged_note_tombs.contains(local_path.as_str())
        {
            notes_to_delete_local.push(local_path.clone());
        }
    }

    let local_tasks_map: HashMap<&str, &crate::models::Task> = local_snapshot
        .tasks
        .iter()
        .map(|t| (t.id.as_str(), t))
        .collect();
    let merged_task_ids: HashSet<&str> = merged.tasks.iter().map(|t| t.id.as_str()).collect();
    let mut tasks_to_upsert_local = Vec::new();
    for t in &merged.tasks {
        let same = local_tasks_map
            .get(t.id.as_str())
            .map(|lt| serde_json::to_string(lt).ok() == serde_json::to_string(t).ok())
            .unwrap_or(false);
        if !same {
            tasks_to_upsert_local.push(t.clone());
        }
    }
    let mut tasks_to_delete_local = Vec::new();
    for tomb in &merged.tombstones {
        if tomb.entity_type == "task"
            && local_tasks_map.contains_key(tomb.entity_id.as_str())
            && !merged_task_ids.contains(tomb.entity_id.as_str())
        {
            tasks_to_delete_local.push((tomb.entity_id.clone(), tomb.deleted_at));
        }
    }

    let local_events_map: HashMap<&str, &crate::models::CalendarEvent> = local_snapshot
        .events
        .iter()
        .map(|e| (e.id.as_str(), e))
        .collect();
    let merged_event_ids: HashSet<&str> = merged.events.iter().map(|e| e.id.as_str()).collect();
    let mut events_to_upsert_local = Vec::new();
    for ev in &merged.events {
        let same = local_events_map
            .get(ev.id.as_str())
            .map(|le| serde_json::to_string(le).ok() == serde_json::to_string(ev).ok())
            .unwrap_or(false);
        if !same {
            events_to_upsert_local.push(ev.clone());
        }
    }
    let mut events_to_delete_local = Vec::new();
    for tomb in &merged.tombstones {
        if tomb.entity_type == "event"
            && local_events_map.contains_key(tomb.entity_id.as_str())
            && !merged_event_ids.contains(tomb.entity_id.as_str())
        {
            events_to_delete_local.push((tomb.entity_id.clone(), tomb.deleted_at));
        }
    }

    let next_base_hashes: HashMap<String, String> = merged
        .notes
        .iter()
        .map(|(p, n)| (p.clone(), n.sha256.clone()))
        .collect();

    let tasks_changed_local = tasks_to_upsert_local.len() + tasks_to_delete_local.len();
    let events_changed_local = events_to_upsert_local.len() + events_to_delete_local.len();

    let client_outcome = MergeOutcome {
        merged_notes: merged.notes.clone(),
        notes_to_write_local,
        notes_to_delete_local,
        notes_to_upload_remote: Vec::new(),
        notes_to_delete_remote: Vec::new(),
        conflict_files: exchange.conflict_files.clone(),
        merged_tasks: merged.tasks.clone(),
        tasks_to_upsert_local,
        tasks_to_delete_local,
        tasks_changed_local,
        tasks_changed_remote: exchange.server_tasks_changed > 0,
        merged_events: merged.events.clone(),
        events_to_upsert_local,
        events_to_delete_local,
        events_changed_local,
        events_changed_remote: exchange.server_events_changed > 0,
        merged_tombstones: merged.tombstones.clone(),
        next_base_hashes,
        remote_needs_update: false,
    };

    let target_key = format!("lan:{}", exchange.device_id);
    apply_merge_to_local(db, vault_root, &target_key, &client_outcome)?;

    let synced_at = now_utc_iso();
    let _ = db.set_lan_last_sync(&synced_at, Some(&addr));

    let notes_downloaded = client_outcome
        .notes_to_write_local
        .len()
        .saturating_sub(exchange.conflict_files.len());
    let notes_uploaded = exchange.server_notes_received;
    let notes_deleted_local = client_outcome.notes_to_delete_local.len();
    let notes_deleted_remote = exchange.server_notes_deleted;
    let tasks_merged = tasks_changed_local + exchange.server_tasks_changed;
    let events_merged = events_changed_local + exchange.server_events_changed;

    let message = format_sync_summary(
        notes_uploaded,
        notes_downloaded,
        notes_deleted_local,
        notes_deleted_remote,
        exchange.conflict_files.len(),
        tasks_merged,
        events_merged,
    );

    Ok(SyncReport {
        target: "lan".to_string(),
        target_label: format!("LAN ({} — {addr})", exchange.device_name),
        notes_uploaded,
        notes_downloaded,
        notes_deleted_local,
        notes_deleted_remote,
        conflict_files: exchange.conflict_files,
        tasks_merged,
        events_merged,
        synced_at,
        message,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{CalendarEventInput, TaskInput};
    use crate::vault;
    use std::fs;

    #[tokio::test]
    async fn test_lan_p2p_bidirectional_sync_and_auth() {
        let base_dir = std::env::temp_dir().join(format!("nr_lan_test_{}", Uuid::new_v4()));
        let vault_a = base_dir.join("vault_a");
        let vault_b = base_dir.join("vault_b");
        fs::create_dir_all(&vault_a).unwrap();
        fs::create_dir_all(&vault_b).unwrap();

        let db_a = Arc::new(Db::open(&base_dir.join("a.db")).unwrap());
        let db_b = Arc::new(Db::open(&base_dir.join("b.db")).unwrap());

        let mut app_a = db_a.get_settings().unwrap();
        app_a.vault_path = vault_a.to_string_lossy().to_string();
        db_a.save_settings(&app_a).unwrap();

        let mut app_b = db_b.get_settings().unwrap();
        app_b.vault_path = vault_b.to_string_lossy().to_string();
        db_b.save_settings(&app_b).unwrap();

        // Pick a free ephemeral port by probing TcpListener
        let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let free_port = probe.local_addr().unwrap().port();
        drop(probe);

        let shared_secret = "TEST-SYNC-KEY-2026";

        let mut sync_a = db_a.get_sync_settings().unwrap();
        sync_a.device_name = "Laptop-A".into();
        sync_a.lan_enabled = true;
        sync_a.lan_port = free_port.saturating_add(1).max(1025);
        sync_a.lan_secret = shared_secret.into();
        let sync_a = db_a.save_sync_settings(&sync_a).unwrap();

        let mut sync_b = db_b.get_sync_settings().unwrap();
        sync_b.device_name = "Desktop-B".into();
        sync_b.lan_enabled = true;
        sync_b.lan_port = free_port;
        sync_b.lan_secret = shared_secret.into();
        db_b.save_sync_settings(&sync_b).unwrap();

        // Populate distinct data on A and B + a conflicting note
        vault::save_note(&vault_a, "OnlyA.md", "# From A\nHello from A").unwrap();
        vault::save_note(&vault_a, "Shared.md", "# Shared\nVersion A").unwrap();
        db_a.upsert_task(TaskInput {
            id: None,
            title: "Task from A".into(),
            description: "Desc A".into(),
            status: "todo".into(),
            priority: "high".into(),
            due_date: Some("2026-12-25".into()),
            reminder_at: None,
            notify_pc: true,
            notify_telegram: false,
            tags: vec!["sync".into()],
            linked_note: None,
            position: None,
        })
        .unwrap();

        vault::save_note(&vault_b, "OnlyB.md", "# From B\nHello from B").unwrap();
        vault::save_note(&vault_b, "Shared.md", "# Shared\nVersion B").unwrap();
        db_b.upsert_event(CalendarEventInput {
            id: None,
            title: "Event from B".into(),
            description: "Calendar sync".into(),
            date: "2026-12-26".into(),
            time: Some("14:30".into()),
            reminder_minutes_before: 15,
            notify_pc: true,
            notify_telegram: false,
            color: "#a882ff".into(),
            linked_note: None,
        })
        .unwrap();

        // Start Device B LAN server
        let server_b = LanServerController::new();
        let lock_b = Arc::new(Mutex::new(()));
        server_b
            .reconfigure(Arc::clone(&db_b), Arc::clone(&lock_b), None)
            .await
            .expect("start server B");

        let addr_b = format!("127.0.0.1:{free_port}");

        // 1. Wrong secret must be rejected
        assert!(ping_lan_peer(&addr_b, "WRONG-SECRET-999").await.is_err());

        // 2. Correct secret ping succeeds
        let ping = ping_lan_peer(&addr_b, shared_secret)
            .await
            .expect("ping B");
        assert_eq!(ping.device_name, "Desktop-B");

        // 3. Full bidirectional sync from A to B
        let report = sync_with_lan_peer(&db_a, &vault_a, &sync_a, &addr_b)
            .await
            .expect("sync A <-> B");

        // Both sides must now have OnlyA.md, OnlyB.md, Shared.md, and exactly 1 conflict file
        assert_eq!(report.conflict_files.len(), 1);
        let conflict_file = &report.conflict_files[0];

        assert!(vault_a.join("OnlyA.md").exists());
        assert!(vault_a.join("OnlyB.md").exists());
        assert!(vault_a.join(conflict_file).exists());

        assert!(vault_b.join("OnlyA.md").exists());
        assert!(vault_b.join("OnlyB.md").exists());
        assert!(vault_b.join(conflict_file).exists());

        // Content of Shared.md and conflict file must match across both devices
        assert_eq!(
            fs::read_to_string(vault_a.join("Shared.md")).unwrap(),
            fs::read_to_string(vault_b.join("Shared.md")).unwrap()
        );
        assert_eq!(
            fs::read_to_string(vault_a.join(conflict_file)).unwrap(),
            fs::read_to_string(vault_b.join(conflict_file)).unwrap()
        );

        // Tasks & events synced bidirectionally
        assert_eq!(db_a.list_tasks().unwrap().len(), 1);
        assert_eq!(db_b.list_tasks().unwrap().len(), 1);
        assert_eq!(db_a.list_events().unwrap().len(), 1);
        assert_eq!(db_b.list_events().unwrap().len(), 1);

        // 4. Delete OnlyB.md on A and re-sync -> deletion must propagate to B
        vault::delete_item(&vault_a, "OnlyB.md").unwrap();
        db_a.record_tombstone("note", "OnlyB.md", Utc::now().timestamp() + 5)
            .unwrap();

        let report2 = sync_with_lan_peer(&db_a, &vault_a, &sync_a, &addr_b)
            .await
            .expect("second sync");
        assert!(report2.conflict_files.is_empty());
        assert!(!vault_a.join("OnlyB.md").exists());
        assert!(!vault_b.join("OnlyB.md").exists());

        server_b.stop().await;
        let _ = fs::remove_dir_all(base_dir);
    }
}
