use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use coffer_core::api::{API_VERSION, ServerStatus};
use serde::Deserialize;

use crate::auth::oidc::{LOGIN_COOKIE, LoginError, sanitize_return_to};
use crate::auth::{self, CSRF_HEADER, ClientIp, CurrentUser, SESSION_COOKIE};
use crate::error::{AppError, AppResult};
use crate::state::AppState;
use crate::util::{self, hash_token};

pub async fn status(State(state): State<AppState>) -> Json<ServerStatus> {
    Json(ServerStatus {
        name: "Coffer".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        api_version: API_VERSION,
        oidc_enabled: state.oidc.is_some(),
        oidc_button_label: state.config.oidc.as_ref().map(|o| o.button_label.clone()).unwrap_or_default(),
        local_login_enabled: state.config.local_admin.is_some(),
        metadata_enabled: state.igdb.is_some(),
        nexus_enabled: state.nexus.is_some(),
    })
}

pub async fn me(user: CurrentUser) -> Json<CurrentUser> {
    Json(user)
}

#[derive(Deserialize)]
pub struct LoginForm {
    username: String,
    password: String,
}

pub async fn local_login(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    Json(form): Json<LoginForm>,
) -> AppResult<Response> {
    if state.config.local_admin.is_none() {
        return Err(AppError::Forbidden("local login is disabled".into()));
    }
    if headers.get(CSRF_HEADER).is_none() {
        return Err(AppError::Forbidden("missing CSRF header".into()));
    }
    if state.login_limiter.is_blocked(ip) {
        return Err(AppError::TooManyRequests);
    }
    let Some(user_id) = auth::local::authenticate(&state.db, form.username.trim(), &form.password).await? else {
        state.login_limiter.record_failure(ip);
        tracing::warn!(%ip, username = %form.username, "failed local login");
        return Err(AppError::BadRequest("wrong username or password".into()));
    };
    state.login_limiter.reset(ip);
    let ua = headers.get(header::USER_AGENT).and_then(|v| v.to_str().ok());
    let cookie = auth::create_session(&state, user_id, ua, Some(ip)).await?;
    tracing::info!(%ip, username = %form.username, "local admin signed in");
    Ok(([(header::SET_COOKIE, cookie)], StatusCode::NO_CONTENT).into_response())
}

pub async fn logout(State(state): State<AppState>, headers: HeaderMap) -> AppResult<Response> {
    if let Some(token) = util::cookie(&headers, SESSION_COOKIE) {
        sqlx::query("DELETE FROM sessions WHERE token_hash = ?").bind(hash_token(token)).execute(&state.db).await?;
    }
    let cookie = auth::session_cookie(&state, "", 0);
    Ok(([(header::SET_COOKIE, cookie)], StatusCode::NO_CONTENT).into_response())
}

#[derive(Deserialize)]
pub struct OidcLoginQuery {
    return_to: Option<String>,
}

pub async fn oidc_login(State(state): State<AppState>, Query(q): Query<OidcLoginQuery>) -> Response {
    let Some(oidc) = &state.oidc else {
        return login_error_redirect(&state, "Single sign-on is not configured.");
    };
    match oidc.begin(sanitize_return_to(q.return_to.as_deref())).await {
        Ok((url, binding)) => {
            ([(header::SET_COOKIE, login_cookie(&state, &binding, 600))], Redirect::to(&url)).into_response()
        }
        Err(e) => {
            tracing::error!(error = %format!("{e:#}"), "cannot start single sign-on");
            login_error_redirect(
                &state,
                "The identity provider could not be reached. Try again, or use the local admin login.",
            )
        }
    }
}

#[derive(Deserialize)]
pub struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
}

pub async fn oidc_callback(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    Query(q): Query<CallbackQuery>,
) -> Response {
    let mut response = finish_oidc(&state, ip, &headers, q).await;
    // The login cookie is single-use whatever the outcome.
    response.headers_mut().append(header::SET_COOKIE, login_cookie(&state, "", 0));
    response
}

/// The `Set-Cookie` header for [`LOGIN_COOKIE`]; `max_age` 0 deletes it.
fn login_cookie(state: &AppState, value: &str, max_age: i64) -> HeaderValue {
    let secure = if state.config.secure_cookies() { "; Secure" } else { "" };
    HeaderValue::from_str(&format!(
        "{LOGIN_COOKIE}={value}; Path={}/auth/oidc; Max-Age={max_age}; HttpOnly; SameSite=Lax{secure}",
        state.config.base_path
    ))
    .expect("cookie header is ASCII")
}

async fn finish_oidc(state: &AppState, ip: std::net::IpAddr, headers: &HeaderMap, q: CallbackQuery) -> Response {
    let Some(oidc) = state.oidc.clone() else {
        return login_error_redirect(state, "Single sign-on is not configured.");
    };
    if let Some(error) = q.error {
        let detail = q.error_description.unwrap_or(error);
        return login_error_redirect(state, &format!("The identity provider refused the sign-in: {detail}"));
    }
    let (Some(code), Some(login_state)) = (q.code, q.state) else {
        return login_error_redirect(state, "The sign-in response was incomplete.");
    };

    let result = async {
        let binding = util::cookie(headers, LOGIN_COOKIE);
        let (identity, return_to) = oidc.complete(&code, &login_state, binding).await?;
        let is_admin = oidc.roles(&identity).inspect_err(|_| {
            tracing::warn!(username = %identity.username, groups = ?identity.groups, "sign-in refused: not in an allowed group");
        })?;
        let user_id = oidc.upsert_user(&state.db, &identity, is_admin).await?;
        Ok::<_, LoginError>((user_id, identity.username, return_to))
    }
    .await;

    match result {
        Ok((user_id, username, return_to)) => {
            let ua = headers.get(header::USER_AGENT).and_then(|v| v.to_str().ok());
            match auth::create_session(state, user_id, ua, Some(ip)).await {
                Ok(cookie) => {
                    tracing::info!(%ip, %username, "signed in with single sign-on");
                    let target = format!("{}{}", state.config.base_path, return_to);
                    ([(header::SET_COOKIE, cookie)], Redirect::to(&target)).into_response()
                }
                Err(_) => login_error_redirect(state, "Could not create a session."),
            }
        }
        Err(LoginError::Other(e)) => {
            tracing::error!(error = %format!("{e:#}"), "single sign-on failed");
            login_error_redirect(state, "Single sign-on failed. Check the server log for details.")
        }
        Err(e) => login_error_redirect(state, &e.to_string()),
    }
}

fn login_error_redirect(state: &AppState, message: &str) -> Response {
    let query: String = url::form_urlencoded::Serializer::new(String::new()).append_pair("error", message).finish();
    Redirect::to(&format!("{}/login?{query}", state.config.base_path)).into_response()
}
