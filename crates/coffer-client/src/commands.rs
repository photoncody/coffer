//! Commands the bundled UI calls with `invoke`.

use std::path::PathBuf;
use std::time::Duration;

use coffer_core::api::{
    API_VERSION, PairPollRequest, PairPollResponse, PairStartRequest, PairStartResponse, ServerStatus,
};
use serde::Serialize;
use serde_json::Value;
use tauri::http::{Response, StatusCode, header};
use tauri::{AppHandle, Manager, Runtime, State, UriSchemeContext, UriSchemeResponder};
use tokio::sync::Mutex;

use crate::config::ClientConfig;
use crate::secrets::SecretStore;

pub struct ClientState {
    pub(crate) http: reqwest::Client,
    pub(crate) config_path: PathBuf,
    secrets: SecretStore,
    pub(crate) inner: Mutex<Inner>,
    pub(crate) games: crate::games::GamesState,
}

pub(crate) struct Inner {
    pub(crate) config: ClientConfig,
    token: Option<String>,
    pending: Option<PendingPair>,
}

struct PendingPair {
    server_url: String,
    device_code: String,
    device_name: String,
}

type CommandResult<T> = Result<T, String>;

impl ClientState {
    pub fn load<R: Runtime>(app: &AppHandle<R>) -> anyhow::Result<Self> {
        let dir = app.path().app_config_dir()?;
        let config_path = dir.join("client.json");
        let config = ClientConfig::load(&config_path);
        let secrets = SecretStore::new(dir.clone());
        let token = config.server_url.as_deref().and_then(|s| secrets.load(s));
        let default_install_dir = app.path().home_dir()?.join("Games");
        Ok(Self {
            games: crate::games::GamesState::new(
                dir.join("installed.json"),
                default_install_dir,
                app.path().app_data_dir()?,
            ),
            http: reqwest::Client::builder()
                .user_agent(concat!("Coffer-Client/", env!("CARGO_PKG_VERSION")))
                .connect_timeout(Duration::from_secs(10))
                .build()?,
            config_path,
            secrets,
            inner: Mutex::new(Inner { config, token, pending: None }),
        })
    }

    /// The server URL and token, when connected.
    pub(crate) async fn connection(&self) -> Option<(String, String)> {
        let inner = self.inner.lock().await;
        Some((inner.config.server_url.clone()?, inner.token.clone()?))
    }
}

fn default_device_name() -> String {
    std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).unwrap_or_else(|_| "My computer".into())
}

/// Accepts `coffer.example.com`, `https://coffer.example.com/` and the like.
fn normalize_server_url(input: &str) -> CommandResult<String> {
    let mut text = input.trim().to_string();
    if text.is_empty() {
        return Err("Enter the address of your Coffer server.".into());
    }
    if !text.contains("://") {
        text = format!("https://{text}");
    }
    let url = url::Url::parse(&text).map_err(|_| format!("“{input}” is not a valid address."))?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err("The address must start with http:// or https://.".into());
    }
    Ok(url.as_str().trim_end_matches('/').to_string())
}

/// Accepts `candidate` only if it is a web address on the same server
/// (scheme, host and port) as `server`.
fn check_verification_url(server: &str, candidate: &str) -> CommandResult<url::Url> {
    let server = url::Url::parse(server).map_err(|e| e.to_string())?;
    let url = url::Url::parse(candidate).map_err(|_| "The server sent an invalid pairing address.".to_string())?;
    if !matches!(url.scheme(), "http" | "https") || url.origin() != server.origin() {
        return Err("The server sent a pairing address on another site, so it was not opened.".into());
    }
    Ok(url)
}

#[derive(Serialize)]
pub struct ClientInfo {
    server_url: Option<String>,
    connected: bool,
    device_name: String,
    version: &'static str,
}

#[tauri::command]
pub async fn client_info(state: State<'_, ClientState>) -> CommandResult<ClientInfo> {
    let inner = state.inner.lock().await;
    Ok(ClientInfo {
        server_url: inner.config.server_url.clone(),
        connected: inner.config.server_url.is_some() && inner.token.is_some(),
        device_name: inner.config.device_name.clone().unwrap_or_else(default_device_name),
        version: env!("CARGO_PKG_VERSION"),
    })
}

/// What the UI gets back from `pair_start`; the device code stays here.
#[derive(Serialize)]
pub struct PairStarted {
    user_code: String,
    verification_url: String,
    interval_secs: u64,
    expires_in_secs: u64,
}

#[tauri::command]
pub async fn pair_start(
    state: State<'_, ClientState>,
    server_url: String,
    device_name: String,
) -> CommandResult<PairStarted> {
    let server = normalize_server_url(&server_url)?;
    let device_name = device_name.trim().to_string();
    if device_name.is_empty() {
        return Err("Enter a name for this computer.".into());
    }

    let status: ServerStatus = state
        .http
        .get(format!("{server}/api/v1/status"))
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| format!("Cannot reach {server}: {e}"))?
        .error_for_status()
        .map_err(|_| format!("{server} does not look like a Coffer server."))?
        .json()
        .await
        .map_err(|_| format!("{server} does not look like a Coffer server."))?;
    if status.api_version != API_VERSION {
        return Err(format!(
            "The server runs Coffer {} (API {}), this client needs API {API_VERSION}. Update the older one.",
            status.version, status.api_version
        ));
    }

    let started: PairStartResponse = state
        .http
        .post(format!("{server}/api/v1/devices/pair/start"))
        .json(&PairStartRequest { device_name: device_name.clone(), platform: Some(std::env::consts::OS.into()) })
        .send()
        .await
        .map_err(|e| format!("Cannot reach {server}: {e}"))?
        .error_for_status()
        .map_err(|e| format!("The server refused to start pairing: {e}"))?
        .json()
        .await
        .map_err(|e| format!("Unexpected answer from the server: {e}"))?;

    // The address comes from the server; only ever open a web page on that
    // same server (never a file, UNC path or other URI handler).
    let verification_url = check_verification_url(&server, &started.verification_url)?;
    let _ = open::that_detached(verification_url.as_str());
    state.inner.lock().await.pending =
        Some(PendingPair { server_url: server, device_code: started.device_code, device_name });
    Ok(PairStarted {
        user_code: started.user_code,
        verification_url: verification_url.to_string(),
        interval_secs: started.interval_secs,
        expires_in_secs: started.expires_in_secs,
    })
}

/// Returns `pending`, `approved`, `denied` or `expired`.
#[tauri::command]
pub async fn pair_poll(state: State<'_, ClientState>) -> CommandResult<String> {
    let (server, device_code) = {
        let inner = state.inner.lock().await;
        let p = inner.pending.as_ref().ok_or("No connection attempt is in progress.")?;
        (p.server_url.clone(), p.device_code.clone())
    };
    let answer: PairPollResponse = state
        .http
        .post(format!("{server}/api/v1/devices/pair/poll"))
        .json(&PairPollRequest { device_code })
        .send()
        .await
        .map_err(|e| format!("Cannot reach {server}: {e}"))?
        .error_for_status()
        .map_err(|e| format!("The server refused: {e}"))?
        .json()
        .await
        .map_err(|e| format!("Unexpected answer from the server: {e}"))?;

    let mut inner = state.inner.lock().await;
    match answer {
        PairPollResponse::Pending => Ok("pending".into()),
        PairPollResponse::Denied | PairPollResponse::Expired => {
            inner.pending = None;
            Ok(if matches!(answer, PairPollResponse::Denied) { "denied" } else { "expired" }.into())
        }
        PairPollResponse::Approved { token, device_id } => {
            let pending = inner.pending.take().ok_or("No connection attempt is in progress.")?;
            state
                .secrets
                .store(&pending.server_url, &token)
                .map_err(|e| format!("Cannot save the device token: {e}"))?;
            if let Some(old) = inner.config.server_url.as_deref().filter(|old| *old != pending.server_url) {
                state.secrets.delete(old);
            }
            inner.config.server_url = Some(pending.server_url);
            inner.config.device_name = Some(pending.device_name);
            inner.config.device_id = Some(device_id);
            inner.config.save(&state.config_path).map_err(|e| format!("Cannot save settings: {e}"))?;
            inner.token = Some(token);
            Ok("approved".into())
        }
    }
}

#[derive(Serialize)]
pub struct ApiResponse {
    status: u16,
    body: Value,
}

/// Forwards an API call from the UI, adding the device token.
#[tauri::command]
pub async fn api_request(
    state: State<'_, ClientState>,
    method: String,
    path: String,
    body: Option<Value>,
) -> CommandResult<ApiResponse> {
    if !path.starts_with('/') || path.contains("://") || path.contains("..") {
        return Err("invalid API path".into());
    }
    let method = match method.to_ascii_uppercase().as_str() {
        "GET" => reqwest::Method::GET,
        "POST" => reqwest::Method::POST,
        "PUT" => reqwest::Method::PUT,
        "PATCH" => reqwest::Method::PATCH,
        "DELETE" => reqwest::Method::DELETE,
        other => return Err(format!("unsupported method {other}")),
    };
    let (server, token) = state.connection().await.ok_or("This computer is not connected to a server.")?;
    let mut request = state.http.request(method, format!("{server}/api/v1{path}")).bearer_auth(token);
    if let Some(body) = body {
        request = request.json(&body);
    }
    let response =
        request.timeout(Duration::from_secs(60)).send().await.map_err(|e| format!("Cannot reach {server}: {e}"))?;
    let status = response.status().as_u16();
    let text = response.text().await.map_err(|e| e.to_string())?;
    let body = if text.is_empty() { Value::Null } else { serde_json::from_str(&text).unwrap_or(Value::String(text)) };
    Ok(ApiResponse { status, body })
}

/// Abandons a connection attempt that has not been approved yet.
#[tauri::command]
pub async fn pair_cancel(state: State<'_, ClientState>) -> CommandResult<()> {
    state.inner.lock().await.pending = None;
    Ok(())
}

/// Forgets the device token. The server address is kept for reconnecting.
#[tauri::command]
pub async fn disconnect(state: State<'_, ClientState>) -> CommandResult<()> {
    let mut inner = state.inner.lock().await;
    if let Some(server) = inner.config.server_url.clone() {
        state.secrets.delete(&server);
    }
    inner.token = None;
    inner.pending = None;
    inner.config.device_id = None;
    inner.config.save(&state.config_path).map_err(|e| e.to_string())?;
    state.games.clear_inactive_jobs();
    Ok(())
}

/// Opens a page of the connected (or connecting) server in the browser.
#[tauri::command]
pub async fn open_url(state: State<'_, ClientState>, url: String) -> CommandResult<()> {
    let server = {
        let inner = state.inner.lock().await;
        inner.pending.as_ref().map(|p| p.server_url.clone()).or_else(|| inner.config.server_url.clone())
    }
    .ok_or("This computer is not connected to a server.")?;
    let url = check_verification_url(&server, &url)?;
    open::that_detached(url.as_str()).map_err(|e| e.to_string())
}

/// Asks the user to confirm something, with a native Windows dialog.
/// (`window.confirm` in the page does not wait for an answer in Tauri.)
#[tauri::command]
pub async fn confirm_dialog<R: Runtime>(
    app: AppHandle<R>,
    message: String,
    confirm_label: String,
) -> CommandResult<bool> {
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
    tauri::async_runtime::spawn_blocking(move || {
        app.dialog()
            .message(message)
            .title("Coffer")
            .kind(MessageDialogKind::Warning)
            .buttons(MessageDialogButtons::OkCancelCustom(confirm_label, "Cancel".to_string()))
            .blocking_show()
    })
    .await
    .map_err(|e| e.to_string())
}

/// Serves `cofferimg://localhost/cover/<id>` (shown to the page as
/// `http://cofferimg.localhost/...` on Windows): game covers fetched with
/// the device token, which an `<img>` tag could not send itself.
pub fn image_protocol<R: Runtime>(
    ctx: UriSchemeContext<'_, R>,
    request: tauri::http::Request<Vec<u8>>,
    responder: UriSchemeResponder,
) {
    let app = ctx.app_handle().clone();
    let path = request.uri().path().replace("%2F", "/").replace("%2f", "/");
    tauri::async_runtime::spawn(async move {
        let state = app.state::<ClientState>();
        let response = match fetch_cover(&state, &path).await {
            Ok((content_type, bytes)) => Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, content_type)
                .header(header::CACHE_CONTROL, "max-age=2592000")
                .body(bytes),
            Err(status) => Response::builder().status(status).body(Vec::new()),
        };
        responder.respond(response.unwrap_or_else(|_| Response::new(Vec::new())));
    });
}

pub(crate) async fn fetch_cover(state: &ClientState, path: &str) -> Result<(String, Vec<u8>), StatusCode> {
    let id: i64 = path
        .trim_start_matches('/')
        .strip_prefix("cover/")
        .and_then(|rest| rest.split(['/', '?']).next())
        .and_then(|id| id.parse().ok())
        .ok_or(StatusCode::NOT_FOUND)?;
    let (server, token) = state.connection().await.ok_or(StatusCode::UNAUTHORIZED)?;
    let response = state
        .http
        .get(format!("{server}/api/v1/games/{id}/cover"))
        .bearer_auth(token)
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|_| StatusCode::BAD_GATEWAY)?;
    if !response.status().is_success() {
        return Err(StatusCode::from_u16(response.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY));
    }
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("image/jpeg")
        .to_string();
    let bytes = response.bytes().await.map_err(|_| StatusCode::BAD_GATEWAY)?;
    Ok((content_type, bytes.to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_urls() {
        assert_eq!(normalize_server_url("coffer.example.com").unwrap(), "https://coffer.example.com");
        assert_eq!(normalize_server_url(" http://10.0.0.5:8080/ ").unwrap(), "http://10.0.0.5:8080");
        assert_eq!(normalize_server_url("https://example.com/coffer/").unwrap(), "https://example.com/coffer");
        assert!(normalize_server_url("").is_err());
        assert!(normalize_server_url("ftp://example.com").is_err());
    }

    #[test]
    fn verification_url_must_be_on_the_server() {
        let server = "https://coffer.example.com";
        assert!(check_verification_url(server, "https://coffer.example.com/pair?code=AB").is_ok());
        assert!(check_verification_url("https://example.com/coffer", "https://example.com/coffer/pair").is_ok());
        assert!(check_verification_url(server, "https://evil.example.com/pair").is_err());
        assert!(check_verification_url(server, "http://coffer.example.com/pair").is_err());
        assert!(check_verification_url(server, "https://coffer.example.com:8443/pair").is_err());
        assert!(check_verification_url(server, "file:///C:/Windows/System32/calc.exe").is_err());
        assert!(check_verification_url(server, "\\\\host\\share\\x.exe").is_err());
        assert!(check_verification_url(server, "ms-settings:").is_err());
    }
}
