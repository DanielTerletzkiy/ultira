use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

const KEYCHAIN_SERVICE: &str = "ultira";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub jira: Option<JiraConfig>,
    /// Issue key pinned as the working context, restored on start.
    #[serde(default)]
    pub context_issue: Option<String>,
    /// Login (Atlassian email) for Bitbucket Cloud; the API token is in the keychain.
    #[serde(default)]
    pub bitbucket_cloud_login: Option<String>,
    /// Bitbucket Data Center base URL; the HTTP access token is in the keychain.
    #[serde(default)]
    pub bitbucket_server_url: Option<String>,
    /// Reuse the GitHub CLI's login when no GitHub token is stored.
    #[serde(default = "yes")]
    pub github_use_gh: bool,
    /// Accent colour as `#rrggbb`; `None` uses the default.
    #[serde(default)]
    pub accent: Option<String>,
    /// How often each project (by path) was opened through Ultira, for "most used" sorting.
    #[serde(default)]
    pub open_counts: std::collections::BTreeMap<String, u32>,
    /// Native notifications for new assignments and PR changes.
    #[serde(default = "yes")]
    pub notifications: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            jira: None,
            context_issue: None,
            bitbucket_cloud_login: None,
            bitbucket_server_url: None,
            github_use_gh: true,
            accent: None,
            open_counts: Default::default(),
            notifications: true,
        }
    }
}

fn yes() -> bool {
    true
}

/// Keychain account names for the non-Jira secrets.
pub mod secret {
    pub fn bitbucket_cloud(login: &str) -> String {
        format!("bitbucket-cloud:{login}")
    }

    pub fn bitbucket_server(url: &str) -> String {
        format!("bitbucket-server:{url}")
    }

    pub const GITHUB: &str = "github";
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JiraConfig {
    /// `https://<site>.atlassian.net`, without trailing slash.
    pub site: String,
    pub email: String,
}

impl JiraConfig {
    pub fn new(site: &str, email: &str) -> Self {
        let site = site.trim().trim_end_matches('/');
        let site = if site.starts_with("http") { site.to_string() } else { format!("https://{site}") };
        JiraConfig { site, email: email.trim().to_string() }
    }

    fn keychain_user(&self) -> String {
        format!("jira:{}:{}", self.site, self.email)
    }
}

impl Config {
    pub fn path() -> PathBuf {
        dirs::config_dir().unwrap_or_default().join("ultira/config.json")
    }

    /// A missing or unreadable file yields the default config.
    pub fn load() -> Self {
        std::fs::read_to_string(Self::path()).ok().and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or_default()
    }

    pub fn save(&self) -> Result<()> {
        let path = Self::path();
        std::fs::create_dir_all(path.parent().unwrap_or(&path))?;
        std::fs::write(&path, serde_json::to_string_pretty(self)?).with_context(|| format!("writing {}", path.display()))
    }
}

fn entry(jira: &JiraConfig) -> Result<keyring::Entry> {
    Ok(keyring::Entry::new(KEYCHAIN_SERVICE, &jira.keychain_user())?)
}

pub fn store_token(jira: &JiraConfig, token: &str) -> Result<()> {
    entry(jira)?.set_password(token.trim()).context("saving the API token to the keychain")
}

pub fn load_token(jira: &JiraConfig) -> Option<String> {
    entry(jira).ok()?.get_password().ok()
}

pub fn delete_token(jira: &JiraConfig) -> Result<()> {
    delete_secret(&jira.keychain_user())
}

pub fn store_secret(account: &str, secret: &str) -> Result<()> {
    keyring::Entry::new(KEYCHAIN_SERVICE, account)?.set_password(secret.trim()).context("saving to the keychain")
}

pub fn load_secret(account: &str) -> Option<String> {
    keyring::Entry::new(KEYCHAIN_SERVICE, account).ok()?.get_password().ok()
}

pub fn delete_secret(account: &str) -> Result<()> {
    match keyring::Entry::new(KEYCHAIN_SERVICE, account)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(err) => Err(err.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_site() {
        assert_eq!(JiraConfig::new("c24-sach.atlassian.net/", " me@x.de ").site, "https://c24-sach.atlassian.net");
        assert_eq!(JiraConfig::new("https://a.atlassian.net", "e").site, "https://a.atlassian.net");
    }

    #[test]
    fn config_round_trips_and_tolerates_missing_fields() {
        let cfg = Config {
            jira: Some(JiraConfig::new("a.atlassian.net", "e")),
            context_issue: Some("ABC-1".into()),
            bitbucket_cloud_login: Some("e".into()),
            ..Config::default()
        };
        let back: Config = serde_json::from_str(&serde_json::to_string(&cfg).unwrap()).unwrap();
        assert_eq!(back, cfg);
        assert_eq!(serde_json::from_str::<Config>("{}").unwrap(), Config::default());
        assert!(Config::default().github_use_gh);
    }
}
