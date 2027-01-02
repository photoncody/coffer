//! Nexus Mods: looking up a mod's name, version and description, telling
//! which mod an archive is, and downloading files.
//!
//! Needs the admin's own API key; see docs/12-nexus-mods.md. Only Premium
//! accounts may download through the API. Others need the key in an
//! `nxm://` link, which the website makes for one file and a short time.
//! Requests are only made when an admin asks for something.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use coffer_core::api::NexusRef;
use coffer_core::filename::ArchiveFormat;
use reqwest::StatusCode;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use url::Url;

use crate::config::NexusConfig;
use crate::error::AppError;

/// How long the answer to "is this a Premium account?" is kept.
const ACCOUNT_TTL: Duration = Duration::from_secs(600);
/// Numbers in an archive's name that are tried as its mod id.
const MAX_ID_GUESSES: usize = 3;

#[derive(Debug, thiserror::Error)]
pub enum NexusError {
    #[error("Nexus Mods does not have this mod or file")]
    NotFound,
    #[error(
        "Nexus Mods refused the download. Without a Premium account, download the file on the website and choose it \
         here, or paste the nxm:// link of its \"Mod manager download\" button"
    )]
    NotAllowed,
    #[error("{0}")]
    Other(String),
}

impl From<NexusError> for AppError {
    fn from(e: NexusError) -> Self {
        match e {
            NexusError::Other(message) => AppError::Unavailable(message),
            e => AppError::BadRequest(e.to_string()),
        }
    }
}

type Result<T> = std::result::Result<T, NexusError>;

pub struct Nexus {
    config: NexusConfig,
    /// For the API. Never follows redirects, so the key stays there.
    api: reqwest::Client,
    /// For files, without the key.
    files: reqwest::Client,
    premium: Mutex<Option<(bool, Instant)>>,
}

#[derive(Debug, Deserialize)]
struct ApiAccount {
    #[serde(default)]
    is_premium: bool,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Deserialize)]
struct ApiMod {
    mod_id: i64,
    /// Missing when the mod is hidden or not published.
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    summary: Option<String>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    author: Option<String>,
    #[serde(default = "yes")]
    available: bool,
}

#[derive(Debug, Deserialize)]
struct ApiFiles {
    files: Vec<ApiFile>,
}

#[derive(Debug, Deserialize)]
struct ApiFile {
    file_id: i64,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    category_name: Option<String>,
    #[serde(default)]
    size_kb: Option<i64>,
    #[serde(default)]
    size_in_bytes: Option<i64>,
    file_name: String,
    #[serde(default)]
    uploaded_timestamp: i64,
}

#[derive(Debug, Deserialize)]
struct ApiHashMatch {
    #[serde(rename = "mod")]
    info: ApiMod,
    file_details: ApiFile,
}

#[derive(Debug, Deserialize)]
struct ApiDownload {
    #[serde(rename = "URI")]
    uri: String,
}

/// A mod as shown to an admin who is adding it.
#[derive(Debug, Clone, Serialize)]
pub struct NexusMod {
    #[serde(flatten)]
    pub nexus: NexusRef,
    pub url: String,
    pub name: String,
    pub version: Option<String>,
    pub author: Option<String>,
    pub summary: Option<String>,
    pub files: Vec<NexusFile>,
    /// The file that was asked for or recognized, otherwise the newest main
    /// file.
    pub file_id: Option<i64>,
    /// Coffer can download the files itself.
    pub can_download: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct NexusFile {
    pub file_id: i64,
    pub name: String,
    pub version: Option<String>,
    /// `MAIN`, `UPDATE`, `OPTIONAL`, `OLD_VERSION`, ...
    pub category: Option<String>,
    pub file_name: String,
    pub size_bytes: i64,
    pub uploaded_at: i64,
    /// An archive Coffer can install.
    pub supported: bool,
}

impl From<ApiFile> for NexusFile {
    fn from(f: ApiFile) -> Self {
        NexusFile {
            file_id: f.file_id,
            name: f.name.as_deref().and_then(plain_text).unwrap_or_else(|| f.file_name.clone()),
            version: f.version.as_deref().and_then(plain_text),
            category: f.category_name,
            size_bytes: f.size_in_bytes.unwrap_or_else(|| f.size_kb.unwrap_or(0) * 1024),
            uploaded_at: f.uploaded_timestamp,
            supported: ArchiveFormat::from_file_name(&f.file_name).is_some(),
            file_name: f.file_name,
        }
    }
}

/// What a Nexus Mods address points at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NexusLink {
    pub nexus: NexusRef,
    pub file_id: Option<i64>,
    /// `key` and `expires` of an `nxm://` link, which allow one download.
    pub grant: Option<(String, String)>,
}

/// Reads `https://www.nexusmods.com/<game>/mods/<id>`, with or without
/// `games/` before the game and `file_id` in the query, and
/// `nxm://<game>/mods/<id>/files/<file>?key=...&expires=...`.
pub fn parse_link(text: &str) -> Option<NexusLink> {
    let text = text.trim();
    let url = Url::parse(text).or_else(|_| Url::parse(&format!("https://{text}"))).ok()?;
    let host = url.host_str()?.to_lowercase();
    let mut parts: Vec<&str> = url.path_segments().map(|s| s.filter(|p| !p.is_empty()).collect()).unwrap_or_default();
    let query = |name: &str| url.query_pairs().find(|(k, _)| k == name).map(|(_, v)| v.into_owned());
    let (domain, file_id, grant) = match url.scheme() {
        "nxm" => {
            let file = match parts.get(2..) {
                Some(["files", id]) => Some(id.parse().ok()?),
                _ => None,
            };
            (host, file, query("key").zip(query("expires")))
        }
        "http" | "https" if host == "nexusmods.com" || host == "www.nexusmods.com" => {
            if parts.first() == Some(&"games") {
                parts.remove(0);
            }
            if parts.is_empty() {
                return None;
            }
            (parts.remove(0).to_lowercase(), query("file_id").and_then(|id| id.parse().ok()), None)
        }
        _ => return None,
    };
    let [kind, id, ..] = parts.as_slice() else { return None };
    let nexus = NexusRef { domain, mod_id: id.parse().ok()? };
    (*kind == "mods" && nexus.is_valid()).then_some(NexusLink { nexus, file_id, grant })
}

/// The name without its extension and a browser's ` (1)` for a second copy.
fn stem(file_name: &str) -> &str {
    let stem = file_name.rsplit_once('.').map_or(file_name, |(s, _)| s).trim_end();
    match stem.strip_suffix(')').and_then(|s| s.rsplit_once(" (")) {
        Some((s, n)) if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) => s,
        _ => stem,
    }
}

/// Letters and digits only: browsers and Nexus Mods replace other characters
/// in file names differently.
fn comparable(file_name: &str) -> String {
    stem(file_name).chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// Nexus Mods names downloads `<name>-<mod id>-<version>-<time>.<ext>`. The
/// name and version may hold dashes and numbers too, so these are guesses.
fn mod_id_guesses(file_name: &str) -> Vec<i64> {
    let mut ids = Vec::new();
    for part in stem(file_name).split('-').skip(1) {
        if part.len() <= 8
            && part.chars().all(|c| c.is_ascii_digit())
            && !part.starts_with('0')
            && let Ok(id) = part.parse()
            && !ids.contains(&id)
        {
            ids.push(id);
        }
    }
    ids.truncate(MAX_ID_GUESSES);
    ids
}

/// One line of text from a field that may hold HTML.
fn plain_text(html: &str) -> Option<String> {
    let mut text = String::new();
    let mut rest = html;
    while let Some(start) = rest.find('<') {
        // Only what looks like a tag: "<3" and "a < b" stay.
        let tag = rest[start + 1..].starts_with(|c: char| c.is_ascii_alphabetic() || c == '/');
        match rest[start..].find('>') {
            Some(end) if tag => {
                text.push_str(&rest[..start]);
                text.push(' ');
                rest = &rest[start + end + 1..];
            }
            _ => {
                text.push_str(&rest[..=start]);
                rest = &rest[start + 1..];
            }
        }
    }
    text.push_str(rest);
    let text = text
        .replace("&nbsp;", " ")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#039;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&");
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    (!text.is_empty()).then_some(text)
}

impl Nexus {
    pub fn new(config: NexusConfig) -> anyhow::Result<Self> {
        let client = || {
            reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(20))
                .read_timeout(Duration::from_secs(60))
                .user_agent(concat!("Coffer/", env!("CARGO_PKG_VERSION")))
        };
        Ok(Self {
            config,
            api: client().redirect(reqwest::redirect::Policy::none()).build()?,
            files: client().build()?,
            premium: Mutex::new(None),
        })
    }

    async fn get<T: DeserializeOwned>(&self, path: &str, query: &[(&str, &str)]) -> Result<T> {
        let response = self
            .api
            .get(format!("{}{path}", self.config.api_url))
            .query(query)
            .header("apikey", &self.config.api_key)
            .header("Application-Name", "Coffer")
            .header("Application-Version", env!("CARGO_PKG_VERSION"))
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .map_err(|e| NexusError::Other(format!("cannot reach Nexus Mods: {}", e.without_url())))?;
        match response.status() {
            s if s.is_success() => {}
            StatusCode::UNAUTHORIZED => {
                return Err(NexusError::Other("Nexus Mods rejected the API key; check COFFER_NEXUS_API_KEY".into()));
            }
            StatusCode::FORBIDDEN => return Err(NexusError::NotAllowed),
            StatusCode::NOT_FOUND => return Err(NexusError::NotFound),
            StatusCode::TOO_MANY_REQUESTS => {
                return Err(NexusError::Other(
                    "the hourly or daily limit of Nexus Mods requests is used up; try again later".into(),
                ));
            }
            s => return Err(NexusError::Other(format!("Nexus Mods returned {s}"))),
        }
        response
            .json()
            .await
            .map_err(|e| NexusError::Other(format!("unexpected answer from Nexus Mods: {}", e.without_url())))
    }

    async fn is_premium(&self) -> Result<bool> {
        let mut known = self.premium.lock().await;
        if let Some((premium, at)) = *known
            && at.elapsed() < ACCOUNT_TTL
        {
            return Ok(premium);
        }
        let account: ApiAccount = self.get("/users/validate.json", &[]).await?;
        *known = Some((account.is_premium, Instant::now()));
        Ok(account.is_premium)
    }

    async fn files(&self, nexus: &NexusRef) -> Result<Vec<ApiFile>> {
        let list: ApiFiles =
            self.get(&format!("/games/{}/mods/{}/files.json", nexus.domain, nexus.mod_id), &[]).await?;
        Ok(list.files)
    }

    async fn describe(&self, nexus: NexusRef, files: Vec<ApiFile>, file_id: Option<i64>) -> Result<NexusMod> {
        let info: ApiMod = self.get(&format!("/games/{}/mods/{}.json", nexus.domain, nexus.mod_id), &[]).await?;
        let name = info.name.as_deref().and_then(plain_text).filter(|_| info.available);
        let name = name.ok_or_else(|| NexusError::Other("this mod is hidden or removed on Nexus Mods".into()))?;
        let mut files: Vec<NexusFile> = files.into_iter().map(Into::into).collect();
        // Newest first, main files before the others.
        files.sort_by_key(|f| (f.category.as_deref() != Some("MAIN"), std::cmp::Reverse(f.uploaded_at)));
        files.retain(|f| {
            Some(f.file_id) == file_id
                || !matches!(f.category.as_deref(), None | Some("DELETED" | "ARCHIVED" | "REMOVED"))
        });
        let file_id = file_id
            .filter(|id| files.iter().any(|f| f.file_id == *id))
            .or_else(|| files.iter().find(|f| f.supported).map(|f| f.file_id));
        let file = files.iter().find(|f| Some(f.file_id) == file_id);
        Ok(NexusMod {
            url: nexus.url(),
            name,
            version: file.and_then(|f| f.version.clone()).or_else(|| info.version.as_deref().and_then(plain_text)),
            author: info.author.as_deref().and_then(plain_text),
            summary: info.summary.as_deref().and_then(plain_text),
            can_download: self.is_premium().await?,
            nexus,
            files,
            file_id,
        })
    }

    pub async fn by_link(&self, link: NexusLink) -> Result<NexusMod> {
        let files = self.files(&link.nexus).await?;
        let mut found = self.describe(link.nexus, files, link.file_id).await?;
        found.can_download |= link.grant.is_some();
        Ok(found)
    }

    /// The mod an archive came from, going by its file name. Only when the
    /// mod really has a file of that name: a wrong guess is worse than none.
    pub async fn by_file_name(&self, domain: &str, file_name: &str) -> Result<Option<NexusMod>> {
        let wanted = comparable(file_name);
        for mod_id in mod_id_guesses(file_name) {
            let nexus = NexusRef { domain: domain.to_string(), mod_id };
            let files = match self.files(&nexus).await {
                Ok(files) => files,
                Err(NexusError::NotFound | NexusError::NotAllowed) => continue,
                Err(e) => return Err(e),
            };
            if let Some(file_id) = files.iter().find(|f| comparable(&f.file_name) == wanted).map(|f| f.file_id) {
                return Ok(Some(self.describe(nexus, files, Some(file_id)).await?));
            }
        }
        Ok(None)
    }

    /// The mod an archive came from, going by its MD5 hash.
    pub async fn by_md5(&self, domain: &str, md5: &str) -> Result<Option<NexusMod>> {
        let found: Vec<ApiHashMatch> = match self.get(&format!("/games/{domain}/mods/md5_search/{md5}.json"), &[]).await
        {
            Ok(found) => found,
            Err(NexusError::NotFound) => return Ok(None),
            Err(e) => return Err(e),
        };
        let Some(first) = found.into_iter().find(|f| f.info.available) else { return Ok(None) };
        let nexus = NexusRef { domain: domain.to_string(), mod_id: first.info.mod_id };
        let files = self.files(&nexus).await?;
        Ok(Some(self.describe(nexus, files, Some(first.file_details.file_id)).await?))
    }

    /// Starts downloading a file. `grant` is from an `nxm://` link.
    pub async fn download(
        &self,
        nexus: &NexusRef,
        file_id: i64,
        grant: Option<&(String, String)>,
    ) -> Result<(NexusFile, reqwest::Response)> {
        let file = self.files(nexus).await?.into_iter().find(|f| f.file_id == file_id).ok_or(NexusError::NotFound)?;
        let query = match grant {
            Some((key, expires)) => vec![("key", key.as_str()), ("expires", expires.as_str())],
            None => Vec::new(),
        };
        let path = format!("/games/{}/mods/{}/files/{file_id}/download_link.json", nexus.domain, nexus.mod_id);
        let links: Vec<ApiDownload> = self.get(&path, &query).await?;
        let uri = links.into_iter().next().ok_or(NexusError::NotFound)?.uri;
        // The links are signed and personal: keep them out of messages.
        let failed =
            |e: reqwest::Error| NexusError::Other(format!("downloading from Nexus Mods failed: {}", e.without_url()));
        let response = self.files.get(uri).send().await.and_then(|r| r.error_for_status()).map_err(failed)?;
        Ok((file.into(), response))
    }
}

/// A mod archive on its way from Nexus Mods, or why the last attempt failed.
#[derive(Debug, Clone, Serialize)]
pub struct Import {
    #[serde(skip)]
    game_id: i64,
    pub mod_id: i64,
    pub done: u64,
    pub total: u64,
    pub error: Option<String>,
}

/// Downloads from Nexus Mods by mod id. Finished ones are not listed.
#[derive(Default)]
pub struct Imports(std::sync::Mutex<HashMap<i64, Import>>);

impl Imports {
    /// False when this mod is being downloaded already.
    pub fn begin(&self, game_id: i64, mod_id: i64, total: u64) -> bool {
        let mut all = self.0.lock().unwrap();
        if all.get(&mod_id).is_some_and(|i| i.error.is_none()) {
            return false;
        }
        all.insert(mod_id, Import { game_id, mod_id, done: 0, total, error: None });
        true
    }

    pub fn running(&self, mod_id: i64) -> bool {
        self.0.lock().unwrap().get(&mod_id).is_some_and(|i| i.error.is_none())
    }

    pub fn progress(&self, mod_id: i64, done: u64) {
        if let Some(import) = self.0.lock().unwrap().get_mut(&mod_id) {
            import.done = done;
        }
    }

    pub fn finish(&self, mod_id: i64, error: Option<String>) {
        let mut all = self.0.lock().unwrap();
        match error {
            None => {
                all.remove(&mod_id);
            }
            Some(error) => {
                if let Some(import) = all.get_mut(&mod_id) {
                    import.error = Some(error);
                }
            }
        }
    }

    /// Forgets why the last attempt failed.
    pub fn clear_error(&self, mod_id: i64) {
        self.0.lock().unwrap().retain(|id, i| *id != mod_id || i.error.is_none());
    }

    pub fn of_game(&self, game_id: i64) -> Vec<Import> {
        self.0.lock().unwrap().values().filter(|i| i.game_id == game_id).cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(text: &str) -> Option<(String, i64, Option<i64>, bool)> {
        parse_link(text).map(|l| (l.nexus.domain, l.nexus.mod_id, l.file_id, l.grant.is_some()))
    }

    #[test]
    fn links() {
        let x4 = |file, grant| Some(("x4foundations".to_string(), 503, file, grant));
        assert_eq!(link("https://www.nexusmods.com/x4foundations/mods/503"), x4(None, false));
        assert_eq!(link(" nexusmods.com/games/x4foundations/mods/503/ "), x4(None, false));
        assert_eq!(link("https://www.nexusmods.com/X4Foundations/mods/503?tab=files&file_id=77"), x4(Some(77), false));
        assert_eq!(
            link("nxm://x4foundations/mods/503/files/77?key=abc&expires=1700000000&user_id=1"),
            x4(Some(77), true)
        );
        for bad in [
            "",
            "hello",
            "https://example.com/x4foundations/mods/503",
            "https://nexusmods.com.example.com/x4foundations/mods/503",
            "https://www.nexusmods.com/x4foundations",
            "https://www.nexusmods.com/x4foundations/mods/abc",
            "https://www.nexusmods.com/x4foundations/images/503",
            "https://www.nexusmods.com/..%2f..%2fusers/mods/503",
        ] {
            assert_eq!(link(bad), None, "{bad}");
        }
    }

    #[test]
    fn ids_in_file_names() {
        assert_eq!(mod_id_guesses("SkyUI_5_2_SE-12604-5-2SE.7z"), [12604, 5]);
        assert_eq!(mod_id_guesses("Foo-503-1-02-1612345678 (1).zip"), [503, 1]);
        assert_eq!(mod_id_guesses("Part-2-Foo-503-1-0-1612345678.zip"), [2, 503, 1]);
        assert!(mod_id_guesses("mymod.zip").is_empty());
        assert!(mod_id_guesses("503.zip").is_empty());
        assert_eq!(comparable("My Mod-5-1 (2).zip"), comparable("My_Mod-5-1.zip"));
        assert_ne!(comparable("My Mod (SE)-5-1.zip"), comparable("My Mod-5-1.zip"));
    }

    #[test]
    fn html_becomes_one_line() {
        assert_eq!(plain_text("A&amp;B<br />\n<b>new</b> ships <3").as_deref(), Some("A&B new ships <3"));
        assert_eq!(plain_text("1 < 2 > 0").as_deref(), Some("1 < 2 > 0"));
        assert_eq!(plain_text(" <br> "), None);
    }
}
