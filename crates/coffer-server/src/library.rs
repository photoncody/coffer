//! Finds game archives in the library folder and keeps the `games` table in
//! step with it. Files are never moved, renamed or written.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use anyhow::{Context, Result};
use coffer_core::filename::{ArchiveFormat, parse_file_name};
use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::SqlitePool;
use walkdir::WalkDir;

use crate::util::now;

#[derive(Debug, Clone, Default, Serialize)]
pub struct ScanStatus {
    pub running: bool,
    pub last_started_at: Option<i64>,
    pub last_finished_at: Option<i64>,
    pub last_error: Option<String>,
    pub last_found: u64,
    pub last_added: u64,
    pub last_missing: u64,
}

type HashOutcome = std::result::Result<Option<(String, i64)>, String>;
type InFlightHashes = Arc<std::sync::Mutex<HashMap<i64, tokio::sync::watch::Receiver<Option<HashOutcome>>>>>;

/// Ensures an `in_flight_hashes` entry is removed even if a task panics.
struct InFlightGuard {
    map: InFlightHashes,
    game_id: i64,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.map.lock().unwrap().remove(&self.game_id);
    }
}

#[derive(Default)]
struct HashWorkerState {
    running: bool,
    rerun: bool,
}

struct HashWorkerGuard<'a> {
    state: &'a std::sync::Mutex<HashWorkerState>,
}

impl Drop for HashWorkerGuard<'_> {
    fn drop(&mut self) {
        let mut s = self.state.lock().unwrap();
        s.running = false;
    }
}

pub struct Library {
    root: PathBuf,
    db: SqlitePool,
    lock: tokio::sync::Mutex<()>,
    status: RwLock<ScanStatus>,
    /// Coordinates background hashing passes so only one runs at a time and
    /// any scan finishing mid-pass triggers another sweep from the smallest file.
    hash_worker: std::sync::Mutex<HashWorkerState>,
    /// Detached in-flight hash tasks keyed by game id so concurrent callers
    /// share one disk read and client disconnects don't discard completed hashes.
    in_flight_hashes: InFlightHashes,
}

#[derive(Debug)]
struct FoundFile {
    rel_path: String,
    file_name: String,
    size: i64,
    modified: i64,
}

impl Library {
    pub fn new(root: PathBuf, db: SqlitePool) -> Self {
        Self {
            root,
            db,
            lock: tokio::sync::Mutex::new(()),
            status: RwLock::new(ScanStatus::default()),
            hash_worker: std::sync::Mutex::new(HashWorkerState::default()),
            in_flight_hashes: Arc::new(std::sync::Mutex::new(HashMap::new())),
        }
    }

    /// Returns the archive's SHA-256 and current byte size, computing and
    /// caching the hash when missing or when the file on disk changed.
    /// Returns `Ok(None)` when the game is unknown, marked missing, or absent
    /// on disk.
    ///
    /// Hashing runs in a detached task shared across callers for the same game,
    /// so disconnecting a client never discards an in-progress hash or starts a
    /// duplicate read.
    pub async fn ensure_sha256(&self, game_id: i64) -> Result<Option<(String, i64)>> {
        type Row = (String, i64, i64, bool, Option<String>);
        let row: Option<Row> =
            sqlx::query_as("SELECT path, size_bytes, modified_at, present, sha256 FROM games WHERE id = ?")
                .bind(game_id)
                .fetch_optional(&self.db)
                .await?;
        let Some((path, size_bytes, modified_at, present, sha256)) = row else {
            return Ok(None);
        };
        if !present {
            return Ok(None);
        }
        let Ok(full) = resolve_in_library(&self.root, &path) else {
            return Ok(None);
        };
        if let Some(hash) = sha256
            && file_stats(&full).is_ok_and(|(s, m)| s == size_bytes && m == modified_at)
        {
            return Ok(Some((hash, size_bytes)));
        }

        let mut rx = {
            let mut map = self.in_flight_hashes.lock().unwrap();
            if let Some(existing) = map.get(&game_id) {
                existing.clone()
            } else {
                let (tx, rx) = tokio::sync::watch::channel(None);
                map.insert(game_id, rx.clone());
                let db = self.db.clone();
                let root = self.root.clone();
                let in_flight = self.in_flight_hashes.clone();
                tokio::spawn(async move {
                    let _guard = InFlightGuard { map: in_flight, game_id };
                    let outcome = compute_and_store_sha256(&db, &root, game_id).await.map_err(|e| format!("{e:#}"));
                    // Drop the guard after the DB write and before waking callers, so
                    // any subsequent request hits the freshly updated database row.
                    drop(_guard);
                    let _ = tx.send(Some(outcome));
                });
                rx
            }
        };

        let outcome = rx
            .wait_for(Option::is_some)
            .await
            .map_err(|_| anyhow::anyhow!("archive checksum task stopped unexpectedly"))?
            .clone()
            .expect("wait_for ensured Some");
        outcome.map_err(|msg| anyhow::anyhow!(msg))
    }

    /// Computes SHA-256 checksums for every present game that does not have
    /// one yet. Safe to call often: if a pass is already running, it records a
    /// follow-up sweep from the smallest file so newly scanned or replaced
    /// archives that sort before the current cursor are not skipped.
    pub async fn hash_pending(&self) {
        {
            let mut state = self.hash_worker.lock().unwrap();
            if state.running {
                state.rerun = true;
                return;
            }
            state.running = true;
            state.rerun = false;
        }
        let _guard = HashWorkerGuard { state: &self.hash_worker };

        loop {
            let mut cursor: Option<(i64, i64)> = None;
            loop {
                let batch: Vec<(i64, i64)> = match cursor {
                    None => {
                        sqlx::query_as(
                            "SELECT id, size_bytes FROM games WHERE present = 1 AND sha256 IS NULL                              ORDER BY size_bytes ASC, id ASC LIMIT 25",
                        )
                        .fetch_all(&self.db)
                        .await
                    }
                    Some((last_size, last_id)) => {
                        sqlx::query_as(
                            "SELECT id, size_bytes FROM games WHERE present = 1 AND sha256 IS NULL                              AND (size_bytes > ? OR (size_bytes = ? AND id > ?))                              ORDER BY size_bytes ASC, id ASC LIMIT 25",
                        )
                        .bind(last_size)
                        .bind(last_size)
                        .bind(last_id)
                        .fetch_all(&self.db)
                        .await
                    }
                }
                .unwrap_or_else(|e| {
                    tracing::error!(error = %e, "cannot load games waiting for checksums");
                    Vec::new()
                });
                if batch.is_empty() {
                    break;
                }
                for (id, size_bytes) in batch {
                    cursor = Some((size_bytes, id));
                    match self.ensure_sha256(id).await {
                        Ok(Some(_)) => {}
                        Ok(None) => {
                            tracing::debug!(game_id = id, "skipping checksum for missing archive");
                        }
                        Err(e) => {
                            tracing::warn!(game_id = id, error = %format!("{e:#}"), "calculating archive checksum failed");
                        }
                    }
                }
            }

            let mut state = self.hash_worker.lock().unwrap();
            if state.rerun {
                state.rerun = false;
            } else {
                state.running = false;
                return;
            }
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn status(&self) -> ScanStatus {
        self.status.read().unwrap().clone()
    }

    /// Scans the library. Returns false without scanning when a scan is
    /// already running.
    pub async fn scan(&self) -> Result<bool> {
        let Ok(_guard) = self.lock.try_lock() else {
            return Ok(false);
        };
        {
            let mut s = self.status.write().unwrap();
            s.running = true;
            s.last_started_at = Some(now());
        }
        let result = self.scan_inner().await;
        let mut s = self.status.write().unwrap();
        s.running = false;
        s.last_finished_at = Some(now());
        match &result {
            Ok((found, added, missing)) => {
                s.last_error = None;
                s.last_found = *found;
                s.last_added = *added;
                s.last_missing = *missing;
            }
            Err(e) => s.last_error = Some(format!("{e:#}")),
        }
        result.map(|_| true)
    }

    async fn scan_inner(&self) -> Result<(u64, u64, u64)> {
        let root = self.root.clone();
        let started = std::time::Instant::now();
        let files = tokio::task::spawn_blocking(move || walk(&root)).await??;
        // Each scan stamps the rows it sees; it must differ from every
        // earlier scan even when two scans run within the same second.
        let last_scan: i64 =
            sqlx::query_scalar("SELECT COALESCE(MAX(last_seen_scan), 0) FROM games").fetch_one(&self.db).await?;
        let scan_id = (last_scan + 1).max(now());
        let timestamp = now();

        let known: HashSet<String> =
            sqlx::query_scalar("SELECT path FROM games").fetch_all(&self.db).await?.into_iter().collect();
        let present_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM games WHERE present = 1").fetch_one(&self.db).await?;
        if files.is_empty() && present_count > 0 {
            // An empty folder almost always means an unmounted share, not a
            // deleted library. Keep everything as it was.
            anyhow::bail!(
                "found no archives in {} although {present_count} games were there before; \
                 is the library mounted? Nothing was changed.",
                self.root.display()
            );
        }

        let mut added = 0u64;
        let mut tx = self.db.begin().await?;
        for f in &files {
            let p = parse_file_name(&f.file_name);
            let format = p.format.map(ArchiveFormat::as_str).unwrap_or("zip");
            if !known.contains(&f.rel_path) {
                added += 1;
            }
            sqlx::query(
                "INSERT INTO games (path, file_name, format, title, search_title, version, release_year, kind, \
                   early_access, no_cache, size_bytes, modified_at, present, last_seen_scan, added_at, updated_at) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?, ?) \
                 ON CONFLICT (path) DO UPDATE SET \
                   file_name = excluded.file_name, format = excluded.format, title = excluded.title, \
                   search_title = excluded.search_title, version = excluded.version, \
                   release_year = excluded.release_year, kind = excluded.kind, \
                   early_access = excluded.early_access, no_cache = excluded.no_cache, \
                   updated_at = CASE WHEN games.size_bytes != excluded.size_bytes \
                     OR games.modified_at != excluded.modified_at OR games.present = 0 \
                     THEN excluded.updated_at ELSE games.updated_at END, \
                   sha256 = CASE WHEN games.size_bytes != excluded.size_bytes \
                     OR games.modified_at != excluded.modified_at \
                     THEN NULL ELSE games.sha256 END, \
                   size_bytes = excluded.size_bytes, modified_at = excluded.modified_at, \
                   present = 1, last_seen_scan = excluded.last_seen_scan",
            )
            .bind(&f.rel_path)
            .bind(&f.file_name)
            .bind(format)
            .bind(&p.title)
            .bind(&p.search_title)
            .bind(&p.version)
            .bind(p.release_year)
            .bind(p.kind.as_str())
            .bind(p.early_access)
            .bind(p.no_cache)
            .bind(f.size)
            .bind(f.modified)
            .bind(scan_id)
            .bind(timestamp)
            .bind(timestamp)
            .execute(&mut *tx)
            .await?;
        }
        let missing =
            sqlx::query("UPDATE games SET present = 0, updated_at = ? WHERE present = 1 AND last_seen_scan != ?")
                .bind(timestamp)
                .bind(scan_id)
                .execute(&mut *tx)
                .await?
                .rows_affected();
        tx.commit().await?;

        tracing::info!(
            found = files.len(),
            added,
            missing,
            elapsed_ms = started.elapsed().as_millis() as u64,
            "library scan finished"
        );
        Ok((files.len() as u64, added, missing))
    }
}

fn walk(root: &Path) -> Result<Vec<FoundFile>> {
    let meta = std::fs::metadata(root).with_context(|| format!("library folder {} is not readable", root.display()))?;
    anyhow::ensure!(meta.is_dir(), "library path {} is not a folder", root.display());

    let mut files = Vec::new();
    let walker = WalkDir::new(root).follow_links(true).into_iter().filter_entry(|e| {
        // Skip hidden folders and files (.snapshots, .Trash, @eaDir on Synology).
        e.depth() == 0 || {
            let name = e.file_name().to_string_lossy();
            !name.starts_with('.') && !name.starts_with('@')
        }
    });
    for entry in walker {
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                tracing::warn!(error = %e, "skipping unreadable library entry");
                continue;
            }
        };
        if !entry.file_type().is_file() {
            continue;
        }
        let Some(file_name) = entry.file_name().to_str() else {
            tracing::warn!(path = %entry.path().display(), "skipping file whose name is not UTF-8");
            continue;
        };
        if ArchiveFormat::from_file_name(file_name).is_none() || is_later_rar_volume(file_name) {
            continue;
        }
        let Ok(rel) = entry.path().strip_prefix(root) else { continue };
        let Some(rel) = rel.to_str() else { continue };
        let meta = match entry.metadata() {
            Ok(m) => m,
            Err(e) => {
                tracing::warn!(path = %entry.path().display(), error = %e, "skipping file");
                continue;
            }
        };
        let modified = meta
            .modified()
            .ok()
            .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        files.push(FoundFile {
            rel_path: rel.replace('\\', "/"),
            file_name: file_name.to_string(),
            size: meta.len() as i64,
            modified,
        });
    }
    Ok(files)
}

/// `Game.part2.rar` and later volumes of a multi-part RAR are not games of
/// their own. (Multi-part archives are not supported yet.)
fn is_later_rar_volume(file_name: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    let Some(stem) = lower.strip_suffix(".rar") else { return false };
    match stem.rsplit_once(".part") {
        Some((_, n)) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => n.parse::<u32>().unwrap_or(0) > 1,
        _ => false,
    }
}

/// Resolves a game's stored relative path to a file inside the library.
///
/// The path may only name folders and a file below the library folder (no
/// `..`, no absolute paths). Symbolic links inside the library are
/// followed, the same as the scanner does, so a library spread over several
/// disks with links works.
pub fn resolve_in_library(root: &Path, rel_path: &str) -> Result<PathBuf> {
    use std::path::Component;
    let rel = Path::new(rel_path);
    anyhow::ensure!(
        !rel_path.is_empty() && rel.components().all(|c| matches!(c, Component::Normal(_))),
        "invalid game path {rel_path:?}"
    );
    let full = root.join(rel);
    let meta = std::fs::metadata(&full).context("game file is missing")?;
    anyhow::ensure!(meta.is_file(), "game path is not a file");
    Ok(full)
}

async fn compute_and_store_sha256(db: &SqlitePool, root: &Path, game_id: i64) -> Result<Option<(String, i64)>> {
    type Row = (String, i64, i64, bool, Option<String>);
    let Some((path, size_bytes, modified_at, present, sha256)) =
        sqlx::query_as::<_, Row>("SELECT path, size_bytes, modified_at, present, sha256 FROM games WHERE id = ?")
            .bind(game_id)
            .fetch_optional(db)
            .await?
    else {
        return Ok(None);
    };
    if !present {
        return Ok(None);
    }
    let Ok(full) = resolve_in_library(root, &path) else {
        return Ok(None);
    };
    if let Some(hash) = sha256
        && file_stats(&full).is_ok_and(|(s, m)| s == size_bytes && m == modified_at)
    {
        return Ok(Some((hash, size_bytes)));
    }
    let to_hash = full.clone();
    let (hash, size, modified) = tokio::task::spawn_blocking(move || hash_file_checked(&to_hash)).await??;
    sqlx::query("UPDATE games SET sha256 = ?, size_bytes = ?, modified_at = ? WHERE id = ?")
        .bind(&hash)
        .bind(size)
        .bind(modified)
        .bind(game_id)
        .execute(db)
        .await?;
    tracing::debug!(game_id, size_bytes = size, sha256 = %hash, "calculated archive sha256");
    Ok(Some((hash, size)))
}

fn file_stats(path: &Path) -> Result<(i64, i64)> {
    let meta = std::fs::metadata(path)?;
    let modified = meta
        .modified()
        .ok()
        .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    Ok((meta.len() as i64, modified))
}

/// Streams a file into SHA-256 and checks that its size and modification time
/// did not change while it was being read.
fn hash_file_checked(path: &Path) -> Result<(String, i64, i64)> {
    let (size_before, mtime_before) = file_stats(path)?;
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut read_total: u64 = 0;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        read_total += n as u64;
    }
    let (size_after, mtime_after) = file_stats(path)?;
    anyhow::ensure!(
        size_before == size_after && mtime_before == mtime_after && read_total as i64 == size_before,
        "archive changed while calculating checksum"
    );
    let hex: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
    Ok((hex, size_before, mtime_before))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rar_volumes() {
        assert!(!is_later_rar_volume("Game.rar"));
        assert!(!is_later_rar_volume("Game.part1.rar"));
        assert!(!is_later_rar_volume("Game.part01.rar"));
        assert!(is_later_rar_volume("Game.part2.rar"));
        assert!(is_later_rar_volume("Game.PART10.RAR"));
        assert!(!is_later_rar_volume("Game.zip"));
    }

    #[tokio::test]
    async fn scan_adds_updates_and_marks_missing() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("RPG")).unwrap();
        std::fs::create_dir_all(root.join(".hidden")).unwrap();
        std::fs::write(root.join("RPG/Divinity (v2.0) (W_S) (2017).zip"), b"zip").unwrap();
        std::fs::write(root.join("Celeste.7z"), b"7z").unwrap();
        std::fs::write(root.join("notes.txt"), b"x").unwrap();
        std::fs::write(root.join(".hidden/Secret.zip"), b"x").unwrap();
        std::fs::write(root.join("Big.part1.rar"), b"r").unwrap();
        std::fs::write(root.join("Big.part2.rar"), b"r").unwrap();

        let db = crate::db::memory().await;
        let lib = Library::new(root.to_path_buf(), db.clone());
        assert!(lib.scan().await.unwrap());
        let status = lib.status();
        assert_eq!((status.last_found, status.last_added, status.last_missing), (3, 3, 0));

        let (title, kind, year): (String, String, i64) = sqlx::query_as(
            "SELECT title, kind, release_year FROM games WHERE path = 'RPG/Divinity (v2.0) (W_S) (2017).zip'",
        )
        .fetch_one(&db)
        .await
        .unwrap();
        assert_eq!((title.as_str(), kind.as_str(), year), ("Divinity", "windows_setup", 2017));

        std::fs::remove_file(root.join("Celeste.7z")).unwrap();
        assert!(lib.scan().await.unwrap());
        let status = lib.status();
        assert_eq!((status.last_found, status.last_added, status.last_missing), (2, 0, 1));
        let present: i64 =
            sqlx::query_scalar("SELECT present FROM games WHERE path = 'Celeste.7z'").fetch_one(&db).await.unwrap();
        assert_eq!(present, 0);
    }

    #[tokio::test]
    async fn empty_library_after_games_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("A.zip"), b"a").unwrap();
        let db = crate::db::memory().await;
        let lib = Library::new(dir.path().to_path_buf(), db.clone());
        lib.scan().await.unwrap();
        std::fs::remove_file(dir.path().join("A.zip")).unwrap();
        assert!(lib.scan().await.is_err());
        let present: i64 = sqlx::query_scalar("SELECT present FROM games").fetch_one(&db).await.unwrap();
        assert_eq!(present, 1);
    }

    #[test]
    fn resolve_refuses_escape() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("lib");
        std::fs::create_dir_all(lib.join("sub")).unwrap();
        std::fs::write(dir.path().join("outside.zip"), b"x").unwrap();
        std::fs::write(lib.join("in.zip"), b"x").unwrap();

        assert!(resolve_in_library(&lib, "in.zip").is_ok());
        assert!(resolve_in_library(&lib, "../outside.zip").is_err());
        assert!(resolve_in_library(&lib, "sub/../../outside.zip").is_err());
        assert!(resolve_in_library(&lib, "/etc/passwd").is_err());
        assert!(resolve_in_library(&lib, "sub").is_err());
        assert!(resolve_in_library(&lib, "").is_err());
    }

    /// Creating symlinks needs special rights on Windows, so this runs on Unix only.
    #[cfg(unix)]
    #[test]
    fn resolve_follows_links_inside_the_library() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("lib");
        let other_disk = dir.path().join("other");
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::create_dir_all(&other_disk).unwrap();
        std::fs::write(other_disk.join("Linked.zip"), b"x").unwrap();
        std::os::unix::fs::symlink(&other_disk, lib.join("more")).unwrap();

        assert!(resolve_in_library(&lib, "more/Linked.zip").is_ok());
        assert!(resolve_in_library(&lib, "more").is_err());
    }

    #[tokio::test]
    async fn sha256_is_computed_cached_and_invalidated_on_change() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Alpha.zip");
        std::fs::write(&file, b"hello world").unwrap();
        let db = crate::db::memory().await;
        let lib = Library::new(dir.path().to_path_buf(), db.clone());
        lib.scan().await.unwrap();
        let id: i64 =
            sqlx::query_scalar("SELECT id FROM games WHERE file_name = 'Alpha.zip'").fetch_one(&db).await.unwrap();

        let hex = |bytes: &[u8]| -> String { Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect() };
        let expected = hex(b"hello world");
        let (sha, size) = lib.ensure_sha256(id).await.unwrap().unwrap();
        assert_eq!((sha.as_str(), size), (expected.as_str(), 11));

        // Unchanged scan preserves the cached hash.
        lib.scan().await.unwrap();
        let stored: Option<String> =
            sqlx::query_scalar("SELECT sha256 FROM games WHERE id = ?").bind(id).fetch_one(&db).await.unwrap();
        assert_eq!(stored.as_deref(), Some(expected.as_str()));

        // Replacing the file causes ensure_sha256 to recompute immediately even before a scan.
        std::fs::write(&file, b"updated archive content").unwrap();
        let expected2 = hex(b"updated archive content");
        let (sha2, size2) = lib.ensure_sha256(id).await.unwrap().unwrap();
        assert_eq!((sha2.as_str(), size2), (expected2.as_str(), 23));

        // And a scan after a size change clears the cached hash so hash_pending recalculates it.
        std::fs::write(&file, b"v3").unwrap();
        lib.scan().await.unwrap();
        let cleared: Option<String> =
            sqlx::query_scalar("SELECT sha256 FROM games WHERE id = ?").bind(id).fetch_one(&db).await.unwrap();
        assert!(cleared.is_none());

        lib.hash_pending().await;
        let expected3 = hex(b"v3");
        let recomputed: Option<String> =
            sqlx::query_scalar("SELECT sha256 FROM games WHERE id = ?").bind(id).fetch_one(&db).await.unwrap();
        assert_eq!(recomputed.as_deref(), Some(expected3.as_str()));
    }

    #[tokio::test]
    async fn hash_pending_skips_deleted_and_pages_past_many_missing_archives() {
        let dir = tempfile::tempdir().unwrap();
        // Create 26 small files that disappear after scan, plus 1 larger readable file.
        for i in 0..26 {
            std::fs::write(dir.path().join(format!("gone-{i:02}.zip")), b"x").unwrap();
        }
        std::fs::write(dir.path().join("keeper.zip"), b"a much larger readable archive").unwrap();

        let db = crate::db::memory().await;
        let lib = Library::new(dir.path().to_path_buf(), db.clone());
        lib.scan().await.unwrap();

        for i in 0..26 {
            std::fs::remove_file(dir.path().join(format!("gone-{i:02}.zip"))).unwrap();
        }

        // Must finish promptly without spinning on deleted files and must hash keeper.zip past the 25-row page.
        tokio::time::timeout(std::time::Duration::from_secs(5), lib.hash_pending())
            .await
            .expect("hash_pending should not spin on missing files");

        let keeper_sha: Option<String> =
            sqlx::query_scalar("SELECT sha256 FROM games WHERE file_name = 'keeper.zip'").fetch_one(&db).await.unwrap();
        let expected: String =
            Sha256::digest(b"a much larger readable archive").iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(keeper_sha.as_deref(), Some(expected.as_str()));
    }

    #[tokio::test]
    async fn dropping_ensure_sha256_still_completes_and_cleans_up_in_flight() {
        let dir = tempfile::tempdir().unwrap();
        let payload = vec![0x5a_u8; 16 * 1024 * 1024];
        std::fs::write(dir.path().join("big.zip"), &payload).unwrap();

        let db = crate::db::memory().await;
        let lib = Arc::new(Library::new(dir.path().to_path_buf(), db.clone()));
        lib.scan().await.unwrap();
        let id: i64 =
            sqlx::query_scalar("SELECT id FROM games WHERE file_name = 'big.zip'").fetch_one(&db).await.unwrap();

        // Start hashing, wait until the detached task is actually in flight, then drop the caller.
        let lib2 = lib.clone();
        let handle = tokio::spawn(async move { lib2.ensure_sha256(id).await });
        for _ in 0..200 {
            if lib.in_flight_hashes.lock().unwrap().contains_key(&id) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }
        handle.abort();
        let _ = handle.await;

        // Detached task should still complete, store the hash, and remove the in-flight entry.
        let expected: String = Sha256::digest(&payload).iter().map(|b| format!("{b:02x}")).collect();
        for _ in 0..50 {
            let stored: Option<String> =
                sqlx::query_scalar("SELECT sha256 FROM games WHERE id = ?").bind(id).fetch_one(&db).await.unwrap();
            if stored.as_deref() == Some(expected.as_str()) {
                assert!(lib.in_flight_hashes.lock().unwrap().is_empty());
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        panic!("detached hash task did not persist sha256 after caller dropped");
    }

    #[tokio::test]
    async fn hash_pending_reruns_for_smaller_archive_added_mid_pass() {
        let dir = tempfile::tempdir().unwrap();
        let big = vec![0x33_u8; 16 * 1024 * 1024];
        std::fs::write(dir.path().join("large.zip"), &big).unwrap();

        let db = crate::db::memory().await;
        let lib = Arc::new(Library::new(dir.path().to_path_buf(), db.clone()));
        lib.scan().await.unwrap();
        let big_id: i64 =
            sqlx::query_scalar("SELECT id FROM games WHERE file_name = 'large.zip'").fetch_one(&db).await.unwrap();

        let lib_pass = lib.clone();
        let pass = tokio::spawn(async move { lib_pass.hash_pending().await });

        // Wait until the pass is actively hashing the large archive (past where a tiny file sorts).
        for _ in 0..200 {
            if lib.in_flight_hashes.lock().unwrap().contains_key(&big_id) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }

        // Add a smaller archive, scan, and trigger hash_pending while the first pass is still running.
        std::fs::write(dir.path().join("tiny.zip"), b"tiny").unwrap();
        lib.scan().await.unwrap();
        lib.hash_pending().await;
        pass.await.unwrap();

        let tiny_sha: Option<String> =
            sqlx::query_scalar("SELECT sha256 FROM games WHERE file_name = 'tiny.zip'").fetch_one(&db).await.unwrap();
        let expected: String = Sha256::digest(b"tiny").iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(tiny_sha.as_deref(), Some(expected.as_str()));
    }
}
