//! Commands for installing, starting and removing games, and the install
//! queue behind them. Installs run one at a time, in order.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use coffer_core::api::{GameDetail, ModInfo, clean_relative_path};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, Runtime, State};
use tokio::sync::mpsc;

use crate::commands::ClientState;
use crate::install::detect::{self, LaunchTarget};
use crate::install::{self, InstallJob, Phase};
use crate::installed::{InstalledGame, InstalledStore, LaunchSource};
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
    default_install_dir: PathBuf,
    /// For save backups and scratch files.
    pub(crate) data_dir: PathBuf,
    pub(crate) installed: InstalledStore,
    jobs: Arc<std::sync::Mutex<HashMap<i64, Job>>>,
    queue: std::sync::Mutex<Option<mpsc::UnboundedSender<InstallJob>>>,
    pub(crate) busy: BusyGames,
}

impl GamesState {
    pub fn new(installed_path: PathBuf, default_install_dir: PathBuf, data_dir: PathBuf) -> Self {
        Self {
            busy: BusyGames::new(data_dir.join("running")),
            data_dir,
            installed: InstalledStore::open(installed_path),
            default_install_dir,
            jobs: Arc::default(),
            queue: std::sync::Mutex::new(None),
        }
    }

    /// Drops finished jobs when disconnecting so they don't carry over to another server.
    pub fn clear_inactive_jobs(&self) {
        let mut jobs = self.jobs.lock().unwrap();
        jobs.retain(|_, j| !matches!(j.status.phase, Phase::Done | Phase::Failed | Phase::Cancelled));
    }

    /// Whether closing every Coffer process now would interrupt something:
    /// a game that is running, syncing, or being installed or changed.
    pub fn work_in_progress(&self) -> bool {
        let installing = self
            .jobs
            .lock()
            .unwrap()
            .values()
            .any(|j| !matches!(j.status.phase, Phase::Done | Phase::Failed | Phase::Cancelled));
        installing || self.busy.any()
    }
}

/// Games that are running, being installed, or whose saves or mods are being
/// changed, in any Coffer process on this PC. Each busy game holds a lock on a file in
/// `running/`; the operating system releases it when the process ends,
/// even if it crashes, so a game is never left marked busy.
pub struct BusyGames {
    dir: PathBuf,
    /// Games this process holds, with their locked file (`None` when the
    /// file couldn't be locked: then only this process knows).
    held: std::sync::Mutex<HashMap<String, Option<std::fs::File>>>,
}

impl BusyGames {
    fn new(dir: PathBuf) -> Self {
        Self { dir, held: std::sync::Mutex::default() }
    }

    fn lock_path(&self, key: &str) -> PathBuf {
        use sha2::{Digest, Sha256};
        let hash = Sha256::digest(key.as_bytes());
        let name: String = hash[..10].iter().map(|b| format!("{b:02x}")).collect();
        self.dir.join(format!("{name}.lock"))
    }

    /// Marks the game busy. `false` when it already is, here or in another
    /// Coffer process.
    pub fn claim(&self, server: &str, game_id: i64) -> bool {
        let key = crate::installed::key(server, game_id);
        let mut held = self.held.lock().unwrap();
        if held.contains_key(&key) {
            return false;
        }
        let _ = std::fs::create_dir_all(&self.dir);
        let Ok(file) = std::fs::File::options().create(true).truncate(false).write(true).open(self.lock_path(&key))
        else {
            // Without a lock file, still keep this process consistent.
            held.insert(key, None);
            return true;
        };
        // `is_busy` in another process holds the lock for a moment to look;
        // a game that is really busy holds it far longer than these retries.
        for attempt in 0.. {
            match file.try_lock() {
                Ok(()) => break,
                Err(std::fs::TryLockError::WouldBlock) if attempt < 5 => {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                Err(std::fs::TryLockError::WouldBlock) => return false,
                Err(std::fs::TryLockError::Error(_)) => {
                    held.insert(key, None);
                    return true;
                }
            }
        }
        held.insert(key, Some(file));
        true
    }

    pub fn release(&self, server: &str, game_id: i64) {
        // Closing the file releases the lock.
        self.held.lock().unwrap().remove(&crate::installed::key(server, game_id));
    }

    pub fn is_busy(&self, server: &str, game_id: i64) -> bool {
        let key = crate::installed::key(server, game_id);
        // Held while looking, so a claim in this process waits for it.
        let held = self.held.lock().unwrap();
        if held.contains_key(&key) {
            return true;
        }
        let Ok(file) = std::fs::File::options().write(true).open(self.lock_path(&key)) else { return false };
        matches!(file.try_lock(), Err(std::fs::TryLockError::WouldBlock))
    }

    /// Whether any game is busy, whichever server it is from.
    pub fn any(&self) -> bool {
        let held = self.held.lock().unwrap();
        if !held.is_empty() {
            return true;
        }
        let Ok(files) = std::fs::read_dir(&self.dir) else { return false };
        files.flatten().any(|entry| {
            let Ok(file) = std::fs::File::options().write(true).open(entry.path()) else { return false };
            // As in `claim`: another process may only be looking.
            (0..5).all(|attempt| {
                if attempt > 0 {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                matches!(file.try_lock(), Err(std::fs::TryLockError::WouldBlock))
            })
        })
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
            // Other Coffer processes can tell that this one is installing.
            let server = job.server_url.clone();
            let claimed = state.games.busy.claim(&server, id);
            let result = job.run().await;
            if claimed {
                state.games.busy.release(&server, id);
            }
            match result {
                Ok(record) => {
                    if let Err(e) = state.games.installed.update(|installed| installed.insert(record)).await {
                        report(Phase::Failed, 0, 0, Some(format!("{e:#}")));
                        continue;
                    }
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
    if state.games.installed.get(&server, game_id).await.is_some() {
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
    let (install_root, keep_archives) = {
        let config = &state.inner.lock().await.config;
        (current_install_dir(&state, config), config.keep_archives)
    };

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
            if message.is_some()
                || matches!(phase, Phase::Downloading | Phase::Verifying | Phase::Extracting | Phase::Done)
            {
                job.status.message = message;
            }
            job.status.clone()
        };
        let _ = emitter.emit("install-progress", &snapshot);
    });

    let job = InstallJob {
        http: state.http.clone(),
        server_url: server,
        token,
        game,
        install_root,
        keep_archives,
        cancel,
        report,
    };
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
    /// The program that starts the game.
    launch: Option<LaunchTarget>,
    /// Who chose it: `user`, `mod`, `admin` or `detected`.
    launch_source: Option<LaunchSource>,
    /// With a `mod` source: the mod's name.
    launch_mod: Option<String>,
    /// Earlier choices passed over because their program is missing.
    launch_skipped: Vec<String>,
    /// The user's own choice, if they made one.
    user_launch: Option<LaunchTarget>,
    size_bytes: u64,
    installed_at: i64,
    last_played_at: Option<i64>,
    play_seconds: u64,
    running: bool,
    save_sync: crate::saves::sync::SyncState,
    mods: Vec<InstalledModView>,
    /// The installers that ran, in order.
    setup_steps: Vec<String>,
    /// Installers in the archive that were left out.
    setup_skipped: Vec<String>,
    /// Why a patch, add-on or mod in the archive is missing.
    setup_problem: Option<String>,
    /// True when the user linked an existing installation outside Coffer.
    external: bool,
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
    let games: Vec<InstalledGame> = state.games.installed.read(|all| all.for_server(&server).cloned().collect()).await;
    Ok(games
        .into_iter()
        .map(|g| {
            let effective = g.effective_launch();
            (g, effective)
        })
        .map(|(g, effective)| InstalledView {
            running: state.games.busy.is_busy(&server, g.game_id),
            game_id: g.game_id,
            title: g.title,
            version: g.version,
            install_dir: g.install_dir,
            launch_source: effective.as_ref().map(|e| e.source),
            launch_mod: effective.as_ref().and_then(|e| e.mod_name.clone()),
            launch_skipped: effective.as_ref().map(|e| e.skipped.clone()).unwrap_or_default(),
            launch: effective.map(|e| e.target),
            user_launch: g.user_launch,
            size_bytes: g.size_bytes,
            installed_at: g.installed_at,
            last_played_at: g.last_played_at,
            play_seconds: g.play_seconds,
            save_sync: g.save_sync,
            setup_steps: g.setup.steps,
            setup_skipped: g.setup.skipped,
            setup_problem: g.setup.problem,
            external: g.external,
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
    let game = state.games.installed.get(&server, game_id).await.ok_or("This game is not installed.")?;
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

/// The program that starts a game, its arguments and working folder, if
/// it is set and still there.
pub(crate) fn game_program(game: &InstalledGame) -> CommandResult<(PathBuf, String, PathBuf)> {
    let launch = game.effective_launch().ok_or("Choose which program starts this game first.")?.target;
    let exe = inside(&game.install_dir, &launch.exe)?;
    if !exe.is_file() {
        return Err(format!("{} is missing. Reinstall the game or choose another program.", exe.display()));
    }
    let working_dir = if launch.working_dir.is_empty() {
        exe.parent().map(Path::to_path_buf).unwrap_or_else(|| game.install_dir.clone())
    } else {
        inside(&game.install_dir, &launch.working_dir)?
    };
    Ok((exe, launch.args, working_dir))
}

/// A game [`start_game`] started, for [`finish_game`].
pub(crate) struct Started {
    process: platform::Process,
    at: Instant,
}

fn exited<R: Runtime>(app: &AppHandle<R>, game_id: i64, seconds: u64) {
    let _ = app.emit("game-exited", serde_json::json!({ "game_id": game_id, "seconds": seconds }));
}

/// Marks the game running, brings its saves up to date (which may ask the
/// user) and starts it. `Ok(None)` when the user chose not to play.
pub(crate) async fn start_game<R: Runtime>(
    app: &AppHandle<R>,
    state: &ClientState,
    server: &str,
    game: &InstalledGame,
) -> CommandResult<Option<Started>> {
    let game_id = game.game_id;
    // Pick up launch choices made since, on the server or another PC.
    // Offline, the ones last heard of are used.
    let _ = refresh_launch(state, game_id, Some(Duration::from_secs(5))).await;
    let game = &state.games.installed.get(server, game_id).await.unwrap_or_else(|| game.clone());
    let (exe, args, working_dir) = game_program(game)?;
    if !state.games.busy.claim(server, game_id) {
        return Err("The game is already running, or its saves are being synced.".into());
    }
    let _ = app.emit("game-started", game_id);
    // Bring this PC's saves up to date first (may ask the user).
    if let Err(e) = crate::savesync::before_launch(app, state, game).await {
        state.games.busy.release(server, game_id);
        exited(app, game_id, 0);
        return if e == "cancelled" { Ok(None) } else { Err(e) };
    }
    let at = Instant::now();
    let result = match tokio::task::spawn_blocking(move || platform::start(&exe, &args, Some(&working_dir))).await {
        Ok(Ok(process)) => return Ok(Some(Started { process, at })),
        Ok(Err(e)) => format!("The game could not start: {e}"),
        Err(e) => e.to_string(),
    };
    state.games.busy.release(server, game_id);
    exited(app, game_id, 0);
    Err(result)
}

/// Waits for the game to close, records the play time and uploads the
/// saves.
pub(crate) async fn finish_game<R: Runtime>(app: &AppHandle<R>, server: &str, game_id: i64, started: Started) {
    let Started { process, at } = started;
    let _ = tokio::task::spawn_blocking(move || process.wait()).await;
    let seconds = at.elapsed().as_secs();
    let state = app.state::<ClientState>();
    let _ = state
        .games
        .installed
        .update(|installed| {
            if let Some(record) = installed.get_mut(server, game_id) {
                record.last_played_at = Some(install::now());
                record.play_seconds += seconds;
            }
        })
        .await;
    // The game stays marked as running until its saves are uploaded, so it
    // can't be started, uninstalled or synced again meanwhile.
    crate::savesync::after_exit(app, server, game_id).await;
    state.games.busy.release(server, game_id);
    exited(app, game_id, seconds);
    let _ = app.emit("installed-changed", game_id);
}

#[tauri::command]
pub async fn launch_game<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, ClientState>,
    game_id: i64,
) -> CommandResult<()> {
    let (server, game) = installed_game(&state, game_id).await?;
    let Some(started) = start_game(&app, &state, &server, &game).await? else { return Ok(()) };
    tauri::async_runtime::spawn(async move {
        finish_game(&app, &server, game_id, started).await;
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
    if !state.games.busy.claim(&server, game_id) {
        return Err("Close the game before uninstalling it.".into());
    }
    let result = async {
        if game.external && !game.mods.is_empty() {
            install::remove_external_mods(&state.games.installed, &server, game_id).await?;
        }
        let current = state.games.installed.get(&server, game_id).await.unwrap_or(game);
        install::uninstall(&current).await?;
        state
            .games
            .installed
            .update(|installed| {
                installed.remove(&server, game_id);
            })
            .await
    }
    .await;
    state.games.busy.release(&server, game_id);
    result.map_err(|e| format!("{e:#}"))?;
    state.games.jobs.lock().unwrap().remove(&game_id);
    // Its Steam shortcut goes now if Steam is closed, otherwise the next
    // time Coffer starts while it is.
    crate::steamcmd::tidy_if_closed(&state).await;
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

/// Sends a request to the server for this PC's user and returns the
/// response, failing on an error status.
async fn server_request(
    state: &ClientState,
    method: reqwest::Method,
    path: &str,
    body: Option<&LaunchTarget>,
    timeout: Option<Duration>,
) -> CommandResult<reqwest::Response> {
    let (server, token) = state.connection().await.ok_or("This computer is not connected to a server.")?;
    let mut request = state.http.request(method, format!("{server}/api/v1{path}")).bearer_auth(&token);
    if let Some(body) = body {
        request = request.json(body);
    }
    if let Some(timeout) = timeout {
        request = request.timeout(timeout);
    }
    let response = request.send().await.map_err(|e| format!("Cannot reach {server}: {e}"))?;
    if response.status().is_success() {
        return Ok(response);
    }
    let status = response.status();
    let message = response
        .json::<serde_json::Value>()
        .await
        .ok()
        .and_then(|v| v.get("message").and_then(|m| m.as_str()).map(String::from))
        .unwrap_or_else(|| status.to_string());
    Err(format!("The server refused: {message}"))
}

/// Stores what the server says about how to start the game: the admin's
/// program, the user's own, and those the installed mods bring.
async fn store_launch(
    state: &ClientState,
    server: &str,
    game_id: i64,
    detail: &GameDetail,
    mods: Option<&[ModInfo]>,
) -> CommandResult<()> {
    state
        .games
        .installed
        .update(|installed| {
            let Some(record) = installed.get_mut(server, game_id) else { return };
            record.admin_launch = detail.launch_override.clone();
            record.user_launch = detail.my_launch.clone();
            if let Some(mods) = mods {
                for m in &mut record.mods {
                    // A mod gone from the server keeps what it had.
                    if let Some(info) = mods.iter().find(|i| i.id == m.mod_id) {
                        m.launch = info.launch.clone();
                    }
                }
            }
        })
        .await
        .map_err(|e| format!("{e:#}"))
}

/// Asks the server how the game should start now and remembers it, so
/// the choices also work offline.
async fn refresh_launch(state: &ClientState, game_id: i64, timeout: Option<Duration>) -> CommandResult<()> {
    let server = state.connection().await.ok_or("This computer is not connected to a server.")?.0;
    let detail: GameDetail = server_request(state, reqwest::Method::GET, &format!("/games/{game_id}"), None, timeout)
        .await?
        .json()
        .await
        .map_err(|e| format!("Unexpected answer from the server: {e}"))?;
    let mods: Option<Vec<ModInfo>> =
        match server_request(state, reqwest::Method::GET, &format!("/games/{game_id}/mods"), None, timeout).await {
            Ok(response) => response.json().await.ok(),
            Err(_) => None,
        };
    store_launch(state, &server, game_id, &detail, mods.as_deref()).await
}

/// Fetches the launch choices for an installed game from the server.
#[tauri::command]
pub async fn refresh_game_launch(state: State<'_, ClientState>, game_id: i64) -> CommandResult<()> {
    installed_game(&state, game_id).await?;
    refresh_launch(&state, game_id, Some(Duration::from_secs(10))).await
}

/// The user's own choice of program, kept on the server for every PC.
#[tauri::command]
pub async fn set_game_launch(
    state: State<'_, ClientState>,
    game_id: i64,
    exe: String,
    args: String,
) -> CommandResult<()> {
    let (server, game) = installed_game(&state, game_id).await?;
    let exe =
        clean_relative_path(&exe).filter(|e| !e.is_empty()).ok_or("That program is not inside the game's folder.")?;
    if !inside(&game.install_dir, &exe)?.is_file() {
        return Err("That program does not exist in the game's folder.".into());
    }
    // Choosing the program that already starts the game keeps its folder.
    let working_dir = game
        .effective_launch()
        .map(|e| e.target)
        .filter(|prev| prev.exe == exe)
        .map(|prev| prev.working_dir)
        .unwrap_or_default();
    let spec = LaunchTarget { exe, args: args.trim().to_string(), working_dir };
    let detail: GameDetail =
        server_request(&state, reqwest::Method::PUT, &format!("/games/{game_id}/launch"), Some(&spec), None)
            .await?
            .json()
            .await
            .map_err(|e| format!("Unexpected answer from the server: {e}"))?;
    store_launch(&state, &server, game_id, &detail, None).await
}

/// Forgets the user's own choice: the game starts with a mod's, the
/// admin's or the detected program again.
#[tauri::command]
pub async fn reset_game_launch(state: State<'_, ClientState>, game_id: i64) -> CommandResult<()> {
    let (server, _) = installed_game(&state, game_id).await?;
    server_request(&state, reqwest::Method::DELETE, &format!("/games/{game_id}/launch"), None, None).await?;
    state
        .games
        .installed
        .update(|installed| {
            if let Some(record) = installed.get_mut(&server, game_id) {
                record.user_launch = None;
            }
        })
        .await
        .map_err(|e| format!("{e:#}"))
}

/// Lets the user pick any program in the game's folder. Returns its path
/// relative to the folder, or `None` when they cancelled.
#[tauri::command]
pub async fn browse_game_executable<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, ClientState>,
    game_id: i64,
) -> CommandResult<Option<String>> {
    use tauri_plugin_dialog::DialogExt;
    let (_, game) = installed_game(&state, game_id).await?;
    let dir = game.install_dir.clone();
    let start = dir.clone();
    let picked = tokio::task::spawn_blocking(move || {
        let dialog = app.dialog().file().set_title("Program that starts the game").set_directory(start);
        let dialog = if cfg!(windows) { dialog.add_filter("Programs", &["exe", "bat", "cmd"]) } else { dialog };
        dialog.blocking_pick_file()
    })
    .await
    .map_err(|e| e.to_string())?;
    let Some(picked) = picked else { return Ok(None) };
    let path = picked.into_path().map_err(|e| e.to_string())?;
    relative_to(&dir, &path).map(Some)
}

/// `path` relative to the game folder `dir`, with forward slashes.
fn relative_to(dir: &Path, path: &Path) -> CommandResult<String> {
    let canonical = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let rel = canonical(path)
        .strip_prefix(canonical(dir))
        .map(|r| r.to_string_lossy().replace('\\', "/"))
        .map_err(|_| "Choose a program inside the game's folder.".to_string())?;
    clean_relative_path(&rel)
        .filter(|r| !r.is_empty())
        .ok_or_else(|| "Choose a program inside the game's folder.".into())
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
    keep_archives: bool,
    archives_dir: PathBuf,
}

async fn settings(state: &ClientState) -> ClientSettings {
    let config = state.inner.lock().await.config.clone();
    let install_dir = current_install_dir(state, &config);
    let archives_dir = install::archives_dir(&install_dir);
    ClientSettings {
        free_bytes: platform::free_space(&install_dir),
        is_default: config.install_dir.is_none(),
        keep_archives: config.keep_archives,
        archives_dir,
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
        state.save_config(|config| config.install_dir = Some(path)).await?;
    }
    Ok(settings(&state).await)
}

/// Controls whether verified game archives are kept after a successful install.
#[tauri::command]
pub async fn set_keep_archives(state: State<'_, ClientState>, keep: bool) -> CommandResult<ClientSettings> {
    state.save_config(|config| config.keep_archives = keep).await?;
    Ok(settings(&state).await)
}

/// Opens the folder where kept installer archives are stored, creating it first if needed.
#[tauri::command]
pub async fn open_archives_folder(state: State<'_, ClientState>) -> CommandResult<()> {
    let install_dir = current_install_dir(&state, &state.inner.lock().await.config);
    let dir = install::archives_dir(&install_dir);
    tokio::fs::create_dir_all(&dir).await.map_err(|e| format!("Cannot create {}: {e}", dir.display()))?;
    open::that_detached(&dir).map_err(|e| e.to_string())
}

#[derive(Serialize)]
pub struct CachedArchiveView {
    size_bytes: u64,
    kept: bool,
}

/// Reports whether a verified/completed archive for `game_id` is currently cached on disk.
#[tauri::command]
pub async fn cached_archive_info(
    state: State<'_, ClientState>,
    game_id: i64,
    file_name: String,
    format: String,
) -> CommandResult<Option<CachedArchiveView>> {
    let install_root = current_install_dir(&state, &state.inner.lock().await.config);
    let ext = coffer_core::filename::ArchiveFormat::parse(&format).map(|f| f.extension()).unwrap_or("zip");
    Ok(install::cached_archive_info(&install_root, game_id, &file_name, ext)
        .map(|(_, size_bytes, kept)| CachedArchiveView { size_bytes, kept }))
}

/// Deletes any cached archive for `game_id` (kept or retained after a failed install).
#[tauri::command]
pub async fn delete_cached_archive(
    state: State<'_, ClientState>,
    game_id: i64,
    file_name: String,
    format: String,
) -> CommandResult<()> {
    {
        let jobs = state.games.jobs.lock().unwrap();
        if jobs.get(&game_id).is_some_and(|j| !matches!(j.status.phase, Phase::Done | Phase::Failed | Phase::Cancelled))
        {
            return Err("Cannot delete the archive while this game is being installed.".into());
        }
    }
    let install_root = current_install_dir(&state, &state.inner.lock().await.config);
    let ext = coffer_core::filename::ArchiveFormat::parse(&format).map(|f| f.extension()).unwrap_or("zip");
    install::delete_cached_archive(&install_root, game_id, &file_name, ext).map_err(|e| format!("{e:#}"))
}

/// Lets the user point Coffer at a folder where `game_id` is already installed
/// outside of Coffer. Returns `true` when registered, `false` if cancelled.
#[tauri::command]
pub async fn locate_installed_game<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, ClientState>,
    game_id: i64,
) -> CommandResult<bool> {
    use tauri_plugin_dialog::DialogExt;
    let (server, token) = state.connection().await.ok_or("This computer is not connected to a server.")?;
    if state.games.installed.get(&server, game_id).await.is_some() {
        return Err("This game is already installed.".into());
    }
    {
        let jobs = state.games.jobs.lock().unwrap();
        if jobs.get(&game_id).is_some_and(|j| !matches!(j.status.phase, Phase::Done | Phase::Failed | Phase::Cancelled))
        {
            return Err("This game is currently being installed.".into());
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

    let title = game.summary.title.clone();
    let dialog_app = app.clone();
    let picked = tokio::task::spawn_blocking(move || {
        dialog_app.dialog().file().set_title(format!("Folder where {title} is installed")).blocking_pick_folder()
    })
    .await
    .map_err(|e| e.to_string())?;
    let Some(folder) = picked else { return Ok(false) };
    let path = folder.into_path().map_err(|e| e.to_string())?;

    let install_root = current_install_dir(&state, &state.inner.lock().await.config);
    let server_clone = server.clone();
    let game_clone = game.clone();
    let path_clone = path.clone();
    let record = tokio::task::spawn_blocking(move || {
        install::build_external_record(server_clone, &game_clone, path_clone, &install_root)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| format!("{e:#}"))?;

    state
        .games
        .installed
        .update(|installed| {
            if installed.get(&server, game_id).is_some() {
                return Err("This game is already installed.".to_string());
            }
            if installed.uses_dir(&path) {
                return Err("Another game in Coffer is already using that folder.".to_string());
            }
            installed.insert(record);
            Ok(())
        })
        .await
        .map_err(|e| format!("{e:#}"))??;

    state.games.jobs.lock().unwrap().remove(&game_id);
    let _ = app.emit("installed-changed", game_id);
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browsed_programs_must_be_in_the_game_folder() {
        let dir = tempfile::tempdir().unwrap();
        let game = dir.path().join("Game");
        std::fs::create_dir_all(game.join("bin")).unwrap();
        std::fs::write(game.join("bin/loader.exe"), b"MZ").unwrap();
        std::fs::write(dir.path().join("other.exe"), b"MZ").unwrap();
        assert_eq!(relative_to(&game, &game.join("bin/loader.exe")).unwrap(), "bin/loader.exe");
        assert!(relative_to(&game, &dir.path().join("other.exe")).is_err());
        assert!(relative_to(&game, &game.join("bin/../../other.exe")).is_err());
    }

    #[test]
    fn busy_across_processes() {
        let dir = tempfile::tempdir().unwrap();
        // Two Coffer processes share the same folder of lock files.
        let a = BusyGames::new(dir.path().join("running"));
        let b = BusyGames::new(dir.path().join("running"));
        assert!(!a.is_busy("s", 1));
        assert!(a.claim("s", 1));
        assert!(!a.claim("s", 1));
        assert!(b.is_busy("s", 1));
        assert!(!b.claim("s", 1));
        assert!(b.claim("s", 2));
        assert!(!b.is_busy("other", 1));
        a.release("s", 1);
        assert!(!b.is_busy("s", 1));
        assert!(b.claim("s", 1));
        assert!(a.is_busy("s", 1));
        // `any` sees games other processes hold, too.
        assert!(a.any() && b.any());
        b.release("s", 1);
        assert!(a.any());
        b.release("s", 2);
        assert!(!a.any() && !b.any());
    }
}
