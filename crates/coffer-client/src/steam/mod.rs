//! Coffer's games as Steam shortcuts ("non-Steam games"), so they get Steam
//! Input, the overlay and a place in Big Picture.
//!
//! A shortcut starts Coffer itself with `--steam-launch "<server>#<game id>"`;
//! Coffer then syncs the saves, starts the game and waits for it (see
//! `steamcmd`). Steam keeps its shortcuts per account in
//! `userdata/<account id>/config/shortcuts.vdf` and rewrites that file when it
//! exits, so it is only changed while Steam is closed.
//!
//! Coffer only ever changes shortcuts it created: those whose launch options
//! start with [`LAUNCH_FLAG`] followed by a game key.

pub mod vdf;

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use self::vdf::{Map, Value, string};

/// The command-line flag that starts a game from a Steam shortcut.
pub const LAUNCH_FLAG: &str = "--steam-launch";

/// Steam IDs of individual accounts are this plus the 32-bit account id.
const STEAM_ID64_BASE: u64 = 76_561_197_960_265_728;

/// A Steam account that has signed in on this PC.
#[derive(Debug, Clone, PartialEq)]
pub struct Account {
    pub id: u32,
    pub name: Option<String>,
}

/// One Coffer game as Steam should list it.
#[derive(Debug, Clone)]
pub struct ShortcutSpec {
    /// `<server url>#<game id>`, the same key as `installed.json` uses.
    pub key: String,
    pub name: String,
    /// The Coffer program the shortcut starts.
    pub coffer_exe: PathBuf,
    /// The game's own program, for the icon Steam shows.
    pub icon: Option<PathBuf>,
}

/// The game key a command line asks to start, if it came from a shortcut.
pub fn launch_key(args: impl IntoIterator<Item = String>) -> Option<String> {
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        if arg == LAUNCH_FLAG {
            return args.next();
        }
        if let Some(value) = arg.strip_prefix(LAUNCH_FLAG).and_then(|rest| rest.strip_prefix('=')) {
            return Some(value.to_string());
        }
    }
    None
}

/// Splits a game key into its server and game id.
pub fn split_key(key: &str) -> Option<(&str, i64)> {
    let (server, id) = key.rsplit_once('#')?;
    Some((server, id.parse().ok()?))
}

fn launch_options(key: &str) -> String {
    format!("{LAUNCH_FLAG} \"{key}\"")
}

/// The game key of a shortcut Coffer created, from its launch options:
/// `--steam-launch "<key>"` or `--steam-launch=<key>`, maybe followed by
/// launch options the user added in Steam.
fn key_of(entry: &Map) -> Option<String> {
    key_in(&entry.str("LaunchOptions")?).map(str::to_string)
}

fn key_in(options: &str) -> Option<&str> {
    let rest = options.trim_start().strip_prefix(LAUNCH_FLAG)?;
    let rest = match rest.strip_prefix('=') {
        Some(value) => value,
        None if rest.starts_with(char::is_whitespace) => rest.trim_start(),
        None => return None,
    };
    let key = match rest.strip_prefix('"') {
        Some(quoted) => quoted.split_once('"')?.0,
        None => rest.split_whitespace().next()?,
    };
    // Only a real game key: anything else isn't Coffer's.
    split_key(key)?;
    Some(key)
}

fn quoted(path: &Path) -> String {
    format!("\"{}\"", path.display())
}

/// The id Steam gives a shortcut, the same way Steam and other tools
/// compute it, so artwork named after it is found.
pub fn shortcut_app_id(quoted_exe: &str, name: &str) -> u32 {
    crc32(format!("{quoted_exe}{name}").as_bytes()) | 0x8000_0000
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

/// A Steam installation.
pub struct Steam {
    root: PathBuf,
}

impl Steam {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Accounts with a folder in `userdata`, the most recently signed-in
    /// first.
    pub fn accounts(&self) -> Vec<Account> {
        let mut ids: Vec<u32> = std::fs::read_dir(self.root.join("userdata"))
            .map(|dir| {
                dir.filter_map(|e| e.ok())
                    .filter(|e| e.path().is_dir())
                    .filter_map(|e| e.file_name().to_str()?.parse().ok())
                    .filter(|&id: &u32| id != 0)
                    .collect()
            })
            .unwrap_or_default();
        ids.sort_unstable();
        let users = self.login_users();
        let mut accounts: Vec<(Account, bool, u64)> = ids
            .into_iter()
            .map(|id| {
                let user = users.iter().find(|u| u.0 == id);
                let account = Account { id, name: user.and_then(|u| u.1.clone()) };
                (account, user.is_some_and(|u| u.2), user.map_or(0, |u| u.3))
            })
            .collect();
        accounts.sort_by(|a, b| b.1.cmp(&a.1).then(b.2.cmp(&a.2)));
        accounts.into_iter().map(|(a, ..)| a).collect()
    }

    /// The account new shortcuts are added to: the one that signed in last.
    pub fn current_account(&self) -> Option<Account> {
        self.accounts().into_iter().next()
    }

    /// (account id, display name, most recent, timestamp) from
    /// `config/loginusers.vdf`.
    fn login_users(&self) -> Vec<(u32, Option<String>, bool, u64)> {
        let Ok(text) = std::fs::read_to_string(self.root.join("config").join("loginusers.vdf")) else {
            return Vec::new();
        };
        let Ok(root) = vdf::parse_text(&text) else { return Vec::new() };
        let Some(users) = root.get("users") else { return Vec::new() };
        users
            .entries()
            .iter()
            .filter_map(|(steam_id, user)| {
                let id = steam_id.parse::<u64>().ok()?.checked_sub(STEAM_ID64_BASE)?;
                let field = |k: &str| user.get(k).and_then(|v| v.as_str()).map(str::to_string);
                let name = field("PersonaName").or_else(|| field("AccountName")).filter(|n| !n.is_empty());
                let recent = field("MostRecent").as_deref() == Some("1");
                let time = field("Timestamp").and_then(|t| t.parse().ok()).unwrap_or(0);
                Some((u32::try_from(id).ok()?, name, recent, time))
            })
            .collect()
    }

    fn config_dir(&self, account: u32) -> PathBuf {
        self.root.join("userdata").join(account.to_string()).join("config")
    }

    pub fn shortcuts(&self, account: u32) -> Result<Shortcuts> {
        Shortcuts::load(self.config_dir(account))
    }
}

/// One account's `shortcuts.vdf`, and its `grid` folder for artwork.
pub struct Shortcuts {
    config_dir: PathBuf,
    root: Map,
    changed: bool,
}

impl Shortcuts {
    fn path(&self) -> PathBuf {
        self.config_dir.join("shortcuts.vdf")
    }

    fn load(config_dir: PathBuf) -> Result<Self> {
        let path = config_dir.join("shortcuts.vdf");
        let root = match std::fs::read(&path) {
            Ok(data) => vdf::parse_binary(&data).with_context(|| format!("cannot read {}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Map::default(),
            Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
        };
        let mut shortcuts = Self { config_dir, root, changed: false };
        if shortcuts.root.map("shortcuts").is_none() {
            shortcuts.root.set("shortcuts", Value::Map(Map::default()));
        }
        Ok(shortcuts)
    }

    fn list(&self) -> &Map {
        self.root.map("shortcuts").expect("created on load")
    }

    fn list_mut(&mut self) -> &mut Map {
        self.root.map_mut("shortcuts").expect("created on load")
    }

    fn entries(&self) -> impl Iterator<Item = &Map> {
        self.list().0.iter().filter_map(|(_, v)| match v {
            Value::Map(m) => Some(m),
            _ => None,
        })
    }

    /// Keys of the Coffer games in this account's shortcuts.
    pub fn coffer_keys(&self) -> HashSet<String> {
        self.entries().filter_map(key_of).collect()
    }

    pub fn contains(&self, key: &str) -> bool {
        self.entries().any(|e| key_of(e).as_deref() == Some(key))
    }

    fn position(&self, key: &str) -> Option<usize> {
        self.list().0.iter().position(|(_, v)| matches!(v, Value::Map(m) if key_of(m).as_deref() == Some(key)))
    }

    /// Adds the game, or brings an existing shortcut for it up to date.
    /// Returns the shortcut's app id, which names its artwork.
    pub fn upsert(&mut self, spec: &ShortcutSpec) -> u32 {
        let exe = quoted(&spec.coffer_exe);
        let start_dir = spec.coffer_exe.parent().map(quoted).unwrap_or_default();
        let icon = spec.icon.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
        if let Some(index) = self.position(&spec.key) {
            let Value::Map(entry) = &mut self.list_mut().0[index].1 else { unreachable!("position finds maps") };
            let before = entry.clone();
            // Keep the id Steam already knows, so its artwork stays put.
            let app_id = match entry.int("appid") {
                Some(id) => id as u32,
                None => {
                    let id = shortcut_app_id(&exe, &spec.name);
                    entry.set("appid", Value::Int32(id as i32));
                    id
                }
            };
            entry.set("AppName", string(&spec.name));
            entry.set("Exe", string(&exe));
            entry.set("StartDir", string(&start_dir));
            if !icon.is_empty() {
                entry.set("icon", string(&icon));
            }
            self.changed |= *entry != before;
            return app_id;
        }
        let app_id = shortcut_app_id(&exe, &spec.name);
        let mut tags = Map::default();
        tags.set("0", string("Coffer"));
        let entry = Map(vec![
            (b"appid".to_vec(), Value::Int32(app_id as i32)),
            (b"AppName".to_vec(), string(&spec.name)),
            (b"Exe".to_vec(), string(&exe)),
            (b"StartDir".to_vec(), string(&start_dir)),
            (b"icon".to_vec(), string(&icon)),
            (b"ShortcutPath".to_vec(), string("")),
            (b"LaunchOptions".to_vec(), string(&launch_options(&spec.key))),
            (b"IsHidden".to_vec(), Value::Int32(0)),
            (b"AllowDesktopConfig".to_vec(), Value::Int32(1)),
            (b"AllowOverlay".to_vec(), Value::Int32(1)),
            (b"OpenVR".to_vec(), Value::Int32(0)),
            (b"Devkit".to_vec(), Value::Int32(0)),
            (b"DevkitGameID".to_vec(), string("")),
            (b"DevkitOverrideAppID".to_vec(), Value::Int32(0)),
            (b"LastPlayTime".to_vec(), Value::Int32(0)),
            (b"FlatpakAppID".to_vec(), string("")),
            (b"tags".to_vec(), Value::Map(tags)),
        ]);
        let list = self.list_mut();
        list.0.push((Vec::new(), Value::Map(entry)));
        renumber(list);
        self.changed = true;
        app_id
    }

    /// Removes the game's shortcut and the artwork Coffer gave it.
    pub fn remove(&mut self, key: &str) -> bool {
        let Some(index) = self.position(key) else { return false };
        let list = self.list_mut();
        let (_, removed) = list.0.remove(index);
        renumber(list);
        if let Value::Map(entry) = removed
            && let Some(id) = entry.int("appid")
        {
            for ext in ["jpg", "png"] {
                let _ = std::fs::remove_file(self.grid_dir().join(format!("{}p.{ext}", id as u32)));
            }
        }
        self.changed = true;
        true
    }

    /// Removes shortcuts of games that are no longer installed, and points
    /// the rest at the Coffer program in use now (it may have moved).
    pub fn repair(&mut self, installed: &HashSet<String>, coffer_exe: &Path) {
        let exe = quoted(coffer_exe);
        let start_dir = coffer_exe.parent().map(quoted).unwrap_or_default();
        for key in self.coffer_keys() {
            if !installed.contains(&key) {
                self.remove(&key);
                continue;
            }
            let index = self.position(&key).expect("key came from this list");
            let Value::Map(entry) = &mut self.list_mut().0[index].1 else { unreachable!("position finds maps") };
            if entry.str("Exe").as_deref() != Some(exe.as_str()) || entry.str("StartDir").as_deref() != Some(&start_dir)
            {
                entry.set("Exe", string(&exe));
                entry.set("StartDir", string(&start_dir));
                self.changed = true;
            }
        }
    }

    fn grid_dir(&self) -> PathBuf {
        self.config_dir.join("grid")
    }

    /// Saves the portrait image Steam shows in its library.
    pub fn set_cover(&self, app_id: u32, bytes: &[u8], png: bool) -> Result<()> {
        let dir = self.grid_dir();
        std::fs::create_dir_all(&dir)?;
        let (ext, other) = if png { ("png", "jpg") } else { ("jpg", "png") };
        let _ = std::fs::remove_file(dir.join(format!("{app_id}p.{other}")));
        std::fs::write(dir.join(format!("{app_id}p.{ext}")), bytes)?;
        Ok(())
    }

    /// Writes the file if anything changed. The first time Coffer changes
    /// it, the original is kept next to it as `shortcuts.vdf.coffer-backup`.
    pub fn save(&mut self) -> Result<bool> {
        if !self.changed {
            return Ok(false);
        }
        let path = self.path();
        std::fs::create_dir_all(&self.config_dir)?;
        let backup = self.config_dir.join("shortcuts.vdf.coffer-backup");
        if path.exists() && !backup.exists() {
            std::fs::copy(&path, &backup).context("cannot back up Steam's shortcuts")?;
        }
        let tmp = self.config_dir.join(format!("shortcuts.vdf.coffer-{}.tmp", std::process::id()));
        std::fs::write(&tmp, vdf::write_binary(&self.root))?;
        std::fs::rename(&tmp, &path).with_context(|| format!("cannot write {}", path.display()))?;
        self.changed = false;
        Ok(true)
    }
}

/// Shortcuts are keyed "0", "1", … in order, with no gaps.
fn renumber(list: &mut Map) {
    for (i, (key, _)) in list.0.iter_mut().enumerate() {
        *key = i.to_string().into_bytes();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_in_launch_options() {
        let key = Some("https://c.example#7");
        assert_eq!(key_in(&launch_options("https://c.example#7")), key);
        assert_eq!(key_in("--steam-launch \"https://c.example#7\" -dx11"), key);
        assert_eq!(key_in("  --steam-launch=https://c.example#7 -dx11"), key);
        assert_eq!(key_in("--steam-launch=\"https://c.example#7\""), key);
        // Not Coffer's.
        assert_eq!(key_in("--steam-launcher https://c.example#7"), None);
        assert_eq!(key_in("--steam-launch"), None);
        assert_eq!(key_in("--steam-launch \"https://c.example\""), None);
        assert_eq!(key_in("--steam-launch somethingelse"), None);
        assert_eq!(key_in("-fullscreen --steam-launch \"s#1\""), None);
    }

    fn spec(key: &str, exe: &str) -> ShortcutSpec {
        ShortcutSpec {
            key: key.into(),
            name: "Some Game".into(),
            coffer_exe: PathBuf::from(exe),
            icon: Some(PathBuf::from("/games/some/game.exe")),
        }
    }

    fn steam_with_account() -> (tempfile::TempDir, Steam) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("userdata/22202/config")).unwrap();
        std::fs::create_dir_all(dir.path().join("userdata/1001/config")).unwrap();
        std::fs::create_dir_all(dir.path().join("userdata/0")).unwrap();
        std::fs::create_dir_all(dir.path().join("config")).unwrap();
        std::fs::write(
            dir.path().join("config/loginusers.vdf"),
            "\"users\"\n{\n\t\"76561197960287930\"\n\t{\n\t\t\"AccountName\"\t\t\"gabe\"\n\t\t\"PersonaName\"\t\t\"Gabe\"\n\t\t\
             \"MostRecent\"\t\t\"1\"\n\t\t\"Timestamp\"\t\t\"5\"\n\t}\n\t\"76561197960266729\"\n\t{\n\t\t\
             \"AccountName\"\t\t\"other\"\n\t\t\"MostRecent\"\t\t\"0\"\n\t\t\"Timestamp\"\t\t\"9\"\n\t}\n}\n",
        )
        .unwrap();
        let steam = Steam::new(dir.path());
        (dir, steam)
    }

    #[test]
    fn app_ids_match_steam() {
        // Standard CRC-32 check value, then the shortcut id formula.
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        let id = shortcut_app_id("\"C:\\Games\\game.exe\"", "Some Game");
        assert!(id & 0x8000_0000 != 0);
        assert_eq!(id, crc32(b"\"C:\\Games\\game.exe\"Some Game") | 0x8000_0000);
    }

    #[test]
    fn launch_arguments() {
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(launch_key(args(&["coffer.exe"])), None);
        assert_eq!(
            launch_key(args(&["coffer.exe", "--steam-launch", "https://c.example#7"])).as_deref(),
            Some("https://c.example#7")
        );
        assert_eq!(launch_key(args(&["coffer.exe", "--steam-launch=https://c#7"])).as_deref(), Some("https://c#7"));
        assert_eq!(split_key("https://c.example/sub#12"), Some(("https://c.example/sub", 12)));
        assert_eq!(split_key("https://c.example"), None);
    }

    #[test]
    fn accounts_most_recent_first() {
        let (_dir, steam) = steam_with_account();
        let accounts = steam.accounts();
        assert_eq!(accounts.iter().map(|a| a.id).collect::<Vec<_>>(), vec![22202, 1001]);
        assert_eq!(accounts[0].name.as_deref(), Some("Gabe"));
        assert_eq!(accounts[1].name.as_deref(), Some("other"));
        assert_eq!(Steam::new("/nonexistent").current_account(), None);
    }

    #[test]
    fn add_update_remove() {
        let (dir, steam) = steam_with_account();
        let config = dir.path().join("userdata/22202/config");
        // Someone else's shortcut, which must survive untouched.
        let mut theirs = Map::default();
        theirs.set("appid", Value::Int32(42));
        theirs.set("AppName", string("Emulator"));
        theirs.set("LaunchOptions", string("-fullscreen"));
        theirs.set("Mystery", Value::UInt64(7));
        let mut list = Map::default();
        list.set("0", Value::Map(theirs.clone()));
        let mut root = Map::default();
        root.set("shortcuts", Value::Map(list));
        let original = vdf::write_binary(&root);
        std::fs::write(config.join("shortcuts.vdf"), &original).unwrap();

        let mut shortcuts = steam.shortcuts(22202).unwrap();
        let key = "https://c.example#7";
        let id = shortcuts.upsert(&spec(key, "/apps/Coffer.exe"));
        shortcuts.set_cover(id, b"jpeg", false).unwrap();
        assert!(shortcuts.save().unwrap());
        assert_eq!(std::fs::read(config.join("shortcuts.vdf.coffer-backup")).unwrap(), original);
        assert!(config.join(format!("grid/{id}p.jpg")).is_file());

        // Reopened from disk: same id on update, nothing to save when unchanged.
        let mut shortcuts = steam.shortcuts(22202).unwrap();
        assert!(shortcuts.contains(key));
        assert_eq!(shortcuts.coffer_keys().len(), 1);
        assert_eq!(shortcuts.upsert(&spec(key, "/apps/Coffer.exe")), id);
        assert!(!shortcuts.save().unwrap());
        let entry = shortcuts.list().map("1").unwrap();
        assert_eq!(entry.str("Exe").as_deref(), Some("\"/apps/Coffer.exe\""));
        assert_eq!(entry.str("StartDir").as_deref(), Some("\"/apps\""));
        assert_eq!(entry.str("LaunchOptions").as_deref(), Some("--steam-launch \"https://c.example#7\""));

        // Coffer moved: repaired, keeping the id.
        let installed: HashSet<String> = [key.to_string()].into();
        shortcuts.repair(&installed, Path::new("/elsewhere/Coffer.exe"));
        assert!(shortcuts.save().unwrap());
        let shortcuts = steam.shortcuts(22202).unwrap();
        let entry = shortcuts.list().map("1").unwrap();
        assert_eq!(entry.str("Exe").as_deref(), Some("\"/elsewhere/Coffer.exe\""));
        assert_eq!(entry.int("appid"), Some(id as i32));

        // Uninstalled: removed with its artwork; the other shortcut stays.
        let mut shortcuts = steam.shortcuts(22202).unwrap();
        shortcuts.repair(&HashSet::new(), Path::new("/elsewhere/Coffer.exe"));
        assert!(shortcuts.save().unwrap());
        assert!(!config.join(format!("grid/{id}p.jpg")).exists());
        assert_eq!(std::fs::read(config.join("shortcuts.vdf")).unwrap(), original);
    }

    #[test]
    fn new_file_and_removal_renumbers() {
        let (dir, steam) = steam_with_account();
        let mut shortcuts = steam.shortcuts(1001).unwrap();
        shortcuts.upsert(&spec("s#1", "/c.exe"));
        shortcuts.upsert(&spec("s#2", "/c.exe"));
        shortcuts.upsert(&spec("s#3", "/c.exe"));
        assert!(shortcuts.remove("s#2"));
        assert!(!shortcuts.remove("s#2"));
        shortcuts.save().unwrap();
        assert!(!dir.path().join("userdata/1001/config/shortcuts.vdf.coffer-backup").exists());
        let shortcuts = steam.shortcuts(1001).unwrap();
        let keys: Vec<_> = shortcuts.list().0.iter().map(|(k, _)| String::from_utf8_lossy(k).into_owned()).collect();
        assert_eq!(keys, ["0", "1"]);
        assert_eq!(key_of(shortcuts.list().map("1").unwrap()).as_deref(), Some("s#3"));
    }
}
