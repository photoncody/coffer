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
