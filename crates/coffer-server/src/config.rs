//! Configuration, read from environment variables.
//!
//! Every variable can also be given as `NAME_FILE`, a path to a file that
//! holds the value (for Docker secrets). See docs/02-configuration.md.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use ipnet::IpNet;
use url::Url;

#[derive(Debug, Clone)]
pub struct Config {
    /// Public URL users reach Coffer at, without a trailing slash.
    pub base_url: Url,
    /// Path part of `base_url` without a trailing slash: "" or "/coffer".
    pub base_path: String,
    pub bind: SocketAddr,
    pub library_path: PathBuf,
    pub data_path: PathBuf,
    pub trusted_proxies: Vec<IpNet>,
    pub oidc: Option<OidcConfig>,
    pub local_admin: Option<LocalAdminConfig>,
    pub igdb: Option<IgdbConfig>,
    pub nexus: Option<NexusConfig>,
    pub scan_interval: Option<Duration>,
    pub session_days: i64,
    /// Save versions kept per user and game.
    pub save_versions: usize,
    pub save_max_bytes: u64,
    pub mod_max_bytes: u64,
    /// Where the Ludusavi manifest is downloaded from; `None` turns the
    /// download off (only custom save paths work then).
    pub manifest_url: Option<String>,
}

#[derive(Debug, Clone)]
pub struct OidcConfig {
    pub issuer: String,
    pub client_id: String,
    pub client_secret: Option<String>,
    pub scopes: Vec<String>,
    /// Claim holding the user's groups. Dots address nested claims,
    /// e.g. `realm_access.roles`.
    pub groups_claim: String,
    pub admin_group: Option<String>,
    /// When unset, every user the provider authenticates may sign in.
    pub user_group: Option<String>,
    pub username_claim: String,
    pub button_label: String,
}

#[derive(Clone)]
pub struct LocalAdminConfig {
    pub username: String,
    pub password: String,
}

impl std::fmt::Debug for LocalAdminConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalAdminConfig").field("username", &self.username).finish_non_exhaustive()
    }
}

#[derive(Clone)]
pub struct IgdbConfig {
    pub client_id: String,
    pub client_secret: String,
}

impl std::fmt::Debug for IgdbConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IgdbConfig").field("client_id", &self.client_id).finish_non_exhaustive()
    }
}

/// Nexus Mods lookups and downloads, with the admin's own API key.
#[derive(Clone)]
pub struct NexusConfig {
    pub api_key: String,
    /// Without a trailing slash. Only tests change it.
    pub api_url: String,
}

impl std::fmt::Debug for NexusConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NexusConfig").field("api_url", &self.api_url).finish_non_exhaustive()
    }
}

impl Config {
    pub fn from_env() -> Result<Self> {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    /// Builds the config from any variable source (tests pass a map).
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self> {
        let get = |name: &str| -> Result<Option<String>> {
            if let Some(v) = lookup(name).filter(|v| !v.trim().is_empty()) {
                return Ok(Some(v.trim().to_string()));
            }
            let file_var = format!("{name}_FILE");
            if let Some(path) = lookup(&file_var).filter(|v| !v.trim().is_empty()) {
                let v =
                    std::fs::read_to_string(path.trim()).with_context(|| format!("{file_var}: cannot read {path}"))?;
                return Ok(Some(v.trim().to_string()).filter(|v| !v.is_empty()));
            }
            Ok(None)
        };

        let oidc = match get("COFFER_OIDC_ISSUER")? {
            None => None,
            Some(issuer) => Some(OidcConfig {
                issuer,
                client_id: get("COFFER_OIDC_CLIENT_ID")?
                    .context("COFFER_OIDC_CLIENT_ID is required when COFFER_OIDC_ISSUER is set")?,
                client_secret: get("COFFER_OIDC_CLIENT_SECRET")?,
                scopes: get("COFFER_OIDC_SCOPES")?
                    .unwrap_or_else(|| "openid profile email".into())
                    .split([' ', ','])
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect(),
                groups_claim: get("COFFER_OIDC_GROUPS_CLAIM")?.unwrap_or_else(|| "groups".into()),
                admin_group: get("COFFER_OIDC_ADMIN_GROUP")?,
                user_group: get("COFFER_OIDC_USER_GROUP")?,
                username_claim: get("COFFER_OIDC_USERNAME_CLAIM")?.unwrap_or_else(|| "preferred_username".into()),
                button_label: get("COFFER_OIDC_BUTTON_LABEL")?.unwrap_or_else(|| "Sign in with SSO".into()),
            }),
        };

        let local_admin = get("COFFER_ADMIN_PASSWORD")?.map(|password| LocalAdminConfig {
            username: get("COFFER_ADMIN_USERNAME").ok().flatten().unwrap_or_else(|| "admin".into()),
            password,
        });
        if let Some(admin) = &local_admin
            && admin.password.chars().count() < 12
        {
            bail!("COFFER_ADMIN_PASSWORD must be at least 12 characters long");
        }
        if oidc.is_none() && local_admin.is_none() {
            bail!(
                "no way to sign in is configured: set COFFER_OIDC_ISSUER (single sign-on) \
                 and/or COFFER_ADMIN_PASSWORD (local admin account)"
            );
        }

        let igdb = match (get("COFFER_IGDB_CLIENT_ID")?, get("COFFER_IGDB_CLIENT_SECRET")?) {
            (Some(client_id), Some(client_secret)) => Some(IgdbConfig { client_id, client_secret }),
            (None, None) => None,
            _ => bail!("set both COFFER_IGDB_CLIENT_ID and COFFER_IGDB_CLIENT_SECRET, or neither"),
        };

        let nexus = get("COFFER_NEXUS_API_KEY")?
            .map(|api_key| NexusConfig { api_key, api_url: "https://api.nexusmods.com/v1".into() });

        let base_url_raw = get("COFFER_BASE_URL")?;
        if base_url_raw.is_none() && oidc.is_some() {
            bail!("COFFER_BASE_URL is required when single sign-on is enabled");
        }
        let base_url_raw = base_url_raw.unwrap_or_else(|| "http://localhost:8080".into());
        let mut base_url =
            Url::parse(&base_url_raw).with_context(|| format!("COFFER_BASE_URL is not a valid URL: {base_url_raw}"))?;
        if !matches!(base_url.scheme(), "http" | "https") {
            bail!("COFFER_BASE_URL must start with http:// or https://");
        }
        if base_url.query().is_some() || base_url.fragment().is_some() {
            bail!("COFFER_BASE_URL must not contain a query or fragment");
        }
        let base_path = base_url.path().trim_end_matches('/').to_string();
        base_url.set_path(&base_path);

        let bind = get("COFFER_BIND")?.unwrap_or_else(|| "0.0.0.0:8080".into());
        let bind = bind.parse().with_context(|| format!("COFFER_BIND is not an address: {bind}"))?;

        let trusted_proxies = get("COFFER_TRUSTED_PROXIES")?
            .unwrap_or_default()
            .split([',', ' '])
            .filter(|s| !s.is_empty())
            .map(|s| {
                s.parse::<IpNet>()
                    .or_else(|_| s.parse::<std::net::IpAddr>().map(IpNet::from))
                    .with_context(|| format!("COFFER_TRUSTED_PROXIES: not an IP or CIDR: {s}"))
            })
            .collect::<Result<Vec<_>>>()?;

        let scan_minutes: u64 = match get("COFFER_SCAN_INTERVAL_MINUTES")? {
            Some(v) => v.parse().context("COFFER_SCAN_INTERVAL_MINUTES must be a whole number")?,
            None => 60,
        };
        let session_days: i64 = match get("COFFER_SESSION_DAYS")? {
            Some(v) => v.parse().context("COFFER_SESSION_DAYS must be a whole number")?,
            None => 30,
        };

        let save_versions: usize = match get("COFFER_SAVE_VERSIONS")? {
            Some(v) => v.parse().context("COFFER_SAVE_VERSIONS must be a whole number")?,
            None => 10,
        };
        let save_max_mb: u64 = match get("COFFER_SAVE_MAX_MB")? {
            Some(v) => v.parse().context("COFFER_SAVE_MAX_MB must be a whole number")?,
            None => 1024,
        };
        let mod_max_mb: u64 = match get("COFFER_MOD_MAX_MB")? {
            Some(v) => v.parse().context("COFFER_MOD_MAX_MB must be a whole number")?,
            None => 8192,
        };
        let manifest_url = match get("COFFER_LUDUSAVI_MANIFEST_URL")? {
            Some(v) if v.eq_ignore_ascii_case("off") || v.eq_ignore_ascii_case("none") => None,
            Some(v) => Some(v),
            None => Some(crate::saves::manifest::DEFAULT_URL.to_string()),
        };

        Ok(Config {
            save_versions: save_versions.max(1),
            save_max_bytes: save_max_mb.max(1) * 1_048_576,
            mod_max_bytes: mod_max_mb.max(1) * 1_048_576,
            manifest_url,
            base_url,
            base_path,
            bind,
            library_path: get("COFFER_LIBRARY_PATH")?.unwrap_or_else(|| "/games".into()).into(),
            data_path: get("COFFER_DATA_PATH")?.unwrap_or_else(|| "/data".into()).into(),
            trusted_proxies,
            oidc,
            local_admin,
            igdb,
            nexus,
            scan_interval: (scan_minutes > 0).then(|| Duration::from_secs(scan_minutes * 60)),
            session_days: session_days.max(1),
        })
    }

    /// `base_url` as a string without a trailing slash.
    pub fn base(&self) -> String {
        self.base_url.as_str().trim_end_matches('/').to_string()
    }

    pub fn secure_cookies(&self) -> bool {
        self.base_url.scheme() == "https"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn cfg(vars: &[(&str, &str)]) -> Result<Config> {
        let map: HashMap<String, String> = vars.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        Config::from_lookup(|k| map.get(k).cloned())
    }

    #[test]
    fn requires_a_login_method() {
        assert!(cfg(&[]).is_err());
    }

    #[test]
    fn local_admin_only_defaults() {
        let c = cfg(&[("COFFER_ADMIN_PASSWORD", "correct horse battery")]).unwrap();
        assert_eq!(c.base(), "http://localhost:8080");
        assert_eq!(c.base_path, "");
        assert_eq!(c.local_admin.unwrap().username, "admin");
        assert_eq!(c.scan_interval, Some(Duration::from_secs(3600)));
        assert_eq!(c.save_versions, 10);
        assert_eq!(c.save_max_bytes, 1024 * 1_048_576);
        assert!(c.manifest_url.unwrap().contains("ludusavi-manifest"));
        let off = cfg(&[("COFFER_ADMIN_PASSWORD", "correct horse battery"), ("COFFER_LUDUSAVI_MANIFEST_URL", "off")]);
        assert!(off.unwrap().manifest_url.is_none());
    }

    #[test]
    fn short_password_rejected() {
        assert!(cfg(&[("COFFER_ADMIN_PASSWORD", "short")]).is_err());
    }

    #[test]
    fn oidc_needs_base_url_and_client() {
        assert!(cfg(&[("COFFER_OIDC_ISSUER", "https://id.example.com/")]).is_err());
        let c = cfg(&[
            ("COFFER_OIDC_ISSUER", "https://id.example.com/application/o/coffer/"),
            ("COFFER_OIDC_CLIENT_ID", "abc"),
            ("COFFER_BASE_URL", "https://example.com/coffer/"),
            ("COFFER_OIDC_ADMIN_GROUP", "coffer-admins"),
            ("COFFER_TRUSTED_PROXIES", "172.16.0.0/12, 10.0.0.5"),
        ])
        .unwrap();
        assert_eq!(c.base(), "https://example.com/coffer");
        assert_eq!(c.base_path, "/coffer");
        assert!(c.secure_cookies());
        assert_eq!(c.trusted_proxies.len(), 2);
        let oidc = c.oidc.unwrap();
        assert_eq!(oidc.groups_claim, "groups");
        assert_eq!(oidc.admin_group.as_deref(), Some("coffer-admins"));
        assert_eq!(oidc.user_group, None);
    }

    #[test]
    fn reads_file_variants() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pw");
        std::fs::write(&path, "from a secret file\n").unwrap();
        let c = cfg(&[("COFFER_ADMIN_PASSWORD_FILE", path.to_str().unwrap())]).unwrap();
        assert_eq!(c.local_admin.unwrap().password, "from a secret file");
    }
}
