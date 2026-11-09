use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

const KEYCHAIN_SERVICE: &str = "ultira";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub jira: Option<JiraConfig>,
    /// Issue key pinned as the working context, restored on start.
    #[serde(default)]
    pub context_issue: Option<String>,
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
    match entry(jira)?.delete_credential() {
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
        let cfg = Config { jira: Some(JiraConfig::new("a.atlassian.net", "e")), context_issue: Some("ABC-1".into()) };
        let back: Config = serde_json::from_str(&serde_json::to_string(&cfg).unwrap()).unwrap();
        assert_eq!(back, cfg);
        assert_eq!(serde_json::from_str::<Config>("{}").unwrap(), Config::default());
    }
}
