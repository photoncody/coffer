//! Installing a game: download, extract, run its installer (or move the
//! portable game into place), then work out how to start it.

pub mod detect;
pub mod download;
pub mod extract;
pub mod plan;

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use coffer_core::api::{GameChecksum, GameDetail};
use coffer_core::filename::GameKind;
use serde::Serialize;
use sha2::{Digest, Sha256};

use self::detect::{Installer, InstallerKind};
use self::plan::{InstallPlan, Step};
use crate::installed::{InstalledGame, InstalledStore, MARKER_FILE, SetupRecord, folder_name};
use crate::platform;

/// Where an install is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Queued,
    Downloading,
    Verifying,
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
    /// When true, verified archives are moved into [`archives_dir`] after a
    /// successful install instead of being deleted.
    pub keep_archives: bool,
    pub cancel: Arc<AtomicBool>,
    pub report: Report,
}

/// Temporary files for one game live in `<install root>/.coffer-temp/<id>`,
/// on the same disk as the install, so moving a portable game is instant.
pub fn temp_dir(install_root: &Path, game_id: i64) -> PathBuf {
    install_root.join(".coffer-temp").join(game_id.to_string())
}

/// Folder where verified installer archives are kept when the user chooses to
/// retain them after installing.
pub fn archives_dir(install_root: &Path) -> PathBuf {
    install_root.join("Installers")
}

/// Folder for one game's kept installer archive (`<install root>/Installers/<id>`).
pub fn kept_archive_dir(install_root: &Path, game_id: i64) -> PathBuf {
    archives_dir(install_root).join(game_id.to_string())
}

fn safe_archive_file_name(file_name: &str, game_id: i64) -> String {
    let base = file_name.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String =
        base.chars().map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c }).collect();
    let trimmed = cleaned.trim().trim_end_matches('.');
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        format!("{game_id}.archive")
    } else {
        trimmed.to_string()
    }
}

/// Path where a game's archive is kept when `keep_archives` is enabled.
pub fn kept_archive_path(install_root: &Path, game_id: i64, file_name: &str) -> PathBuf {
    kept_archive_dir(install_root, game_id).join(safe_archive_file_name(file_name, game_id))
}

/// Path where a game's archive lives while downloading or cached after a failed install.
pub fn temp_archive_path(install_root: &Path, game_id: i64, ext: &str) -> PathBuf {
    temp_dir(install_root, game_id).join(format!("{game_id}.{ext}"))
}

/// Returns `(path, size_bytes, kept)` if a complete archive for this game is
/// already cached on disk (either in the kept-archives folder or from a failed install).
pub fn cached_archive_info(
    install_root: &Path,
    game_id: i64,
    file_name: &str,
    ext: &str,
) -> Option<(PathBuf, u64, bool)> {
    let kept = kept_archive_path(install_root, game_id, file_name);
    if let Ok(meta) = std::fs::metadata(&kept)
        && meta.is_file()
    {
        return Some((kept, meta.len(), true));
    }
    let temp = temp_archive_path(install_root, game_id, ext);
    if let Ok(meta) = std::fs::metadata(&temp)
        && meta.is_file()
    {
        return Some((temp, meta.len(), false));
    }
    None
}

/// Removes any cached archive (temp or kept) for `game_id`, cleaning up empty
/// parent folders.
pub fn delete_cached_archive(install_root: &Path, game_id: i64, file_name: &str, ext: &str) -> Result<()> {
    let temp_archive = temp_archive_path(install_root, game_id, ext);
    let _ = std::fs::remove_file(&temp_archive);
    let _ = std::fs::remove_file(verified_sidecar(&temp_archive));
    let temp = temp_dir(install_root, game_id);
    let _ = std::fs::remove_dir(&temp);
    if let Some(parent) = temp.parent() {
        let _ = std::fs::remove_dir(parent);
    }

    let kept_archive = kept_archive_path(install_root, game_id, file_name);
    let _ = std::fs::remove_file(&kept_archive);
    let kept_dir = kept_archive_dir(install_root, game_id);
    let _ = std::fs::remove_dir(&kept_dir);
    if let Some(parent) = kept_dir.parent() {
        let _ = std::fs::remove_dir(parent);
    }
    Ok(())
}

/// Computes the SHA-256 (lowercase hex) of `path`, reporting `(done, total)`
/// bytes and stopping early if `cancel` is set.
pub fn sha256_file(path: &Path, cancel: &AtomicBool, progress: &mut (dyn FnMut(u64, u64) + Send)) -> Result<String> {
    let mut file = std::fs::File::open(path).with_context(|| format!("cannot open {}", path.display()))?;
    let total = file.metadata().map(|m| m.len()).unwrap_or(0);
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut done: u64 = 0;
    let mut last_sent = std::time::Instant::now();
    progress(0, total);
    loop {
        if cancel.load(Ordering::Relaxed) {
            bail!("cancelled");
        }
        let n = file.read(&mut buf).with_context(|| format!("cannot read {}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        done += n as u64;
        if last_sent.elapsed().as_millis() >= 250 || done == total {
            last_sent = std::time::Instant::now();
            progress(done, total);
        }
    }
    progress(done, total);
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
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

pub(crate) fn dir_size(dir: &Path) -> u64 {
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

/// Estimated free bytes still needed in the install folder.
///
/// Portable games peak at `archive + extracted` (2x archive size; moving into
/// place on the same disk is instant). Installer games keep the verified archive
/// until installation finishes, so peak usage is `archive + extracted + installed`
/// (4x archive size, leaving room for an installed game up to 2x the archive).
fn required_install_space(archive_size: u64, kind: GameKind, already_on_disk: u64) -> u64 {
    let factor = if kind == GameKind::WindowsPortable { 2 } else { 4 };
    archive_size.saturating_mul(factor).saturating_sub(already_on_disk)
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

/// Moves a file, falling back to copy-and-delete across disks.
fn move_file(from: &Path, to: &Path) -> Result<()> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if std::fs::rename(from, to).is_ok() {
        return Ok(());
    }
    std::fs::copy(from, to)?;
    std::fs::remove_file(from)?;
    Ok(())
}

impl InstallJob {
    fn report(&self, phase: Phase, done: u64, total: u64, message: Option<String>) {
        (self.report)(phase, done, total, message);
    }

    /// Fetches the server's live SHA-256 checksum for this game (validated
    /// against the file on disk), or `Ok(None)` when connected to an older
    /// server that does not provide `/sha256`.
    async fn fetch_expected_sha256(&self) -> Result<Option<(String, Option<i64>)>> {
        let url = format!("{}/api/v1/games/{}/sha256", self.server_url, self.game.summary.id);
        let cancel = self.cancel.clone();
        let request = self.http.get(&url).bearer_auth(&self.token).send();
        let response = tokio::select! {
            res = request => res.context("cannot reach the server")?,
            _ = async {
                while !cancel.load(Ordering::Relaxed) {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            } => bail!("cancelled"),
        };
        match response.status() {
            reqwest::StatusCode::OK => {
                let checksum: GameChecksum = response.json().await.context("unexpected checksum response")?;
                Ok(Some((checksum.sha256, Some(checksum.size_bytes))))
            }
            reqwest::StatusCode::NOT_FOUND => Ok(None),
            reqwest::StatusCode::UNAUTHORIZED => bail!("this computer is no longer connected to the server"),
            other => bail!("could not get the archive checksum from the server ({other})"),
        }
    }

    async fn hash_archive(&self, path: &Path, message: Option<String>) -> Result<String> {
        let path = path.to_path_buf();
        let cancel = self.cancel.clone();
        let report = self.report.clone();
        tokio::task::spawn_blocking(move || {
            let mut progress = |done: u64, total: u64| {
                report(Phase::Verifying, done, total, message.clone());
            };
            sha256_file(&path, &cancel, &mut progress)
        })
        .await?
    }

    /// Runs the whole install.
    ///
    /// - A bad download (SHA-256 mismatch, or a corrupt archive on an older
    ///   server without checksums) is deleted immediately so it is never kept.
    /// - Complete archives stay on disk across transient checksum errors,
    ///   cancellation during verification, or failed installs, and are always
    ///   re-verified against the server before being reused.
    /// - After a successful install, the archive is moved to `Installers/<id>/`
    ///   when `keep_archives` is true, or deleted when false.
    pub async fn run(self) -> Result<InstalledGame> {
        let _awake = platform::keep_awake("Coffer is installing");
        let id = self.game.summary.id;
        let temp = temp_dir(&self.install_root, id);
        let extracted = temp.join("extracted");
        let temp_archive = temp_archive_path(&self.install_root, id, self.game.summary.format.extension());
        let kept_archive = kept_archive_path(&self.install_root, id, &self.game.file_name);

        let mut from_kept = false;
        let result = self.run_inner(&temp_archive, &kept_archive, &extracted, &mut from_kept).await;

        let _ = tokio::fs::remove_dir_all(&extracted).await;
        if result.is_ok() {
            if self.keep_archives {
                if !from_kept && temp_archive.is_file() {
                    let kept_dir = kept_archive_dir(&self.install_root, id);
                    let src = temp_archive.clone();
                    let dst = kept_archive.clone();
                    let move_res = tokio::task::spawn_blocking(move || -> Result<()> {
                        // Drop any older version's kept archive for the same game first.
                        if let Ok(entries) = std::fs::read_dir(&kept_dir) {
                            for e in entries.filter_map(Result::ok) {
                                if e.path() != dst {
                                    let _ = std::fs::remove_file(e.path());
                                }
                            }
                        }
                        move_file(&src, &dst)
                    })
                    .await;
                    if let Err(e) = move_res.map_err(anyhow::Error::from).and_then(|r| r) {
                        tracing_warn(&format!("{}: could not keep installer archive: {e:#}", self.game.file_name));
                    }
                }
                let _ = tokio::fs::remove_dir_all(&temp).await;
            } else {
                let _ = tokio::fs::remove_file(&temp_archive).await;
                let _ = tokio::fs::remove_file(verified_sidecar(&temp_archive)).await;
                let _ = tokio::fs::remove_dir_all(&temp).await;
            }
        }
        // Remove the temp folder and .coffer-temp when nothing remains.
        let _ = tokio::fs::remove_dir(&temp).await;
        if let Some(parent) = temp.parent() {
            let _ = tokio::fs::remove_dir(parent).await;
        }
        result
    }

    async fn run_inner(
        &self,
        temp_archive: &Path,
        kept_archive: &Path,
        extracted: &Path,
        from_kept: &mut bool,
    ) -> Result<InstalledGame> {
        let game = &self.game;
        let id = game.summary.id;
        let size = game.summary.size_bytes.max(0) as u64;
        let format = game.summary.format;
        tokio::fs::create_dir_all(&self.install_root)
            .await
            .with_context(|| format!("cannot create the install folder {}", self.install_root.display()))?;

        // Live server checksum: `None` means not queried yet, `Some(None)` means
        // the server does not support `/sha256`.
        let mut expected_sha: Option<Option<(String, Option<i64>)>> = None;
        let mut server_verified = false;

        // 0. Check if we already have an archive on disk (kept or from an earlier attempt).
        let mut active_archive: Option<PathBuf> = None;
        for (candidate, is_kept) in [(kept_archive, true), (temp_archive, false)] {
            let Ok(meta) = tokio::fs::metadata(candidate).await else { continue };
            if !meta.is_file() {
                continue;
            }
            if expected_sha.is_none() {
                self.report(Phase::Verifying, 0, meta.len(), Some("Checking cached archive…".into()));
                expected_sha = Some(self.fetch_expected_sha256().await?);
            }
            match expected_sha.as_ref().expect("populated") {
                Some((expected, expected_size)) => {
                    let size_ok = expected_size.is_none_or(|s| s >= 0 && meta.len() == s as u64);
                    if size_ok {
                        let actual = self.hash_archive(candidate, Some("Verifying cached archive…".into())).await?;
                        if actual.eq_ignore_ascii_case(expected) {
                            server_verified = true;
                            *from_kept = is_kept;
                            active_archive = Some(candidate.to_path_buf());
                            break;
                        }
                    }
                    // Confirmed stale or corrupted cached archive: remove it so we download a clean copy.
                    let _ = tokio::fs::remove_file(candidate).await;
                    if !is_kept {
                        let _ = tokio::fs::remove_file(verified_sidecar(candidate)).await;
                    }
                }
                None => {
                    // Older server without SHA-256 support: reuse if size matches and
                    // it was already kept or proven intact by a prior extraction.
                    if meta.len() == size && (is_kept || verified_sidecar(candidate).is_file()) {
                        *from_kept = is_kept;
                        active_archive = Some(candidate.to_path_buf());
                        break;
                    }
                    let _ = tokio::fs::remove_file(candidate).await;
                    if !is_kept {
                        let _ = tokio::fs::remove_file(verified_sidecar(candidate)).await;
                    }
                }
            }
        }

        // Room for the archive (kept until install succeeds), the extracted files,
        // and the installed game. Portable games move extracted files into place
        // (2x peak); installers hold archive + extracted + installed (~2x) = 4x peak.
        let already = if let Some(existing) = &active_archive {
            tokio::fs::metadata(existing).await.map(|m| m.len()).unwrap_or(size)
        } else {
            tokio::fs::metadata(download_part(temp_archive)).await.map(|m| m.len()).unwrap_or(0)
        };
        let needed = required_install_space(size, game.summary.kind, already);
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

        // 1. Download and verify (when no valid cached archive was found).
        let archive = match active_archive {
            Some(existing) => existing,
            None => {
                self.report(Phase::Downloading, already, size, None);
                let report = self.report.clone();
                let mut last_sent = std::time::Instant::now();
                download::Download {
                    http: &self.http,
                    url: format!("{}/api/v1/games/{id}/download", self.server_url),
                    token: &self.token,
                    dest: temp_archive.to_path_buf(),
                    cancel: self.cancel.clone(),
                }
                .run(move |done, total| {
                    if last_sent.elapsed().as_millis() >= 250 || done == total {
                        last_sent = std::time::Instant::now();
                        report(Phase::Downloading, done, total, None);
                    }
                })
                .await?;

                // 1b. Always verify SHA-256 against the server's live checksum
                // (so an archive replaced on disk before the next scan still matches).
                let file_len = tokio::fs::metadata(temp_archive).await.map(|m| m.len()).unwrap_or(size);
                self.report(Phase::Verifying, 0, file_len, Some("Waiting for server checksum…".into()));
                expected_sha = Some(self.fetch_expected_sha256().await?);
                if let Some((expected, _)) = expected_sha.as_ref().expect("populated") {
                    let actual = self.hash_archive(temp_archive, None).await?;
                    if !actual.eq_ignore_ascii_case(expected) {
                        let _ = tokio::fs::remove_file(temp_archive).await;
                        let _ = tokio::fs::remove_file(download_part(temp_archive)).await;
                        let _ = tokio::fs::remove_file(part_meta(temp_archive)).await;
                        bail!(
                            "the downloaded archive is damaged (SHA-256 mismatch) and was deleted; try installing again"
                        );
                    }
                    server_verified = true;
                }
                temp_archive.to_path_buf()
            }
        };

        // 2. Extract. The verified archive is kept until the install finishes.
        self.report(Phase::Extracting, 0, 0, None);
        let _ = tokio::fs::remove_dir_all(extracted).await;
        let extract_result = {
            let (archive, extracted, cancel, report) =
                (archive.clone(), extracted.to_path_buf(), self.cancel.clone(), self.report.clone());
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
            .await?
        };
        if let Err(e) = extract_result {
            // On an older server without SHA-256 verification, a non-cancelled
            // extraction failure means the downloaded archive may be corrupt: remove it.
            if !server_verified && !*from_kept && !self.cancel.load(Ordering::Relaxed) {
                let _ = tokio::fs::remove_file(&archive).await;
                let _ = tokio::fs::remove_file(verified_sidecar(&archive)).await;
            }
            return Err(e);
        }
        // On older servers without SHA-256 support, successful extraction proves
        // the archive is intact, so keep it if the installer later fails.
        if !server_verified && !*from_kept {
            let _ = tokio::fs::write(verified_sidecar(&archive), b"ok").await;
        }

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
            external: false,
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

pub(crate) fn has_files(dir: &Path) -> bool {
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
    let detect::InstallerCommand { program, args, interactive, log } = installer.command(target);
    if let Some(log) = &log {
        // Only this run's log counts.
        let _ = std::fs::remove_file(log);
    }
    if interactive {
        tell(&format!("Follow the installer, and choose this folder: {}", target.display()));
    } else {
        tell("Installing. Windows may ask for permission.");
    }
    let code = platform::start(&program, &args, installer.path.parent())
        .and_then(platform::Process::wait)
        .map_err(|e| anyhow!("the installer could not start: {e}"))?;
    // GOG's installers install everything and then crash as they close, so a
    // crash is fine once the log says that the installation succeeded.
    let finished = || {
        detect::is_crash(code) && log.is_some_and(|l| std::fs::read(l).is_ok_and(|l| detect::inno_log_succeeded(&l)))
    };
    if !installer.succeeded(code) && !finished() {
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

fn part_meta(archive: &Path) -> PathBuf {
    let mut name = archive.as_os_str().to_owned();
    name.push(".part.json");
    PathBuf::from(name)
}

fn verified_sidecar(archive: &Path) -> PathBuf {
    let mut name = archive.as_os_str().to_owned();
    name.push(".verified");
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
/// Builds an [`InstalledGame`] record for a game already installed outside Coffer.
pub fn build_external_record(
    server_url: String,
    game: &GameDetail,
    install_dir: PathBuf,
    install_root: &Path,
) -> Result<InstalledGame> {
    if !install_dir.is_dir() {
        bail!("That folder does not exist.");
    }
    let canonical_dir = std::fs::canonicalize(&install_dir).unwrap_or_else(|_| install_dir.clone());
    let canonical_root = std::fs::canonicalize(install_root).unwrap_or_else(|_| install_root.to_path_buf());
    if canonical_dir == canonical_root {
        bail!("Choose the game's own folder, not the parent install folder.");
    }
    if !has_files(&install_dir) {
        bail!("That folder is empty. Choose the folder where the game is installed.");
    }
    let launch = detect::gog_launch_target(&install_dir).or_else(|| {
        detect::executable_candidates(&install_dir, &game.summary.title)
            .into_iter()
            .next()
            .map(|exe| detect::LaunchTarget { exe, args: String::new(), working_dir: String::new() })
    });
    let size_bytes = dir_size(&install_dir);
    Ok(InstalledGame {
        game_id: game.summary.id,
        server_url,
        title: game.summary.title.clone(),
        // Coffer cannot know which version was installed outside Coffer.
        version: None,
        file_name: game.file_name.clone(),
        install_dir,
        launch,
        admin_launch: game.launch_override.clone(),
        user_launch: game.my_launch.clone(),
        uninstaller: None,
        installed_at: now(),
        size_bytes,
        last_played_at: None,
        play_seconds: 0,
        save_sync: Default::default(),
        mods: Vec::new(),
        setup: Default::default(),
        external: true,
    })
}

/// Removes Coffer-installed mods from an externally linked game one at a time,
/// updating `installed.json` after each so a partial failure never re-runs
/// removal on a mod whose original files were already restored.
pub async fn remove_external_mods(installed: &InstalledStore, server: &str, game_id: i64) -> Result<()> {
    let Some(game) = installed.get(server, game_id).await else {
        return Ok(());
    };
    if !game.external || !game.install_dir.exists() || game.mods.is_empty() {
        return Ok(());
    }
    let dir = game.install_dir.clone();
    let mods: Vec<_> = game.mods.into_iter().rev().collect();
    for m in mods {
        let dir2 = dir.clone();
        let files = m.files.clone();
        let mod_id = m.mod_id;
        let mod_name = m.name.clone();
        let (remaining, outcome) =
            tokio::task::spawn_blocking(move || crate::mods::remove_partial(&dir2, mod_id, &files)).await?;
        match outcome {
            Ok(()) => {
                installed
                    .update(|all| {
                        if let Some(record) = all.get_mut(server, game_id) {
                            record.mods.retain(|item| item.mod_id != mod_id);
                        }
                    })
                    .await?;
            }
            Err(e) => {
                // Persist only the files still pending so a retry never deletes
                // original files that were already restored in this attempt.
                if remaining.len() < m.files.len() {
                    let _ = installed
                        .update(|all| {
                            if let Some(record) = all.get_mut(server, game_id)
                                && let Some(item) = record.mods.iter_mut().find(|item| item.mod_id == mod_id)
                            {
                                item.files = remaining;
                            }
                        })
                        .await;
                }
                return Err(e).with_context(|| format!("could not remove mod {mod_name}"));
            }
        }
    }
    Ok(())
}

/// Removes an installed game: runs its uninstaller when it has one, then
/// deletes what is left of the folder. Only folders with Coffer's marker
/// file are deleted. External installs are left untouched, and refused while
/// Coffer-managed mods are still installed so backups are never stranded.
pub async fn uninstall(game: &InstalledGame) -> Result<()> {
    if game.external {
        if game.install_dir.exists() && !game.mods.is_empty() {
            bail!(
                "remove the {} installed {} before removing this game from Coffer so the original files can be restored",
                game.mods.len(),
                if game.mods.len() == 1 { "mod" } else { "mods" }
            );
        }
        return Ok(());
    }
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
    fn free_space_estimate_accounts_for_retained_archive() {
        assert_eq!(required_install_space(40, GameKind::WindowsSetup, 0), 160);
        assert_eq!(required_install_space(40, GameKind::WindowsSetup, 40), 120);
        assert_eq!(required_install_space(40, GameKind::WindowsPortable, 0), 80);
        assert_eq!(required_install_space(40, GameKind::WindowsPortable, 40), 40);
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
            external: false,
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
