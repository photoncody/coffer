//! Downloading a game archive, resuming where an earlier attempt stopped.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result, anyhow, bail};
use futures_util::StreamExt;
use reqwest::StatusCode;
use reqwest::header::{CONTENT_RANGE, LAST_MODIFIED, RANGE};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;

/// Kept next to the partial file, so a resume only continues the same file.
#[derive(Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
struct PartMeta {
    url: String,
    total: u64,
    last_modified: Option<String>,
}

pub struct Download<'a> {
    pub http: &'a reqwest::Client,
    pub url: String,
    pub token: &'a str,
    /// Where the finished file goes. `<dest>.part` holds it while incomplete.
    pub dest: PathBuf,
    pub cancel: Arc<AtomicBool>,
}

fn sidecar(dest: &Path, ext: &str) -> PathBuf {
    let mut name = dest.as_os_str().to_owned();
    name.push(ext);
    PathBuf::from(name)
}

/// `Content-Range: bytes 100-199/1000` -> (100, 1000)
fn parse_content_range(value: &str) -> Option<(u64, u64)> {
    let rest = value.strip_prefix("bytes ")?;
    let (range, total) = rest.split_once('/')?;
    let (start, _) = range.split_once('-')?;
    Some((start.trim().parse().ok()?, total.trim().parse().ok()?))
}

impl Download<'_> {
    /// Downloads to `dest`, calling `progress(done, total)` as data arrives.
    /// A `.part` file from an earlier attempt is continued when the server
    /// still has the same file. The computer is kept from going to sleep
    /// on its own until the download ends.
    pub async fn run(self, progress: impl FnMut(u64, u64)) -> Result<PathBuf> {
        let _awake = crate::platform::keep_awake("Coffer is downloading");
        self.run_inner(true, progress).await
    }

    async fn run_inner(self, allow_resume: bool, mut progress: impl FnMut(u64, u64)) -> Result<PathBuf> {
        let part = sidecar(&self.dest, ".part");
        let meta_path = sidecar(&self.dest, ".part.json");
        if let Some(dir) = self.dest.parent() {
            tokio::fs::create_dir_all(dir).await.with_context(|| format!("cannot create {}", dir.display()))?;
        }

        let previous: Option<PartMeta> = if allow_resume {
            tokio::fs::read(&meta_path).await.ok().and_then(|b| serde_json::from_slice(&b).ok())
        } else {
            None
        };
        let mut have = match (&previous, tokio::fs::metadata(&part).await) {
            (Some(meta), Ok(file)) if meta.url == self.url => file.len(),
            _ => 0,
        };

        let mut request = self.http.get(&self.url).bearer_auth(self.token);
        if have > 0 {
            request = request.header(RANGE, format!("bytes={have}-"));
        }
        let response = request.send().await.context("cannot reach the server")?;
        let status = response.status();
        let last_modified = response.headers().get(LAST_MODIFIED).and_then(|v| v.to_str().ok()).map(str::to_string);

        let total = match status {
            StatusCode::PARTIAL_CONTENT => {
                if !allow_resume || have == 0 {
                    bail!("the server sent an unexpected partial response");
                }
                let (start, total) = response
                    .headers()
                    .get(CONTENT_RANGE)
                    .and_then(|v| v.to_str().ok())
                    .and_then(parse_content_range)
                    .ok_or_else(|| anyhow!("the server sent a partial response without a valid Content-Range"))?;
                let same_file = previous.as_ref().is_some_and(|m| {
                    m.total == total && (m.last_modified.is_none() || m.last_modified == last_modified)
                });
                if start != have || !same_file {
                    // The file on the server changed: start over once without a range.
                    drop(response);
                    let _ = tokio::fs::remove_file(&part).await;
                    let _ = tokio::fs::remove_file(&meta_path).await;
                    return Box::pin(self.run_inner(false, progress)).await;
                }
                total
            }
            StatusCode::OK => {
                have = 0;
                response.content_length().ok_or_else(|| anyhow!("the server did not say how big the file is"))?
            }
            StatusCode::RANGE_NOT_SATISFIABLE => {
                if !allow_resume || have == 0 {
                    bail!("the server answered {status}");
                }
                // The partial file is already complete, or bigger than the
                // server's file; start over once without a range.
                drop(response);
                let _ = tokio::fs::remove_file(&part).await;
                let _ = tokio::fs::remove_file(&meta_path).await;
                return Box::pin(self.run_inner(false, progress)).await;
            }
            StatusCode::UNAUTHORIZED => bail!("this computer is no longer connected to the server"),
            StatusCode::NOT_FOUND => bail!("the server no longer has this game"),
            other => bail!("the server answered {other}"),
        };

        let meta = PartMeta { url: self.url.clone(), total, last_modified };
        tokio::fs::write(&meta_path, serde_json::to_vec(&meta)?).await?;

        let mut file = tokio::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .append(have > 0)
            .truncate(have == 0)
            .open(&part)
            .await
            .with_context(|| format!("cannot write {}", part.display()))?;

        progress(have, total);
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            if self.cancel.load(Ordering::Relaxed) {
                file.flush().await?;
                bail!("cancelled");
            }
            let chunk = chunk.context("the download was interrupted")?;
            file.write_all(&chunk).await.context("writing the download failed (is the disk full?)")?;
            have += chunk.len() as u64;
            progress(have, total);
        }
        file.flush().await?;
        drop(file);

        if have != total {
            bail!("the download stopped early ({have} of {total} bytes); it will resume next time");
        }
        tokio::fs::rename(&part, &self.dest).await?;
        let _ = tokio::fs::remove_file(&meta_path).await;
        Ok(self.dest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_range() {
        assert_eq!(parse_content_range("bytes 100-199/1000"), Some((100, 1000)));
        assert_eq!(parse_content_range("bytes 0-0/1"), Some((0, 1)));
        assert_eq!(parse_content_range("bytes */1000"), None);
        assert_eq!(parse_content_range("items 1-2/3"), None);
    }
}
