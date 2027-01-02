//! Request and response bodies of the HTTP API that the client also uses.

use serde::{Deserialize, Serialize};

use std::collections::BTreeMap;

use crate::filename::{ArchiveFormat, GameKind};
use crate::saves::FileRule;

/// Bumped when the API changes in a way older clients cannot handle.
pub const API_VERSION: u32 = 1;

/// `GET /api/v1/status`: public, tells a client what it is talking to.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerStatus {
    pub name: String,
    pub version: String,
    pub api_version: u32,
    pub oidc_enabled: bool,
    pub oidc_button_label: String,
    pub local_login_enabled: bool,
    pub metadata_enabled: bool,
    /// Mods can be looked up on Nexus Mods.
    #[serde(default)]
    pub nexus_enabled: bool,
}

/// `POST /api/v1/devices/pair/start`
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairStartRequest {
    pub device_name: String,
    #[serde(default)]
    pub platform: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairStartResponse {
    /// Secret the device keeps and polls with. Never shown to the user.
    pub device_code: String,
    /// Short code the user confirms in the web UI, formatted `XXXX-XXXX`.
    pub user_code: String,
    /// Page in the web UI where the user approves the device.
    pub verification_url: String,
    pub interval_secs: u64,
    pub expires_in_secs: u64,
}

/// `POST /api/v1/devices/pair/poll`
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairPollRequest {
    pub device_code: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum PairPollResponse {
    Pending,
    Approved { token: String, device_id: i64 },
    Denied,
    Expired,
}

/// One game in the library list.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GameSummary {
    pub id: i64,
    pub title: String,
    pub kind: GameKind,
    pub format: ArchiveFormat,
    pub version: Option<String>,
    pub release_year: Option<i32>,
    pub early_access: bool,
    pub size_bytes: i64,
    pub genres: Vec<String>,
    /// Changes whenever the cover changes; `None` when there is no cover.
    pub cover_version: Option<i64>,
    pub added_at: i64,
    pub present: bool,
}

/// `GET /api/v1/games/{id}`
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GameDetail {
    #[serde(flatten)]
    pub summary: GameSummary,
    pub file_name: String,
    pub no_cache: bool,
    pub description: Option<String>,
    pub developers: Vec<String>,
    pub publishers: Vec<String>,
    pub first_release_date: Option<i64>,
    pub igdb_id: Option<i64>,
    pub igdb_url: Option<String>,
    pub metadata_status: String,
    pub metadata_locked: bool,
    /// How the client installs the archive; an admin can override it.
    #[serde(default)]
    pub installer: InstallerOverride,
    /// The program an admin chose to start the game, instead of the one the
    /// client detects.
    #[serde(default)]
    pub launch_override: Option<LaunchSpec>,
    /// The program the signed-in user chose to start the game (for example
    /// a mod's loader). Wins over every other choice.
    #[serde(default)]
    pub my_launch: Option<LaunchSpec>,
    /// SHA-256 (lowercase hex) of the game archive on the server, if already calculated.
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub mod_settings: ModSettings,
}

/// `GET /api/v1/games/{id}/sha256`: checksum of a game archive on the server.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GameChecksum {
    pub sha256: String,
    pub size_bytes: i64,
}

/// How to start a game: a program inside its install folder.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct LaunchSpec {
    /// Path of the program, relative to the install folder, forward slashes.
    pub exe: String,
    #[serde(default)]
    pub args: String,
    /// Working folder relative to the install folder; empty means the
    /// program's own folder.
    #[serde(default)]
    pub working_dir: String,
}

/// The longest command line an admin or user may give.
pub const MAX_ARGS_LEN: usize = 1000;

/// Command-line arguments: short enough, on one line.
pub fn clean_args(args: &str) -> Result<String, String> {
    let args = args.trim();
    if args.chars().count() > MAX_ARGS_LEN {
        return Err(format!("the arguments are longer than {MAX_ARGS_LEN} characters"));
    }
    if args.chars().any(char::is_control) {
        return Err("the arguments must be on one line".into());
    }
    Ok(args.to_string())
}

/// A relative path as typed by a person (backslashes, a leading `./` or
/// slash allowed), normalized to forward slashes. `None` when it would
/// leave its folder.
pub fn clean_relative_path(path: &str) -> Option<String> {
    let path = path.trim().replace('\\', "/");
    let path = path.trim_start_matches("./").trim_matches('/');
    is_safe_target_dir(path).then(|| path.to_string())
}

/// A launch working folder: empty means the program's own folder, `.`
/// (or `./`, `/`) the game's folder, as in GOG's `workingDir`.
fn clean_working_dir(dir: &str) -> Option<String> {
    let typed = dir.trim();
    if typed.is_empty() {
        return Some(String::new());
    }
    let typed = typed.replace('\\', "/");
    if typed.trim_matches('/') == "." {
        return Some(".".into());
    }
    clean_relative_path(&typed).map(|dir| if dir.is_empty() { ".".into() } else { dir })
}

impl LaunchSpec {
    /// Trims and checks what a person typed: the program and working
    /// folder must stay inside the install folder.
    pub fn cleaned(&self) -> Result<LaunchSpec, String> {
        let exe = clean_relative_path(&self.exe)
            .filter(|p| !p.is_empty())
            .ok_or("the program must be a path inside the game's folder, e.g. bin/game.exe")?;
        let working_dir = clean_working_dir(&self.working_dir)
            .ok_or("the working folder must be inside the game's folder, e.g. bin, or . for the game's folder")?;
        Ok(LaunchSpec { exe, args: clean_args(&self.args)?, working_dir })
    }
}

/// Which installer the client runs, as an admin set it.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InstallerMode {
    /// Look for an installer in the archive (`setup*.exe`, `.msi`, ...) and
    /// for patches, add-ons and mods to install after it.
    #[default]
    Auto,
    /// Never run an installer: copy the archive's files into place.
    Portable,
    /// Run the file at [`InstallerOverride::path`], then those in
    /// [`InstallerOverride::then`], and nothing else.
    File,
}

/// What kind of installer it is, which decides the silent-install
/// arguments.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InstallerType {
    /// Recognize it from the file.
    #[default]
    Auto,
    Inno,
    Nsis,
    Msi,
    /// Run it with its own window; the user follows it.
    Interactive,
}

/// One more installer to run after the first: a patch, an add-on, a mod...
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct InstallerStep {
    /// Path inside the archive, forward slashes.
    pub path: String,
    #[serde(default, rename = "type")]
    pub kind: InstallerType,
    /// As [`InstallerOverride::args`].
    #[serde(default)]
    pub args: Option<String>,
    /// As [`InstallerOverride::ok_codes`].
    #[serde(default)]
    pub ok_codes: Vec<u32>,
}

/// The most installers one game may run after its first.
pub const MAX_EXTRA_INSTALLERS: usize = 30;

/// The most exit codes an admin may accept for one installer.
pub const MAX_OK_CODES: usize = 20;

/// `kind`, `args` and `ok_codes` are for the first installer; every other
/// one has its own.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct InstallerOverride {
    #[serde(default)]
    pub mode: InstallerMode,
    /// With [`InstallerMode::File`]: the installer's path inside the
    /// archive, forward slashes.
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default, rename = "type")]
    pub kind: InstallerType,
    /// Arguments that replace Coffer's own; `{dir}` stands for the install
    /// folder. For an MSI package Coffer still passes `/i "<package>"`
    /// first.
    #[serde(default)]
    pub args: Option<String>,
    /// Exit codes that count as success, besides the usual ones. Some
    /// installers install everything and then crash as they close. Clients
    /// older than this field still take them for failures.
    #[serde(default)]
    pub ok_codes: Vec<u32>,
    /// With [`InstallerMode::File`]: what to run after it, in this order.
    /// Clients older than this field only run the first installer.
    #[serde(default)]
    pub then: Vec<InstallerStep>,
}

fn clean_installer_path(path: &str) -> Option<String> {
    clean_relative_path(path).filter(|p| !p.is_empty())
}

fn clean_installer_args(args: Option<&str>) -> Result<Option<String>, String> {
    Ok(args.map(clean_args).transpose()?.filter(|a| !a.is_empty()))
}

/// Without repeats, and without 0, which always is a success.
fn clean_ok_codes(codes: &[u32]) -> Result<Vec<u32>, String> {
    let mut kept = Vec::new();
    for &code in codes {
        if code == 0 || kept.contains(&code) {
            continue;
        }
        // Checked here, so a huge list is refused without going through it.
        if kept.len() == MAX_OK_CODES {
            return Err(format!("an installer can have at most {MAX_OK_CODES} accepted exit codes"));
        }
        kept.push(code);
    }
    Ok(kept)
}

impl InstallerOverride {
    pub fn is_default(&self) -> bool {
        *self == InstallerOverride::default()
    }

    /// Trims and checks what an admin typed.
    pub fn cleaned(&self) -> Result<InstallerOverride, String> {
        let path = match self.mode {
            InstallerMode::File => Some(
                self.path
                    .as_deref()
                    .and_then(clean_installer_path)
                    .ok_or("give the installer's path inside the archive, e.g. Game/setup.exe")?,
            ),
            _ => None,
        };
        let (kind, args, ok_codes) = match self.mode {
            InstallerMode::Portable => (InstallerType::Auto, None, Vec::new()),
            _ => (self.kind, clean_installer_args(self.args.as_deref())?, clean_ok_codes(&self.ok_codes)?),
        };
        let then = match self.mode {
            InstallerMode::File => self.cleaned_steps()?,
            _ => Vec::new(),
        };
        Ok(InstallerOverride { mode: self.mode, path, kind, args, ok_codes, then })
    }

    fn cleaned_steps(&self) -> Result<Vec<InstallerStep>, String> {
        if self.then.len() > MAX_EXTRA_INSTALLERS {
            return Err(format!("a game can run at most {} installers", MAX_EXTRA_INSTALLERS + 1));
        }
        self.then
            .iter()
            .enumerate()
            .map(|(i, step)| {
                // The first installer is number 1.
                let number = i + 2;
                let path = clean_installer_path(&step.path).ok_or_else(|| {
                    format!("give the path of installer {number} inside the archive, e.g. Patches/patch_1.1.exe")
                })?;
                let args =
                    clean_installer_args(step.args.as_deref()).map_err(|e| format!("installer {number}: {e}"))?;
                let ok_codes = clean_ok_codes(&step.ok_codes).map_err(|e| format!("installer {number}: {e}"))?;
                Ok(InstallerStep { path, kind: step.kind, args, ok_codes })
            })
            .collect()
    }
}

/// `PUT /api/v1/admin/games/{id}/install-options`
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct InstallOptions {
    #[serde(default)]
    pub installer: InstallerOverride,
    /// `None` lets the client detect the program.
    #[serde(default)]
    pub launch: Option<LaunchSpec>,
}

/// Name of the JSON file inside every save archive.
pub const SAVE_METADATA_FILE: &str = "coffer-save.json";

/// Where a game keeps its saves, from `GET /api/v1/games/{id}/saves/config`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SaveConfig {
    /// False when no save locations are known for the game.
    pub enabled: bool,
    /// The Ludusavi manifest entry used, if any.
    pub manifest_name: Option<String>,
    /// True when an admin chose the entry (or added paths) by hand.
    pub customized: bool,
    /// What an admin set: `None` matches automatically, `Some("")` uses no
    /// manifest entry, otherwise the entry name.
    pub manifest_override: Option<String>,
    /// Extra path templates an admin added.
    pub custom_paths: Vec<String>,
    /// Path template -> rule, as in the Ludusavi manifest. Custom paths
    /// from an admin are included without conditions.
    pub files: BTreeMap<String, FileRule>,
}

/// One stored version of a user's saves for a game.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SaveSnapshot {
    pub id: i64,
    pub created_at: i64,
    pub device_id: Option<i64>,
    pub device_name: Option<String>,
    pub size_bytes: i64,
    pub file_count: i64,
    /// Hash of the save files (not of the archive): equal fingerprints mean
    /// equal saves.
    pub fingerprint: String,
    /// The version this one was based on.
    pub base_id: Option<i64>,
}

/// `GET /api/v1/games/{id}/saves`: newest first.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SaveList {
    pub head: Option<SaveSnapshot>,
    pub snapshots: Vec<SaveSnapshot>,
}

/// One file in a save archive.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SaveFileEntry {
    /// Portable path, e.g. `<winAppData>/Game/save1.dat`; also the entry's
    /// name in the archive.
    pub path: String,
    pub size: u64,
    pub sha256: String,
    /// Modification time, Unix seconds.
    pub modified: i64,
}

/// The `coffer-save.json` file inside a save archive.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SaveMetadata {
    pub game_id: i64,
    pub created_at: i64,
    pub device_name: String,
    pub fingerprint: String,
    pub files: Vec<SaveFileEntry>,
}

/// A fingerprint over files' paths, sizes and contents, independent of
/// their order: SHA-256 (hex) of the sorted entries.
pub fn save_fingerprint(files: &[SaveFileEntry]) -> String {
    use sha2::{Digest, Sha256};
    let mut lines: Vec<String> = files.iter().map(|f| format!("{}\t{}\t{}", f.path, f.size, f.sha256)).collect();
    lines.sort();
    let digest = Sha256::digest(lines.join("\n").as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, sha: &str) -> SaveFileEntry {
        SaveFileEntry { path: path.into(), size: 1, sha256: sha.into(), modified: 0 }
    }

    #[test]
    fn fingerprint_ignores_order_and_mtime() {
        let a = vec![entry("<base>/a", "1"), entry("<base>/b", "2")];
        let mut b = vec![entry("<base>/b", "2"), entry("<base>/a", "1")];
        b[0].modified = 99;
        assert_eq!(save_fingerprint(&a), save_fingerprint(&b));
        assert_eq!(save_fingerprint(&a).len(), 64);
        let c = vec![entry("<base>/a", "1"), entry("<base>/b", "3")];
        assert_ne!(save_fingerprint(&a), save_fingerprint(&c));
    }
}

/// A mod for a game, from `GET /api/v1/games/{id}/mods`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModInfo {
    pub id: i64,
    pub game_id: i64,
    pub name: String,
    pub version: Option<String>,
    pub description: Option<String>,
    /// Folder inside the game's install folder the mod is unpacked into,
    /// with forward slashes; empty for the install folder itself.
    pub target_dir: String,
    /// Drop the archive's single top-level folder when unpacking.
    pub strip_top_folder: bool,
    /// `None` until an admin uploaded the archive.
    pub file_name: Option<String>,
    pub format: Option<ArchiveFormat>,
    pub size_bytes: i64,
    pub sha256: Option<String>,
    /// Goes up by one every time a new archive is uploaded, so clients know
    /// to offer an update.
    pub revision: i64,
    pub created_at: i64,
    pub updated_at: i64,
    /// A program the mod brings (such as a script loader) that starts the
    /// game while the mod is installed.
    #[serde(default)]
    pub launch: Option<LaunchSpec>,
    #[serde(default)]
    pub author: Option<String>,
    /// The mod goes into the game's mods folder, [`ModSettings::folder`],
    /// which `target_dir` then is.
    #[serde(default)]
    pub use_game_folder: bool,
    /// Every mod of this game has its own folder inside `target_dir`: the
    /// name to give it when the archive doesn't bring one. Clients older
    /// than this field put such an archive's files right into `target_dir`.
    #[serde(default)]
    pub own_folder: Option<String>,
    /// The mod's page on Nexus Mods.
    #[serde(default)]
    pub nexus: Option<NexusRef>,
    #[serde(default)]
    pub nexus_url: Option<String>,
}

/// Where a game's mods go, as an admin set it.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModSettings {
    /// Folder inside the game's folder, forward slashes; empty for the
    /// game's folder itself.
    #[serde(default)]
    pub folder: String,
    /// Every mod has a folder of its own in there.
    #[serde(default)]
    pub own_folder: bool,
    /// The game's name in Nexus Mods addresses, e.g. `x4foundations`.
    #[serde(default)]
    pub nexus_domain: Option<String>,
}

impl ModSettings {
    /// Trims and checks what an admin typed.
    pub fn cleaned(&self) -> Result<ModSettings, String> {
        let folder = clean_relative_path(&self.folder)
            .ok_or("the mods folder must be inside the game's folder, e.g. extensions (no .. or drive letters)")?;
        let nexus_domain = self.nexus_domain.as_deref().map(|d| d.trim().to_lowercase()).filter(|d| !d.is_empty());
        if nexus_domain.as_deref().is_some_and(|d| !is_nexus_domain(d)) {
            return Err(
                "the Nexus Mods game is the part of its address after nexusmods.com/, e.g. x4foundations".into()
            );
        }
        Ok(ModSettings { folder, own_folder: self.own_folder, nexus_domain })
    }
}

fn is_nexus_domain(domain: &str) -> bool {
    (1..=64).contains(&domain.len())
        && domain.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// A mod on Nexus Mods.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NexusRef {
    /// The game's name in the address, e.g. `x4foundations`.
    pub domain: String,
    pub mod_id: i64,
}

impl NexusRef {
    pub fn is_valid(&self) -> bool {
        self.mod_id > 0 && is_nexus_domain(&self.domain)
    }

    pub fn url(&self) -> String {
        format!("https://www.nexusmods.com/{}/mods/{}", self.domain, self.mod_id)
    }
}

/// A folder name made from a mod's name that every operating system takes.
pub fn mod_folder_name(name: &str) -> String {
    let kept: String = name.chars().filter(|c| !c.is_control() && !r#"<>:"/\|?*"#.contains(*c)).take(80).collect();
    let kept = kept.split_whitespace().collect::<Vec<_>>().join(" ");
    let kept = kept.trim_matches(['.', ' ']);
    let base = kept.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let reserved = matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((base.starts_with("COM") || base.starts_with("LPT"))
            && base.len() == 4
            && base.ends_with(|c: char| c.is_ascii_digit()));
    match kept {
        "" => "mod".into(),
        _ if reserved => format!("_{kept}"),
        _ => kept.into(),
    }
}

/// Whether a mod's target folder stays inside the game's folder on every
/// operating system: relative, no `..` or `.` segments, no backslashes,
/// colons or control characters. Empty means the install folder itself.
pub fn is_safe_target_dir(dir: &str) -> bool {
    dir.is_empty()
        || (!dir.starts_with('/')
            && !dir.ends_with('/')
            && !dir.chars().any(|c| c == '\\' || c == ':' || c.is_control())
            && dir.split('/').all(|part| !part.is_empty() && part != "." && part != ".."))
}

#[cfg(test)]
mod mod_tests {
    use super::*;

    #[test]
    fn target_dirs() {
        assert!(is_safe_target_dir(""));
        assert!(is_safe_target_dir("Data"));
        assert!(is_safe_target_dir("Data/Textures"));
        assert!(!is_safe_target_dir("/Data"));
        assert!(!is_safe_target_dir("Data/"));
        assert!(!is_safe_target_dir("../Windows"));
        assert!(!is_safe_target_dir("Data/../.."));
        assert!(!is_safe_target_dir("Data\\..\\.."));
        assert!(!is_safe_target_dir("C:/Windows"));
        assert!(!is_safe_target_dir("./Data"));
    }

    #[test]
    fn folder_names_work_everywhere() {
        assert_eq!(mod_folder_name("VRO"), "VRO");
        assert_eq!(mod_folder_name(" X4: Better  AI / UI?. "), "X4 Better AI UI");
        assert_eq!(mod_folder_name("../.."), "mod");
        assert_eq!(mod_folder_name("con"), "_con");
        assert_eq!(mod_folder_name("Com1.zip"), "_Com1.zip");
        assert_eq!(mod_folder_name("Combat"), "Combat");
        assert!(is_safe_target_dir(&mod_folder_name("a\\..\\b")));
    }

    #[test]
    fn mod_settings_are_cleaned() {
        let typed = |folder: &str, domain: &str| ModSettings {
            folder: folder.into(),
            own_folder: true,
            nexus_domain: Some(domain.into()),
        };
        let cleaned = typed("\\extensions\\", " X4Foundations ").cleaned().unwrap();
        assert_eq!((cleaned.folder.as_str(), cleaned.nexus_domain.as_deref()), ("extensions", Some("x4foundations")));
        assert_eq!(typed("", " ").cleaned().unwrap().nexus_domain, None);
        assert!(typed("../x", "").cleaned().is_err());
        assert!(typed("", "x4/../users").cleaned().is_err());
    }

    #[test]
    fn launch_specs_are_cleaned() {
        let typed =
            LaunchSpec { exe: " .\\bin\\skse64_loader.exe ".into(), args: " -x ".into(), working_dir: "/bin/".into() };
        assert_eq!(
            typed.cleaned().unwrap(),
            LaunchSpec { exe: "bin/skse64_loader.exe".into(), args: "-x".into(), working_dir: "bin".into() }
        );
        for bad in ["", "../x.exe", "C:/Windows/x.exe", "bin/../../x.exe"] {
            assert!(LaunchSpec { exe: bad.into(), ..Default::default() }.cleaned().is_err(), "{bad}");
        }
        let newline = LaunchSpec { exe: "a.exe".into(), args: "-a\n-b".into(), working_dir: String::new() };
        assert!(newline.cleaned().is_err());
        let long = LaunchSpec { exe: "a.exe".into(), args: "x".repeat(MAX_ARGS_LEN + 1), working_dir: String::new() };
        assert!(long.cleaned().is_err());

        // Working folder: empty is the program's folder, "." the game's.
        let dir =
            |d: &str| LaunchSpec { exe: "bin/a.exe".into(), working_dir: d.into(), ..Default::default() }.cleaned();
        for (typed, kept) in [("", ""), ("  ", ""), (".", "."), ("./", "."), ("/", "."), (".\\", "."), ("./bin", "bin")]
        {
            assert_eq!(dir(typed).unwrap().working_dir, kept, "{typed:?}");
        }
        assert!(dir("..").is_err() && dir("bin/..").is_err());
    }

    #[test]
    fn installer_overrides_are_cleaned() {
        let file = InstallerOverride {
            mode: InstallerMode::File,
            path: Some("\\Game\\install_game.exe".into()),
            kind: InstallerType::Inno,
            args: Some("  ".into()),
            ok_codes: vec![5, 0, 0xC000041D, 5],
            then: vec![],
        };
        let cleaned = file.cleaned().unwrap();
        assert_eq!(cleaned.path.as_deref(), Some("Game/install_game.exe"));
        assert_eq!(cleaned.args, None);
        assert_eq!(cleaned.ok_codes, [5, 0xC000041D]);
        assert!(InstallerOverride { mode: InstallerMode::File, ..Default::default() }.cleaned().is_err());
        let portable = InstallerOverride {
            mode: InstallerMode::Portable,
            path: Some("x.exe".into()),
            kind: InstallerType::Msi,
            args: Some("/x".into()),
            ok_codes: vec![5],
            then: vec![InstallerStep { path: "patch.exe".into(), ..Default::default() }],
        };
        let portable = portable.cleaned().unwrap();
        assert!(portable.then.is_empty() && portable.ok_codes.is_empty());
        assert_eq!(portable.mode, InstallerMode::Portable);
        assert_eq!((portable.path, portable.kind, portable.args), (None, InstallerType::Auto, None));
        // Installers after the first are checked the same way.
        let step = |path: &str, args: Option<&str>| InstallerStep {
            path: path.into(),
            kind: InstallerType::Nsis,
            args: args.map(Into::into),
            ok_codes: vec![7],
        };
        let with = |then: Vec<InstallerStep>| InstallerOverride {
            mode: InstallerMode::File,
            path: Some("setup.exe".into()),
            then,
            ..Default::default()
        };
        let cleaned =
            with(vec![step(".\\Patches\\p1.exe", Some(" ")), step("mod.exe", Some(" /S "))]).cleaned().unwrap();
        assert_eq!(cleaned.then, vec![step("Patches/p1.exe", None), step("mod.exe", Some("/S"))]);
        let err = with(vec![step("ok.exe", None), step("../x.exe", None)]).cleaned().unwrap_err();
        assert!(err.contains("installer 3"), "{err}");
        assert!(with(vec![step("ok.exe", Some("a\nb"))]).cleaned().unwrap_err().contains("installer 2"));
        assert!(with(vec![step("ok.exe", None); MAX_EXTRA_INSTALLERS + 1]).cleaned().is_err());
        let many = InstallerStep { ok_codes: (1..=MAX_OK_CODES as u32 + 1).collect(), ..step("ok.exe", None) };
        assert!(with(vec![many]).cleaned().unwrap_err().contains("installer 2"));
        // Repeats don't count towards the limit.
        let full: Vec<u32> = (1..=MAX_OK_CODES as u32).collect();
        assert_eq!(clean_ok_codes(&[full.clone(), full.clone(), vec![0]].concat()).unwrap(), full);
        // Older servers and web UIs don't send these fields.
        let old: InstallerOverride = serde_json::from_str(r#"{"mode":"file","path":"setup.exe"}"#).unwrap();
        assert!(old.then.is_empty() && old.ok_codes.is_empty());
        // Old servers send no installer field.
        let detail: InstallOptions = serde_json::from_str("{}").unwrap();
        assert!(detail.installer.is_default() && detail.launch.is_none());
    }
}
