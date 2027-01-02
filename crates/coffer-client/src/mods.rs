//! Putting a mod's files into a game's folder, and taking them out again.
//!
//! Every file a mod writes is recorded. A game file the mod overwrites is
//! first copied to `<game>/.coffer-mods/<mod id>/` and put back when the
//! mod is removed. A file another installed mod already owns is a conflict:
//! the install is refused rather than guessing which mod should win.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Folder inside the game folder that holds the game files mods replaced.
pub const BACKUP_FOLDER: &str = ".coffer-mods";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModFile {
    /// Relative to the game's install folder, forward slashes.
    pub path: String,
    pub sha256: String,
    /// The game had its own file here, which was backed up.
    pub replaced_game_file: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InstalledMod {
    pub mod_id: i64,
    pub revision: i64,
    pub name: String,
    pub version: Option<String>,
    pub installed_at: i64,
    pub files: Vec<ModFile>,
    /// A program the mod brings that starts the game, as last heard from
    /// the server.
    #[serde(default)]
    pub launch: Option<crate::install::detect::LaunchTarget>,
}

/// Paths compare case-insensitively on Windows, like the file system.
fn key(path: &str) -> String {
    if cfg!(windows) { path.to_lowercase() } else { path.to_string() }
}

fn backup_dir(install_dir: &Path, mod_id: i64) -> PathBuf {
    install_dir.join(BACKUP_FOLDER).join(mod_id.to_string())
}

/// `install_dir` joined with a recorded relative path, refusing anything
/// that would leave it.
fn inside(install_dir: &Path, rel: &str) -> Result<PathBuf> {
    let rel_path = Path::new(rel);
    if rel.is_empty() || !rel_path.components().all(|c| matches!(c, Component::Normal(_))) {
        bail!("unsafe path in mod: {rel}");
    }
    Ok(install_dir.join(rel_path))
}

fn sha256_file(path: &Path) -> Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<()> {
    for entry in std::fs::read_dir(dir)?.filter_map(|e| e.ok()) {
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            walk(root, &path, out)?;
        } else if let Ok(rel) = path.strip_prefix(root) {
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
    Ok(())
}

/// The folder whose contents are the mod: the extracted folder, or with
/// `strip_top_folder` its single top-level folder (if it has exactly one).
pub fn source_root(extracted: &Path, strip_top_folder: bool) -> PathBuf {
    if strip_top_folder && let Ok(entries) = std::fs::read_dir(extracted) {
        let entries: Vec<_> = entries.filter_map(|e| e.ok()).collect();
        if let [only] = entries.as_slice()
            && only.file_type().is_ok_and(|t| t.is_dir())
        {
            return only.path();
        }
    }
    extracted.to_path_buf()
}

/// Files people put next to a mod rather than in it.
fn is_document(name: &str) -> bool {
    let ext = name.rsplit_once('.').map(|(_, ext)| ext.to_lowercase()).unwrap_or_default();
    matches!(
        ext.as_str(),
        "txt"
            | "md"
            | "rtf"
            | "pdf"
            | "doc"
            | "docx"
            | "htm"
            | "html"
            | "url"
            | "jpg"
            | "jpeg"
            | "png"
            | "gif"
            | "webp"
    )
}

/// What is directly in a folder: its folders, documents, and whether there
/// is anything else.
fn contents(dir: &Path) -> Result<(Vec<PathBuf>, Vec<PathBuf>, bool)> {
    let (mut folders, mut documents, mut others) = (Vec::new(), Vec::new(), false);
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            folders.push(entry.path());
        } else if is_document(&entry.file_name().to_string_lossy()) {
            documents.push(entry.path());
        } else {
            others = true;
        }
    }
    Ok((folders, documents, others))
}

/// Skips the part of `target_dir` the archive already has: with
/// `BepInEx/plugins`, an archive of `BepInEx/plugins/<mod>` or
/// `plugins/<mod>` gives the folder `<mod>` is in.
fn inside_target(extracted: &Path, target_dir: &str) -> Result<PathBuf> {
    let parts: Vec<&str> = target_dir.split('/').filter(|p| !p.is_empty()).collect();
    'starts: for start in 0..parts.len() {
        let mut dir = extracted.to_path_buf();
        for part in &parts[start..] {
            let (folders, _, others) = contents(&dir)?;
            match folders.as_slice() {
                [only]
                    if !others
                        && only
                            .file_name()
                            .is_some_and(|n| n.to_string_lossy().to_lowercase() == part.to_lowercase()) =>
                {
                    dir = only.clone();
                }
                _ => continue 'starts,
            }
        }
        return Ok(dir);
    }
    Ok(extracted.to_path_buf())
}

/// For games where every mod has a folder of its own in `target_dir`: what
/// to copy, and the folder it goes into.
///
/// An archive that holds the mod's folder (or several) is used as it is,
/// without documents lying next to it, which would end up between the mods.
/// Loose files get the folder `own_folder`.
pub fn own_folder_layout(extracted: &Path, target_dir: &str, own_folder: &str) -> Result<(PathBuf, String)> {
    let source = inside_target(extracted, target_dir)?;
    let (folders, documents, others) = contents(&source)?;
    if others || folders.is_empty() {
        let dir = if target_dir.is_empty() { own_folder.to_string() } else { format!("{target_dir}/{own_folder}") };
        return Ok((source, dir));
    }
    for document in documents {
        std::fs::remove_file(document)?;
    }
    Ok((source, target_dir.to_string()))
}

/// Copies a mod's files from `source` into `install_dir/target_dir`.
///
/// `others` maps every file owned by another installed mod (relative path)
/// to that mod's name. On failure everything already copied is undone.
pub fn apply(
    install_dir: &Path,
    target_dir: &str,
    source: &Path,
    mod_id: i64,
    others: &HashMap<String, String>,
) -> Result<Vec<ModFile>> {
    let mut rels = Vec::new();
    walk(source, source, &mut rels)?;
    rels.sort();
    if rels.is_empty() {
        bail!("the mod archive contains no files");
    }
    let dest_rel = |rel: &str| if target_dir.is_empty() { rel.to_string() } else { format!("{target_dir}/{rel}") };

    let mut clashes: Vec<String> = rels
        .iter()
        .filter_map(|rel| others.get(&key(&dest_rel(rel))).map(|name| format!("{} ({name})", dest_rel(rel))))
        .collect();
    if !clashes.is_empty() {
        clashes.truncate(5);
        bail!("the mod would overwrite files of another installed mod: {}. Remove that mod first.", clashes.join(", "));
    }

    let backups = backup_dir(install_dir, mod_id);
    let mut done: Vec<ModFile> = Vec::new();
    for rel in &rels {
        let result = (|| -> Result<ModFile> {
            let path = dest_rel(rel);
            let dest = inside(install_dir, &path)?;
            let replaced = dest.is_file();
            if replaced {
                let backup = inside(&backups, &path)?;
                std::fs::create_dir_all(backup.parent().expect("has parent"))?;
                std::fs::copy(&dest, &backup).with_context(|| format!("cannot back up {}", dest.display()))?;
            }
            let from = source.join(rel);
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent).with_context(|| format!("cannot create {}", parent.display()))?;
            }
            std::fs::copy(&from, &dest).with_context(|| format!("cannot write {}", dest.display()))?;
            Ok(ModFile { sha256: sha256_file(&from)?, path, replaced_game_file: replaced })
        })();
        match result {
            Ok(file) => done.push(file),
            Err(e) => {
                let _ = remove(install_dir, mod_id, &done);
                return Err(e);
            }
        }
    }
    Ok(done)
}

/// Removes a mod's files, puts back the game files it replaced and deletes
/// folders that became empty.
///
/// Returns `(remaining_files, result)`. When some files cannot be deleted or
/// restored (e.g. a DLL is locked while the game is running), their entries
/// are returned in `remaining_files` and their backups under `.coffer-mods/`
/// are kept intact so a retry only touches those files and never deletes
/// originals that were already restored.
pub fn remove_partial(install_dir: &Path, mod_id: i64, files: &[ModFile]) -> (Vec<ModFile>, Result<()>) {
    let backups = backup_dir(install_dir, mod_id);
    let mut remaining = Vec::new();
    let mut problems = Vec::new();
    for file in files {
        let Ok(dest) = inside(install_dir, &file.path) else { continue };
        if dest.is_file()
            && let Err(e) = std::fs::remove_file(&dest)
        {
            problems.push(format!("{}: {e}", dest.display()));
            remaining.push(file.clone());
            continue;
        }
        if file.replaced_game_file
            && let Ok(backup) = inside(&backups, &file.path)
            && backup.is_file()
        {
            let restored = std::fs::rename(&backup, &dest)
                .or_else(|_| std::fs::copy(&backup, &dest).and_then(|_| std::fs::remove_file(&backup)));
            if let Err(e) = restored {
                problems.push(format!("{}: {e}", dest.display()));
                remaining.push(file.clone());
                continue;
            }
            // Remove empty parent folders inside the backup directory.
            let mut bdir = backup.parent();
            while let Some(d) = bdir {
                if d == backups || !d.starts_with(&backups) || std::fs::remove_dir(d).is_err() {
                    break;
                }
                bdir = d.parent();
            }
        }
        // Delete folders the mod created, up to the install folder.
        let mut dir = dest.parent();
        while let Some(d) = dir {
            if d == install_dir || !d.starts_with(install_dir) || std::fs::remove_dir(d).is_err() {
                break;
            }
            dir = d.parent();
        }
    }
    if remaining.is_empty() {
        let _ = std::fs::remove_dir_all(&backups);
    } else {
        let _ = std::fs::remove_dir(&backups);
    }
    let _ = std::fs::remove_dir(install_dir.join(BACKUP_FOLDER));
    if !problems.is_empty() {
        problems.truncate(5);
        return (
            remaining,
            Err(anyhow::anyhow!("some files could not be restored (is the game running?): {}", problems.join("; "))),
        );
    }
    (remaining, Ok(()))
}

/// Removes a mod's files, puts back the game files it replaced and deletes
/// folders that became empty.
pub fn remove(install_dir: &Path, mod_id: i64, files: &[ModFile]) -> Result<()> {
    remove_partial(install_dir, mod_id, files).1
}

/// Installs a mod, or updates it: takes out the `old` revision's files, if
/// any, then puts in the new ones from `source`.
///
/// On failure also returns the old files that are still in the game folder.
/// They must stay on record: their backups are kept, and a later install
/// would otherwise take them for the game's own files and overwrite those.
pub fn replace(
    install_dir: &Path,
    target_dir: &str,
    source: &Path,
    mod_id: i64,
    old: &[ModFile],
    others: &HashMap<String, String>,
) -> std::result::Result<Vec<ModFile>, (Vec<ModFile>, anyhow::Error)> {
    if !old.is_empty() {
        let (remaining, removed) = remove_partial(install_dir, mod_id, old);
        if let Err(e) = removed {
            return Err((remaining, e));
        }
    }
    apply(install_dir, target_dir, source, mod_id, others).map_err(|e| (Vec::new(), e))
}

/// Files owned by installed mods other than `except`, for conflict checks.
pub fn owned_files(mods: &[InstalledMod], except: i64) -> HashMap<String, String> {
    mods.iter()
        .filter(|m| m.mod_id != except)
        .flat_map(|m| m.files.iter().map(move |f| (key(&f.path), m.name.clone())))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn read(path: &Path) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }

    #[test]
    fn apply_and_remove_restore_the_game_exactly() {
        let game = tempfile::tempdir().unwrap();
        let install = game.path();
        write(&install.join("Data/textures/rock.dds"), "original rock");
        write(&install.join("game.exe"), "MZ");

        let extracted = tempfile::tempdir().unwrap();
        write(&extracted.path().join("HD Pack/textures/rock.dds"), "hd rock");
        write(&extracted.path().join("HD Pack/textures/new/tree.dds"), "hd tree");
        let source = source_root(extracted.path(), true);
        assert!(source.ends_with("HD Pack"));

        let files = apply(install, "Data", &source, 7, &HashMap::new()).unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(read(&install.join("Data/textures/rock.dds")).as_deref(), Some("hd rock"));
        assert_eq!(read(&install.join("Data/textures/new/tree.dds")).as_deref(), Some("hd tree"));
        let rock = files.iter().find(|f| f.path == "Data/textures/rock.dds").unwrap();
        assert!(rock.replaced_game_file);
        assert!(!files.iter().find(|f| f.path.ends_with("tree.dds")).unwrap().replaced_game_file);

        remove(install, 7, &files).unwrap();
        assert_eq!(read(&install.join("Data/textures/rock.dds")).as_deref(), Some("original rock"));
        assert!(!install.join("Data/textures/new").exists(), "folder the mod created is gone");
        assert!(install.join("Data/textures").is_dir(), "the game's own folder stays");
        assert!(!install.join(BACKUP_FOLDER).exists());
        assert_eq!(read(&install.join("game.exe")).as_deref(), Some("MZ"));
    }

    #[test]
    fn failed_update_keeps_leftover_files_on_record_and_originals_safe() {
        let game = tempfile::tempdir().unwrap();
        let install = game.path();
        write(&install.join("a.txt"), "original a");
        write(&install.join("bin/b.dll"), "original b");
        let (r1, r2) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        for (dir, text) in [(r1.path(), "mod r1"), (r2.path(), "mod r2")] {
            write(&dir.join("a.txt"), text);
            write(&dir.join("bin/b.dll"), text);
        }
        let none = HashMap::new();
        let old = apply(install, "", r1.path(), 7, &none).unwrap();

        // A folder in its place keeps b.dll from being restored on every OS.
        let blocked = install.join("bin/b.dll");
        std::fs::remove_file(&blocked).unwrap();
        write(&blocked.join("lock"), "");
        let (left, _) = replace(install, "", r2.path(), 7, &old, &none).unwrap_err();
        assert_eq!(left.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["bin/b.dll"]);
        assert_eq!(read(&install.join("a.txt")).as_deref(), Some("original a"), "nothing new was put in");

        // Unblocked, with the old mod file still there: updating again works,
        // and removing the mod brings back the game's own files.
        std::fs::remove_dir_all(&blocked).unwrap();
        write(&blocked, "mod r1");
        let new = replace(install, "", r2.path(), 7, &left, &none).unwrap();
        assert_eq!(new.len(), 2);
        assert_eq!(read(&blocked).as_deref(), Some("mod r2"));
        remove(install, 7, &new).unwrap();
        assert_eq!(read(&install.join("a.txt")).as_deref(), Some("original a"));
        assert_eq!(read(&blocked).as_deref(), Some("original b"));
        assert!(!install.join(BACKUP_FOLDER).exists());
    }

    #[test]
    fn failed_update_reports_nothing_left_once_the_old_files_are_out() {
        let game = tempfile::tempdir().unwrap();
        write(&game.path().join("a.txt"), "original a");
        let (r1, empty) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        write(&r1.path().join("a.txt"), "mod r1");
        let old = apply(game.path(), "", r1.path(), 7, &HashMap::new()).unwrap();
        let (left, _) = replace(game.path(), "", empty.path(), 7, &old, &HashMap::new()).unwrap_err();
        assert!(left.is_empty());
        assert_eq!(read(&game.path().join("a.txt")).as_deref(), Some("original a"));
    }

    #[test]
    fn refuses_files_of_another_mod() {
        let game = tempfile::tempdir().unwrap();
        let extracted = tempfile::tempdir().unwrap();
        write(&extracted.path().join("textures/rock.dds"), "mod B rock");
        let installed = vec![InstalledMod {
            mod_id: 1,
            revision: 1,
            name: "Mod A".into(),
            version: None,
            installed_at: 0,
            files: vec![ModFile {
                path: "Data/textures/rock.dds".into(),
                sha256: String::new(),
                replaced_game_file: false,
            }],
            launch: None,
        }];
        let err = apply(game.path(), "Data", extracted.path(), 2, &owned_files(&installed, 2)).unwrap_err();
        assert!(err.to_string().contains("Mod A"), "{err}");
        assert!(!game.path().join("Data").exists(), "nothing was written");
        // Reinstalling the same mod is not a conflict with itself.
        assert!(owned_files(&installed, 1).is_empty());
    }

    #[test]
    fn without_strip_the_top_folder_is_kept() {
        let extracted = tempfile::tempdir().unwrap();
        write(&extracted.path().join("Data/a.esp"), "x");
        assert_eq!(source_root(extracted.path(), false), extracted.path());
        // Two top-level entries: nothing to strip.
        write(&extracted.path().join("readme.txt"), "x");
        assert_eq!(source_root(extracted.path(), true), extracted.path());
    }

    #[test]
    fn mods_get_a_folder_of_their_own() {
        // Archive, target folder -> where its files end up.
        let cases: &[(&[&str], &str, &[&str])] = &[
            (
                &["vro/content.xml", "vro/t/0001.xml"],
                "extensions",
                &["extensions/vro/content.xml", "extensions/vro/t/0001.xml"],
            ),
            (
                &["content.xml", "t/0001.xml", "readme.txt"],
                "extensions",
                &["extensions/My Mod/content.xml", "extensions/My Mod/readme.txt", "extensions/My Mod/t/0001.xml"],
            ),
            (&["Extensions/vro/content.xml", "readme.txt"], "extensions", &["extensions/vro/content.xml"]),
            (
                &["a/content.xml", "b/content.xml", "READ ME.TXT"],
                "extensions",
                &["extensions/a/content.xml", "extensions/b/content.xml"],
            ),
            (&["BepInEx/plugins/foo.dll"], "BepInEx/plugins", &["BepInEx/plugins/My Mod/foo.dll"]),
            (&["plugins/foo/foo.dll"], "BepInEx/plugins", &["BepInEx/plugins/foo/foo.dll"]),
            (&["foo.pak"], "", &["My Mod/foo.pak"]),
            (&["readme.txt"], "extensions", &["extensions/My Mod/readme.txt"]),
        ];
        for (archive, target, expected) in cases {
            let game = tempfile::tempdir().unwrap();
            let extracted = tempfile::tempdir().unwrap();
            for file in *archive {
                write(&extracted.path().join(file), "x");
            }
            let (source, dir) = own_folder_layout(extracted.path(), target, "My Mod").unwrap();
            let files = apply(game.path(), &dir, &source, 1, &HashMap::new()).unwrap();
            let mut paths: Vec<_> = files.iter().map(|f| f.path.as_str()).collect();
            paths.sort();
            assert_eq!(paths, *expected, "{archive:?}");
        }
    }

    #[test]
    fn recorded_paths_cannot_escape() {
        let game = tempfile::tempdir().unwrap();
        let outside = game.path().join("..").join("victim.txt");
        let bogus = vec![ModFile { path: "../victim.txt".into(), sha256: String::new(), replaced_game_file: false }];
        let _ = std::fs::write(&outside, "keep me");
        remove(game.path(), 1, &bogus).unwrap();
        assert_eq!(read(&outside).as_deref(), Some("keep me"));
        let _ = std::fs::remove_file(outside);
    }
}
