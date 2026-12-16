//! The games installed on this computer, kept in `installed.json` in the
//! app's config folder.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::install::detect::{InstallerKind, LaunchTarget};

/// Written into every install folder. Coffer only deletes folders that
/// carry it, so a wrong path in the records can never remove anything else.
pub const MARKER_FILE: &str = ".coffer-install.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledGame {
    pub game_id: i64,
    pub server_url: String,
    pub title: String,
    pub version: Option<String>,
    pub file_name: String,
    pub install_dir: PathBuf,
    /// `None` when no executable could be found; the user picks one.
    pub launch: Option<LaunchTarget>,
    /// The game's own uninstaller (relative to the install folder).
    pub uninstaller: Option<(String, InstallerKind)>,
    pub installed_at: i64,
    pub size_bytes: u64,
    #[serde(default)]
    pub last_played_at: Option<i64>,
    #[serde(default)]
    pub play_seconds: u64,
    #[serde(default)]
    pub save_sync: crate::saves::sync::SyncState,
    #[serde(default)]
    pub mods: Vec<crate::mods::InstalledMod>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct InstalledGames {
    /// Keyed by `<server url>#<game id>`.
    games: BTreeMap<String, InstalledGame>,
}

fn key(server: &str, game_id: i64) -> String {
    format!("{server}#{game_id}")
}

impl InstalledGames {
    pub fn load(path: &Path) -> Self {
        std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(&tmp, path).context("cannot save the list of installed games")
    }

    pub fn get(&self, server: &str, game_id: i64) -> Option<&InstalledGame> {
        self.games.get(&key(server, game_id))
    }

    pub fn get_mut(&mut self, server: &str, game_id: i64) -> Option<&mut InstalledGame> {
        self.games.get_mut(&key(server, game_id))
    }

    pub fn insert(&mut self, game: InstalledGame) {
        self.games.insert(key(&game.server_url, game.game_id), game);
    }

    pub fn remove(&mut self, server: &str, game_id: i64) -> Option<InstalledGame> {
        self.games.remove(&key(server, game_id))
    }

    /// Installed games from one server.
    pub fn for_server<'a>(&'a self, server: &'a str) -> impl Iterator<Item = &'a InstalledGame> {
        self.games.values().filter(move |g| g.server_url == server)
    }

    /// Install folders in use, from any server.
    pub fn uses_dir(&self, dir: &Path) -> bool {
        self.games.values().any(|g| g.install_dir == dir)
    }
}

/// Turns a game title into a folder name Windows accepts.
pub fn folder_name(title: &str) -> String {
    let cleaned: String =
        title.chars().map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { ' ' } else { c }).collect();
    let mut name = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    while name.ends_with('.') || name.ends_with(' ') {
        name.pop();
    }
    let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
    const RESERVED: &[&str] = &[
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1",
        "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    if name.is_empty() || RESERVED.contains(&stem.as_str()) {
        name = format!("Game {name}").trim().to_string();
    }
    name.chars().take(100).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_names() {
        assert_eq!(folder_name("Baldur's Gate: Enhanced Edition"), "Baldur's Gate Enhanced Edition");
        assert_eq!(folder_name("What?  Why... "), "What Why");
        assert_eq!(folder_name("CON"), "Game CON");
        assert_eq!(folder_name("con.txt"), "Game con.txt");
        assert_eq!(folder_name("///"), "Game");
    }

    #[test]
    fn records_per_server() {
        let mut games = InstalledGames::default();
        let game = |server: &str, id| InstalledGame {
            game_id: id,
            server_url: server.into(),
            title: "T".into(),
            version: None,
            file_name: "t.zip".into(),
            install_dir: format!("D:/Games/{server}{id}").into(),
            launch: None,
            uninstaller: None,
            installed_at: 0,
            size_bytes: 0,
            last_played_at: None,
            play_seconds: 0,
            save_sync: Default::default(),
            mods: Vec::new(),
        };
        games.insert(game("https://a", 1));
        games.insert(game("https://b", 1));
        assert_eq!(games.for_server("https://a").count(), 1);
        assert!(games.get("https://b", 1).is_some());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("installed.json");
        games.save(&path).unwrap();
        assert_eq!(InstalledGames::load(&path).for_server("https://b").count(), 1);
    }
}
