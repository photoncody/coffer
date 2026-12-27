//! Which installers of an extracted archive to run, and in which order: the
//! game's own first, then patches, add-ons and mods that come with it.
//!
//! An archive can also hold installers that must *not* run: the same game
//! for another language or for 32-bit Windows, or DirectX and other
//! redistributables. So only installers that are clearly meant to come after
//! the game's are run; others are listed for the user in
//! [`InstallPlan::skipped`].

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use coffer_core::api::{InstallerMode, InstallerOverride, InstallerType, clean_relative_path};
use coffer_core::filename::GameKind;

use super::detect::{Installer, InstallerKind, content_root, executable_candidates, sniff_exe};

/// One installer to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    /// Its path inside the archive, without the archive's wrapper folder.
    pub label: String,
    pub installer: Installer,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstallPlan {
    /// The installers to run, in order. Empty for a portable game.
    pub steps: Vec<Step>,
    /// Installers that were found but are not run.
    pub skipped: Vec<String>,
}

/// What an installer that comes after the game's own is, in the order they
/// are installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Stage {
    Expansion,
    Patch,
    Mod,
}

const EXPANSION_WORDS: &[&str] = &["dlc", "dlcs", "addon", "addons", "expansion", "expansions"];
const PATCH_WORDS: &[&str] =
    &["patch", "patches", "update", "updates", "upgrade", "hotfix", "hotfixes", "bugfix", "fix", "fixes"];
const MOD_WORDS: &[&str] = &["mod", "mods", "modpack"];
/// Folders named only this hold several installers, not one and its data.
const COLLECTION_WORDS: &[&str] =
    &["dlc", "dlcs", "addons", "expansions", "patches", "updates", "hotfixes", "fixes", "mods"];
/// Folders that hold what the installer next to them needs.
const DATA_WORDS: &[&str] = &["data", "files", "bin", "support", "tools", "resources"];
const SETUP_WORDS: &[&str] = &["setup", "install", "installer"];
/// Programs that only have "patch" or "update" in their name.
const TOOL_WORDS: &[&str] = &["launcher", "loader", "manager", "editor", "viewer", "notes", "server"];
/// Words that tell two editions of the same installer apart.
const VARIANT_WORDS: &[&str] = &[
    "english",
    "german",
    "deutsch",
    "french",
    "francais",
    "spanish",
    "espanol",
    "italian",
    "italiano",
    "polish",
    "polski",
    "russian",
    "portuguese",
    "brazilian",
    "czech",
    "hungarian",
    "turkish",
    "dutch",
    "swedish",
    "japanese",
    "chinese",
    "korean",
    "en",
    "de",
    "fr",
    "es",
    "it",
    "pl",
    "ru",
    "pt",
    "br",
    "cz",
    "nl",
    "jp",
    "ja",
    "cn",
    "zh",
    "kr",
    "ko",
    "multi",
    "demo",
    "server",
];
/// Words in installer names that say nothing about what is installed.
const FILLER_WORDS: &[&str] = &["win", "windows", "gog", "galaxy", "ver", "version", "build", "rc", "beta", "alpha"];
/// Folders and files that come along with many games and are never a step.
const IGNORED: &[&str] = &[
    "redist",
    "directx",
    "dxsetup",
    "dxwebsetup",
    "dotnet",
    "ndp4",
    "physx",
    "oalinst",
    "openal",
    "prereq",
    "unins",
    "xnafx",
];
const ARCH_64: &[&str] = &["x86_64", "x86-64", "amd64", "64bit", "64-bit", "win64", "x64"];
const ARCH_32: &[&str] = &["32bit", "32-bit", "win32", "x86"];

/// How deep to look: `Mods/Some Mod/setup.exe` is two folders down.
const MAX_DEPTH: usize = 2;
const MAX_SKIPPED: usize = 10;

fn is_any(word: &str, list: &[&str]) -> bool {
    list.contains(&word)
}

/// The text without markers such as `x64` or `32bit`.
fn without_arch(text: &str) -> String {
    let mut text = text.to_string();
    for marker in ARCH_64.iter().chain(ARCH_32) {
        // ASCII lowercase keeps every byte position.
        while let Some(at) = text.to_ascii_lowercase().find(marker) {
            text.replace_range(at..at + marker.len(), " ");
        }
    }
    text
}

fn is_32bit(name: &str) -> bool {
    let mut name = name.to_ascii_lowercase();
    for marker in ARCH_64 {
        name = name.replace(marker, " ");
    }
    ARCH_32.iter().any(|m| name.contains(m))
}

/// The words in a name, in lower case: `GamePatch_1.2` is `game`, `patch`.
fn words(text: &str) -> Vec<String> {
    let chars: Vec<char> = without_arch(text).chars().collect();
    let mut found: Vec<String> = Vec::new();
    let mut current = String::new();
    for (i, &c) in chars.iter().enumerate() {
        let starts_word = c.is_uppercase()
            && i > 0
            && (chars[i - 1].is_lowercase()
                // The "P" in "HDPatch".
                || (chars[i - 1].is_uppercase() && chars.get(i + 1).is_some_and(|n| n.is_lowercase())));
        if (!c.is_alphabetic() || starts_word) && !current.is_empty() {
            found.push(std::mem::take(&mut current));
        }
        if c.is_alphabetic() {
            current.extend(c.to_lowercase());
        }
    }
    if !current.is_empty() {
        found.push(current);
    }
    found
}

/// The numbers in a name: `patch_1.9_to_1.10` is 1, 9, 1, 10.
fn numbers(text: &str) -> Vec<u64> {
    without_arch(text)
        .split(|c: char| !c.is_ascii_digit())
        .filter(|n| !n.is_empty())
        .map(|n| n.parse().unwrap_or(u64::MAX))
        .collect()
}

/// Sorts names the way people do: "Patch 2" before "Patch 10".
fn natural(text: &str) -> Vec<(u64, String)> {
    let mut parts: Vec<(u64, String)> = Vec::new();
    let mut rest = text.to_lowercase();
    while !rest.is_empty() {
        let digits = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
        let number = if digits == 0 { 0 } else { rest[..digits].parse().unwrap_or(u64::MAX) };
        rest.drain(..digits);
        let text = rest.find(|c: char| c.is_ascii_digit()).unwrap_or(rest.len());
        parts.push((number, rest.drain(..text).collect()));
    }
    parts
}

/// The position a name starts with, and the rest of it: `2. Patch`,
/// `02_patch`, or just `2`. A version such as `1.0` is not a position.
fn position(name: &str) -> (Option<u64>, &str) {
    let digits = name.find(|c: char| !c.is_ascii_digit()).unwrap_or(name.len());
    if digits == 0 || digits > 2 {
        return (None, name);
    }
    let rest = &name[digits..];
    let after = rest.trim_start_matches([' ', '.', '_', '-', ')']);
    let separated = rest.is_empty() || (after.len() < rest.len() && !after.starts_with(|c: char| c.is_ascii_digit()));
    if separated { (name[..digits].parse().ok(), after) } else { (None, name) }
}

/// Sorts what may be the game's installer by position. Numbering starts with
/// the game, so a 1 goes before names without a number, and those before a 2:
/// next to `2. Textures`, the game is in `Game`.
fn game_rank(name: &str) -> u64 {
    match position(name).0 {
        Some(n) if n <= 1 => n,
        Some(n) => n + 1,
        None => 2,
    }
}

/// Whether a folder is `Mods`, `2. Patches` or the like.
fn is_collection(folder: &str) -> bool {
    let words = words(folder);
    !words.is_empty() && (words.iter().all(|w| is_any(w, COLLECTION_WORDS)) || words == ["add", "ons"])
}

fn folder_name(dir: &Path) -> String {
    dir.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// An `.exe` or `.msi` in the archive.
#[derive(Debug, Clone)]
struct Candidate {
    path: PathBuf,
    /// Relative to the content root, forward slashes.
    label: String,
    stem: String,
    msi: bool,
}

impl Candidate {
    fn folders(&self) -> Vec<&str> {
        let mut parts: Vec<&str> = self.label.split('/').collect();
        parts.pop();
        parts
    }

    fn folder(&self) -> &Path {
        self.path.parent().unwrap_or(&self.path)
    }

    /// The position in the name of its top folder, or in its own.
    fn position(&self) -> Option<u64> {
        position(self.folders().first().unwrap_or(&self.stem.as_str())).0
    }

    /// Named like a game's installer: `setup*` or `install*`.
    fn starts_with_setup(&self) -> bool {
        let name = position(&self.stem).1.to_lowercase();
        name.starts_with("setup") || name.starts_with("install")
    }

    fn mentions_setup(&self) -> bool {
        self.starts_with_setup() || words(&self.stem).iter().any(|w| is_any(w, SETUP_WORDS))
    }

    fn kind(&self) -> InstallerKind {
        if self.msi { InstallerKind::Msi } else { sniff_exe(&self.path) }
    }

    fn step(&self) -> Step {
        Step { label: self.label.clone(), installer: Installer::new(self.path.clone(), self.kind()) }
    }

    /// The words that say what is installed.
    fn subject(&self) -> Vec<String> {
        words(&self.stem).into_iter().filter(|w| w.chars().count() > 1 && !is_any(w, FILLER_WORDS)).collect()
    }
}

struct Archive {
    root: PathBuf,
    candidates: Vec<Candidate>,
    /// Folders that hold `.bin` files.
    with_bins: HashSet<PathBuf>,
    /// Words of the game's title, which say nothing about an installer: the
    /// setup of "Garry's Mod" is not a mod.
    title: Vec<String>,
}

impl Archive {
    fn read(extracted: &Path, title: &str) -> Self {
        let root = content_root(extracted);
        let mut archive =
            Archive { candidates: Vec::new(), with_bins: HashSet::new(), title: words(title), root: root.clone() };
        let mut folders = vec![(root, String::new(), 0)];
        while let Some((dir, prefix, depth)) = folders.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else { continue };
            for entry in entries.filter_map(Result::ok) {
                let (Ok(file_type), path) = (entry.file_type(), entry.path()) else { continue };
                let name = entry.file_name().to_string_lossy().into_owned();
                let lower = name.to_lowercase();
                if IGNORED.iter().any(|i| lower.contains(i)) {
                    continue;
                }
                if file_type.is_dir() {
                    if depth < MAX_DEPTH {
                        folders.push((path, format!("{prefix}{name}/"), depth + 1));
                    }
                } else if file_type.is_file() {
                    if lower.ends_with(".bin") {
                        archive.with_bins.insert(dir.clone());
                    } else if lower.ends_with(".exe") || lower.ends_with(".msi") {
                        archive.candidates.push(Candidate {
                            path,
                            label: format!("{prefix}{name}"),
                            stem: name[..name.len() - 4].to_string(),
                            msi: lower.ends_with(".msi"),
                        });
                    }
                }
            }
        }
        archive.candidates.sort_by_cached_key(|c| natural(&c.label));
        archive
    }

    /// What a file or folder name says it is.
    fn stage(&self, name: &str) -> Option<Stage> {
        let words: Vec<String> = words(name).into_iter().filter(|w| !self.title.contains(w)).collect();
        let has = |list: &[&str]| words.iter().any(|w| is_any(w, list));
        if has(EXPANSION_WORDS) || words.windows(2).any(|w| w[0] == "add" && w[1] == "on") {
            Some(Stage::Expansion)
        } else if has(PATCH_WORDS) {
            Some(Stage::Patch)
        } else if has(MOD_WORDS) {
            Some(Stage::Mod)
        } else {
            None
        }
    }

    fn in_folder(&self, dir: &Path) -> Vec<&Candidate> {
        self.candidates.iter().filter(|c| c.folder() == dir).collect()
    }

    /// The game's installer in one folder: an `.exe` whose name starts with
    /// `setup` or `install`, the only `.exe` next to `.bin` data files
    /// (GOG's layout), or an `.msi`. Patches and the like are only taken
    /// when there is nothing else.
    fn main_in(&self, dir: &Path) -> Option<&Candidate> {
        let (msis, exes): (Vec<_>, Vec<_>) = self.in_folder(dir).into_iter().partition(|c| c.msi);
        let staged = |c: &Candidate| self.stage(&c.stem).is_some();
        // The shortest name is the game; "setup_game_bonus_quest" an extra.
        let named =
            exes.iter().copied().filter(|c| c.starts_with_setup()).min_by_key(|c| {
                (staged(c), game_rank(&c.stem), c.subject().len(), is_32bit(&c.stem), natural(&c.stem))
            });
        let msi = msis.into_iter().min_by_key(|c| (staged(c), game_rank(&c.stem), is_32bit(&c.stem), natural(&c.stem)));
        if let Some(found) = named {
            // `1_game.msi` comes before `2_setup_mod.exe`.
            let numbered_first = |m: &&Candidate| {
                !staged(m) && matches!((position(&m.stem).0, position(&found.stem).0), (Some(m), Some(f)) if m < f)
            };
            return msi.filter(numbered_first).or(Some(found));
        }
        if self.with_bins.contains(dir) {
            let plain: Vec<&Candidate> = exes.iter().copied().filter(|c| !staged(c)).collect();
            match (exes.as_slice(), plain.as_slice()) {
                ([only], _) => return Some(only),
                // Next to a patch, make sure it isn't a portable game.
                (_, [only]) if only.kind() != InstallerKind::Unknown => return Some(only),
                _ => {}
            }
        }
        msi
    }

    /// The game's installer: next to the archive's other files or, when no
    /// program is there, in one of its folders.
    fn main(&self) -> Option<&Candidate> {
        if !self.in_folder(&self.root).is_empty() {
            return self.main_in(&self.root);
        }
        let mut folders: Vec<&str> = self.candidates.iter().filter_map(|c| c.folders().first().copied()).collect();
        folders.dedup();
        folders.retain(|f| self.stage(f).is_none());
        let named_like_the_game =
            |folder: &str| words(folder).iter().any(|w| is_any(w, &["game", "base", "main"]) || self.title.contains(w));
        folders
            .into_iter()
            .filter_map(|f| self.main_in(&self.root.join(f)).map(|c| (f, c)))
            .min_by_key(|(f, _)| (game_rank(f), !named_like_the_game(f), natural(f)))
            .map(|(_, c)| c)
    }

    /// Whether `c` installs something on top of what `main` installs, and
    /// what. The outer `None` means it doesn't, or that it isn't clear.
    fn follows(&self, c: &Candidate, main: &Candidate) -> Option<Option<Stage>> {
        let beside_main = c.folder() == main.folder();
        let own = self.stage(&c.stem);
        // Folders below the game's installer, or from the top.
        let below = c.path.strip_prefix(main.folder()).ok().filter(|_| !beside_main);
        let inner = below.and_then(|p| p.components().next()).map(|p| p.as_os_str().to_string_lossy().into_owned());
        let by_folder =
            inner.as_deref().and_then(|f| self.stage(f)).or_else(|| c.folders().first().and_then(|f| self.stage(f)));

        let comes_later = matches!((main.position(), c.position()), (Some(m), Some(n)) if n > m);
        let stage = if by_folder.is_some() {
            by_folder
        } else if beside_main || c.folder() == self.root {
            own.or_else(|| self.extends(c, main).then_some(Stage::Expansion))
        } else {
            None
        };
        if stage.is_none() && !comes_later {
            return None;
        }
        let tool = words(&c.stem).iter().any(|w| is_any(w, TOOL_WORDS));
        let named = c.mentions_setup() || (own == Some(Stage::Patch) && !tool);
        (c.msi || named || c.kind() != InstallerKind::Unknown).then_some(stage)
    }

    /// GOG names an add-on after its game: `setup_game_blood_and_wine_1.0`
    /// next to `setup_game_1.0`.
    fn extends(&self, c: &Candidate, main: &Candidate) -> bool {
        let (game, other) = (main.subject(), c.subject());
        game.len() >= 2
            && game[0] == "setup"
            && other.len() > game.len()
            && other.starts_with(&game)
            && !other[game.len()..].iter().any(|w| is_any(w, VARIANT_WORDS))
            && main.kind() == InstallerKind::Inno
            && c.kind() == InstallerKind::Inno
    }

    fn plan(&self, main: &Candidate) -> InstallPlan {
        let others = || self.candidates.iter().filter(|c| c.path != main.path);
        // A setup.exe often just starts the .msi next to it, unless that has a
        // number of its own.
        let started_by_exe = |c: &Candidate| {
            c.msi
                && position(&c.stem).0.is_none()
                && self.stage(&c.stem).is_none()
                && self.in_folder(c.folder()).iter().any(|o| !o.msi && o.mentions_setup())
        };

        let mut follow: Vec<(&Candidate, Option<Stage>)> = others()
            .filter(|c| !started_by_exe(c))
            .filter_map(|c| self.follows(c, main).map(|stage| (c, stage)))
            .collect();
        // Any of these that is left out below is listed as skipped.
        let found: HashSet<&Path> = follow.iter().map(|(c, _)| c.path.as_path()).collect();
        // What lies in folders below another step's installer is its data,
        // but `Mods` can hold both `mod_setup.exe` and `Other Mod/setup.exe`.
        let folders: Vec<PathBuf> = follow.iter().map(|(c, _)| c.folder().to_path_buf()).collect();
        follow.retain(|(c, _)| {
            let is_data = words(&folder_name(c.folder())).iter().any(|w| is_any(w, DATA_WORDS));
            !folders.iter().any(|f| {
                c.folder() != f
                    && c.folder().starts_with(f)
                    && *f != self.root
                    && f != main.folder()
                    && (is_data || !is_collection(&folder_name(f)))
            })
        });
        let numbered = main.position().is_some();
        follow.sort_by_cached_key(|(c, stage)| {
            let position = if numbered { c.position().unwrap_or(u64::MAX) } else { 0 };
            (position, *stage, numbers(&c.label), is_32bit(&c.label), natural(&c.label))
        });
        // One edition of each: not both 64-bit and 32-bit, or every language.
        let mut editions = HashSet::new();
        follow.retain(|(c, _)| {
            let words: Vec<String> = words(&c.stem).into_iter().filter(|w| !is_any(w, VARIANT_WORDS)).collect();
            editions.insert((c.folder().to_path_buf(), c.msi, words, numbers(&c.stem)))
        });

        let runs: HashSet<&Path> = follow.iter().map(|(c, _)| c.path.as_path()).collect();
        let skipped = others()
            .filter(|c| !runs.contains(c.path.as_path()))
            .filter(|c| {
                if found.contains(c.path.as_path()) {
                    true
                } else if c.folders().len() > 1 {
                    false
                } else if c.msi {
                    main.msi && !started_by_exe(c)
                } else {
                    c.mentions_setup() || self.stage(&c.stem) == Some(Stage::Patch)
                }
            })
            .map(|c| c.label.clone())
            .take(MAX_SKIPPED)
            .collect();
        InstallPlan {
            steps: std::iter::once(main).chain(follow.into_iter().map(|(c, _)| c)).map(Candidate::step).collect(),
            skipped,
        }
    }
}

/// Finds the game's installer in an extracted archive and those to run after
/// it. No steps when there is none: the game is portable.
fn detect(extracted: &Path, kind: GameKind, title: &str) -> InstallPlan {
    let archive = Archive::read(extracted, title);
    let Some(main) = archive.main() else { return InstallPlan::default() };
    let plan = archive.plan(main);
    // An installer in a folder of its own may just be a tool that a portable
    // game brings, unless there is nothing else or the file name says so.
    if main.folder() != archive.root && kind != GameKind::WindowsSetup {
        let known: HashSet<&str> =
            plan.steps.iter().map(|s| s.label.as_str()).chain(plan.skipped.iter().map(String::as_str)).collect();
        if executable_candidates(&archive.root, "").iter().any(|exe| !known.contains(exe.as_str())) {
            return InstallPlan::default();
        }
    }
    plan
}

/// A file an admin named, with their settings.
fn named_step(
    extracted: &Path,
    path: &str,
    kind: InstallerType,
    args: Option<&str>,
    ok_codes: &[u32],
) -> Result<Step, String> {
    let label = clean_relative_path(path)
        .filter(|p| !p.is_empty())
        .ok_or("The installer set for this game has no valid path. Ask an admin to fix it.")?;
    // The path may include the archive's wrapper folder or not.
    let path = [extracted.to_path_buf(), content_root(extracted)]
        .iter()
        .map(|base| base.join(&label))
        .find(|p| p.is_file())
        .ok_or_else(|| {
            format!("The installer set for this game, {label}, is not in the archive. Ask an admin to fix it.")
        })?;
    let found = if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("msi")) {
        InstallerKind::Msi
    } else {
        sniff_exe(&path)
    };
    let mut step = Step { label, installer: Installer::new(path, found) };
    customize(&mut step.installer, kind, args, ok_codes);
    Ok(step)
}

fn customize(installer: &mut Installer, kind: InstallerType, args: Option<&str>, ok_codes: &[u32]) {
    // Interactive keeps the kind: an MSI still needs msiexec.
    match kind {
        InstallerType::Auto => {}
        InstallerType::Inno => installer.kind = InstallerKind::Inno,
        InstallerType::Nsis => installer.kind = InstallerKind::Nsis,
        InstallerType::Msi => installer.kind = InstallerKind::Msi,
        InstallerType::Interactive => installer.interactive = true,
    }
    installer.custom_args = args.filter(|a| !a.trim().is_empty()).map(String::from);
    installer.ok_codes = ok_codes.to_vec();
}

/// What to run for an extracted archive, following what an admin set for the
/// game. A plan without steps installs it as a portable game. Fails when the
/// admin named a file that isn't in the archive.
pub fn plan_install(
    extracted: &Path,
    kind: GameKind,
    title: &str,
    over: &InstallerOverride,
) -> Result<InstallPlan, String> {
    match over.mode {
        InstallerMode::Portable => Ok(InstallPlan::default()),
        InstallerMode::Auto => {
            if matches!(kind, GameKind::WindowsPortable | GameKind::LinuxPortable) {
                return Ok(InstallPlan::default());
            }
            let mut plan = detect(extracted, kind, title);
            if let Some(main) = plan.steps.first_mut() {
                customize(&mut main.installer, over.kind, over.args.as_deref(), &over.ok_codes);
            }
            Ok(plan)
        }
        // Exactly the files the admin listed. All are looked up first, so a
        // wrong path stops the install before anything ran.
        InstallerMode::File => {
            let path = over.path.as_deref().unwrap_or_default();
            let mut steps = vec![named_step(extracted, path, over.kind, over.args.as_deref(), &over.ok_codes)?];
            for s in &over.then {
                steps.push(named_step(extracted, &s.path, s.kind, s.args.as_deref(), &s.ok_codes)?);
            }
            Ok(InstallPlan { steps, skipped: Vec::new() })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use coffer_core::api::InstallerStep;

    const INNO: &[u8] = b"MZ Inno Setup";
    const NSIS: &[u8] = b"MZ Nullsoft";
    const PLAIN: &[u8] = b"MZ";

    fn archive(files: &[(&str, &[u8])]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (path, bytes) in files {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
        dir
    }

    fn labels(plan: &InstallPlan) -> Vec<&str> {
        plan.steps.iter().map(|s| s.label.as_str()).collect()
    }

    fn auto(title: &str, kind: GameKind, files: &[(&str, &[u8])]) -> InstallPlan {
        plan_install(archive(files).path(), kind, title, &InstallerOverride::default()).unwrap()
    }

    /// Checks the detected steps and the ones left out.
    fn check(title: &str, files: &[(&str, &[u8])], steps: &[&str], skipped: &[&str]) {
        let plan = auto(title, GameKind::Unknown, files);
        assert_eq!(labels(&plan), steps, "steps");
        assert_eq!(plan.skipped, skipped, "skipped");
    }

    #[test]
    fn reads_names() {
        assert_eq!(words("GamePatch1.02_x64"), ["game", "patch"]);
        assert_eq!(words("HDPatch-(64bit)"), ["hd", "patch"]);
        assert_eq!(numbers("patch_1.9_to_1.10_(x64)"), [1, 9, 1, 10]);
        assert_eq!(position("02 - Patch"), (Some(2), "Patch"));
        assert_eq!(position("2"), (Some(2), ""));
        for plain in ["1.0", "4x4 setup", "2017 setup", "setup", ""] {
            assert_eq!(position(plain), (None, plain));
        }
        assert!(natural("Patch 2") < natural("patch 10"));
        assert!(is_32bit("setup_x86") && !is_32bit("setup_x86_64") && !is_32bit("setup"));
    }

    #[test]
    fn a_single_installer_is_a_plan_of_one() {
        let gog = "Hollow Knight/setup_hollow_knight_1.5.78_(64bit)_(12345)";
        let files = [(&*format!("{gog}.exe"), INNO), (&*format!("{gog}-1.bin"), b"d" as &[u8])];
        let plan = auto("Hollow Knight", GameKind::Unknown, &files);
        assert_eq!(labels(&plan), ["setup_hollow_knight_1.5.78_(64bit)_(12345).exe"]);
        assert_eq!(plan.steps[0].installer.kind, InstallerKind::Inno);
        assert!(plan.skipped.is_empty());

        check("X", &[("x_installer.exe", NSIS), ("x_installer-1.bin", b"d")], &["x_installer.exe"], &[]);
        check("X", &[("Game.msi", b"msi")], &["Game.msi"], &[]);
        // The word in the title doesn't make it a mod, nor does "hotfix" in
        // the only installer there is.
        check("Garry's Mod", &[("setup_garrys_mod.exe", INNO)], &["setup_garrys_mod.exe"], &[]);
        check("X", &[("setup_x_1.2_hotfix.exe", INNO)], &["setup_x_1.2_hotfix.exe"], &[]);
    }

    #[test]
    fn portable_games_have_no_steps() {
        check("Celeste", &[("Celeste.exe", PLAIN), ("Content/data.pak", b"d")], &[], &[]);
        check("X", &[("bin/game.exe", PLAIN), ("Support/setup.exe", PLAIN)], &[], &[]);
        check("X", &[("X.exe", PLAIN), ("Patches/patch_1.1.exe", INNO)], &[], &[]);
        check("X", &[("data/x.pak", b"d"), ("_CommonRedist/vcredist/setup.exe", PLAIN)], &[], &[]);
        let files: &[(&str, &[u8])] = &[("setup.exe", INNO), ("patch.exe", INNO)];
        assert!(auto("X", GameKind::WindowsPortable, files).steps.is_empty());
        // A game with .bin data and an updater, not an installer with a patch.
        check("X", &[("X.exe", PLAIN), ("data.bin", b"d"), ("update.exe", PLAIN)], &[], &[]);
        check("X", &[("X.exe", INNO), ("X-1.bin", b"d"), ("update.exe", PLAIN)], &["X.exe", "update.exe"], &[]);
        check("Crash", &[("setup_crash.exe", INNO)], &["setup_crash.exe"], &[]);
    }

    #[test]
    fn patches_run_in_version_order() {
        check(
            "Some Game",
            &[
                ("patch_some_game_1.10_to_1.11.exe", INNO),
                ("patch_some_game_1.9_to_1.10.exe", INNO),
                ("setup_some_game_1.9.exe", INNO),
                ("setup_some_game_1.9-1.bin", b"d"),
            ],
            &["setup_some_game_1.9.exe", "patch_some_game_1.9_to_1.10.exe", "patch_some_game_1.10_to_1.11.exe"],
            &[],
        );
        // In a folder, with names that only the installer type gives away,
        // or with a window of their own.
        check(
            "X",
            &[
                ("setup.exe", PLAIN),
                ("Updates/X 1.2.exe", NSIS),
                ("Updates/X 1.1.exe", INNO),
                ("Updates/readme.exe", PLAIN),
                ("Hotfix 3.exe", PLAIN),
            ],
            &["setup.exe", "Updates/X 1.1.exe", "Updates/X 1.2.exe", "Hotfix 3.exe"],
            &[],
        );
    }

    #[test]
    fn add_ons_come_before_patches_and_mods_last() {
        check(
            "Game",
            &[
                ("setup.exe", INNO),
                ("Mods/Better Trees/setup.exe", NSIS),
                ("Mods/Better Trees/data/patch.exe", INNO),
                ("Mods/loader.exe", PLAIN),
                ("Patch 1.1.exe", PLAIN),
                ("Update Launcher.exe", PLAIN),
                ("DLC/setup_dlc1.exe", INNO),
                ("DLC/setup_dlc2.exe", INNO),
            ],
            &["setup.exe", "DLC/setup_dlc1.exe", "DLC/setup_dlc2.exe", "Patch 1.1.exe", "Mods/Better Trees/setup.exe"],
            &["Update Launcher.exe"],
        );
        // GOG's add-ons don't say what they are, but carry the game's name.
        check(
            "The Witcher",
            &[
                ("setup_witcher_blood_and_wine_1.31.exe", INNO),
                ("setup_witcher_1.31.exe", INNO),
                ("setup_witcher_german_1.31.exe", INNO),
            ],
            &["setup_witcher_1.31.exe", "setup_witcher_blood_and_wine_1.31.exe"],
            &["setup_witcher_german_1.31.exe"],
        );
    }

    #[test]
    fn a_folder_of_several_installers() {
        // Directly in the folder and in folders of their own.
        check(
            "X",
            &[
                ("setup.exe", INNO),
                ("Mods/fast_travel_setup.exe", INNO),
                ("Mods/Better Trees/setup.exe", NSIS),
                ("Patches/patch_1.1.exe", INNO),
                ("Patches/1.2/setup.exe", INNO),
            ],
            &[
                "setup.exe",
                "Patches/patch_1.1.exe",
                "Patches/1.2/setup.exe",
                "Mods/Better Trees/setup.exe",
                "Mods/fast_travel_setup.exe",
            ],
            &[],
        );
        // What belongs to another installer is not run, but listed.
        check(
            "X",
            &[
                ("setup.exe", INNO),
                ("Mods/setup.exe", INNO),
                ("Mods/data/setup.exe", INNO),
                ("Patch 1.1/patch.exe", INNO),
                ("Patch 1.1/extra/tool.exe", NSIS),
            ],
            &["setup.exe", "Patch 1.1/patch.exe", "Mods/setup.exe"],
            &["Mods/data/setup.exe", "Patch 1.1/extra/tool.exe"],
        );
        // So is another edition, however deep it is.
        check(
            "X",
            &[("setup.exe", INNO), ("Mods/Trees/trees_x64.exe", INNO), ("Mods/Trees/trees_x86.exe", INNO)],
            &["setup.exe", "Mods/Trees/trees_x64.exe"],
            &["Mods/Trees/trees_x86.exe"],
        );
    }

    #[test]
    fn numbering_starts_with_the_game() {
        // Something without a number doesn't take the game's place.
        check(
            "X",
            &[
                ("Bonus/setup.exe", INNO),
                ("1. Game/setup.exe", INNO),
                ("2. HD Textures/setup.exe", INNO),
                ("3. Patch/patch.exe", INNO),
            ],
            &["1. Game/setup.exe", "2. HD Textures/setup.exe", "3. Patch/patch.exe"],
            &["Bonus/setup.exe"],
        );
        check(
            "X",
            &[("setup_bonus.exe", INNO), ("01_setup_game.exe", INNO), ("02_install_textures.exe", INNO)],
            &["01_setup_game.exe", "02_install_textures.exe"],
            &["setup_bonus.exe"],
        );
        check(
            "X",
            &[("bonus.msi", b"m"), ("01_game.msi", b"m"), ("02_textures.msi", b"m")],
            &["01_game.msi", "02_textures.msi"],
            &["bonus.msi"],
        );
        // But a later number doesn't either.
        check(
            "X",
            &[("2. HD Textures/setup.exe", INNO), ("Game/setup.exe", INNO)],
            &["Game/setup.exe"],
            &["2. HD Textures/setup.exe"],
        );
        // Both types of installer, either first.
        check("X", &[("2_setup_mod.exe", INNO), ("1_game.msi", b"m")], &["1_game.msi", "2_setup_mod.exe"], &[]);
        check("X", &[("1_setup.exe", INNO), ("2_textures.msi", b"m")], &["1_setup.exe", "2_textures.msi"], &[]);
    }

    #[test]
    fn other_editions_are_not_run() {
        check("X", &[("setup_x86.exe", INNO), ("setup_x64.exe", INNO)], &["setup_x64.exe"], &["setup_x86.exe"]);
        check(
            "X",
            &[("setup.exe", INNO), ("Patch/patch_x86.exe", INNO), ("Patch/patch_x64.exe", INNO)],
            &["setup.exe", "Patch/patch_x64.exe"],
            &["Patch/patch_x86.exe"],
        );
        check("X", &[("setup.exe", PLAIN), ("X.msi", b"msi")], &["setup.exe"], &[]);
        check("X", &[("setup.exe", PLAIN), ("Bonus/setup.exe", PLAIN)], &["setup.exe"], &["Bonus/setup.exe"]);
        check(
            "X",
            &[("setup.exe", INNO), ("DirectX/DXSETUP.exe", PLAIN), ("Redist/setup.exe", PLAIN)],
            &["setup.exe"],
            &[],
        );
    }

    #[test]
    fn installers_in_folders() {
        check(
            "Cool Game",
            &[("Overhaul Mod/setup.exe", NSIS), ("Cool Game/setup.exe", INNO), ("Cool Game/patch_2.exe", INNO)],
            &["Cool Game/setup.exe", "Cool Game/patch_2.exe", "Overhaul Mod/setup.exe"],
            &[],
        );
        // Numbered folders and files give the order themselves.
        check(
            "X",
            &[
                ("1. X/setup.exe", INNO),
                ("2. HD Textures/setup.exe", PLAIN),
                ("10. Extra/setup.msi", b"m"),
                ("3. Patch/patch.exe", INNO),
            ],
            &["1. X/setup.exe", "2. HD Textures/setup.exe", "3. Patch/patch.exe", "10. Extra/setup.msi"],
            &[],
        );
        check(
            "X",
            &[("02_mod_setup.exe", INNO), ("01_setup.exe", INNO), ("03_install_sounds.exe", PLAIN)],
            &["01_setup.exe", "02_mod_setup.exe", "03_install_sounds.exe"],
            &[],
        );
        // Tagged as an installer, other programs don't make it portable.
        let files: &[(&str, &[u8])] = &[("Game/setup.exe", INNO), ("Tools/viewer.exe", PLAIN)];
        assert!(auto("X", GameKind::Unknown, files).steps.is_empty());
        assert_eq!(labels(&auto("X", GameKind::WindowsSetup, files)), ["Game/setup.exe"]);
    }

    #[test]
    fn admin_chooses_the_installers() {
        let dir = archive(&[
            ("Wrapper/setup.exe", INNO),
            ("Wrapper/patch.exe", NSIS),
            ("Wrapper/Game/install_game.exe", NSIS),
            ("Wrapper/pkg/game.msi", b"msi"),
        ]);
        let plan = |kind, over: &InstallerOverride| plan_install(dir.path(), kind, "X", over);
        let file =
            |path: &str| InstallerOverride { mode: InstallerMode::File, path: Some(path.into()), ..Default::default() };

        // Portable, even for a game tagged as an installer.
        let portable = InstallerOverride { mode: InstallerMode::Portable, ..Default::default() };
        assert!(plan(GameKind::WindowsSetup, &portable).unwrap().steps.is_empty());

        // A named file, with or without the wrapper folder, even when tagged
        // portable. Nothing else runs.
        for path in ["Game/install_game.exe", "Wrapper\\Game\\install_game.exe"] {
            let found = plan(GameKind::WindowsPortable, &file(path)).unwrap();
            assert_eq!(found.steps.len(), 1);
            assert_eq!(found.steps[0].installer.path, dir.path().join("Wrapper/Game/install_game.exe"), "{path}");
            assert_eq!(found.steps[0].installer.kind, InstallerKind::Nsis);
        }
        assert!(plan(GameKind::Unknown, &file("nope.exe")).unwrap_err().contains("nope.exe"));
        assert!(plan(GameKind::Unknown, &file("../../x.exe")).is_err());

        // Several, in the admin's order, each with its own settings.
        let step = |path: &str, kind, args: Option<&str>| InstallerStep {
            path: path.into(),
            kind,
            args: args.map(Into::into),
            ok_codes: vec![7],
        };
        let mut several = file("setup.exe");
        several.args = Some("/first".into());
        several.ok_codes = vec![5];
        several.then = vec![
            step("pkg/game.msi", InstallerType::Interactive, None),
            step("Wrapper/patch.exe", InstallerType::Auto, Some("/S")),
        ];
        let found = plan(GameKind::Unknown, &several).unwrap();
        let seen: Vec<_> = found
            .steps
            .iter()
            .map(|s| (s.label.as_str(), s.installer.kind, s.installer.interactive, s.installer.custom_args.as_deref()))
            .collect();
        assert_eq!(
            seen,
            [
                ("setup.exe", InstallerKind::Inno, false, Some("/first")),
                ("pkg/game.msi", InstallerKind::Msi, true, None),
                ("Wrapper/patch.exe", InstallerKind::Nsis, false, Some("/S")),
            ]
        );
        let codes: Vec<_> = found.steps.iter().map(|s| s.installer.ok_codes.as_slice()).collect();
        assert_eq!(codes, [&[5], &[7], &[7]]);
        several.then.push(step("gone.exe", InstallerType::Auto, None));
        assert!(plan(GameKind::Unknown, &several).unwrap_err().contains("gone.exe"));

        // With automatic detection, the settings are the game's own
        // installer's; a patch keeps Coffer's.
        let typed = InstallerOverride {
            kind: InstallerType::Interactive,
            args: Some("/lang=en".into()),
            ok_codes: vec![5],
            ..Default::default()
        };
        let found = plan(GameKind::Unknown, &typed).unwrap();
        assert_eq!(labels(&found), ["setup.exe", "patch.exe"]);
        let (main, patch) = (&found.steps[0].installer, &found.steps[1].installer);
        assert_eq!(
            (main.kind, main.interactive, main.custom_args.as_deref()),
            (InstallerKind::Inno, true, Some("/lang=en"))
        );
        assert_eq!((patch.interactive, patch.custom_args.as_deref()), (false, None));
        assert_eq!((main.ok_codes.as_slice(), patch.ok_codes.as_slice()), (&[5][..], &[][..]));
    }
}
