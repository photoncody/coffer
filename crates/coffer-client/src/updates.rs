//! Updating Coffer itself from its GitHub releases.
//!
//! A release carries `latest.json`, which names the newest version and, for
//! each way Coffer is installed, a download and its signature. The updater
//! plugin fetches it and refuses any download that isn't signed with
//! Coffer's release key for exactly that version.
//!
//! Without automatic updates the page asks first. With them, a new version
//! is downloaded in the background and installed when Coffer closes, so it
//! never interrupts anything. Installing ends every Coffer process, so it
//! waits while a game runs, syncs or is being installed in any of them.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use serde::Serialize;
use tauri::utils::config::BundleType;
use tauri::utils::platform::bundle_type;
use tauri::{AppHandle, Emitter, Manager, Runtime, State};
use tauri_plugin_updater::{Update, UpdaterExt};

use crate::commands::ClientState;
use crate::platform;

type CommandResult<T> = Result<T, String>;

const CHECK_EVERY: Duration = Duration::from_secs(6 * 60 * 60);
/// After a check failed, usually because the PC is offline.
const RETRY_AFTER: Duration = Duration::from_secs(15 * 60);

/// Only the release workflow sets this. Other builds have a placeholder
/// version, so every release would look newer to them.
const RELEASE_BUILD: bool = option_env!("COFFER_RELEASE_BUILD").is_some();

/// How this copy of Coffer was installed, and so how it is updated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// The User installer: for one user, in their AppData.
    Nsis,
    /// The System installer: for everyone, in Program Files.
    Msi,
    /// The program on its own: it replaces itself.
    Standalone,
}

impl Kind {
    fn current() -> Option<Self> {
        match bundle_type() {
            Some(BundleType::Nsis) => Some(Self::Nsis),
            Some(BundleType::Msi) => Some(Self::Msi),
            None => Some(Self::Standalone),
            Some(_) => None,
        }
    }

    /// Its key under `platforms` in `latest.json`; see
    /// `scripts/update_manifest.py`.
    fn target(self) -> String {
        let kind = match self {
            Self::Nsis => "nsis",
            Self::Msi => "msi",
            Self::Standalone => "standalone",
        };
        format!("{}-{}-{kind}", std::env::consts::OS, std::env::consts::ARCH)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Phase {
    /// Not checked yet, or the check failed.
    #[default]
    Unknown,
    /// This is the newest version.
    Current,
    Available,
    Downloading,
    /// Downloaded: installed when Coffer restarts or closes.
    Ready,
    Installing,
    /// Installed, but the new version didn't start, so this is still the
    /// old one. Nothing is left to do until Coffer starts again.
    Installed,
}

/// What the page shows, sent as an `update-status` event when it changes.
#[derive(Debug, Clone, Default, Serialize)]
pub struct UpdateStatus {
    /// This build updates itself.
    supported: bool,
    /// Installed for everyone on this PC, so updating needs an administrator.
    system: bool,
    /// Install updates without asking.
    auto: bool,
    checking: bool,
    phase: Phase,
    /// The new version, from `available` on.
    version: Option<String>,
    /// Bytes, while downloading. `total` is 0 when unknown.
    done: u64,
    total: u64,
    /// The page should ask about this version now.
    ask: bool,
}

#[derive(Default)]
struct Inner {
    status: UpdateStatus,
    update: Option<Update>,
    /// The verified download of `update`.
    package: Option<Vec<u8>>,
}

pub struct Updates {
    /// Held while checking, downloading or installing: one at a time.
    working: tokio::sync::Mutex<()>,
    inner: Mutex<Inner>,
}

impl Updates {
    pub fn new(auto: bool) -> Self {
        let kind = Kind::current();
        let status = UpdateStatus {
            supported: RELEASE_BUILD && kind.is_some(),
            system: kind == Some(Kind::Msi),
            auto,
            ..Default::default()
        };
        Self { working: tokio::sync::Mutex::default(), inner: Mutex::new(Inner { status, ..Default::default() }) }
    }

    fn locked(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Changes the state and tells the page.
    fn change<R: Runtime, T>(&self, app: &AppHandle<R>, change: impl FnOnce(&mut Inner) -> T) -> T {
        let (result, status) = {
            let mut inner = self.locked();
            (change(&mut inner), inner.status.clone())
        };
        let _ = app.emit("update-status", status);
        result
    }

    fn auto(&self) -> bool {
        self.locked().status.auto
    }
}

/// Checks for updates now and then for as long as Coffer runs.
pub fn start<R: Runtime>(app: &AppHandle<R>) {
    if !app.state::<Updates>().locked().status.supported {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Ok(exe) = std::env::current_exe() {
            remove_leftovers(&exe).await;
        }
        loop {
            let wait = if background_check(&app).await.is_ok() { CHECK_EVERY } else { RETRY_AFTER };
            tokio::time::sleep(wait).await;
        }
    });
}

async fn background_check<R: Runtime>(app: &AppHandle<R>) -> CommandResult<()> {
    let updates = app.state::<Updates>();
    let _working = updates.working.lock().await;
    check(app, &updates).await?;
    let Some(version) = updates.locked().update.as_ref().map(|update| update.version.clone()) else { return Ok(()) };
    if updates.auto() {
        return download_for_later(app, &updates).await;
    }
    let postponed = app.state::<ClientState>().inner.lock().await.config.postponed_update.clone();
    if postponed.as_ref() != Some(&version) {
        updates.change(app, |inner| inner.status.ask = inner.status.phase == Phase::Available);
    }
    Ok(())
}

/// Looks for a newer version. Call with `working` held.
async fn check<R: Runtime>(app: &AppHandle<R>, updates: &Updates) -> CommandResult<()> {
    // This process still has the old version, so it would find the same
    // update again.
    if updates.locked().status.phase == Phase::Installed {
        return Ok(());
    }
    updates.change(app, |inner| inner.status.checking = true);
    let found = find(app).await;
    updates.change(app, |inner| {
        inner.status.checking = false;
        match &found {
            // Already downloaded: keep it.
            Ok(Some(update))
                if inner.package.is_some()
                    && inner.update.as_ref().is_some_and(|u| u.signature == update.signature) => {}
            Ok(Some(update)) => {
                inner.package = None;
                inner.status.phase = Phase::Available;
                inner.status.version = Some(update.version.clone());
                inner.update = Some(update.clone());
            }
            // Also when a release was withdrawn after it was downloaded.
            Ok(None) => {
                inner.package = None;
                inner.update = None;
                inner.status.phase = Phase::Current;
                inner.status.version = None;
                inner.status.ask = false;
            }
            Err(_) => {}
        }
    });
    found.map(|_| ()).map_err(|e| format!("Coffer couldn't look for updates: {e}"))
}

async fn find<R: Runtime>(app: &AppHandle<R>) -> tauri_plugin_updater::Result<Option<Update>> {
    let kind = Kind::current().ok_or(tauri_plugin_updater::Error::UnsupportedOs)?;
    app.updater_builder()
        .target(kind.target())
        // The limit for the check. The download has none, but both give up
        // when the connection stalls.
        .timeout(Duration::from_secs(30))
        .configure_client(|client| {
            client.connect_timeout(Duration::from_secs(10)).read_timeout(Duration::from_secs(30))
        })
        // By default the plugin hides the window before it starts the
        // installer. If that fails, Coffer would keep running unseen.
        .on_before_exit(|| {})
        .build()?
        .check()
        .await
}

/// Downloads the new version, unless that is done. Call with `working` held.
async fn download<R: Runtime>(app: &AppHandle<R>, updates: &Updates) -> CommandResult<()> {
    let update = {
        let inner = updates.locked();
        if inner.package.is_some() {
            return Ok(());
        }
        inner.update.clone().ok_or("There is no update to install.")?
    };
    updates.change(app, |inner| {
        inner.status.phase = Phase::Downloading;
        inner.status.done = 0;
        inner.status.total = 0;
        inner.status.ask = false;
    });
    let mut done = 0u64;
    let mut shown = 0u64;
    let on_chunk = |chunk: usize, total: Option<u64>| {
        done += chunk as u64;
        let total = total.unwrap_or(0);
        // About once per percent.
        if done - shown >= (total / 100).max(64 * 1024) || done == total {
            shown = done;
            updates.change(app, |inner| {
                inner.status.done = done;
                inner.status.total = total;
            });
        }
    };
    let result = update.download(on_chunk, || {}).await;
    updates.change(app, |inner| match result {
        Ok(package) => {
            inner.package = Some(package);
            inner.status.phase = Phase::Ready;
            Ok(())
        }
        Err(e) => {
            inner.status.phase = Phase::Available;
            Err(format!("The update couldn't be downloaded: {e}"))
        }
    })
}

/// Downloads an update to install when Coffer closes.
async fn download_for_later<R: Runtime>(app: &AppHandle<R>, updates: &Updates) -> CommandResult<()> {
    download(app, updates).await?;
    // Turned off during the download.
    if !updates.auto() {
        updates.change(app, discard);
    }
    Ok(())
}

/// Forgets a finished download, so closing Coffer doesn't install it.
fn discard(inner: &mut Inner) {
    if inner.package.take().is_some() {
        inner.status.phase = Phase::Available;
    }
}

/// The update is in place, but this process goes on. Forgets the download,
/// so closing Coffer doesn't install it again.
fn installed(inner: &mut Inner) {
    inner.package = None;
    inner.update = None;
    inner.status.phase = Phase::Installed;
    inner.status.ask = false;
}

/// Installs the downloaded update. On success Coffer exits, and starts
/// again if `restart`. Refused while a game would be interrupted.
fn install<R: Runtime>(app: &AppHandle<R>, restart: bool) -> CommandResult<()> {
    let updates = app.state::<Updates>();
    let kind = Kind::current().ok_or("This copy of Coffer can't update itself.")?;
    if app.state::<ClientState>().games.work_in_progress() {
        return Err("A game is running, syncing or being installed. The update is ready: install it when that \
                    is done, or close Coffer then."
            .into());
    }
    // Read before the swap: Linux follows the program to its new name.
    let exe = std::env::current_exe().map_err(|e| format!("Coffer can't tell where its own program is: {e}"))?;
    let (update, package) = {
        let mut inner = updates.locked();
        let update = inner.update.clone().ok_or("There is no update to install.")?;
        // Taken, so exiting below doesn't install it a second time.
        (update, inner.package.take().ok_or("The update isn't downloaded yet.")?)
    };
    updates.change(app, |inner| inner.status.phase = Phase::Installing);
    let result = match kind {
        // On success the plugin exits Coffer itself, once the installer runs.
        Kind::Nsis | Kind::Msi => {
            update.restart_after_install(restart).install(&package).map_err(|e| format!("The update didn't start: {e}"))
        }
        Kind::Standalone => swap_program(&exe, &package).map_err(|e| {
            format!("Coffer couldn't replace {}: {e}. Download the new version and replace it yourself.", exe.display())
        }),
    };
    if result.is_err() {
        updates.change(app, |inner| {
            inner.package = Some(package);
            inner.status.phase = Phase::Ready;
        });
        return result;
    }
    if restart {
        if let Err(e) = std::process::Command::new(&exe).spawn() {
            updates.change(app, installed);
            return Err(format!("Coffer is updated, but didn't start again: {e}. Close it and start it yourself."));
        }
        app.exit(0);
    }
    Ok(())
}

/// Coffer is closing: installs an update that is ready, without starting
/// Coffer again.
pub fn on_exit<R: Runtime>(app: &AppHandle<R>) {
    let ready = app.try_state::<Updates>().is_some_and(|updates| updates.locked().package.is_some());
    // Windows would cut an installer short while it shuts down.
    if ready && !platform::shutting_down() {
        // It is found again the next time Coffer runs.
        let _ = install(app, false);
    }
}

fn beside(exe: &Path, suffix: &str) -> PathBuf {
    let mut name = exe.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

/// Puts `program` in the place of `exe`, which may be running: Windows lets
/// a running program be renamed, but not overwritten. The path stays the
/// same, so shortcuts keep working. On failure the old program is kept.
fn swap_program(exe: &Path, program: &[u8]) -> io::Result<()> {
    let (new, old) = (beside(exe, ".new"), beside(exe, ".old"));
    let write = || -> io::Result<()> {
        let mut file = std::fs::File::create(&new)?;
        file.write_all(program)?;
        file.set_permissions(std::fs::metadata(exe)?.permissions())?;
        file.sync_all()
    };
    let swap = || -> io::Result<()> {
        write()?;
        std::fs::rename(exe, &old)?;
        std::fs::rename(&new, exe).inspect_err(|_| {
            let _ = std::fs::rename(&old, exe);
        })
    };
    swap().inspect_err(|_| {
        let _ = std::fs::remove_file(&new);
    })
}

/// Deletes the previous program after an update. It may still be closing,
/// so this tries for a while.
async fn remove_leftovers(exe: &Path) {
    let old = beside(exe, ".old");
    for _ in 0..20 {
        match std::fs::remove_file(&old) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => tokio::time::sleep(Duration::from_millis(500)).await,
            _ => return,
        }
    }
}

#[tauri::command]
pub fn update_status(updates: State<'_, Updates>) -> UpdateStatus {
    updates.locked().status.clone()
}

/// The user asked to look for updates now.
#[tauri::command]
pub async fn check_for_updates<R: Runtime>(app: AppHandle<R>, updates: State<'_, Updates>) -> CommandResult<()> {
    if !updates.locked().status.supported {
        return Err("This build of Coffer doesn't update itself.".into());
    }
    let _working = updates.working.lock().await;
    check(&app, &updates).await?;
    if updates.auto() && updates.locked().update.is_some() {
        download_for_later(&app, &updates).await?;
    }
    Ok(())
}

/// The user chose to update now: downloads the update if needed, installs
/// it and starts Coffer again.
#[tauri::command]
pub async fn install_update<R: Runtime>(app: AppHandle<R>, updates: State<'_, Updates>) -> CommandResult<()> {
    let _working = updates.working.lock().await;
    download(&app, &updates).await?;
    install(&app, true)
}

#[tauri::command]
pub async fn set_auto_update<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, ClientState>,
    updates: State<'_, Updates>,
    on: bool,
) -> CommandResult<()> {
    state.save_config(|config| config.auto_update = on).await?;
    updates.change(&app, |inner| {
        inner.status.auto = on;
        inner.status.ask = false;
        if !on {
            discard(inner);
        }
    });
    if on && updates.locked().update.is_some() {
        tauri::async_runtime::spawn(async move {
            let updates = app.state::<Updates>();
            let _working = updates.working.lock().await;
            // Tried again at the next check if it fails.
            let _ = download_for_later(&app, &updates).await;
        });
    }
    Ok(())
}

/// The user chose "Later": doesn't ask about this version again. The top
/// bar and the settings still offer it.
#[tauri::command]
pub async fn postpone_update<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, ClientState>,
    updates: State<'_, Updates>,
) -> CommandResult<()> {
    let version = updates.locked().status.version.clone();
    updates.change(&app, |inner| inner.status.ask = false);
    state.save_config(|config| config.postponed_update = version).await
}

/// Opens the new version's page on GitHub, with what changed.
#[tauri::command]
pub fn open_release_page(updates: State<'_, Updates>) -> CommandResult<()> {
    let version = updates.locked().status.version.clone().ok_or("There is no update.")?;
    open::that_detached(release_page(&version)).map_err(|e| e.to_string())
}

fn release_page(version: &str) -> String {
    format!("{}/releases/tag/v{version}", env!("CARGO_PKG_REPOSITORY"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swaps_the_program_and_keeps_the_old_one_until_the_next_start() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("Coffer_0.1.0_x64-standalone.exe");
        std::fs::write(&exe, b"one").unwrap();
        // Left behind by an earlier update.
        std::fs::write(beside(&exe, ".old"), b"zero").unwrap();
        swap_program(&exe, b"two").unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"two");
        assert_eq!(std::fs::read(beside(&exe, ".old")).unwrap(), b"one");
        assert!(!beside(&exe, ".new").exists());

        tauri::async_runtime::block_on(remove_leftovers(&exe));
        assert!(!beside(&exe, ".old").exists());
        assert_eq!(std::fs::read(&exe).unwrap(), b"two");
    }

    #[test]
    fn a_failed_swap_keeps_the_old_program() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("coffer.exe");
        std::fs::write(&exe, b"one").unwrap();
        // The old program can't be moved aside.
        std::fs::create_dir_all(beside(&exe, ".old").join("in the way")).unwrap();
        swap_program(&exe, b"two").unwrap_err();
        assert_eq!(std::fs::read(&exe).unwrap(), b"one");
        assert!(!beside(&exe, ".new").exists());
    }

    /// The point of renaming: the program is running while it is replaced.
    #[test]
    fn swaps_a_running_program() {
        let dir = tempfile::tempdir().unwrap();
        let (source, args): (PathBuf, &[&str]) = if cfg!(windows) {
            (PathBuf::from(std::env::var("SYSTEMROOT").unwrap()).join(r"System32\PING.EXE"), &["-n", "30", "127.0.0.1"])
        } else {
            ("/bin/sleep".into(), &["30"])
        };
        let exe = dir.path().join("running.exe");
        std::fs::copy(source, &exe).unwrap();
        let mut child =
            std::process::Command::new(&exe).args(args).stdout(std::process::Stdio::null()).spawn().unwrap();
        let swapped = swap_program(&exe, b"two");
        let running = child.try_wait().unwrap().is_none();
        child.kill().unwrap();
        child.wait().unwrap();
        swapped.unwrap();
        assert!(running);
        assert_eq!(std::fs::read(&exe).unwrap(), b"two");
    }

    #[test]
    fn release_pages() {
        assert_eq!(release_page("0.2.0"), "https://github.com/photoncody/coffer/releases/tag/v0.2.0");
    }

    /// `scripts/update_manifest.py` writes these names.
    #[test]
    #[cfg(all(windows, target_arch = "x86_64"))]
    fn targets_match_the_manifest() {
        assert_eq!(Kind::Nsis.target(), "windows-x86_64-nsis");
        assert_eq!(Kind::Msi.target(), "windows-x86_64-msi");
        assert_eq!(Kind::Standalone.target(), "windows-x86_64-standalone");
    }
}
