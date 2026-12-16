use axum::Json;
use axum::body::Body;
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use coffer_core::api::{GameDetail, GameSummary};
use coffer_core::filename::{ArchiveFormat, GameKind};
use serde::Deserialize;
use tower::ServiceExt;
use tower_http::services::ServeFile;

use crate::auth::CurrentUser;
use crate::error::{AppError, AppResult};
use crate::library::resolve_in_library;
use crate::state::AppState;

#[derive(sqlx::FromRow)]
pub struct GameRow {
    pub id: i64,
    pub path: String,
    pub file_name: String,
    pub format: String,
    pub title: String,
    pub search_title: String,
    pub version: Option<String>,
    pub release_year: Option<i32>,
    pub kind: String,
    pub early_access: bool,
    pub no_cache: bool,
    pub size_bytes: i64,
    pub present: bool,
    pub added_at: i64,
    pub metadata_status: String,
    pub metadata_locked: bool,
    pub igdb_id: Option<i64>,
    pub meta_name: Option<String>,
    pub description: Option<String>,
    pub first_release_date: Option<i64>,
    pub genres: String,
    pub developers: String,
    pub publishers: String,
    pub igdb_url: Option<String>,
    pub cover_file: Option<String>,
    pub metadata_updated_at: Option<i64>,
    pub save_manifest_name: Option<String>,
    pub save_custom_paths: String,
}

pub const GAME_COLUMNS: &str = "g.id, g.path, g.file_name, g.format, g.title, g.search_title, g.version, g.release_year, g.kind, \
    g.early_access, g.no_cache, g.size_bytes, g.present, g.added_at, g.metadata_status, g.metadata_locked, \
    g.igdb_id, g.meta_name, g.description, g.first_release_date, g.genres, g.developers, g.publishers, \
    g.igdb_url, g.cover_file, g.metadata_updated_at, g.save_manifest_name, g.save_custom_paths";

/// SQL condition for "the user may see game `g`". Bind `sees_all` then the user id.
pub const VISIBLE: &str = "(? OR EXISTS (SELECT 1 FROM user_game_access a WHERE a.user_id = ? AND a.game_id = g.id))";

fn json_list(s: &str) -> Vec<String> {
    serde_json::from_str(s).unwrap_or_default()
}

impl GameRow {
    pub fn summary(&self) -> GameSummary {
        GameSummary {
            id: self.id,
            title: self.meta_name.clone().unwrap_or_else(|| self.title.clone()),
            kind: GameKind::parse(&self.kind),
            format: ArchiveFormat::parse(&self.format).unwrap_or(ArchiveFormat::Zip),
            version: self.version.clone(),
            release_year: self.release_year.or_else(|| self.first_release_date.map(crate::metadata::year_of)),
            early_access: self.early_access,
            size_bytes: self.size_bytes,
            genres: json_list(&self.genres),
            cover_version: self.cover_file.as_ref().map(|_| self.metadata_updated_at.unwrap_or(0)),
            added_at: self.added_at,
            present: self.present,
        }
    }

    pub fn detail(&self) -> GameDetail {
        GameDetail {
            summary: self.summary(),
            file_name: self.file_name.clone(),
            no_cache: self.no_cache,
            description: self.description.clone(),
            developers: json_list(&self.developers),
            publishers: json_list(&self.publishers),
            first_release_date: self.first_release_date,
            igdb_id: self.igdb_id,
            igdb_url: self.igdb_url.clone(),
            metadata_status: self.metadata_status.clone(),
            metadata_locked: self.metadata_locked,
        }
    }
}

#[derive(Deserialize)]
pub struct ListQuery {
    /// Admins only: include games whose file is currently missing.
    #[serde(default)]
    include_missing: bool,
}

pub async fn list(
    State(state): State<AppState>,
    user: CurrentUser,
    Query(q): Query<ListQuery>,
) -> AppResult<Json<Vec<GameSummary>>> {
    let include_missing = q.include_missing && user.is_admin;
    let rows: Vec<GameRow> = sqlx::query_as(&format!(
        "SELECT {GAME_COLUMNS} FROM games g WHERE (g.present = 1 OR ?) AND {VISIBLE} \
         ORDER BY COALESCE(g.meta_name, g.title) COLLATE NOCASE"
    ))
    .bind(include_missing)
    .bind(user.sees_all_games())
    .bind(user.id)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(rows.iter().map(GameRow::summary).collect()))
}

/// Loads a game the user may see, or fails with 404.
pub async fn visible_game(state: &AppState, user: &CurrentUser, id: i64) -> AppResult<GameRow> {
    let row: Option<GameRow> =
        sqlx::query_as(&format!("SELECT {GAME_COLUMNS} FROM games g WHERE g.id = ? AND {VISIBLE}"))
            .bind(id)
            .bind(user.sees_all_games())
            .bind(user.id)
            .fetch_optional(&state.db)
            .await?;
    row.ok_or(AppError::NotFound)
}

pub async fn detail(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<i64>,
) -> AppResult<Json<GameDetail>> {
    Ok(Json(visible_game(&state, &user, id).await?.detail()))
}

pub async fn cover(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<i64>,
    request: Request,
) -> AppResult<Response> {
    let game = visible_game(&state, &user, id).await?;
    let file = game.cover_file.ok_or(AppError::NotFound)?;
    if file.contains(['/', '\\']) || file.starts_with('.') {
        return Err(AppError::NotFound);
    }
    let Ok(response) = ServeFile::new(state.covers_dir().join(file)).oneshot(request).await;
    let mut response = response.map(Body::new);
    // URLs carry ?v=<version>, so the browser may keep covers for long.
    if response.status().is_success() {
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=2592000, immutable"));
    }
    Ok(response)
}

/// Streams the archive. Range requests are supported, so interrupted
/// downloads resume and clients can download in parts.
pub async fn download(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<i64>,
    request: Request,
) -> AppResult<Response> {
    let game = visible_game(&state, &user, id).await?;
    if !game.present {
        return Err(AppError::NotFound);
    }
    let full = resolve_in_library(state.library.root(), &game.path).map_err(|e| {
        tracing::warn!(game_id = id, error = %e, "download failed");
        AppError::NotFound
    })?;
    if request.headers().get(header::RANGE).is_none() {
        tracing::info!(user = %user.username, game_id = id, file = %game.file_name, "download started");
    }
    let Ok(response) = ServeFile::new(full).oneshot(request).await;
    let mut response = response.map(Body::new);
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_DISPOSITION, content_disposition(&game.file_name));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, no-transform"));
    // Tell nginx-based proxies (Nginx Proxy Manager) to stream instead of
    // buffering multi-gigabyte files to disk.
    headers.insert("x-accel-buffering", HeaderValue::from_static("no"));
    Ok(response.into_response())
}

fn content_disposition(file_name: &str) -> HeaderValue {
    let ascii: String = file_name
        .chars()
        .map(|c| if c.is_ascii_graphic() && c != '"' && c != '\\' || c == ' ' { c } else { '_' })
        .collect();
    let encoded: String =
        url::form_urlencoded::byte_serialize(file_name.as_bytes()).collect::<String>().replace('+', "%20");
    HeaderValue::from_str(&format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{encoded}"))
        .unwrap_or_else(|_| HeaderValue::from_static("attachment"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disposition_handles_unicode_and_quotes() {
        let v = content_disposition("Ōkami \"HD\" (W_S).zip");
        let s = v.to_str().unwrap();
        assert!(s.starts_with("attachment; filename=\"_kami _HD_ (W_S).zip\""));
        assert!(s.contains("filename*=UTF-8''%C5%8Ckami%20%22HD%22%20%28W_S%29.zip"));
    }
}
