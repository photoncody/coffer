use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use coffer_core::api::{PairPollRequest, PairPollResponse, PairStartRequest, PairStartResponse};
use serde::{Deserialize, Serialize};

use crate::auth::pairing::{PAIR_TIMEOUT, POLL_INTERVAL_SECS, PendingInfo};
use crate::auth::{CurrentUser, SessionUser};
use crate::error::{AppError, AppResult};
use crate::state::AppState;

pub async fn pair_start(
    State(state): State<AppState>,
    Json(req): Json<PairStartRequest>,
) -> AppResult<Json<PairStartResponse>> {
    let name: String = req.device_name.trim().chars().take(64).collect();
    if name.is_empty() {
        return Err(AppError::BadRequest("device name is required".into()));
    }
    let platform = req.platform.map(|p| p.chars().take(32).collect());
    let (device_code, user_code) =
        state.pairing.start(name, platform).map_err(|e| AppError::Unavailable(e.to_string()))?;
    let query: String = url::form_urlencoded::Serializer::new(String::new()).append_pair("code", &user_code).finish();
    Ok(Json(PairStartResponse {
        device_code,
        verification_url: format!("{}/pair?{query}", state.config.base()),
        user_code,
        interval_secs: POLL_INTERVAL_SECS,
        expires_in_secs: PAIR_TIMEOUT.as_secs(),
    }))
}

pub async fn pair_poll(
    State(state): State<AppState>,
    Json(req): Json<PairPollRequest>,
) -> AppResult<Json<PairPollResponse>> {
    Ok(Json(state.pairing.poll(&state.db, &req.device_code).await?))
}

pub async fn pair_lookup(
    State(state): State<AppState>,
    _user: SessionUser,
    Path(code): Path<String>,
) -> AppResult<Json<PendingInfo>> {
    state.pairing.lookup(&code).map(Json).ok_or(AppError::NotFound)
}

#[derive(Deserialize)]
pub struct Decision {
    approve: bool,
}

pub async fn pair_decide(
    State(state): State<AppState>,
    SessionUser(user): SessionUser,
    Path(code): Path<String>,
    Json(decision): Json<Decision>,
) -> AppResult<StatusCode> {
    if state.pairing.decide(&code, user.id, decision.approve) {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(AppError::NotFound)
    }
}

#[derive(Serialize, sqlx::FromRow)]
pub struct Device {
    id: i64,
    name: String,
    platform: Option<String>,
    created_at: i64,
    last_seen_at: Option<i64>,
    last_ip: Option<String>,
    #[sqlx(skip)]
    current: bool,
}

pub async fn list(State(state): State<AppState>, user: CurrentUser) -> AppResult<Json<Vec<Device>>> {
    let mut devices: Vec<Device> = sqlx::query_as(
        "SELECT id, name, platform, created_at, last_seen_at, last_ip FROM devices WHERE user_id = ? ORDER BY created_at DESC",
    )
    .bind(user.id)
    .fetch_all(&state.db)
    .await?;
    for d in &mut devices {
        d.current = Some(d.id) == user.device_id;
    }
    Ok(Json(devices))
}

pub async fn remove(State(state): State<AppState>, user: CurrentUser, Path(id): Path<i64>) -> AppResult<StatusCode> {
    let result = sqlx::query("DELETE FROM devices WHERE id = ? AND (user_id = ? OR ?)")
        .bind(id)
        .bind(user.id)
        .bind(user.is_admin)
        .execute(&state.db)
        .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::NotFound);
    }
    tracing::info!(user = %user.username, device_id = id, "device removed");
    Ok(StatusCode::NO_CONTENT)
}

/// Lets a client remove itself when the user disconnects it.
pub async fn remove_current(State(state): State<AppState>, user: CurrentUser) -> AppResult<StatusCode> {
    let device_id = user.device_id.ok_or_else(|| AppError::BadRequest("only a paired device can do this".into()))?;
    sqlx::query("DELETE FROM devices WHERE id = ?").bind(device_id).execute(&state.db).await?;
    tracing::info!(user = %user.username, device_id, "device disconnected itself");
    Ok(StatusCode::NO_CONTENT)
}
