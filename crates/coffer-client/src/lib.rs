//! The Coffer desktop client.
//!
//! The window shows the same web UI as the server, bundled into the app.
//! The UI never talks to the server itself: it calls the commands in
//! [`commands`] and [`games`], which add the device token. The token stays
//! in this process and in the OS credential store.

mod commands;
mod config;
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

use tauri::Manager;

pub fn run() {
    // Started by a Steam shortcut: play that one game, then exit.
    let steam_launch = steam::launch_key(std::env::args());
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(move |app| {
            let state = commands::ClientState::load(app.handle())?;
            app.manage(state);
            if let Some(key) = steam_launch.clone() {
                steamcmd::start_launcher(app.handle(), key)?;
                return Ok(());
            }
            let config = app.config().app.windows.iter().find(|w| w.label == "main").cloned();
            if let Some(config) = config {
                tauri::WebviewWindowBuilder::from_config(app.handle(), &config)?.build()?;
            }
            games::start_worker(app.handle());
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                steamcmd::tidy_if_closed(&handle.state::<commands::ClientState>()).await;
            });
            Ok(())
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
            commands::confirm_dialog,
            games::install_game,
            games::cancel_install,
            games::install_jobs,
            games::dismiss_install,
            games::installed_games,
            games::launch_game,
            games::uninstall_game,
            games::game_executables,
            games::set_game_launch,
            games::open_game_folder,
            games::client_settings,
            games::choose_install_dir,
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
        ])
        .run(tauri::generate_context!())
        .expect("error while running Coffer");
}
