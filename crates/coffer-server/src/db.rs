use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

use anyhow::{Context, Result};
use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};

pub async fn connect(data_path: &Path) -> Result<SqlitePool> {
    std::fs::create_dir_all(data_path).with_context(|| format!("cannot create data folder {}", data_path.display()))?;
    check_writable(data_path)?;
    let file = data_path.join("coffer.db");
    let options = SqliteConnectOptions::from_str(&format!("sqlite://{}", file.display()))?
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal)
        .foreign_keys(true)
        .busy_timeout(Duration::from_secs(10));
    let pool = SqlitePoolOptions::new()
        .max_connections(8)
        .connect_with(options)
        .await
        .with_context(|| format!("cannot open database {}", file.display()))?;
    sqlx::migrate!("./migrations").run(&pool).await.context("database migration failed")?;
    Ok(pool)
}

/// Fails with a helpful message when the data folder is not writable, the
/// most common mistake with bind mounts and the `user:` setting.
fn check_writable(dir: &Path) -> Result<()> {
    let probe = dir.join(".coffer-write-test");
    match std::fs::write(&probe, b"ok") {
        Ok(()) => {
            let _ = std::fs::remove_file(&probe);
            Ok(())
        }
        Err(e) => {
            let user = std::fs::read_to_string("/proc/self/status")
                .ok()
                .and_then(|s| {
                    let uid = s.lines().find_map(|l| l.strip_prefix("Uid:"))?.split_whitespace().next()?.to_string();
                    let gid = s.lines().find_map(|l| l.strip_prefix("Gid:"))?.split_whitespace().next()?.to_string();
                    Some(format!("{uid}:{gid}"))
                })
                .unwrap_or_else(|| "the user Coffer runs as".into());
            anyhow::bail!(
                "cannot write to the data folder {} ({e}). It must be writable by {user}. With the \
                 Docker image, set PUID and PGID to the owner of the folder (or remove `user:` from \
                 the compose file so the image can fix the ownership itself).",
                dir.display()
            )
        }
    }
}

#[cfg(test)]
pub async fn memory() -> SqlitePool {
    let options = SqliteConnectOptions::from_str("sqlite::memory:").unwrap().foreign_keys(true);
    let pool = SqlitePoolOptions::new().max_connections(1).connect_with(options).await.unwrap();
    sqlx::migrate!("./migrations").run(&pool).await.unwrap();
    pool
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn rebuilding_the_mods_table_keeps_mods_and_retires_old_ids() {
        let all = sqlx::migrate!("./migrations");
        let mut before = sqlx::migrate!("./migrations");
        before.migrations = all.migrations.iter().filter(|m| m.version < 8).cloned().collect::<Vec<_>>().into();
        let options = SqliteConnectOptions::from_str("sqlite::memory:").unwrap().foreign_keys(true);
        let db = SqlitePoolOptions::new().max_connections(1).connect_with(options).await.unwrap();
        before.run(&db).await.unwrap();
        sqlx::query(
            "INSERT INTO games (id, path, file_name, format, title, search_title, size_bytes, modified_at, last_seen_scan, added_at, \
             updated_at) VALUES (1, 'a.zip', 'a.zip', 'zip', 'A', 'a', 1, 0, 0, 0, 0)",
        )
        .execute(&db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO mods (id, game_id, name, target_dir, file_name, format, revision, launch_exe, created_at, \
             updated_at) VALUES (4, 1, 'M', 'Data', 'm.7z', '7z', 3, 'x.exe', 5, 6)",
        )
        .execute(&db)
        .await
        .unwrap();

        all.run(&db).await.unwrap();
        let kept: (i64, String, String, i64, String, bool, i64) =
            sqlx::query_as("SELECT id, name, target_dir, revision, launch_exe, use_game_folder, updated_at FROM mods")
                .fetch_one(&db)
                .await
                .unwrap();
        assert_eq!(kept, (4, "M".into(), "Data".into(), 3, "x.exe".into(), false, 6));
        let next = sqlx::query("INSERT INTO mods (game_id, name, created_at, updated_at) VALUES (1, 'N', 0, 0)")
            .execute(&db)
            .await
            .unwrap()
            .last_insert_rowid();
        assert!(next > 1000, "{next}");
        // Deleting a game still deletes its mods.
        sqlx::query("DELETE FROM games").execute(&db).await.unwrap();
        let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM mods").fetch_one(&db).await.unwrap();
        assert_eq!(left, 0);
    }
}
