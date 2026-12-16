//! The sync decisions around playing a game.
//!
//! Before the game starts:
//!
//! | Server changed since last sync | This PC changed | Result                  |
//! |--------------------------------|-----------------|-------------------------|
//! | no                             | either          | play                    |
//! | yes                            | no              | download, then play     |
//! | yes                            | yes             | conflict: ask the user  |
//!
//! After the game exits, changed saves are uploaded as a new version based
//! on the version this PC last had. If another device uploaded meanwhile,
//! the server answers with a conflict and the user is asked. Nothing is
//! ever lost: the server keeps older versions, and this PC's saves are
//! backed up locally before they are overwritten.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use coffer_core::api::{SaveConfig, SaveList, SaveSnapshot};
use coffer_core::saves::SaveEnvironment;
use serde::{Deserialize, Serialize};

use super::archive::{self, LocalSaves};
use super::scan::find_save_files;

/// Per installed game, kept with its install record.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncState {
    #[serde(default = "yes")]
    pub enabled: bool,
    /// The server version this PC's saves were last equal to.
    #[serde(default)]
    pub last_snapshot_id: Option<i64>,
    /// Fingerprint of this PC's saves at that moment.
    #[serde(default)]
    pub last_fingerprint: Option<String>,
    #[serde(default)]
    pub last_synced_at: Option<i64>,
    /// The user chose to keep this PC's saves over newer ones on the server;
    /// the next upload replaces them (they stay as an older version).
    #[serde(default)]
    pub force_next_upload: bool,
}

fn yes() -> bool {
    true
}

impl Default for SyncState {
    fn default() -> Self {
        Self {
            enabled: true,
            last_snapshot_id: None,
            last_fingerprint: None,
            last_synced_at: None,
            force_next_upload: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Before {
    /// The server knows no save locations for this game.
    NotConfigured,
    UpToDate,
    Restored(SaveSnapshot),
    Conflict(SaveSnapshot),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum After {
    NotConfigured,
    Unchanged,
    Uploaded(SaveSnapshot),
    Conflict(SaveSnapshot),
}

pub struct Sync<'a> {
    pub http: &'a reqwest::Client,
    pub server: &'a str,
    pub token: &'a str,
    pub game_id: i64,
    pub device_name: &'a str,
    pub env: SaveEnvironment,
    /// Scratch folder for archives on their way up or down.
    pub work_dir: PathBuf,
    /// Where this PC's saves are backed up before being overwritten.
    pub backups_dir: PathBuf,
}

impl Sync<'_> {
    fn url(&self, rest: &str) -> String {
        format!("{}/api/v1/games/{}/saves{rest}", self.server, self.game_id)
    }

    async fn get_json<T: serde::de::DeserializeOwned>(&self, url: String) -> Result<T> {
        let response = self.http.get(url).bearer_auth(self.token).send().await.context("cannot reach the server")?;
        if !response.status().is_success() {
            bail!("the server answered {}", response.status());
        }
        Ok(response.json().await?)
    }

    pub async fn config(&self) -> Result<SaveConfig> {
        self.get_json(self.url("/config")).await
    }

    pub async fn list(&self) -> Result<SaveList> {
        self.get_json(self.url("")).await
    }

    /// This PC's saves right now.
    pub async fn local(&self, config: &SaveConfig) -> Result<LocalSaves> {
        let (config, env) = (config.clone(), self.env.clone());
        tokio::task::spawn_blocking(move || archive::describe(&find_save_files(&config, &env), &env)).await?
    }

    /// Decides what to do before the game starts, and downloads the
    /// server's saves when only they changed.
    pub async fn before_play(&self, state: &mut SyncState) -> Result<Before> {
        let config = self.config().await?;
        if !config.enabled {
            return Ok(Before::NotConfigured);
        }
        if state.force_next_upload {
            // The user chose this PC's saves (or restored an older version)
            // over the server's; keep them until they have been uploaded.
            return Ok(Before::UpToDate);
        }
        let Some(head) = self.list().await?.head else {
            return Ok(Before::UpToDate); // Nothing on the server yet.
        };
        let local = self.local(&config).await?;
        if local.fingerprint.as_deref() == Some(head.fingerprint.as_str()) {
            mark_synced(state, &head);
            return Ok(Before::UpToDate);
        }
        let server_changed = state.last_snapshot_id != Some(head.id);
        let local_changed = local.fingerprint.is_some() && local.fingerprint != state.last_fingerprint;
        match (server_changed, local_changed) {
            (false, _) => Ok(Before::UpToDate),
            (true, false) => {
                self.restore(&head, &local, state).await?;
                Ok(Before::Restored(head))
            }
            (true, true) => Ok(Before::Conflict(head)),
        }
    }

    /// Replaces this PC's saves with a server version, backing them up first.
    pub async fn restore(&self, snapshot: &SaveSnapshot, local: &LocalSaves, state: &mut SyncState) -> Result<()> {
        tokio::fs::create_dir_all(&self.work_dir).await?;
        let file = self.work_dir.join(format!("download-{}-{}.zip", self.game_id, snapshot.id));
        let mut response = self
            .http
            .get(self.url(&format!("/{}", snapshot.id)))
            .bearer_auth(self.token)
            .send()
            .await
            .context("cannot reach the server")?;
        if !response.status().is_success() {
            bail!("downloading the saves failed: {}", response.status());
        }
        {
            use tokio::io::AsyncWriteExt;
            let mut out = tokio::fs::File::create(&file).await?;
            while let Some(chunk) = response.chunk().await? {
                out.write_all(&chunk).await?;
            }
            out.flush().await?;
        }

        let backups = self.backups_dir.clone();
        let game_id = self.game_id;
        let env = self.env.clone();
        let local = LocalSaves {
            entries: local.entries.clone(),
            paths: local.paths.clone(),
            fingerprint: local.fingerprint.clone(),
        };
        let archive_path = file.clone();
        let result = tokio::task::spawn_blocking(move || -> Result<()> {
            // Check the archive before touching anything on disk.
            let meta = archive::read_metadata(&archive_path)?;
            if meta.game_id != game_id {
                bail!("the server sent saves of another game");
            }
            std::fs::create_dir_all(&backups)?;
            archive::backup(&local, game_id, &backups, 10).context("backing up this PC's saves failed")?;
            archive::restore(&archive_path, &env)?;
            Ok(())
        })
        .await?;
        let _ = tokio::fs::remove_file(&file).await;
        result?;
        mark_synced(state, snapshot);
        state.force_next_upload = false;
        Ok(())
    }

    /// Uploads this PC's saves if they changed since the last sync.
    pub async fn upload(&self, state: &mut SyncState, force: bool) -> Result<After> {
        let config = self.config().await?;
        if !config.enabled {
            return Ok(After::NotConfigured);
        }
        let local = self.local(&config).await?;
        let Some(fingerprint) = local.fingerprint.clone() else {
            return Ok(After::Unchanged); // No saves yet; never delete the server's.
        };
        if Some(&fingerprint) == state.last_fingerprint.as_ref() && !force && !state.force_next_upload {
            return Ok(After::Unchanged);
        }
        tokio::fs::create_dir_all(&self.work_dir).await?;
        let file = self.work_dir.join(format!("upload-{}.zip", self.game_id));
        {
            let (file, game_id, device) = (file.clone(), self.game_id, self.device_name.to_string());
            let local = LocalSaves { entries: local.entries, paths: local.paths, fingerprint: local.fingerprint };
            tokio::task::spawn_blocking(move || archive::pack(&local, game_id, &device, &file)).await??;
        }
        let body = tokio::fs::read(&file).await?;
        let _ = tokio::fs::remove_file(&file).await;
        let mut query = Vec::new();
        if let Some(base) = state.last_snapshot_id {
            query.push(format!("base={base}"));
        }
        if force || state.force_next_upload {
            query.push("force=true".to_string());
        }
        let url = if query.is_empty() { self.url("") } else { self.url(&format!("?{}", query.join("&"))) };
        let response = self
            .http
            .post(url)
            .bearer_auth(self.token)
            .header(reqwest::header::CONTENT_TYPE, "application/zip")
            .body(body)
            .send()
            .await
            .context("cannot reach the server")?;
        match response.status().as_u16() {
            200 | 201 => {
                let snapshot: SaveSnapshot = response.json().await?;
                mark_synced(state, &snapshot);
                state.force_next_upload = false;
                Ok(After::Uploaded(snapshot))
            }
            409 => {
                #[derive(Deserialize)]
                struct Conflict {
                    head: SaveSnapshot,
                }
                let conflict: Conflict = response.json().await?;
                Ok(After::Conflict(conflict.head))
            }
            413 => bail!("the saves are larger than the server accepts (COFFER_SAVE_MAX_MB)"),
            status => {
                let text = response.text().await.unwrap_or_default();
                bail!("uploading the saves failed ({status}): {text}")
            }
        }
    }
}

fn mark_synced(state: &mut SyncState, snapshot: &SaveSnapshot) {
    state.last_snapshot_id = Some(snapshot.id);
    state.last_fingerprint = Some(snapshot.fingerprint.clone());
    state.last_synced_at = Some(crate::install::now());
}

/// `<backups>/<server host>/<game id>`
pub fn backups_dir(base: &Path, server: &str, game_id: i64) -> PathBuf {
    let host: String = server
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' })
        .collect();
    base.join(host).join(game_id.to_string())
}
