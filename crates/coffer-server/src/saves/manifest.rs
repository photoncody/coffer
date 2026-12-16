//! The Ludusavi manifest: where thousands of games keep their saves,
//! generated from PCGamingWiki.
//!
//! It is downloaded at run time (its data is licensed CC BY-NC-SA, so it is
//! not shipped with Coffer), cached in the data folder and refreshed daily
//! with an ETag check, so an unchanged manifest costs one small request.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use coffer_core::saves::ManifestGame;
use serde::Serialize;

pub const DEFAULT_URL: &str =
    "https://raw.githubusercontent.com/mtkennerly/ludusavi-manifest/master/data/manifest.yaml";

pub struct Index {
    games: HashMap<String, ManifestGame>,
    /// Normalized name -> manifest name.
    by_normalized: HashMap<String, String>,
    /// Looser key (numbers as roman numerals, edition removed) -> names
    /// with their edition, for titles that don't match exactly.
    by_loose: HashMap<String, Vec<(String, Option<&'static str>)>>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ManifestStatus {
    pub url: Option<String>,
    pub entries: usize,
    pub updated_at: Option<i64>,
    pub last_error: Option<String>,
}

pub struct Manifest {
    url: Option<String>,
    file: PathBuf,
    etag_file: PathBuf,
    http: reqwest::Client,
    index: RwLock<Option<Arc<Index>>>,
    status: RwLock<ManifestStatus>,
    refresh_lock: tokio::sync::Mutex<()>,
}

const EDITIONS: &[&str] = &[
    "definitiveedition",
    "enhancededition",
    "gameoftheyearedition",
    "gameoftheyear",
    "gotyedition",
    "goty",
    "completeedition",
    "directorscut",
    "remastered",
    "goldedition",
    "deluxeedition",
    "specialedition",
    "anniversaryedition",
];

/// A looser key than [`normalize`]: `2` and `II` match, and an edition
/// suffix is split off. `Divinity: Original Sin II - Definitive Edition`
/// gives `("divinityoriginalsinii", Some("definitiveedition"))`.
pub fn loose_key(name: &str) -> (String, Option<&'static str>) {
    let words: Vec<String> = name
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| match w.to_lowercase().as_str() {
            "2" => "ii".to_string(),
            "3" => "iii".to_string(),
            "4" => "iv".to_string(),
            "5" => "v".to_string(),
            other => other.to_string(),
        })
        .collect();
    let joined = words.concat();
    for edition in EDITIONS {
        if let Some(stem) = joined.strip_suffix(edition)
            && !stem.is_empty()
        {
            return (stem.to_string(), Some(*edition));
        }
    }
    (joined, None)
}

/// Lowercase letters and digits only, for matching titles to entries.
pub fn normalize(name: &str) -> String {
    name.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

impl Index {
    pub fn parse(yaml: &[u8]) -> Result<Self> {
        let all: HashMap<String, ManifestGame> =
            serde_yaml::from_slice(yaml).context("the manifest is not valid YAML")?;
        let games: HashMap<String, ManifestGame> =
            all.into_iter().filter(|(_, g)| !g.files.is_empty() || g.alias.is_some()).collect();
        let mut by_normalized = HashMap::with_capacity(games.len());
        let mut by_loose: HashMap<String, Vec<(String, Option<&'static str>)>> = HashMap::with_capacity(games.len());
        for name in games.keys() {
            // Keep the first of names that normalize alike (rare).
            by_normalized.entry(normalize(name)).or_insert_with(|| name.clone());
            let (key, edition) = loose_key(name);
            by_loose.entry(key).or_default().push((name.clone(), edition));
        }
        for candidates in by_loose.values_mut() {
            candidates.sort_by_key(|(n, _)| (n.len(), n.clone()));
        }
        Ok(Self { games, by_normalized, by_loose })
    }

    pub fn len(&self) -> usize {
        self.games.len()
    }

    pub fn is_empty(&self) -> bool {
        self.games.is_empty()
    }

    /// The entry with exactly this name, following aliases.
    pub fn get(&self, name: &str) -> Option<(&str, &ManifestGame)> {
        let mut current = name;
        for _ in 0..4 {
            let (key, game) = self.games.get_key_value(current)?;
            match &game.alias {
                Some(target) if !target.is_empty() => current = target,
                _ => return Some((key.as_str(), game)),
            }
        }
        None
    }

    /// The entry for the first of `titles` that matches, ignoring case and
    /// punctuation; failing that, the first that matches loosely (`2` for
    /// `II`, the same edition, or the base game when no edition is named).
    pub fn find<'a>(&self, titles: impl IntoIterator<Item = &'a str>) -> Option<(&str, &ManifestGame)> {
        let titles: Vec<&str> = titles.into_iter().collect();
        if let Some(found) =
            titles.iter().find_map(|t| self.by_normalized.get(&normalize(t)).and_then(|name| self.get(name)))
        {
            return Some(found);
        }
        titles.iter().find_map(|t| {
            let (key, edition) = loose_key(t);
            let candidates = self.by_loose.get(&key)?;
            let name = candidates
                .iter()
                .find(|(_, e)| *e == edition)
                .or_else(|| candidates.iter().find(|(_, e)| e.is_none()))
                .or_else(|| candidates.first())?;
            self.get(&name.0)
        })
    }

    /// Entry names containing `query`, for an admin picking one by hand.
    pub fn search(&self, query: &str, limit: usize) -> Vec<String> {
        let wanted = normalize(query);
        if wanted.is_empty() {
            return Vec::new();
        }
        let mut hits: Vec<&String> = self
            .games
            .iter()
            .filter(|(name, game)| !game.files.is_empty() && normalize(name).contains(&wanted))
            .map(|(name, _)| name)
            .collect();
        // Exact and shorter names first.
        hits.sort_by_key(|n| (normalize(n) != wanted, n.len(), (*n).clone()));
        hits.into_iter().take(limit).cloned().collect()
    }
}

impl Manifest {
    pub fn new(url: Option<String>, data_path: &Path) -> Result<Self> {
        Ok(Self {
            url,
            file: data_path.join("ludusavi-manifest.yaml"),
            etag_file: data_path.join("ludusavi-manifest.etag"),
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(300))
                .user_agent(concat!("Coffer/", env!("CARGO_PKG_VERSION")))
                .build()?,
            index: RwLock::new(None),
            status: RwLock::new(ManifestStatus::default()),
            refresh_lock: tokio::sync::Mutex::new(()),
        })
    }

    pub fn index(&self) -> Option<Arc<Index>> {
        self.index.read().unwrap().clone()
    }

    pub fn status(&self) -> ManifestStatus {
        let mut s = self.status.read().unwrap().clone();
        s.url = self.url.clone();
        s
    }

    fn set_index(&self, index: Index) {
        let mut status = self.status.write().unwrap();
        status.entries = index.len();
        status.updated_at = std::fs::metadata(&self.file)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64);
        status.last_error = None;
        *self.index.write().unwrap() = Some(Arc::new(index));
    }

    /// Loads the cached copy, if there is one.
    pub async fn load_cached(&self) -> Result<bool> {
        let Ok(bytes) = tokio::fs::read(&self.file).await else { return Ok(false) };
        let index = tokio::task::spawn_blocking(move || Index::parse(&bytes)).await??;
        tracing::info!(entries = index.len(), "loaded the cached Ludusavi manifest");
        self.set_index(index);
        Ok(true)
    }

    /// Downloads the manifest if it changed, then loads it.
    pub async fn refresh(&self) -> Result<()> {
        let Some(url) = &self.url else { return Ok(()) };
        let Ok(_guard) = self.refresh_lock.try_lock() else { return Ok(()) };
        let result = self.refresh_inner(url).await;
        if let Err(e) = &result {
            self.status.write().unwrap().last_error = Some(format!("{e:#}"));
        }
        result
    }

    async fn refresh_inner(&self, url: &str) -> Result<()> {
        let have_file = tokio::fs::metadata(&self.file).await.is_ok();
        let mut request = self.http.get(url);
        if have_file && let Ok(etag) = tokio::fs::read_to_string(&self.etag_file).await {
            request = request.header(reqwest::header::IF_NONE_MATCH, etag.trim());
        }
        let response = request.send().await.context("cannot download the Ludusavi manifest")?;
        if response.status() == reqwest::StatusCode::NOT_MODIFIED {
            tracing::debug!("Ludusavi manifest unchanged");
            if self.index().is_none() {
                self.load_cached().await?;
            }
            // The check worked, so an earlier failure no longer applies.
            self.status.write().unwrap().last_error = None;
            return Ok(());
        }
        if !response.status().is_success() {
            bail!("downloading the Ludusavi manifest failed: {}", response.status());
        }
        let etag = response.headers().get(reqwest::header::ETAG).and_then(|v| v.to_str().ok()).map(str::to_string);
        let bytes = response.bytes().await.context("the Ludusavi manifest download was interrupted")?.to_vec();
        let (index, bytes) = tokio::task::spawn_blocking(move || Index::parse(&bytes).map(|i| (i, bytes))).await??;

        let tmp = self.file.with_extension("yaml.tmp");
        tokio::fs::write(&tmp, &bytes).await?;
        tokio::fs::rename(&tmp, &self.file).await?;
        match etag {
            Some(etag) => tokio::fs::write(&self.etag_file, etag).await?,
            None => {
                let _ = tokio::fs::remove_file(&self.etag_file).await;
            }
        }
        tracing::info!(entries = index.len(), "downloaded the Ludusavi manifest");
        self.set_index(index);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
Hollow Knight:
  files:
    "<home>/AppData/LocalLow/Team Cherry/Hollow Knight/*.dat":
      tags: [save]
      when: [{os: windows}]
  steam: {id: 367520}
"Baldur's Gate: Enhanced Edition":
  files:
    "<winDocuments>/Baldur's Gate - Enhanced Edition/save":
      tags: [save]
Baldurs Gate EE:
  alias: "Baldur's Gate: Enhanced Edition"
Only Registry:
  registry:
    HKEY_CURRENT_USER/Software/X: {tags: [save]}
"#;

    #[test]
    fn parses_matches_and_follows_aliases() {
        let index = Index::parse(SAMPLE.as_bytes()).unwrap();
        assert_eq!(index.len(), 3); // the registry-only entry is dropped
        assert_eq!(index.find(["HOLLOW KNIGHT"]).unwrap().0, "Hollow Knight");
        assert_eq!(index.find(["Nope", "Baldurs Gate Enhanced Edition"]).unwrap().0, "Baldur's Gate: Enhanced Edition");
        assert_eq!(index.get("Baldurs Gate EE").unwrap().0, "Baldur's Gate: Enhanced Edition");
        assert!(index.find(["Only Registry"]).is_none());
        assert_eq!(index.search("baldur", 10), vec!["Baldur's Gate: Enhanced Edition"]);
        assert!(index.search("", 10).is_empty());
    }

    #[test]
    fn loose_matching() {
        let yaml = br#"
"Divinity: Original Sin II":
  files: {"<winDocuments>/Larian Studios/Divinity Original Sin 2": {tags: [save]}}
"Divinity: Original Sin II - Definitive Edition":
  files: {"<winDocuments>/Larian Studios/Divinity Original Sin 2 Definitive Edition": {tags: [save]}}
"#;
        let index = Index::parse(yaml).unwrap();
        assert_eq!(index.find(["Divinity Original Sin 2"]).unwrap().0, "Divinity: Original Sin II");
        assert_eq!(
            index.find(["Divinity: Original Sin 2 - Definitive Edition"]).unwrap().0,
            "Divinity: Original Sin II - Definitive Edition"
        );
        assert_eq!(loose_key("Game of the Year"), ("gameoftheyear".into(), None));
        assert_eq!(loose_key("Witcher 3 GOTY"), ("witcheriii".into(), Some("goty")));
    }

    /// A failed refresh followed by "not modified" clears the error.
    #[tokio::test]
    async fn not_modified_clears_an_earlier_error() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let calls = std::sync::Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let app = axum::Router::new().route(
            "/manifest.yaml",
            axum::routing::get(move || {
                let n = counter.fetch_add(1, Ordering::SeqCst);
                async move {
                    if n == 0 { axum::http::StatusCode::BAD_GATEWAY } else { axum::http::StatusCode::NOT_MODIFIED }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/manifest.yaml", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let data = tempfile::tempdir().unwrap();
        std::fs::write(data.path().join("ludusavi-manifest.yaml"), SAMPLE).unwrap();
        std::fs::write(data.path().join("ludusavi-manifest.etag"), "\"abc\"").unwrap();
        let manifest = Manifest::new(Some(url), data.path()).unwrap();
        assert!(manifest.load_cached().await.unwrap());

        assert!(manifest.refresh().await.is_err());
        assert!(manifest.status().last_error.is_some());
        manifest.refresh().await.unwrap();
        assert_eq!(manifest.status().last_error, None);
        assert_eq!(manifest.status().entries, 3);
    }

    #[test]
    fn alias_loops_end() {
        let yaml = "A:\n  alias: B\nB:\n  alias: A\n";
        let index = Index::parse(yaml.as_bytes()).unwrap();
        assert!(index.get("A").is_none());
    }
}

#[cfg(test)]
mod real_manifest {
    /// Parses the real manifest when COFFER_TEST_MANIFEST points at a copy.
    #[test]
    #[ignore = "needs a downloaded manifest"]
    fn parses_the_real_manifest() {
        let path = std::env::var("COFFER_TEST_MANIFEST").unwrap();
        let bytes = std::fs::read(path).unwrap();
        let started = std::time::Instant::now();
        let index = super::Index::parse(&bytes).unwrap();
        eprintln!("entries: {} in {:?}", index.len(), started.elapsed());
        for title in [
            "Hollow Knight",
            "Stardew Valley",
            "Celeste",
            "Divinity Original Sin 2",
            "Divinity: Original Sin 2 - Definitive Edition",
            "Disco Elysium",
            "The Witcher 3 Wild Hunt GOTY",
            "Baldurs Gate 3",
            "Cyberpunk 2077",
        ] {
            eprintln!("{title:30} -> {:?}", index.find([title]).map(|(n, g)| (n.to_string(), g.files.len())));
        }
    }
}
