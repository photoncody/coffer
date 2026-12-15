//! Pairing a desktop client with a user account.
//!
//! Works like the OAuth device flow: the client asks for a code, the user
//! approves the code in the web UI (where they are already signed in, with
//! single sign-on or the local admin), and the client receives a long-lived
//! device token it then sends as a bearer token. Pending pairings live in
//! memory; a restart just means pairing again.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::Result;
use coffer_core::api::PairPollResponse;
use rand::Rng;
use sqlx::SqlitePool;

use crate::util::{hash_token, now, random_token};

pub const PAIR_TIMEOUT: Duration = Duration::from_secs(600);
pub const POLL_INTERVAL_SECS: u64 = 3;
/// No 0/O, 1/I/L, 2/Z, 5/S: easy to read aloud and type.
const ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRTUVWXY346789";

struct Pending {
    user_code: String,
    device_name: String,
    platform: Option<String>,
    created: Instant,
    decision: Option<Decision>,
}

#[derive(Clone, Copy)]
enum Decision {
    Approved { user_id: i64 },
    Denied,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct PendingInfo {
    pub user_code: String,
    pub device_name: String,
    pub platform: Option<String>,
}

#[derive(Default)]
pub struct Pairing {
    /// Keyed by the hash of the device code.
    pending: Mutex<HashMap<String, Pending>>,
}

pub fn normalize_user_code(code: &str) -> String {
    code.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_uppercase()).collect()
}

fn new_user_code() -> String {
    let mut rng = rand::thread_rng();
    let chars: String = (0..8).map(|_| ALPHABET[rng.gen_range(0..ALPHABET.len())] as char).collect();
    format!("{}-{}", &chars[..4], &chars[4..])
}

impl Pairing {
    /// Starts a pairing; returns (device_code, user_code).
    pub fn start(&self, device_name: String, platform: Option<String>) -> Result<(String, String)> {
        let mut pending = self.pending.lock().unwrap();
        pending.retain(|_, p| p.created.elapsed() < PAIR_TIMEOUT);
        if pending.len() > 1_000 {
            anyhow::bail!("too many pairings in progress");
        }
        let device_code = random_token();
        let user_code = loop {
            let code = new_user_code();
            if !pending.values().any(|p| p.user_code == code) {
                break code;
            }
        };
        pending.insert(
            hash_token(&device_code),
            Pending { user_code: user_code.clone(), device_name, platform, created: Instant::now(), decision: None },
        );
        Ok((device_code, user_code))
    }

    fn find_mut<'a>(map: &'a mut HashMap<String, Pending>, user_code: &str) -> Option<&'a mut Pending> {
        let wanted = normalize_user_code(user_code);
        map.values_mut().find(|p| {
            normalize_user_code(&p.user_code) == wanted && p.created.elapsed() < PAIR_TIMEOUT && p.decision.is_none()
        })
    }

    pub fn lookup(&self, user_code: &str) -> Option<PendingInfo> {
        let mut map = self.pending.lock().unwrap();
        Self::find_mut(&mut map, user_code).map(|p| PendingInfo {
            user_code: p.user_code.clone(),
            device_name: p.device_name.clone(),
            platform: p.platform.clone(),
        })
    }

    /// Records the user's answer. Returns false when the code is unknown.
    pub fn decide(&self, user_code: &str, user_id: i64, approve: bool) -> bool {
        let mut map = self.pending.lock().unwrap();
        match Self::find_mut(&mut map, user_code) {
            Some(p) => {
                p.decision = Some(if approve { Decision::Approved { user_id } } else { Decision::Denied });
                true
            }
            None => false,
        }
    }

    /// Called by the client. On approval this creates the device and returns
    /// its token exactly once.
    pub async fn poll(&self, db: &SqlitePool, device_code: &str) -> Result<PairPollResponse> {
        let key = hash_token(device_code);
        let finished = {
            let mut map = self.pending.lock().unwrap();
            let Some(p) = map.get(&key) else {
                return Ok(PairPollResponse::Expired);
            };
            if p.created.elapsed() >= PAIR_TIMEOUT {
                map.remove(&key);
                return Ok(PairPollResponse::Expired);
            }
            match p.decision {
                None => return Ok(PairPollResponse::Pending),
                Some(_) => map.remove(&key).expect("present"),
            }
        };
        match finished.decision {
            Some(Decision::Approved { user_id }) => {
                let token = random_token();
                let device_id = sqlx::query(
                    "INSERT INTO devices (user_id, name, platform, token_hash, created_at) VALUES (?, ?, ?, ?, ?)",
                )
                .bind(user_id)
                .bind(&finished.device_name)
                .bind(&finished.platform)
                .bind(hash_token(&token))
                .bind(now())
                .execute(db)
                .await?
                .last_insert_rowid();
                tracing::info!(user_id, device_id, name = %finished.device_name, "paired a device");
                Ok(PairPollResponse::Approved { token, device_id })
            }
            _ => Ok(PairPollResponse::Denied),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn full_pairing() {
        let db = crate::db::memory().await;
        sqlx::query("INSERT INTO users (id, username, auth_source, created_at) VALUES (7, 'u', 'oidc', 0)")
            .execute(&db)
            .await
            .unwrap();
        let pairing = Pairing::default();
        let (device_code, user_code) = pairing.start("Gaming PC".into(), Some("windows".into())).unwrap();
        assert_eq!(user_code.len(), 9);
        assert_eq!(pairing.poll(&db, &device_code).await.unwrap(), PairPollResponse::Pending);

        let lowercase = user_code.to_lowercase().replace('-', "");
        assert_eq!(pairing.lookup(&lowercase).unwrap().device_name, "Gaming PC");
        assert!(pairing.decide(&lowercase, 7, true));
        // A decided code can't be decided again.
        assert!(!pairing.decide(&user_code, 7, false));

        let PairPollResponse::Approved { token, .. } = pairing.poll(&db, &device_code).await.unwrap() else {
            panic!("expected approval");
        };
        let stored: (i64,) = sqlx::query_as("SELECT user_id FROM devices WHERE token_hash = ?")
            .bind(hash_token(&token))
            .fetch_one(&db)
            .await
            .unwrap();
        assert_eq!(stored.0, 7);
        // The token is only handed out once.
        assert_eq!(pairing.poll(&db, &device_code).await.unwrap(), PairPollResponse::Expired);
    }

    #[tokio::test]
    async fn denied_pairing() {
        let db = crate::db::memory().await;
        let pairing = Pairing::default();
        let (device_code, user_code) = pairing.start("Laptop".into(), None).unwrap();
        assert!(pairing.decide(&user_code, 1, false));
        assert_eq!(pairing.poll(&db, &device_code).await.unwrap(), PairPollResponse::Denied);
    }
}
