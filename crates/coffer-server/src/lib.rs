//! The Coffer server.

pub mod auth;
pub mod config;
pub mod db;
pub mod error;
pub mod library;
pub mod metadata;
pub mod nexus;
pub mod routes;
pub mod saves;
pub mod state;
pub mod util;

use std::net::SocketAddr;

use anyhow::{Context, Result};

use crate::config::Config;
use crate::state::AppState;

/// Starts the server and runs until SIGTERM or Ctrl+C.
pub async fn run(config: Config) -> Result<()> {
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        base_url = %config.base(),
        library = %config.library_path.display(),
        data = %config.data_path.display(),
        "starting Coffer"
    );
    match &config.oidc {
        Some(o) => {
            tracing::info!(issuer = %o.issuer, redirect_uri = %format!("{}/auth/oidc/callback", config.base()), "single sign-on enabled");
            if o.user_group.is_none() {
                tracing::warn!(
                    "COFFER_OIDC_USER_GROUP is not set: every account the identity provider accepts can sign in"
                );
            }
            if o.admin_group.is_none() {
                tracing::warn!("COFFER_OIDC_ADMIN_GROUP is not set: no single sign-on user will be an administrator");
            }
        }
        None => tracing::info!("single sign-on disabled; only the local admin can sign in"),
    }
    if config.igdb.is_none() {
        tracing::info!("IGDB credentials not set; games will have no metadata or covers");
    }

    let db = db::connect(&config.data_path).await?;
    auth::local::sync_local_admin(&db, config.local_admin.as_ref()).await?;
    let bind = config.bind;
    let scan_interval = config.scan_interval;
    let state = AppState::new(config, db)?;

    // Save locations: use the cached manifest at once, then check for a
    // newer one now and every day.
    {
        let manifest = state.manifest.clone();
        tokio::spawn(async move {
            if let Err(e) = manifest.load_cached().await {
                tracing::warn!(error = %format!("{e:#}"), "the cached Ludusavi manifest could not be read");
            }
            loop {
                if let Err(e) = manifest.refresh().await {
                    tracing::warn!(error = %format!("{e:#}"), "Ludusavi manifest refresh failed; save locations may be out of date");
                }
                tokio::time::sleep(std::time::Duration::from_secs(24 * 3600)).await;
            }
        });
    }

    // Scan at startup and then on the configured interval.
    {
        let state = state.clone();
        tokio::spawn(async move {
            loop {
                state.spawn_scan();
                match scan_interval {
                    Some(every) => tokio::time::sleep(every).await,
                    None => break,
                }
            }
        });
    }

    let app = routes::router(state);
    let listener = tokio::net::TcpListener::bind(bind).await.with_context(|| format!("cannot listen on {bind}"))?;
    tracing::info!(%bind, "listening");
    axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    tracing::info!("stopped");
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut s) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            s.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}
