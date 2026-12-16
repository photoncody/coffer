//! Save sync: where each game keeps its saves, and the stored versions of
//! every user's saves.

pub mod manifest;
pub mod store;

use coffer_core::api::SaveConfig;
use coffer_core::saves::FileRule;

use self::manifest::Index;

/// Placeholders an admin may start a custom save path with.
pub const PLACEHOLDERS: &[&str] = &[
    "base",
    "root",
    "home",
    "winAppData",
    "winLocalAppData",
    "winLocalAppDataLow",
    "winDocuments",
    "winPublic",
    "winProgramData",
    "winDir",
    "xdgData",
    "xdgConfig",
];

/// A custom save path must start with a placeholder (so it can be moved to
/// another computer) and stay inside it.
pub fn valid_custom_path(path: &str) -> bool {
    let Some(rest) = path.strip_prefix('<') else { return false };
    let Some((name, tail)) = rest.split_once('>') else { return false };
    PLACEHOLDERS.contains(&name)
        && (tail.is_empty() || tail.starts_with('/'))
        && !tail.split('/').any(|part| part == "..")
        && !path.contains('\\')
}

/// Works out a game's save locations.
///
/// `manifest_override`: `None` matches the manifest by title automatically,
/// `Some("")` uses no manifest entry, `Some(name)` uses that entry.
pub fn config_for<'a>(
    index: Option<&Index>,
    manifest_override: Option<&str>,
    custom_paths: &[String],
    titles: impl IntoIterator<Item = &'a str>,
) -> SaveConfig {
    let entry = match (index, manifest_override) {
        (_, Some("")) | (None, _) => None,
        (Some(index), Some(name)) => index.get(name),
        (Some(index), None) => index.find(titles),
    };
    let mut config = SaveConfig {
        manifest_name: entry.map(|(name, _)| name.to_string()),
        manifest_override: manifest_override.map(str::to_string),
        custom_paths: custom_paths.to_vec(),
        customized: manifest_override.is_some() || !custom_paths.is_empty(),
        ..Default::default()
    };
    if let Some((_, game)) = entry {
        config.files = game.files.clone();
    }
    // An admin's path wins over a manifest rule for the same path (which
    // may be tagged as settings or limited to another OS).
    for path in custom_paths {
        config.files.insert(path.clone(), FileRule::default());
    }
    config.enabled = config.files.values().any(FileRule::is_save);
    config
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_paths() {
        assert!(valid_custom_path("<base>/saves"));
        assert!(valid_custom_path("<winDocuments>/My Games/Game"));
        assert!(valid_custom_path("<winAppData>/Game/*.sav"));
        assert!(!valid_custom_path("C:/Saves"));
        assert!(!valid_custom_path("<base>/../Windows"));
        assert!(!valid_custom_path("<nope>/x"));
        assert!(!valid_custom_path("<base>x"));
        assert!(!valid_custom_path("<base>\\saves"));
    }

    #[test]
    fn config_sources() {
        let index = Index::parse(
            b"Celeste:\n  files:\n    \"<base>/Saves\":\n      tags: [save]\n    \"<base>/settings.cfg\":\n      tags: [config]\n",
        )
        .unwrap();
        let auto = config_for(Some(&index), None, &[], ["Celeste"]);
        assert!(auto.enabled && !auto.customized);
        assert_eq!(auto.manifest_name.as_deref(), Some("Celeste"));
        assert_eq!(auto.files.len(), 2);

        let none = config_for(Some(&index), Some(""), &[], ["Celeste"]);
        assert!(!none.enabled && none.customized && none.manifest_name.is_none());

        let custom = config_for(Some(&index), Some(""), &["<base>/mysaves".to_string()], ["Celeste"]);
        assert!(custom.enabled);
        assert!(custom.files.contains_key("<base>/mysaves"));

        // A custom path equal to a manifest settings rule becomes a save.
        let overridden = config_for(Some(&index), None, &["<base>/settings.cfg".to_string()], ["Celeste"]);
        assert!(overridden.files["<base>/settings.cfg"].is_save());

        let unknown = config_for(Some(&index), None, &[], ["Unknown Game"]);
        assert!(!unknown.enabled);
        assert!(!config_for(None, None, &[], ["Celeste"]).enabled);
    }
}
