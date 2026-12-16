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

use tauri::Manager;

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let state = commands::ClientState::load(app.handle())?;
            app.manage(state);
            games::start_worker(app.handle());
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
        ])
        .run(tauri::generate_context!())
        .expect("error while running Coffer");
}
