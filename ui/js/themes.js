export const THEMES = [
  {
    id: "obsidian",
    name: "Obsidian Dark",
    bg: "#141418",
    surface: "#1e1e26",
    accent: "#a882ff",
    text: "#ececf4",
  },
  {
    id: "catppuccin",
    name: "Catppuccin Mocha",
    bg: "#181825",
    surface: "#1e1e2e",
    accent: "#cba6f7",
    text: "#cdd6f4",
  },
  {
    id: "tokyo-night",
    name: "Tokyo Night",
    bg: "#16161e",
    surface: "#1a1b26",
    accent: "#7aa2f7",
    text: "#c0caf5",
  },
  {
    id: "nord",
    name: "Nord",
    bg: "#242933",
    surface: "#2e3440",
    accent: "#88c0d0",
    text: "#eceff4",
  },
  {
    id: "dracula",
    name: "Dracula",
    bg: "#1e1f29",
    surface: "#282a36",
    accent: "#bd93f9",
    text: "#f8f8f2",
  },
];

export function applyTheme(themeId) {
  const valid = THEMES.find((t) => t.id === themeId) ? themeId : "obsidian";
  document.documentElement.dataset.theme = valid;
  renderThemeSelectors(valid);
  return valid;
}

export function applyFontSize(px) {
  const clamped = Math.max(12, Math.min(24, Number(px) || 15));
  document.documentElement.style.setProperty("--editor-font-size", `${clamped}px`);
  const editor = document.getElementById("note-editor");
  if (editor) editor.style.fontSize = `${clamped}px`;
}

let onSelectThemeCallback = null;

export function setThemeSelectHandler(cb) {
  onSelectThemeCallback = cb;
}

export function renderThemeSelectors(activeId) {
  // 1. Settings Theme Grid
  const grid = document.getElementById("settings-theme-grid");
  if (grid) {
    grid.innerHTML = THEMES.map(
      (t) => `
      <button type="button" class="theme-card ${t.id === activeId ? "active" : ""}" data-theme-pick="${t.id}">
        <div class="theme-swatches" style="background:${t.bg};">
          <span class="theme-swatch" style="background:${t.surface};"></span>
          <span class="theme-swatch" style="background:${t.accent};"></span>
          <span class="theme-swatch" style="background:${t.text};"></span>
        </div>
        <span class="theme-name">${t.name}</span>
      </button>
    `
    ).join("");

    grid.querySelectorAll("[data-theme-pick]").forEach((btn) => {
      btn.addEventListener("click", () => {
        if (onSelectThemeCallback) onSelectThemeCallback(btn.dataset.themePick);
      });
    });
  }

  // 2. Quick Popover
  const pop = document.getElementById("theme-popover");
  if (pop) {
    pop.innerHTML = THEMES.map(
      (t) => `
      <button type="button" class="theme-pop-item ${t.id === activeId ? "active" : ""}" data-theme-pick="${t.id}">
        <span class="theme-dot" style="background:${t.accent};border:2px solid ${t.surface};"></span>
        <span>${t.name}</span>
      </button>
    `
    ).join("");

    pop.querySelectorAll("[data-theme-pick]").forEach((btn) => {
      btn.addEventListener("click", () => {
        pop.classList.remove("open");
        if (onSelectThemeCallback) onSelectThemeCallback(btn.dataset.themePick);
      });
    });
  }
}
