//! Packing save files into the archive format the server stores, and
//! restoring them.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use coffer_core::api::{SAVE_METADATA_FILE, SaveFileEntry, SaveMetadata, save_fingerprint};
use coffer_core::saves::{SaveEnvironment, from_portable, to_portable};
use sha2::{Digest, Sha256};

/// Save files as found on disk, with their portable names.
pub struct LocalSaves {
    pub entries: Vec<SaveFileEntry>,
    pub paths: Vec<PathBuf>,
    pub fingerprint: Option<String>,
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

/// Describes the files found by the scanner. Files that are not under any
/// known folder are left out (they could not be restored elsewhere).
pub fn describe(files: &[PathBuf], env: &SaveEnvironment) -> Result<LocalSaves> {
    let mut entries = Vec::new();
    let mut paths = Vec::new();
    for path in files {
        let Some(portable) = to_portable(&path.to_string_lossy(), env) else { continue };
        let meta = std::fs::metadata(path)?;
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        entries.push(SaveFileEntry { path: portable, size: meta.len(), sha256: sha256_file(path)?, modified });
        paths.push(path.clone());
    }
    let fingerprint = (!entries.is_empty()).then(|| save_fingerprint(&entries));
    Ok(LocalSaves { entries, paths, fingerprint })
}

/// Writes the save archive to `dest`.
pub fn pack(saves: &LocalSaves, game_id: i64, device_name: &str, dest: &Path) -> Result<()> {
    let meta = SaveMetadata {
        game_id,
        created_at: crate::install::now(),
        device_name: device_name.to_string(),
        fingerprint: saves.fingerprint.clone().unwrap_or_default(),
        files: saves.entries.clone(),
    };
    if let Some(dir) = dest.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let file = std::fs::File::create(dest).with_context(|| format!("cannot create {}", dest.display()))?;
    let mut zip = zip::ZipWriter::new(std::io::BufWriter::new(file));
    let opts =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).large_file(true);
    zip.start_file(SAVE_METADATA_FILE, opts)?;
    zip.write_all(serde_json::to_string_pretty(&meta)?.as_bytes())?;
    for (entry, path) in saves.entries.iter().zip(&saves.paths) {
        zip.start_file(entry.path.as_str(), opts)?;
        let mut source = std::fs::File::open(path).with_context(|| format!("cannot read {}", path.display()))?;
        std::io::copy(&mut source, &mut zip)?;
    }
    zip.finish()?.flush()?;
    Ok(())
}

/// Reads the metadata of a save archive.
pub fn read_metadata(archive: &Path) -> Result<SaveMetadata> {
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(std::fs::File::open(archive)?))?;
    let mut text = String::new();
    zip.by_name(SAVE_METADATA_FILE)?.read_to_string(&mut text)?;
    Ok(serde_json::from_str(&text)?)
}

/// Writes the files of a save archive to where they belong on this
/// computer. Returns the number of files written. Files the game has that
/// the archive lacks are left alone.
pub fn restore(archive: &Path, env: &SaveEnvironment) -> Result<usize> {
    let meta = read_metadata(archive)?;
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(std::fs::File::open(archive)?))?;
    // Work out every target first, so a bad entry stops the restore before
    // anything is written.
    let mut targets = Vec::new();
    for entry in &meta.files {
        let Some(target) = from_portable(&entry.path, env) else {
            bail!("cannot place {} on this computer", entry.path);
        };
        targets.push((entry, PathBuf::from(target)));
    }
    for (entry, target) in &targets {
        if let Some(dir) = target.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
        }
        let tmp = target.with_extension("coffer-tmp");
        {
            let mut source = zip.by_name(&entry.path)?;
            let mut out = std::fs::File::create(&tmp).with_context(|| format!("cannot write {}", target.display()))?;
            std::io::copy(&mut source, &mut out)?;
            if entry.modified > 0 {
                let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(entry.modified as u64);
                let _ = out.set_modified(time);
            }
        }
        std::fs::rename(&tmp, target).with_context(|| format!("cannot replace {}", target.display()))?;
    }
    Ok(targets.len())
}

/// Keeps a copy of this computer's saves before they are overwritten, in
/// `<backups>/<timestamp>.zip`; only the newest `keep` copies are kept.
pub fn backup(saves: &LocalSaves, game_id: i64, backups: &Path, keep: usize) -> Result<Option<PathBuf>> {
    if saves.entries.is_empty() {
        return Ok(None);
    }
    let dest = backups.join(format!("{}.zip", crate::install::now()));
    pack(saves, game_id, "this computer (backup)", &dest)?;
    let mut existing: Vec<PathBuf> = std::fs::read_dir(backups)?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "zip"))
        .collect();
    existing.sort();
    while existing.len() > keep {
        let _ = std::fs::remove_file(existing.remove(0));
    }
    Ok(Some(dest))
}

#[cfg(test)]
mod tests {
    use coffer_core::saves::{Os, Store};

    use super::*;

    fn env(root: &Path, home: &Path) -> SaveEnvironment {
        SaveEnvironment {
            os: Os::Linux,
            stores: vec![Store::Gog],
            root: root.display().to_string(),
            game_dir: "Game".into(),
            home: home.display().to_string(),
            user_name: "me".into(),
            win_app_data: Some(home.join("AppData/Roaming").display().to_string()),
            win_local_app_data: None,
            win_local_app_data_low: None,
            win_documents: None,
            win_public: None,
            win_program_data: None,
            win_dir: None,
            xdg_data: None,
            xdg_config: None,
        }
    }

    #[test]
    fn pack_restore_on_another_computer() {
        let games = tempfile::tempdir().unwrap();
        let home_a = tempfile::tempdir().unwrap();
        let save = home_a.path().join("AppData/Roaming/Studio/slot1.sav");
        std::fs::create_dir_all(save.parent().unwrap()).unwrap();
        std::fs::write(&save, b"level 7").unwrap();
        let in_game = games.path().join("Game/saves/quick.sav");
        std::fs::create_dir_all(in_game.parent().unwrap()).unwrap();
        std::fs::write(&in_game, b"quick").unwrap();
        let outside = tempfile::tempdir().unwrap();
        let stray = outside.path().join("x.sav");
        std::fs::write(&stray, b"?").unwrap();

        let env_a = env(games.path(), home_a.path());
        let local = describe(&[save.clone(), in_game.clone(), stray], &env_a).unwrap();
        assert_eq!(local.entries.len(), 2, "the file outside known folders is skipped");
        let names: Vec<&str> = local.entries.iter().map(|e| e.path.as_str()).collect();
        assert!(names.contains(&"<winAppData>/Studio/slot1.sav"));
        assert!(names.contains(&"<base>/saves/quick.sav"));

        let work = tempfile::tempdir().unwrap();
        let archive = work.path().join("saves.zip");
        pack(&local, 9, "PC A", &archive).unwrap();
        let meta = read_metadata(&archive).unwrap();
        assert_eq!(meta.fingerprint, local.fingerprint.clone().unwrap());

        // Another computer, another user folder, other install location.
        let games_b = tempfile::tempdir().unwrap();
        let home_b = tempfile::tempdir().unwrap();
        let env_b = env(games_b.path(), home_b.path());
        assert_eq!(restore(&archive, &env_b).unwrap(), 2);
        assert_eq!(std::fs::read(home_b.path().join("AppData/Roaming/Studio/slot1.sav")).unwrap(), b"level 7");
        assert_eq!(std::fs::read(games_b.path().join("Game/saves/quick.sav")).unwrap(), b"quick");

        // Same files give the same fingerprint there.
        let found =
            vec![home_b.path().join("AppData/Roaming/Studio/slot1.sav"), games_b.path().join("Game/saves/quick.sav")];
        assert_eq!(describe(&found, &env_b).unwrap().fingerprint, local.fingerprint);
    }

    #[test]
    fn backups_are_capped() {
        let home = tempfile::tempdir().unwrap();
        let games = tempfile::tempdir().unwrap();
        let file = home.path().join("AppData/Roaming/s.sav");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, b"x").unwrap();
        let local = describe(&[file], &env(games.path(), home.path())).unwrap();
        let backups = tempfile::tempdir().unwrap();
        for i in 0..4 {
            // Distinct names: backups are named by second.
            let dest = backup(&local, 1, backups.path(), 2).unwrap().unwrap();
            std::fs::rename(&dest, backups.path().join(format!("{i}.zip"))).unwrap();
        }
        backup(&local, 1, backups.path(), 2).unwrap();
        assert_eq!(std::fs::read_dir(backups.path()).unwrap().count(), 2);
    }
}
