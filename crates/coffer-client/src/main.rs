//! The Coffer desktop client.
//!
//! The window shows the same web UI as the server, bundled into the app.
//! The UI never talks to the server itself: it calls the commands in
//! [`commands`], which add the device token. The token stays in this
//! process and in the OS credential store.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod config;
mod secrets;

use tauri::Manager;

fn main() {
    tauri::Builder::default()
        .setup(|app| {
            let state = commands::ClientState::load(app.handle())?;
            app.manage(state);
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
        ])
        .run(tauri::generate_context!())
        .expect("error while running Coffer");
}
