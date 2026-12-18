//! Mods: admins upload archives for a game; players' clients download them.

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use coffer_core::api::{LaunchSpec, ModInfo, is_safe_target_dir};
use coffer_core::filename::ArchiveFormat;
use futures_util::StreamExt;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tower::ServiceExt;
use tower_http::services::ServeFile;

use super::games::visible_game;
use crate::auth::{AdminUser, CurrentUser};
use crate::error::{AppError, AppResult};
use crate::state::AppState;
use crate::util::now;

#[derive(sqlx::FromRow)]
struct Row {
    id: i64,
    game_id: i64,
    name: String,
    version: Option<String>,
    description: Option<String>,
    target_dir: String,
    strip_top_folder: bool,
    file_name: Option<String>,
    format: Option<String>,
    size_bytes: i64,
    sha256: Option<String>,
    revision: i64,
    created_at: i64,
    updated_at: i64,
    launch_exe: Option<String>,
    launch_args: String,
    launch_working_dir: String,
}

impl From<Row> for ModInfo {
    fn from(r: Row) -> Self {
        ModInfo {
            id: r.id,
            game_id: r.game_id,
            name: r.name,
            version: r.version,
            description: r.description,
            target_dir: r.target_dir,
            strip_top_folder: r.strip_top_folder,
            file_name: r.file_name,
            format: r.format.as_deref().and_then(ArchiveFormat::parse),
            size_bytes: r.size_bytes,
            sha256: r.sha256,
            revision: r.revision,
            created_at: r.created_at,
            updated_at: r.updated_at,
            launch: r.launch_exe.map(|exe| LaunchSpec { exe, args: r.launch_args, working_dir: r.launch_working_dir }),
        }
    }
}

const COLUMNS: &str = "id, game_id, name, version, description, target_dir, strip_top_folder, file_name, format, \
                       size_bytes, sha256, revision, created_at, updated_at, launch_exe, launch_args, launch_working_dir";

async fn load(state: &AppState, game_id: i64, mod_id: i64) -> AppResult<ModInfo> {
    let row: Option<Row> = sqlx::query_as(&format!("SELECT {COLUMNS} FROM mods WHERE id = ? AND game_id = ?"))
        .bind(mod_id)
        .bind(game_id)
        .fetch_optional(&state.db)
        .await?;
    Ok(row.ok_or(AppError::NotFound)?.into())
}

fn archive_path(state: &AppState, m: &ModInfo) -> Option<std::path::PathBuf> {
    Some(state.config.data_path.join("mods").join(format!("{}.{}", m.id, m.format?.extension())))
}

/// Mods with an uploaded archive; admins also see ones still waiting for it.
pub async fn list(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<i64>,
) -> AppResult<Json<Vec<ModInfo>>> {
    visible_game(&state, &user, id).await?;
    let rows: Vec<Row> = sqlx::query_as(&format!(
        "SELECT {COLUMNS} FROM mods WHERE game_id = ? AND (file_name IS NOT NULL OR ?) ORDER BY name COLLATE NOCASE"
    ))
    .bind(id)
    .bind(user.is_admin)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(rows.into_iter().map(Into::into).collect()))
}

pub async fn download(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, mod_id)): Path<(i64, i64)>,
    request: Request,
) -> AppResult<Response> {
    visible_game(&state, &user, id).await?;
    let m = load(&state, id, mod_id).await?;
    let path = archive_path(&state, &m).ok_or(AppError::NotFound)?;
    let Ok(response) = ServeFile::new(path).oneshot(request).await;
    let mut response = response.map(Body::new);
    if let Some(name) = &m.file_name {
        let ascii: String = name
            .chars()
            .map(|c| if c.is_ascii_graphic() && c != '"' && c != '\\' || c == ' ' { c } else { '_' })
            .collect();
        if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename=\"{ascii}\"")) {
            response.headers_mut().insert(header::CONTENT_DISPOSITION, v);
        }
    }
    response.headers_mut().insert("x-accel-buffering", HeaderValue::from_static("no"));
    Ok(response)
}

#[derive(Deserialize)]
pub struct ModFields {
    name: String,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    target_dir: String,
    #[serde(default)]
    strip_top_folder: bool,
    /// The program the mod brings that starts the game; `None` or an empty
    /// path for none.
    #[serde(default)]
    launch: Option<LaunchSpec>,
}

fn clean(fields: ModFields) -> AppResult<ModFields> {
    let name = fields.name.trim().to_string();
    if name.is_empty() || name.chars().count() > 200 {
        return Err(AppError::BadRequest("the mod needs a name (at most 200 characters)".into()));
    }
    let target_dir = fields.target_dir.trim().replace('\\', "/").trim_matches('/').to_string();
    if !is_safe_target_dir(&target_dir) {
        return Err(AppError::BadRequest(
            "the folder must be inside the game's folder, e.g. Data/Mods (no .. or drive letters)".into(),
        ));
    }
    let launch = fields
        .launch
        .filter(|l| !l.exe.trim().is_empty())
        .map(|l| l.cleaned())
        .transpose()
        .map_err(AppError::BadRequest)?;
    let opt = |s: Option<String>| s.map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    Ok(ModFields {
        name,
        version: opt(fields.version),
        description: opt(fields.description),
        target_dir,
        strip_top_folder: fields.strip_top_folder,
        launch,
    })
}

impl ModFields {
    /// `launch_exe`, `launch_args`, `launch_working_dir` as stored.
    fn launch_columns(&self) -> (Option<String>, String, String) {
        match &self.launch {
            Some(l) => (Some(l.exe.clone()), l.args.clone(), l.working_dir.clone()),
            None => (None, String::new(), String::new()),
        }
    }
}

pub async fn create(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<i64>,
    Json(fields): Json<ModFields>,
) -> AppResult<(StatusCode, Json<ModInfo>)> {
    let exists: Option<i64> =
        sqlx::query_scalar("SELECT id FROM games WHERE id = ?").bind(id).fetch_optional(&state.db).await?;
    exists.ok_or(AppError::NotFound)?;
    let f = clean(fields)?;
    let (launch_exe, launch_args, launch_working_dir) = f.launch_columns();
    let t = now();
    let mod_id = sqlx::query(
        "INSERT INTO mods (game_id, name, version, description, target_dir, strip_top_folder, launch_exe, \
         launch_args, launch_working_dir, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(id)
    .bind(&f.name)
    .bind(&f.version)
    .bind(&f.description)
    .bind(&f.target_dir)
    .bind(f.strip_top_folder)
    .bind(launch_exe)
    .bind(launch_args)
    .bind(launch_working_dir)
    .bind(t)
    .bind(t)
    .execute(&state.db)
    .await?
    .last_insert_rowid();
    Ok((StatusCode::CREATED, Json(load(&state, id, mod_id).await?)))
}

pub async fn update(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path((id, mod_id)): Path<(i64, i64)>,
    Json(fields): Json<ModFields>,
) -> AppResult<Json<ModInfo>> {
    load(&state, id, mod_id).await?;
    let f = clean(fields)?;
    let (launch_exe, launch_args, launch_working_dir) = f.launch_columns();
    sqlx::query(
        "UPDATE mods SET name = ?, version = ?, description = ?, target_dir = ?, strip_top_folder = ?, \
         launch_exe = ?, launch_args = ?, launch_working_dir = ?, updated_at = ? WHERE id = ?",
    )
    .bind(&f.name)
    .bind(&f.version)
    .bind(&f.description)
    .bind(&f.target_dir)
    .bind(f.strip_top_folder)
    .bind(launch_exe)
    .bind(launch_args)
    .bind(launch_working_dir)
    .bind(now())
    .bind(mod_id)
    .execute(&state.db)
    .await?;
    Ok(Json(load(&state, id, mod_id).await?))
}

#[derive(Deserialize)]
pub struct UploadQuery {
    /// The archive's original file name; its extension decides the format.
    file_name: String,
}

/// Stores the mod's archive (replacing an earlier one) and bumps the
/// revision. The body is the raw archive.
pub async fn upload(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path((id, mod_id)): Path<(i64, i64)>,
    Query(q): Query<UploadQuery>,
    request: Request,
) -> AppResult<Json<ModInfo>> {
    let old = load(&state, id, mod_id).await?;
    let file_name: String = q.file_name.rsplit(['/', '\\']).next().unwrap_or("").chars().take(255).collect();
    let format = ArchiveFormat::from_file_name(&file_name)
        .ok_or_else(|| AppError::BadRequest("mods must be .zip, .7z or .rar archives".into()))?;

    let dir = state.config.data_path.join("mods");
    tokio::fs::create_dir_all(&dir).await.map_err(anyhow::Error::from)?;
    let tmp = dir.join(format!("{mod_id}.upload"));
    let max = state.config.mod_max_bytes;
    let mut file = tokio::fs::File::create(&tmp).await.map_err(anyhow::Error::from)?;
    let mut hasher = Sha256::new();
    let mut size: u64 = 0;
    let mut stream = request.into_body().into_data_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = match chunk {
            Ok(c) => c,
            Err(e) => {
                let _ = tokio::fs::remove_file(&tmp).await;
                return Err(AppError::BadRequest(format!("upload interrupted: {e}")));
            }
        };
        size += chunk.len() as u64;
        if size > max {
            drop(file);
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(AppError::PayloadTooLarge(format!(
                "mods larger than {} MB are not accepted (COFFER_MOD_MAX_MB)",
                max / 1_048_576
            )));
        }
        hasher.update(&chunk);
        file.write_all(&chunk).await.map_err(anyhow::Error::from)?;
    }
    file.flush().await.map_err(anyhow::Error::from)?;
    drop(file);
    if size == 0 {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(AppError::BadRequest("the archive is empty".into()));
    }
    if format == ArchiveFormat::Zip {
        let check = tmp.clone();
        let valid = tokio::task::spawn_blocking(move || {
            std::fs::File::open(&check)
                .ok()
                .and_then(|f| zip::ZipArchive::new(std::io::BufReader::new(f)).ok())
                .is_some()
        })
        .await
        .unwrap_or(false);
        if !valid {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(AppError::BadRequest("the file is not a valid zip archive".into()));
        }
    }

    let sha: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
    let new = ModInfo { format: Some(format), ..old.clone() };
    let dest = archive_path(&state, &new).expect("format set");
    if let Some(previous) = archive_path(&state, &old).filter(|p| *p != dest) {
        let _ = tokio::fs::remove_file(previous).await;
    }
    tokio::fs::rename(&tmp, &dest).await.map_err(anyhow::Error::from)?;
    sqlx::query(
        "UPDATE mods SET file_name = ?, format = ?, size_bytes = ?, sha256 = ?, revision = revision + 1, \
         updated_at = ? WHERE id = ?",
    )
    .bind(&file_name)
    .bind(format.as_str())
    .bind(size as i64)
    .bind(&sha)
    .bind(now())
    .bind(mod_id)
    .execute(&state.db)
    .await?;
    tracing::info!(mod_id, game_id = id, file = %file_name, size, "mod archive uploaded");
    Ok(Json(load(&state, id, mod_id).await?))
}

pub async fn delete(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path((id, mod_id)): Path<(i64, i64)>,
) -> AppResult<StatusCode> {
    let m = load(&state, id, mod_id).await?;
    sqlx::query("DELETE FROM mods WHERE id = ?").bind(mod_id).execute(&state.db).await?;
    if let Some(path) = archive_path(&state, &m) {
        let _ = tokio::fs::remove_file(path).await;
    }
    Ok(StatusCode::NO_CONTENT)
}
