use crate::db::Db;
use crate::models::ReminderNotification;
use crate::telegram;
use chrono::Local;
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Emitter};
use tauri_plugin_notification::NotificationExt;

pub fn start_scheduler(app: AppHandle, db: Arc<Db>) {
    tauri::async_runtime::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(15));
        loop {
            interval.tick().await;
            check_and_dispatch(&app, &db).await;
        }
    });
}

async fn check_and_dispatch(app: &AppHandle, db: &Arc<Db>) {
    let Ok(settings) = db.get_settings() else {
        return;
    };
    let now = Local::now().naive_local();

    // 1. Due calendar events
    if let Ok(events) = db.get_due_events(now) {
        for ev in events {
            let _ = db.mark_event_notified(&ev.id);

            let time_part = ev
                .time
                .as_deref()
                .filter(|t| !t.is_empty())
                .map(|t| format!(" ({t})"))
                .unwrap_or_default();
            let title = format!("📅 {}{}", ev.title, time_part);
            let body = if ev.description.trim().is_empty() {
                format!("Событие на {}", ev.date)
            } else {
                ev.description.clone()
            };

            if ev.notify_pc && settings.pc_notifications_enabled {
                let _ = app
                    .notification()
                    .builder()
                    .title(&title)
                    .body(&body)
                    .show();
            }

            let mut telegram_sent = false;
            if ev.notify_telegram
                && settings.telegram_enabled
                && !settings.telegram_bot_token.trim().is_empty()
                && !settings.telegram_chat_id.trim().is_empty()
            {
                let html = telegram::format_event_reminder(&ev);
                if telegram::send_message(
                    &settings.telegram_bot_token,
                    &settings.telegram_chat_id,
                    &html,
                )
                .await
                .is_ok()
                {
                    telegram_sent = true;
                }
            }

            let _ = app.emit(
                "reminder-triggered",
                ReminderNotification {
                    kind: "event".to_string(),
                    id: ev.id,
                    title,
                    body,
                    telegram_sent,
                },
            );
        }
    }

    // 2. Due tasks
    if let Ok(tasks) = db.get_due_tasks(now) {
        for task in tasks {
            let _ = db.mark_task_notified(&task.id);

            let title = format!("✅ Задача: {}", task.title);
            let body = if task.description.trim().is_empty() {
                "Пора заняться этой задачей".to_string()
            } else {
                task.description.clone()
            };

            if task.notify_pc && settings.pc_notifications_enabled {
                let _ = app
                    .notification()
                    .builder()
                    .title(&title)
                    .body(&body)
                    .show();
            }

            let mut telegram_sent = false;
            if task.notify_telegram
                && settings.telegram_enabled
                && !settings.telegram_bot_token.trim().is_empty()
                && !settings.telegram_chat_id.trim().is_empty()
            {
                let html = telegram::format_task_reminder(&task);
                if telegram::send_message(
                    &settings.telegram_bot_token,
                    &settings.telegram_chat_id,
                    &html,
                )
                .await
                .is_ok()
                {
                    telegram_sent = true;
                }
            }

            let _ = app.emit(
                "reminder-triggered",
                ReminderNotification {
                    kind: "task".to_string(),
                    id: task.id,
                    title,
                    body,
                    telegram_sent,
                },
            );
        }
    }
}
