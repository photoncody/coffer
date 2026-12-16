//! Adding games to Steam, and playing them when Steam starts Coffer.
//!
//! A Steam shortcut starts a second Coffer process with
//! `--steam-launch "<server>#<game id>"`. That process opens only a small
//! status window: it syncs the saves, starts the game, waits for it and
//! uploads the saves, then exits. Steam sees the game as running for as
//! long as that process lives, and the game, started by it, gets Steam
//! Input and the overlay.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, Runtime, State, WebviewUrl, WebviewWindowBuilder, WindowEvent};

use crate::commands::ClientState;
use crate::installed::{self, InstalledGames};
use crate::platform;
use crate::steam::{self, ShortcutSpec, Steam};

type CommandResult<T> = Result<T, String>;

/// The label of the status window of a game started from Steam.
pub const LAUNCH_WINDOW: &str = "steam-launch";

/// What the UI shows about Steam.
#[derive(Debug, Default, Serialize)]
pub struct SteamInfo {
    /// Steam is installed.
    found: bool,
    running: bool,
    /// The account games are added to; `None` if nobody signed in yet.
    account: Option<String>,
    /// Games from the connected server that have a shortcut in that account.
    games: Vec<i64>,
}

/// Held while Coffer checks whether Steam is running and changes its
/// shortcuts, so two changes (or a change and a tidy) never overlap, and
/// until a restarted Steam is up, so the next change sees it running.
static CHANGING: LazyLock<Arc<tokio::sync::Mutex<()>>> = LazyLock::new(Arc::default);

fn find() -> Option<(Steam, PathBuf)> {
    platform::steam_install().map(|(root, exe)| (Steam::new(root), exe))
}

fn info_blocking(server: Option<String>) -> SteamInfo {
    let Some((steam, _)) = find() else { return SteamInfo::default() };
    let account = steam.current_account();
    let games = match (&account, &server) {
        (Some(account), Some(server)) => steam
            .shortcuts(account.id)
            .map(|s| s.coffer_keys())
            .unwrap_or_default()
            .iter()
            .filter_map(|key| {
                let (from, id) = steam::split_key(key)?;
                (from == server).then_some(id)
            })
            .collect(),
        _ => Vec::new(),
    };
    SteamInfo {
        found: true,
        running: platform::steam_running(),
        account: account.map(|a| a.name.unwrap_or_else(|| a.id.to_string())),
        games,
    }
}

async fn info(state: &ClientState) -> SteamInfo {
    let server = state.inner.lock().await.config.server_url.clone();
    tokio::task::spawn_blocking(move || info_blocking(server)).await.unwrap_or_default()
}

#[tauri::command]
pub async fn steam_status(state: State<'_, ClientState>) -> CommandResult<SteamInfo> {
    Ok(info(&state).await)
}

/// Keys of all installed games, or `None` when `installed.json` can't be
/// read: then no shortcut is removed, as every one would look orphaned.
fn installed_keys(state: &ClientState) -> Option<HashSet<String>> {
    match InstalledGames::try_load(state.games.installed.path()) {
        Ok(Some(games)) => Some(games.keys().cloned().collect()),
        Ok(None) => Some(HashSet::new()),
        Err(_) => None,
    }
}

fn coffer_exe() -> CommandResult<PathBuf> {
    std::env::current_exe().map_err(|e| format!("Coffer can't tell where its own program is: {e}"))
}

/// In every account: removes shortcuts of uninstalled games and points the
/// rest at this Coffer program. Only while Steam is closed.
fn tidy(steam: &Steam, keys: &HashSet<String>, exe: &std::path::Path) {
    for account in steam.accounts() {
        // A file Coffer can't read is left alone.
        if let Ok(mut shortcuts) = steam.shortcuts(account.id) {
            shortcuts.repair(keys, exe);
            let _ = shortcuts.save();
        }
    }
}

/// Tidies the shortcuts if Steam is installed and closed. Never asks
/// anything; used at startup and after an uninstall.
pub async fn tidy_if_closed(state: &ClientState) {
    let _changing = CHANGING.lock().await;
    let Some(keys) = installed_keys(state) else { return };
    let Ok(exe) = coffer_exe() else { return };
    let _ = tokio::task::spawn_blocking(move || {
        if let Some((steam, _)) = find()
            && !platform::steam_running()
        {
            tidy(&steam, &keys, &exe);
        }
    })
    .await;
}

/// Asks Steam to exit and waits until its process has ended, so it doesn't
/// overwrite the shortcuts on its way out. Steam clears its process id in
/// the registry before it has finished, so the process itself is watched.
async fn close_steam(steam_exe: &std::path::Path) -> CommandResult<()> {
    let pid = tokio::task::spawn_blocking(platform::steam_pid).await.ok().flatten();
    std::process::Command::new(steam_exe)
        .arg("-shutdown")
        .spawn()
        .map_err(|e| format!("Coffer couldn't ask Steam to close: {e}"))?;
    for _ in 0..120 {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let closed = tokio::task::spawn_blocking(move || {
            !platform::steam_running() && pid.is_none_or(|pid| !platform::process_alive(pid))
        })
        .await
        .unwrap_or(false);
        if closed {
            // Steam's helper processes may still be finishing; give them a moment.
            tokio::time::sleep(Duration::from_secs(1)).await;
            return Ok(());
        }
    }
    Err("Steam didn't close. Exit it yourself (Steam menu → Exit), then try again.".into())
}

/// Starts Steam again, keeping other changes out until it is running (or
/// 30 seconds have passed), so none of them writes while Steam starts.
fn start_steam(steam_exe: &std::path::Path, changing: tokio::sync::OwnedMutexGuard<()>) {
    if std::process::Command::new(steam_exe).spawn().is_err() {
        return;
    }
    tauri::async_runtime::spawn(async move {
        for _ in 0..60 {
            tokio::time::sleep(Duration::from_millis(500)).await;
            if tokio::task::spawn_blocking(platform::steam_running).await.unwrap_or(true) {
                break;
            }
        }
        drop(changing);
    });
}

async fn confirm<R: Runtime>(app: &AppHandle<R>, title: &str, message: String, ok: &str) -> bool {
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
    let (app, title, ok) = (app.clone(), title.to_string(), ok.to_string());
    tauri::async_runtime::spawn_blocking(move || {
        app.dialog()
            .message(message)
            .title(title)
            .kind(MessageDialogKind::Info)
            .buttons(MessageDialogButtons::OkCancelCustom(ok, "Cancel".to_string()))
            .blocking_show()
    })
    .await
    .unwrap_or(false)
}

/// A shortcut to add, with the cover for Steam's library.
struct Addition {
    spec: ShortcutSpec,
    cover: Option<(Vec<u8>, bool)>,
}

/// Closes Steam if needed (after asking), changes the shortcuts, tidies the
/// rest and starts Steam again. `Ok(false)` when the user kept Steam open.
async fn change<R: Runtime>(
    app: &AppHandle<R>,
    state: &ClientState,
    additions: Vec<Addition>,
    removals: Vec<String>,
) -> CommandResult<bool> {
    // Waits for any other change, including the "Close Steam?" question it
    // may be showing.
    let changing = CHANGING.clone().lock_owned().await;
    let (steam, steam_exe) = find().ok_or("Steam isn't installed on this PC.")?;
    let account = steam.current_account();
    if !additions.is_empty() && account.is_none() {
        return Err("Sign in to Steam on this PC once, then try again.".into());
    }
    let exe = coffer_exe()?;
    let was_running = tokio::task::spawn_blocking(platform::steam_running).await.unwrap_or(false);
    if was_running {
        let message = "Steam needs to close while Coffer changes its list of games. Coffer starts Steam again \
                       right afterwards."
            .to_string();
        if !confirm(app, "Close Steam?", message, "Close Steam").await {
            return Ok(false);
        }
        close_steam(&steam_exe).await?;
    }
    let keys = installed_keys(state);
    let result = tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        if let Some(account) = &account
            && !additions.is_empty()
        {
            let mut shortcuts = steam.shortcuts(account.id)?;
            for addition in &additions {
                let app_id = shortcuts.upsert(&addition.spec);
                if let Some((bytes, png)) = &addition.cover {
                    let _ = shortcuts.set_cover(app_id, bytes, *png);
                }
            }
            shortcuts.save()?;
        }
        if !removals.is_empty() {
            for account in steam.accounts() {
                // A file Coffer can't read is left alone.
                let Ok(mut shortcuts) = steam.shortcuts(account.id) else { continue };
                for key in &removals {
                    shortcuts.remove(key);
                }
                shortcuts.save()?;
            }
        }
        if let Some(keys) = &keys {
            tidy(&steam, keys, &exe);
        }
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())
    .and_then(|r| r.map_err(|e| format!("Steam's list of games couldn't be changed: {e:#}")));
    if was_running {
        start_steam(&steam_exe, changing);
    }
    result.map(|()| true)
}

/// Adds installed games from the connected server to Steam (or updates
/// their shortcuts).
#[tauri::command]
pub async fn add_to_steam<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, ClientState>,
    game_ids: Vec<i64>,
) -> CommandResult<SteamInfo> {
    let server = state.inner.lock().await.config.server_url.clone().ok_or("Not connected to a server.")?;
    let exe = coffer_exe()?;
    let mut additions = Vec::new();
    for id in game_ids {
        let game = state.games.installed.get(&server, id).await.ok_or("This game is not installed.")?;
        // Covers are fetched before Steam is closed, to keep that short.
        let cover = crate::commands::fetch_cover(&state, &format!("cover/{id}"))
            .await
            .ok()
            .map(|(content_type, bytes)| (bytes, content_type.contains("png")));
        additions.push(Addition {
            spec: ShortcutSpec {
                key: installed::key(&server, id),
                name: game.title.clone(),
                coffer_exe: exe.clone(),
                icon: crate::games::game_program(&game).ok().map(|(program, ..)| program),
            },
            cover,
        });
    }
    if !additions.is_empty() {
        change(&app, &state, additions, Vec::new()).await?;
    }
    Ok(info(&state).await)
}

#[tauri::command]
pub async fn remove_from_steam<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, ClientState>,
    game_id: i64,
) -> CommandResult<SteamInfo> {
    let server = state.inner.lock().await.config.server_url.clone().ok_or("Not connected to a server.")?;
    change(&app, &state, Vec::new(), vec![installed::key(&server, game_id)]).await?;
    Ok(info(&state).await)
}

/// What the status window of a game started from Steam shows.
#[derive(Debug, Clone, Default, Serialize)]
pub struct LaunchStatus {
    title: String,
    message: String,
    error: bool,
}

/// Present only in a Coffer process that Steam started to play a game.
pub struct Launcher(std::sync::Mutex<LaunchStatus>);

impl Launcher {
    fn set<R: Runtime>(&self, app: &AppHandle<R>, update: impl FnOnce(&mut LaunchStatus)) {
        let status = {
            let mut status = self.0.lock().unwrap();
            update(&mut status);
            status.clone()
        };
        let _ = app.emit_to(LAUNCH_WINDOW, "steam-launch-status", status);
    }

    /// Follows the save sync, showing the window while saves move.
    pub fn on_sync<R: Runtime>(&self, app: &AppHandle<R>, phase: &str, message: Option<&str>) {
        let text = match phase {
            "checking" => "Checking saves…",
            "downloading" => "Downloading saves…",
            "uploading" => "Uploading saves…",
            "error" => message.unwrap_or("Saves couldn't be synced."),
            _ => return,
        };
        let error = phase == "error";
        self.set(app, |s| {
            s.message = text.to_string();
            s.error = error;
        });
        if phase == "uploading" {
            show(app);
        }
    }
}

fn show<R: Runtime>(app: &AppHandle<R>) {
    if let Some(window) = app.get_webview_window(LAUNCH_WINDOW) {
        let _ = window.show();
    }
}

fn hide<R: Runtime>(app: &AppHandle<R>) {
    if let Some(window) = app.get_webview_window(LAUNCH_WINDOW) {
        let _ = window.hide();
    }
}

#[tauri::command]
pub fn steam_launch_status(launcher: State<'_, Launcher>) -> LaunchStatus {
    launcher.0.lock().unwrap().clone()
}

/// Runs this process as the launcher of one game: called at startup
/// instead of opening the main window.
pub fn start_launcher<R: Runtime>(app: &AppHandle<R>, key: String) -> tauri::Result<()> {
    app.manage(Launcher(std::sync::Mutex::new(LaunchStatus {
        title: "Coffer".into(),
        message: "Starting…".into(),
        error: false,
    })));
    let window = WebviewWindowBuilder::new(app, LAUNCH_WINDOW, WebviewUrl::App("index.html".into()))
        .title("Coffer")
        .inner_size(440.0, 150.0)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .always_on_top(true)
        .center()
        .build()?;
    // Closing the window only hides it: the game is still waited for and
    // its saves uploaded.
    let handle = window.clone();
    window.on_window_event(move |event| {
        if let WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            let _ = handle.hide();
        }
    });
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let code = match launch(&app, &key).await {
            Ok(()) => 0,
            Err(message) => {
                show_error(&app, message).await;
                1
            }
        };
        app.exit(code);
    });
    Ok(())
}

async fn show_error<R: Runtime>(app: &AppHandle<R>, message: String) {
    use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
    hide(app);
    let app = app.clone();
    let _ = tauri::async_runtime::spawn_blocking(move || {
        app.dialog().message(message).title("Coffer").kind(MessageDialogKind::Error).blocking_show()
    })
    .await;
}

async fn launch<R: Runtime>(app: &AppHandle<R>, key: &str) -> CommandResult<()> {
    let state = app.state::<ClientState>();
    let launcher = app.state::<Launcher>();
    let (server, game_id) =
        steam::split_key(key).ok_or("This Steam shortcut is damaged. Add the game to Steam again from Coffer.")?;
    // Without a device token saves can't sync, so the game isn't started.
    match state.connection().await {
        None => return Err("Coffer isn't connected to a server. Open Coffer and connect it first.".into()),
        Some((current, _)) if current != server => {
            return Err(format!("This shortcut is for a game on {server}, but Coffer is connected to {current}."));
        }
        Some(_) => {}
    }
    let game = state.games.installed.get(server, game_id).await.ok_or(
        "This game is no longer installed in Coffer. Its Steam shortcut is removed the next time Coffer starts \
         while Steam is closed.",
    )?;
    launcher.set(app, |s| {
        s.title = game.title.clone();
        s.message = if game.save_sync.enabled { "Checking saves…" } else { "Starting…" }.into();
    });
    let Some(started) = crate::games::start_game(app, &state, server, &game).await? else {
        return Ok(());
    };
    hide(app);
    crate::games::finish_game(app, server, game_id, started).await;
    // Leave an upload problem on screen for a moment; the saves are
    // uploaded the next time either way.
    if launcher.0.lock().unwrap().error {
        show(app);
        tokio::time::sleep(Duration::from_secs(6)).await;
    }
    Ok(())
}
