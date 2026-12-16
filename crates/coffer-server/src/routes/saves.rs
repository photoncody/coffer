use axum::Json;
use axum::body::Body;
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use coffer_core::api::{SaveConfig, SaveList, SaveSnapshot};
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tower::ServiceExt;
use tower_http::services::ServeFile;

use super::games::{GameRow, visible_game};
use crate::auth::{AdminUser, CurrentUser};
use crate::error::{AppError, AppResult};
use crate::saves::{config_for, store, valid_custom_path};
use crate::state::AppState;

pub fn game_config(state: &AppState, game: &GameRow) -> SaveConfig {
    let custom: Vec<String> = serde_json::from_str(&game.save_custom_paths).unwrap_or_default();
    let index = state.manifest.index();
    let titles = [game.meta_name.as_deref(), Some(game.title.as_str()), Some(game.search_title.as_str())];
    config_for(index.as_deref(), game.save_manifest_name.as_deref(), &custom, titles.into_iter().flatten())
}

pub async fn config(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<i64>,
) -> AppResult<Json<SaveConfig>> {
    let game = visible_game(&state, &user, id).await?;
    Ok(Json(game_config(&state, &game)))
}

pub async fn list(State(state): State<AppState>, user: CurrentUser, Path(id): Path<i64>) -> AppResult<Json<SaveList>> {
    visible_game(&state, &user, id).await?;
    let snapshots = state.saves.list(&state.db, user.id, id).await?;
    Ok(Json(SaveList { head: snapshots.first().cloned(), snapshots }))
}

#[derive(Deserialize)]
pub struct UploadQuery {
    /// The version the uploading device last synced, if any.
    base: Option<i64>,
    /// Upload even when the server has a newer version than `base` (the
    /// user chose to keep this device's saves).
    #[serde(default)]
    force: bool,
}

/// Stores a new version. Answers 409 with the newest version when another
/// device uploaded since `base`, unless `force` is set. Uploading saves
/// identical to the newest version returns that version.
pub async fn upload(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<i64>,
    Query(q): Query<UploadQuery>,
    request: Request,
) -> AppResult<Response> {
    let game = visible_game(&state, &user, id).await?;
    let max = state.config.save_max_bytes;

    // Stream the body to a temporary file, enforcing the size limit.
    let tmp = state.saves.temp_file();
    let mut file = tokio::fs::File::create(&tmp).await.map_err(anyhow::Error::from)?;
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
                "saves larger than {} MB are not accepted (COFFER_SAVE_MAX_MB)",
                max / 1_048_576
            )));
        }
        file.write_all(&chunk).await.map_err(anyhow::Error::from)?;
    }
    file.flush().await.map_err(anyhow::Error::from)?;
    drop(file);

    let check = tmp.clone();
    let meta = match tokio::task::spawn_blocking(move || store::validate(&check, id)).await {
        Ok(Ok(meta)) => meta,
        Ok(Err(e)) => {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(AppError::BadRequest(format!("{e:#}")));
        }
        Err(e) => {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(AppError::Internal(e.into()));
        }
    };

    let _guard = state.saves.lock.lock().await;
    let head = state.saves.head(&state.db, user.id, id).await?;
    if let Some(head) = &head {
        if head.fingerprint == meta.fingerprint {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Ok((StatusCode::OK, Json(head.clone())).into_response());
        }
        if !q.force && q.base != Some(head.id) {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(AppError::Conflict(json!({
                "error": "conflict",
                "message": "the server has newer saves from another device",
                "head": head,
            })));
        }
    }
    let device = match user.device_id {
        Some(device_id) => sqlx::query_scalar::<_, String>("SELECT name FROM devices WHERE id = ?")
            .bind(device_id)
            .fetch_optional(&state.db)
            .await?
            .map(|name| (device_id, name)),
        None => None,
    };
    let base = q.base.filter(|b| head.as_ref().is_some_and(|h| h.id == *b) || q.force);
    let snapshot = state.saves.add(&state.db, user.id, id, device, base, &tmp, &meta, size as i64).await;
    if snapshot.is_err() {
        let _ = tokio::fs::remove_file(&tmp).await;
    }
    let snapshot = snapshot?;
    state.saves.prune(&state.db, user.id, id, state.config.save_versions).await?;
    tracing::info!(user = %user.username, game = %game.title, snapshot = snapshot.id, files = snapshot.file_count, "saves uploaded");
    Ok((StatusCode::CREATED, Json(snapshot)).into_response())
}

pub async fn download(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, snapshot_id)): Path<(i64, i64)>,
    request: Request,
) -> AppResult<Response> {
    let game = visible_game(&state, &user, id).await?;
    let snapshot: SaveSnapshot =
        state.saves.get(&state.db, user.id, id, snapshot_id).await?.ok_or(AppError::NotFound)?;
    let path = state.saves.file(user.id, id, snapshot.id);
    let Ok(response) = ServeFile::new(path).oneshot(request).await;
    let mut response = response.map(Body::new);
    let name: String = game
        .meta_name
        .unwrap_or(game.title)
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == ' ' || c == '-' { c } else { '_' })
        .collect();
    if let Ok(value) = HeaderValue::from_str(&format!("attachment; filename=\"{name} saves {}.zip\"", snapshot.id)) {
        response.headers_mut().insert(header::CONTENT_DISPOSITION, value);
    }
    Ok(response)
}

pub async fn delete(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, snapshot_id)): Path<(i64, i64)>,
) -> AppResult<StatusCode> {
    visible_game(&state, &user, id).await?;
    if state.saves.delete(&state.db, user.id, id, snapshot_id).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(AppError::NotFound)
    }
}

#[derive(Deserialize)]
pub struct SaveSettings {
    /// `null`: match automatically; `""`: no manifest entry; else a name.
    manifest_name: Option<String>,
    #[serde(default)]
    custom_paths: Vec<String>,
}

pub async fn admin_set(
    State(state): State<AppState>,
    AdminUser(admin): AdminUser,
    Path(id): Path<i64>,
    Json(body): Json<SaveSettings>,
) -> AppResult<Json<SaveConfig>> {
    let paths: Vec<String> =
        body.custom_paths.iter().map(|p| p.trim().replace('\\', "/")).filter(|p| !p.is_empty()).collect();
    if let Some(bad) = paths.iter().find(|p| !valid_custom_path(p)) {
        return Err(AppError::BadRequest(format!(
            "{bad} must start with a placeholder such as <base>, <winAppData> or <winDocuments>"
        )));
    }
    if let (Some(name), Some(index)) = (body.manifest_name.as_deref(), state.manifest.index())
        && !name.is_empty()
        && index.get(name).is_none()
    {
        return Err(AppError::BadRequest(format!("the Ludusavi manifest has no entry called {name}")));
    }
    sqlx::query("UPDATE games SET save_manifest_name = ?, save_custom_paths = ? WHERE id = ?")
        .bind(body.manifest_name.map(|n| n.trim().to_string()))
        .bind(serde_json::to_string(&paths).map_err(anyhow::Error::from)?)
        .bind(id)
        .execute(&state.db)
        .await?;
    let game = visible_game(&state, &admin, id).await?;
    Ok(Json(game_config(&state, &game)))
}

pub async fn manifest_status(State(state): State<AppState>, _admin: AdminUser) -> Json<Value> {
    Json(serde_json::to_value(state.manifest.status()).unwrap_or(Value::Null))
}

pub async fn manifest_refresh(State(state): State<AppState>, _admin: AdminUser) -> StatusCode {
    let manifest = state.manifest.clone();
    tokio::spawn(async move {
        if let Err(e) = manifest.refresh().await {
            tracing::warn!(error = %format!("{e:#}"), "Ludusavi manifest refresh failed");
        }
    });
    StatusCode::ACCEPTED
}

#[derive(Deserialize)]
pub struct SearchQuery {
    q: String,
}

pub async fn manifest_search(
    State(state): State<AppState>,
    _admin: AdminUser,
    Query(q): Query<SearchQuery>,
) -> Json<Vec<String>> {
    Json(state.manifest.index().map(|i| i.search(&q.q, 20)).unwrap_or_default())
}
