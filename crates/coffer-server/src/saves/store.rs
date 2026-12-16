//! Stored save versions: one zip per version under `<data>/saves`.

use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use coffer_core::api::{SAVE_METADATA_FILE, SaveMetadata, SaveSnapshot, save_fingerprint};
use sqlx::SqlitePool;

pub struct SaveStore {
    root: PathBuf,
    /// Serializes "check the newest version, then add one", so two devices
    /// uploading at once cannot both build on the same version unnoticed.
    pub lock: tokio::sync::Mutex<()>,
}

#[derive(sqlx::FromRow)]
struct Row {
    id: i64,
    created_at: i64,
    device_id: Option<i64>,
    device_name: Option<String>,
    size_bytes: i64,
    file_count: i64,
    fingerprint: String,
    base_id: Option<i64>,
}

impl From<Row> for SaveSnapshot {
    fn from(r: Row) -> Self {
        SaveSnapshot {
            id: r.id,
            created_at: r.created_at,
            device_id: r.device_id,
            device_name: r.device_name,
            size_bytes: r.size_bytes,
            file_count: r.file_count,
            fingerprint: r.fingerprint,
            base_id: r.base_id,
        }
    }
}

const COLUMNS: &str = "id, created_at, device_id, device_name, size_bytes, file_count, fingerprint, base_id";

impl SaveStore {
    pub fn new(data_path: &Path) -> Result<Self> {
        let root = data_path.join("saves");
        std::fs::create_dir_all(root.join("tmp")).with_context(|| format!("cannot create {}", root.display()))?;
        Ok(Self { root, lock: tokio::sync::Mutex::new(()) })
    }

    pub fn user_dir(&self, user_id: i64) -> PathBuf {
        self.root.join(format!("u{user_id}"))
    }

    pub fn file(&self, user_id: i64, game_id: i64, snapshot_id: i64) -> PathBuf {
        self.user_dir(user_id).join(format!("g{game_id}")).join(format!("{snapshot_id}.zip"))
    }

    pub fn temp_file(&self) -> PathBuf {
        self.root.join("tmp").join(format!("{}.upload", crate::util::random_token()))
    }

    /// Newest first.
    pub async fn list(&self, db: &SqlitePool, user_id: i64, game_id: i64) -> Result<Vec<SaveSnapshot>> {
        let rows: Vec<Row> = sqlx::query_as(&format!(
            "SELECT {COLUMNS} FROM save_snapshots WHERE user_id = ? AND game_id = ? ORDER BY id DESC"
        ))
        .bind(user_id)
        .bind(game_id)
        .fetch_all(db)
        .await?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    pub async fn head(&self, db: &SqlitePool, user_id: i64, game_id: i64) -> Result<Option<SaveSnapshot>> {
        let row: Option<Row> = sqlx::query_as(&format!(
            "SELECT {COLUMNS} FROM save_snapshots WHERE user_id = ? AND game_id = ? ORDER BY id DESC LIMIT 1"
        ))
        .bind(user_id)
        .bind(game_id)
        .fetch_optional(db)
        .await?;
        Ok(row.map(Into::into))
    }

    pub async fn get(&self, db: &SqlitePool, user_id: i64, game_id: i64, id: i64) -> Result<Option<SaveSnapshot>> {
        let row: Option<Row> = sqlx::query_as(&format!(
            "SELECT {COLUMNS} FROM save_snapshots WHERE user_id = ? AND game_id = ? AND id = ?"
        ))
        .bind(user_id)
        .bind(game_id)
        .bind(id)
        .fetch_optional(db)
        .await?;
        Ok(row.map(Into::into))
    }

    /// Records an uploaded archive (already checked with [`validate`]) as the
    /// newest version and moves it into place.
    #[allow(clippy::too_many_arguments)]
    pub async fn add(
        &self,
        db: &SqlitePool,
        user_id: i64,
        game_id: i64,
        device: Option<(i64, String)>,
        base_id: Option<i64>,
        upload: &Path,
        meta: &SaveMetadata,
        size: i64,
    ) -> Result<SaveSnapshot> {
        let (device_id, device_name) = device.map_or((None, None), |(id, name)| (Some(id), Some(name)));
        let now = crate::util::now();
        let mut tx = db.begin().await?;
        let id = sqlx::query(
            "INSERT INTO save_snapshots (user_id, game_id, device_id, device_name, base_id, created_at, size_bytes, \
             file_count, fingerprint) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(user_id)
        .bind(game_id)
        .bind(device_id)
        .bind(&device_name)
        .bind(base_id)
        .bind(now)
        .bind(size)
        .bind(meta.files.len() as i64)
        .bind(&meta.fingerprint)
        .execute(&mut *tx)
        .await?
        .last_insert_rowid();
        let dest = self.file(user_id, game_id, id);
        tokio::fs::create_dir_all(dest.parent().expect("has parent")).await?;
        tokio::fs::rename(upload, &dest).await.context("cannot store the save archive")?;
        tx.commit().await?;
        Ok(SaveSnapshot {
            id,
            created_at: now,
            device_id,
            device_name,
            size_bytes: size,
            file_count: meta.files.len() as i64,
            fingerprint: meta.fingerprint.clone(),
            base_id,
        })
    }

    /// Keeps the newest `keep` versions and deletes the rest.
    pub async fn prune(&self, db: &SqlitePool, user_id: i64, game_id: i64, keep: usize) -> Result<()> {
        let old: Vec<i64> = sqlx::query_scalar(
            "SELECT id FROM save_snapshots WHERE user_id = ? AND game_id = ? ORDER BY id DESC LIMIT -1 OFFSET ?",
        )
        .bind(user_id)
        .bind(game_id)
        .bind(keep as i64)
        .fetch_all(db)
        .await?;
        for id in old {
            self.delete(db, user_id, game_id, id).await?;
        }
        Ok(())
    }

    pub async fn delete(&self, db: &SqlitePool, user_id: i64, game_id: i64, id: i64) -> Result<bool> {
        let deleted = sqlx::query("DELETE FROM save_snapshots WHERE id = ? AND user_id = ? AND game_id = ?")
            .bind(id)
            .bind(user_id)
            .bind(game_id)
            .execute(db)
            .await?
            .rows_affected()
            > 0;
        if deleted {
            let _ = tokio::fs::remove_file(self.file(user_id, game_id, id)).await;
        }
        Ok(deleted)
    }
}

/// Checks an uploaded save archive: a zip with a `coffer-save.json` for
/// this game whose file list matches the archive and its fingerprint.
pub fn validate(path: &Path, game_id: i64) -> Result<SaveMetadata> {
    let file = std::fs::File::open(path)?;
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(file)).context("the upload is not a zip archive")?;
    let mut text = String::new();
    zip.by_name(SAVE_METADATA_FILE)
        .with_context(|| format!("the archive has no {SAVE_METADATA_FILE}"))?
        .take(16 * 1024 * 1024)
        .read_to_string(&mut text)?;
    let meta: SaveMetadata =
        serde_json::from_str(&text).with_context(|| format!("{SAVE_METADATA_FILE} is not valid"))?;
    ensure!(meta.game_id == game_id, "the archive holds saves of another game");
    ensure!(meta.fingerprint == save_fingerprint(&meta.files), "the archive's fingerprint does not match its files");
    for f in &meta.files {
        if !coffer_core::saves::is_safe_portable(&f.path) {
            bail!("the archive contains an unsafe path: {}", f.path);
        }
        let entry = zip.by_name(&f.path).with_context(|| format!("the archive lacks {}", f.path))?;
        ensure!(entry.size() == f.size, "{} has the wrong size", f.path);
    }
    ensure!(zip.len() == meta.files.len() + 1, "the archive holds files that are not listed");
    Ok(meta)
}

#[cfg(test)]
pub mod tests {
    use std::io::Write;

    use coffer_core::api::SaveFileEntry;

    use super::*;

    /// Builds a save archive the way the client does.
    pub fn archive(game_id: i64, files: &[(&str, &[u8])]) -> Vec<u8> {
        use sha2::{Digest, Sha256};
        let entries: Vec<SaveFileEntry> = files
            .iter()
            .map(|(path, data)| SaveFileEntry {
                path: path.to_string(),
                size: data.len() as u64,
                sha256: Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect(),
                modified: 0,
            })
            .collect();
        let meta = SaveMetadata {
            game_id,
            created_at: 0,
            device_name: "test".into(),
            fingerprint: save_fingerprint(&entries),
            files: entries,
        };
        let mut buf = std::io::Cursor::new(Vec::new());
        let mut zip = zip::ZipWriter::new(&mut buf);
        let opts = zip::write::SimpleFileOptions::default();
        zip.start_file(SAVE_METADATA_FILE, opts).unwrap();
        zip.write_all(serde_json::to_string(&meta).unwrap().as_bytes()).unwrap();
        for (path, data) in files {
            zip.start_file(*path, opts).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
        buf.into_inner()
    }

    #[test]
    fn validates_archives() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.zip");
        std::fs::write(&path, archive(3, &[("<winAppData>/Game/save1.dat", b"slot one")])).unwrap();
        let meta = validate(&path, 3).unwrap();
        assert_eq!(meta.files.len(), 1);
        assert!(validate(&path, 4).is_err());

        std::fs::write(&path, archive(3, &[("<base>/../evil.dll", b"x")])).unwrap();
        assert!(validate(&path, 3).unwrap_err().to_string().contains("unsafe"));
        std::fs::write(&path, archive(3, &[("<base>/..\\..\\Windows\\evil.dll", b"x")])).unwrap();
        assert!(validate(&path, 3).unwrap_err().to_string().contains("unsafe"));
        std::fs::write(&path, archive(3, &[("<winAppData>/C:/evil.bat", b"x")])).unwrap();
        assert!(validate(&path, 3).unwrap_err().to_string().contains("unsafe"));
        std::fs::write(&path, b"not a zip").unwrap();
        assert!(validate(&path, 3).is_err());
    }
}
