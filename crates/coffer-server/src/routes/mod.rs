mod admin;
mod auth;
mod devices;
mod docs;
mod games;
mod mods;
mod saves;
mod ui;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::http::{HeaderName, HeaderValue, header};
use axum::response::Redirect;
use axum::routing::{get, patch, post};
use tower_http::set_header::SetResponseHeaderLayer;
use tower_http::trace::TraceLayer;

use crate::error::AppError;
use crate::state::AppState;

const CSP: &str = "default-src 'self'; img-src 'self' data: https://images.igdb.com; style-src 'self' 'unsafe-inline'; \
                   script-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'self'; frame-ancestors 'self'";

pub fn router(state: AppState) -> Router {
    let api = Router::new()
        .route("/status", get(auth::status))
        .route("/me", get(auth::me))
        .route("/auth/login", post(auth::local_login))
        .route("/auth/logout", post(auth::logout))
        .route("/games", get(games::list))
        .route("/games/{id}", get(games::detail))
        .route("/games/{id}/cover", get(games::cover))
        .route("/games/{id}/sha256", get(games::sha256))
        .route("/games/{id}/download", get(games::download))
        .route("/games/{id}/launch", axum::routing::put(games::set_my_launch).delete(games::reset_my_launch))
        .route("/games/{id}/saves/config", get(saves::config))
        .route("/games/{id}/saves", get(saves::list).post(saves::upload).layer(DefaultBodyLimit::disable()))
        .route("/games/{id}/saves/{snapshot}", get(saves::download).delete(saves::delete))
        .route("/games/{id}/mods", get(mods::list))
        .route("/games/{id}/mods/{mod_id}/download", get(mods::download))
        .route("/devices", get(devices::list))
        .route("/devices/current", axum::routing::delete(devices::remove_current))
        .route("/devices/{id}", axum::routing::delete(devices::remove))
        .route("/devices/pair/start", post(devices::pair_start))
        .route("/devices/pair/poll", post(devices::pair_poll))
        .route("/devices/pair/code/{code}", get(devices::pair_lookup).post(devices::pair_decide))
        .route("/docs", get(docs::list))
        .route("/docs/{slug}", get(docs::page))
        .route("/admin/users", get(admin::users))
        .route("/admin/users/{id}", patch(admin::update_user).delete(admin::delete_user))
        .route("/admin/users/{id}/games", get(admin::user_games).put(admin::set_user_games))
        .route("/admin/library", get(admin::library))
        .route("/admin/library/scan", post(admin::scan))
        .route("/admin/metadata/retry", post(admin::retry_metadata))
        .route("/admin/metadata/search", get(admin::igdb_search))
        .route("/admin/games/{id}/metadata", post(admin::set_metadata))
        .route("/admin/games/{id}/saves", axum::routing::put(saves::admin_set))
        .route("/admin/games/{id}/install-options", axum::routing::put(games::set_install_options))
        .route("/admin/games/{id}/mod-settings", axum::routing::put(games::set_mod_settings))
        .route("/admin/games/{id}/mod-lookup", post(mods::nexus_lookup))
        .route("/admin/games/{id}/mod-imports", get(mods::imports))
        .route("/admin/games/{id}/mods", post(mods::create))
        .route("/admin/games/{id}/mods/{mod_id}", axum::routing::put(mods::update).delete(mods::delete))
        .route(
            "/admin/games/{id}/mods/{mod_id}/file",
            axum::routing::put(mods::upload).layer(DefaultBodyLimit::disable()),
        )
        .route("/admin/games/{id}/mods/{mod_id}/nexus", post(mods::nexus_import))
        .route("/admin/saves/manifest", get(saves::manifest_status))
        .route("/admin/saves/manifest/refresh", post(saves::manifest_refresh))
        .route("/admin/saves/manifest/search", get(saves::manifest_search))
        .fallback(|| async { AppError::NotFound });

    let app = Router::new()
        .nest("/api/v1", api)
        .route("/auth/oidc/login", get(auth::oidc_login))
        .route("/auth/oidc/callback", get(auth::oidc_callback))
        .route("/healthz", get(|| async { "ok" }))
        .fallback(ui::serve);

    let base_path = state.config.base_path.clone();
    let app = if base_path.is_empty() {
        app
    } else {
        let target = format!("{base_path}/");
        Router::new()
            .nest(&base_path, app)
            .route("/", get(move || async move { Redirect::to(&target) }))
            .route("/healthz", get(|| async { "ok" }))
    };

    app.layer(header_layer(header::X_CONTENT_TYPE_OPTIONS, "nosniff"))
        .layer(header_layer(header::REFERRER_POLICY, "same-origin"))
        .layer(header_layer(header::X_FRAME_OPTIONS, "SAMEORIGIN"))
        .layer(header_layer(header::CONTENT_SECURITY_POLICY, CSP))
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

fn header_layer(name: HeaderName, value: &'static str) -> SetResponseHeaderLayer<HeaderValue> {
    SetResponseHeaderLayer::if_not_present(name, HeaderValue::from_static(value))
}
