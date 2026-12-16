//! The games installed on this computer, kept in `installed.json` in the
//! app's config folder.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct InstalledGames {
    /// Keyed by `<server url>#<game id>`.
    games: BTreeMap<String, InstalledGame>,
}

/// The key a game is stored under; Steam shortcuts carry it too.
pub fn key(server: &str, game_id: i64) -> String {
    format!("{server}#{game_id}")
}

impl InstalledGames {
    pub fn load(path: &Path) -> Self {
        Self::try_load(path).ok().flatten().unwrap_or_default()
    }

    /// `Ok(None)` when there is no file yet; `Err` when it can't be read.
    pub fn try_load(path: &Path) -> Result<Option<Self>> {
        match std::fs::read(path) {
            Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes).context("installed.json is damaged")?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Keys of every installed game, from any server.
    pub fn keys(&self) -> impl Iterator<Item = &String> {
        self.games.keys()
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

/// `installed.json`, shared by every Coffer process on this PC: the window,
/// and the ones Steam starts to play a game. Each change is made under a
/// file lock on the newest copy on disk, so one process never undoes
/// another's, and reads pick up changes made elsewhere.
pub struct InstalledStore {
    path: PathBuf,
    cache: Mutex<InstalledGames>,
}

impl InstalledStore {
    pub fn open(path: PathBuf) -> Self {
        let games = InstalledGames::load(&path);
        Self { path, cache: Mutex::new(games) }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Reads the newest copy; a missing or damaged file leaves the last
    /// good copy in place. (The file is small, and modification times are
    /// too coarse to tell two quick writes apart.)
    fn refresh(&self, cache: &mut InstalledGames) {
        if let Ok(Some(games)) = InstalledGames::try_load(&self.path) {
            *cache = games;
        }
    }

    pub async fn read<T>(&self, f: impl FnOnce(&InstalledGames) -> T) -> T {
        let mut cache = self.cache.lock().await;
        self.refresh(&mut cache);
        f(&cache)
    }

    pub async fn get(&self, server: &str, game_id: i64) -> Option<InstalledGame> {
        self.read(|games| games.get(server, game_id).cloned()).await
    }

    /// Changes the records and saves them.
    pub async fn update<T>(&self, f: impl FnOnce(&mut InstalledGames) -> T) -> Result<T> {
        let mut cache = self.cache.lock().await;
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let lock = std::fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.path.with_extension("json.lock"))
            .context("cannot open installed.json.lock")?;
        lock.lock().context("cannot lock installed.json")?;
        // A damaged file is replaced by what this process knows.
        self.refresh(&mut cache);
        let out = f(&mut cache);
        cache.save(&self.path)?;
        Ok(out)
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

    fn game(server: &str, id: i64) -> InstalledGame {
        InstalledGame {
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
        }
    }

    #[test]
    fn records_per_server() {
        let mut games = InstalledGames::default();
        games.insert(game("https://a", 1));
        games.insert(game("https://b", 1));
        assert_eq!(games.for_server("https://a").count(), 1);
        assert!(games.get("https://b", 1).is_some());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("installed.json");
        games.save(&path).unwrap();
        assert_eq!(InstalledGames::load(&path).for_server("https://b").count(), 1);
    }

    #[tokio::test]
    async fn processes_share_the_records() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("installed.json");
        // Two Coffer processes: the window and one started from Steam.
        let window = InstalledStore::open(path.clone());
        let steam = InstalledStore::open(path.clone());
        window.update(|g| g.insert(game("s", 1))).await.unwrap();
        steam
            .update(|g| {
                g.get_mut("s", 1).unwrap().play_seconds = 60;
                g.insert(game("s", 2));
            })
            .await
            .unwrap();
        window.update(|g| g.get_mut("s", 2).unwrap().play_seconds = 5).await.unwrap();
        assert_eq!(window.get("s", 1).await.unwrap().play_seconds, 60);
        assert_eq!(steam.get("s", 2).await.unwrap().play_seconds, 5);
        assert_eq!(InstalledGames::load(&path).for_server("s").count(), 2);

        // A damaged file doesn't wipe the records.
        std::fs::write(&path, b"{oops").unwrap();
        assert!(InstalledGames::try_load(&path).is_err());
        assert!(window.get("s", 1).await.is_some());
        window.update(|_| ()).await.unwrap();
        assert_eq!(InstalledGames::load(&path).for_server("s").count(), 2);
    }
}
