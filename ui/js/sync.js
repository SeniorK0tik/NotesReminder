import { api } from "./api.js";
import { escapeHtml, showToast } from "./ui-utils.js";

function formatSyncTime(iso) {
  if (!iso) return "Ещё не выполнялась";
  try {
    const d = new Date(iso);
    if (Number.isNaN(d.getTime())) return iso;
    return d.toLocaleString("ru-RU", {
      day: "2-digit",
      month: "2-digit",
      hour: "2-digit",
      minute: "2-digit",
      second: "2-digit",
    });
  } catch {
    return iso;
  }
}

export class SyncController {
  constructor({ onOpenNote, onBeforeSync }) {
    this.onOpenNote = onOpenNote || (() => {});
    this.onBeforeSync = onBeforeSync || (async () => {});
    this.settings = null;
    this.status = null;
    this.discovered = [];
    this.logs = [];
    this.busy = false;
    this.bindEvents();
  }

  bindEvents() {
    document
      .getElementById("btn-save-sync-settings")
      ?.addEventListener("click", () => this.saveSettings(true));

    document
      .getElementById("btn-sync-all")
      ?.addEventListener("click", () => this.syncAll());

    document
      .getElementById("btn-copy-lan-addr")
      ?.addEventListener("click", async () => {
        const text = document.getElementById("sync-status-lan-addr")?.textContent || "";
        if (!text || text === "—") return;
        try {
          await navigator.clipboard.writeText(text);
          showToast("Скопировано", text, "success", 2000);
        } catch {
          showToast("Адрес LAN", text, "info", 3500);
        }
      });

    // GitHub actions
    document
      .getElementById("btn-test-github")
      ?.addEventListener("click", () => this.testGithub());

    document
      .getElementById("btn-sync-github-now")
      ?.addEventListener("click", () => this.syncGithubNow());

    document
      .getElementById("btn-clear-gh-token")
      ?.addEventListener("click", async () => {
        if (!this.settings) return;
        try {
          this.settings = await api.saveSyncSettings({
            ...this.collectFormPayload(),
            githubToken: "",
            clearGithubToken: true,
          });
          this.applyToUi();
          showToast("GitHub", "Сохранённый токен удалён", "info");
        } catch (err) {
          showToast("Ошибка сброса токена", String(err), "error");
        }
      });

    // LAN actions
    document
      .getElementById("btn-gen-lan-secret")
      ?.addEventListener("click", async () => {
        try {
          const secret = await api.generateLanSecret();
          const input = document.getElementById("sync-lan-secret");
          input.type = "text";
          input.value = secret;
          try {
            await navigator.clipboard.writeText(secret);
            showToast(
              "Ключ создан и скопирован",
              "Нажмите «Сохранить настройки» и введите этот же ключ на втором устройстве",
              "success",
              4500
            );
          } catch {
            showToast(
              "Ключ создан",
              "Скопируйте его на второе устройство и сохраните настройки",
              "info",
              4500
            );
          }
        } catch (err) {
          showToast("Ошибка генерации ключа", String(err), "error");
        }
      });

    document
      .getElementById("btn-clear-lan-secret")
      ?.addEventListener("click", async () => {
        if (!this.settings) return;
        try {
          this.settings = await api.saveSyncSettings({
            ...this.collectFormPayload(),
            lanSecret: "",
            clearLanSecret: true,
          });
          await this.refreshStatus();
          this.applyToUi();
          showToast("LAN", "Общий ключ удалён, LAN-сервер остановлен", "info");
        } catch (err) {
          showToast("Ошибка сброса ключа", String(err), "error");
        }
      });

    document
      .getElementById("btn-discover-lan")
      ?.addEventListener("click", () => this.discoverLanPeers());

    document
      .getElementById("btn-ping-manual-peer")
      ?.addEventListener("click", () => this.pingManualPeer());

    document
      .getElementById("btn-add-manual-peer")
      ?.addEventListener("click", () => this.addManualPeer());

    document
      .getElementById("btn-sync-manual-peer")
      ?.addEventListener("click", () => this.syncManualPeer());

    // Delegated clicks on discovered peers
    document
      .getElementById("sync-discovered-list")
      ?.addEventListener("click", async (e) => {
        const btn = e.target.closest("button[data-action]");
        if (!btn) return;
        const action = btn.dataset.action;
        const address = btn.dataset.address;
        const name = btn.dataset.name || address;
        const id = btn.dataset.id || "";
        if (action === "save-peer") {
          await this.addPeerToSaved({ id, name, address, lastSyncAt: null });
        } else if (action === "sync-peer") {
          await this.syncLanPeer(address);
        }
      });

    // Delegated clicks on saved peers
    document
      .getElementById("sync-saved-peers-list")
      ?.addEventListener("click", async (e) => {
        const btn = e.target.closest("button[data-action]");
        if (!btn) return;
        const action = btn.dataset.action;
        const address = btn.dataset.address;
        if (action === "sync-peer") {
          await this.syncLanPeer(address);
        } else if (action === "remove-peer") {
          await this.removeSavedPeer(address);
        }
      });

    // Delegated clicks on conflict note links in log
    document
      .getElementById("sync-log-list")
      ?.addEventListener("click", (e) => {
        const chip = e.target.closest("[data-conflict-path]");
        if (chip) {
          this.onOpenNote(chip.dataset.conflictPath);
        }
      });
  }

  setBusy(flag) {
    this.busy = flag;
    document.getElementById("rail-btn-sync")?.classList.toggle("syncing", flag);
    document.getElementById("btn-quick-sync")?.classList.toggle("syncing", flag);
    const ids = [
      "btn-sync-all",
      "btn-sync-github-now",
      "btn-sync-manual-peer",
      "btn-discover-lan",
    ];
    for (const id of ids) {
      const el = document.getElementById(id);
      if (el) el.disabled = flag;
    }
  }

  async load() {
    try {
      const [settings, status] = await Promise.all([
        api.getSyncSettings(),
        api.getSyncStatus(),
      ]);
      this.settings = settings;
      this.status = status;
      this.applyToUi();
      return settings;
    } catch (err) {
      showToast("Ошибка загрузки настроек синхронизации", String(err), "error");
      return null;
    }
  }

  async refreshStatus() {
    try {
      this.status = await api.getSyncStatus();
    } catch {
      // ignore transient status errors
    }
  }

  collectFormPayload() {
    const cur = this.settings || {};
    return {
      deviceId: cur.deviceId || "",
      deviceName: document.getElementById("sync-device-name").value.trim(),
      autoSyncEnabled: document.getElementById("sync-auto-enabled").checked,
      autoSyncIntervalMinutes:
        Number(document.getElementById("sync-auto-interval").value) || 15,
      githubEnabled: document.getElementById("sync-gh-enabled").checked,
      githubRepo: document.getElementById("sync-gh-repo").value.trim(),
      githubBranch: document.getElementById("sync-gh-branch").value.trim() || "main",
      githubToken: document.getElementById("sync-gh-token").value.trim(),
      hasGithubToken: Boolean(cur.hasGithubToken),
      clearGithubToken: false,
      githubLastSyncAt: cur.githubLastSyncAt || null,
      lanEnabled: document.getElementById("sync-lan-enabled").checked,
      lanPort: Number(document.getElementById("sync-lan-port").value) || 48731,
      lanSecret: document.getElementById("sync-lan-secret").value.trim(),
      hasLanSecret: Boolean(cur.hasLanSecret),
      clearLanSecret: false,
      lanPeers: Array.isArray(cur.lanPeers) ? cur.lanPeers : [],
      lanLastSyncAt: cur.lanLastSyncAt || null,
    };
  }

  async saveSettings(showFeedback = true) {
    const payload = this.collectFormPayload();
    try {
      this.settings = await api.saveSyncSettings(payload);
      await this.refreshStatus();
      this.applyToUi();
      if (showFeedback) {
        if (this.settings.lanEnabled && !this.settings.hasLanSecret) {
          showToast(
            "Настройки сохранены",
            "Для запуска LAN-сервера укажите общий ключ / PIN (минимум 6 символов)",
            "info",
            4500
          );
        } else {
          showToast("Настройки синхронизации сохранены", "", "success", 2200);
        }
      }
      return true;
    } catch (err) {
      showToast("Ошибка сохранения настроек синхронизации", String(err), "error", 5500);
      return false;
    }
  }

  applyToUi() {
    const s = this.settings;
    if (!s) return;

    document.getElementById("sync-device-name").value = s.deviceName || "";
    document.getElementById("sync-auto-enabled").checked = Boolean(s.autoSyncEnabled);
    document.getElementById("sync-auto-interval").value = s.autoSyncIntervalMinutes || 15;

    // GitHub fields
    document.getElementById("sync-gh-enabled").checked = Boolean(s.githubEnabled);
    document.getElementById("sync-gh-repo").value = s.githubRepo || "";
    document.getElementById("sync-gh-branch").value = s.githubBranch || "main";
    const ghTokenInput = document.getElementById("sync-gh-token");
    ghTokenInput.value = "";
    ghTokenInput.placeholder = s.hasGithubToken
      ? "•••••••• (токен сохранён; введите новый для замены)"
      : "github_pat_... или ghp_...";
    const clearGhBtn = document.getElementById("btn-clear-gh-token");
    if (clearGhBtn) {
      clearGhBtn.style.display = s.hasGithubToken ? "inline-flex" : "none";
    }
    const ghLast = document.getElementById("sync-github-last-time");
    if (ghLast) {
      ghLast.textContent = s.githubLastSyncAt
        ? `Синхр.: ${formatSyncTime(s.githubLastSyncAt)}`
        : "";
    }

    // LAN fields
    document.getElementById("sync-lan-enabled").checked = Boolean(s.lanEnabled);
    document.getElementById("sync-lan-port").value = s.lanPort || 48731;
    const lanSecInput = document.getElementById("sync-lan-secret");
    lanSecInput.type = "password";
    lanSecInput.value = "";
    lanSecInput.placeholder = s.hasLanSecret
      ? "•••••••• (ключ сохранён; введите новый для замены)"
      : "Например: A7F2-9K3M-...";
    const clearLanBtn = document.getElementById("btn-clear-lan-secret");
    if (clearLanBtn) {
      clearLanBtn.style.display = s.hasLanSecret ? "inline-flex" : "none";
    }
    const lanLast = document.getElementById("sync-lan-last-time");
    if (lanLast) {
      lanLast.textContent = s.lanLastSyncAt
        ? `Синхр.: ${formatSyncTime(s.lanLastSyncAt)}`
        : "";
    }

    // Status banner
    const st = this.status;
    document.getElementById("sync-status-device").textContent =
      s.deviceName || st?.deviceName || "—";
    const ips = st?.localIps || [];
    const port = st?.lanPort || s.lanPort || 48731;
    const addrText = ips.length > 0 ? `${ips[0]}:${port}` : `127.0.0.1:${port}`;
    document.getElementById("sync-status-lan-addr").textContent = addrText;

    const badge = document.getElementById("sync-status-lan-badge");
    if (st?.lanServerRunning) {
      badge.textContent = `Активен (:${port})`;
      badge.className = "sync-badge online";
    } else {
      badge.textContent = "Остановлен";
      badge.className = "sync-badge offline";
    }

    const latestTimes = [s.githubLastSyncAt, s.lanLastSyncAt]
      .filter(Boolean)
      .sort();
    document.getElementById("sync-status-last").textContent =
      latestTimes.length > 0
        ? formatSyncTime(latestTimes[latestTimes.length - 1])
        : "Ещё не выполнялась";

    this.renderSavedPeers();
    this.renderDiscoveredPeers();
    this.renderLogs();
  }

  renderSavedPeers() {
    const container = document.getElementById("sync-saved-peers-list");
    if (!container) return;
    const peers = this.settings?.lanPeers || [];
    if (peers.length === 0) {
      container.innerHTML = `<div class="peer-empty">Нет сохранённых локальных устройств</div>`;
      return;
    }
    container.innerHTML = peers
      .map(
        (p) => `
      <div class="peer-row">
        <div class="peer-info">
          <div class="peer-name">${escapeHtml(p.name)}</div>
          <div class="peer-meta">
            <code>${escapeHtml(p.address)}</code>
            ${p.lastSyncAt ? ` · <span>${escapeHtml(formatSyncTime(p.lastSyncAt))}</span>` : ""}
          </div>
        </div>
        <div class="peer-actions">
          <button class="btn btn-primary btn-sm" data-action="sync-peer" data-address="${escapeHtml(p.address)}">Синхр.</button>
          <button class="btn btn-danger btn-sm" data-action="remove-peer" data-address="${escapeHtml(p.address)}">Удалить</button>
        </div>
      </div>`
      )
      .join("");
  }

  renderDiscoveredPeers() {
    const section = document.getElementById("sync-discovered-section");
    const container = document.getElementById("sync-discovered-list");
    if (!section || !container) return;
    if (!this.discovered.length) {
      section.style.display = "none";
      return;
    }
    section.style.display = "block";
    const savedSet = new Set((this.settings?.lanPeers || []).map((p) => p.address));
    container.innerHTML = this.discovered
      .map(
        (p) => `
      <div class="peer-row">
        <div class="peer-info">
          <div class="peer-name">${escapeHtml(p.deviceName)}</div>
          <div class="peer-meta"><code>${escapeHtml(p.address)}</code></div>
        </div>
        <div class="peer-actions">
          <button class="btn btn-primary btn-sm" data-action="sync-peer" data-address="${escapeHtml(p.address)}">Синхр.</button>
          ${
            savedSet.has(p.address)
              ? `<span class="sync-badge online">Сохранено</span>`
              : `<button class="btn btn-secondary btn-sm" data-action="save-peer" data-id="${escapeHtml(p.deviceId)}" data-name="${escapeHtml(p.deviceName)}" data-address="${escapeHtml(p.address)}">+ Сохранить</button>`
          }
        </div>
      </div>`
      )
      .join("");
  }

  renderLogs() {
    const container = document.getElementById("sync-log-list");
    if (!container) return;
    if (!this.logs.length) {
      container.innerHTML = `<div class="peer-empty">Синхронизация ещё не запускалась в этой сессии</div>`;
      return;
    }
    container.innerHTML = this.logs
      .map((entry) => {
        const conflictsHtml =
          entry.conflictFiles && entry.conflictFiles.length > 0
            ? `<div class="sync-conflict-row">Конфликтные копии: ${entry.conflictFiles
                .map(
                  (path) =>
                    `<button class="backlink-chip" data-conflict-path="${escapeHtml(path)}">${escapeHtml(path)}</button>`
                )
                .join(" ")}</div>`
            : "";
        return `
          <div class="sync-log-item ${entry.isError ? "error" : ""}">
            <div class="sync-log-head">
              <strong>${escapeHtml(entry.label)}</strong>
              <span>${escapeHtml(formatSyncTime(entry.time))}</span>
            </div>
            <div class="sync-log-msg">${escapeHtml(entry.message)}</div>
            ${conflictsHtml}
          </div>`;
      })
      .join("");
  }

  pushLog({ label, message, time, conflictFiles = [], isError = false }) {
    this.logs.unshift({
      label,
      message,
      time: time || new Date().toISOString(),
      conflictFiles,
      isError,
    });
    if (this.logs.length > 20) this.logs.length = 20;
    this.renderLogs();
  }

  async onSyncCompleted(report) {
    if (!report) return;
    this.pushLog({
      label: report.targetLabel || "Синхронизация",
      message: report.message || "Готово",
      time: report.syncedAt,
      conflictFiles: report.conflictFiles || [],
    });
    if (this.settings) {
      await this.load();
    }
  }

  async testGithub() {
    const repo = document.getElementById("sync-gh-repo").value.trim();
    const branch = document.getElementById("sync-gh-branch").value.trim() || "main";
    const token = document.getElementById("sync-gh-token").value.trim();
    try {
      const msg = await api.testGithubSync(repo, branch, token);
      showToast("GitHub", msg, "success", 4500);
    } catch (err) {
      showToast("Ошибка GitHub", String(err), "error", 6000);
    }
  }

  async syncGithubNow() {
    if (this.busy) return;
    this.setBusy(true);
    try {
      await this.onBeforeSync();
      if (this.settings) {
        const ok = await this.saveSettings(false);
        if (!ok) return;
      }
      const report = await api.syncGithubNow();
      showToast(report.targetLabel, report.message, "success", 4500);
    } catch (err) {
      this.pushLog({
        label: "GitHub",
        message: String(err),
        isError: true,
      });
      showToast("Ошибка синхронизации с GitHub", String(err), "error", 6500);
    } finally {
      this.setBusy(false);
    }
  }

  async discoverLanPeers() {
    if (this.busy) return;
    this.setBusy(true);
    try {
      const peers = await api.discoverLanPeers();
      this.discovered = peers || [];
      this.renderDiscoveredPeers();
      if (this.discovered.length === 0) {
        showToast(
          "Поиск в LAN",
          "Устройства не найдены. Убедитесь, что на втором ПК включён LAN-сервер в той же сети, или введите IP:порт вручную.",
          "info",
          5000
        );
      } else {
        showToast(
          "Поиск в LAN",
          `Найдено устройств: ${this.discovered.length}`,
          "success",
          3000
        );
      }
    } catch (err) {
      showToast("Ошибка поиска в LAN", String(err), "error", 5000);
    } finally {
      this.setBusy(false);
    }
  }

  async pingManualPeer() {
    const address = document.getElementById("sync-manual-addr").value.trim();
    const secret = document.getElementById("sync-lan-secret").value.trim();
    if (!address) {
      showToast("Укажите адрес", "Например: 192.168.1.42:48731", "error");
      return;
    }
    try {
      const info = await api.pingLanPeer(address, secret);
      const nameInput = document.getElementById("sync-manual-name");
      if (nameInput && !nameInput.value.trim() && info.deviceName) {
        nameInput.value = info.deviceName;
      }
      showToast(
        "Подключение успешно",
        `Устройство: ${info.deviceName} (${address})`,
        "success",
        4000
      );
    } catch (err) {
      showToast("Ошибка подключения по LAN", String(err), "error", 5500);
    }
  }

  async addManualPeer() {
    const address = document.getElementById("sync-manual-addr").value.trim();
    const name = document.getElementById("sync-manual-name").value.trim() || address;
    if (!address) {
      showToast("Укажите адрес", "Например: 192.168.1.42:48731", "error");
      return;
    }
    await this.addPeerToSaved({ id: "", name, address, lastSyncAt: null });
    document.getElementById("sync-manual-addr").value = "";
    document.getElementById("sync-manual-name").value = "";
  }

  async addPeerToSaved(peer) {
    if (!this.settings) await this.load();
    const payload = this.collectFormPayload();
    const peers = [...(payload.lanPeers || [])];
    const existsIdx = peers.findIndex((p) => p.address === peer.address);
    if (existsIdx >= 0) {
      peers[existsIdx] = { ...peers[existsIdx], name: peer.name };
    } else {
      peers.push(peer);
    }
    payload.lanPeers = peers;
    try {
      this.settings = await api.saveSyncSettings(payload);
      await this.refreshStatus();
      this.applyToUi();
      showToast("Устройство сохранено", `${peer.name} (${peer.address})`, "success", 2500);
    } catch (err) {
      showToast("Ошибка сохранения устройства", String(err), "error", 5000);
    }
  }

  async removeSavedPeer(address) {
    if (!this.settings) return;
    const payload = this.collectFormPayload();
    payload.lanPeers = (payload.lanPeers || []).filter((p) => p.address !== address);
    try {
      this.settings = await api.saveSyncSettings(payload);
      await this.refreshStatus();
      this.applyToUi();
      showToast("Устройство удалено", address, "info", 2200);
    } catch (err) {
      showToast("Ошибка удаления устройства", String(err), "error");
    }
  }

  async syncManualPeer() {
    const address = document.getElementById("sync-manual-addr").value.trim();
    if (!address) {
      showToast("Укажите адрес", "Например: 192.168.1.42:48731", "error");
      return;
    }
    await this.syncLanPeer(address);
  }

  async syncLanPeer(address) {
    if (this.busy) return;
    this.setBusy(true);
    try {
      await this.onBeforeSync();
      if (this.settings) {
        const ok = await this.saveSettings(false);
        if (!ok) return;
      }
      const report = await api.syncLanPeerNow(address);
      showToast(report.targetLabel, report.message, "success", 4500);
    } catch (err) {
      this.pushLog({
        label: `LAN (${address})`,
        message: String(err),
        isError: true,
      });
      showToast("Ошибка LAN-синхронизации", String(err), "error", 6500);
    } finally {
      this.setBusy(false);
    }
  }

  async syncAll() {
    if (this.busy) return;
    this.setBusy(true);
    try {
      await this.onBeforeSync();
      // Only auto-save form if user has loaded the sync tab
      if (this.settings && document.getElementById("view-sync")?.classList.contains("active")) {
        const ok = await this.saveSettings(false);
        if (!ok) return;
      }
      const reports = await api.syncAllNow();
      if (reports.length === 1) {
        showToast(reports[0].targetLabel, reports[0].message, "success", 4500);
      } else if (reports.length > 1) {
        showToast(
          "Синхронизация завершена",
          reports.map((r) => `${r.targetLabel}: ${r.message}`).join(" | "),
          "success",
          5500
        );
      }
    } catch (err) {
      this.pushLog({
        label: "Синхронизация",
        message: String(err),
        isError: true,
      });
      showToast("Ошибка синхронизации", String(err), "error", 6500);
    } finally {
      this.setBusy(false);
    }
  }
}
