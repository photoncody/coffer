//! Serves the web UI, which is built into the binary.

use std::sync::OnceLock;

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use rust_embed::RustEmbed;

use crate::error::AppError;
use crate::state::AppState;

#[derive(RustEmbed)]
#[folder = "../../web/dist/"]
struct WebAssets;

const NOT_BUILT: &str = "<!doctype html><title>Coffer</title><p>The web UI was not built into this binary. \
Run <code>npm ci &amp;&amp; npm run build</code> in <code>web/</code> and rebuild the server.</p>";

pub async fn serve(State(state): State<AppState>, uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    if path.starts_with("api/") || path == "api" {
        return AppError::NotFound.into_response();
    }
    if !path.is_empty()
        && let Some(file) = WebAssets::get(path)
    {
        let mime = mime_guess::from_path(path).first_or_octet_stream();
        let cache = if path.starts_with("assets/") {
            "public, max-age=31536000, immutable" // Vite puts a content hash in these names.
        } else {
            "no-cache"
        };
        return (
            [
                (header::CONTENT_TYPE, HeaderValue::from_str(mime.as_ref()).unwrap()),
                (header::CACHE_CONTROL, HeaderValue::from_static(cache)),
            ],
            Body::from(file.data.into_owned()),
        )
            .into_response();
    }
    // A missing asset is a 404; any other path is a page of the single-page app.
    if path.starts_with("assets/") {
        return StatusCode::NOT_FOUND.into_response();
    }
    index(&state)
}

fn index(state: &AppState) -> Response {
    static INDEX: OnceLock<Option<String>> = OnceLock::new();
    let html = INDEX.get_or_init(|| {
        WebAssets::get("index.html").map(|f| {
            // The UI is built with relative asset paths; <base> makes them
            // and the app's links work under any sub-path.
            let base = format!("<head><base href=\"{}/\">", html_escape(&state.config.base_path));
            String::from_utf8_lossy(&f.data).replacen("<head>", &base, 1)
        })
    });
    let body = html.clone().unwrap_or_else(|| NOT_BUILT.to_string());
    (
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8")),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-cache")),
        ],
        body,
    )
        .into_response()
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;").replace('>', "&gt;")
}
