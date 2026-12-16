//! Save sync in the app: runs the checks around Play, asks the user when
//! both sides changed, and reports progress to the UI as `save-sync`
//! events.

use std::path::PathBuf;

use coffer_core::api::SaveSnapshot;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, Runtime, State};

use crate::commands::ClientState;
use crate::installed::InstalledGame;
use crate::saves::sync::{After, Before, Sync, SyncState, backups_dir};

type CommandResult<T> = Result<T, String>;

#[derive(Debug, Clone, Serialize)]
pub struct SyncEvent {
    pub game_id: i64,
    /// `checking`, `downloading`, `uploading`, `done` or `error`.
    pub phase: &'static str,
    pub message: Option<String>,
}

fn emit<R: Runtime>(app: &AppHandle<R>, game_id: i64, phase: &'static str, message: Option<String>) {
    if let Some(launcher) = app.try_state::<crate::steamcmd::Launcher>() {
        launcher.on_sync(app, phase, message.as_deref());
    }
    let _ = app.emit("save-sync", SyncEvent { game_id, phase, message });
}

enum Choice {
    First,
    Second,
    Later,
}

/// A native dialog with two choices and a way out.
async fn ask<R: Runtime>(
    app: &AppHandle<R>,
    title: &str,
    message: String,
    first: &str,
    second: &str,
    later: &str,
) -> Choice {
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind, MessageDialogResult};
    let (app, title, first, second, later) =
        (app.clone(), title.to_string(), first.to_string(), second.to_string(), later.to_string());
    tauri::async_runtime::spawn_blocking(move || {
        let mut dialog = app
            .dialog()
            .message(message)
            .title(title)
            .kind(MessageDialogKind::Warning)
            .buttons(MessageDialogButtons::YesNoCancelCustom(first.clone(), second.clone(), later));
        // In front of the status window of a game started from Steam.
        if let Some(window) = app.get_webview_window(crate::steamcmd::LAUNCH_WINDOW) {
            let _ = window.show();
            dialog = dialog.parent(&window);
        }
        let result = dialog.blocking_show_with_result();
        match result {
            MessageDialogResult::Yes => Choice::First,
            MessageDialogResult::No => Choice::Second,
            MessageDialogResult::Custom(label) if label == first => Choice::First,
            MessageDialogResult::Custom(label) if label == second => Choice::Second,
            _ => Choice::Later,
        }
    })
    .await
    .unwrap_or(Choice::Later)
}

async fn confirm<R: Runtime>(app: &AppHandle<R>, title: &str, message: String, ok: &str) -> bool {
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
    let (app, title, ok) = (app.clone(), title.to_string(), ok.to_string());
    tauri::async_runtime::spawn_blocking(move || {
        let mut dialog = app
            .dialog()
            .message(message)
            .title(title)
            .kind(MessageDialogKind::Warning)
            .buttons(MessageDialogButtons::OkCancelCustom(ok, "Cancel".to_string()));
        if let Some(window) = app.get_webview_window(crate::steamcmd::LAUNCH_WINDOW) {
            let _ = window.show();
            dialog = dialog.parent(&window);
        }
        dialog.blocking_show()
    })
    .await
    .unwrap_or(false)
}

fn ago(unix: i64) -> String {
    let seconds = (crate::install::now() - unix).max(0);
    match seconds {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", seconds / 60),
        3600..=86_399 => format!("{} h ago", seconds / 3600),
        _ => format!("{} days ago", seconds / 86_400),
    }
}

fn describe(snapshot: &SaveSnapshot) -> String {
    format!("{} ({})", snapshot.device_name.as_deref().unwrap_or("another device"), ago(snapshot.created_at))
}

/// What a sync of one game needs; `None` when not connected.
async fn context(state: &ClientState) -> Option<(String, String, String)> {
    let (server, token) = state.connection().await?;
    let device = state.inner.lock().await.config.device_name.clone().unwrap_or_else(|| "this PC".into());
    Some((server, token, device))
}

fn make_sync<'a>(
    state: &'a ClientState,
    server: &'a str,
    token: &'a str,
    device: &'a str,
    game: &InstalledGame,
) -> Sync<'a> {
    Sync {
        http: &state.http,
        server,
        token,
        game_id: game.game_id,
        device_name: device,
        env: crate::platform::save_environment(&game.install_dir),
        work_dir: state.games.data_dir.join("save-work"),
        backups_dir: backups_dir(&state.games.data_dir.join("save-backups"), server, game.game_id),
    }
}

async fn store_state(state: &ClientState, server: &str, game_id: i64, sync: SyncState) {
    let _ = state
        .games
        .installed
        .update(|installed| {
            if let Some(record) = installed.get_mut(server, game_id) {
                record.save_sync = sync;
            }
        })
        .await;
}

/// Runs before the game starts. Returns `Err` when the user chose not to
/// play.
pub async fn before_launch<R: Runtime>(
    app: &AppHandle<R>,
    state: &ClientState,
    game: &InstalledGame,
) -> CommandResult<()> {
    if !game.save_sync.enabled {
        return Ok(());
    }
    let Some((server, token, device)) = context(state).await else { return Ok(()) };
    let id = game.game_id;
    let sync = make_sync(state, &server, &token, &device, game);
    let mut sync_state = game.save_sync.clone();
    emit(app, id, "checking", None);
    let result = sync.before_play(&mut sync_state).await;
    let outcome = match result {
        Ok(Before::NotConfigured) | Ok(Before::UpToDate) => {
            emit(app, id, "done", None);
            Ok(())
        }
        Ok(Before::Restored(snapshot)) => {
            emit(app, id, "done", Some(format!("Saves from {} were downloaded.", describe(&snapshot))));
            Ok(())
        }
        Ok(Before::Conflict(head)) => {
            let message = format!(
                "{title}: the server has newer saves from {from}, and the saves on this PC also changed since they \
                 were last synced.\n\nWhich saves do you want to play with? Nothing is lost either way: the server \
                 keeps older versions, and this PC's saves are backed up before they are replaced.",
                title = game.title,
                from = describe(&head),
            );
            match ask(
                app,
                "Saves changed in two places",
                message,
                "Use the server's saves",
                "Keep this PC's saves",
                "Cancel",
            )
            .await
            {
                Choice::First => {
                    emit(app, id, "downloading", None);
                    let restored = async {
                        let config = sync.config().await?;
                        let local = sync.local(&config).await?;
                        sync.restore(&head, &local, &mut sync_state).await
                    }
                    .await;
                    match restored {
                        Ok(()) => {
                            emit(app, id, "done", Some(format!("Saves from {} were downloaded.", describe(&head))));
                            Ok(())
                        }
                        Err(e) => {
                            emit(app, id, "error", Some(format!("Downloading the saves failed: {e:#}")));
                            Err(format!("Downloading the saves failed: {e:#}"))
                        }
                    }
                }
                Choice::Second => {
                    sync_state.force_next_upload = true;
                    emit(app, id, "done", Some("Keeping this PC's saves; they are uploaded after you play.".into()));
                    Ok(())
                }
                Choice::Later => {
                    emit(app, id, "done", None);
                    Err("cancelled".into())
                }
            }
        }
        Err(e) => {
            let message = format!(
                "Coffer couldn't check {}'s saves with the server:\n{e:#}\n\nPlay anyway? Your saves are uploaded the \
                 next time the server can be reached.",
                game.title
            );
            if confirm(app, "Saves not checked", message, "Play anyway").await {
                emit(app, id, "error", Some("Saves were not checked; they are uploaded next time.".into()));
                Ok(())
            } else {
                emit(app, id, "done", None);
                Err("cancelled".into())
            }
        }
    };
    store_state(state, &server, id, sync_state).await;
    outcome
}

/// Uploads after the game closed (or on request), asking the user when
/// another device uploaded in the meantime.
pub async fn upload<R: Runtime>(
    app: &AppHandle<R>,
    state: &ClientState,
    game: &InstalledGame,
) -> CommandResult<String> {
    let Some((server, token, device)) = context(state).await else {
        return Err("This computer is not connected to a server.".into());
    };
    let id = game.game_id;
    let sync = make_sync(state, &server, &token, &device, game);
    let mut sync_state = game.save_sync.clone();
    emit(app, id, "uploading", None);
    let mut result = sync.upload(&mut sync_state, false).await;
    if let Ok(After::Conflict(head)) = &result {
        let message = format!(
            "While {title} was being played here, {from} uploaded other saves to the server.\n\nKeep this PC's saves \
             (they become the newest version; the other saves stay on the server as an older version), or switch \
             to the server's saves (this PC's saves are backed up first)?",
            title = game.title,
            from = describe(head),
        );
        let head = head.clone();
        result = match ask(
            app,
            "Saves changed in two places",
            message,
            "Keep this PC's saves",
            "Use the server's saves",
            "Decide later",
        )
        .await
        {
            Choice::First => sync.upload(&mut sync_state, true).await,
            Choice::Second => {
                let restored = async {
                    let config = sync.config().await?;
                    let local = sync.local(&config).await?;
                    sync.restore(&head, &local, &mut sync_state).await
                }
                .await;
                restored.map(|()| After::Unchanged)
            }
            Choice::Later => Ok(After::Conflict(head)),
        };
    }
    store_state(state, &server, id, sync_state).await;
    let message = match result {
        Ok(After::Uploaded(snapshot)) => match snapshot.file_count {
            1 => "Saves uploaded (1 file).".to_string(),
            n => format!("Saves uploaded ({n} files)."),
        },
        Ok(After::Unchanged) => "Saves are up to date.".to_string(),
        Ok(After::NotConfigured) => "Coffer doesn't know where this game keeps its saves.".to_string(),
        Ok(After::Conflict(_)) => "Not synced yet: you'll be asked again before the next play.".to_string(),
        Err(e) => {
            let message = format!("Saves couldn't be uploaded: {e:#}. They are uploaded the next time you play.");
            emit(app, id, "error", Some(message.clone()));
            return Err(message);
        }
    };
    emit(app, id, "done", Some(message.clone()));
    Ok(message)
}

/// Called when the game has exited.
pub async fn after_exit<R: Runtime>(app: &AppHandle<R>, server: &str, game_id: i64) {
    let state = app.state::<ClientState>();
    let Some(game) = state.games.installed.get(server, game_id).await else { return };
    if game.save_sync.enabled {
        let _ = upload(app, &state, &game).await;
    }
}

async fn installed(state: &ClientState, game_id: i64) -> CommandResult<(String, InstalledGame)> {
    let server = state.inner.lock().await.config.server_url.clone().ok_or("Not connected to a server.")?;
    let game = state.games.installed.get(&server, game_id).await.ok_or("This game is not installed.")?;
    Ok((server, game))
}

/// Marks the game busy (as if running) for the duration of a manual sync,
/// so it can't be started, uninstalled or synced twice meanwhile.
fn claim(state: &ClientState, server: &str, game_id: i64) -> CommandResult<()> {
    if !state.games.busy.claim(server, game_id) {
        return Err("The game is running or its saves are being synced. Try again when it is done.".into());
    }
    Ok(())
}

fn release(state: &ClientState, server: &str, game_id: i64) {
    state.games.busy.release(server, game_id);
}

#[tauri::command]
pub async fn set_save_sync(state: State<'_, ClientState>, game_id: i64, enabled: bool) -> CommandResult<()> {
    let (server, game) = installed(&state, game_id).await?;
    let mut sync = game.save_sync;
    sync.enabled = enabled;
    store_state(&state, &server, game_id, sync).await;
    Ok(())
}

#[tauri::command]
pub async fn sync_saves_now<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, ClientState>,
    game_id: i64,
) -> CommandResult<String> {
    let (server, game) = installed(&state, game_id).await?;
    claim(&state, &server, game_id)?;
    let result = upload(&app, &state, &game).await;
    release(&state, &server, game_id);
    result
}

/// Replaces this PC's saves with a chosen server version (the UI asks
/// first). They are backed up locally before.
#[tauri::command]
pub async fn restore_save_version<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, ClientState>,
    game_id: i64,
    snapshot_id: i64,
) -> CommandResult<()> {
    let (server, game) = installed(&state, game_id).await?;
    claim(&state, &server, game_id)?;
    let result = restore_version(&app, &state, &server, &game, snapshot_id).await;
    release(&state, &server, game_id);
    result
}

async fn restore_version<R: Runtime>(
    app: &AppHandle<R>,
    state: &ClientState,
    server: &str,
    game: &InstalledGame,
    snapshot_id: i64,
) -> CommandResult<()> {
    let game_id = game.game_id;
    let (_, token, device) = context(state).await.ok_or("This computer is not connected to a server.")?;
    let sync = make_sync(state, server, &token, &device, game);
    let list = sync.list().await.map_err(|e| format!("{e:#}"))?;
    let snapshot =
        list.snapshots.iter().find(|s| s.id == snapshot_id).cloned().ok_or("That version no longer exists.")?;
    let config = sync.config().await.map_err(|e| format!("{e:#}"))?;
    let local = sync.local(&config).await.map_err(|e| format!("{e:#}"))?;
    let mut sync_state = game.save_sync.clone();
    emit(app, game_id, "downloading", None);
    match sync.restore(&snapshot, &local, &mut sync_state).await {
        Ok(()) => {
            // An older version was chosen on purpose: keep it on the next
            // Play, and let the next upload make it the newest version.
            sync_state.force_next_upload = list.head.is_some_and(|h| h.id != snapshot.id);
            store_state(state, server, game_id, sync_state).await;
            emit(app, game_id, "done", Some(format!("Restored the saves from {}.", describe(&snapshot))));
            Ok(())
        }
        Err(e) => {
            emit(app, game_id, "error", Some(format!("Restoring failed: {e:#}")));
            Err(format!("{e:#}"))
        }
    }
}

/// Opens the folder where this PC's saves are backed up before being
/// replaced.
#[tauri::command]
pub async fn open_save_backups(state: State<'_, ClientState>, game_id: i64) -> CommandResult<()> {
    let (server, _) = installed(&state, game_id).await?;
    let dir: PathBuf = backups_dir(&state.games.data_dir.join("save-backups"), &server, game_id);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    open::that_detached(&dir).map_err(|e| e.to_string())
}
