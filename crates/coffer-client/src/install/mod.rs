//! Installing a game: download, extract, run its installer (or move the
//! portable game into place), then work out how to start it.

pub mod detect;
pub mod download;
pub mod extract;
pub mod plan;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result, anyhow, bail};
use coffer_core::api::GameDetail;
use coffer_core::filename::GameKind;
use serde::Serialize;

use self::detect::{Installer, InstallerKind};
use self::plan::{InstallPlan, Step};
use crate::installed::{InstalledGame, MARKER_FILE, SetupRecord, folder_name};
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
        let plan = {
            let (extracted, kind, title, over) =
                (extracted.to_path_buf(), game.summary.kind, game.summary.title.clone(), game.installer.clone());
            tokio::task::spawn_blocking(move || plan::plan_install(&extracted, kind, &title, &over))
                .await?
                .map_err(|e| anyhow!(e))?
        };
        let (setup, uninstaller) = match plan.steps.is_empty() {
            false => self.run_installers(plan, &target).await?,
            true => {
                if matches!(game.summary.kind, GameKind::WindowsSetup) && game.installer.is_default() {
                    tracing_warn(&format!(
                        "{}: tagged as an installer but none was found; installing as portable",
                        game.file_name
                    ));
                }
                self.report(Phase::Installing, 0, 0, Some("Moving files into place".into()));
                let root = detect::content_root(extracted);
                let target2 = target.clone();
                tokio::task::spawn_blocking(move || move_dir(&root, &target2)).await??;
                if !has_files(&target) {
                    bail!("the archive has no files to install in {}", target.display());
                }
                (SetupRecord::default(), detect::find_uninstallers(&target).into_iter().next())
            }
        };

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
            uninstaller,
            size_bytes: dir_size(&target),
            install_dir: target.clone(),
            launch,
            admin_launch: game.launch_override.clone(),
            user_launch: game.my_launch.clone(),
            installed_at: now(),
            last_played_at: None,
            play_seconds: 0,
            save_sync: Default::default(),
            mods: Vec::new(),
            setup,
        };
        std::fs::write(target.join(MARKER_FILE), serde_json::to_vec_pretty(&record)?)
            .context("cannot write to the install folder")?;
        Ok(record)
    }

    async fn run_installers(&self, plan: InstallPlan, target: &Path) -> Result<(SetupRecord, Uninstaller)> {
        if !platform::RUNS_WINDOWS_INSTALLERS {
            bail!("this game comes with a Windows installer, which can only run on Windows");
        }
        let (target, report) = (target.to_path_buf(), self.report.clone());
        tokio::task::spawn_blocking(move || {
            let total = plan.steps.len();
            run_steps(plan, &target, &mut |i, step| {
                let which = if total > 1 { format!("{} of {total}: {}. ", i + 1, step.label) } else { String::new() };
                run_installer(&step.installer, &target, &|message| {
                    report(Phase::Installing, 0, 0, Some(format!("{which}{message}")));
                })
            })
        })
        .await?
    }
}

type Uninstaller = Option<(String, InstallerKind)>;

fn has_files(dir: &Path) -> bool {
    std::fs::read_dir(dir).map(|mut d| d.next().is_some()).unwrap_or(false)
}

/// Runs a plan's installers in order with `run`. When the game's own
/// installer fails, so does the install. When a later one does, the rest
/// (which may build on it) are left out and the game is kept, with the
/// problem on record: there is a game to play, and downloading it all again
/// would not help.
fn run_steps(
    plan: InstallPlan,
    target: &Path,
    run: &mut dyn FnMut(usize, &Step) -> Result<()>,
) -> Result<(SetupRecord, Uninstaller)> {
    let mut setup = SetupRecord { skipped: plan.skipped, ..Default::default() };
    let mut uninstaller = None;
    let mut known = Vec::new();
    for (i, step) in plan.steps.iter().enumerate() {
        let result = run(i, step);
        if i == 0 {
            result?;
            if !has_files(target) {
                bail!("the installer finished, but nothing was installed in {}", target.display());
            }
            // Before others add theirs.
            known = detect::find_uninstallers(target);
            uninstaller = known.first().cloned();
            setup.steps.push(step.label.clone());
            continue;
        }
        // In the order they appear, as names don't tell. A step that failed
        // may have added one too.
        for added in detect::find_uninstallers(target) {
            if !known.contains(&added) {
                known.push(added.clone());
                setup.extra_uninstallers.push(added);
            }
        }
        if let Err(e) = result {
            let rest: Vec<&str> = plan.steps[i + 1..].iter().map(|s| s.label.as_str()).collect();
            let mut problem = format!("{} was not installed: {e:#}.", step.label);
            if !rest.is_empty() {
                problem.push_str(&format!(" Not run after it: {}.", rest.join(", ")));
            }
            setup.problem = Some(problem);
            break;
        }
        setup.steps.push(step.label.clone());
    }
    Ok((setup, uninstaller))
}

/// Runs one installer and waits for it.
fn run_installer(installer: &Installer, target: &Path, tell: &dyn Fn(&str)) -> Result<()> {
    let detect::InstallerCommand { program, args, interactive } = installer.command(target);
    if interactive {
        tell(&format!("Follow the installer, and choose this folder: {}", target.display()));
    } else {
        tell("Installing. Windows may ask for permission.");
    }
    let code = platform::start(&program, &args, installer.path.parent())
        .and_then(platform::Process::wait)
        .map_err(|e| anyhow!("the installer could not start: {e}"))?;
    if !installer.succeeded(code) {
        bail!("the installer stopped with error code {}", describe_code(code));
    }
    Ok(())
}

/// An exit code for people. Windows' own codes, such as the one for a crash,
/// are known by their hexadecimal form.
fn describe_code(code: u32) -> String {
    if code >= 0x8000_0000 { format!("{code} (0x{code:08X})") } else { code.to_string() }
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
    if platform::RUNS_WINDOWS_INSTALLERS {
        // What came last goes first. The game's folder is deleted anyway, so
        // a patch or mod that won't uninstall doesn't keep the game.
        for extra in game.setup.extra_uninstallers.iter().rev() {
            if let Err(e) = run_uninstaller(&dir, extra).await {
                tracing_warn(&format!("{}: {}: {e:#}", game.title, extra.0));
            }
        }
        if let Some(own) = &game.uninstaller {
            run_uninstaller(&dir, own).await?;
        }
    }
    if dir.exists() {
        tokio::fs::remove_dir_all(&dir)
            .await
            .with_context(|| format!("could not delete {} (is the game still running?)", dir.display()))?;
    }
    Ok(())
}

async fn run_uninstaller(dir: &Path, (name, kind): &(String, InstallerKind)) -> Result<()> {
    let program = dir.join(name);
    if !program.is_file() {
        return Ok(());
    }
    let args = match kind {
        InstallerKind::Inno => "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART".to_string(),
        // _?= makes the NSIS uninstaller run in place and wait.
        InstallerKind::Nsis => format!("/S _?={}", dir.display()),
        _ => String::new(),
    };
    let working = dir.to_path_buf();
    let code = tokio::task::spawn_blocking(move || platform::start(&program, &args, Some(&working))?.wait())
        .await?
        .map_err(|e| anyhow!("the uninstaller could not start: {e}"))?;
    if code != 0 {
        bail!("the game's uninstaller stopped with error code {}", describe_code(code));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(labels: &[&str]) -> InstallPlan {
        let step = |l: &&str| Step { label: l.to_string(), installer: Installer::new(l.into(), InstallerKind::Inno) };
        InstallPlan { steps: labels.iter().map(step).collect(), skipped: vec!["other.exe".into()] }
    }

    #[test]
    fn installers_run_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let mut ran = Vec::new();
        let (setup, uninstaller) =
            run_steps(plan(&["setup.exe", "patch.exe", "mod.exe"]), dir.path(), &mut |i, step| {
                ran.push((i, step.label.clone()));
                let file = ["unins000.exe", "game.exe", "Uninstall.exe"][i];
                Ok(std::fs::write(dir.path().join(file), b"MZ")?)
            })
            .unwrap();
        assert_eq!(ran, [(0, "setup.exe".into()), (1, "patch.exe".into()), (2, "mod.exe".into())]);
        assert_eq!(setup.steps, ["setup.exe", "patch.exe", "mod.exe"]);
        assert_eq!((setup.skipped, setup.problem), (vec!["other.exe".to_string()], None));
        // The game's own uninstaller, although the mod's sorts before it.
        assert_eq!(uninstaller, Some(("unins000.exe".into(), InstallerKind::Inno)));
        assert_eq!(setup.extra_uninstallers, [("Uninstall.exe".to_string(), InstallerKind::Nsis)]);
    }

    #[test]
    fn extra_uninstallers_are_kept_in_install_order() {
        // Each step's files; names that sort differently.
        for (files, extra) in [
            ([&["unins000.exe"][..], &["unins001.exe"], &["Uninstall.exe"]], ["unins001.exe", "Uninstall.exe"]),
            ([&["unins000.exe"][..], &["uninstall.exe"], &["unins001.exe"]], ["uninstall.exe", "unins001.exe"]),
            // The game's second one is not a patch's.
            (
                [&["unins000.exe", "uninst.exe"][..], &["uninstall.exe"], &["unins001.exe"]],
                ["uninstall.exe", "unins001.exe"],
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let (setup, own) = run_steps(plan(&["setup.exe", "a.exe", "b.exe"]), dir.path(), &mut |i, _| {
                for file in files[i] {
                    std::fs::write(dir.path().join(file), b"MZ")?;
                }
                // The last one fails after adding its uninstaller.
                if i == 2 { bail!("no") } else { Ok(()) }
            })
            .unwrap();
            assert_eq!(own.unwrap().0, "unins000.exe");
            let names: Vec<_> = setup.extra_uninstallers.iter().map(|(name, _)| name.as_str()).collect();
            assert_eq!(names, extra);
        }
    }

    #[test]
    fn a_failing_patch_keeps_the_game_but_stops() {
        let dir = tempfile::tempdir().unwrap();
        let mut run = |i: usize, _: &Step| {
            if i == 1 {
                bail!("the installer stopped with error code 5");
            }
            assert_eq!(i, 0, "ran past the failure");
            Ok(std::fs::write(dir.path().join("game.exe"), b"MZ")?)
        };
        let (setup, _) = run_steps(plan(&["setup.exe", "p1.exe", "p2.exe"]), dir.path(), &mut run).unwrap();
        assert_eq!(setup.steps, ["setup.exe"]);
        assert_eq!(
            setup.problem.unwrap(),
            "p1.exe was not installed: the installer stopped with error code 5. Not run after it: p2.exe."
        );
    }

    #[test]
    fn a_failing_game_installer_fails_the_install() {
        let dir = tempfile::tempdir().unwrap();
        let steps = &["setup.exe", "p1.exe"];
        assert!(run_steps(plan(steps), dir.path(), &mut |_, _| bail!("no")).is_err());
        // So does one that installs nothing; the patch isn't tried.
        let mut runs = 0;
        let result = run_steps(plan(steps), dir.path(), &mut |_, _| {
            runs += 1;
            Ok(())
        });
        assert!(result.unwrap_err().to_string().contains("nothing was installed"));
        assert_eq!(runs, 1);
    }

    #[test]
    fn accepts_the_exit_codes_an_admin_set() {
        const CRASHED: u32 = 0xC000041D;
        let mut installer = Installer::new("setup.exe".into(), InstallerKind::Inno);
        assert!(installer.succeeded(0) && installer.succeeded(3010));
        assert!(!installer.succeeded(5) && !installer.succeeded(CRASHED));
        installer.ok_codes = vec![CRASHED];
        assert!(installer.succeeded(0) && installer.succeeded(3010) && installer.succeeded(CRASHED));
        assert!(!installer.succeeded(5));

        assert_eq!(describe_code(5), "5");
        assert_eq!(describe_code(CRASHED), "3221226525 (0xC000041D)");
    }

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
            admin_launch: None,
            user_launch: None,
            uninstaller: None,
            installed_at: 0,
            size_bytes: 0,
            last_played_at: None,
            play_seconds: 0,
            save_sync: Default::default(),
            mods: Vec::new(),
            setup: Default::default(),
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
