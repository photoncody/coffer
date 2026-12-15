use std::sync::Arc;
use std::time::Duration;

use sqlx::SqlitePool;

use crate::auth::oidc::Oidc;
use crate::auth::pairing::Pairing;
use crate::auth::ratelimit::LoginLimiter;
use crate::config::Config;
use crate::library::Library;
use crate::metadata::Igdb;

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub db: SqlitePool,
    pub oidc: Option<Arc<Oidc>>,
    pub library: Arc<Library>,
    pub igdb: Option<Arc<Igdb>>,
    pub pairing: Arc<Pairing>,
    pub login_limiter: Arc<LoginLimiter>,
}

impl AppState {
    pub fn new(config: Config, db: SqlitePool) -> anyhow::Result<Self> {
        let oidc = match &config.oidc {
            Some(c) => Some(Arc::new(Oidc::new(c.clone(), &config.base())?)),
            None => None,
        };
        let igdb = match &config.igdb {
            Some(c) => Some(Arc::new(Igdb::new(c.clone(), &config.data_path)?)),
            None => None,
        };
        Ok(Self {
            library: Arc::new(Library::new(config.library_path.clone(), db.clone())),
            config: Arc::new(config),
            db,
            oidc,
            igdb,
            pairing: Arc::new(Pairing::default()),
            login_limiter: Arc::new(LoginLimiter::new(10, Duration::from_secs(15 * 60))),
        })
    }

    pub fn covers_dir(&self) -> std::path::PathBuf {
        self.config.data_path.join("covers")
    }

    /// Scans the library in the background, then fetches missing metadata.
    pub fn spawn_scan(&self) {
        let state = self.clone();
        tokio::spawn(async move {
            match state.library.scan().await {
                Ok(true) => state.spawn_metadata(),
                Ok(false) => tracing::debug!("scan already running"),
                Err(e) => tracing::error!(error = %format!("{e:#}"), "library scan failed"),
            }
        });
    }

    pub fn spawn_metadata(&self) {
        if let Some(igdb) = self.igdb.clone() {
            let db = self.db.clone();
            tokio::spawn(async move { igdb.match_pending(&db).await });
        }
    }
}
