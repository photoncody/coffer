//! Commands for installing, updating and removing mods. Progress goes to
//! the UI as `mod-progress` events.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use coffer_core::api::{ModInfo, is_safe_target_dir};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Runtime, State};

use crate::commands::ClientState;
use crate::install::download::Download;
use crate::install::extract;
use crate::installed::InstalledGame;
use crate::mods::{self, InstalledMod};

type CommandResult<T> = Result<T, String>;

#[derive(Debug, Clone, Serialize)]
struct ModProgress {
    game_id: i64,
    mod_id: i64,
    /// `downloading`, `installing`, `removing`, `done` or `error`.
    phase: &'static str,
    done: u64,
    total: u64,
    message: Option<String>,
}

fn emit<R: Runtime>(app: &AppHandle<R>, game_id: i64, mod_id: i64, phase: &'static str, message: Option<String>) {
    let _ = app.emit("mod-progress", ModProgress { game_id, mod_id, phase, done: 0, total: 0, message });
}

async fn installed(state: &ClientState, game_id: i64) -> CommandResult<(String, InstalledGame)> {
    let server = state.inner.lock().await.config.server_url.clone().ok_or("Not connected to a server.")?;
    let game = state.games.installed.get(&server, game_id).await.ok_or("This game is not installed.")?;
    Ok((server, game))
}

/// Marks the game busy so it can't be started, uninstalled or modded twice
/// while mod files are being changed.
fn claim(state: &ClientState, server: &str, game_id: i64) -> CommandResult<()> {
    if !state.games.busy.claim(server, game_id) {
        return Err("Close the game (or wait for its saves to sync) first.".into());
    }
    Ok(())
}

fn release(state: &ClientState, server: &str, game_id: i64) {
    state.games.busy.release(server, game_id);
}

async fn store_mods(state: &ClientState, server: &str, game_id: i64, list: Vec<InstalledMod>) -> CommandResult<()> {
    state
        .games
        .installed
        .update(|all| {
            let record = all.get_mut(server, game_id).ok_or("This game is not installed.")?;
            record.mods = list;
            Ok::<(), &str>(())
        })
        .await
        .map_err(|e| format!("{e:#}"))?
        .map_err(String::from)
}

/// Installs a mod, or updates it when an older revision is installed.
#[tauri::command]
pub async fn install_mod<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, ClientState>,
    game_id: i64,
    mod_id: i64,
) -> CommandResult<()> {
    let (server, game) = installed(&state, game_id).await?;
    claim(&state, &server, game_id)?;
    let result = install(&app, &state, &server, &game, mod_id).await;
    release(&state, &server, game_id);
    match &result {
        Ok(()) => emit(&app, game_id, mod_id, "done", None),
        Err(e) => emit(&app, game_id, mod_id, "error", Some(e.clone())),
    }
    let _ = app.emit("installed-changed", game_id);
    result
}

async fn install<R: Runtime>(
    app: &AppHandle<R>,
    state: &ClientState,
    server: &str,
    game: &InstalledGame,
    mod_id: i64,
) -> CommandResult<()> {
    let (_, token) = state.connection().await.ok_or("This computer is not connected to a server.")?;
    let game_id = game.game_id;
    let list: Vec<ModInfo> = state
        .http
        .get(format!("{server}/api/v1/games/{game_id}/mods"))
        .bearer_auth(&token)
        .send()
        .await
        .map_err(|e| format!("Cannot reach the server: {e}"))?
        .error_for_status()
        .map_err(|e| format!("The server refused: {e}"))?
        .json()
        .await
        .map_err(|e| format!("Unexpected answer from the server: {e}"))?;
    let info = list.into_iter().find(|m| m.id == mod_id).ok_or("The server no longer has this mod.")?;
    let format = info.format.ok_or("The mod has no archive yet.")?;
    if !is_safe_target_dir(&info.target_dir) {
        return Err("The mod's target folder is not inside the game folder.".into());
    }
    if info.own_folder.as_ref().is_some_and(|f| f.is_empty() || f.contains('/') || !is_safe_target_dir(f)) {
        return Err("The mod's own folder is not a valid folder name.".into());
    }
    let previous = game.mods.iter().find(|m| m.mod_id == mod_id).cloned();
    if previous.as_ref().is_some_and(|p| p.revision >= info.revision) {
        return Err("This mod is already installed and up to date.".into());
    }

    // Download (resumable) and unpack into a scratch folder.
    let work = state.games.data_dir.join("mod-work");
    let archive = work.join(format!("{mod_id}-r{}.{}", info.revision, format.extension()));
    let extracted = work.join(format!("{mod_id}-extracted"));
    let emitter = app.clone();
    let mut last = std::time::Instant::now();
    Download {
        http: &state.http,
        url: format!("{server}/api/v1/games/{game_id}/mods/{mod_id}/download"),
        token: &token,
        dest: archive.clone(),
        cancel: Arc::new(AtomicBool::new(false)),
    }
    .run(move |done, total| {
        if last.elapsed().as_millis() >= 250 || done == total {
            last = std::time::Instant::now();
            let _ = emitter.emit(
                "mod-progress",
                ModProgress { game_id, mod_id, phase: "downloading", done, total, message: None },
            );
        }
    })
    .await
    .map_err(|e| format!("Downloading the mod failed: {e:#}"))?;

    if let Some(expected) = info.sha256.clone() {
        let to_hash = archive.clone();
        let actual = tokio::task::spawn_blocking(move || {
            crate::install::sha256_file(&to_hash, &AtomicBool::new(false), &mut |_, _| {})
        })
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("Verifying the mod archive failed: {e:#}"))?;
        if !actual.eq_ignore_ascii_case(&expected) {
            let _ = tokio::fs::remove_file(&archive).await;
            return Err("The downloaded mod archive is damaged (SHA-256 mismatch) and was deleted. Try again.".into());
        }
    }

    emit(app, game_id, mod_id, "installing", None);
    let install_dir = game.install_dir.clone();
    let others = mods::owned_files(&game.mods, mod_id);
    let old_files = previous.as_ref().map(|p| p.files.clone()).unwrap_or_default();
    let (archive2, extracted2) = (archive.clone(), extracted.clone());
    let target = info.target_dir.clone();
    let strip = info.strip_top_folder;
    let own_folder = info.own_folder.clone();
    // On failure this also returns the old revision's files still in place.
    let files = tokio::task::spawn_blocking(move || {
        let _ = std::fs::remove_dir_all(&extracted2);
        if let Err(e) =
            extract::extract(&archive2, format, &extracted2, &Arc::new(AtomicBool::new(false)), &mut |_, _| {})
        {
            return Err((old_files, e));
        }
        let (source, target) = match own_folder {
            Some(name) => match mods::own_folder_layout(&extracted2, &target, &name) {
                Ok(layout) => layout,
                Err(e) => return Err((old_files, e)),
            },
            None => (mods::source_root(&extracted2, strip), target),
        };
        mods::replace(&install_dir, &target, &source, mod_id, &old_files, &others)
    })
    .await
    .map_err(|e| e.to_string())?;
    let _ = tokio::fs::remove_dir_all(&extracted).await;
    let _ = tokio::fs::remove_file(&archive).await;

    let mut list: Vec<InstalledMod> = game.mods.iter().filter(|m| m.mod_id != mod_id).cloned().collect();
    match files {
        Ok(files) => {
            list.push(InstalledMod {
                mod_id,
                revision: info.revision,
                name: info.name,
                version: info.version,
                installed_at: crate::install::now(),
                files,
                launch: info.launch,
            });
            store_mods(state, server, game_id, list).await
        }
        Err((left, e)) => {
            // A failed update: keep the old revision on record with the files
            // it still has, so it can be updated or removed later. Without
            // any left, it is gone.
            if let Some(mut old) = previous
                && old.files != left
            {
                if !left.is_empty() {
                    old.files = left;
                    list.push(old);
                }
                store_mods(state, server, game_id, list).await?;
            }
            Err(format!("Installing the mod failed: {e:#}"))
        }
    }
}

#[tauri::command]
pub async fn remove_mod<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, ClientState>,
    game_id: i64,
    mod_id: i64,
) -> CommandResult<()> {
    let (server, game) = installed(&state, game_id).await?;
    let installed_mod = game.mods.iter().find(|m| m.mod_id == mod_id).cloned().ok_or("This mod is not installed.")?;
    claim(&state, &server, game_id)?;
    emit(&app, game_id, mod_id, "removing", None);
    let dir = game.install_dir.clone();
    let files = installed_mod.files.clone();
    let (remaining, result) =
        match tokio::task::spawn_blocking(move || mods::remove_partial(&dir, mod_id, &files)).await {
            Ok((rem, res)) => (rem, res.map_err(|e| format!("{e:#}"))),
            Err(e) => (installed_mod.files.clone(), Err(e.to_string())),
        };
    if result.is_ok() || remaining.len() < installed_mod.files.len() {
        let list = if result.is_ok() {
            game.mods.iter().filter(|m| m.mod_id != mod_id).cloned().collect()
        } else {
            game.mods
                .iter()
                .cloned()
                .map(|mut m| {
                    if m.mod_id == mod_id {
                        m.files = remaining.clone();
                    }
                    m
                })
                .collect()
        };
        if let Err(e) = store_mods(&state, &server, game_id, list).await {
            release(&state, &server, game_id);
            return Err(e);
        }
    }
    release(&state, &server, game_id);
    match &result {
        Ok(()) => emit(&app, game_id, mod_id, "done", None),
        Err(e) => emit(&app, game_id, mod_id, "error", Some(e.clone())),
    }
    let _ = app.emit("installed-changed", game_id);
    result
}
