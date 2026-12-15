//! Who is making a request.
//!
//! Browsers carry a session cookie; paired clients send
//! `Authorization: Bearer <device token>`. Both resolve to a [`CurrentUser`].

pub mod local;
pub mod oidc;
pub mod pairing;
pub mod ratelimit;

use std::net::SocketAddr;

use axum::extract::{ConnectInfo, FromRequestParts};
use axum::http::request::Parts;
use axum::http::{HeaderValue, Method, header};
use serde::Serialize;
use sqlx::SqlitePool;

use crate::error::{AppError, AppResult};
use crate::state::AppState;
use crate::util::{self, hash_token, now, random_token};

pub const SESSION_COOKIE: &str = "coffer_session";
/// Browsers must send this header on requests that change something. A page
/// on another site cannot set it without a CORS preflight, which Coffer never
/// allows, so it stops cross-site request forgery.
pub const CSRF_HEADER: &str = "x-coffer-csrf";

#[derive(Debug, Clone, Serialize)]
pub struct CurrentUser {
    pub id: i64,
    pub username: String,
    pub display_name: Option<String>,
    pub email: Option<String>,
    pub auth_source: String,
    pub is_admin: bool,
    pub library_access: String,
    #[serde(skip)]
    pub device_id: Option<i64>,
}

impl CurrentUser {
    pub fn sees_all_games(&self) -> bool {
        self.is_admin || self.library_access == "all"
    }
}

#[derive(sqlx::FromRow)]
struct UserRow {
    id: i64,
    username: String,
    display_name: Option<String>,
    email: Option<String>,
    auth_source: String,
    is_admin: bool,
    disabled: bool,
    library_access: String,
}

const USER_COLUMNS: &str = "u.id, u.username, u.display_name, u.email, u.auth_source, u.is_admin, \
                            u.disabled, u.library_access";

impl FromRequestParts<AppState> for CurrentUser {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> AppResult<Self> {
        if let Some(cached) = parts.extensions.get::<CurrentUser>() {
            return Ok(cached.clone());
        }
        let user = if let Some(token) = bearer_token(parts) {
            let ip = request_ip(parts, state);
            user_from_device_token(&state.db, &token, ip).await?
        } else if let Some(token) = util::cookie(&parts.headers, SESSION_COOKIE) {
            if !matches!(parts.method, Method::GET | Method::HEAD | Method::OPTIONS)
                && parts.headers.get(CSRF_HEADER).is_none()
            {
                return Err(AppError::Forbidden("missing CSRF header".into()));
            }
            user_from_session(&state.db, token).await?
        } else {
            return Err(AppError::Unauthorized);
        };
        parts.extensions.insert(user.clone());
        Ok(user)
    }
}

/// A signed-in administrator.
pub struct AdminUser(pub CurrentUser);

impl FromRequestParts<AppState> for AdminUser {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> AppResult<Self> {
        let user = CurrentUser::from_request_parts(parts, state).await?;
        if !user.is_admin {
            return Err(AppError::Forbidden("administrators only".into()));
        }
        Ok(AdminUser(user))
    }
}

/// A signed-in browser user (not a paired device).
pub struct SessionUser(pub CurrentUser);

impl FromRequestParts<AppState> for SessionUser {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> AppResult<Self> {
        let user = CurrentUser::from_request_parts(parts, state).await?;
        if user.device_id.is_some() {
            return Err(AppError::Forbidden("sign in from a browser to do this".into()));
        }
        Ok(SessionUser(user))
    }
}

fn bearer_token(parts: &Parts) -> Option<String> {
    let value = parts.headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let token = value.strip_prefix("Bearer ").or_else(|| value.strip_prefix("bearer "))?;
    Some(token.trim().to_string())
}

/// The client's address (see [`util::client_ip`]); unspecified when unknown.
pub struct ClientIp(pub std::net::IpAddr);

impl FromRequestParts<AppState> for ClientIp {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        Ok(ClientIp(request_ip(parts, state).unwrap_or(std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED))))
    }
}

pub fn request_ip(parts: &Parts, state: &AppState) -> Option<std::net::IpAddr> {
    let peer = parts.extensions.get::<ConnectInfo<SocketAddr>>()?.0.ip();
    Some(util::client_ip(peer, &parts.headers, &state.config.trusted_proxies))
}

fn into_user(row: UserRow, device_id: Option<i64>) -> AppResult<CurrentUser> {
    if row.disabled {
        return Err(AppError::Forbidden("this account is disabled".into()));
    }
    Ok(CurrentUser {
        id: row.id,
        username: row.username,
        display_name: row.display_name,
        email: row.email,
        auth_source: row.auth_source,
        is_admin: row.is_admin,
        library_access: row.library_access,
        device_id,
    })
}

async fn user_from_session(db: &SqlitePool, token: &str) -> AppResult<CurrentUser> {
    let row: Option<UserRow> = sqlx::query_as(&format!(
        "SELECT {USER_COLUMNS} FROM sessions s JOIN users u ON u.id = s.user_id \
         WHERE s.token_hash = ? AND s.expires_at > ?"
    ))
    .bind(hash_token(token))
    .bind(now())
    .fetch_optional(db)
    .await?;
    into_user(row.ok_or(AppError::Unauthorized)?, None)
}

async fn user_from_device_token(db: &SqlitePool, token: &str, ip: Option<std::net::IpAddr>) -> AppResult<CurrentUser> {
    #[derive(sqlx::FromRow)]
    struct Row {
        #[sqlx(flatten)]
        user: UserRow,
        device_id: i64,
        last_seen_at: Option<i64>,
    }
    let row: Option<Row> = sqlx::query_as(&format!(
        "SELECT {USER_COLUMNS}, d.id AS device_id, d.last_seen_at FROM devices d \
         JOIN users u ON u.id = d.user_id WHERE d.token_hash = ?"
    ))
    .bind(hash_token(token))
    .fetch_optional(db)
    .await?;
    let row = row.ok_or(AppError::Unauthorized)?;
    let t = now();
    if row.last_seen_at.is_none_or(|seen| t - seen > 60) {
        sqlx::query("UPDATE devices SET last_seen_at = ?, last_ip = ? WHERE id = ?")
            .bind(t)
            .bind(ip.map(|i| i.to_string()))
            .bind(row.device_id)
            .execute(db)
            .await?;
    }
    into_user(row.user, Some(row.device_id))
}

/// Creates a session and returns the `Set-Cookie` header for it.
pub async fn create_session(
    state: &AppState,
    user_id: i64,
    user_agent: Option<&str>,
    ip: Option<std::net::IpAddr>,
) -> AppResult<HeaderValue> {
    let token = random_token();
    let t = now();
    let max_age = state.config.session_days * 86_400;
    // Keep the table small: drop this user's expired sessions on each login.
    sqlx::query("DELETE FROM sessions WHERE expires_at <= ?").bind(t).execute(&state.db).await?;
    sqlx::query(
        "INSERT INTO sessions (token_hash, user_id, created_at, expires_at, user_agent, ip) \
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(hash_token(&token))
    .bind(user_id)
    .bind(t)
    .bind(t + max_age)
    .bind(user_agent.map(|ua| ua.chars().take(300).collect::<String>()))
    .bind(ip.map(|i| i.to_string()))
    .execute(&state.db)
    .await?;
    sqlx::query("UPDATE users SET last_login_at = ? WHERE id = ?").bind(t).bind(user_id).execute(&state.db).await?;
    Ok(session_cookie(state, &token, max_age))
}

pub fn session_cookie(state: &AppState, value: &str, max_age: i64) -> HeaderValue {
    let path = if state.config.base_path.is_empty() { "/" } else { &state.config.base_path };
    let secure = if state.config.secure_cookies() { "; Secure" } else { "" };
    HeaderValue::from_str(&format!(
        "{SESSION_COOKIE}={value}; Path={path}; Max-Age={max_age}; HttpOnly; SameSite=Lax{secure}"
    ))
    .expect("cookie header is ASCII")
}
