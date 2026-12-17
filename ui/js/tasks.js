import { api } from "./api.js";
import { askConfirm, closeModal, escapeHtml, formatDateShort, openModal, showToast, todayIso } from "./ui-utils.js";

const COLUMNS = [
  { id: "todo", label: "К выполнению", color: "var(--info)" },
  { id: "in_progress", label: "В работе", color: "var(--warning)" },
  { id: "done", label: "Готово", color: "var(--success)" },
];

export class TasksController {
  constructor({ onTasksChanged, onOpenNote }) {
    this.onTasksChanged = onTasksChanged || (() => {});
    this.onOpenNote = onOpenNote || (() => {});
    this.tasks = [];
    this.viewMode = "list"; // "list" | "kanban"
    this.search = "";
    this.priorityFilter = "all";
    this.statusFilter = "all";
    this.draggedTaskId = null;

    this.bindEvents();
  }

  bindEvents() {
    document.getElementById("btn-new-task").addEventListener("click", () => this.openTaskModal(null));

    document.querySelectorAll("#tasks-view-switch button").forEach((btn) => {
      btn.addEventListener("click", () => {
        this.viewMode = btn.dataset.tview;
        document.querySelectorAll("#tasks-view-switch button").forEach((b) => {
          b.classList.toggle("active", b.dataset.tview === this.viewMode);
        });
        this.render();
      });
    });

    document.getElementById("tasks-search").addEventListener("input", (e) => {
      this.search = e.target.value.trim().toLowerCase();
      this.render();
    });

    document.getElementById("tasks-priority-filter").addEventListener("change", (e) => {
      this.priorityFilter = e.target.value;
      this.render();
    });

    document.getElementById("tasks-status-filter").addEventListener("change", (e) => {
      this.statusFilter = e.target.value;
      this.render();
    });

    document.getElementById("form-task").addEventListener("submit", async (e) => {
      e.preventDefault();
      await this.submitTaskForm();
    });
  }

  async refresh() {
    try {
      this.tasks = await api.listTasks();
      this.render();
    } catch (err) {
      showToast("Ошибка загрузки задач", String(err), "error");
    }
  }

  async populateNoteOptions(selectedNote = "") {
    const select = document.getElementById("task-note");
    try {
      const notes = await api.listAllNotes();
      select.innerHTML =
        `<option value="">— Нет —</option>` +
        notes.map((n) => `<option value="${escapeHtml(n)}">${escapeHtml(n)}</option>`).join("");
      select.value = selectedNote || "";
    } catch {
      select.innerHTML = `<option value="">— Нет —</option>`;
    }
  }

  async openTaskModal(task = null, presetStatus = "todo") {
    document.getElementById("modal-task-title").textContent = task ? "Редактировать задачу" : "Новая задача";
    document.getElementById("task-id").value = task?.id || "";
    document.getElementById("task-title").value = task?.title || "";
    document.getElementById("task-desc").value = task?.description || "";
    document.getElementById("task-status").value = task?.status || presetStatus;
    document.getElementById("task-priority").value = task?.priority || "medium";
    document.getElementById("task-due").value = task?.dueDate || "";
    document.getElementById("task-reminder").value = task?.reminderAt || "";
    document.getElementById("task-tags").value = (task?.tags || []).join(", ");
    document.getElementById("task-notify-pc").checked = task ? task.notifyPc : true;
    document.getElementById("task-notify-tg").checked = task ? task.notifyTelegram : false;
    await this.populateNoteOptions(task?.linkedNote || "");
    openModal("modal-task");
    setTimeout(() => document.getElementById("task-title").focus(), 30);
  }

  async submitTaskForm() {
    const id = document.getElementById("task-id").value.trim() || null;
    const tags = document
      .getElementById("task-tags")
      .value.split(",")
      .map((s) => s.trim().replace(/^#/, ""))
      .filter(Boolean);

    const input = {
      id,
      title: document.getElementById("task-title").value.trim(),
      description: document.getElementById("task-desc").value.trim(),
      status: document.getElementById("task-status").value,
      priority: document.getElementById("task-priority").value,
      dueDate: document.getElementById("task-due").value.trim() || null,
      reminderAt: document.getElementById("task-reminder").value.trim() || null,
      notifyPc: document.getElementById("task-notify-pc").checked,
      notifyTelegram: document.getElementById("task-notify-tg").checked,
      tags,
      linkedNote: document.getElementById("task-note").value.trim() || null,
      position: null,
    };

    try {
      await api.upsertTask(input);
      closeModal("modal-task");
      await this.refresh();
      this.onTasksChanged();
      showToast(id ? "Задача обновлена" : "Задача создана", input.title, "success");
    } catch (err) {
      showToast("Ошибка сохранения задачи", String(err), "error");
    }
  }

  getFilteredTasks() {
    return this.tasks.filter((t) => {
      if (this.priorityFilter !== "all" && t.priority !== this.priorityFilter) return false;
      if (this.viewMode === "list" && this.statusFilter !== "all" && t.status !== this.statusFilter) return false;
      if (this.search) {
        const hay = `${t.title} ${t.description} ${(t.tags || []).join(" ")}`.toLowerCase();
        if (!hay.includes(this.search)) return false;
      }
      return true;
    });
  }

  render() {
    // Stats
    const total = this.tasks.length;
    const inProg = this.tasks.filter((t) => t.status === "in_progress").length;
    const done = this.tasks.filter((t) => t.status === "done").length;
    document.getElementById("tasks-stats").innerHTML = `
      <span class="stat-chip">Всего: ${total}</span>
      <span class="stat-chip" style="color:var(--warning);">В работе: ${inProg}</span>
      <span class="stat-chip" style="color:var(--success);">Готово: ${done}</span>
    `;

    const listEl = document.getElementById("tasks-list-container");
    const kanbanEl = document.getElementById("tasks-kanban-container");
    const statusFilterEl = document.getElementById("tasks-status-filter");

    if (this.viewMode === "list") {
      listEl.style.display = "flex";
      kanbanEl.style.display = "none";
      statusFilterEl.style.display = "inline-block";
      this.renderList(listEl);
    } else {
      listEl.style.display = "none";
      kanbanEl.style.display = "grid";
      statusFilterEl.style.display = "none";
      this.renderKanban(kanbanEl);
    }
  }

  renderList(container) {
    const items = this.getFilteredTasks();
    if (!items.length) {
      container.innerHTML = `
        <div class="empty-state">
          <p>Задач пока нет</p>
          <button class="btn btn-primary" id="btn-empty-new-task">+ Создать первую задачу</button>
        </div>`;
      container.querySelector("#btn-empty-new-task")?.addEventListener("click", () => this.openTaskModal(null));
      return;
    }

    const today = todayIso();
    container.innerHTML = items
      .map((t) => {
        const isDone = t.status === "done";
        const isOverdue = t.dueDate && t.dueDate < today && !isDone;
        const safeId = escapeHtml(t.id);
        return `
          <div class="task-row ${isDone ? "done" : ""}">
            <button type="button" class="task-check ${isDone ? "checked" : ""}" data-toggle-done="${safeId}" title="Отметить выполненной">
              ${isDone ? "✓" : ""}
            </button>
            <div class="task-main">
              <div class="task-title-line">
                <span class="task-title">${escapeHtml(t.title)}</span>
                <span class="priority-badge priority-${escapeHtml(t.priority)}">${escapeHtml(this.priorityLabel(t.priority))}</span>
                <span class="meta-badge">${escapeHtml(this.statusLabel(t.status))}</span>
                ${t.dueDate ? `<span class="due-badge ${isOverdue ? "overdue" : ""}">📅 ${escapeHtml(formatDateShort(t.dueDate))}</span>` : ""}
                ${t.reminderAt ? `<span class="meta-badge">⏰ ${escapeHtml(t.reminderAt.replace("T", " "))}</span>` : ""}
                ${t.notifyTelegram ? `<span class="meta-badge tg">✈ TG</span>` : ""}
                ${(t.tags || []).map((tag) => `<span class="tag-pill">#${escapeHtml(tag)}</span>`).join("")}
                ${t.linkedNote ? `<button type="button" class="meta-badge" data-jump-note="${escapeHtml(t.linkedNote)}" style="cursor:pointer;color:var(--accent);">📝 ${escapeHtml(t.linkedNote)}</button>` : ""}
              </div>
              ${t.description ? `<div class="task-desc">${escapeHtml(t.description)}</div>` : ""}
            </div>
            <div style="display:flex;gap:4px;">
              <button type="button" class="icon-btn" data-task-tg="${safeId}" title="Отправить в Telegram">✈</button>
              <button type="button" class="icon-btn" data-task-edit="${safeId}" title="Редактировать">✎</button>
              <button type="button" class="icon-btn" data-task-del="${safeId}" title="Удалить" style="color:var(--danger);">×</button>
            </div>
          </div>`;
      })
      .join("");

    this.bindTaskItemActions(container);
  }

  renderKanban(container) {
    const items = this.getFilteredTasks();
    const today = todayIso();

    container.innerHTML = COLUMNS.map((col) => {
      const colTasks = items.filter((t) => t.status === col.id);
      return `
        <div class="kanban-col" data-kanban-col="${col.id}">
          <div class="kanban-col-header">
            <div class="kanban-col-title">
              <span class="col-dot" style="background:${col.color};"></span>
              <span>${col.label}</span>
              <span class="kanban-col-count">${colTasks.length}</span>
            </div>
            <button type="button" class="icon-btn" data-add-col="${col.id}" title="Добавить задачу">+</button>
          </div>
          <div class="kanban-cards">
            ${colTasks
              .map((t) => {
                const isOverdue = t.dueDate && t.dueDate < today && t.status !== "done";
                const safeId = escapeHtml(t.id);
                return `
                  <div class="kanban-card" draggable="true" data-task-id="${safeId}">
                    <div style="display:flex;justify-content:space-between;gap:6px;align-items:flex-start;">
                      <span class="task-title" style="font-size:13.5px;">${escapeHtml(t.title)}</span>
                      <span class="priority-badge priority-${escapeHtml(t.priority)}">${escapeHtml(this.priorityLabel(t.priority))}</span>
                    </div>
                    ${t.description ? `<div style="font-size:12px;color:var(--text-secondary);">${escapeHtml(t.description)}</div>` : ""}
                    <div style="display:flex;flex-wrap:wrap;gap:5px;">
                      ${t.dueDate ? `<span class="due-badge ${isOverdue ? "overdue" : ""}">📅 ${escapeHtml(formatDateShort(t.dueDate))}</span>` : ""}
                      ${t.reminderAt ? `<span class="meta-badge">⏰ ${escapeHtml(t.reminderAt.replace("T", " "))}</span>` : ""}
                      ${t.notifyTelegram ? `<span class="meta-badge tg">✈ TG</span>` : ""}
                      ${t.linkedNote ? `<button type="button" class="meta-badge" data-jump-note="${escapeHtml(t.linkedNote)}" style="cursor:pointer;color:var(--accent);">📝 ${escapeHtml(t.linkedNote)}</button>` : ""}
                    </div>
                    <div class="kanban-card-footer">
                      <div style="display:flex;gap:4px;flex-wrap:wrap;">
                        ${(t.tags || []).map((tag) => `<span class="tag-pill">#${escapeHtml(tag)}</span>`).join("")}
                      </div>
                      <div style="display:flex;gap:2px;">
                        <button type="button" class="icon-btn" data-task-tg="${safeId}" title="Отправить в Telegram">✈</button>
                        <button type="button" class="icon-btn" data-task-edit="${safeId}" title="Редактировать">✎</button>
                        <button type="button" class="icon-btn" data-task-del="${safeId}" title="Удалить" style="color:var(--danger);">×</button>
                      </div>
                    </div>
                  </div>`;
              })
              .join("")}
          </div>
        </div>`;
    }).join("");

    this.bindTaskItemActions(container);
    this.bindKanbanDragAndDrop(container);
  }

  bindTaskItemActions(container) {
    container.querySelectorAll("[data-toggle-done]").forEach((btn) => {
      btn.addEventListener("click", async () => {
        const task = this.tasks.find((t) => t.id === btn.dataset.toggleDone);
        if (!task) return;
        const nextStatus = task.status === "done" ? "todo" : "done";
        try {
          await api.moveTask(task.id, nextStatus, task.position);
          await this.refresh();
          this.onTasksChanged();
        } catch (err) {
          showToast("Ошибка обновления статуса", String(err), "error");
        }
      });
    });

    container.querySelectorAll("[data-add-col]").forEach((btn) => {
      btn.addEventListener("click", () => this.openTaskModal(null, btn.dataset.addCol));
    });

    container.querySelectorAll("[data-task-edit]").forEach((btn) => {
      btn.addEventListener("click", () => {
        const task = this.tasks.find((t) => t.id === btn.dataset.taskEdit);
        if (task) this.openTaskModal(task);
      });
    });

    container.querySelectorAll("[data-task-tg]").forEach((btn) => {
      btn.addEventListener("click", async () => {
        try {
          const msg = await api.sendTaskToTelegram(btn.dataset.taskTg);
          showToast("Telegram", msg, "success");
        } catch (err) {
          showToast("Ошибка Telegram", String(err), "error", 5000);
        }
      });
    });

    container.querySelectorAll("[data-task-del]").forEach((btn) => {
      btn.addEventListener("click", async () => {
        if (!(await askConfirm("Удалить эту задачу?"))) return;
        try {
          await api.deleteTask(btn.dataset.taskDel);
          await this.refresh();
          this.onTasksChanged();
          showToast("Задача удалена", "", "info");
        } catch (err) {
          showToast("Ошибка удаления", String(err), "error");
        }
      });
    });

    container.querySelectorAll("[data-jump-note]").forEach((btn) => {
      btn.addEventListener("click", () => this.onOpenNote(btn.dataset.jumpNote));
    });
  }

  bindKanbanDragAndDrop(container) {
    container.querySelectorAll(".kanban-card").forEach((card) => {
      card.addEventListener("dragstart", (e) => {
        this.draggedTaskId = card.dataset.taskId;
        card.classList.add("dragging");
        e.dataTransfer.effectAllowed = "move";
        e.dataTransfer.setData("text/plain", this.draggedTaskId);
      });
      card.addEventListener("dragend", () => {
        card.classList.remove("dragging");
        this.draggedTaskId = null;
        container.querySelectorAll(".kanban-col").forEach((c) => c.classList.remove("drag-over"));
      });
    });

    container.querySelectorAll(".kanban-col").forEach((col) => {
      col.addEventListener("dragover", (e) => {
        e.preventDefault();
        col.classList.add("drag-over");
      });
      col.addEventListener("dragleave", () => {
        col.classList.remove("drag-over");
      });
      col.addEventListener("drop", async (e) => {
        e.preventDefault();
        col.classList.remove("drag-over");
        const taskId = this.draggedTaskId || e.dataTransfer.getData("text/plain");
        const newStatus = col.dataset.kanbanCol;
        if (!taskId || !newStatus) return;
        const count = this.tasks.filter((t) => t.status === newStatus).length;
        try {
          await api.moveTask(taskId, newStatus, count);
          await this.refresh();
          this.onTasksChanged();
        } catch (err) {
          showToast("Ошибка перемещения", String(err), "error");
        }
      });
    });
  }

  priorityLabel(p) {
    const map = { urgent: "Срочный", high: "Высокий", medium: "Средний", low: "Низкий" };
    return Object.hasOwn(map, p) ? map[p] : String(p ?? "");
  }

  statusLabel(s) {
    const map = { todo: "К выполнению", in_progress: "В работе", done: "Готово" };
    return Object.hasOwn(map, s) ? map[s] : String(s ?? "");
  }
}
