use crate::models::{CalendarEvent, Task};
use serde::Serialize;

#[derive(Serialize)]
struct SendMessageRequest<'a> {
    chat_id: &'a str,
    text: &'a str,
    parse_mode: &'a str,
}

pub fn escape_html(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

pub async fn send_message(token: &str, chat_id: &str, html_text: &str) -> Result<(), String> {
    let token = token.trim();
    let chat_id = chat_id.trim();
    if token.is_empty() || chat_id.is_empty() {
        return Err("Укажите Bot Token и Chat ID в настройках Telegram".to_string());
    }

    let url = format!("https://api.telegram.org/bot{token}/sendMessage");
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(12))
        .build()
        .map_err(|e| format!("Ошибка HTTP клиента: {e}"))?;

    let resp = client
        .post(&url)
        .json(&SendMessageRequest {
            chat_id,
            text: html_text,
            parse_mode: "HTML",
        })
        .send()
        .await
        .map_err(|e| format!("Не удалось подключиться к Telegram API: {e}"))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!("Telegram API вернул ошибку {status}: {body}"));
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
    let escaped_body = escape_html(content.trim());
    let max_body = 3900usize.saturating_sub(header.len());
    let body: String = if escaped_body.chars().count() > max_body {
        let truncated: String = escaped_body.chars().take(max_body).collect();
        format!("{truncated}\n\n<i>… (текст обрезан по лимиту Telegram)</i>")
    } else {
        escaped_body
    };
    format!("{header}{body}")
}
