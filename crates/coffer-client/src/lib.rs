//! The Coffer desktop client.
//!
//! The window shows the same web UI as the server, bundled into the app.
//! The UI never talks to the server itself: it calls the commands in
//! [`commands`] and [`games`], which add the device token. The token stays
//! in this process and in the OS credential store.

mod commands;
mod config;
mod dialogs;
mod games;
pub mod install;
pub mod installed;
mod modcmd;
pub mod mods;
pub mod platform;
pub mod saves;
mod savesync;
mod secrets;
pub mod steam;
mod steamcmd;
mod updates;

use tauri::Manager;

pub fn run() {
    // Started by a Steam shortcut: play that one game, then exit.
    let steam_launch = steam::launch_key(std::env::args());
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(move |app| {
            let state = commands::ClientState::load(app.handle())?;
            app.manage(updates::Updates::new(state.inner.blocking_lock().config.auto_update));
            app.manage(state);
            app.manage(dialogs::Questions::default());
            if let Some(key) = steam_launch.clone() {
                steamcmd::start_launcher(app.handle(), key)?;
                return Ok(());
            }
            let config = app.config().app.windows.iter().find(|w| w.label == dialogs::MAIN_WINDOW).cloned();
            if let Some(config) = config {
                tauri::WebviewWindowBuilder::from_config(app.handle(), &config)?.build()?;
            }
            games::start_worker(app.handle());
            updates::start(app.handle());
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                steamcmd::tidy_if_closed(&handle.state::<commands::ClientState>()).await;
            });
            Ok(())
        })
        .on_window_event(|window, event| {
            // Questions the main window was showing can't be answered any more.
            if window.label() == dialogs::MAIN_WINDOW && matches!(event, tauri::WindowEvent::Destroyed) {
                window.state::<dialogs::Questions>().cancel_all();
            }
        })
        .register_asynchronous_uri_scheme_protocol("cofferimg", commands::image_protocol)
        .invoke_handler(tauri::generate_handler![
            commands::client_info,
            commands::pair_start,
            commands::pair_poll,
            commands::pair_cancel,
            commands::api_request,
            commands::disconnect,
            commands::open_url,
            dialogs::open_questions,
            dialogs::answer_question,
            games::install_game,
            games::cancel_install,
            games::install_jobs,
            games::dismiss_install,
            games::installed_games,
            games::launch_game,
            games::uninstall_game,
            games::game_executables,
            games::set_game_launch,
            games::reset_game_launch,
            games::refresh_game_launch,
            games::browse_game_executable,
            games::open_game_folder,
            games::client_settings,
            games::choose_install_dir,
            games::set_keep_archives,
            games::open_archives_folder,
            games::cached_archive_info,
            games::delete_cached_archive,
            games::locate_installed_game,
            modcmd::install_mod,
            modcmd::remove_mod,
            savesync::set_save_sync,
            savesync::sync_saves_now,
            savesync::restore_save_version,
            savesync::open_save_backups,
            steamcmd::steam_status,
            steamcmd::add_to_steam,
            steamcmd::remove_from_steam,
            steamcmd::steam_launch_status,
            updates::update_status,
            updates::check_for_updates,
            updates::install_update,
            updates::set_auto_update,
            updates::postpone_update,
            updates::open_release_page,
        ])
        .build(tauri::generate_context!())
        .expect("error while running Coffer")
        .run(|app, event| {
            if matches!(event, tauri::RunEvent::Exit) {
                updates::on_exit(app);
            }
        });
}
