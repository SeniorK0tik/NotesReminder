import { api } from "./api.js";
import { applyFontSize, applyTheme, setThemeSelectHandler } from "./themes.js";
import { showToast } from "./ui-utils.js";

export class SettingsController {
  constructor({ onVaultPathChanged }) {
    this.onVaultPathChanged = onVaultPathChanged || (() => {});
    this.settings = null;
    this.bindEvents();
  }

  bindEvents() {
    setThemeSelectHandler(async (themeId) => {
      const valid = applyTheme(themeId);
      if (this.settings) {
        this.settings.theme = valid;
        try {
          this.settings = await api.saveSettings(this.settings);
          showToast("Тема изменена", valid, "success", 1800);
        } catch (err) {
          showToast("Ошибка сохранения темы", String(err), "error");
        }
      }
    });

    document.getElementById("set-font-size").addEventListener("input", (e) => {
      applyFontSize(e.target.value);
    });

    document.getElementById("btn-save-settings").addEventListener("click", () => this.save());

    document.getElementById("btn-test-telegram").addEventListener("click", async () => {
      const token = document.getElementById("set-tg-token").value.trim();
      const chatId = document.getElementById("set-tg-chat").value.trim();
      try {
        const msg = await api.testTelegram(token, chatId);
        showToast("Telegram", msg, "success", 4500);
      } catch (err) {
        showToast("Ошибка Telegram", String(err), "error", 5500);
      }
    });

    document.getElementById("btn-clear-tg-token")?.addEventListener("click", async () => {
      if (!this.settings) return;
      try {
        this.settings = await api.saveSettings({
          ...this.settings,
          telegramBotToken: "",
          clearTelegramBotToken: true,
        });
        this.applyToUi(this.settings);
        showToast("Telegram", "Сохранённый Bot Token удалён", "info");
      } catch (err) {
        showToast("Ошибка сброса токена", String(err), "error");
      }
    });

    document.getElementById("btn-test-pc-notify").addEventListener("click", async () => {
      try {
        const msg = await api.testPcNotification();
        showToast("Уведомление ПК", msg, "success");
      } catch (err) {
        showToast("Ошибка уведомления ПК", String(err), "error");
      }
    });
  }

  async load() {
    try {
      this.settings = await api.getSettings();
      this.applyToUi(this.settings);
      return this.settings;
    } catch (err) {
      showToast("Ошибка загрузки настроек", String(err), "error");
      return null;
    }
  }

  applyToUi(s) {
    applyTheme(s.theme);
    applyFontSize(s.fontSize);
    document.getElementById("set-font-size").value = s.fontSize;
    document.getElementById("set-vault-path").value = s.vaultPath;
    document.getElementById("set-tg-enabled").checked = s.telegramEnabled;
    const tokenInput = document.getElementById("set-tg-token");
    tokenInput.value = "";
    tokenInput.placeholder = s.hasTelegramBotToken
      ? "•••••••• (токен сохранён; введите новый для замены)"
      : "123456789:ABCdef...";
    const clearBtn = document.getElementById("btn-clear-tg-token");
    if (clearBtn) {
      clearBtn.style.display = s.hasTelegramBotToken ? "inline-flex" : "none";
    }
    document.getElementById("set-tg-chat").value = s.telegramChatId;
    document.getElementById("set-pc-notify").checked = s.pcNotificationsEnabled;
    document.getElementById("set-tray").checked = s.minimizeToTray;
  }

  async save() {
    const prevVault = this.settings?.vaultPath;
    const next = {
      vaultPath: document.getElementById("set-vault-path").value.trim() || prevVault || "",
      theme: document.documentElement.dataset.theme || "obsidian",
      telegramBotToken: document.getElementById("set-tg-token").value.trim(),
      hasTelegramBotToken: Boolean(this.settings?.hasTelegramBotToken),
      clearTelegramBotToken: false,
      telegramChatId: document.getElementById("set-tg-chat").value.trim(),
      telegramEnabled: document.getElementById("set-tg-enabled").checked,
      pcNotificationsEnabled: document.getElementById("set-pc-notify").checked,
      minimizeToTray: document.getElementById("set-tray").checked,
      editorMode: this.settings?.editorMode || "split",
      fontSize: Number(document.getElementById("set-font-size").value) || 15,
    };

    try {
      this.settings = await api.saveSettings(next);
      this.applyToUi(this.settings);
      showToast("Настройки сохранены", "", "success");
      if (prevVault !== this.settings.vaultPath) {
        this.onVaultPathChanged();
      }
    } catch (err) {
      showToast("Ошибка сохранения настроек", String(err), "error");
    }
  }
}
