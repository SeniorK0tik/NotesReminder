export function escapeHtml(str) {
  return String(str ?? "")
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

export function sanitizeHexColor(color, fallback = "#a882ff") {
  const c = String(color ?? "").trim();
  return /^#[0-9a-fA-F]{6}$/.test(c) ? c : fallback;
}

export function showToast(title, body = "", type = "info", duration = 3600) {
  const container = document.getElementById("toast-container");
  if (!container) return;

  const safeType = ["info", "success", "error", "warning"].includes(type) ? type : "info";
  const toast = document.createElement("div");
  toast.className = `toast ${safeType}`;
  toast.innerHTML = `
    <div class="toast-title">${escapeHtml(title)}</div>
    ${body ? `<div class="toast-body">${escapeHtml(body)}</div>` : ""}
  `;
  container.appendChild(toast);

  setTimeout(() => {
    toast.style.opacity = "0";
    toast.style.transform = "translateY(6px)";
    toast.style.transition = "all 0.2s ease";
    setTimeout(() => toast.remove(), 220);
  }, duration);
}

export function openModal(id) {
  const el = document.getElementById(id);
  if (el) el.classList.add("open");
}

export function closeModal(id) {
  const el = document.getElementById(id);
  if (el) el.classList.remove("open");
}

export function closeAllModals() {
  document.querySelectorAll(".modal-backdrop.open").forEach((m) => m.classList.remove("open"));
}

let promptResolve = null;
let confirmResolve = null;

export function initPromptModal() {
  const form = document.getElementById("form-prompt");
  const backdrop = document.getElementById("modal-prompt");
  form.addEventListener("submit", (e) => {
    e.preventDefault();
    const val = document.getElementById("modal-prompt-input").value.trim();
    closeModal("modal-prompt");
    if (promptResolve) {
      const fn = promptResolve;
      promptResolve = null;
      fn(val || null);
    }
  });

  backdrop.querySelectorAll('[data-close-modal="modal-prompt"]').forEach((btn) => {
    btn.addEventListener("click", () => {
      closeModal("modal-prompt");
      if (promptResolve) {
        const fn = promptResolve;
        promptResolve = null;
        fn(null);
      }
    });
  });

  const finishConfirm = (answer) => {
    closeModal("modal-confirm");
    if (confirmResolve) {
      const fn = confirmResolve;
      confirmResolve = null;
      fn(answer);
    }
  };

  document.getElementById("modal-confirm-ok")?.addEventListener("click", () => finishConfirm(true));
  document.getElementById("modal-confirm-cancel")?.addEventListener("click", () => finishConfirm(false));
  document.getElementById("modal-confirm-x")?.addEventListener("click", () => finishConfirm(false));
}

export function askConfirm(message, title = "Подтверждение", okText = "Удалить") {
  return new Promise((resolve) => {
    confirmResolve = resolve;
    document.getElementById("modal-confirm-title").textContent = title;
    document.getElementById("modal-confirm-message").textContent = message;
    document.getElementById("modal-confirm-ok").textContent = okText;
    openModal("modal-confirm");
  });
}

export function askInput({ title, label, value = "", placeholder = "", okText = "Создать" }) {
  return new Promise((resolve) => {
    promptResolve = resolve;
    document.getElementById("modal-prompt-title").textContent = title;
    document.getElementById("modal-prompt-label").textContent = label;
    document.getElementById("modal-prompt-ok").textContent = okText;
    const input = document.getElementById("modal-prompt-input");
    input.value = value;
    input.placeholder = placeholder;
    openModal("modal-prompt");
    setTimeout(() => {
      input.focus();
      input.select();
    }, 30);
  });
}

export function todayIso() {
  const d = new Date();
  const y = d.getFullYear();
  const m = String(d.getMonth() + 1).padStart(2, "0");
  const day = String(d.getDate()).padStart(2, "0");
  return `${y}-${m}-${day}`;
}

export function formatDateRu(isoDate) {
  if (!isoDate) return "";
  const [y, m, d] = isoDate.split("-").map(Number);
  if (!y || !m || !d) return isoDate;
  const dt = new Date(y, m - 1, d);
  return dt.toLocaleDateString("ru-RU", {
    day: "numeric",
    month: "long",
    weekday: "short",
  });
}

export function formatDateShort(isoDate) {
  if (!isoDate) return "";
  const [y, m, d] = isoDate.split("-").map(Number);
  if (!y || !m || !d) return isoDate;
  const dt = new Date(y, m - 1, d);
  return dt.toLocaleDateString("ru-RU", { day: "2-digit", month: "short" });
}
