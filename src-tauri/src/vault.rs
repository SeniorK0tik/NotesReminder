use crate::models::{BacklinkInfo, NoteContent, SearchResult, TagCount, VaultNode};
use regex::Regex;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;
use std::time::UNIX_EPOCH;
use walkdir::WalkDir;

fn tag_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?:^|[\s(,])#([\p{L}\p{N}_\-/]+)").expect("valid tag regex")
    })
}

fn wikilink_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\[\[([^\]|#]+)(?:#[^\]|]+)?(?:\|[^\]]+)?\]\]").expect("valid wikilink regex"))
}

fn fenced_code_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?s)```.*?```").expect("valid fenced code regex"))
}

fn inline_code_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"`[^`\n]+`").expect("valid inline code regex"))
}

const MAX_TREE_DEPTH: usize = 32;
const MAX_NOTE_SIZE: u64 = 10 * 1024 * 1024; // 10 MiB

pub fn default_vault_dir() -> PathBuf {
    let base = dirs::document_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("NotesReminderVault")
}

pub fn validate_vault_root(vault_root: &Path) -> Result<(), String> {
    let raw = vault_root.to_string_lossy();
    if raw.trim().is_empty() || raw.contains('\0') {
        return Err("Недопустимый путь хранилища".to_string());
    }
    if vault_root.parent().is_none() {
        return Err("Нельзя использовать корневую директорию файловой системы как хранилище".to_string());
    }
    let normalized = raw.replace('\\', "/").trim_end_matches('/').to_lowercase();
    let forbidden_unix = [
        "/etc", "/usr", "/bin", "/sbin", "/boot", "/dev", "/proc", "/sys", "/lib", "/lib64",
    ];
    for dir in forbidden_unix {
        if normalized == dir || normalized.starts_with(&format!("{dir}/")) {
            return Err("Нельзя использовать системную директорию как хранилище".to_string());
        }
    }
    if normalized.ends_with(":/windows") || normalized.contains(":/windows/") {
        return Err("Нельзя использовать системную директорию как хранилище".to_string());
    }
    Ok(())
}

fn is_windows_reserved_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

pub fn sanitize_name_segment(name: &str) -> Result<String, String> {
    let cleaned = name
        .trim()
        .replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|', '\0'], "_")
        .trim_end_matches(['.', ' '])
        .to_string();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." || cleaned.starts_with('.') {
        return Err("Недопустимое имя файла или папки".to_string());
    }
    if is_windows_reserved_name(&cleaned) {
        return Err("Имя зарезервировано операционной системой".to_string());
    }
    Ok(cleaned)
}

pub fn normalize_rel_path(rel: &str) -> Result<PathBuf, String> {
    if rel.contains('\0') {
        return Err("Недопустимый путь внутри хранилища".to_string());
    }
    let trimmed = rel.trim().replace('\\', "/");
    let p = Path::new(&trimmed);
    let mut clean = PathBuf::new();
    for comp in p.components() {
        match comp {
            Component::Normal(c) => {
                let s = c.to_string_lossy();
                if s.is_empty() || s.starts_with('.') {
                    return Err("Доступ к скрытым файлам и папкам запрещён".to_string());
                }
                clean.push(c);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err("Недопустимый путь внутри хранилища".to_string());
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err("Путь внутри хранилища не может быть пустым".to_string());
    }
    Ok(clean)
}

pub fn safe_join(vault_root: &Path, rel: &str) -> Result<PathBuf, String> {
    let clean = normalize_rel_path(rel)?;
    if vault_root.exists() {
        let canon_root = fs::canonicalize(vault_root)
            .map_err(|e| format!("Не удалось открыть хранилище: {e}"))?;
        let mut cur = canon_root.clone();
        for comp in clean.components() {
            cur.push(comp);
            if let Ok(meta) = fs::symlink_metadata(&cur) {
                if meta.file_type().is_symlink() {
                    return Err("Символические ссылки в хранилище запрещены".to_string());
                }
            }
        }
        if cur.exists() {
            let canon_target = fs::canonicalize(&cur)
                .map_err(|e| format!("Ошибка проверки пути: {e}"))?;
            if !canon_target.starts_with(&canon_root) || canon_target == canon_root {
                return Err("Недопустимый путь внутри хранилища".to_string());
            }
            return Ok(canon_target);
        }
        // Verify deepest existing parent stays inside canonical vault root
        let mut ancestor = cur.parent();
        while let Some(p) = ancestor {
            if p.exists() {
                let canon_parent = fs::canonicalize(p)
                    .map_err(|e| format!("Ошибка проверки пути: {e}"))?;
                if !canon_parent.starts_with(&canon_root) {
                    return Err("Недопустимый путь внутри хранилища".to_string());
                }
                break;
            }
            ancestor = p.parent();
        }
        Ok(cur)
    } else {
        Ok(vault_root.join(clean))
    }
}

fn ensure_markdown_path(path: &Path) -> Result<(), String> {
    let is_md = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("md"))
        .unwrap_or(false);
    if !is_md {
        return Err("Доступны только Markdown-файлы (.md)".to_string());
    }
    Ok(())
}

fn read_md_file_limited(path: &Path) -> Result<String, String> {
    let meta = fs::symlink_metadata(path)
        .map_err(|e| format!("Ошибка чтения заметки: {e}"))?;
    if meta.file_type().is_symlink() {
        return Err("Символические ссылки в хранилище запрещены".to_string());
    }
    if !meta.is_file() {
        return Err("Указанный путь не является файлом".to_string());
    }
    if meta.len() > MAX_NOTE_SIZE {
        return Err("Размер заметки превышает допустимый лимит (10 МБ)".to_string());
    }
    fs::read_to_string(path).map_err(|e| format!("Ошибка чтения заметки: {e}"))
}

fn to_rel_string(vault_root: &Path, full: &Path) -> String {
    if let Ok(rel) = full.strip_prefix(vault_root) {
        return rel.to_string_lossy().replace('\\', "/");
    }
    if let (Ok(cr), Ok(cf)) = (fs::canonicalize(vault_root), fs::canonicalize(full)) {
        if let Ok(rel) = cf.strip_prefix(&cr) {
            return rel.to_string_lossy().replace('\\', "/");
        }
    }
    full.to_string_lossy().replace('\\', "/")
}

fn file_updated_at(path: &Path) -> i64 {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn note_title_from_path(rel_path: &str) -> String {
    Path::new(rel_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(rel_path)
        .to_string()
}

pub fn strip_code(content: &str) -> String {
    let without_fenced = fenced_code_regex().replace_all(content, " ");
    inline_code_regex().replace_all(&without_fenced, " ").into_owned()
}

pub fn extract_tags(content: &str) -> Vec<String> {
    let stripped = strip_code(content);
    let mut seen = HashSet::new();
    let mut tags = Vec::new();
    for cap in tag_regex().captures_iter(&stripped) {
        if let Some(m) = cap.get(1) {
            let tag = m.as_str().trim_end_matches('/').to_string();
            if !tag.is_empty() && !tag.chars().all(|c| c.is_ascii_digit()) {
                let lower = tag.to_lowercase();
                if seen.insert(lower) {
                    tags.push(tag);
                }
            }
        }
    }
    tags
}

pub fn extract_wiki_links(content: &str) -> Vec<String> {
    let stripped = strip_code(content);
    let mut seen = HashSet::new();
    let mut links = Vec::new();
    for cap in wikilink_regex().captures_iter(&stripped) {
        if let Some(m) = cap.get(1) {
            let target = m.as_str().trim().to_string();
            if !target.is_empty() && seen.insert(target.to_lowercase()) {
                links.push(target);
            }
        }
    }
    links
}

pub fn init_vault_if_empty(vault_root: &Path) -> Result<(), String> {
    validate_vault_root(vault_root)?;
    fs::create_dir_all(vault_root)
        .map_err(|e| format!("Не удалось создать папку хранилища: {e}"))?;

    let has_entries = fs::read_dir(vault_root)
        .map_err(|e| format!("Не удалось прочитать папку хранилища: {e}"))?
        .filter_map(|e| e.ok())
        .any(|e| {
            !e.file_name()
                .to_string_lossy()
                .starts_with('.')
        });

    if !has_entries {
        let welcome = r#"# Добро пожаловать в NotesReminder

Лёгкий и быстрый аналог Obsidian на **Rust + Tauri**. Все твои заметки хранятся в обычных `.md` файлах на диске.

## Основные возможности
- [x] Markdown-редактор с режимами **Редактирование / Сплит / Превью**
- [x] Внутренние ссылки вроде [[Настройка Telegram]] и [[Идеи и планы]]
- [x] Поиск по тексту (`Ctrl+K`) и фильтрация по тегам: #welcome #guide
- [ ] Создать первую задачу в **Task Manager** (список или Канбан)
- [ ] Добавить напоминание в **Календарь** с уведомлением на ПК и в Telegram

> Совет: кликай по ссылкам `[[...]]` прямо в режиме предпросмотра — если заметки ещё нет, она создастся автоматически.

## Горячие клавиши
- `Ctrl + K` — быстрый поиск по заметкам
- `Ctrl + N` — создать новую заметку
- `Ctrl + S` — сохранить текущую заметку
- `Ctrl + 1 / 2 / 3` — переключение между Заметками, Календарём и Задачами
"#;

        let telegram_guide = r#"# Настройка Telegram

Чтобы получать напоминания из календаря и задач прямо в Telegram (и отправлять заметки одной кнопкой):

1. Открой в Telegram бота `@BotFather` и выполни команду `/newbot`.
2. Скопируй выданный **Bot Token**.
3. Напиши своему новому боту любое сообщение (например, `/start`).
4. Узнай свой **Chat ID** через `@userinfobot` или `@RawDataBot`.
5. Открой вкладку **Настройки** слева внизу, вставь токен и Chat ID, включи отправку в Telegram и нажми **Проверить подключение**.

Вернуться назад: [[Добро пожаловать]]

#telegram #guide #settings
"#;

        let ideas = r#"# Идеи и планы

Эта заметка показывает форматирование Markdown и обратные ссылки.

## Пример кода
```rust
fn main() {
    println!("NotesReminder работает быстро на Rust!");
}
```

## Таблица приоритетов
| Область | Статус | Заметка |
| :--- | :--- | :--- |
| Заметки | Готово | [[Добро пожаловать]] |
| Telegram | Настроить | [[Настройка Telegram]] |

#plans #rust
"#;

        fs::write(vault_root.join("Добро пожаловать.md"), welcome)
            .map_err(|e| format!("Ошибка создания стартовой заметки: {e}"))?;
        fs::write(vault_root.join("Настройка Telegram.md"), telegram_guide)
            .map_err(|e| format!("Ошибка создания заметки Telegram: {e}"))?;
        fs::write(vault_root.join("Идеи и планы.md"), ideas)
            .map_err(|e| format!("Ошибка создания заметки Идеи: {e}"))?;
    }

    Ok(())
}

pub fn list_tree(vault_root: &Path) -> Result<Vec<VaultNode>, String> {
    validate_vault_root(vault_root)?;
    fs::create_dir_all(vault_root)
        .map_err(|e| format!("Не удалось открыть хранилище: {e}"))?;
    build_tree_recursive(vault_root, vault_root, 0)
}

fn build_tree_recursive(vault_root: &Path, dir: &Path, depth: usize) -> Result<Vec<VaultNode>, String> {
    if depth >= MAX_TREE_DEPTH {
        return Ok(Vec::new());
    }
    let mut dirs_vec = Vec::new();
    let mut files_vec = Vec::new();

    let entries = fs::read_dir(dir)
        .map_err(|e| format!("Ошибка чтения папки {}: {e}", dir.display()))?;

    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let rel = to_rel_string(vault_root, &path);
        if meta.is_dir() {
            let children = build_tree_recursive(vault_root, &path, depth + 1)?;
            dirs_vec.push(VaultNode {
                name,
                path: rel,
                is_dir: true,
                children,
                updated_at: None,
            });
        } else if meta.is_file()
            && path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("md"))
                .unwrap_or(false)
        {
            let title = note_title_from_path(&rel);
            files_vec.push(VaultNode {
                name: title,
                path: rel,
                is_dir: false,
                children: Vec::new(),
                updated_at: Some(file_updated_at(&path)),
            });
        }
    }

    dirs_vec.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    files_vec.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    dirs_vec.extend(files_vec);
    Ok(dirs_vec)
}

pub fn find_backlinks(vault_root: &Path, target_rel_path: &str) -> Vec<BacklinkInfo> {
    let target_title = note_title_from_path(target_rel_path).to_lowercase();
    let target_without_ext = target_rel_path
        .strip_suffix(".md")
        .unwrap_or(target_rel_path)
        .to_lowercase();

    let mut backlinks = Vec::new();
    for entry in WalkDir::new(vault_root)
        .max_depth(MAX_TREE_DEPTH)
        .follow_links(false)
        .into_iter()
        .filter_map(|e| e.ok())
    {
        if entry.path_is_symlink() {
            continue;
        }
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        if path.components().any(|c| c.as_os_str().to_string_lossy().starts_with('.')) {
            continue;
        }
        if !path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("md"))
            .unwrap_or(false)
        {
            continue;
        }
        let rel = to_rel_string(vault_root, path);
        if rel == target_rel_path {
            continue;
        }
        if let Ok(content) = read_md_file_limited(path) {
            let links = extract_wiki_links(&content);
            let matches = links.iter().any(|l| {
                let lower = l.to_lowercase();
                let clean = lower.strip_suffix(".md").unwrap_or(&lower);
                clean == target_title || clean == target_without_ext
            });
            if matches {
                let snippet = content
                    .lines()
                    .find(|line| line.to_lowercase().contains(&target_title))
                    .unwrap_or("")
                    .trim()
                    .chars()
                    .take(120)
                    .collect();
                backlinks.push(BacklinkInfo {
                    title: note_title_from_path(&rel),
                    path: rel,
                    snippet,
                });
            }
        }
    }
    backlinks.sort_by(|a, b| a.title.to_lowercase().cmp(&b.title.to_lowercase()));
    backlinks
}

pub fn read_note(vault_root: &Path, rel_path: &str) -> Result<NoteContent, String> {
    let full = safe_join(vault_root, rel_path)?;
    ensure_markdown_path(&full)?;
    if !full.exists() {
        return Err(format!("Заметка не найдена: {rel_path}"));
    }
    let content = read_md_file_limited(&full)?;
    let normalized = to_rel_string(vault_root, &full);
    let tags = extract_tags(&content);
    let wiki_links = extract_wiki_links(&content);
    let backlinks = find_backlinks(vault_root, &normalized);
    let updated_at = file_updated_at(&full);

    Ok(NoteContent {
        title: note_title_from_path(&normalized),
        path: normalized,
        content,
        tags,
        wiki_links,
        backlinks,
        updated_at,
    })
}

pub fn save_note(vault_root: &Path, rel_path: &str, content: &str) -> Result<NoteContent, String> {
    if content.len() as u64 > MAX_NOTE_SIZE {
        return Err("Размер заметки превышает допустимый лимит (10 МБ)".to_string());
    }
    let full = safe_join(vault_root, rel_path)?;
    ensure_markdown_path(&full)?;
    if let Ok(meta) = fs::symlink_metadata(&full) {
        if meta.file_type().is_symlink() {
            return Err("Символические ссылки в хранилище запрещены".to_string());
        }
    }
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Не удалось создать директорию: {e}"))?;
    }
    fs::write(&full, content).map_err(|e| format!("Ошибка сохранения заметки: {e}"))?;
    read_note(vault_root, rel_path)
}

pub fn create_note(vault_root: &Path, folder: &str, name: &str) -> Result<NoteContent, String> {
    let clean_name = sanitize_name_segment(name)?;
    let file_name = if clean_name.to_lowercase().ends_with(".md") {
        clean_name
    } else {
        format!("{clean_name}.md")
    };
    let rel_path = if folder.trim().is_empty() {
        file_name
    } else {
        format!("{}/{}", folder.trim().trim_matches('/'), file_name)
    };
    let full = safe_join(vault_root, &rel_path)?;
    ensure_markdown_path(&full)?;
    if full.exists() {
        return Err(format!("Заметка «{}» уже существует", note_title_from_path(&rel_path)));
    }
    let title = note_title_from_path(&rel_path);
    let initial = format!("# {title}\n\n");
    save_note(vault_root, &rel_path, &initial)
}

pub fn create_folder(vault_root: &Path, rel_path: &str) -> Result<(), String> {
    let clean_segments: Result<Vec<String>, String> = rel_path
        .trim()
        .replace('\\', "/")
        .split('/')
        .filter(|s| !s.is_empty())
        .map(sanitize_name_segment)
        .collect();
    let segments = clean_segments?;
    if segments.is_empty() {
        return Err("Имя папки не может быть пустым".to_string());
    }
    let joined_rel = segments.join("/");
    let full = safe_join(vault_root, &joined_rel)?;
    fs::create_dir_all(&full).map_err(|e| format!("Не удалось создать папку: {e}"))?;
    Ok(())
}

pub fn rename_item(vault_root: &Path, old_rel: &str, new_name: &str) -> Result<String, String> {
    let old_full = safe_join(vault_root, old_rel)?;
    let meta = fs::symlink_metadata(&old_full)
        .map_err(|_| "Файл или папка не найдены".to_string())?;
    if meta.file_type().is_symlink() {
        return Err("Символические ссылки в хранилище запрещены".to_string());
    }
    let clean_name = sanitize_name_segment(new_name)?;
    let final_name = if meta.is_file() && !clean_name.to_lowercase().ends_with(".md") {
        format!("{clean_name}.md")
    } else {
        clean_name
    };
    let parent = old_full
        .parent()
        .ok_or_else(|| "Недопустимый путь внутри хранилища".to_string())?;
    let parent_rel = to_rel_string(vault_root, parent);
    let new_rel = if parent_rel.is_empty() || parent == vault_root {
        final_name
    } else {
        format!("{parent_rel}/{final_name}")
    };
    let new_full = safe_join(vault_root, &new_rel)?;
    if new_full.exists() {
        return Err("Объект с таким именем уже существует".to_string());
    }
    fs::rename(&old_full, &new_full).map_err(|e| format!("Ошибка переименования: {e}"))?;
    Ok(to_rel_string(vault_root, &new_full))
}

pub fn delete_item(vault_root: &Path, rel_path: &str) -> Result<(), String> {
    let full = safe_join(vault_root, rel_path)?;
    let meta = fs::symlink_metadata(&full)
        .map_err(|_| "Объект не найден".to_string())?;
    if meta.file_type().is_symlink() {
        return Err("Символические ссылки в хранилище запрещены".to_string());
    }
    if meta.is_dir() {
        fs::remove_dir_all(&full).map_err(|e| format!("Ошибка удаления папки: {e}"))?;
    } else {
        ensure_markdown_path(&full)?;
        fs::remove_file(&full).map_err(|e| format!("Ошибка удаления заметки: {e}"))?;
    }
    Ok(())
}

pub fn resolve_wiki_link(vault_root: &Path, target: &str) -> Result<NoteContent, String> {
    let cleaned = target.trim().trim_end_matches(".md");
    let lower = cleaned.to_lowercase();

    for entry in WalkDir::new(vault_root)
        .max_depth(MAX_TREE_DEPTH)
        .follow_links(false)
        .into_iter()
        .filter_map(|e| e.ok())
    {
        if entry.path_is_symlink() {
            continue;
        }
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        if path.components().any(|c| c.as_os_str().to_string_lossy().starts_with('.')) {
            continue;
        }
        if !path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("md"))
            .unwrap_or(false)
        {
            continue;
        }
        let rel = to_rel_string(vault_root, path);
        let rel_no_ext = rel.strip_suffix(".md").unwrap_or(&rel).to_lowercase();
        let title = note_title_from_path(&rel).to_lowercase();
        if rel_no_ext == lower || title == lower {
            return read_note(vault_root, &rel);
        }
    }

    // Create automatically if not found (Obsidian behavior)
    let segments: Result<Vec<String>, String> = cleaned
        .replace('\\', "/")
        .split('/')
        .filter(|s| !s.is_empty())
        .map(sanitize_name_segment)
        .collect();
    let segments = segments?;
    if segments.is_empty() {
        return Err("Недопустимое имя заметки".to_string());
    }
    let file_path = format!("{}.md", segments.join("/"));
    let full = safe_join(vault_root, &file_path)?;
    ensure_markdown_path(&full)?;
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Ошибка создания папки: {e}"))?;
    }
    let title = note_title_from_path(&file_path);
    save_note(vault_root, &file_path, &format!("# {title}\n\n"))
}

pub fn search_notes(
    vault_root: &Path,
    query: &str,
    tag_filter: Option<&str>,
) -> Result<Vec<SearchResult>, String> {
    let q = query.trim().to_lowercase();
    let tag_f = tag_filter.map(|t| t.trim_start_matches('#').to_lowercase());
    let mut results = Vec::new();

    for entry in WalkDir::new(vault_root)
        .max_depth(MAX_TREE_DEPTH)
        .follow_links(false)
        .into_iter()
        .filter_map(|e| e.ok())
    {
        if entry.path_is_symlink() {
            continue;
        }
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        if path.components().any(|c| c.as_os_str().to_string_lossy().starts_with('.')) {
            continue;
        }
        if !path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("md"))
            .unwrap_or(false)
        {
            continue;
        }
        let rel = to_rel_string(vault_root, path);
        let title = note_title_from_path(&rel);
        let Ok(content) = read_md_file_limited(path) else {
            continue;
        };
        let tags = extract_tags(&content);

        if let Some(ref tf) = tag_f {
            if !tags.iter().any(|t| t.to_lowercase() == *tf) {
                continue;
            }
        }

        if !q.is_empty() {
            let title_hit = title.to_lowercase().contains(&q);
            let content_hit = content.to_lowercase().contains(&q);
            let tag_hit = tags.iter().any(|t| t.to_lowercase().contains(&q));
            if !title_hit && !content_hit && !tag_hit {
                continue;
            }
        }

        let snippet = if !q.is_empty() {
            content
                .lines()
                .find(|l| l.to_lowercase().contains(&q))
                .or_else(|| content.lines().find(|l| !l.trim().is_empty()))
                .unwrap_or("")
                .trim()
                .chars()
                .take(140)
                .collect()
        } else {
            content
                .lines()
                .find(|l| !l.trim().is_empty() && !l.trim().starts_with('#'))
                .or_else(|| content.lines().find(|l| !l.trim().is_empty()))
                .unwrap_or("")
                .trim()
                .chars()
                .take(140)
                .collect()
        };

        results.push(SearchResult {
            path: rel,
            title,
            snippet,
            tags,
        });
    }

    results.sort_by(|a, b| a.title.to_lowercase().cmp(&b.title.to_lowercase()));
    Ok(results)
}

pub fn list_all_tags(vault_root: &Path) -> Result<Vec<TagCount>, String> {
    let mut map: BTreeMap<String, usize> = BTreeMap::new();
    for entry in WalkDir::new(vault_root)
        .max_depth(MAX_TREE_DEPTH)
        .follow_links(false)
        .into_iter()
        .filter_map(|e| e.ok())
    {
        if entry.path_is_symlink() {
            continue;
        }
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        if path.components().any(|c| c.as_os_str().to_string_lossy().starts_with('.')) {
            continue;
        }
        if !path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("md"))
            .unwrap_or(false)
        {
            continue;
        }
        if let Ok(content) = read_md_file_limited(path) {
            for tag in extract_tags(&content) {
                *map.entry(tag.to_lowercase()).or_insert(0) += 1;
            }
        }
    }
    let mut tags: Vec<TagCount> = map
        .into_iter()
        .map(|(tag, count)| TagCount { tag, count })
        .collect();
    tags.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.tag.cmp(&b.tag)));
    Ok(tags)
}

pub fn list_all_notes_flat(vault_root: &Path) -> Result<Vec<String>, String> {
    let mut notes = Vec::new();
    for entry in WalkDir::new(vault_root)
        .max_depth(MAX_TREE_DEPTH)
        .follow_links(false)
        .into_iter()
        .filter_map(|e| e.ok())
    {
        if entry.path_is_symlink() {
            continue;
        }
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        if path.components().any(|c| c.as_os_str().to_string_lossy().starts_with('.')) {
            continue;
        }
        if path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("md"))
            .unwrap_or(false)
        {
            notes.push(to_rel_string(vault_root, path));
        }
    }
    notes.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()));
    Ok(notes)
}

pub fn list_notes_under_path(vault_root: &Path, rel_path: &str) -> Result<Vec<String>, String> {
    let full = safe_join(vault_root, rel_path)?;
    let meta = fs::symlink_metadata(&full)
        .map_err(|_| "Объект не найден".to_string())?;
    if meta.file_type().is_symlink() {
        return Err("Символические ссылки в хранилище запрещены".to_string());
    }
    if meta.is_file() {
        if full
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("md"))
            .unwrap_or(false)
        {
            return Ok(vec![to_rel_string(vault_root, &full)]);
        }
        return Ok(Vec::new());
    }

    let mut notes = Vec::new();
    for entry in WalkDir::new(&full)
        .max_depth(MAX_TREE_DEPTH)
        .follow_links(false)
        .into_iter()
        .filter_map(|e| e.ok())
    {
        if entry.path_is_symlink() {
            continue;
        }
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let rel = to_rel_string(vault_root, path);
        if Path::new(&rel)
            .components()
            .any(|c| c.as_os_str().to_string_lossy().starts_with('.'))
        {
            continue;
        }
        if path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("md"))
            .unwrap_or(false)
        {
            notes.push(rel);
        }
    }
    Ok(notes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_tags_and_wikilinks() {
        let md = r#"
# Heading should not be tag
Text with #rust and #Work/urgent, plus #12345
```
#code_tag and [[FakeLink]]
```
Inline `#inline` and [[Real Note]] and [[Folder/Sub Note|Alias]]
"#;
        let tags = extract_tags(md);
        assert_eq!(tags, vec!["rust", "Work/urgent"]);
        let links = extract_wiki_links(md);
        assert_eq!(links, vec!["Real Note", "Folder/Sub Note"]);
    }

    #[test]
    fn test_vault_crud_and_backlinks() {
        let root = std::env::temp_dir().join(format!("notes_rem_vault_{}", uuid::Uuid::new_v4()));
        init_vault_if_empty(&root).expect("init");
        let tree = list_tree(&root).expect("tree");
        assert!(tree.len() >= 3);

        let created = create_note(&root, "Work", "Test Note").expect("create");
        assert_eq!(created.path, "Work/Test Note.md");

        save_note(&root, "Work/Test Note.md", "# Test Note\nLink to [[Добро пожаловать]] #test")
            .expect("save");

        let welcome = read_note(&root, "Добро пожаловать.md").expect("read welcome");
        assert!(welcome.backlinks.iter().any(|b| b.path == "Work/Test Note.md"));

        let resolved = resolve_wiki_link(&root, "Auto Created").expect("resolve");
        assert_eq!(resolved.path, "Auto Created.md");

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn test_safe_join_blocks_traversal() {
        let root = Path::new("/tmp/vault");
        assert!(safe_join(root, "../etc/passwd").is_err());
        assert!(safe_join(root, "/etc/passwd").is_err());
        assert!(safe_join(root, "").is_err());
        assert!(safe_join(root, ".").is_err());
        assert!(safe_join(root, "./").is_err());
        assert!(safe_join(root, ".env").is_err());
        assert!(safe_join(root, "sub/.git/config").is_err());
        assert!(safe_join(root, "folder/note.md").is_ok());
    }

    #[test]
    fn test_security_guards_vault() {
        let root = std::env::temp_dir().join(format!("notes_rem_sec_{}", uuid::Uuid::new_v4()));
        init_vault_if_empty(&root).expect("init");

        // Cannot delete or rename vault root
        assert!(delete_item(&root, "").is_err());
        assert!(delete_item(&root, ".").is_err());
        assert!(rename_item(&root, "", "hacked").is_err());
        assert!(root.exists());

        // Cannot read or write non-markdown files
        assert!(save_note(&root, "script.sh", "#!/bin/sh").is_err());
        fs::write(root.join("secret.txt"), "topsecret").expect("write txt");
        assert!(read_note(&root, "secret.txt").is_err());
        assert!(delete_item(&root, "secret.txt").is_err());

        // Cannot use Windows reserved names
        assert!(create_note(&root, "", "CON").is_err());
        assert!(create_note(&root, "", "NUL.md").is_err());

        // Cannot use filesystem root or /etc as vault root
        assert!(validate_vault_root(Path::new("/")).is_err());
        assert!(validate_vault_root(Path::new("/etc")).is_err());

        // Symlink traversal blocked on Unix
        #[cfg(unix)]
        {
            let outside = std::env::temp_dir().join(format!("outside_{}.md", uuid::Uuid::new_v4()));
            fs::write(&outside, "# Outside Secret").expect("outside");
            std::os::unix::fs::symlink(&outside, root.join("link.md")).expect("symlink");
            assert!(read_note(&root, "link.md").is_err());
            assert!(save_note(&root, "link.md", "overwrite").is_err());
            assert!(delete_item(&root, "link.md").is_err());
            let _ = fs::remove_file(outside);
        }

        let _ = fs::remove_dir_all(root);
    }
}
