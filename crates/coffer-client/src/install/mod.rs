//! Installing a game: download, extract, run its installer (or move the
//! portable game into place), then work out how to start it.

pub mod detect;
pub mod download;
pub mod extract;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result, anyhow, bail};
use coffer_core::api::GameDetail;
use coffer_core::filename::GameKind;
use serde::Serialize;

use self::detect::{Installer, InstallerKind};
use crate::installed::{InstalledGame, MARKER_FILE, folder_name};
use crate::platform;

/// Where an install is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Queued,
    Downloading,
    Extracting,
    Installing,
    Finishing,
    Done,
    Failed,
    Cancelled,
}

/// Progress callback: phase, bytes done, bytes total, message for the user.
pub type Report = Arc<dyn Fn(Phase, u64, u64, Option<String>) + Send + Sync>;

pub struct InstallJob {
    pub http: reqwest::Client,
    pub server_url: String,
    pub token: String,
    pub game: GameDetail,
    pub install_root: PathBuf,
    pub cancel: Arc<AtomicBool>,
    pub report: Report,
}

/// Temporary files for one game live in `<install root>/.coffer-temp/<id>`,
/// on the same disk as the install, so moving a portable game is instant.
pub fn temp_dir(install_root: &Path, game_id: i64) -> PathBuf {
    install_root.join(".coffer-temp").join(game_id.to_string())
}

/// A folder under `root` for `title` that is free to use.
fn pick_target(root: &Path, title: &str) -> PathBuf {
    let base = folder_name(title);
    for n in 1.. {
        let name = if n == 1 { base.clone() } else { format!("{base} ({n})") };
        let candidate = root.join(name);
        let empty = std::fs::read_dir(&candidate).map(|mut d| d.next().is_none()).unwrap_or(true);
        if empty {
            return candidate;
        }
    }
    unreachable!()
}

fn dir_size(dir: &Path) -> u64 {
    let mut total = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else { continue };
        for e in entries.filter_map(Result::ok) {
            match e.file_type() {
                Ok(t) if t.is_dir() => stack.push(e.path()),
                Ok(t) if t.is_file() => total += e.metadata().map(|m| m.len()).unwrap_or(0),
                _ => {}
            }
        }
    }
    total
}

fn gib(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / 1_073_741_824.0)
}

/// Moves a folder, falling back to copy-and-delete across disks.
fn move_dir(from: &Path, to: &Path) -> Result<()> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if to.exists() {
        std::fs::remove_dir(to).with_context(|| format!("{} is not empty", to.display()))?;
    }
    if std::fs::rename(from, to).is_ok() {
        return Ok(());
    }
    copy_dir(from, to)?;
    std::fs::remove_dir_all(from)?;
    Ok(())
}

fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)?.filter_map(Result::ok) {
        let dest = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_dir(&e.path(), &dest)?;
        } else {
            std::fs::copy(e.path(), &dest)?;
        }
    }
    Ok(())
}

impl InstallJob {
    fn report(&self, phase: Phase, done: u64, total: u64, message: Option<String>) {
        (self.report)(phase, done, total, message);
    }

    /// Runs the whole install. On failure or cancel the partial download is
    /// kept (the next attempt resumes it) and everything else is removed.
    pub async fn run(self) -> Result<InstalledGame> {
        let temp = temp_dir(&self.install_root, self.game.summary.id);
        let extracted = temp.join("extracted");
        let archive = temp.join(format!("{}.{}", self.game.summary.id, self.game.summary.format.extension()));
        let result = self.run_inner(&archive, &extracted).await;
        let _ = tokio::fs::remove_dir_all(&extracted).await;
        let _ = tokio::fs::remove_file(&archive).await;
        if result.is_ok() {
            let _ = tokio::fs::remove_dir_all(&temp).await;
        }
        // Remove the temp folder and .coffer-temp when nothing (e.g. a .part file) remains.
        let _ = tokio::fs::remove_dir(&temp).await;
        if let Some(parent) = temp.parent() {
            let _ = tokio::fs::remove_dir(parent).await;
        }
        result
    }

    async fn run_inner(&self, archive: &Path, extracted: &Path) -> Result<InstalledGame> {
        let game = &self.game;
        let id = game.summary.id;
        let size = game.summary.size_bytes.max(0) as u64;
        let format = game.summary.format;
        tokio::fs::create_dir_all(&self.install_root)
            .await
            .with_context(|| format!("cannot create the install folder {}", self.install_root.display()))?;

        // Room for the archive, the extracted files and the installed game.
        let already = tokio::fs::metadata(download_part(archive)).await.map(|m| m.len()).unwrap_or(0);
        let factor = if game.summary.kind == GameKind::WindowsPortable { 2 } else { 3 };
        let needed = size.saturating_mul(factor).saturating_sub(already);
        if let Some(free) = platform::free_space(&self.install_root)
            && free < needed
        {
            bail!(
                "not enough disk space in {}: about {} needed, {} free",
                self.install_root.display(),
                gib(needed),
                gib(free)
            );
        }

        // 1. Download.
        self.report(Phase::Downloading, already, size, None);
        let report = self.report.clone();
        let mut last_sent = std::time::Instant::now();
        download::Download {
            http: &self.http,
            url: format!("{}/api/v1/games/{id}/download", self.server_url),
            token: &self.token,
            dest: archive.to_path_buf(),
            cancel: self.cancel.clone(),
        }
        .run(move |done, total| {
            if last_sent.elapsed().as_millis() >= 250 || done == total {
                last_sent = std::time::Instant::now();
                report(Phase::Downloading, done, total, None);
            }
        })
        .await?;

        // 2. Extract.
        self.report(Phase::Extracting, 0, 0, None);
        let _ = tokio::fs::remove_dir_all(extracted).await;
        {
            let (archive, extracted, cancel, report) =
                (archive.to_path_buf(), extracted.to_path_buf(), self.cancel.clone(), self.report.clone());
            tokio::task::spawn_blocking(move || {
                let mut last_sent = std::time::Instant::now();
                let mut progress = |done: u64, total: u64| {
                    if last_sent.elapsed().as_millis() >= 250 || done == total {
                        last_sent = std::time::Instant::now();
                        report(Phase::Extracting, done, total, None);
                    }
                };
                extract::extract(&archive, format, &extracted, &cancel, &mut progress)
            })
            .await??;
        }
        // The archive is no longer needed; free the space before installing.
        let _ = tokio::fs::remove_file(archive).await;

        // 3. Install.
        let target = pick_target(&self.install_root, &game.summary.title);
        let installer = match game.summary.kind {
            GameKind::WindowsPortable | GameKind::LinuxPortable => None,
            _ => detect::find_installer(extracted),
        };
        match installer {
            Some(installer) => self.run_installer(&installer, &target).await?,
            None => {
                if matches!(game.summary.kind, GameKind::WindowsSetup) {
                    tracing_warn(&format!(
                        "{}: tagged as an installer but none was found; installing as portable",
                        game.file_name
                    ));
                }
                self.report(Phase::Installing, 0, 0, Some("Moving files into place".into()));
                let root = detect::content_root(extracted);
                let target2 = target.clone();
                tokio::task::spawn_blocking(move || move_dir(&root, &target2)).await??;
            }
        }
        let has_files = std::fs::read_dir(&target).map(|mut d| d.next().is_some()).unwrap_or(false);
        if !has_files {
            bail!("the installer finished, but nothing was installed in {}", target.display());
        }

        // 4. Work out how to start it.
        self.report(Phase::Finishing, 0, 0, None);
        let launch = detect::gog_launch_target(&target).or_else(|| {
            detect::executable_candidates(&target, &game.summary.title)
                .into_iter()
                .next()
                .map(|exe| detect::LaunchTarget { exe, args: String::new(), working_dir: String::new() })
        });
        let record = InstalledGame {
            game_id: id,
            server_url: self.server_url.clone(),
            title: game.summary.title.clone(),
            version: game.summary.version.clone(),
            file_name: game.file_name.clone(),
            uninstaller: detect::find_uninstaller(&target),
            size_bytes: dir_size(&target),
            install_dir: target.clone(),
            launch,
            installed_at: now(),
            last_played_at: None,
            play_seconds: 0,
            save_sync: Default::default(),
            mods: Vec::new(),
        };
        std::fs::write(target.join(MARKER_FILE), serde_json::to_vec_pretty(&record)?)
            .context("cannot write to the install folder")?;
        Ok(record)
    }

    async fn run_installer(&self, installer: &Installer, target: &Path) -> Result<()> {
        if !platform::RUNS_WINDOWS_INSTALLERS {
            bail!("this game comes with a Windows installer, which can only run on Windows");
        }
        let (program, args, message) = match (installer.kind, installer.silent_args(target)) {
            (InstallerKind::Msi, Some(args)) => {
                (PathBuf::from("msiexec.exe"), args, "Installing. Windows may ask for permission.".to_string())
            }
            (_, Some(args)) => {
                (installer.path.clone(), args, "Installing. Windows may ask for permission.".to_string())
            }
            (_, None) => (
                installer.path.clone(),
                String::new(),
                format!("Follow the installer, and choose this folder: {}", target.display()),
            ),
        };
        self.report(Phase::Installing, 0, 0, Some(message));
        let working_dir = installer.path.parent().map(Path::to_path_buf);
        let code =
            tokio::task::spawn_blocking(move || platform::start(&program, &args, working_dir.as_deref())?.wait())
                .await?
                .map_err(|e| anyhow!("the installer could not start: {e}"))?;
        // 3010: success, restart required (MSI).
        if code != 0 && code != 3010 {
            bail!("the installer stopped with error code {code}");
        }
        Ok(())
    }
}

fn download_part(archive: &Path) -> PathBuf {
    let mut name = archive.as_os_str().to_owned();
    name.push(".part");
    PathBuf::from(name)
}

fn tracing_warn(message: &str) {
    eprintln!("warning: {message}");
}

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Removes an installed game: runs its uninstaller when it has one, then
/// deletes what is left of the folder. Only folders with Coffer's marker
/// file are deleted.
pub async fn uninstall(game: &InstalledGame) -> Result<()> {
    let dir = game.install_dir.clone();
    if !dir.exists() {
        return Ok(()); // Already gone; just forget it.
    }
    if !dir.join(MARKER_FILE).is_file() {
        bail!("{} was not installed by Coffer, so it was not deleted. Remove it by hand.", dir.display());
    }
    if let Some((name, kind)) = game.uninstaller.clone()
        && platform::RUNS_WINDOWS_INSTALLERS
        && dir.join(&name).is_file()
    {
        let args = match kind {
            InstallerKind::Inno => "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART".to_string(),
            // _?= makes the NSIS uninstaller run in place and wait.
            InstallerKind::Nsis => format!("/S _?={}", dir.display()),
            _ => String::new(),
        };
        let program = dir.join(&name);
        let working = dir.clone();
        let code = tokio::task::spawn_blocking(move || platform::start(&program, &args, Some(&working))?.wait())
            .await?
            .map_err(|e| anyhow!("the uninstaller could not start: {e}"))?;
        if code != 0 {
            bail!("the game's uninstaller stopped with error code {code}");
        }
    }
    if dir.exists() {
        tokio::fs::remove_dir_all(&dir)
            .await
            .with_context(|| format!("could not delete {} (is the game still running?)", dir.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_a_free_folder() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(pick_target(dir.path(), "Celeste"), dir.path().join("Celeste"));
        std::fs::create_dir_all(dir.path().join("Celeste")).unwrap();
        // An empty folder may be reused.
        assert_eq!(pick_target(dir.path(), "Celeste"), dir.path().join("Celeste"));
        std::fs::write(dir.path().join("Celeste/x"), b"x").unwrap();
        assert_eq!(pick_target(dir.path(), "Celeste"), dir.path().join("Celeste (2)"));
    }

    #[tokio::test]
    async fn uninstall_only_deletes_marked_folders() {
        let dir = tempfile::tempdir().unwrap();
        let install = dir.path().join("Game");
        std::fs::create_dir_all(install.join("bin")).unwrap();
        std::fs::write(install.join("bin/game.exe"), b"MZ").unwrap();
        let record = InstalledGame {
            game_id: 1,
            server_url: "s".into(),
            title: "Game".into(),
            version: None,
            file_name: "g.zip".into(),
            install_dir: install.clone(),
            launch: None,
            uninstaller: None,
            installed_at: 0,
            size_bytes: 0,
            last_played_at: None,
            play_seconds: 0,
            save_sync: Default::default(),
            mods: Vec::new(),
        };
        assert!(uninstall(&record).await.is_err());
        assert!(install.exists());

        std::fs::write(install.join(MARKER_FILE), b"{}").unwrap();
        uninstall(&record).await.unwrap();
        assert!(!install.exists());
        // A folder that is already gone is fine.
        uninstall(&record).await.unwrap();
    }
}
