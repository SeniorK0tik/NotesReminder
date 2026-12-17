use crate::models::{CalendarEvent, Task};
use regex::Regex;
use serde::Serialize;
use std::sync::OnceLock;

#[derive(Serialize)]
struct SendMessageRequest<'a> {
    chat_id: &'a str,
    text: &'a str,
    parse_mode: &'a str,
}

fn bot_token_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\d{5,20}:[A-Za-z0-9_-]{20,100}$").expect("valid token regex"))
}

fn chat_id_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(-?\d{1,20}|@[A-Za-z0-9_]{5,64})$").expect("valid chat id regex"))
}

pub fn validate_bot_token(token: &str) -> Result<&str, String> {
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return Err("Укажите Bot Token в настройках Telegram".to_string());
    }
    if !bot_token_regex().is_match(trimmed) {
        return Err("Некорректный формат Telegram Bot Token".to_string());
    }
    Ok(trimmed)
}

pub fn validate_chat_id(chat_id: &str) -> Result<&str, String> {
    let trimmed = chat_id.trim();
    if trimmed.is_empty() {
        return Err("Укажите Chat ID в настройках Telegram".to_string());
    }
    if !chat_id_regex().is_match(trimmed) {
        return Err("Некорректный формат Telegram Chat ID".to_string());
    }
    Ok(trimmed)
}

pub fn escape_html(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

pub async fn send_message(token: &str, chat_id: &str, html_text: &str) -> Result<(), String> {
    let token = validate_bot_token(token)?;
    let chat_id = validate_chat_id(chat_id)?;

    let url = format!("https://api.telegram.org/bot{token}/sendMessage");
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(12))
        .build()
        .map_err(|e| format!("Ошибка HTTP клиента: {}", e.without_url()))?;

    let resp = client
        .post(&url)
        .json(&SendMessageRequest {
            chat_id,
            text: html_text,
            parse_mode: "HTML",
        })
        .send()
        .await
        .map_err(|e| format!("Не удалось подключиться к Telegram API: {}", e.without_url()))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        let safe_body: String = body.chars().take(300).collect();
        return Err(format!("Telegram API вернул ошибку {status}: {safe_body}"));
    }
    Ok(())
}

pub async fn test_connection(token: &str, chat_id: &str) -> Result<String, String> {
    let msg = "<b>NotesReminder</b>\n✅ Подключение к Telegram успешно настроено!\nНапоминания из календаря и задач будут приходить сюда.";
    send_message(token, chat_id, msg).await?;
    Ok("Тестовое сообщение успешно отправлено в Telegram!".to_string())
}

pub fn format_event_reminder(ev: &CalendarEvent) -> String {
    let time_str = ev
        .time
        .as_deref()
        .filter(|t| !t.is_empty())
        .map(|t| format!(" в {t}"))
        .unwrap_or_default();

    let mut text = format!(
        "📅 <b>Напоминание: {}</b>\n🕒 {}{}",
        escape_html(&ev.title),
        escape_html(&ev.date),
        escape_html(&time_str)
    );
    if !ev.description.trim().is_empty() {
        text.push_str(&format!("\n\n{}", escape_html(ev.description.trim())));
    }
    if let Some(ref note) = ev.linked_note {
        if !note.trim().is_empty() {
            text.push_str(&format!("\n\n📝 Заметка: <code>{}</code>", escape_html(note)));
        }
    }
    text
}

pub fn format_task_reminder(task: &Task) -> String {
    let priority_label = match task.priority.as_str() {
        "urgent" => "🔴 Срочный",
        "high" => "🟠 Высокий",
        "medium" => "🟡 Средний",
        _ => "🟢 Низкий",
    };
    let status_label = match task.status.as_str() {
        "done" => "Готово",
        "in_progress" => "В работе",
        _ => "К выполнению",
    };

    let mut text = format!(
        "✅ <b>Задача: {}</b>\nПриоритет: {} | Статус: {}",
        escape_html(&task.title),
        priority_label,
        status_label
    );
    if let Some(ref due) = task.due_date {
        if !due.is_empty() {
            text.push_str(&format!("\n📆 Дедлайн: {}", escape_html(due)));
        }
    }
    if !task.description.trim().is_empty() {
        text.push_str(&format!("\n\n{}", escape_html(task.description.trim())));
    }
    if !task.tags.is_empty() {
        let tags: Vec<String> = task.tags.iter().map(|t| format!("#{t}")).collect();
        text.push_str(&format!("\n\n🏷 {}", escape_html(&tags.join(" "))));
    }
    text
}

pub fn format_note_for_telegram(title: &str, content: &str) -> String {
    let header = format!("📝 <b>{}</b>\n\n", escape_html(title));
    let suffix = "\n\n<i>… (текст обрезан по лимиту Telegram)</i>";
    let max_body = 3900usize.saturating_sub(header.chars().count() + suffix.chars().count());

    let mut body = String::new();
    let mut char_count = 0usize;
    let mut truncated = false;
    for ch in content.trim().chars() {
        let escaped = match ch {
            '&' => "&amp;",
            '<' => "&lt;",
            '>' => "&gt;",
            _ => {
                if char_count + 1 > max_body {
                    truncated = true;
                    break;
                }
                body.push(ch);
                char_count += 1;
                continue;
            }
        };
        let esc_len = escaped.chars().count();
        if char_count + esc_len > max_body {
            truncated = true;
            break;
        }
        body.push_str(escaped);
        char_count += esc_len;
    }

    if truncated {
        format!("{header}{body}{suffix}")
    } else {
        format!("{header}{body}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_validate_telegram_inputs() {
        assert!(validate_bot_token("123456789:ABCDEFGHIJKLMNOPQRSTUVWXYZ1234").is_ok());
        assert!(validate_bot_token("123456789:abc/../../getUpdates").is_err());
        assert!(validate_bot_token("123456789:abc?foo=bar").is_err());
        assert!(validate_bot_token("invalid").is_err());

        assert!(validate_chat_id("123456789").is_ok());
        assert!(validate_chat_id("-1001234567890").is_ok());
        assert!(validate_chat_id("@my_channel").is_ok());
        assert!(validate_chat_id("12345&extra=1").is_err());
    }

    #[test]
    fn test_format_note_does_not_split_entities() {
        let content = "&".repeat(2000);
        let formatted = format_note_for_telegram("Test", &content);
        assert!(formatted.chars().count() <= 3950);
        assert!(!formatted.contains("&am\n"));
        assert!(!formatted.contains("&amp\n"));
    }
}
