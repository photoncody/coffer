use std::sync::Arc;
use std::time::Duration;

use sqlx::SqlitePool;

use crate::auth::oidc::Oidc;
use crate::auth::pairing::Pairing;
use crate::auth::ratelimit::LoginLimiter;
use crate::config::Config;
use crate::library::Library;
use crate::metadata::Igdb;
use crate::nexus::{Imports, Nexus};
use crate::saves::manifest::Manifest;
use crate::saves::store::SaveStore;

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub db: SqlitePool,
    pub oidc: Option<Arc<Oidc>>,
    pub library: Arc<Library>,
    pub igdb: Option<Arc<Igdb>>,
    pub nexus: Option<Arc<Nexus>>,
    pub mod_imports: Arc<Imports>,
    pub pairing: Arc<Pairing>,
    pub login_limiter: Arc<LoginLimiter>,
    pub manifest: Arc<Manifest>,
    pub saves: Arc<SaveStore>,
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
        let nexus = match &config.nexus {
            Some(c) => Some(Arc::new(Nexus::new(c.clone())?)),
            None => None,
        };
        let manifest = Arc::new(Manifest::new(config.manifest_url.clone(), &config.data_path)?);
        let saves = Arc::new(SaveStore::new(&config.data_path)?);
        Ok(Self {
            manifest,
            saves,
            library: Arc::new(Library::new(config.library_path.clone(), db.clone())),
            config: Arc::new(config),
            db,
            oidc,
            igdb,
            nexus,
            mod_imports: Arc::default(),
            pairing: Arc::new(Pairing::default()),
            login_limiter: Arc::new(LoginLimiter::new(10, Duration::from_secs(15 * 60))),
        })
    }

    pub fn covers_dir(&self) -> std::path::PathBuf {
        self.config.data_path.join("covers")
    }

    /// Scans the library in the background, then fetches missing metadata and checksums.
    pub fn spawn_scan(&self) {
        let state = self.clone();
        tokio::spawn(async move {
            match state.library.scan().await {
                Ok(true) => {
                    state.spawn_metadata();
                    state.spawn_hashing();
                }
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

    pub fn spawn_hashing(&self) {
        let library = self.library.clone();
        tokio::spawn(async move { library.hash_pending().await });
    }
}
