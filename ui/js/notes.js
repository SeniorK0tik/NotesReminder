import { api } from "./api.js";
import { renderMarkdown } from "./markdown.js";
import { askConfirm, askInput, closeModal, escapeHtml, openModal, showToast } from "./ui-utils.js";

export class NotesController {
  constructor({ onVaultChanged }) {
    this.onVaultChanged = onVaultChanged || (() => {});
    this.tree = [];
    this.tags = [];
    this.collapsedFolders = new Set();
    this.activeTag = null;
    this.treeFilter = "";
    this.currentNote = null; // NoteContent
    this.editorMode = "split"; // "edit" | "split" | "preview"
    this.dirty = false;
    this.saveTimer = null;
    this.paletteResults = [];
    this.paletteSelected = 0;

    this.bindEvents();
  }

  bindEvents() {
    document.getElementById("btn-new-note").addEventListener("click", () => this.promptCreateNote(""));
    document.getElementById("btn-empty-new-note").addEventListener("click", () => this.promptCreateNote(""));
    document.getElementById("btn-new-folder").addEventListener("click", () => this.promptCreateFolder());
    document.getElementById("btn-refresh-vault").addEventListener("click", () => this.refreshVault());

    document.getElementById("tree-filter-input").addEventListener("input", (e) => {
      this.treeFilter = e.target.value.trim().toLowerCase();
      this.renderTree();
    });

    document.getElementById("btn-clear-tag").addEventListener("click", () => {
      this.activeTag = null;
      document.getElementById("btn-clear-tag").style.display = "none";
      this.renderTags();
      this.renderTree();
    });

    // Mode switch
    document.querySelectorAll("#editor-mode-switch button").forEach((btn) => {
      btn.addEventListener("click", () => {
        this.setEditorMode(btn.dataset.mode);
      });
    });

    // Editor input + Tab key
    const editor = document.getElementById("note-editor");
    editor.addEventListener("input", () => {
      if (!this.currentNote) return;
      this.currentNote.content = editor.value;
      this.dirty = true;
      this.updateSaveBadge("dirty");
      this.renderPreview();
      clearTimeout(this.saveTimer);
      this.saveTimer = setTimeout(() => this.saveCurrentNote(true), 650);
    });

    editor.addEventListener("keydown", (e) => {
      if (e.key === "Tab") {
        e.preventDefault();
        const start = editor.selectionStart;
        const end = editor.selectionEnd;
        editor.value = editor.value.slice(0, start) + "  " + editor.value.slice(end);
        editor.selectionStart = editor.selectionEnd = start + 2;
        editor.dispatchEvent(new Event("input"));
      }
    });

    // Format toolbar
    document.querySelectorAll("#format-toolbar .fmt-btn").forEach((btn) => {
      btn.addEventListener("click", () => this.applyFormat(btn.dataset.fmt));
    });

    // Preview interactions (wiki-links, tags, checkboxes)
    const preview = document.getElementById("note-preview");
    preview.addEventListener("click", async (e) => {
      const extLink = e.target.closest("a.ext-link");
      if (extLink) {
        e.preventDefault();
        const href = extLink.getAttribute("href");
        if (href && /^https?:\/\//i.test(href)) {
          try {
            await navigator.clipboard.writeText(href);
            showToast("Внешняя ссылка скопирована", href, "info", 3200);
          } catch {
            showToast("Внешняя ссылка", href, "info", 4000);
          }
        }
        return;
      }

      const wiki = e.target.closest("[data-wikilink]");
      if (wiki) {
        e.preventDefault();
        const target = wiki.dataset.wikilink;
        await this.openWikiLink(target);
        return;
      }

      const tagEl = e.target.closest("[data-tag]");
      if (tagEl) {
        e.preventDefault();
        this.filterByTag(tagEl.dataset.tag);
        return;
      }

      const cb = e.target.closest('input[type="checkbox"][data-checkbox-line]');
      if (cb && this.currentNote) {
        const lineIdx = Number(cb.dataset.checkboxLine);
        const lines = this.currentNote.content.replace(/\r\n/g, "\n").split("\n");
        if (lines[lineIdx] !== undefined) {
          if (cb.checked) {
            lines[lineIdx] = lines[lineIdx].replace(/\[ \]/, "[x]");
          } else {
            lines[lineIdx] = lines[lineIdx].replace(/\[[xX]\]/, "[ ]");
          }
          const updated = lines.join("\n");
          this.currentNote.content = updated;
          document.getElementById("note-editor").value = updated;
          this.renderPreview();
          await this.saveCurrentNote(true);
        }
      }
    });

    // Send note to Telegram
    document.getElementById("btn-send-note-tg").addEventListener("click", async () => {
      if (!this.currentNote) {
        showToast("Нет открытой заметки", "Сначала выберите заметку", "error");
        return;
      }
      if (this.dirty) await this.saveCurrentNote(true);
      try {
        const msg = await api.sendNoteToTelegram(this.currentNote.path);
        showToast("Telegram", msg, "success");
      } catch (err) {
        showToast("Ошибка отправки в Telegram", String(err), "error", 5000);
      }
    });

    // Quick Search Palette
    const paletteInput = document.getElementById("palette-search-input");
    paletteInput.addEventListener("input", () => this.runPaletteSearch());
    paletteInput.addEventListener("keydown", (e) => {
      if (e.key === "ArrowDown") {
        e.preventDefault();
        this.paletteSelected = Math.min(this.paletteResults.length - 1, this.paletteSelected + 1);
        this.renderPaletteResults();
      } else if (e.key === "ArrowUp") {
        e.preventDefault();
        this.paletteSelected = Math.max(0, this.paletteSelected - 1);
        this.renderPaletteResults();
      } else if (e.key === "Enter" && this.paletteResults[this.paletteSelected]) {
        e.preventDefault();
        const item = this.paletteResults[this.paletteSelected];
        closeModal("modal-search");
        this.openNote(item.path);
      }
    });
  }

  async init(defaultMode = "split") {
    this.setEditorMode(defaultMode);
    await this.refreshVault();
    if (!this.currentNote) {
      const firstFile = this.findFirstFile(this.tree);
      if (firstFile) {
        await this.openNote(firstFile.path);
      }
    }
  }

  findFirstFile(nodes) {
    for (const n of nodes) {
      if (!n.isDir) return n;
      const nested = this.findFirstFile(n.children || []);
      if (nested) return nested;
    }
    return null;
  }

  async refreshVault() {
    try {
      const [tree, tags] = await Promise.all([api.getVaultTree(), api.listTags()]);
      this.tree = tree;
      this.tags = tags;
      this.renderTree();
      this.renderTags();
      this.onVaultChanged();
    } catch (err) {
      showToast("Ошибка загрузки хранилища", String(err), "error");
    }
  }

  async flushPendingSave() {
    if (this.dirty && this.currentNote) {
      await this.saveCurrentNote(true);
    }
  }

  async reloadAfterSync() {
    await this.refreshVault();
    if (this.currentNote && !this.dirty) {
      try {
        const note = await api.readNote(this.currentNote.path);
        this.currentNote = note;
        document.getElementById("current-note-title").textContent = note.path;
        document.getElementById("note-editor").value = note.content;
        this.updateSaveBadge("saved");
        this.renderPreview();
        this.renderBacklinks();
      } catch {
        // Note was deleted during sync
        this.currentNote = null;
        this.dirty = false;
        document.getElementById("current-note-title").textContent = "Выберите заметку";
        document.getElementById("note-editor").value = "";
        this.updateSaveBadge("");
        this.updatePaneVisibility();
        this.renderBacklinks();
      }
    }
  }

  setEditorMode(mode) {
    this.editorMode = ["edit", "split", "preview"].includes(mode) ? mode : "split";
    document.querySelectorAll("#editor-mode-switch button").forEach((btn) => {
      btn.classList.toggle("active", btn.dataset.mode === this.editorMode);
    });
    this.updatePaneVisibility();
  }

  updatePaneVisibility() {
    const empty = document.getElementById("notes-empty-state");
    const editorPane = document.getElementById("editor-pane");
    const previewPane = document.getElementById("preview-pane");
    const body = document.getElementById("editor-body");
    const toolbar = document.getElementById("format-toolbar");

    if (!this.currentNote) {
      empty.style.display = "flex";
      editorPane.classList.add("hidden");
      previewPane.classList.add("hidden");
      toolbar.style.display = "none";
      return;
    }

    empty.style.display = "none";
    const showEditor = this.editorMode === "edit" || this.editorMode === "split";
    const showPreview = this.editorMode === "preview" || this.editorMode === "split";

    editorPane.classList.toggle("hidden", !showEditor);
    previewPane.classList.toggle("hidden", !showPreview);
    toolbar.style.display = showEditor ? "flex" : "none";
    body.classList.toggle("preview-only", this.editorMode === "preview");
  }

  async openNote(relPath) {
    if (this.dirty && this.currentNote && this.currentNote.path !== relPath) {
      await this.saveCurrentNote(true);
    }
    try {
      const note = await api.readNote(relPath);
      this.currentNote = note;
      this.dirty = false;
      document.getElementById("current-note-title").textContent = note.path;
      document.getElementById("note-editor").value = note.content;
      this.updateSaveBadge("saved");
      this.updatePaneVisibility();
      this.renderPreview();
      this.renderBacklinks();
      this.renderTree();
    } catch (err) {
      showToast("Не удалось открыть заметку", String(err), "error");
    }
  }

  async openWikiLink(target) {
    try {
      const note = await api.resolveWikiLink(target);
      await this.refreshVault();
      this.currentNote = note;
      this.dirty = false;
      document.getElementById("current-note-title").textContent = note.path;
      document.getElementById("note-editor").value = note.content;
      this.updateSaveBadge("saved");
      this.updatePaneVisibility();
      this.renderPreview();
      this.renderBacklinks();
      this.renderTree();
    } catch (err) {
      showToast("Ошибка перехода по ссылке", String(err), "error");
    }
  }

  async saveCurrentNote(silent = false) {
    if (!this.currentNote) return;
    clearTimeout(this.saveTimer);
    try {
      const saved = await api.saveNote(this.currentNote.path, this.currentNote.content);
      this.currentNote = saved;
      this.dirty = false;
      this.updateSaveBadge("saved");
      this.renderBacklinks();
      this.tags = await api.listTags();
      this.renderTags();
      if (!silent) showToast("Сохранено", saved.path, "success", 1800);
    } catch (err) {
      showToast("Ошибка сохранения", String(err), "error");
    }
  }

  updateSaveBadge(state) {
    const el = document.getElementById("save-status");
    if (!this.currentNote) {
      el.textContent = "";
      el.className = "save-badge";
      return;
    }
    if (state === "dirty") {
      el.textContent = "Изменено…";
      el.className = "save-badge dirty";
    } else {
      el.textContent = "Сохранено";
      el.className = "save-badge saved";
    }
  }

  renderPreview() {
    if (!this.currentNote) return;
    document.getElementById("note-preview").innerHTML = renderMarkdown(this.currentNote.content);
  }

  renderBacklinks() {
    const bar = document.getElementById("backlinks-bar");
    const list = document.getElementById("backlinks-list");
    const backlinks = this.currentNote?.backlinks || [];
    if (!backlinks.length) {
      bar.classList.add("hidden");
      return;
    }
    bar.classList.remove("hidden");
    list.innerHTML = backlinks
      .map(
        (b) =>
          `<button type="button" class="backlink-chip" data-open-note="${escapeHtml(b.path)}" title="${escapeHtml(b.snippet)}">${escapeHtml(b.title)}</button>`
      )
      .join("");
    list.querySelectorAll("[data-open-note]").forEach((btn) => {
      btn.addEventListener("click", () => this.openNote(btn.dataset.openNote));
    });
  }

  renderTree() {
    const container = document.getElementById("vault-tree");
    if (this.activeTag) {
      api.searchNotes(this.treeFilter, this.activeTag).then((results) => {
        if (!results.length) {
          container.innerHTML = `<div style="padding:14px;color:var(--text-muted);font-size:12.5px;">Нет заметок с тегом #${escapeHtml(this.activeTag)}</div>`;
          return;
        }
        container.innerHTML = results
          .map(
            (r) => `
          <div class="tree-item ${this.currentNote?.path === r.path ? "active" : ""}" data-file-path="${escapeHtml(r.path)}">
            <span class="tree-item-label">📄 ${escapeHtml(r.title)}</span>
          </div>`
          )
          .join("");
        container.querySelectorAll("[data-file-path]").forEach((el) => {
          el.addEventListener("click", () => this.openNote(el.dataset.filePath));
        });
      });
      return;
    }

    container.innerHTML = this.renderTreeNodes(this.tree);
    this.bindTreeListeners(container);
  }

  renderTreeNodes(nodes) {
    const filter = this.treeFilter;
    let html = "";
    for (const node of nodes) {
      if (node.isDir) {
        const childrenHtml = this.renderTreeNodes(node.children || []);
        if (filter && !childrenHtml && !node.name.toLowerCase().includes(filter)) {
          continue;
        }
        const collapsed = !filter && this.collapsedFolders.has(node.path);
        html += `
          <div class="tree-folder">
            <div class="tree-item" data-dir-path="${escapeHtml(node.path)}">
              <span>${collapsed ? "▸" : "▾"}</span>
              <span class="tree-item-label">📁 ${escapeHtml(node.name)}</span>
              <div class="tree-item-actions">
                <button class="tree-mini-btn" data-add-in="${escapeHtml(node.path)}" title="Новая заметка в папке">+</button>
                <button class="tree-mini-btn" data-rename="${escapeHtml(node.path)}" data-name="${escapeHtml(node.name)}" title="Переименовать">✎</button>
                <button class="tree-mini-btn danger" data-delete="${escapeHtml(node.path)}" title="Удалить">×</button>
              </div>
            </div>
            <div class="tree-children ${collapsed ? "collapsed" : ""}">${childrenHtml}</div>
          </div>`;
      } else {
        if (filter && !node.name.toLowerCase().includes(filter) && !node.path.toLowerCase().includes(filter)) {
          continue;
        }
        const active = this.currentNote?.path === node.path ? "active" : "";
        html += `
          <div class="tree-item ${active}" data-file-path="${escapeHtml(node.path)}">
            <span class="tree-item-label">📝 ${escapeHtml(node.name)}</span>
            <div class="tree-item-actions">
              <button class="tree-mini-btn" data-rename="${escapeHtml(node.path)}" data-name="${escapeHtml(node.name)}" title="Переименовать">✎</button>
              <button class="tree-mini-btn danger" data-delete="${escapeHtml(node.path)}" title="Удалить">×</button>
            </div>
          </div>`;
      }
    }
    return html;
  }

  bindTreeListeners(container) {
    container.querySelectorAll("[data-dir-path]").forEach((el) => {
      el.addEventListener("click", (e) => {
        if (e.target.closest(".tree-item-actions")) return;
        const p = el.dataset.dirPath;
        if (this.collapsedFolders.has(p)) this.collapsedFolders.delete(p);
        else this.collapsedFolders.add(p);
        this.renderTree();
      });
    });

    container.querySelectorAll("[data-file-path]").forEach((el) => {
      el.addEventListener("click", (e) => {
        if (e.target.closest(".tree-item-actions")) return;
        this.openNote(el.dataset.filePath);
      });
    });

    container.querySelectorAll("[data-add-in]").forEach((btn) => {
      btn.addEventListener("click", (e) => {
        e.stopPropagation();
        this.promptCreateNote(btn.dataset.addIn);
      });
    });

    container.querySelectorAll("[data-rename]").forEach((btn) => {
      btn.addEventListener("click", async (e) => {
        e.stopPropagation();
        const oldPath = btn.dataset.rename;
        const currentName = btn.dataset.name;
        const newName = await askInput({
          title: "Переименовать",
          label: "Новое имя",
          value: currentName,
          okText: "Переименовать",
        });
        if (!newName || newName === currentName) return;
        try {
          const newPath = await api.renameItem(oldPath, newName);
          await this.refreshVault();
          if (this.currentNote?.path === oldPath) {
            await this.openNote(newPath);
          }
          showToast("Переименовано", newPath, "success");
        } catch (err) {
          showToast("Ошибка переименования", String(err), "error");
        }
      });
    });

    container.querySelectorAll("[data-delete]").forEach((btn) => {
      btn.addEventListener("click", async (e) => {
        e.stopPropagation();
        const path = btn.dataset.delete;
        if (!(await askConfirm(`Удалить «${path}»?`))) return;
        try {
          await api.deleteItem(path);
          if (this.currentNote?.path === path || this.currentNote?.path?.startsWith(path + "/")) {
            this.currentNote = null;
            this.dirty = false;
            this.updateSaveBadge("saved");
            this.updatePaneVisibility();
          }
          await this.refreshVault();
          showToast("Удалено", path, "info");
        } catch (err) {
          showToast("Ошибка удаления", String(err), "error");
        }
      });
    });
  }

  renderTags() {
    const container = document.getElementById("vault-tags");
    if (!this.tags.length) {
      container.innerHTML = `<span style="font-size:12px;color:var(--text-muted);">Нет тегов (#тег)</span>`;
      return;
    }
    container.innerHTML = this.tags
      .map(
        (t) => `
      <button type="button" class="tag-pill ${this.activeTag === t.tag ? "active" : ""}" data-filter-tag="${escapeHtml(t.tag)}">
        #${escapeHtml(t.tag)} <span class="tag-count">${t.count}</span>
      </button>`
      )
      .join("");
    container.querySelectorAll("[data-filter-tag]").forEach((btn) => {
      btn.addEventListener("click", () => this.filterByTag(btn.dataset.filterTag));
    });
  }

  filterByTag(tag) {
    const clean = tag.toLowerCase();
    this.activeTag = this.activeTag === clean ? null : clean;
    document.getElementById("btn-clear-tag").style.display = this.activeTag ? "inline-flex" : "none";
    this.renderTags();
    this.renderTree();
  }

  async promptCreateNote(folder = "") {
    const name = await askInput({
      title: folder ? `Новая заметка в «${folder}»` : "Новая заметка",
      label: "Название заметки",
      placeholder: "Например: План на неделю",
      okText: "Создать",
    });
    if (!name) return;
    try {
      const note = await api.createNote(folder, name);
      await this.refreshVault();
      await this.openNote(note.path);
      document.getElementById("note-editor").focus();
      showToast("Заметка создана", note.path, "success");
    } catch (err) {
      showToast("Ошибка создания заметки", String(err), "error");
    }
  }

  async promptCreateFolder() {
    const name = await askInput({
      title: "Новая папка",
      label: "Путь или имя папки",
      placeholder: "Например: Проекты или Работа/Заметки",
      okText: "Создать",
    });
    if (!name) return;
    try {
      await api.createFolder(name);
      await this.refreshVault();
      showToast("Папка создана", name, "success");
    } catch (err) {
      showToast("Ошибка создания папки", String(err), "error");
    }
  }

  applyFormat(kind) {
    const editor = document.getElementById("note-editor");
    if (!this.currentNote) return;
    const start = editor.selectionStart;
    const end = editor.selectionEnd;
    const selected = editor.value.slice(start, end);
    let insert = "";

    switch (kind) {
      case "bold":
        insert = `**${selected || "жирный текст"}**`;
        break;
      case "italic":
        insert = `*${selected || "курсив"}*`;
        break;
      case "strike":
        insert = `~~${selected || "зачёркнуто"}~~`;
        break;
      case "h1":
        insert = `\n# ${selected || "Заголовок 1"}\n`;
        break;
      case "h2":
        insert = `\n## ${selected || "Заголовок 2"}\n`;
        break;
      case "h3":
        insert = `\n### ${selected || "Заголовок 3"}\n`;
        break;
      case "bullet":
        insert = `\n- ${selected || "Пункт списка"}`;
        break;
      case "check":
        insert = `\n- [ ] ${selected || "Новая задача"}`;
        break;
      case "quote":
        insert = `\n> ${selected || "Цитата"}`;
        break;
      case "code":
        insert = `\n\`\`\`\n${selected || "код"}\n\`\`\`\n`;
        break;
      case "wikilink":
        insert = `[[${selected || "Название заметки"}]]`;
        break;
      case "tag":
        insert = `#${selected || "тег"}`;
        break;
      default:
        return;
    }

    editor.value = editor.value.slice(0, start) + insert + editor.value.slice(end);
    editor.focus();
    editor.selectionStart = editor.selectionEnd = start + insert.length;
    editor.dispatchEvent(new Event("input"));
  }

  // Quick Search Palette
  openQuickSearch() {
    openModal("modal-search");
    const input = document.getElementById("palette-search-input");
    input.value = "";
    this.paletteSelected = 0;
    this.runPaletteSearch();
    setTimeout(() => input.focus(), 30);
  }

  async runPaletteSearch() {
    const q = document.getElementById("palette-search-input").value.trim();
    try {
      this.paletteResults = await api.searchNotes(q, null);
      this.paletteSelected = 0;
      this.renderPaletteResults();
    } catch {
      this.paletteResults = [];
      this.renderPaletteResults();
    }
  }

  renderPaletteResults() {
    const el = document.getElementById("palette-results");
    if (!this.paletteResults.length) {
      el.innerHTML = `<div style="padding:18px;text-align:center;color:var(--text-muted);">Ничего не найдено</div>`;
      return;
    }
    el.innerHTML = this.paletteResults
      .map(
        (r, idx) => `
      <div class="palette-item ${idx === this.paletteSelected ? "selected" : ""}" data-pal-idx="${idx}">
        <div class="palette-item-title">📝 ${escapeHtml(r.title)} <span style="font-size:11px;color:var(--text-muted);font-weight:400;">${escapeHtml(r.path)}</span></div>
        <div class="palette-item-snippet">${escapeHtml(r.snippet || "Пустая заметка")}</div>
      </div>`
      )
      .join("");

    el.querySelectorAll("[data-pal-idx]").forEach((item) => {
      item.addEventListener("click", () => {
        const chosen = this.paletteResults[Number(item.dataset.palIdx)];
        if (chosen) {
          closeModal("modal-search");
          this.openNote(chosen.path);
        }
      });
    });
  }
}
