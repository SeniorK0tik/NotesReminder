import { listen } from "./api.js";
import { CalendarController } from "./calendar.js";
import { NotesController } from "./notes.js";
import { SettingsController } from "./settings.js";
import { SyncController } from "./sync.js";
import { TasksController } from "./tasks.js";
import { closeAllModals, closeModal, initPromptModal, showToast } from "./ui-utils.js";

let activeView = "notes";

function switchView(viewId) {
  activeView = viewId;
  document.querySelectorAll(".view-panel").forEach((panel) => {
    panel.classList.toggle("active", panel.id === `view-${viewId}`);
  });
  document.querySelectorAll(".rail-btn[data-nav]").forEach((btn) => {
    btn.classList.toggle("active", btn.dataset.nav === viewId);
  });
}

async function bootstrap() {
  initPromptModal();

  let notesCtrl;
  let calendarCtrl;
  let tasksCtrl;
  let settingsCtrl;
  let syncCtrl;

  const openNoteFromAnywhere = async (relPath) => {
    switchView("notes");
    await notesCtrl.openNote(relPath);
  };

  notesCtrl = new NotesController({
    onVaultChanged: () => {},
  });

  calendarCtrl = new CalendarController({
    onOpenNote: openNoteFromAnywhere,
  });

  tasksCtrl = new TasksController({
    onTasksChanged: () => calendarCtrl.refresh(),
    onOpenNote: openNoteFromAnywhere,
  });

  settingsCtrl = new SettingsController({
    onVaultPathChanged: () => notesCtrl.refreshVault(),
  });

  syncCtrl = new SyncController({
    onOpenNote: openNoteFromAnywhere,
    onBeforeSync: () => notesCtrl.flushPendingSave(),
  });

  // Rail navigation
  document.querySelectorAll(".rail-btn[data-nav]").forEach((btn) => {
    btn.addEventListener("click", () => {
      const target = btn.dataset.nav;
      switchView(target);
      if (target === "calendar") calendarCtrl.refresh();
      if (target === "tasks") tasksCtrl.refresh();
      if (target === "sync") syncCtrl.load();
    });
  });

  // Quick sync button in Notes sidebar
  document.getElementById("btn-quick-sync")?.addEventListener("click", () => {
    syncCtrl.syncAll();
  });

  // Quick Search button
  document.getElementById("btn-quick-search").addEventListener("click", () => {
    notesCtrl.openQuickSearch();
  });

  // Quick Theme Popover
  const themePop = document.getElementById("theme-popover");
  document.getElementById("btn-theme-quick").addEventListener("click", (e) => {
    e.stopPropagation();
    themePop.classList.toggle("open");
  });
  document.addEventListener("click", (e) => {
    if (!e.target.closest("#theme-popover") && !e.target.closest("#btn-theme-quick")) {
      themePop.classList.remove("open");
    }
  });

  // Modal close buttons & backdrop clicks
  document.querySelectorAll("[data-close-modal]").forEach((btn) => {
    btn.addEventListener("click", () => closeModal(btn.dataset.closeModal));
  });
  document.querySelectorAll(".modal-backdrop").forEach((backdrop) => {
    backdrop.addEventListener("click", (e) => {
      if (e.target === backdrop) backdrop.classList.remove("open");
    });
  });

  // Global keyboard shortcuts
  document.addEventListener("keydown", (e) => {
    if (e.key === "Escape") {
      closeAllModals();
      themePop.classList.remove("open");
      return;
    }

    if (e.ctrlKey || e.metaKey) {
      const key = e.key.toLowerCase();
      if (key === "k") {
        e.preventDefault();
        notesCtrl.openQuickSearch();
      } else if (key === "s" && activeView === "notes") {
        e.preventDefault();
        notesCtrl.saveCurrentNote(false);
      } else if (key === "n" && activeView === "notes") {
        e.preventDefault();
        notesCtrl.promptCreateNote("");
      } else if (key === "1") {
        e.preventDefault();
        switchView("notes");
      } else if (key === "2") {
        e.preventDefault();
        switchView("calendar");
        calendarCtrl.refresh();
      } else if (key === "3") {
        e.preventDefault();
        switchView("tasks");
        tasksCtrl.refresh();
      } else if (key === "4") {
        e.preventDefault();
        switchView("sync");
        syncCtrl.load();
      }
    }
  });

  // Listen to Rust backend events (scheduler reminders & tray actions)
  await listen("reminder-triggered", (event) => {
    const p = event.payload || {};
    const suffix = p.telegramSent ? " (отправлено в Telegram)" : "";
    showToast(p.title || "Напоминание", `${p.body || ""}${suffix}`, "info", 7000);
    calendarCtrl.refresh();
    tasksCtrl.refresh();
  });

  await listen("tray-action", (event) => {
    if (event.payload === "new_note") {
      switchView("notes");
      notesCtrl.promptCreateNote("");
    } else if (event.payload === "new_task") {
      switchView("tasks");
      tasksCtrl.openTaskModal(null);
    }
  });

  await listen("sync-completed", async (event) => {
    const report = event.payload || {};
    await syncCtrl.onSyncCompleted(report);
    await notesCtrl.reloadAfterSync();
    await Promise.all([calendarCtrl.refresh(), tasksCtrl.refresh()]);
    if (report.targetLabel && report.targetLabel.startsWith("LAN ←")) {
      showToast(report.targetLabel, report.message || "Данные обновлены", "info", 4500);
    } else if (report.targetLabel === "Автосинхронизация") {
      showToast("Автосинхронизация", report.message || "Данные обновлены", "info", 4000);
    }
    if (report.conflictFiles && report.conflictFiles.length > 0) {
      showToast(
        "Обнаружен конфликт заметок",
        `Сохранены копии: ${report.conflictFiles.join(", ")}`,
        "info",
        7000
      );
    }
  });

  // Initial data load
  const settings = await settingsCtrl.load();
  await notesCtrl.init(settings?.editorMode || "split");
  await Promise.all([calendarCtrl.refresh(), tasksCtrl.refresh(), syncCtrl.load()]);
}

document.addEventListener("DOMContentLoaded", bootstrap);
