use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::auth::AdminUser;
use crate::error::{AppError, AppResult};
use crate::metadata::Candidate;
use crate::state::AppState;

#[derive(Serialize, sqlx::FromRow)]
pub struct UserListItem {
    id: i64,
    username: String,
    display_name: Option<String>,
    email: Option<String>,
    auth_source: String,
    is_admin: bool,
    disabled: bool,
    library_access: String,
    created_at: i64,
    last_login_at: Option<i64>,
    device_count: i64,
    granted_games: i64,
}

pub async fn users(State(state): State<AppState>, _admin: AdminUser) -> AppResult<Json<Vec<UserListItem>>> {
    let users = sqlx::query_as(
        "SELECT u.id, u.username, u.display_name, u.email, u.auth_source, u.is_admin, u.disabled, \
         u.library_access, u.created_at, u.last_login_at, \
         (SELECT COUNT(*) FROM devices d WHERE d.user_id = u.id) AS device_count, \
         (SELECT COUNT(*) FROM user_game_access a WHERE a.user_id = u.id) AS granted_games \
         FROM users u ORDER BY u.auth_source DESC, u.username COLLATE NOCASE",
    )
    .fetch_all(&state.db)
    .await?;
    Ok(Json(users))
}

#[derive(Deserialize)]
pub struct UserPatch {
    disabled: Option<bool>,
    library_access: Option<String>,
}

pub async fn update_user(
    State(state): State<AppState>,
    AdminUser(admin): AdminUser,
    Path(id): Path<i64>,
    Json(patch): Json<UserPatch>,
) -> AppResult<StatusCode> {
    let source: Option<String> =
        sqlx::query_scalar("SELECT auth_source FROM users WHERE id = ?").bind(id).fetch_optional(&state.db).await?;
    let source = source.ok_or(AppError::NotFound)?;
    if let Some(disabled) = patch.disabled {
        if id == admin.id {
            return Err(AppError::BadRequest("you cannot disable your own account".into()));
        }
        if source == "local" {
            return Err(AppError::BadRequest(
                "the local admin is controlled by COFFER_ADMIN_PASSWORD; remove it to disable local login".into(),
            ));
        }
        sqlx::query("UPDATE users SET disabled = ? WHERE id = ?").bind(disabled).bind(id).execute(&state.db).await?;
        if disabled {
            sqlx::query("DELETE FROM sessions WHERE user_id = ?").bind(id).execute(&state.db).await?;
        }
    }
    if let Some(access) = patch.library_access {
        if access != "all" && access != "selected" {
            return Err(AppError::BadRequest("library_access must be 'all' or 'selected'".into()));
        }
        sqlx::query("UPDATE users SET library_access = ? WHERE id = ?")
            .bind(access)
            .bind(id)
            .execute(&state.db)
            .await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

pub async fn delete_user(
    State(state): State<AppState>,
    AdminUser(admin): AdminUser,
    Path(id): Path<i64>,
) -> AppResult<StatusCode> {
    if id == admin.id {
        return Err(AppError::BadRequest("you cannot delete your own account".into()));
    }
    let result =
        sqlx::query("DELETE FROM users WHERE id = ? AND auth_source = 'oidc'").bind(id).execute(&state.db).await?;
    if result.rows_affected() == 0 {
        return Err(AppError::NotFound);
    }
    // Their save versions went with the rows; remove the archives too.
    let _ = tokio::fs::remove_dir_all(state.saves.user_dir(id)).await;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn user_games(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<i64>,
) -> AppResult<Json<Vec<i64>>> {
    let ids = sqlx::query_scalar("SELECT game_id FROM user_game_access WHERE user_id = ? ORDER BY game_id")
        .bind(id)
        .fetch_all(&state.db)
        .await?;
    Ok(Json(ids))
}

#[derive(Deserialize)]
pub struct GameIds {
    game_ids: Vec<i64>,
}

pub async fn set_user_games(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<i64>,
    Json(body): Json<GameIds>,
) -> AppResult<StatusCode> {
    let mut tx = state.db.begin().await?;
    let exists: Option<i64> =
        sqlx::query_scalar("SELECT id FROM users WHERE id = ?").bind(id).fetch_optional(&mut *tx).await?;
    exists.ok_or(AppError::NotFound)?;
    sqlx::query("DELETE FROM user_game_access WHERE user_id = ?").bind(id).execute(&mut *tx).await?;
    for game_id in body.game_ids {
        sqlx::query("INSERT OR IGNORE INTO user_game_access (user_id, game_id) SELECT ?, id FROM games WHERE id = ?")
            .bind(id)
            .bind(game_id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn library(State(state): State<AppState>, _admin: AdminUser) -> AppResult<Json<Value>> {
    let (present, missing, total_size, hashed, hash_pending): (i64, i64, i64, i64, i64) = sqlx::query_as(
        "SELECT COALESCE(SUM(present = 1), 0), COALESCE(SUM(present = 0), 0), \
         COALESCE(SUM(CASE WHEN present = 1 THEN size_bytes ELSE 0 END), 0), \
         COALESCE(SUM(CASE WHEN present = 1 AND sha256 IS NOT NULL THEN 1 ELSE 0 END), 0), \
         COALESCE(SUM(CASE WHEN present = 1 AND sha256 IS NULL THEN 1 ELSE 0 END), 0) FROM games",
    )
    .fetch_one(&state.db)
    .await?;
    let metadata: Vec<(String, i64)> =
        sqlx::query_as("SELECT metadata_status, COUNT(*) FROM games WHERE present = 1 GROUP BY metadata_status")
            .fetch_all(&state.db)
            .await?;
    let missing_games: Vec<(i64, String)> =
        sqlx::query_as("SELECT id, path FROM games WHERE present = 0 ORDER BY path LIMIT 200")
            .fetch_all(&state.db)
            .await?;
    let unmatched: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT id, title, metadata_status FROM games WHERE present = 1 AND metadata_status IN ('not_found', 'error') \
         ORDER BY title COLLATE NOCASE LIMIT 200",
    )
    .fetch_all(&state.db)
    .await?;
    Ok(Json(json!({
        "root": state.library.root(),
        "scan": state.library.status(),
        "scan_interval_minutes": state.config.scan_interval.map(|d| d.as_secs() / 60),
        "games": { "present": present, "missing": missing, "total_size_bytes": total_size },
        "checksums": { "hashed": hashed, "pending": hash_pending },
        "metadata": {
            "enabled": state.igdb.is_some(),
            "counts": metadata.into_iter().collect::<std::collections::BTreeMap<_, _>>(),
            "unmatched": unmatched.into_iter().map(|(id, title, status)| json!({"id": id, "title": title, "status": status})).collect::<Vec<_>>(),
        },
        "missing_games": missing_games.into_iter().map(|(id, path)| json!({"id": id, "path": path})).collect::<Vec<_>>(),
    })))
}

pub async fn scan(State(state): State<AppState>, AdminUser(admin): AdminUser) -> StatusCode {
    tracing::info!(user = %admin.username, "library scan requested");
    state.spawn_scan();
    StatusCode::ACCEPTED
}

fn igdb(state: &AppState) -> AppResult<&crate::metadata::Igdb> {
    state.igdb.as_deref().ok_or_else(|| {
        AppError::BadRequest(
            "metadata is not configured: set COFFER_IGDB_CLIENT_ID and COFFER_IGDB_CLIENT_SECRET".into(),
        )
    })
}

pub async fn retry_metadata(State(state): State<AppState>, _admin: AdminUser) -> AppResult<StatusCode> {
    igdb(&state)?;
    sqlx::query("UPDATE games SET metadata_status = 'pending' WHERE metadata_status IN ('not_found', 'error') AND metadata_locked = 0")
        .execute(&state.db)
        .await?;
    state.spawn_metadata();
    Ok(StatusCode::ACCEPTED)
}

#[derive(Deserialize)]
pub struct SearchQuery {
    q: String,
}

pub async fn igdb_search(
    State(state): State<AppState>,
    _admin: AdminUser,
    Query(q): Query<SearchQuery>,
) -> AppResult<Json<Vec<Candidate>>> {
    let term = q.q.trim();
    if term.is_empty() {
        return Ok(Json(Vec::new()));
    }
    Ok(Json(igdb(&state)?.candidates(term).await.map_err(|e| AppError::Unavailable(format!("{e:#}")))?))
}

#[derive(Deserialize)]
pub struct MetadataChoice {
    /// The IGDB game to use; `null` goes back to automatic matching.
    igdb_id: Option<i64>,
}

pub async fn set_metadata(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<i64>,
    Json(choice): Json<MetadataChoice>,
) -> AppResult<StatusCode> {
    let igdb = igdb(&state)?;
    let exists: Option<i64> =
        sqlx::query_scalar("SELECT id FROM games WHERE id = ?").bind(id).fetch_optional(&state.db).await?;
    exists.ok_or(AppError::NotFound)?;
    match choice.igdb_id {
        Some(igdb_id) => {
            let game = igdb
                .by_id(igdb_id)
                .await
                .map_err(|e| AppError::Unavailable(format!("{e:#}")))?
                .ok_or_else(|| AppError::BadRequest(format!("IGDB has no game with id {igdb_id}")))?;
            igdb.apply(&state.db, id, &game, true).await?;
        }
        None => {
            crate::metadata::clear(&state.db, &state.covers_dir(), id).await?;
            state.spawn_metadata();
        }
    }
    Ok(StatusCode::NO_CONTENT)
}
