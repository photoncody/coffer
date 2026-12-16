//! Where games keep their saves.
//!
//! Save locations come from the [Ludusavi manifest], which is generated from
//! PCGamingWiki. The client downloads the manifest at run time (its data is
//! licensed CC BY-NC-SA, so it is not bundled with Coffer) and uses
//! [`resolve_file_rules`] to turn a game's entries into concrete glob
//! patterns for the machine it runs on.
//!
//! This module only models the parts of the manifest Coffer uses. The
//! format is documented at
//! <https://github.com/mtkennerly/ludusavi-manifest/blob/master/docs/schema.yaml>.
//!
//! [Ludusavi manifest]: https://github.com/mtkennerly/ludusavi-manifest

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Os {
    Windows,
    Linux,
    Mac,
    Dos,
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Store {
    Gog,
    Steam,
    Epic,
    Uplay,
    Origin,
    Microsoft,
    Ea,
    Lutris,
    Heroic,
    Prime,
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tag {
    Save,
    Config,
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Condition {
    #[serde(default)]
    pub os: Option<Os>,
    #[serde(default)]
    pub store: Option<Store>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRule {
    #[serde(default)]
    pub tags: Vec<Tag>,
    #[serde(default)]
    pub when: Vec<Condition>,
}

/// One game's manifest entry (only the fields Coffer reads).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManifestGame {
    /// Path template -> rule.
    #[serde(default)]
    pub files: BTreeMap<String, FileRule>,
    /// Registry key -> rule (Windows only; used in a later release).
    #[serde(default)]
    pub registry: BTreeMap<String, FileRule>,
    /// Folder names the game is commonly installed under.
    #[serde(default)]
    pub install_dir: BTreeMap<String, serde_json::Value>,
    /// Set when this entry is only another name for a different entry.
    #[serde(default)]
    pub alias: Option<String>,
}

impl FileRule {
    /// Coffer syncs saves, not settings: a rule tagged only `config`
    /// usually holds machine-specific options such as the resolution.
    pub fn is_save(&self) -> bool {
        self.tags.is_empty() || self.tags.contains(&Tag::Save)
    }
}

/// The folders placeholders expand to on one machine, for one installed game.
#[derive(Debug, Clone)]
pub struct SaveEnvironment {
    pub os: Os,
    /// Stores this copy of the game counts as. Coffer installs are usually GOG.
    pub stores: Vec<Store>,
    /// `<root>`: the library folder the game is installed in.
    pub root: String,
    /// `<game>`: the game's folder name inside `<root>`.
    pub game_dir: String,
    /// `<home>`
    pub home: String,
    /// `<osUserName>`
    pub user_name: String,
    /// `<winAppData>`, e.g. `C:/Users/me/AppData/Roaming`
    pub win_app_data: Option<String>,
    /// `<winLocalAppData>`
    pub win_local_app_data: Option<String>,
    /// `<winLocalAppDataLow>`
    pub win_local_app_data_low: Option<String>,
    /// `<winDocuments>`
    pub win_documents: Option<String>,
    /// `<winPublic>`
    pub win_public: Option<String>,
    /// `<winProgramData>`
    pub win_program_data: Option<String>,
    /// `<winDir>`
    pub win_dir: Option<String>,
    /// `<xdgData>`
    pub xdg_data: Option<String>,
    /// `<xdgConfig>`
    pub xdg_config: Option<String>,
}

/// A save location expanded for this machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedPath {
    /// Glob pattern with forward slashes. `*` stands for unknown parts such
    /// as a store user ID.
    pub pattern: String,
    pub tags: Vec<Tag>,
}

/// Expands a game's file rules for `env`, keeping only rules that apply to
/// its operating system and stores. Rules that use a placeholder this
/// machine has no value for are skipped.
pub fn resolve_file_rules(game: &ManifestGame, env: &SaveEnvironment) -> Vec<ResolvedPath> {
    game.files
        .iter()
        .filter(|(_, rule)| rule_applies(rule, env))
        .filter_map(|(template, rule)| {
            expand(template, env).map(|pattern| ResolvedPath { pattern, tags: rule.tags.clone() })
        })
        .collect()
}

fn rule_applies(rule: &FileRule, env: &SaveEnvironment) -> bool {
    rule.when.is_empty()
        || rule
            .when
            .iter()
            .any(|c| c.os.is_none_or(|os| os == env.os) && c.store.is_none_or(|store| env.stores.contains(&store)))
}

fn expand(template: &str, env: &SaveEnvironment) -> Option<String> {
    let base = format!("{}/{}", trim_slash(&env.root), env.game_dir);
    let mut out = String::with_capacity(template.len() + 32);
    let mut rest = template;
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        let after = &rest[start..];
        let Some(end) = after.find('>') else {
            out.push_str(after);
            rest = "";
            break;
        };
        let name = &after[1..end];
        let value: Option<&str> = match name {
            "root" => Some(&env.root),
            "game" => Some(&env.game_dir),
            "base" => Some(&base),
            "home" => Some(&env.home),
            "osUserName" => Some(&env.user_name),
            "storeUserId" | "storeGameId" => Some("*"),
            "winAppData" => env.win_app_data.as_deref(),
            "winLocalAppData" => env.win_local_app_data.as_deref(),
            "winLocalAppDataLow" => env.win_local_app_data_low.as_deref(),
            "winDocuments" => env.win_documents.as_deref(),
            "winPublic" => env.win_public.as_deref(),
            "winProgramData" => env.win_program_data.as_deref(),
            "winDir" => env.win_dir.as_deref(),
            "xdgData" => env.xdg_data.as_deref(),
            "xdgConfig" => env.xdg_config.as_deref(),
            _ => None,
        };
        out.push_str(trim_slash(value?));
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Some(out.replace('\\', "/"))
}

/// The folders a placeholder may stand for, longest value first, so the most
/// specific one wins (`<winLocalAppDataLow>` before `<home>`).
fn portable_roots(env: &SaveEnvironment) -> Vec<(&'static str, String)> {
    let base = format!("{}/{}", trim_slash(&env.root), env.game_dir);
    let mut roots: Vec<(&'static str, String)> = [
        ("base", Some(base)),
        ("root", Some(env.root.clone())),
        ("winLocalAppDataLow", env.win_local_app_data_low.clone()),
        ("winLocalAppData", env.win_local_app_data.clone()),
        ("winAppData", env.win_app_data.clone()),
        ("winDocuments", env.win_documents.clone()),
        ("winPublic", env.win_public.clone()),
        ("winProgramData", env.win_program_data.clone()),
        ("winDir", env.win_dir.clone()),
        ("xdgData", env.xdg_data.clone()),
        ("xdgConfig", env.xdg_config.clone()),
        ("home", Some(env.home.clone())),
    ]
    .into_iter()
    .filter_map(|(name, value)| {
        let value = trim_slash(&value?.replace('\\', "/")).to_string();
        (!value.is_empty()).then_some((name, value))
    })
    .collect();
    roots.sort_by_key(|r| std::cmp::Reverse(r.1.len()));
    roots
}

/// Turns a save file's real path into a path that works on any computer,
/// e.g. `C:/Users/me/AppData/Roaming/Game/save.dat` into
/// `<winAppData>/Game/save.dat`. Saves are stored on the server this way
/// and expanded again with [`from_portable`] on the computer that restores
/// them, where the user name or drive may differ.
pub fn to_portable(path: &str, env: &SaveEnvironment) -> Option<String> {
    let path = path.replace('\\', "/");
    let windows = env.os == Os::Windows;
    let bytes = path.as_bytes();
    for (name, root) in portable_roots(env) {
        let root = root.as_bytes();
        // Compare bytes, not string slices: a root's length may fall inside
        // a multi-byte character of the path. The byte after the root must
        // be '/', which also makes the split below a character boundary.
        if bytes.len() <= root.len() || bytes[root.len()] != b'/' {
            continue;
        }
        let head = &bytes[..root.len()];
        let matches = if windows { head.eq_ignore_ascii_case(root) } else { head == root };
        if matches {
            let portable = format!("<{name}>{}", &path[root.len()..]);
            return is_safe_portable(&portable).then_some(portable);
        }
    }
    None
}

/// Whether a portable path names a file inside its placeholder's folder on
/// every operating system: no `..` or `.` segments, no empty segments, and
/// no backslashes, colons or control characters (on Windows `\` separates
/// folders and `:` starts drive letters and alternate data streams).
pub fn is_safe_portable(portable: &str) -> bool {
    let Some(rest) = portable.strip_prefix('<') else { return false };
    let Some((name, tail)) = rest.split_once('>') else { return false };
    let Some(tail) = tail.strip_prefix('/') else { return false };
    !name.is_empty()
        && name.chars().all(|c| c.is_ascii_alphanumeric())
        && !tail.is_empty()
        && !tail.chars().any(|c| c == '\\' || c == ':' || c.is_control())
        && tail.split('/').all(|part| !part.is_empty() && part != "." && part != "..")
}

/// The real path for a portable path on this computer; `None` when the
/// placeholder is unknown here or the path tries to leave its folder.
pub fn from_portable(portable: &str, env: &SaveEnvironment) -> Option<String> {
    if !is_safe_portable(portable) {
        return None;
    }
    let (name, tail) = portable[1..].split_once('>')?;
    let tail = &tail[1..];
    let root = portable_roots(env).into_iter().find(|(n, _)| *n == name)?.1;
    Some(format!("{root}/{tail}"))
}

fn trim_slash(s: &str) -> &str {
    s.trim_end_matches(['/', '\\'])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn windows_env() -> SaveEnvironment {
        SaveEnvironment {
            os: Os::Windows,
            stores: vec![Store::Gog],
            root: "D:/Games".into(),
            game_dir: "Hollow Knight".into(),
            home: "C:/Users/me".into(),
            user_name: "me".into(),
            win_app_data: Some("C:/Users/me/AppData/Roaming".into()),
            win_local_app_data: Some("C:/Users/me/AppData/Local".into()),
            win_local_app_data_low: Some("C:\\Users\\me\\AppData\\LocalLow\\".into()),
            win_documents: Some("C:/Users/me/Documents".into()),
            win_public: Some("C:/Users/Public".into()),
            win_program_data: Some("C:/ProgramData".into()),
            win_dir: Some("C:/Windows".into()),
            xdg_data: None,
            xdg_config: None,
        }
    }

    fn rule(when: Vec<Condition>) -> FileRule {
        FileRule { tags: vec![Tag::Save], when }
    }

    #[test]
    fn expands_windows_paths_and_filters_os() {
        let mut game = ManifestGame::default();
        game.files.insert(
            "<winLocalAppDataLow>/Team Cherry/Hollow Knight/user*.dat".into(),
            rule(vec![Condition { os: Some(Os::Windows), store: None }]),
        );
        game.files.insert(
            "<xdgConfig>/unity3d/Team Cherry/Hollow Knight/user*.dat".into(),
            rule(vec![Condition { os: Some(Os::Linux), store: None }]),
        );
        game.files.insert("<base>/saves".into(), rule(vec![]));

        let resolved = resolve_file_rules(&game, &windows_env());
        let patterns: Vec<_> = resolved.iter().map(|r| r.pattern.as_str()).collect();
        assert_eq!(
            patterns,
            vec!["D:/Games/Hollow Knight/saves", "C:/Users/me/AppData/LocalLow/Team Cherry/Hollow Knight/user*.dat",]
        );
    }

    #[test]
    fn store_conditions() {
        let mut game = ManifestGame::default();
        game.files.insert(
            "<winAppData>/Steam/<storeUserId>/save".into(),
            rule(vec![Condition { os: None, store: Some(Store::Steam) }]),
        );
        game.files.insert(
            "<winAppData>/GOG/<storeUserId>/save".into(),
            rule(vec![Condition { os: Some(Os::Windows), store: Some(Store::Gog) }]),
        );
        let resolved = resolve_file_rules(&game, &windows_env());
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].pattern, "C:/Users/me/AppData/Roaming/GOG/*/save");
    }

    #[test]
    fn unknown_placeholder_skips_rule() {
        let mut game = ManifestGame::default();
        game.files.insert("<xdgData>/game".into(), rule(vec![]));
        assert!(resolve_file_rules(&game, &windows_env()).is_empty());
    }

    #[test]
    fn portable_paths_round_trip() {
        let env = windows_env();
        let file = "C:\\Users\\me\\AppData\\LocalLow\\Team Cherry\\Hollow Knight\\user1.dat";
        let portable = to_portable(file, &env).unwrap();
        assert_eq!(portable, "<winLocalAppDataLow>/Team Cherry/Hollow Knight/user1.dat");
        assert_eq!(to_portable("D:/Games/Hollow Knight/saves/a.sav", &env).unwrap(), "<base>/saves/a.sav");
        assert_eq!(to_portable("c:/users/ME/Documents/My Games/x.sav", &env).unwrap(), "<winDocuments>/My Games/x.sav");
        assert_eq!(to_portable("C:/Users/me/odd/x.sav", &env).unwrap(), "<home>/odd/x.sav");
        assert_eq!(to_portable("E:/elsewhere/x.sav", &env), None);

        // Restored on another computer with another user name.
        let mut other = windows_env();
        other.home = "C:/Users/you".into();
        other.win_local_app_data_low = Some("C:/Users/you/AppData/LocalLow".into());
        assert_eq!(
            from_portable(&portable, &other).unwrap(),
            "C:/Users/you/AppData/LocalLow/Team Cherry/Hollow Knight/user1.dat"
        );
    }

    #[test]
    fn from_portable_refuses_escapes() {
        let env = windows_env();
        assert!(from_portable("<base>/../../Windows/evil.dll", &env).is_none());
        assert!(from_portable("<base>/a/./b", &env).is_none());
        assert!(from_portable("<base>/", &env).is_none());
        assert!(from_portable("<nope>/x", &env).is_none());
        assert!(from_portable("C:/x", &env).is_none());
        assert!(from_portable("<xdgData>/x", &env).is_none());
        // Windows separators and drive/stream syntax cannot sneak out.
        assert!(from_portable("<base>/..\\..\\Windows\\evil.dll", &env).is_none());
        assert!(from_portable("<winAppData>/Game\\..\\..\\Startup\\x.bat", &env).is_none());
        assert!(from_portable("<base>/C:/Windows/x", &env).is_none());
        assert!(from_portable("<base>/save.dat:stream", &env).is_none());
        assert!(from_portable("<base>/a\u{0}b", &env).is_none());
        assert!(from_portable("<base>/saves/slot 1.dat", &env).is_some());
    }

    #[test]
    fn non_ascii_paths_do_not_panic() {
        let mut env = windows_env();
        env.win_documents = Some("C:/Users/me/Documents".into());
        // A root whose byte length ends inside the "é".
        env.win_local_app_data = Some("C:/Users/me/Documents/ab".into());
        assert_eq!(
            to_portable("C:/Users/me/Documents/abé/save.dat", &env).as_deref(),
            Some("<winDocuments>/abé/save.dat")
        );
        assert_eq!(to_portable("C:/Users/José/x.sav", &env), None);
    }

    #[test]
    fn root_placeholder_round_trips() {
        let env = windows_env();
        // Inside the game's own folder <base> wins; next to it, <root>.
        assert_eq!(to_portable("D:/Games/Hollow Knight/s.dat", &env).unwrap(), "<base>/s.dat");
        assert_eq!(to_portable("D:/Games/Shared Saves/s.dat", &env).unwrap(), "<root>/Shared Saves/s.dat");
        let mut other = windows_env();
        other.root = "E:/Library".into();
        assert_eq!(from_portable("<root>/Shared Saves/s.dat", &other).unwrap(), "E:/Library/Shared Saves/s.dat");
    }

    #[test]
    fn config_only_rules_are_not_saves() {
        assert!(FileRule { tags: vec![Tag::Save], when: vec![] }.is_save());
        assert!(FileRule { tags: vec![], when: vec![] }.is_save());
        assert!(!FileRule { tags: vec![Tag::Config], when: vec![] }.is_save());
        assert!(FileRule { tags: vec![Tag::Config, Tag::Save], when: vec![] }.is_save());
    }

    #[test]
    fn deserializes_manifest_json() {
        let json = r#"{
            "files": {"<winDocuments>/My Games/X": {"tags": ["save"], "when": [{"os": "windows"}]}},
            "installDir": {"X": {}},
            "steam": {"id": 1}
        }"#;
        let game: ManifestGame = serde_json::from_str(json).unwrap();
        assert_eq!(game.files.len(), 1);
        assert!(game.install_dir.contains_key("X"));
    }
}
