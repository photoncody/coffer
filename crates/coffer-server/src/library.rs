//! Finds game archives in the library folder and keeps the `games` table in
//! step with it. Files are never moved, renamed or written.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use anyhow::{Context, Result};
use coffer_core::filename::{ArchiveFormat, parse_file_name};
use serde::Serialize;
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
        Self { root, db, lock: tokio::sync::Mutex::new(()), status: RwLock::new(ScanStatus::default()) }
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
}
