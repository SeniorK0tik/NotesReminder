import { api } from "./api.js";
import { askConfirm, closeModal, escapeHtml, formatDateRu, formatDateShort, openModal, sanitizeHexColor, showToast, todayIso } from "./ui-utils.js";

const EVENT_COLORS = ["#a882ff", "#60a5fa", "#4ade80", "#fbbf24", "#f87171", "#f472b6", "#2dd4bf"];

export class CalendarController {
  constructor({ onOpenNote }) {
    this.onOpenNote = onOpenNote || (() => {});
    const now = new Date();
    this.viewYear = now.getFullYear();
    this.viewMonth = now.getMonth(); // 0-indexed
    this.selectedDate = todayIso();
    this.events = [];
    this.tasks = [];

    this.initColorPicker();
    this.bindEvents();
  }

  initColorPicker() {
    const row = document.getElementById("event-colors");
    row.innerHTML = EVENT_COLORS.map(
      (c, idx) =>
        `<button type="button" class="color-dot-btn ${idx === 0 ? "active" : ""}" data-ev-color="${c}" style="background:${c};"></button>`
    ).join("");
    row.querySelectorAll("[data-ev-color]").forEach((btn) => {
      btn.addEventListener("click", () => {
        this.selectEventColor(btn.dataset.evColor);
      });
    });
  }

  selectEventColor(color) {
    document.getElementById("event-color").value = color;
    document.querySelectorAll("#event-colors .color-dot-btn").forEach((b) => {
      b.classList.toggle("active", b.dataset.evColor === color);
    });
  }

  bindEvents() {
    document.getElementById("cal-prev").addEventListener("click", () => {
      this.viewMonth--;
      if (this.viewMonth < 0) {
        this.viewMonth = 11;
        this.viewYear--;
      }
      this.render();
    });

    document.getElementById("cal-next").addEventListener("click", () => {
      this.viewMonth++;
      if (this.viewMonth > 11) {
        this.viewMonth = 0;
        this.viewYear++;
      }
      this.render();
    });

    document.getElementById("cal-today").addEventListener("click", () => {
      const now = new Date();
      this.viewYear = now.getFullYear();
      this.viewMonth = now.getMonth();
      this.selectedDate = todayIso();
      this.render();
    });

    document.getElementById("btn-new-event").addEventListener("click", () => this.openEventModal(null));
    document.getElementById("btn-agenda-add-event").addEventListener("click", () => this.openEventModal(null));

    document.getElementById("form-event").addEventListener("submit", async (e) => {
      e.preventDefault();
      await this.submitEventForm();
    });
  }

  async refresh() {
    try {
      const [events, tasks] = await Promise.all([api.listEvents(), api.listTasks()]);
      this.events = events;
      this.tasks = tasks;
      this.render();
    } catch (err) {
      showToast("Ошибка загрузки календаря", String(err), "error");
    }
  }

  async populateNoteOptions(selectedNote = "") {
    const select = document.getElementById("event-note");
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

  async openEventModal(ev = null) {
    document.getElementById("modal-event-title").textContent = ev ? "Редактировать событие" : "Новое событие";
    document.getElementById("event-id").value = ev?.id || "";
    document.getElementById("event-title").value = ev?.title || "";
    document.getElementById("event-desc").value = ev?.description || "";
    document.getElementById("event-date").value = ev?.date || this.selectedDate;
    document.getElementById("event-time").value = ev?.time || "10:00";
    document.getElementById("event-before").value = String(ev?.reminderMinutesBefore ?? 15);
    document.getElementById("event-notify-pc").checked = ev ? ev.notifyPc : true;
    document.getElementById("event-notify-tg").checked = ev ? ev.notifyTelegram : true;
    this.selectEventColor(ev?.color || EVENT_COLORS[0]);
    await this.populateNoteOptions(ev?.linkedNote || "");
    openModal("modal-event");
    setTimeout(() => document.getElementById("event-title").focus(), 30);
  }

  async submitEventForm() {
    const id = document.getElementById("event-id").value.trim() || null;
    const timeVal = document.getElementById("event-time").value.trim() || null;
    const noteVal = document.getElementById("event-note").value.trim() || null;
    const input = {
      id,
      title: document.getElementById("event-title").value.trim(),
      description: document.getElementById("event-desc").value.trim(),
      date: document.getElementById("event-date").value,
      time: timeVal,
      reminderMinutesBefore: Number(document.getElementById("event-before").value) || 0,
      notifyPc: document.getElementById("event-notify-pc").checked,
      notifyTelegram: document.getElementById("event-notify-tg").checked,
      color: document.getElementById("event-color").value || EVENT_COLORS[0],
      linkedNote: noteVal,
    };

    try {
      await api.upsertEvent(input);
      closeModal("modal-event");
      this.selectedDate = input.date;
      await this.refresh();
      showToast(id ? "Событие обновлено" : "Событие добавлено", input.title, "success");
    } catch (err) {
      showToast("Ошибка сохранения события", String(err), "error");
    }
  }

  render() {
    const label = new Date(this.viewYear, this.viewMonth, 1).toLocaleDateString("ru-RU", {
      month: "long",
      year: "numeric",
    });
    document.getElementById("cal-month-label").textContent = label;
    this.renderGrid();
    this.renderAgenda();
  }

  renderGrid() {
    const grid = document.getElementById("calendar-grid");
    const firstDay = new Date(this.viewYear, this.viewMonth, 1);
    const startWeekday = (firstDay.getDay() + 6) % 7; // Monday = 0
    const daysInMonth = new Date(this.viewYear, this.viewMonth + 1, 0).getDate();
    const prevMonthDays = new Date(this.viewYear, this.viewMonth, 0).getDate();
    const today = todayIso();

    const cells = [];
    // Leading days from previous month
    for (let i = startWeekday - 1; i >= 0; i--) {
      const d = new Date(this.viewYear, this.viewMonth - 1, prevMonthDays - i);
      cells.push({ date: this.toIso(d), dayNum: d.getDate(), otherMonth: true });
    }
    // Current month
    for (let day = 1; day <= daysInMonth; day++) {
      const d = new Date(this.viewYear, this.viewMonth, day);
      cells.push({ date: this.toIso(d), dayNum: day, otherMonth: false });
    }
    // Trailing days to complete 42 cells (6 rows)
    let nextDay = 1;
    while (cells.length < 42) {
      const d = new Date(this.viewYear, this.viewMonth + 1, nextDay++);
      cells.push({ date: this.toIso(d), dayNum: d.getDate(), otherMonth: true });
    }

    grid.innerHTML = cells
      .map((cell) => {
        const dayEvents = this.events.filter((e) => e.date === cell.date);
        const dayTasks = this.tasks.filter((t) => t.dueDate === cell.date && t.status !== "done");
        const classes = [
          "cal-day",
          cell.otherMonth ? "other-month" : "",
          cell.date === today ? "today" : "",
          cell.date === this.selectedDate ? "selected" : "",
        ]
          .filter(Boolean)
          .join(" ");

        const pills = [
          ...dayEvents.slice(0, 2).map(
            (e) =>
              `<div class="cal-pill" style="border-left-color:${sanitizeHexColor(e.color)};">${e.time ? escapeHtml(e.time) + " " : ""}${escapeHtml(e.title)}</div>`
          ),
          ...dayTasks.slice(0, Math.max(0, 3 - Math.min(2, dayEvents.length))).map(
            (t) => `<div class="cal-pill task-pill">✓ ${escapeHtml(t.title)}</div>`
          ),
        ];

        const total = dayEvents.length + dayTasks.length;
        const more = total > 3 ? `<span style="font-size:10px;color:var(--text-muted);">+${total - 3}</span>` : "";

        return `
          <div class="${classes}" data-cal-date="${cell.date}">
            <div class="cal-day-num">
              <span>${cell.dayNum}</span>
              ${more}
            </div>
            <div class="cal-day-items">${pills.join("")}</div>
          </div>`;
      })
      .join("");

    grid.querySelectorAll("[data-cal-date]").forEach((el) => {
      el.addEventListener("click", () => {
        this.selectedDate = el.dataset.calDate;
        this.render();
      });
      el.addEventListener("dblclick", () => {
        this.selectedDate = el.dataset.calDate;
        this.openEventModal(null);
      });
    });
  }

  renderAgenda() {
    document.getElementById("agenda-selected-date").textContent = formatDateRu(this.selectedDate);

    // Day events
    const dayEvents = this.events.filter((e) => e.date === this.selectedDate);
    const evContainer = document.getElementById("agenda-events-list");
    if (!dayEvents.length) {
      evContainer.innerHTML = `<div style="font-size:12.5px;color:var(--text-muted);padding:4px 0 10px;">Событий на этот день нет</div>`;
    } else {
      evContainer.innerHTML = dayEvents
        .map((ev) => {
          const safeId = escapeHtml(ev.id);
          return `
        <div class="event-card" style="border-left-color:${sanitizeHexColor(ev.color)};">
          <div class="event-card-top">
            <div class="event-card-title">${escapeHtml(ev.title)}</div>
            <span class="meta-badge">${escapeHtml(ev.time || "Весь день")}</span>
          </div>
          ${ev.description ? `<div style="font-size:12.5px;color:var(--text-secondary);">${escapeHtml(ev.description)}</div>` : ""}
          <div class="event-card-meta">
            ${ev.notifyPc ? `<span class="meta-badge">🔔 ПК</span>` : ""}
            ${ev.notifyTelegram ? `<span class="meta-badge tg">✈ Telegram</span>` : ""}
            ${ev.notified ? `<span class="meta-badge notified">✓ Отправлено</span>` : ""}
            ${ev.linkedNote ? `<button type="button" class="meta-badge" data-jump-note="${escapeHtml(ev.linkedNote)}" style="cursor:pointer;color:var(--accent);">📝 ${escapeHtml(ev.linkedNote)}</button>` : ""}
          </div>
          <div class="event-card-actions">
            <button type="button" class="btn btn-secondary btn-sm" data-ev-edit="${safeId}">Изменить</button>
            <button type="button" class="btn btn-secondary btn-sm" data-ev-tg="${safeId}" title="Отправить сейчас в Telegram">✈ TG</button>
            <button type="button" class="btn btn-danger btn-sm" data-ev-del="${safeId}">Удалить</button>
          </div>
        </div>`;
        })
        .join("");

      evContainer.querySelectorAll("[data-ev-edit]").forEach((btn) => {
        btn.addEventListener("click", () => {
          const ev = this.events.find((e) => e.id === btn.dataset.evEdit);
          if (ev) this.openEventModal(ev);
        });
      });

      evContainer.querySelectorAll("[data-ev-tg]").forEach((btn) => {
        btn.addEventListener("click", async () => {
          try {
            const msg = await api.sendEventToTelegram(btn.dataset.evTg);
            showToast("Telegram", msg, "success");
          } catch (err) {
            showToast("Ошибка Telegram", String(err), "error", 5000);
          }
        });
      });

      evContainer.querySelectorAll("[data-ev-del]").forEach((btn) => {
        btn.addEventListener("click", async () => {
          if (!(await askConfirm("Удалить это событие из календаря?"))) return;
          try {
            await api.deleteEvent(btn.dataset.evDel);
            await this.refresh();
            showToast("Событие удалено", "", "info");
          } catch (err) {
            showToast("Ошибка удаления", String(err), "error");
          }
        });
      });

      evContainer.querySelectorAll("[data-jump-note]").forEach((btn) => {
        btn.addEventListener("click", () => this.onOpenNote(btn.dataset.jumpNote));
      });
    }

    // Day tasks
    const dayTasks = this.tasks.filter((t) => t.dueDate === this.selectedDate);
    const taskContainer = document.getElementById("agenda-tasks-list");
    if (!dayTasks.length) {
      taskContainer.innerHTML = `<div style="font-size:12.5px;color:var(--text-muted);padding:4px 0 10px;">Задач с дедлайном нет</div>`;
    } else {
      taskContainer.innerHTML = dayTasks
        .map(
          (t) => `
        <div class="event-card" style="border-left-color:var(--warning);opacity:${t.status === "done" ? "0.6" : "1"};">
          <div class="event-card-top">
            <div class="event-card-title" style="${t.status === "done" ? "text-decoration:line-through;" : ""}">${escapeHtml(t.title)}</div>
            <span class="priority-badge priority-${escapeHtml(t.priority)}">${escapeHtml(this.priorityLabel(t.priority))}</span>
          </div>
        </div>`
        )
        .join("");
    }

    // Upcoming events (today or later)
    const today = todayIso();
    const upcoming = this.events.filter((e) => e.date >= today).slice(0, 5);
    const upContainer = document.getElementById("agenda-upcoming-list");
    if (!upcoming.length) {
      upContainer.innerHTML = `<div style="font-size:12.5px;color:var(--text-muted);">Нет запланированных событий</div>`;
    } else {
      upContainer.innerHTML = upcoming
        .map(
          (ev) => `
        <div class="tree-item" data-jump-date="${escapeHtml(ev.date)}">
          <span class="col-dot" style="background:${sanitizeHexColor(ev.color)};flex-shrink:0;"></span>
          <span class="tree-item-label">${escapeHtml(ev.title)}</span>
          <span style="font-size:11px;color:var(--text-muted);">${escapeHtml(formatDateShort(ev.date))} ${escapeHtml(ev.time || "")}</span>
        </div>`
        )
        .join("");
      upContainer.querySelectorAll("[data-jump-date]").forEach((el) => {
        el.addEventListener("click", () => {
          this.selectedDate = el.dataset.jumpDate;
          const [y, m] = this.selectedDate.split("-").map(Number);
          this.viewYear = y;
          this.viewMonth = m - 1;
          this.render();
        });
      });
    }
  }

  priorityLabel(p) {
    const map = { urgent: "Срочный", high: "Высокий", medium: "Средний", low: "Низкий" };
    return Object.hasOwn(map, p) ? map[p] : String(p ?? "");
  }

  toIso(date) {
    const y = date.getFullYear();
    const m = String(date.getMonth() + 1).padStart(2, "0");
    const d = String(date.getDate()).padStart(2, "0");
    return `${y}-${m}-${d}`;
  }
}
