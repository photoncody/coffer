//! Reads game information out of archive file names.
//!
//! Coffer understands the GameVault naming convention, so an existing
//! GameVault library works without renaming anything:
//!
//! ```text
//! Hollow Knight (v1.5.78) (W_S) (EA) (NC) (2017).zip
//! ```
//!
//! | Tag         | Meaning                                          |
//! |-------------|--------------------------------------------------|
//! | `(v1.2.3)`  | Game version                                     |
//! | `(W_S)`     | Windows setup: the archive holds an installer   |
//! | `(W_P)`     | Windows portable: the archive holds the game    |
//! | `(L_S)`, `(L_P)` | The same for Linux                          |
//! | `(EA)`      | Early access                                     |
//! | `(NC)`      | No cache: the client should not keep the archive |
//! | `(2017)`    | Release year                                     |
//!
//! Every tag is optional. Square-bracket groups such as `[GOG]` are dropped
//! from the title, and any other parenthesised text stays part of it.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchiveFormat {
    Zip,
    Rar,
    #[serde(rename = "7z")]
    SevenZip,
}

impl ArchiveFormat {
    /// The format of a file, judged by its extension.
    pub fn from_file_name(name: &str) -> Option<Self> {
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".zip") {
            Some(Self::Zip)
        } else if lower.ends_with(".rar") {
            Some(Self::Rar)
        } else if lower.ends_with(".7z") {
            Some(Self::SevenZip)
        } else {
            None
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Zip => "zip",
            Self::Rar => "rar",
            Self::SevenZip => "7z",
        }
    }

    pub fn as_str(self) -> &'static str {
        self.extension()
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "zip" => Some(Self::Zip),
            "rar" => Some(Self::Rar),
            "7z" => Some(Self::SevenZip),
            _ => None,
        }
    }
}

/// What an archive contains and how the client installs it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GameKind {
    /// No tag: the client inspects the archive and decides.
    #[default]
    Unknown,
    WindowsSetup,
    WindowsPortable,
    LinuxSetup,
    LinuxPortable,
}

impl GameKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::WindowsSetup => "windows_setup",
            Self::WindowsPortable => "windows_portable",
            Self::LinuxSetup => "linux_setup",
            Self::LinuxPortable => "linux_portable",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "windows_setup" => Self::WindowsSetup,
            "windows_portable" => Self::WindowsPortable,
            "linux_setup" => Self::LinuxSetup,
            "linux_portable" => Self::LinuxPortable,
            _ => Self::Unknown,
        }
    }

    fn from_tag(tag: &str) -> Option<Self> {
        match tag.to_ascii_uppercase().as_str() {
            "W_S" => Some(Self::WindowsSetup),
            "W_P" => Some(Self::WindowsPortable),
            "L_S" => Some(Self::LinuxSetup),
            "L_P" | "L_N" => Some(Self::LinuxPortable),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedFileName {
    /// Display title: tags removed, other parenthesised text kept.
    pub title: String,
    /// Title for metadata searches: all parenthesised text removed too.
    pub search_title: String,
    pub version: Option<String>,
    pub release_year: Option<i32>,
    pub kind: GameKind,
    pub early_access: bool,
    pub no_cache: bool,
    pub format: Option<ArchiveFormat>,
}

/// Parses an archive's file name (without its folder).
pub fn parse_file_name(file_name: &str) -> ParsedFileName {
    let format = ArchiveFormat::from_file_name(file_name);
    let stem = match format {
        Some(f) => &file_name[..file_name.len() - f.extension().len() - 1],
        None => file_name,
    };

    let mut parsed = ParsedFileName {
        title: String::new(),
        search_title: String::new(),
        version: None,
        release_year: None,
        kind: GameKind::Unknown,
        early_access: false,
        no_cache: false,
        format,
    };

    let mut title = String::new();
    let mut search = String::new();
    let mut rest = stem;
    while let Some(open) = rest.find(['(', '[']) {
        let (before, from_open) = rest.split_at(open);
        title.push_str(before);
        search.push_str(before);
        let close_char = if from_open.starts_with('(') { ')' } else { ']' };
        let Some(close) = from_open.find(close_char) else {
            // Unbalanced bracket: keep the remainder as plain text.
            title.push_str(from_open);
            search.push_str(from_open);
            rest = "";
            break;
        };
        let group = &from_open[..=close];
        let inner = group[1..group.len() - 1].trim();
        rest = &from_open[close + 1..];

        if close_char == ']' {
            continue; // [GOG], [FitGirl] and the like: never part of the title.
        }
        if !apply_tag(&mut parsed, inner) {
            title.push_str(group);
        }
    }
    title.push_str(rest);
    search.push_str(rest);

    // `Some_Game_Name.zip`: treat separators as spaces when there are no spaces.
    if !title.contains(' ') && (title.contains('_') || title.contains('.')) {
        title = title.replace(['_', '.'], " ");
        search = search.replace(['_', '.'], " ");
    }

    parsed.title = collapse_whitespace(&title);
    parsed.search_title = collapse_whitespace(&search);
    if parsed.title.is_empty() {
        parsed.title = collapse_whitespace(stem);
    }
    if parsed.search_title.is_empty() {
        parsed.search_title = parsed.title.clone();
    }
    parsed
}

/// Applies a recognised tag; returns false when `inner` is not a tag.
fn apply_tag(parsed: &mut ParsedFileName, inner: &str) -> bool {
    if let Some(kind) = GameKind::from_tag(inner) {
        parsed.kind = kind;
        return true;
    }
    match inner.to_ascii_uppercase().as_str() {
        "EA" => {
            parsed.early_access = true;
            return true;
        }
        "NC" => {
            parsed.no_cache = true;
            return true;
        }
        _ => {}
    }
    let mut chars = inner.chars();
    if matches!(chars.next(), Some('v' | 'V')) && chars.next().is_some_and(|c| c.is_ascii_digit()) {
        parsed.version = Some(inner[1..].to_string());
        return true;
    }
    if inner.len() == 4 && inner.bytes().all(|b| b.is_ascii_digit()) {
        let year: i32 = inner.parse().unwrap_or(0);
        if (1950..=2100).contains(&year) {
            parsed.release_year = Some(year);
            return true;
        }
    }
    false
}

fn collapse_whitespace(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_gamevault_name() {
        let p = parse_file_name("Hollow Knight (v1.5.78) (W_S) (EA) (NC) (2017).zip");
        assert_eq!(p.title, "Hollow Knight");
        assert_eq!(p.search_title, "Hollow Knight");
        assert_eq!(p.version.as_deref(), Some("1.5.78"));
        assert_eq!(p.release_year, Some(2017));
        assert_eq!(p.kind, GameKind::WindowsSetup);
        assert!(p.early_access);
        assert!(p.no_cache);
        assert_eq!(p.format, Some(ArchiveFormat::Zip));
    }

    #[test]
    fn plain_name() {
        let p = parse_file_name("Stardew Valley.7z");
        assert_eq!(p.title, "Stardew Valley");
        assert_eq!(p.kind, GameKind::Unknown);
        assert_eq!(p.format, Some(ArchiveFormat::SevenZip));
        assert_eq!(p.version, None);
    }

    #[test]
    fn keeps_unknown_parentheses_in_title_only() {
        let p = parse_file_name("Baldur's Gate (Enhanced Edition) (W_P).RAR");
        assert_eq!(p.title, "Baldur's Gate (Enhanced Edition)");
        assert_eq!(p.search_title, "Baldur's Gate");
        assert_eq!(p.kind, GameKind::WindowsPortable);
        assert_eq!(p.format, Some(ArchiveFormat::Rar));
    }

    #[test]
    fn drops_square_brackets() {
        let p = parse_file_name("Cyberpunk 2077 [GOG] (v2.1).zip");
        assert_eq!(p.title, "Cyberpunk 2077");
        assert_eq!(p.version.as_deref(), Some("2.1"));
    }

    #[test]
    fn underscores_become_spaces() {
        let p = parse_file_name("The_Witcher_3.zip");
        assert_eq!(p.title, "The Witcher 3");
    }

    #[test]
    fn year_only_in_range() {
        let p = parse_file_name("Doom (1993).zip");
        assert_eq!(p.title, "Doom");
        assert_eq!(p.release_year, Some(1993));
        let p = parse_file_name("Number (1234).zip");
        assert_eq!(p.title, "Number (1234)");
        assert_eq!(p.release_year, None);
    }

    #[test]
    fn unbalanced_bracket_is_text() {
        let p = parse_file_name("Weird (Name.zip");
        assert_eq!(p.title, "Weird (Name");
    }

    #[test]
    fn only_tags_falls_back_to_stem() {
        let p = parse_file_name("(W_S).zip");
        assert_eq!(p.title, "(W_S)");
    }
}
