//! Request and response bodies of the HTTP API that the client also uses.

use serde::{Deserialize, Serialize};

use crate::filename::{ArchiveFormat, GameKind};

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
