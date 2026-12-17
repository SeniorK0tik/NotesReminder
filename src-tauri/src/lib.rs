mod commands;
mod db;
mod models;
mod scheduler;
mod sync;
mod telegram;
mod vault;

use commands::AppState;
use db::Db;
use std::path::PathBuf;
use std::sync::Arc;
use sync::SyncManager;
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Emitter, Manager, WindowEvent};

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_notification::init())
        .setup(|app| {
            let app_data_dir = app
                .path()
                .app_data_dir()
                .unwrap_or_else(|_| {
                    dirs::data_local_dir()
                        .unwrap_or_else(|| PathBuf::from("."))
                        .join("notes-reminder")
                });
            let db_path = app_data_dir.join("notes_reminder.db");
            let db = Arc::new(
                Db::open(&db_path).map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?,
            );

            if let Ok(settings) = db.get_settings() {
                let _ = vault::init_vault_if_empty(&PathBuf::from(&settings.vault_path));
            }

            // Start background reminder scheduler (PC + Telegram)
            scheduler::start_scheduler(app.handle().clone(), Arc::clone(&db));

            // Start sync manager (LAN server + background auto-sync)
            let sync_manager = Arc::new(SyncManager::new());
            sync::start_auto_sync_loop(
                app.handle().clone(),
                Arc::clone(&db),
                Arc::clone(&sync_manager),
            );

            // Register state
            app.manage(AppState {
                db: Arc::clone(&db),
                sync: sync_manager,
            });

            // Setup System Tray
            let show_item = MenuItem::with_id(app, "show", "Открыть NotesReminder", true, None::<&str>)?;
            let new_note_item = MenuItem::with_id(app, "new_note", "Новая заметка", true, None::<&str>)?;
            let new_task_item = MenuItem::with_id(app, "new_task", "Новая задача", true, None::<&str>)?;
            let sep = PredefinedMenuItem::separator(app)?;
            let quit_item = MenuItem::with_id(app, "quit", "Выход", true, None::<&str>)?;
            let tray_menu = Menu::with_items(app, &[&show_item, &new_note_item, &new_task_item, &sep, &quit_item])?;

            let tray_icon = Image::from_bytes(include_bytes!("../icons/32x32.png"))
                .expect("valid embedded tray icon");

            let _tray = TrayIconBuilder::with_id("main-tray")
                .icon(tray_icon)
                .tooltip("NotesReminder — Заметки, Календарь и Задачи")
                .menu(&tray_menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "show" => {
                        if let Some(w) = app.get_webview_window("main") {
                            let _ = w.show();
                            let _ = w.unminimize();
                            let _ = w.set_focus();
                        }
                    }
                    "new_note" => {
                        if let Some(w) = app.get_webview_window("main") {
                            let _ = w.show();
                            let _ = w.set_focus();
                            let _ = app.emit("tray-action", "new_note");
                        }
                    }
                    "new_task" => {
                        if let Some(w) = app.get_webview_window("main") {
                            let _ = w.show();
                            let _ = w.set_focus();
                            let _ = app.emit("tray-action", "new_task");
                        }
                    }
                    "quit" => {
                        app.exit(0);
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        let app = tray.app_handle();
                        if let Some(w) = app.get_webview_window("main") {
                            if w.is_visible().unwrap_or(false) {
                                let _ = w.set_focus();
                            } else {
                                let _ = w.show();
                                let _ = w.unminimize();
                                let _ = w.set_focus();
                            }
                        }
                    }
                })
                .build(app)?;

            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                let state = window.state::<AppState>();
                let minimize_to_tray = state
                    .db
                    .get_settings()
                    .map(|s| s.minimize_to_tray)
                    .unwrap_or(true);
                if minimize_to_tray {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_settings,
            commands::save_settings,
            commands::get_vault_tree,
            commands::list_all_notes,
            commands::read_note,
            commands::save_note,
            commands::create_note,
            commands::create_folder,
            commands::rename_item,
            commands::delete_item,
            commands::resolve_wiki_link,
            commands::search_notes,
            commands::list_tags,
            commands::list_tasks,
            commands::upsert_task,
            commands::move_task,
            commands::delete_task,
            commands::list_events,
            commands::upsert_event,
            commands::delete_event,
            commands::test_telegram,
            commands::test_pc_notification,
            commands::send_note_to_telegram,
            commands::send_task_to_telegram,
            commands::send_event_to_telegram,
            commands::get_sync_settings,
            commands::save_sync_settings,
            commands::get_sync_status,
            commands::generate_lan_secret,
            commands::test_github_sync,
            commands::sync_github_now,
            commands::discover_lan_peers,
            commands::ping_lan_peer,
            commands::sync_lan_peer_now,
            commands::sync_all_now,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
