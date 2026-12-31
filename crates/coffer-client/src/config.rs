use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

/// Settings kept in `client.json` in the app's config folder
/// (`%APPDATA%\io.github.photoncody.coffer` on Windows). Secrets are not
/// stored here; see [`crate::secrets`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ClientConfig {
    pub server_url: Option<String>,
    pub device_name: Option<String>,
    pub device_id: Option<i64>,
    /// Folder games are installed into; `None` means `~/Games`.
    #[serde(default)]
    pub install_dir: Option<std::path::PathBuf>,
    /// Install new versions of Coffer without asking.
    #[serde(default)]
    pub auto_update: bool,
    /// The version of Coffer the user chose to install later.
    #[serde(default)]
    pub postponed_update: Option<String>,
    /// Keep verified game archives after a successful install.
    #[serde(default)]
    pub keep_archives: bool,
}

impl ClientConfig {
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    /// Applies `change` once it is saved. If saving fails, nothing changes,
    /// so a later save doesn't write it after all.
    pub fn change(&mut self, path: &Path, change: impl FnOnce(&mut Self)) -> Result<()> {
        let mut next = self.clone();
        change(&mut next);
        next.save(path)?;
        *self = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_that_cannot_be_saved_is_not_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("client.json");
        let mut config = ClientConfig::default();
        config.change(&path, |c| c.auto_update = true).unwrap();
        assert!(config.auto_update && ClientConfig::load(&path).auto_update);

        // The file can't be written.
        let blocked = dir.path().join("blocked.json");
        std::fs::create_dir_all(blocked.join("in the way")).unwrap();
        config.change(&blocked, |c| c.auto_update = false).unwrap_err();
        assert!(config.auto_update);
    }
}
