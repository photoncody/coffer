//! Finding a game's save files on this computer.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use coffer_core::api::SaveConfig;
use coffer_core::saves::{ManifestGame, Os, SaveEnvironment, resolve_file_rules};

/// The environment with every folder escaped for glob patterns, so folder
/// names such as `Game [GOG]` are matched literally.
fn escaped(env: &SaveEnvironment) -> SaveEnvironment {
    let esc = |s: &str| glob::Pattern::escape(s);
    let opt = |s: &Option<String>| s.as_deref().map(esc);
    SaveEnvironment {
        os: env.os,
        stores: env.stores.clone(),
        root: esc(&env.root),
        game_dir: esc(&env.game_dir),
        home: esc(&env.home),
        user_name: esc(&env.user_name),
        win_app_data: opt(&env.win_app_data),
        win_local_app_data: opt(&env.win_local_app_data),
        win_local_app_data_low: opt(&env.win_local_app_data_low),
        win_documents: opt(&env.win_documents),
        win_public: opt(&env.win_public),
        win_program_data: opt(&env.win_program_data),
        win_dir: opt(&env.win_dir),
        xdg_data: opt(&env.xdg_data),
        xdg_config: opt(&env.xdg_config),
    }
}

fn walk(dir: &Path, out: &mut BTreeSet<PathBuf>, depth: usize) {
    if depth > 16 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.filter_map(Result::ok) {
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() {
            walk(&entry.path(), out, depth + 1);
        } else if kind.is_file() {
            out.insert(entry.path());
        }
    }
}

/// All save files of a game: each save rule's pattern is expanded, and a
/// folder that matches contributes every file inside it. Rules tagged only
/// `config` are skipped.
pub fn find_save_files(config: &SaveConfig, env: &SaveEnvironment) -> Vec<PathBuf> {
    let game = ManifestGame { files: config.files.clone(), ..Default::default() };
    let options = glob::MatchOptions {
        case_sensitive: env.os != Os::Windows,
        require_literal_separator: true,
        require_literal_leading_dot: false,
    };
    let mut found = BTreeSet::new();
    for rule in resolve_file_rules(&game, &escaped(env)) {
        if !(rule.tags.is_empty() || rule.tags.contains(&coffer_core::saves::Tag::Save)) {
            continue;
        }
        let Ok(paths) = glob::glob_with(&rule.pattern, options) else { continue };
        for path in paths.filter_map(Result::ok) {
            if path.is_dir() {
                walk(&path, &mut found, 0);
            } else if path.is_file() {
                found.insert(path);
            }
        }
    }
    found.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use coffer_core::saves::{FileRule, Store, Tag};

    use super::*;

    fn env(root: &Path, home: &Path) -> SaveEnvironment {
        SaveEnvironment {
            os: Os::Linux,
            stores: vec![Store::Gog],
            root: root.display().to_string(),
            game_dir: "Game [GOG]".into(),
            home: home.display().to_string(),
            user_name: "me".into(),
            win_app_data: Some(home.join("AppData/Roaming").display().to_string()),
            win_local_app_data: None,
            win_local_app_data_low: None,
            win_documents: Some(home.join("Documents").display().to_string()),
            win_public: None,
            win_program_data: None,
            win_dir: None,
            xdg_data: None,
            xdg_config: None,
        }
    }

    fn touch(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"x").unwrap();
    }

    #[test]
    fn finds_files_folders_and_globs() {
        let games = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let base = games.path().join("Game [GOG]");
        touch(&base.join("saves/slot1/data.sav"));
        touch(&base.join("saves/slot2.sav"));
        touch(&base.join("settings.cfg"));
        touch(&home.path().join("AppData/Roaming/Studio/profile_0.dat"));
        touch(&home.path().join("AppData/Roaming/Studio/profile_1.dat"));
        touch(&home.path().join("AppData/Roaming/Studio/log.txt"));

        let mut files = BTreeMap::new();
        files.insert("<base>/saves".to_string(), FileRule { tags: vec![Tag::Save], when: vec![] });
        files.insert("<base>/settings.cfg".to_string(), FileRule { tags: vec![Tag::Config], when: vec![] });
        files.insert("<winAppData>/Studio/profile_*.dat".to_string(), FileRule::default());
        files.insert("<winDocuments>/Nothing Here".to_string(), FileRule::default());
        let config = SaveConfig { enabled: true, files, ..Default::default() };

        let found = find_save_files(&config, &env(games.path(), home.path()));
        let names: Vec<String> = found.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names.len(), 4, "{names:?}");
        assert!(names.contains(&"data.sav".to_string()));
        assert!(names.contains(&"slot2.sav".to_string()));
        assert!(names.contains(&"profile_0.dat".to_string()));
        assert!(!names.contains(&"settings.cfg".to_string()));
        assert!(!names.contains(&"log.txt".to_string()));
    }
}
