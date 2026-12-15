//! The local admin account: a break-glass login that works when the
//! identity provider does not. Its credentials come from the environment.

use anyhow::{Context, Result};
use argon2::Argon2;
use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use sqlx::SqlitePool;

use crate::config::LocalAdminConfig;
use crate::util::now;

pub fn hash_password(password: &str) -> Result<String> {
    let salt = SaltString::generate(&mut OsRng);
    Ok(Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map_err(|e| anyhow::anyhow!("hashing failed: {e}"))?
        .to_string())
}

pub fn verify_password(password: &str, hash: &str) -> bool {
    PasswordHash::new(hash)
        .map(|parsed| Argon2::default().verify_password(password.as_bytes(), &parsed).is_ok())
        .unwrap_or(false)
}

/// Makes the database match the configured local admin: creates it, updates
/// its password when the environment changed, or disables it when local
/// login was turned off.
pub async fn sync_local_admin(db: &SqlitePool, admin: Option<&LocalAdminConfig>) -> Result<()> {
    let Some(admin) = admin else {
        sqlx::query("UPDATE users SET disabled = 1 WHERE auth_source = 'local'").execute(db).await?;
        return Ok(());
    };
    // Any other local account (e.g. after a username change) stops working.
    sqlx::query("UPDATE users SET disabled = 1 WHERE auth_source = 'local' AND username != ?")
        .bind(&admin.username)
        .execute(db)
        .await?;

    let existing: Option<(i64, Option<String>)> =
        sqlx::query_as("SELECT id, password_hash FROM users WHERE auth_source = 'local' AND username = ?")
            .bind(&admin.username)
            .fetch_optional(db)
            .await?;

    let password = admin.password.clone();
    match existing {
        Some((id, hash)) => {
            let stored = hash.unwrap_or_default();
            let matches = tokio::task::spawn_blocking(move || verify_password(&password, &stored))
                .await
                .context("password check panicked")?;
            let new_hash = if matches {
                None
            } else {
                let password = admin.password.clone();
                Some(tokio::task::spawn_blocking(move || hash_password(&password)).await??)
            };
            sqlx::query(
                "UPDATE users SET is_admin = 1, disabled = 0, \
                 password_hash = COALESCE(?, password_hash) WHERE id = ?",
            )
            .bind(new_hash)
            .bind(id)
            .execute(db)
            .await?;
        }
        None => {
            let hash = tokio::task::spawn_blocking(move || hash_password(&password)).await??;
            sqlx::query(
                "INSERT INTO users (username, display_name, auth_source, password_hash, is_admin, created_at) \
                 VALUES (?, 'Local administrator', 'local', ?, 1, ?)",
            )
            .bind(&admin.username)
            .bind(hash)
            .bind(now())
            .execute(db)
            .await?;
            tracing::info!(username = %admin.username, "created local admin account");
        }
    }
    Ok(())
}

/// Checks a username and password; returns the user id on success.
pub async fn authenticate(db: &SqlitePool, username: &str, password: &str) -> Result<Option<i64>> {
    let row: Option<(i64, Option<String>, bool)> =
        sqlx::query_as("SELECT id, password_hash, disabled FROM users WHERE auth_source = 'local' AND username = ?")
            .bind(username)
            .fetch_optional(db)
            .await?;
    // Verify against a dummy hash when the user does not exist, so the
    // response time does not reveal which usernames exist.
    static DUMMY: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let dummy = || DUMMY.get_or_init(|| hash_password("dummy password").unwrap_or_default()).clone();
    let (id, hash, disabled) = match row {
        Some((id, hash, disabled)) => (Some(id), hash.unwrap_or_else(dummy), disabled),
        None => (None, dummy(), true),
    };
    let password = password.to_string();
    let ok = tokio::task::spawn_blocking(move || verify_password(&password, &hash)).await?;
    Ok(if ok && !disabled { id } else { None })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn sync_and_authenticate() {
        let db = crate::db::memory().await;
        let admin = LocalAdminConfig { username: "admin".into(), password: "a long enough password".into() };
        sync_local_admin(&db, Some(&admin)).await.unwrap();
        assert!(authenticate(&db, "admin", "a long enough password").await.unwrap().is_some());
        assert!(authenticate(&db, "admin", "wrong").await.unwrap().is_none());
        assert!(authenticate(&db, "nobody", "a long enough password").await.unwrap().is_none());

        // Password change in the environment takes effect.
        let changed = LocalAdminConfig { username: "admin".into(), password: "another long password".into() };
        sync_local_admin(&db, Some(&changed)).await.unwrap();
        assert!(authenticate(&db, "admin", "a long enough password").await.unwrap().is_none());
        assert!(authenticate(&db, "admin", "another long password").await.unwrap().is_some());

        // Removing the password disables the account.
        sync_local_admin(&db, None).await.unwrap();
        assert!(authenticate(&db, "admin", "another long password").await.unwrap().is_none());
    }
}
