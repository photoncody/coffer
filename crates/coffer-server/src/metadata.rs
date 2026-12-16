//! Game metadata and cover art from IGDB (owned by Twitch).
//!
//! IGDB needs a Twitch application's client ID and secret; see
//! docs/05-igdb.md. Covers are downloaded once into the data folder, so the
//! web UI and clients never contact IGDB themselves.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use tokio::sync::Mutex;

use crate::config::IgdbConfig;
use crate::util::now;

const TOKEN_URL: &str = "https://id.twitch.tv/oauth2/token";
const API_URL: &str = "https://api.igdb.com/v4/games";
/// IGDB allows 4 requests per second.
const REQUEST_GAP: Duration = Duration::from_millis(300);
const FIELDS: &str = "fields name, summary, first_release_date, url, cover.image_id, genres.name, \
                      involved_companies.developer, involved_companies.publisher, involved_companies.company.name;";

/// Forgets a game's metadata and cover and queues it for automatic matching.
pub async fn clear(db: &SqlitePool, covers_dir: &std::path::Path, game_id: i64) -> Result<()> {
    sqlx::query(
        "UPDATE games SET metadata_status = 'pending', metadata_locked = 0, igdb_id = NULL, meta_name = NULL, \
         description = NULL, first_release_date = NULL, genres = '[]', developers = '[]', publishers = '[]', \
         igdb_url = NULL, cover_file = NULL, metadata_updated_at = ? WHERE id = ?",
    )
    .bind(now())
    .bind(game_id)
    .execute(db)
    .await?;
    let _ = tokio::fs::remove_file(covers_dir.join(format!("{game_id}.jpg"))).await;
    Ok(())
}

pub struct Igdb {
    config: IgdbConfig,
    http: reqwest::Client,
    covers_dir: PathBuf,
    token: Mutex<Option<(String, Instant)>>,
    last_request: Mutex<Instant>,
    /// Held while the background matcher runs, so only one runs at a time.
    worker: Mutex<()>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct IgdbGame {
    pub id: i64,
    pub name: String,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub first_release_date: Option<i64>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub cover: Option<IgdbCover>,
    #[serde(default)]
    pub genres: Vec<IgdbNamed>,
    #[serde(default)]
    pub involved_companies: Vec<IgdbInvolvedCompany>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct IgdbCover {
    pub image_id: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct IgdbNamed {
    pub name: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct IgdbInvolvedCompany {
    #[serde(default)]
    pub developer: bool,
    #[serde(default)]
    pub publisher: bool,
    pub company: Option<IgdbNamed>,
}

/// A search result as shown to an admin picking a match by hand.
#[derive(Debug, Clone, Serialize)]
pub struct Candidate {
    pub igdb_id: i64,
    pub name: String,
    pub year: Option<i32>,
    pub cover_url: Option<String>,
    pub summary: Option<String>,
}

impl IgdbGame {
    pub fn year(&self) -> Option<i32> {
        self.first_release_date.map(year_of)
    }

    fn companies(&self, pick: impl Fn(&IgdbInvolvedCompany) -> bool) -> Vec<String> {
        let mut names: Vec<String> = self
            .involved_companies
            .iter()
            .filter(|c| pick(c))
            .filter_map(|c| c.company.as_ref().map(|n| n.name.clone()))
            .collect();
        names.dedup();
        names
    }
}

/// The calendar year (UTC) of a Unix timestamp.
pub fn year_of(unix: i64) -> i32 {
    // Civil-from-days algorithm by Howard Hinnant.
    let z = unix.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2)) as i32
}

pub fn cover_url(image_id: &str, size: &str) -> String {
    format!("https://images.igdb.com/igdb/image/upload/t_{size}/{image_id}.jpg")
}

/// Lowercase letters and digits only, for comparing titles.
fn normalize(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// Picks the result that best fits the file's title and year. IGDB already
/// orders results by relevance, so ties keep its order.
pub fn best_match<'a>(results: &'a [IgdbGame], title: &str, year: Option<i32>) -> Option<&'a IgdbGame> {
    let wanted = normalize(title);
    results
        .iter()
        .enumerate()
        .max_by_key(|(i, g)| {
            let mut score = 0i32;
            let name = normalize(&g.name);
            if name == wanted {
                score += 100;
            } else if name.starts_with(&wanted) || wanted.starts_with(&name) {
                score += 30;
            }
            if let (Some(want), Some(have)) = (year, g.year())
                && (want - have).abs() <= 1
            {
                score += 20;
            }
            (score, -(*i as i32))
        })
        .map(|(_, g)| g)
}

impl Igdb {
    pub fn new(config: IgdbConfig, data_path: &std::path::Path) -> Result<Self> {
        let covers_dir = data_path.join("covers");
        std::fs::create_dir_all(&covers_dir).with_context(|| format!("cannot create {}", covers_dir.display()))?;
        Ok(Self {
            config,
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(30))
                .user_agent(concat!("Coffer/", env!("CARGO_PKG_VERSION")))
                .build()?,
            covers_dir,
            token: Mutex::new(None),
            last_request: Mutex::new(Instant::now() - REQUEST_GAP),
            worker: Mutex::new(()),
        })
    }

    pub fn covers_dir(&self) -> &std::path::Path {
        &self.covers_dir
    }

    async fn access_token(&self) -> Result<String> {
        let mut guard = self.token.lock().await;
        if let Some((token, expires)) = guard.as_ref()
            && Instant::now() < *expires
        {
            return Ok(token.clone());
        }
        #[derive(Deserialize)]
        struct TokenResponse {
            access_token: String,
            expires_in: u64,
        }
        let response = self
            .http
            .post(TOKEN_URL)
            .form(&[
                ("client_id", self.config.client_id.as_str()),
                ("client_secret", self.config.client_secret.as_str()),
                ("grant_type", "client_credentials"),
            ])
            .send()
            .await
            .context("cannot reach Twitch to get an IGDB token")?;
        if !response.status().is_success() {
            bail!(
                "Twitch rejected the IGDB credentials ({}); check COFFER_IGDB_CLIENT_ID and COFFER_IGDB_CLIENT_SECRET",
                response.status()
            );
        }
        let token: TokenResponse = response.json().await?;
        let expires = Instant::now() + Duration::from_secs(token.expires_in.saturating_sub(300));
        *guard = Some((token.access_token.clone(), expires));
        Ok(token.access_token)
    }

    async fn query(&self, body: String) -> Result<Vec<IgdbGame>> {
        {
            let mut last = self.last_request.lock().await;
            let wait = REQUEST_GAP.saturating_sub(last.elapsed());
            tokio::time::sleep(wait).await;
            *last = Instant::now();
        }
        let token = self.access_token().await?;
        let response = self
            .http
            .post(API_URL)
            .header("Client-ID", &self.config.client_id)
            .bearer_auth(token)
            .body(body)
            .send()
            .await
            .context("cannot reach IGDB")?;
        if response.status() == reqwest::StatusCode::UNAUTHORIZED {
            *self.token.lock().await = None;
        }
        if !response.status().is_success() {
            bail!("IGDB returned {}", response.status());
        }
        Ok(response.json().await?)
    }

    pub async fn search(&self, title: &str) -> Result<Vec<IgdbGame>> {
        let escaped = title.replace('\\', "").replace('"', "\\\"");
        self.query(format!("search \"{escaped}\"; {FIELDS} limit 10;")).await
    }

    pub async fn by_id(&self, id: i64) -> Result<Option<IgdbGame>> {
        Ok(self.query(format!("{FIELDS} where id = {id};")).await?.into_iter().next())
    }

    pub async fn candidates(&self, title: &str) -> Result<Vec<Candidate>> {
        Ok(self
            .search(title)
            .await?
            .into_iter()
            .map(|g| Candidate {
                igdb_id: g.id,
                year: g.year(),
                cover_url: g.cover.as_ref().map(|c| cover_url(&c.image_id, "cover_small")),
                summary: g.summary.as_ref().map(|s| s.chars().take(240).collect()),
                name: g.name,
            })
            .collect())
    }

    /// Stores `game` as the metadata of the Coffer game `game_id`.
    pub async fn apply(&self, db: &SqlitePool, game_id: i64, game: &IgdbGame, locked: bool) -> Result<()> {
        let cover_file = match &game.cover {
            Some(cover) => match self.download_cover(game_id, &cover.image_id).await {
                Ok(file) => Some(file),
                Err(e) => {
                    tracing::warn!(game_id, error = %e, "cover download failed");
                    None
                }
            },
            None => None,
        };
        if cover_file.is_none() {
            // Never show the cover of a previous (wrong) match.
            let _ = tokio::fs::remove_file(self.covers_dir.join(format!("{game_id}.jpg"))).await;
        }
        let genres: Vec<&str> = game.genres.iter().map(|g| g.name.as_str()).collect();
        sqlx::query(
            "UPDATE games SET metadata_status = 'matched', metadata_locked = ?, igdb_id = ?, meta_name = ?, \
             description = ?, first_release_date = ?, genres = ?, developers = ?, publishers = ?, igdb_url = ?, \
             cover_file = ?, metadata_updated_at = ? WHERE id = ?",
        )
        .bind(locked)
        .bind(game.id)
        .bind(&game.name)
        .bind(&game.summary)
        .bind(game.first_release_date)
        .bind(serde_json::to_string(&genres)?)
        .bind(serde_json::to_string(&game.companies(|c| c.developer))?)
        .bind(serde_json::to_string(&game.companies(|c| c.publisher))?)
        .bind(&game.url)
        .bind(cover_file)
        .bind(now())
        .bind(game_id)
        .execute(db)
        .await?;
        Ok(())
    }

    async fn download_cover(&self, game_id: i64, image_id: &str) -> Result<String> {
        let bytes =
            self.http.get(cover_url(image_id, "cover_big_2x")).send().await?.error_for_status()?.bytes().await?;
        let file = format!("{game_id}.jpg");
        let tmp = self.covers_dir.join(format!("{file}.tmp"));
        tokio::fs::write(&tmp, &bytes).await?;
        tokio::fs::rename(&tmp, self.covers_dir.join(&file)).await?;
        Ok(file)
    }

    /// Matches every game still waiting for metadata. Safe to call often:
    /// returns at once when a run is already in progress.
    pub async fn match_pending(&self, db: &SqlitePool) {
        let Ok(_guard) = self.worker.try_lock() else { return };
        loop {
            let batch: Vec<(i64, String, Option<i32>)> = match sqlx::query_as(
                "SELECT id, search_title, release_year FROM games \
                 WHERE metadata_status = 'pending' AND metadata_locked = 0 AND present = 1 ORDER BY id LIMIT 25",
            )
            .fetch_all(db)
            .await
            {
                Ok(b) => b,
                Err(e) => {
                    tracing::error!(error = %e, "cannot load games waiting for metadata");
                    return;
                }
            };
            if batch.is_empty() {
                return;
            }
            for (id, title, year) in batch {
                let status = match self.search(&title).await {
                    Ok(results) => match best_match(&results, &title, year) {
                        Some(found) => match self.apply(db, id, found, false).await {
                            Ok(()) => continue,
                            Err(e) => {
                                tracing::warn!(game_id = id, error = %e, "storing metadata failed");
                                "error"
                            }
                        },
                        None => "not_found",
                    },
                    Err(e) => {
                        // Bad credentials or IGDB down: stop and retry next scan.
                        tracing::warn!(error = %e, "IGDB lookup failed; metadata matching paused");
                        return;
                    }
                };
                if let Err(e) =
                    sqlx::query("UPDATE games SET metadata_status = ?, metadata_updated_at = ? WHERE id = ?")
                        .bind(status)
                        .bind(now())
                        .bind(id)
                        .execute(db)
                        .await
                {
                    tracing::error!(error = %e, "cannot update metadata status");
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn games() -> Vec<IgdbGame> {
        serde_json::from_str(
            r#"[
              {"id": 1, "name": "Doom 3", "first_release_date": 1091664000},
              {"id": 2, "name": "DOOM", "first_release_date": 1463097600,
               "cover": {"image_id": "co1abc"}, "genres": [{"name": "Shooter"}],
               "involved_companies": [
                 {"developer": true, "publisher": false, "company": {"name": "id Software"}},
                 {"developer": false, "publisher": true, "company": {"name": "Bethesda Softworks"}}
               ]},
              {"id": 3, "name": "Doom", "first_release_date": 755827200}
            ]"#,
        )
        .unwrap()
    }

    #[test]
    fn prefers_exact_name_and_year() {
        let g = games();
        assert_eq!(best_match(&g, "Doom", Some(1993)).unwrap().id, 3);
        assert_eq!(best_match(&g, "Doom", Some(2016)).unwrap().id, 2);
        // Without a year, the first exact match in IGDB's order wins.
        assert_eq!(best_match(&g, "Doom", None).unwrap().id, 2);
        assert!(best_match(&[], "Doom", None).is_none());
    }

    #[tokio::test]
    async fn rematch_without_cover_drops_the_old_cover_and_clear_resets() {
        let db = crate::db::memory().await;
        let data = tempfile::tempdir().unwrap();
        let igdb = Igdb::new(IgdbConfig { client_id: "x".into(), client_secret: "y".into() }, data.path()).unwrap();
        sqlx::query(
            "INSERT INTO games (id, path, file_name, format, title, search_title, size_bytes, modified_at, \
             last_seen_scan, added_at, updated_at, igdb_id, meta_name, description, cover_file, metadata_status) \
             VALUES (1, 'a.zip', 'a.zip', 'zip', 'A', 'A', 1, 0, 1, 0, 0, 99, 'Wrong Game', 'wrong', '1.jpg', 'matched')",
        )
        .execute(&db)
        .await
        .unwrap();
        std::fs::write(igdb.covers_dir().join("1.jpg"), b"old cover").unwrap();

        let no_cover = IgdbGame { cover: None, ..games()[0].clone() };
        igdb.apply(&db, 1, &no_cover, true).await.unwrap();
        let (cover, name): (Option<String>, String) =
            sqlx::query_as("SELECT cover_file, meta_name FROM games WHERE id = 1").fetch_one(&db).await.unwrap();
        assert_eq!((cover, name.as_str()), (None, "Doom 3"));
        assert!(!igdb.covers_dir().join("1.jpg").exists());

        clear(&db, igdb.covers_dir(), 1).await.unwrap();
        let row: (String, bool, Option<i64>, Option<String>, Option<String>) = sqlx::query_as(
            "SELECT metadata_status, metadata_locked, igdb_id, meta_name, description FROM games WHERE id = 1",
        )
        .fetch_one(&db)
        .await
        .unwrap();
        assert_eq!(row, ("pending".into(), false, None, None, None));
    }

    #[test]
    fn years() {
        assert_eq!(year_of(0), 1970);
        assert_eq!(year_of(946_684_799), 1999); // 1999-12-31 23:59:59
        assert_eq!(year_of(946_684_800), 2000);
        assert_eq!(year_of(1_735_689_600), 2025); // 2025-01-01
    }

    #[test]
    fn reads_companies_and_year() {
        let g = &games()[1];
        assert_eq!(g.year(), Some(2016));
        assert_eq!(g.companies(|c| c.developer), vec!["id Software"]);
        assert_eq!(g.companies(|c| c.publisher), vec!["Bethesda Softworks"]);
    }
}
