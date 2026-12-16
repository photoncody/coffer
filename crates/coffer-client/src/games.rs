//! Commands for installing, starting and removing games, and the install
//! queue behind them. Installs run one at a time, in order.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use coffer_core::api::GameDetail;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, Runtime, State};
use tokio::sync::{Mutex, mpsc};

use crate::commands::ClientState;
use crate::install::detect::{self, LaunchTarget};
use crate::install::{self, InstallJob, Phase};
use crate::installed::{InstalledGame, InstalledGames};
use crate::platform;

type CommandResult<T> = Result<T, String>;

/// Progress of one install, as shown in the UI.
#[derive(Debug, Clone, Serialize)]
pub struct JobStatus {
    pub game_id: i64,
    pub title: String,
    pub phase: Phase,
    pub done: u64,
    pub total: u64,
    pub message: Option<String>,
}

struct Job {
    server_url: String,
    status: JobStatus,
    cancel: Arc<AtomicBool>,
}

pub struct GamesState {
    pub(crate) installed_path: PathBuf,
    default_install_dir: PathBuf,
    /// For save backups and scratch files.
    pub(crate) data_dir: PathBuf,
    pub(crate) installed: Mutex<InstalledGames>,
    jobs: Arc<std::sync::Mutex<HashMap<i64, Job>>>,
    queue: std::sync::Mutex<Option<mpsc::UnboundedSender<InstallJob>>>,
    pub(crate) running: Arc<Mutex<HashSet<i64>>>,
}

impl GamesState {
    pub fn new(installed_path: PathBuf, default_install_dir: PathBuf, data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            installed: Mutex::new(InstalledGames::load(&installed_path)),
            installed_path,
            default_install_dir,
            jobs: Arc::default(),
            queue: std::sync::Mutex::new(None),
            running: Arc::default(),
        }
    }

    /// Drops finished jobs when disconnecting so they don't carry over to another server.
    pub fn clear_inactive_jobs(&self) {
        let mut jobs = self.jobs.lock().unwrap();
        jobs.retain(|_, j| !matches!(j.status.phase, Phase::Done | Phase::Failed | Phase::Cancelled));
    }
}

/// Starts the worker that runs queued installs. Called once at startup.
pub fn start_worker<R: Runtime>(app: &AppHandle<R>) {
    let (tx, mut rx) = mpsc::unbounded_channel::<InstallJob>();
    app.state::<ClientState>().games.queue.lock().unwrap().replace(tx);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        while let Some(job) = rx.recv().await {
            let state = app.state::<ClientState>();
            let id = job.game.summary.id;
            let cancel = job.cancel.clone();
            let report = job.report.clone();
            if cancel.load(Ordering::Relaxed) {
                report(Phase::Cancelled, 0, 0, None);
                continue;
            }
            match job.run().await {
                Ok(record) => {
                    let mut installed = state.games.installed.lock().await;
                    installed.insert(record);
                    if let Err(e) = installed.save(&state.games.installed_path) {
                        report(Phase::Failed, 0, 0, Some(format!("{e:#}")));
                        continue;
                    }
                    drop(installed);
                    report(Phase::Done, 0, 0, None);
                    let _ = app.emit("installed-changed", id);
                }
                Err(_) if cancel.load(Ordering::Relaxed) => report(Phase::Cancelled, 0, 0, None),
                Err(e) => report(Phase::Failed, 0, 0, Some(format!("{e:#}"))),
            }
        }
    });
}

fn current_install_dir(state: &ClientState, config: &crate::config::ClientConfig) -> PathBuf {
    config.install_dir.clone().unwrap_or_else(|| state.games.default_install_dir.clone())
}

#[tauri::command]
pub async fn install_game<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, ClientState>,
    game_id: i64,
) -> CommandResult<()> {
    let (server, token) = state.connection().await.ok_or("This computer is not connected to a server.")?;
    if state.games.installed.lock().await.get(&server, game_id).is_some() {
        return Err("This game is already installed.".into());
    }
    {
        let jobs = state.games.jobs.lock().unwrap();
        if jobs.get(&game_id).is_some_and(|j| !matches!(j.status.phase, Phase::Done | Phase::Failed | Phase::Cancelled))
        {
            return Err("This game is already being installed.".into());
        }
    }
    let game: GameDetail = state
        .http
        .get(format!("{server}/api/v1/games/{game_id}"))
        .bearer_auth(&token)
        .send()
        .await
        .map_err(|e| format!("Cannot reach {server}: {e}"))?
        .error_for_status()
        .map_err(|e| format!("The server refused: {e}"))?
        .json()
        .await
        .map_err(|e| format!("Unexpected answer from the server: {e}"))?;
    let install_root = current_install_dir(&state, &state.inner.lock().await.config);

    let cancel = Arc::new(AtomicBool::new(false));
    let status = JobStatus {
        game_id,
        title: game.summary.title.clone(),
        phase: Phase::Queued,
        done: 0,
        total: game.summary.size_bytes.max(0) as u64,
        message: None,
    };
    state
        .games
        .jobs
        .lock()
        .unwrap()
        .insert(game_id, Job { server_url: server.clone(), status: status.clone(), cancel: cancel.clone() });
    let _ = app.emit("install-progress", &status);

    let jobs = state.games.jobs.clone();
    let emitter = app.clone();
    let job_cancel = cancel.clone();
    let report: install::Report = Arc::new(move |phase, done, total, message| {
        let snapshot = {
            let mut jobs = jobs.lock().unwrap();
            let Some(job) = jobs.get_mut(&game_id) else { return };
            // Ignore late events from an older cancelled job after a re-queue.
            if !Arc::ptr_eq(&job.cancel, &job_cancel) {
                return;
            }
            if phase == Phase::Cancelled && job.status.phase == Phase::Cancelled {
                return;
            }
            job.status.phase = phase;
            job.status.done = done;
            job.status.total = total;
            if message.is_some() || matches!(phase, Phase::Downloading | Phase::Done) {
                job.status.message = message;
            }
            job.status.clone()
        };
        let _ = emitter.emit("install-progress", &snapshot);
    });

    let job = InstallJob { http: state.http.clone(), server_url: server, token, game, install_root, cancel, report };
    let queue = state.games.queue.lock().unwrap().clone().ok_or("The install queue is not running.")?;
    queue.send(job).map_err(|_| "The install queue stopped.".to_string())
}

#[tauri::command]
pub fn cancel_install<R: Runtime>(app: AppHandle<R>, state: State<'_, ClientState>, game_id: i64) -> CommandResult<()> {
    let cancelled_snapshot = {
        let mut jobs = state.games.jobs.lock().unwrap();
        let job = jobs.get_mut(&game_id).ok_or("No install of this game is running.")?;
        if job.status.phase == Phase::Installing {
            return Err("The game's installer is running and can't be stopped from here.".into());
        }
        job.cancel.store(true, Ordering::Relaxed);
        if job.status.phase == Phase::Queued {
            job.status.phase = Phase::Cancelled;
            Some(job.status.clone())
        } else {
            None
        }
    };
    if let Some(snapshot) = cancelled_snapshot {
        let _ = app.emit("install-progress", &snapshot);
    }
    Ok(())
}

#[tauri::command]
pub async fn install_jobs(state: State<'_, ClientState>) -> CommandResult<Vec<JobStatus>> {
    let Some(server) = state.inner.lock().await.config.server_url.clone() else {
        return Ok(Vec::new());
    };
    let mut list: Vec<JobStatus> = state
        .games
        .jobs
        .lock()
        .unwrap()
        .values()
        .filter(|j| j.server_url == server)
        .map(|j| j.status.clone())
        .collect();
    list.sort_by_key(|j| j.game_id);
    Ok(list)
}

/// Forgets a finished, failed or cancelled install shown in the UI.
#[tauri::command]
pub fn dismiss_install(state: State<'_, ClientState>, game_id: i64) {
    let mut jobs = state.games.jobs.lock().unwrap();
    if jobs.get(&game_id).is_some_and(|j| matches!(j.status.phase, Phase::Done | Phase::Failed | Phase::Cancelled)) {
        jobs.remove(&game_id);
    }
}

#[derive(Serialize)]
pub struct InstalledView {
    game_id: i64,
    title: String,
    version: Option<String>,
    install_dir: PathBuf,
    launch: Option<LaunchTarget>,
    size_bytes: u64,
    installed_at: i64,
    last_played_at: Option<i64>,
    play_seconds: u64,
    running: bool,
    save_sync: crate::saves::sync::SyncState,
    mods: Vec<InstalledModView>,
}

#[derive(Serialize)]
pub struct InstalledModView {
    mod_id: i64,
    revision: i64,
    name: String,
    version: Option<String>,
    installed_at: i64,
    file_count: usize,
}

#[tauri::command]
pub async fn installed_games(state: State<'_, ClientState>) -> CommandResult<Vec<InstalledView>> {
    let Some(server) = state.inner.lock().await.config.server_url.clone() else {
        return Ok(Vec::new());
    };
    let running = state.games.running.lock().await.clone();
    let installed = state.games.installed.lock().await;
    Ok(installed
        .for_server(&server)
        .map(|g| InstalledView {
            game_id: g.game_id,
            title: g.title.clone(),
            version: g.version.clone(),
            install_dir: g.install_dir.clone(),
            launch: g.launch.clone(),
            size_bytes: g.size_bytes,
            installed_at: g.installed_at,
            last_played_at: g.last_played_at,
            play_seconds: g.play_seconds,
            running: running.contains(&g.game_id),
            save_sync: g.save_sync.clone(),
            mods: g
                .mods
                .iter()
                .map(|m| InstalledModView {
                    mod_id: m.mod_id,
                    revision: m.revision,
                    name: m.name.clone(),
                    version: m.version.clone(),
                    installed_at: m.installed_at,
                    file_count: m.files.len(),
                })
                .collect(),
        })
        .collect())
}

async fn installed_game(state: &ClientState, game_id: i64) -> CommandResult<(String, InstalledGame)> {
    let server = state.inner.lock().await.config.server_url.clone().ok_or("Not connected to a server.")?;
    let game =
        state.games.installed.lock().await.get(&server, game_id).cloned().ok_or("This game is not installed.")?;
    Ok((server, game))
}

/// Resolves a path stored relative to the install folder, refusing `..`.
fn inside(install_dir: &Path, rel: &str) -> CommandResult<PathBuf> {
    let rel = Path::new(rel);
    if rel.components().all(|c| matches!(c, std::path::Component::Normal(_) | std::path::Component::CurDir)) {
        Ok(install_dir.join(rel))
    } else {
        Err("That path is outside the game's folder.".into())
    }
}

#[tauri::command]
pub async fn launch_game<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, ClientState>,
    game_id: i64,
) -> CommandResult<()> {
    let (server, game) = installed_game(&state, game_id).await?;
    let launch = game.launch.clone().ok_or("Choose which program starts this game first.")?;
    let exe = inside(&game.install_dir, &launch.exe)?;
    if !exe.is_file() {
        return Err(format!("{} is missing. Reinstall the game or choose another program.", exe.display()));
    }
    let working_dir = if launch.working_dir.is_empty() {
        exe.parent().map(Path::to_path_buf).unwrap_or_else(|| game.install_dir.clone())
    } else {
        inside(&game.install_dir, &launch.working_dir)?
    };
    {
        let mut running = state.games.running.lock().await;
        if !running.insert(game_id) {
            return Err("The game is already running.".into());
        }
    }
    let _ = app.emit("game-started", game_id);
    // Bring this PC's saves up to date first (may ask the user).
    if let Err(e) = crate::savesync::before_launch(&app, &state, &game).await {
        state.games.running.lock().await.remove(&game_id);
        let _ = app.emit("game-exited", serde_json::json!({ "game_id": game_id, "seconds": 0 }));
        return if e == "cancelled" { Ok(()) } else { Err(e) };
    }
    let started = Instant::now();
    let process =
        match tokio::task::spawn_blocking(move || platform::start(&exe, &launch.args, Some(&working_dir))).await {
            Ok(Ok(p)) => p,
            Ok(Err(e)) => {
                state.games.running.lock().await.remove(&game_id);
                let _ = app.emit("game-exited", serde_json::json!({ "game_id": game_id, "seconds": 0 }));
                return Err(format!("The game could not start: {e}"));
            }
            Err(e) => {
                state.games.running.lock().await.remove(&game_id);
                let _ = app.emit("game-exited", serde_json::json!({ "game_id": game_id, "seconds": 0 }));
                return Err(e.to_string());
            }
        };

    // Wait for the game to close, record the play time and upload the saves.
    let app2 = app.clone();
    tauri::async_runtime::spawn(async move {
        let _ = tokio::task::spawn_blocking(move || process.wait()).await;
        let seconds = started.elapsed().as_secs();
        let state = app2.state::<ClientState>();
        let mut installed = state.games.installed.lock().await;
        if let Some(record) = installed.get_mut(&server, game_id) {
            record.last_played_at = Some(install::now());
            record.play_seconds += seconds;
        }
        let _ = installed.save(&state.games.installed_path);
        drop(installed);
        // The game stays marked as running until its saves are uploaded, so
        // it can't be started, uninstalled or synced again meanwhile.
        crate::savesync::after_exit(&app2, &server, game_id).await;
        state.games.running.lock().await.remove(&game_id);
        let _ = app2.emit("game-exited", serde_json::json!({ "game_id": game_id, "seconds": seconds }));
        let _ = app2.emit("installed-changed", game_id);
    });
    Ok(())
}

#[tauri::command]
pub async fn uninstall_game<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, ClientState>,
    game_id: i64,
) -> CommandResult<()> {
    let (server, game) = installed_game(&state, game_id).await?;
    if state.games.running.lock().await.contains(&game_id) {
        return Err("Close the game before uninstalling it.".into());
    }
    install::uninstall(&game).await.map_err(|e| format!("{e:#}"))?;
    let mut installed = state.games.installed.lock().await;
    installed.remove(&server, game_id);
    installed.save(&state.games.installed_path).map_err(|e| format!("{e:#}"))?;
    drop(installed);
    state.games.jobs.lock().unwrap().remove(&game_id);
    let _ = app.emit("installed-changed", game_id);
    Ok(())
}

/// Programs in the game's folder that could start it, best guess first.
#[tauri::command]
pub async fn game_executables(state: State<'_, ClientState>, game_id: i64) -> CommandResult<Vec<String>> {
    let (_, game) = installed_game(&state, game_id).await?;
    let dir = game.install_dir.clone();
    let title = game.title.clone();
    tokio::task::spawn_blocking(move || detect::executable_candidates(&dir, &title)).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn set_game_launch(
    state: State<'_, ClientState>,
    game_id: i64,
    exe: String,
    args: String,
) -> CommandResult<()> {
    let (server, game) = installed_game(&state, game_id).await?;
    if !inside(&game.install_dir, &exe)?.is_file() {
        return Err("That program does not exist in the game's folder.".into());
    }
    let mut installed = state.games.installed.lock().await;
    let record = installed.get_mut(&server, game_id).ok_or("This game is not installed.")?;
    let working_dir =
        record.launch.as_ref().filter(|prev| prev.exe == exe).map(|prev| prev.working_dir.clone()).unwrap_or_default();
    record.launch = Some(LaunchTarget { exe, args: args.trim().to_string(), working_dir });
    installed.save(&state.games.installed_path).map_err(|e| format!("{e:#}"))
}

#[tauri::command]
pub async fn open_game_folder(state: State<'_, ClientState>, game_id: i64) -> CommandResult<()> {
    let (_, game) = installed_game(&state, game_id).await?;
    open::that_detached(&game.install_dir).map_err(|e| e.to_string())
}

#[derive(Serialize)]
pub struct ClientSettings {
    install_dir: PathBuf,
    is_default: bool,
    free_bytes: Option<u64>,
}

async fn settings(state: &ClientState) -> ClientSettings {
    let config = state.inner.lock().await.config.clone();
    let install_dir = current_install_dir(state, &config);
    ClientSettings {
        free_bytes: platform::free_space(&install_dir),
        is_default: config.install_dir.is_none(),
        install_dir,
    }
}

#[tauri::command]
pub async fn client_settings(state: State<'_, ClientState>) -> CommandResult<ClientSettings> {
    Ok(settings(&state).await)
}

/// Lets the user pick the folder new games are installed into. Games
/// already installed stay where they are.
#[tauri::command]
pub async fn choose_install_dir<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, ClientState>,
) -> CommandResult<ClientSettings> {
    use tauri_plugin_dialog::DialogExt;
    let picked = tokio::task::spawn_blocking(move || {
        app.dialog().file().set_title("Folder for installed games").blocking_pick_folder()
    })
    .await
    .map_err(|e| e.to_string())?;
    if let Some(folder) = picked {
        let path = folder.into_path().map_err(|e| e.to_string())?;
        let mut inner = state.inner.lock().await;
        inner.config.install_dir = Some(path);
        inner.config.save(&state.config_path).map_err(|e| format!("{e:#}"))?;
    }
    Ok(settings(&state).await)
}
