use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Mutex;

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
    /// Seconds between background checks (30 s … 15 min).
    #[serde(default = "default_refresh")]
    pub refresh_secs: u64,
    /// AI agents: how to start them and when one counts as stalled.
    #[serde(default)]
    pub agents: AgentPrefs,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentPrefs {
    /// Agent tool started from a ticket (`claude`).
    #[serde(default = "default_agent_tool")]
    pub tool: String,
    /// `desktop` (the tool's app) or `cli` (a terminal).
    #[serde(default = "default_agent_launch")]
    pub launch: String,
    /// Terminal for CLI launches: `iterm2`, `terminal`, `ghostty`, `warp`, `wezterm`.
    #[serde(default = "default_agent_terminal")]
    pub terminal: String,
    /// Minutes without activity after which a working agent counts as stalled.
    #[serde(default = "default_stalled_minutes")]
    pub stalled_minutes: u32,
    /// Agent notifications: `off`, `cli` (terminal agents; desktop apps notify on their own) or `all`.
    #[serde(default = "default_agent_notify")]
    pub notify: String,
}

impl Default for AgentPrefs {
    fn default() -> Self {
        AgentPrefs {
            tool: default_agent_tool(),
            launch: default_agent_launch(),
            terminal: default_agent_terminal(),
            stalled_minutes: default_stalled_minutes(),
            notify: default_agent_notify(),
        }
    }
}

fn default_agent_tool() -> String {
    "claude".into()
}

fn default_agent_launch() -> String {
    "desktop".into()
}

fn default_agent_terminal() -> String {
    "iterm2".into()
}

fn default_agent_notify() -> String {
    "cli".into()
}

fn default_stalled_minutes() -> u32 {
    10
}

fn default_refresh() -> u64 {
    180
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
            refresh_secs: default_refresh(),
            agents: AgentPrefs::default(),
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

// All tokens live in ONE keychain item (service "ultira", account "tokens") holding a JSON map,
// read once per process. macOS asks for keychain access per item and per code signature, so a
// single item means a single prompt (and "Always Allow" covers every token).
const VAULT_ACCOUNT: &str = "tokens";

#[derive(Default)]
struct Vault {
    secrets: BTreeMap<String, String>,
    /// Accounts already looked up and absent, so they don't hit the keychain again.
    missing: BTreeSet<String>,
}

static VAULT: Mutex<Option<Vault>> = Mutex::new(None);

fn vault_entry() -> Result<keyring::Entry> {
    Ok(keyring::Entry::new(KEYCHAIN_SERVICE, VAULT_ACCOUNT)?)
}

/// The vault's raw JSON. On macOS it's read through Apple's `security` tool: the keychain
/// remembers "Always Allow" per *reading app*, and for an unsigned or self-signed app that is
/// the exact build — so every rebuild of Ultira would ask again. `/usr/bin/security` is signed by
/// Apple and never changes, so one "Always Allow" lasts. Falls back to the keychain API.
fn read_vault() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("/usr/bin/security")
            .args(["find-generic-password", "-s", KEYCHAIN_SERVICE, "-a", VAULT_ACCOUNT, "-w"])
            .output()
            .ok()?;
        if out.status.success() {
            return String::from_utf8(out.stdout).ok().map(|s| s.trim_end_matches('\n').to_string());
        }
        // 44 = item not found: nothing stored yet (or only legacy items). Other failures (denied)
        // fall through to the keychain API, which can still ask.
        if out.status.code() == Some(44) {
            return None;
        }
    }
    vault_entry().ok()?.get_password().ok()
}

fn with_vault<R>(f: impl FnOnce(&mut Vault) -> R) -> R {
    let mut guard = VAULT.lock().unwrap_or_else(|e| e.into_inner());
    let vault = guard.get_or_insert_with(|| Vault {
        secrets: read_vault().and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or_default(),
        missing: BTreeSet::new(),
    });
    f(vault)
}

fn save(vault: &Vault) -> Result<()> {
    vault_entry()?.set_password(&serde_json::to_string(&vault.secrets)?).context("saving to the keychain")
}

/// Tokens stored by older versions in one item each: moved into the vault on first use.
fn take_legacy(account: &str) -> Option<String> {
    let entry = keyring::Entry::new(KEYCHAIN_SERVICE, account).ok()?;
    let secret = entry.get_password().ok()?;
    let _ = entry.delete_credential();
    Some(secret)
}

pub fn load_secret(account: &str) -> Option<String> {
    with_vault(|vault| {
        if let Some(secret) = vault.secrets.get(account) {
            return Some(secret.clone());
        }
        if vault.missing.contains(account) {
            return None;
        }
        match take_legacy(account) {
            Some(secret) => {
                vault.secrets.insert(account.to_string(), secret.clone());
                save(vault).ok();
                Some(secret)
            }
            None => {
                vault.missing.insert(account.to_string());
                None
            }
        }
    })
}

pub fn store_secret(account: &str, secret: &str) -> Result<()> {
    with_vault(|vault| {
        vault.missing.remove(account);
        vault.secrets.insert(account.to_string(), secret.trim().to_string());
        save(vault)
    })
}

pub fn delete_secret(account: &str) -> Result<()> {
    let _ = take_legacy(account);
    with_vault(|vault| {
        vault.missing.insert(account.to_string());
        if vault.secrets.remove(account).is_some() { save(vault) } else { Ok(()) }
    })
}

pub fn store_token(jira: &JiraConfig, token: &str) -> Result<()> {
    store_secret(&jira.keychain_user(), token)
}

pub fn load_token(jira: &JiraConfig) -> Option<String> {
    load_secret(&jira.keychain_user())
}

pub fn delete_token(jira: &JiraConfig) -> Result<()> {
    delete_secret(&jira.keychain_user())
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
