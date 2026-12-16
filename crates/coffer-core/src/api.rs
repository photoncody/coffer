//! Request and response bodies of the HTTP API that the client also uses.

use serde::{Deserialize, Serialize};

use std::collections::BTreeMap;

use crate::filename::{ArchiveFormat, GameKind};
use crate::saves::FileRule;

/// Bumped when the API changes in a way older clients cannot handle.
pub const API_VERSION: u32 = 1;

/// `GET /api/v1/status`: public, tells a client what it is talking to.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerStatus {
    pub name: String,
    pub version: String,
    pub api_version: u32,
    pub oidc_enabled: bool,
    pub oidc_button_label: String,
    pub local_login_enabled: bool,
    pub metadata_enabled: bool,
}

/// `POST /api/v1/devices/pair/start`
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairStartRequest {
    pub device_name: String,
    #[serde(default)]
    pub platform: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairStartResponse {
    /// Secret the device keeps and polls with. Never shown to the user.
    pub device_code: String,
    /// Short code the user confirms in the web UI, formatted `XXXX-XXXX`.
    pub user_code: String,
    /// Page in the web UI where the user approves the device.
    pub verification_url: String,
    pub interval_secs: u64,
    pub expires_in_secs: u64,
}

/// `POST /api/v1/devices/pair/poll`
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairPollRequest {
    pub device_code: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum PairPollResponse {
    Pending,
    Approved { token: String, device_id: i64 },
    Denied,
    Expired,
}

/// One game in the library list.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GameSummary {
    pub id: i64,
    pub title: String,
    pub kind: GameKind,
    pub format: ArchiveFormat,
    pub version: Option<String>,
    pub release_year: Option<i32>,
    pub early_access: bool,
    pub size_bytes: i64,
    pub genres: Vec<String>,
    /// Changes whenever the cover changes; `None` when there is no cover.
    pub cover_version: Option<i64>,
    pub added_at: i64,
    pub present: bool,
}

/// `GET /api/v1/games/{id}`
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GameDetail {
    #[serde(flatten)]
    pub summary: GameSummary,
    pub file_name: String,
    pub no_cache: bool,
    pub description: Option<String>,
    pub developers: Vec<String>,
    pub publishers: Vec<String>,
    pub first_release_date: Option<i64>,
    pub igdb_id: Option<i64>,
    pub igdb_url: Option<String>,
    pub metadata_status: String,
    pub metadata_locked: bool,
}

/// Name of the JSON file inside every save archive.
pub const SAVE_METADATA_FILE: &str = "coffer-save.json";

/// Where a game keeps its saves, from `GET /api/v1/games/{id}/saves/config`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SaveConfig {
    /// False when no save locations are known for the game.
    pub enabled: bool,
    /// The Ludusavi manifest entry used, if any.
    pub manifest_name: Option<String>,
    /// True when an admin chose the entry (or added paths) by hand.
    pub customized: bool,
    /// What an admin set: `None` matches automatically, `Some("")` uses no
    /// manifest entry, otherwise the entry name.
    pub manifest_override: Option<String>,
    /// Extra path templates an admin added.
    pub custom_paths: Vec<String>,
    /// Path template -> rule, as in the Ludusavi manifest. Custom paths
    /// from an admin are included without conditions.
    pub files: BTreeMap<String, FileRule>,
}

/// One stored version of a user's saves for a game.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SaveSnapshot {
    pub id: i64,
    pub created_at: i64,
    pub device_id: Option<i64>,
    pub device_name: Option<String>,
    pub size_bytes: i64,
    pub file_count: i64,
    /// Hash of the save files (not of the archive): equal fingerprints mean
    /// equal saves.
    pub fingerprint: String,
    /// The version this one was based on.
    pub base_id: Option<i64>,
}

/// `GET /api/v1/games/{id}/saves`: newest first.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SaveList {
    pub head: Option<SaveSnapshot>,
    pub snapshots: Vec<SaveSnapshot>,
}

/// One file in a save archive.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SaveFileEntry {
    /// Portable path, e.g. `<winAppData>/Game/save1.dat`; also the entry's
    /// name in the archive.
    pub path: String,
    pub size: u64,
    pub sha256: String,
    /// Modification time, Unix seconds.
    pub modified: i64,
}

/// The `coffer-save.json` file inside a save archive.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SaveMetadata {
    pub game_id: i64,
    pub created_at: i64,
    pub device_name: String,
    pub fingerprint: String,
    pub files: Vec<SaveFileEntry>,
}

/// A fingerprint over files' paths, sizes and contents, independent of
/// their order: SHA-256 (hex) of the sorted entries.
pub fn save_fingerprint(files: &[SaveFileEntry]) -> String {
    use sha2::{Digest, Sha256};
    let mut lines: Vec<String> = files.iter().map(|f| format!("{}\t{}\t{}", f.path, f.size, f.sha256)).collect();
    lines.sort();
    let digest = Sha256::digest(lines.join("\n").as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, sha: &str) -> SaveFileEntry {
        SaveFileEntry { path: path.into(), size: 1, sha256: sha.into(), modified: 0 }
    }

    #[test]
    fn fingerprint_ignores_order_and_mtime() {
        let a = vec![entry("<base>/a", "1"), entry("<base>/b", "2")];
        let mut b = vec![entry("<base>/b", "2"), entry("<base>/a", "1")];
        b[0].modified = 99;
        assert_eq!(save_fingerprint(&a), save_fingerprint(&b));
        assert_eq!(save_fingerprint(&a).len(), 64);
        let c = vec![entry("<base>/a", "1"), entry("<base>/b", "3")];
        assert_ne!(save_fingerprint(&a), save_fingerprint(&c));
    }
}
