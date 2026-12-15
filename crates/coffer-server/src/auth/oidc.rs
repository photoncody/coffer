//! Single sign-on with OpenID Connect (authorization code flow with PKCE).
//!
//! The provider is discovered on first use rather than at startup, so Coffer
//! starts even when the identity provider is briefly unreachable.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use openidconnect::core::{CoreAuthenticationFlow, CoreClient, CoreProviderMetadata};
use openidconnect::{
    AuthorizationCode, ClientId, ClientSecret, CsrfToken, EndpointMaybeSet, EndpointNotSet, EndpointSet, IssuerUrl,
    Nonce, OAuth2TokenResponse, PkceCodeChallenge, PkceCodeVerifier, RedirectUrl, Scope, TokenResponse,
};
use serde_json::Value;
use sqlx::SqlitePool;
use tokio::sync::RwLock;

use crate::config::OidcConfig;
use crate::util::now;

type Client =
    CoreClient<EndpointSet, EndpointNotSet, EndpointNotSet, EndpointNotSet, EndpointMaybeSet, EndpointMaybeSet>;

const LOGIN_TIMEOUT: Duration = Duration::from_secs(600);

struct Discovered {
    client: Client,
    issuer: String,
    userinfo_url: Option<String>,
    fetched: Instant,
}

struct PendingLogin {
    verifier: String,
    nonce: String,
    return_to: String,
    created: Instant,
}

pub struct Oidc {
    config: OidcConfig,
    redirect_url: String,
    http: reqwest::Client,
    discovered: RwLock<Option<Discovered>>,
    pending: Mutex<HashMap<String, PendingLogin>>,
}

/// What the provider told us about the user.
#[derive(Debug, Clone)]
pub struct Identity {
    pub issuer: String,
    pub subject: String,
    pub username: String,
    pub display_name: Option<String>,
    pub email: Option<String>,
    pub groups: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum LoginError {
    #[error("The sign-in link expired or was already used. Please try again.")]
    UnknownState,
    #[error("Your account is not in a group that may use Coffer. Ask an administrator for access.")]
    NotAllowed,
    #[error("Your Coffer account is disabled.")]
    Disabled,
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

impl Oidc {
    pub fn new(config: OidcConfig, base_url: &str) -> Result<Self> {
        let http = reqwest::Client::builder()
            // Following redirects during token exchange is an SSRF risk.
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(15))
            .build()?;
        Ok(Self {
            config,
            redirect_url: format!("{base_url}/auth/oidc/callback"),
            http,
            discovered: RwLock::new(None),
            pending: Mutex::new(HashMap::new()),
        })
    }

    pub fn redirect_url(&self) -> &str {
        &self.redirect_url
    }

    async fn discover(&self) -> Result<()> {
        {
            let guard = self.discovered.read().await;
            if guard.as_ref().is_some_and(|d| d.fetched.elapsed() < Duration::from_secs(3600)) {
                return Ok(());
            }
        }
        let issuer = IssuerUrl::new(self.config.issuer.clone()).context("invalid issuer URL")?;
        let metadata = CoreProviderMetadata::discover_async(issuer, &self.http)
            .await
            .with_context(|| format!("OIDC discovery failed for {}", self.config.issuer))?;
        let userinfo_url = metadata.userinfo_endpoint().map(|u| u.url().to_string());
        let issuer = metadata.issuer().to_string();
        let client = CoreClient::from_provider_metadata(
            metadata,
            ClientId::new(self.config.client_id.clone()),
            self.config.client_secret.clone().map(ClientSecret::new),
        )
        .set_redirect_uri(RedirectUrl::new(self.redirect_url.clone())?);
        *self.discovered.write().await = Some(Discovered { client, issuer, userinfo_url, fetched: Instant::now() });
        Ok(())
    }

    /// Starts a login and returns the provider URL to send the browser to.
    pub async fn begin(&self, return_to: String) -> Result<String> {
        self.discover().await?;
        let guard = self.discovered.read().await;
        let d = guard.as_ref().ok_or_else(|| anyhow!("provider not discovered"))?;
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let mut request =
            d.client.authorize_url(CoreAuthenticationFlow::AuthorizationCode, CsrfToken::new_random, Nonce::new_random);
        for scope in self.config.scopes.iter().filter(|s| *s != "openid") {
            request = request.add_scope(Scope::new(scope.clone()));
        }
        let (url, state, nonce) = request.set_pkce_challenge(challenge).url();

        let mut pending = self.pending.lock().unwrap();
        pending.retain(|_, p| p.created.elapsed() < LOGIN_TIMEOUT);
        if pending.len() > 10_000 {
            bail!("too many sign-ins in progress");
        }
        pending.insert(
            state.secret().clone(),
            PendingLogin {
                verifier: verifier.secret().clone(),
                nonce: nonce.secret().clone(),
                return_to,
                created: Instant::now(),
            },
        );
        Ok(url.to_string())
    }

    /// Finishes a login: exchanges the code and verifies the ID token.
    /// Returns the identity and where to send the browser afterwards.
    pub async fn complete(&self, code: &str, state: &str) -> Result<(Identity, String), LoginError> {
        let login = {
            let mut pending = self.pending.lock().unwrap();
            pending.remove(state).filter(|p| p.created.elapsed() < LOGIN_TIMEOUT)
        }
        .ok_or(LoginError::UnknownState)?;

        self.discover().await?;
        let guard = self.discovered.read().await;
        let d = guard.as_ref().ok_or_else(|| anyhow!("provider not discovered"))?;

        let token = d
            .client
            .exchange_code(AuthorizationCode::new(code.to_string()))
            .context("provider has no token endpoint")?
            .set_pkce_verifier(PkceCodeVerifier::new(login.verifier))
            .request_async(&self.http)
            .await
            .context("token exchange failed")?;
        let id_token = token.id_token().context("provider returned no ID token")?;
        let claims = id_token
            .claims(&d.client.id_token_verifier(), &Nonce::new(login.nonce))
            .context("ID token verification failed")?;

        // The signature is verified above, so the raw payload can be read
        // for claims the library does not model (groups, custom usernames).
        let mut raw = decode_jwt_payload(&id_token.to_string())?;
        let needs_userinfo = lookup_claim(&raw, &self.config.groups_claim).is_none()
            || lookup_claim(&raw, &self.config.username_claim).is_none();
        if needs_userinfo && let Some(url) = &d.userinfo_url {
            match self.fetch_userinfo(url, token.access_token().secret()).await {
                Ok(Value::Object(info))
                    if info.get("sub").and_then(Value::as_str) == Some(claims.subject().as_str()) =>
                {
                    if let Value::Object(map) = &mut raw {
                        for (k, v) in info {
                            map.entry(k).or_insert(v);
                        }
                    }
                }
                Ok(_) => tracing::warn!("userinfo response did not match the ID token subject; ignored"),
                Err(e) => tracing::warn!(error = %e, "userinfo request failed"),
            }
        }

        let subject = claims.subject().to_string();
        let username = lookup_claim(&raw, &self.config.username_claim)
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| claims.email().map(|e| e.to_string()))
            .unwrap_or_else(|| subject.clone());
        let identity = Identity {
            issuer: d.issuer.clone(),
            subject,
            username,
            display_name: claims.name().and_then(|n| n.get(None)).map(|n| n.to_string()),
            email: claims.email().map(|e| e.to_string()),
            groups: groups_from_claim(lookup_claim(&raw, &self.config.groups_claim)),
        };
        Ok((identity, login.return_to))
    }

    async fn fetch_userinfo(&self, url: &str, access_token: &str) -> Result<Value> {
        let response = self.http.get(url).bearer_auth(access_token).send().await?;
        if !response.status().is_success() {
            bail!("userinfo returned {}", response.status());
        }
        Ok(response.json().await?)
    }

    /// Decides whether the identity may sign in and whether it is an admin.
    pub fn roles(&self, identity: &Identity) -> Result<bool, LoginError> {
        let in_group = |g: &Option<String>| g.as_ref().is_some_and(|g| identity.groups.iter().any(|have| have == g));
        let is_admin = in_group(&self.config.admin_group);
        let allowed = is_admin || self.config.user_group.is_none() || in_group(&self.config.user_group);
        if !allowed {
            return Err(LoginError::NotAllowed);
        }
        Ok(is_admin)
    }

    /// Creates or updates the Coffer user for an identity; returns its id.
    /// Group membership is re-read on every login, so changing groups in the
    /// identity provider takes effect at the next sign-in.
    pub async fn upsert_user(&self, db: &SqlitePool, identity: &Identity, is_admin: bool) -> Result<i64, LoginError> {
        let existing: Option<(i64, bool)> = sqlx::query_as(
            "SELECT id, disabled FROM users WHERE auth_source = 'oidc' AND oidc_issuer = ? AND oidc_subject = ?",
        )
        .bind(&identity.issuer)
        .bind(&identity.subject)
        .fetch_optional(db)
        .await
        .map_err(anyhow::Error::from)?;
        match existing {
            Some((_, true)) => Err(LoginError::Disabled),
            Some((id, false)) => {
                sqlx::query("UPDATE users SET username = ?, display_name = ?, email = ?, is_admin = ? WHERE id = ?")
                    .bind(&identity.username)
                    .bind(&identity.display_name)
                    .bind(&identity.email)
                    .bind(is_admin)
                    .bind(id)
                    .execute(db)
                    .await
                    .map_err(anyhow::Error::from)?;
                Ok(id)
            }
            None => {
                let id = sqlx::query(
                    "INSERT INTO users (username, display_name, email, auth_source, oidc_issuer, oidc_subject, is_admin, created_at) \
                     VALUES (?, ?, ?, 'oidc', ?, ?, ?, ?)",
                )
                .bind(&identity.username)
                .bind(&identity.display_name)
                .bind(&identity.email)
                .bind(&identity.issuer)
                .bind(&identity.subject)
                .bind(is_admin)
                .bind(now())
                .execute(db)
                .await
                .map_err(anyhow::Error::from)?
                .last_insert_rowid();
                tracing::info!(username = %identity.username, is_admin, "created user from single sign-on");
                Ok(id)
            }
        }
    }
}

fn decode_jwt_payload(jwt: &str) -> Result<Value> {
    let payload = jwt.split('.').nth(1).context("malformed ID token")?;
    let bytes = URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).context("malformed ID token payload")?;
    Ok(serde_json::from_slice(&bytes)?)
}

/// Looks up a claim; dots in `path` address nested objects.
fn lookup_claim<'a>(claims: &'a Value, path: &str) -> Option<&'a Value> {
    if let Some(v) = claims.get(path) {
        return Some(v);
    }
    path.split('.').try_fold(claims, |v, key| v.get(key))
}

/// Groups may come as a list of strings or as one string.
fn groups_from_claim(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).map(str::to_string).collect(),
        Some(Value::String(s)) => s.split([',', ' ']).filter(|g| !g.is_empty()).map(str::to_string).collect(),
        _ => Vec::new(),
    }
}

/// Only paths inside Coffer are allowed as a post-login destination.
pub fn sanitize_return_to(return_to: Option<&str>) -> String {
    match return_to {
        Some(p) if p.starts_with('/') && !p.starts_with("//") && !p.contains('\\') => p.to_string(),
        _ => "/".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn oidc(admin: Option<&str>, user: Option<&str>) -> Oidc {
        Oidc::new(
            OidcConfig {
                issuer: "https://id.example.com".into(),
                client_id: "c".into(),
                client_secret: None,
                scopes: vec!["openid".into()],
                groups_claim: "groups".into(),
                admin_group: admin.map(str::to_string),
                user_group: user.map(str::to_string),
                username_claim: "preferred_username".into(),
                button_label: "SSO".into(),
            },
            "https://coffer.example.com",
        )
        .unwrap()
    }

    fn identity(groups: &[&str]) -> Identity {
        Identity {
            issuer: "i".into(),
            subject: "s".into(),
            username: "u".into(),
            display_name: None,
            email: None,
            groups: groups.iter().map(|g| g.to_string()).collect(),
        }
    }

    #[test]
    fn group_rules() {
        let o = oidc(Some("admins"), Some("players"));
        assert!(o.roles(&identity(&["admins"])).unwrap());
        assert!(!o.roles(&identity(&["players"])).unwrap());
        assert!(matches!(o.roles(&identity(&["others"])), Err(LoginError::NotAllowed)));

        let open = oidc(Some("admins"), None);
        assert!(!open.roles(&identity(&[])).unwrap());
    }

    #[test]
    fn claim_lookup() {
        let claims = json!({"groups": ["a", "b"], "realm_access": {"roles": ["x"]}, "g": "c, d"});
        assert_eq!(groups_from_claim(lookup_claim(&claims, "groups")), vec!["a", "b"]);
        assert_eq!(groups_from_claim(lookup_claim(&claims, "realm_access.roles")), vec!["x"]);
        assert_eq!(groups_from_claim(lookup_claim(&claims, "g")), vec!["c", "d"]);
        assert!(groups_from_claim(lookup_claim(&claims, "missing")).is_empty());
    }

    #[test]
    fn return_to_is_local() {
        assert_eq!(sanitize_return_to(Some("/games/3")), "/games/3");
        assert_eq!(sanitize_return_to(Some("//evil.example")), "/");
        assert_eq!(sanitize_return_to(Some("https://evil.example")), "/");
        assert_eq!(sanitize_return_to(Some("/\\evil")), "/");
        assert_eq!(sanitize_return_to(None), "/");
    }
}
