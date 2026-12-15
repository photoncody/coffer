//! Looking inside an extracted archive or an installed game: which
//! installer to run, and which executable starts the game.
//!
//! Everything here works on plain folders and bytes, so it is tested on any
//! platform.

use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The kind of installer found in an archive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallerKind {
    /// Inno Setup, used by GOG.
    Inno,
    /// Nullsoft (NSIS).
    Nsis,
    /// Windows Installer package.
    Msi,
    /// Some other setup program; it is run with its normal window.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installer {
    pub path: PathBuf,
    pub kind: InstallerKind,
}

impl Installer {
    /// Command-line arguments for an unattended install into `target`.
    /// Returns `None` for installers that can't be run unattended.
    pub fn silent_args(&self, target: &Path) -> Option<String> {
        let dir = target.display();
        match self.kind {
            // /SP- skips the "This will install..." prompt, /NOICONS skips the
            // Start menu folder; the desktop icon task is turned off.
            InstallerKind::Inno => Some(format!(
                "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /SP- /NOICONS /MERGETASKS=\"!desktopicon\" /DIR=\"{dir}\""
            )),
            // NSIS requires /D= last and unquoted, even with spaces.
            InstallerKind::Nsis => Some(format!("/S /D={dir}")),
            InstallerKind::Msi => Some(format!(
                "/i \"{}\" /qn /norestart TARGETDIR=\"{dir}\" INSTALLDIR=\"{dir}\" INSTALLFOLDER=\"{dir}\"",
                self.path.display()
            )),
            InstallerKind::Unknown => None,
        }
    }
}

/// If a folder holds nothing but one sub-folder, that sub-folder (archives
/// often wrap everything in one). Repeats for nested wrappers.
pub fn content_root(dir: &Path) -> PathBuf {
    let mut current = dir.to_path_buf();
    loop {
        let Ok(entries) = std::fs::read_dir(&current) else { return current };
        let entries: Vec<_> = entries.filter_map(Result::ok).collect();
        match entries.as_slice() {
            [only] if only.file_type().is_ok_and(|t| t.is_dir()) => current = only.path(),
            _ => return current,
        }
    }
}

fn lower_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default()
}

/// Finds the installer in an extracted archive, if there is one: an `.msi`,
/// or an `.exe` whose name starts with `setup` or `install`, or the only
/// `.exe` next to `.bin` data files (GOG's layout).
pub fn find_installer(extracted: &Path) -> Option<Installer> {
    let root = content_root(extracted);
    let files: Vec<PathBuf> = std::fs::read_dir(&root)
        .ok()?
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.path())
        .collect();
    let with_ext = |ext: &str| -> Vec<&PathBuf> {
        files.iter().filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext))).collect()
    };

    let exes = with_ext("exe");
    let named_setup = exes.iter().find(|p| {
        let n = lower_name(p);
        n.starts_with("setup") || n.starts_with("install")
    });
    let lone_exe_with_bins = (exes.len() == 1 && !with_ext("bin").is_empty()).then(|| exes[0]);

    if let Some(path) = named_setup.copied().or(lone_exe_with_bins) {
        return Some(Installer { kind: sniff_exe(path), path: path.clone() });
    }
    with_ext("msi").first().map(|p| Installer { path: (*p).clone(), kind: InstallerKind::Msi })
}

/// Tells Inno Setup and NSIS installers apart by text in the first few MB
/// of the executable (version resources and loader strings).
pub fn sniff_exe(path: &Path) -> InstallerKind {
    let mut buf = Vec::new();
    if std::fs::File::open(path).and_then(|f| f.take(8 * 1024 * 1024).read_to_end(&mut buf)).is_err() {
        return InstallerKind::Unknown;
    }
    sniff_bytes(&buf)
}

pub fn sniff_bytes(bytes: &[u8]) -> InstallerKind {
    let has = |needle: &str| {
        let ascii = needle.as_bytes();
        let utf16: Vec<u8> = needle.encode_utf16().flat_map(u16::to_le_bytes).collect();
        contains(bytes, ascii) || contains(bytes, &utf16)
    };
    if has("Inno Setup") {
        InstallerKind::Inno
    } else if has("Nullsoft") || has("NullsoftInst") {
        InstallerKind::Nsis
    } else {
        InstallerKind::Unknown
    }
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

/// How to start a game.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchTarget {
    /// Path of the executable, relative to the install folder.
    pub exe: String,
    #[serde(default)]
    pub args: String,
    /// Working folder relative to the install folder; empty means the
    /// executable's folder.
    #[serde(default)]
    pub working_dir: String,
}

#[derive(Debug, Deserialize)]
struct GogInfo {
    #[serde(rename = "playTasks", default)]
    play_tasks: Vec<GogPlayTask>,
}

#[derive(Debug, Deserialize)]
struct GogPlayTask {
    #[serde(rename = "isPrimary", default)]
    is_primary: bool,
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
    #[serde(rename = "workingDir", default)]
    working_dir: Option<String>,
}

/// Reads the primary play task from the `goggame-<id>.info` file GOG
/// installers leave in the install folder.
pub fn gog_launch_target(install_dir: &Path) -> Option<LaunchTarget> {
    let mut info_files: Vec<PathBuf> = std::fs::read_dir(install_dir)
        .ok()?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            let name = lower_name(p);
            name.starts_with("goggame-") && name.ends_with(".info")
        })
        .collect();
    info_files.sort();
    for path in info_files {
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        // Some files start with a byte-order mark.
        let Ok(info) = serde_json::from_str::<GogInfo>(text.trim_start_matches('\u{feff}')) else { continue };
        let Some(task) =
            info.play_tasks.iter().filter(|t| t.kind == "FileTask" && t.path.is_some()).max_by_key(|t| t.is_primary)
        else {
            continue;
        };
        let Some(rel) = task.path.as_deref() else { continue };
        let exe = rel.replace('\\', "/");
        if !install_dir.join(&exe).is_file() {
            continue;
        }
        return Some(LaunchTarget {
            exe,
            args: task.arguments.clone().unwrap_or_default(),
            working_dir: task.working_dir.clone().unwrap_or_default().replace('\\', "/"),
        });
    }
    None
}

/// Executables in the install folder that could start the game, best guess
/// first. Uninstallers, redistributables and crash reporters are left out.
pub fn executable_candidates(install_dir: &Path, title: &str) -> Vec<String> {
    // Anywhere in the name.
    const SKIP_ANYWHERE: &[&str] =
        &["unins", "redist", "dxsetup", "dxwebsetup", "crash", "physx", "oalinst", "dotnet", "ndp4", "cleanup"];
    // At the start of the name.
    const SKIP_PREFIX: &[&str] = &["setup", "install", "update", "patch", "config", "report", "dosbox_"];
    let wanted: String = title.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect();

    let mut found: Vec<(i64, String)> = Vec::new();
    let mut stack = vec![(install_dir.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            let Ok(file_type) = entry.file_type() else { continue };
            let name = lower_name(&path);
            if file_type.is_dir() {
                if depth < 4 && !name.starts_with("__") && !name.contains("redist") {
                    stack.push((path, depth + 1));
                }
                continue;
            }
            if !name.ends_with(".exe")
                || SKIP_ANYWHERE.iter().any(|s| name.contains(s))
                || SKIP_PREFIX.iter().any(|s| name.starts_with(s))
            {
                continue;
            }
            let Ok(rel) = path.strip_prefix(install_dir) else { continue };
            let stem: String = name.trim_end_matches(".exe").chars().filter(|c| c.is_alphanumeric()).collect();
            let size_mb = entry.metadata().map(|m| m.len() / 1_048_576).unwrap_or(0) as i64;
            let mut score = size_mb.min(200) - depth as i64 * 15;
            if !wanted.is_empty() && (wanted.contains(&stem) || stem.contains(&wanted)) && stem.len() >= 3 {
                score += 100;
            }
            if name.contains("launcher") {
                score -= 10;
            }
            found.push((score, rel.to_string_lossy().replace('\\', "/")));
        }
    }
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    found.into_iter().map(|(_, p)| p).collect()
}

/// The game's own uninstaller, if it has one.
pub fn find_uninstaller(install_dir: &Path) -> Option<(String, InstallerKind)> {
    let entries = std::fs::read_dir(install_dir).ok()?;
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names.into_iter().find_map(|name| {
        let lower = name.to_lowercase();
        // NSIS names first: "uninstall.exe" also starts with "unins".
        if lower == "uninstall.exe" || lower == "uninst.exe" {
            Some((name, InstallerKind::Nsis))
        } else if lower.starts_with("unins") && lower.ends_with(".exe") {
            Some((name, InstallerKind::Inno))
        } else {
            None
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(path: &Path, bytes: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn sniffs_installer_kinds() {
        let utf16: Vec<u8> =
            "This installation was built with Inno Setup.".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(sniff_bytes(&utf16), InstallerKind::Inno);
        assert_eq!(sniff_bytes(b"MZ....Nullsoft Install System v3.08"), InstallerKind::Nsis);
        assert_eq!(sniff_bytes(b"MZ plain program"), InstallerKind::Unknown);
    }

    #[test]
    fn finds_gog_installer_inside_a_wrapper_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Hollow Knight");
        touch(&root.join("setup_hollow_knight_1.5.78_(64bit)_(12345).exe"), b"MZ Inno Setup");
        touch(&root.join("setup_hollow_knight_1.5.78_(64bit)_(12345)-1.bin"), b"data");
        let found = find_installer(dir.path()).unwrap();
        assert_eq!(found.kind, InstallerKind::Inno);
        assert!(lower_name(&found.path).starts_with("setup_hollow_knight"));
    }

    #[test]
    fn lone_exe_with_bins_is_an_installer_but_a_portable_game_is_not() {
        let dir = tempfile::tempdir().unwrap();
        touch(&dir.path().join("game_installer_x.exe"), b"MZ Nullsoft");
        touch(&dir.path().join("game_installer_x-1.bin"), b"d");
        assert_eq!(find_installer(dir.path()).unwrap().kind, InstallerKind::Nsis);

        let portable = tempfile::tempdir().unwrap();
        touch(&portable.path().join("Celeste.exe"), b"MZ");
        touch(&portable.path().join("Content/data.pak"), b"d");
        assert!(find_installer(portable.path()).is_none());
    }

    #[test]
    fn msi_is_found() {
        let dir = tempfile::tempdir().unwrap();
        touch(&dir.path().join("Game.msi"), b"msi");
        let found = find_installer(dir.path()).unwrap();
        assert_eq!(found.kind, InstallerKind::Msi);
        let args = found.silent_args(Path::new("D:/Games/Game")).unwrap();
        assert!(args.starts_with("/i \"") && args.contains("/qn") && args.contains("TARGETDIR=\"D:/Games/Game\""));
    }

    #[test]
    fn silent_arguments() {
        let inno = Installer { path: "setup.exe".into(), kind: InstallerKind::Inno };
        let args = inno.silent_args(Path::new("D:/Games/My Game")).unwrap();
        assert!(args.contains("/VERYSILENT") && args.ends_with("/DIR=\"D:/Games/My Game\""));
        let nsis = Installer { path: "setup.exe".into(), kind: InstallerKind::Nsis };
        assert_eq!(nsis.silent_args(Path::new("D:/Games/My Game")).unwrap(), "/S /D=D:/Games/My Game");
        let other = Installer { path: "setup.exe".into(), kind: InstallerKind::Unknown };
        assert!(other.silent_args(Path::new("x")).is_none());
    }

    #[test]
    fn reads_gog_info() {
        let dir = tempfile::tempdir().unwrap();
        touch(&dir.path().join("bin/x64/game.exe"), b"MZ");
        touch(&dir.path().join("docs/manual.exe"), b"MZ");
        touch(
            &dir.path().join("goggame-1234.info"),
            "\u{feff}{\"gameId\":\"1234\",\"playTasks\":[\
               {\"type\":\"FileTask\",\"path\":\"docs\\\\manual.exe\",\"isPrimary\":false},\
               {\"type\":\"FileTask\",\"path\":\"bin\\\\x64\\\\game.exe\",\"arguments\":\"-fullscreen\",\"workingDir\":\"bin\\\\x64\",\"isPrimary\":true},\
               {\"type\":\"URLTask\",\"link\":\"https://example.com\"}]}"
                .as_bytes(),
        );
        let target = gog_launch_target(dir.path()).unwrap();
        assert_eq!(target.exe, "bin/x64/game.exe");
        assert_eq!(target.args, "-fullscreen");
        assert_eq!(target.working_dir, "bin/x64");
    }

    #[test]
    fn gog_info_skips_dlc_files_without_play_tasks() {
        let dir = tempfile::tempdir().unwrap();
        touch(&dir.path().join("game.exe"), b"MZ");
        touch(&dir.path().join("goggame-0001.info"), r#"{"gameId":"0001","playTasks":[]}"#.as_bytes());
        touch(
            &dir.path().join("goggame-9999.info"),
            r#"{"gameId":"9999","playTasks":[{"type":"FileTask","path":"game.exe","isPrimary":true}]}"#.as_bytes(),
        );
        let target = gog_launch_target(dir.path()).unwrap();
        assert_eq!(target.exe, "game.exe");
    }

    #[test]
    fn ranks_executables() {
        let dir = tempfile::tempdir().unwrap();
        touch(&dir.path().join("unins000.exe"), b"MZ");
        touch(&dir.path().join("UnityCrashHandler64.exe"), b"MZ");
        touch(&dir.path().join("__redist/vc_redist.x64.exe"), b"MZ");
        touch(&dir.path().join("tools/editor.exe"), b"MZ");
        touch(&dir.path().join("Hollow Knight.exe"), b"MZ");
        let found = executable_candidates(dir.path(), "Hollow Knight");
        assert_eq!(found, vec!["Hollow Knight.exe", "tools/editor.exe"]);
    }

    #[test]
    fn finds_uninstallers() {
        let dir = tempfile::tempdir().unwrap();
        touch(&dir.path().join("unins000.exe"), b"MZ");
        touch(&dir.path().join("unins000.dat"), b"d");
        assert_eq!(find_uninstaller(dir.path()), Some(("unins000.exe".into(), InstallerKind::Inno)));
        let nsis = tempfile::tempdir().unwrap();
        touch(&nsis.path().join("Uninstall.exe"), b"MZ");
        assert_eq!(find_uninstaller(nsis.path()).unwrap().1, InstallerKind::Nsis);
    }
}
