use axum::Json;
use axum::body::Body;
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use coffer_core::api::{
    GameChecksum, GameDetail, GameSummary, InstallOptions, InstallerMode, InstallerOverride, InstallerType, LaunchSpec,
    ModSettings,
};
use coffer_core::filename::{ArchiveFormat, GameKind};
use serde::Deserialize;
use tower::ServiceExt;
use tower_http::services::ServeFile;

use crate::auth::{AdminUser, CurrentUser};
use crate::error::{AppError, AppResult};
use crate::library::resolve_in_library;
use crate::state::AppState;
use crate::util::now;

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
    pub installer_mode: String,
    pub installer_path: Option<String>,
    pub installer_type: String,
    pub installer_args: Option<String>,
    pub installer_ok_codes: String,
    pub installer_then: String,
    pub launch_exe: Option<String>,
    pub launch_args: String,
    pub launch_working_dir: String,
    pub sha256: Option<String>,
    pub mods_dir: String,
    pub mods_own_folder: bool,
    pub nexus_domain: Option<String>,
}

pub const GAME_COLUMNS: &str = "g.id, g.path, g.file_name, g.format, g.title, g.search_title, g.version, g.release_year, g.kind, \
    g.early_access, g.no_cache, g.size_bytes, g.present, g.added_at, g.metadata_status, g.metadata_locked, \
    g.igdb_id, g.meta_name, g.description, g.first_release_date, g.genres, g.developers, g.publishers, \
    g.igdb_url, g.cover_file, g.metadata_updated_at, g.save_manifest_name, g.save_custom_paths, \
    g.installer_mode, g.installer_path, g.installer_type, g.installer_args, g.installer_ok_codes, \
    g.installer_then, g.launch_exe, g.launch_args, g.launch_working_dir, g.sha256, \
    g.mods_dir, g.mods_own_folder, g.nexus_domain";

fn installer_mode(s: &str) -> InstallerMode {
    match s {
        "portable" => InstallerMode::Portable,
        "file" => InstallerMode::File,
        _ => InstallerMode::Auto,
    }
}

fn installer_mode_str(m: InstallerMode) -> &'static str {
    match m {
        InstallerMode::Auto => "auto",
        InstallerMode::Portable => "portable",
        InstallerMode::File => "file",
    }
}

fn installer_type(s: &str) -> InstallerType {
    match s {
        "inno" => InstallerType::Inno,
        "nsis" => InstallerType::Nsis,
        "msi" => InstallerType::Msi,
        "interactive" => InstallerType::Interactive,
        _ => InstallerType::Auto,
    }
}

fn installer_type_str(t: InstallerType) -> &'static str {
    match t {
        InstallerType::Auto => "auto",
        InstallerType::Inno => "inno",
        InstallerType::Nsis => "nsis",
        InstallerType::Msi => "msi",
        InstallerType::Interactive => "interactive",
    }
}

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
            installer: InstallerOverride {
                mode: installer_mode(&self.installer_mode),
                path: self.installer_path.clone(),
                kind: installer_type(&self.installer_type),
                args: self.installer_args.clone(),
                ok_codes: serde_json::from_str(&self.installer_ok_codes).unwrap_or_default(),
                then: serde_json::from_str(&self.installer_then).unwrap_or_default(),
            },
            launch_override: self.launch_exe.as_ref().map(|exe| LaunchSpec {
                exe: exe.clone(),
                args: self.launch_args.clone(),
                working_dir: self.launch_working_dir.clone(),
            }),
            my_launch: None,
            sha256: self.sha256.clone(),
            mod_settings: ModSettings {
                folder: self.mods_dir.clone(),
                own_folder: self.mods_own_folder,
                nexus_domain: self.nexus_domain.clone(),
            },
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

/// The game's details as `user` sees them, with their own launch choice.
async fn detail_for(state: &AppState, user: &CurrentUser, id: i64) -> AppResult<GameDetail> {
    let mut detail = visible_game(state, user, id).await?.detail();
    let mine: Option<(String, String, String)> =
        sqlx::query_as("SELECT exe, args, working_dir FROM user_game_launch WHERE user_id = ? AND game_id = ?")
            .bind(user.id)
            .bind(id)
            .fetch_optional(&state.db)
            .await?;
    detail.my_launch = mine.map(|(exe, args, working_dir)| LaunchSpec { exe, args, working_dir });
    Ok(detail)
}

pub async fn detail(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<i64>,
) -> AppResult<Json<GameDetail>> {
    Ok(Json(detail_for(&state, &user, id).await?))
}

/// `GET /games/{id}/sha256`: returns the archive's SHA-256 checksum,
/// computing and caching it on demand if the background worker has not yet.
pub async fn sha256(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<i64>,
) -> AppResult<Json<GameChecksum>> {
    let game = visible_game(&state, &user, id).await?;
    if !game.present {
        return Err(AppError::NotFound);
    }
    let (sha256, size_bytes) = state.library.ensure_sha256(id).await?.ok_or(AppError::NotFound)?;
    Ok(Json(GameChecksum { sha256, size_bytes }))
}

/// `PUT /games/{id}/launch`: the program that starts the game for this
/// user, on every device.
pub async fn set_my_launch(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<i64>,
    Json(spec): Json<LaunchSpec>,
) -> AppResult<Json<GameDetail>> {
    visible_game(&state, &user, id).await?;
    let spec = spec.cleaned().map_err(AppError::BadRequest)?;
    sqlx::query(
        "INSERT INTO user_game_launch (user_id, game_id, exe, args, working_dir, updated_at) VALUES (?, ?, ?, ?, ?, ?) \
         ON CONFLICT (user_id, game_id) DO UPDATE SET exe = excluded.exe, args = excluded.args, \
         working_dir = excluded.working_dir, updated_at = excluded.updated_at",
    )
    .bind(user.id)
    .bind(id)
    .bind(&spec.exe)
    .bind(&spec.args)
    .bind(&spec.working_dir)
    .bind(now())
    .execute(&state.db)
    .await?;
    Ok(Json(detail_for(&state, &user, id).await?))
}

/// `DELETE /games/{id}/launch`: back to the mod's, the admin's or the
/// detected program.
pub async fn reset_my_launch(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<i64>,
) -> AppResult<StatusCode> {
    visible_game(&state, &user, id).await?;
    sqlx::query("DELETE FROM user_game_launch WHERE user_id = ? AND game_id = ?")
        .bind(user.id)
        .bind(id)
        .execute(&state.db)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `PUT /admin/games/{id}/install-options`: which installer runs and which
/// program starts the game, for every user.
pub async fn set_install_options(
    State(state): State<AppState>,
    AdminUser(admin): AdminUser,
    Path(id): Path<i64>,
    Json(options): Json<InstallOptions>,
) -> AppResult<Json<GameDetail>> {
    visible_game(&state, &admin, id).await?;
    let installer = options.installer.cleaned().map_err(AppError::BadRequest)?;
    let launch = options
        .launch
        .filter(|l| !l.exe.trim().is_empty())
        .map(|l| l.cleaned())
        .transpose()
        .map_err(AppError::BadRequest)?;
    sqlx::query(
        "UPDATE games SET installer_mode = ?, installer_path = ?, installer_type = ?, installer_args = ?, \
         installer_ok_codes = ?, installer_then = ?, launch_exe = ?, launch_args = ?, launch_working_dir = ? WHERE id = ?",
    )
    .bind(installer_mode_str(installer.mode))
    .bind(&installer.path)
    .bind(installer_type_str(installer.kind))
    .bind(&installer.args)
    .bind(serde_json::to_string(&installer.ok_codes).map_err(anyhow::Error::from)?)
    .bind(serde_json::to_string(&installer.then).map_err(anyhow::Error::from)?)
    .bind(launch.as_ref().map(|l| l.exe.clone()))
    .bind(launch.as_ref().map(|l| l.args.clone()).unwrap_or_default())
    .bind(launch.as_ref().map(|l| l.working_dir.clone()).unwrap_or_default())
    .bind(id)
    .execute(&state.db)
    .await?;
    tracing::info!(game_id = id, admin = %admin.username, "install options changed");
    Ok(Json(detail_for(&state, &admin, id).await?))
}

/// `PUT /admin/games/{id}/mod-settings`: the folder the game's mods go into.
/// When it changes, clients are offered an update of the mods in it.
pub async fn set_mod_settings(
    State(state): State<AppState>,
    AdminUser(admin): AdminUser,
    Path(id): Path<i64>,
    Json(settings): Json<ModSettings>,
) -> AppResult<Json<GameDetail>> {
    let old = visible_game(&state, &admin, id).await?;
    let new = settings.cleaned().map_err(AppError::BadRequest)?;
    let mut tx = state.db.begin().await?;
    sqlx::query("UPDATE games SET mods_dir = ?, mods_own_folder = ?, nexus_domain = ? WHERE id = ?")
        .bind(&new.folder)
        .bind(new.own_folder)
        .bind(&new.nexus_domain)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    if (&old.mods_dir, old.mods_own_folder) != (&new.folder, new.own_folder) {
        sqlx::query(
            "UPDATE mods SET revision = revision + 1, updated_at = ? \
             WHERE game_id = ? AND use_game_folder = 1 AND file_name IS NOT NULL",
        )
        .bind(now())
        .bind(id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    tracing::info!(game_id = id, admin = %admin.username, folder = %new.folder, "mod settings changed");
    Ok(Json(detail_for(&state, &admin, id).await?))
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
