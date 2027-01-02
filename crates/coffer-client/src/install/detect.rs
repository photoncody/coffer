//! Looking inside an extracted archive or an installed game: what kind of
//! installer a file is, and which executable starts the game. Which
//! installers to run is decided in [`super::plan`].
//!
//! Everything here works on plain folders and bytes, so it is tested on any
//! platform.

use std::io::Read;
use std::path::{Path, PathBuf};

use coffer_core::api::LaunchSpec;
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
    /// Arguments an admin set, replacing [`Installer::silent_args`];
    /// `{dir}` stands for the install folder.
    pub custom_args: Option<String>,
    /// An admin asked for the installer's own window, whatever its kind.
    pub interactive: bool,
    /// Exit codes an admin accepts besides those that always mean success.
    pub ok_codes: Vec<u32>,
}

/// How to run an installer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallerCommand {
    pub program: PathBuf,
    pub args: String,
    /// The installer shows its own window and the user follows it.
    pub interactive: bool,
    /// Where an Inno Setup installer was asked to write its log.
    pub log: Option<PathBuf>,
}

impl Installer {
    pub fn new(path: PathBuf, kind: InstallerKind) -> Self {
        Self { path, kind, custom_args: None, interactive: false, ok_codes: Vec::new() }
    }

    /// Whether an exit code means that it installed.
    pub fn succeeded(&self, code: u32) -> bool {
        // 3010: success, restart required (MSI).
        code == 0 || code == 3010 || self.ok_codes.contains(&code)
    }

    /// The program and arguments that install into `target`.
    pub fn command(&self, target: &Path) -> InstallerCommand {
        let interactive = self.interactive || self.kind == InstallerKind::Unknown;
        let msi = self.kind == InstallerKind::Msi;
        let package = || format!("/i \"{}\"", self.path.display());
        let mut args = match &self.custom_args {
            Some(custom) => {
                let custom = custom.replace("{dir}", &target.display().to_string());
                if msi { format!("{} {custom}", package()) } else { custom }
            }
            // An MSI with its window still goes through msiexec.
            None if interactive => {
                if msi {
                    package()
                } else {
                    String::new()
                }
            }
            None => self.silent_args(target).unwrap_or_default(),
        };
        let program = if self.kind == InstallerKind::Msi { PathBuf::from("msiexec.exe") } else { self.path.clone() };
        // The log tells whether an installer that crashed had finished.
        let log = (self.kind == InstallerKind::Inno && !sets_log(&args)).then(|| {
            let mut name = self.path.clone().into_os_string();
            name.push(".coffer.log");
            PathBuf::from(name)
        });
        if let Some(log) = &log {
            if !args.is_empty() {
                args.push(' ');
            }
            args.push_str(&format!("/LOG=\"{}\"", log.display()));
        }
        InstallerCommand { program, args, interactive, log }
    }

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

/// Whether Inno Setup arguments already ask for a log.
fn sets_log(args: &str) -> bool {
    let args = args.to_lowercase();
    args.contains("/log=") || args.split_whitespace().any(|a| a == "/log")
}

/// Whether an exit code is Windows' own for a program that crashed, such as
/// 0xC0000005 (access violation) or 0xC000041D (a crash in a window callback).
pub fn is_crash(code: u32) -> bool {
    code >> 16 == 0xC000
}

/// Whether an Inno Setup log says that everything was installed. Inno writes
/// this line once all files are in place and the uninstaller is registered,
/// and never when it failed or rolled back.
pub fn inno_log_succeeded(log: &[u8]) -> bool {
    String::from_utf8_lossy(log).lines().any(|l| l.trim_end().ends_with("   Installation process succeeded."))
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

/// How to start a game: the program, relative to the install folder, its
/// arguments and working folder.
pub type LaunchTarget = LaunchSpec;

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

/// The uninstallers in an install folder. A patch or mod with an installer
/// of its own can leave one next to the game's.
pub fn find_uninstallers(install_dir: &Path) -> Vec<(String, InstallerKind)> {
    let Ok(entries) = std::fs::read_dir(install_dir) else { return Vec::new() };
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
        .into_iter()
        .filter_map(|name| {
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
        .collect()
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
    fn silent_arguments() {
        let inno = Installer::new("setup.exe".into(), InstallerKind::Inno);
        let args = inno.silent_args(Path::new("D:/Games/My Game")).unwrap();
        assert!(args.contains("/VERYSILENT") && args.ends_with("/DIR=\"D:/Games/My Game\""));
        let nsis = Installer::new("setup.exe".into(), InstallerKind::Nsis);
        assert_eq!(nsis.silent_args(Path::new("D:/Games/My Game")).unwrap(), "/S /D=D:/Games/My Game");
        let other = Installer::new("setup.exe".into(), InstallerKind::Unknown);
        assert!(other.silent_args(Path::new("x")).is_none());
    }

    #[test]
    fn tells_a_finished_installer_from_a_crashed_one() {
        assert!(is_crash(0xC000041D) && is_crash(0xC0000005));
        // Inno's own codes, a restart, and -1.
        assert!(![0, 1, 4, 8, 3010, u32::MAX].into_iter().any(is_crash));

        let finished = b"\xef\xbb\xbf2027-01-02 01:00:00.000   Starting the installation process.\r\n\
            2027-01-02 01:00:09.000   Installation process succeeded.\r\n\
            2027-01-02 01:00:09.100   Deinitializing Setup.\r\n";
        assert!(inno_log_succeeded(finished));
        let rolled_back = b"2027-01-02 01:00:00.000   Starting the installation process.\r\n\
            2027-01-02 01:00:09.000   Rolling back changes.\r\n";
        assert!(!inno_log_succeeded(rolled_back) && !inno_log_succeeded(b""));
    }

    #[test]
    fn installer_commands() {
        let target = Path::new("D:/Games/My Game");
        let inno = Installer::new("setup.exe".into(), InstallerKind::Inno).command(target);
        assert_eq!(inno.program, PathBuf::from("setup.exe"));
        assert!(!inno.interactive && inno.args.contains("/VERYSILENT"));
        assert!(inno.args.ends_with(" /LOG=\"setup.exe.coffer.log\""), "{}", inno.args);
        assert_eq!(inno.log, Some("setup.exe.coffer.log".into()));

        let other = Installer::new("setup.exe".into(), InstallerKind::Unknown).command(target);
        assert!(other.interactive && other.args.is_empty() && other.log.is_none());

        // An admin's own log is left alone.
        let mut logged = Installer::new("setup.exe".into(), InstallerKind::Inno);
        for (args, ours) in [("/SILENT", true), ("/SILENT /Log=C:/x.txt", false), ("/LOG /SILENT", false)] {
            logged.custom_args = Some(args.into());
            let command = logged.command(target);
            assert_eq!((command.log.is_some(), command.args != args), (ours, ours), "{args}");
        }

        // An admin's arguments replace Coffer's.
        let mut custom = Installer::new("setup.exe".into(), InstallerKind::Nsis);
        custom.custom_args = Some("/S /NCRC /D={dir}".into());
        assert_eq!(custom.command(target).args, "/S /NCRC /D=D:/Games/My Game");
        // ...an MSI still gets its package first.
        let mut msi = Installer::new("pkg/game.msi".into(), InstallerKind::Msi);
        msi.custom_args = Some("/qb INSTALLDIR=\"{dir}\"".into());
        let msi = msi.command(target);
        assert_eq!(msi.program, PathBuf::from("msiexec.exe"));
        assert_eq!(msi.args, "/i \"pkg/game.msi\" /qb INSTALLDIR=\"D:/Games/My Game\"");
        // ...and an interactive one gets them too.
        let mut interactive = Installer::new("setup.exe".into(), InstallerKind::Unknown);
        interactive.custom_args = Some("/lang=en".into());
        let interactive = interactive.command(target);
        assert!(interactive.interactive);
        assert_eq!(interactive.args, "/lang=en");
        // An MSI shown with its window still runs through msiexec.
        let mut windowed = Installer::new("pkg/game.msi".into(), InstallerKind::Msi);
        windowed.interactive = true;
        let plain = windowed.command(target);
        assert_eq!(
            (plain.program, plain.args, plain.interactive),
            ("msiexec.exe".into(), "/i \"pkg/game.msi\"".into(), true)
        );
        windowed.custom_args = Some("TRANSFORMS=en.mst".into());
        assert_eq!(windowed.command(target).args, "/i \"pkg/game.msi\" TRANSFORMS=en.mst");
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
        assert_eq!(find_uninstallers(dir.path()), [("unins000.exe".into(), InstallerKind::Inno)]);
        let nsis = tempfile::tempdir().unwrap();
        touch(&nsis.path().join("Uninstall.exe"), b"MZ");
        assert_eq!(find_uninstallers(nsis.path())[0].1, InstallerKind::Nsis);
        assert!(find_uninstallers(&nsis.path().join("gone")).is_empty());
    }
}
