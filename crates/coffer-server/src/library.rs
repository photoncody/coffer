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

pub struct Library {
    root: PathBuf,
    db: SqlitePool,
    lock: tokio::sync::Mutex<()>,
    status: RwLock<ScanStatus>,
    /// Held while background hashing runs, so only one pass runs at a time.
    hash_worker: tokio::sync::Mutex<()>,
    /// Per-game locks so concurrent checksum requests don't hash the same file twice.
    hashing_games: std::sync::Mutex<HashMap<i64, Arc<tokio::sync::Mutex<()>>>>,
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
            hash_worker: tokio::sync::Mutex::new(()),
            hashing_games: std::sync::Mutex::new(HashMap::new()),
        }
    }

    fn game_hash_lock(&self, game_id: i64) -> Arc<tokio::sync::Mutex<()>> {
        let mut map = self.hashing_games.lock().unwrap();
        map.entry(game_id).or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))).clone()
    }

    fn release_game_hash_lock(&self, game_id: i64, lock: Arc<tokio::sync::Mutex<()>>) {
        let mut map = self.hashing_games.lock().unwrap();
        // Only the map entry and our local `lock` hold it: safe to evict.
        if Arc::strong_count(&lock) == 2 {
            map.remove(&game_id);
        }
    }

    /// Returns the archive's SHA-256 and current byte size, computing and
    /// caching the hash when missing or when the file on disk changed.
    /// Returns `Ok(None)` when the game is unknown, marked missing, or absent
    /// on disk.
    pub async fn ensure_sha256(&self, game_id: i64) -> Result<Option<(String, i64)>> {
        type Row = (String, i64, i64, bool, Option<String>);
        let load = || async {
            sqlx::query_as::<_, Row>("SELECT path, size_bytes, modified_at, present, sha256 FROM games WHERE id = ?")
                .bind(game_id)
                .fetch_optional(&self.db)
                .await
        };

        let Some((path, size_bytes, modified_at, present, sha256)) = load().await? else {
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

        let lock = self.game_hash_lock(game_id);
        let result = {
            let _guard = lock.lock().await;
            let Some((path, size_bytes, modified_at, present, sha256)) = load().await? else {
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
                Ok(Some((hash, size_bytes)))
            } else {
                let to_hash = full.clone();
                let (hash, size, modified) = tokio::task::spawn_blocking(move || hash_file_checked(&to_hash)).await??;
                sqlx::query("UPDATE games SET sha256 = ?, size_bytes = ?, modified_at = ? WHERE id = ?")
                    .bind(&hash)
                    .bind(size)
                    .bind(modified)
                    .bind(game_id)
                    .execute(&self.db)
                    .await?;
                tracing::debug!(game_id, size_bytes = size, sha256 = %hash, "calculated archive sha256");
                Ok(Some((hash, size)))
            }
        };
        self.release_game_hash_lock(game_id, lock);
        result
    }

    /// Computes SHA-256 checksums for every present game that does not have
    /// one yet. Safe to call often: returns at once when a pass is running.
    pub async fn hash_pending(&self) {
        let Ok(_guard) = self.hash_worker.try_lock() else {
            return;
        };
        let mut failed: HashSet<i64> = HashSet::new();
        loop {
            let batch: Vec<i64> = match sqlx::query_scalar(
                "SELECT id FROM games WHERE present = 1 AND sha256 IS NULL ORDER BY size_bytes ASC, id ASC LIMIT 25",
            )
            .fetch_all(&self.db)
            .await
            {
                Ok(b) => b,
                Err(e) => {
                    tracing::error!(error = %e, "cannot load games waiting for checksums");
                    return;
                }
            };
            let next: Vec<i64> = batch.into_iter().filter(|id| !failed.contains(id)).collect();
            if next.is_empty() {
                return;
            }
            for id in next {
                if let Err(e) = self.ensure_sha256(id).await {
                    tracing::warn!(game_id = id, error = %format!("{e:#}"), "calculating archive checksum failed");
                    failed.insert(id);
                }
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
}
