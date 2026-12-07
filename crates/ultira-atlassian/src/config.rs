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
    /// UI zoom in percent (80…200), like an IDE's zoom.
    #[serde(default = "default_zoom")]
    pub zoom: u32,
    /// How often each project (by path) was opened through Ultira, for "most used" sorting.
    #[serde(default)]
    pub open_counts: std::collections::BTreeMap<String, u32>,
    /// Native notifications for new assignments and PR changes.
    #[serde(default = "yes")]
    pub notifications: bool,
    /// Which of those changes notify (all of them by default).
    #[serde(default)]
    pub notify: NotifyKinds,
    /// Seconds between background checks (30 s … 15 min).
    #[serde(default = "default_refresh")]
    pub refresh_secs: u64,
    /// AI agents: how to start them and when one counts as stalled.
    #[serde(default)]
    pub agents: AgentPrefs,
    /// Hide tickets in Jira spaces where nothing changed for this many days (0: only archived).
    #[serde(default = "default_dormant_days")]
    pub dormant_days: u32,
    /// What else starting work on a ticket (Create branch, Start agent) does, as last ticked.
    #[serde(default)]
    pub start: StartPrefs,
    /// Where to look for repositories, what to leave out, and how projects were opened.
    #[serde(default)]
    pub projects: ProjectPrefs,
    /// Look for a new Ultira release at launch and every few hours.
    #[serde(default = "yes")]
    pub check_updates: bool,
    /// A fork (`owner/repo`) to take Ultira releases from instead of the official repository.
    #[serde(default)]
    pub update_repo: Option<String>,
}

/// Which background changes show a system notification; the Activity card lists them all anyway.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NotifyKinds {
    pub assigned: bool,
    pub review_requests: bool,
    /// Approvals and requested changes on your PRs.
    pub reviews: bool,
    /// Builds failing or fixed.
    pub builds: bool,
    /// Merged or declined.
    pub merges: bool,
    /// New comments on your PRs.
    pub comments: bool,
    pub mentions: bool,
}

impl Default for NotifyKinds {
    fn default() -> Self {
        NotifyKinds { assigned: true, review_requests: true, reviews: true, builds: true, merges: true, comments: true, mentions: true }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectPrefs {
    /// Folders scanned besides the default ones (`~/…` allowed).
    pub roots: Vec<String>,
    /// Default folders not to scan.
    pub skipped_roots: Vec<String>,
    /// Repositories, or folders of them, left out of the project list.
    pub hidden: Vec<String>,
    /// The IDE each project (by path) last opened in through Ultira, and when.
    pub opened: BTreeMap<String, Opened>,
    /// When Ultira last opened each project (by path) in a terminal or Finder, Unix seconds.
    pub visited: BTreeMap<String, u64>,
    /// The IDE a project (by path) always opens in ("Set as default").
    pub default_ide: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Opened {
    pub ide: String,
    /// Unix seconds.
    pub at: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartPrefs {
    /// Move a ticket that is still to do to In Progress.
    #[serde(default = "yes")]
    pub in_progress: bool,
    /// Take a ticket nobody has (one a teammate has is asked about every time).
    #[serde(default = "yes")]
    pub assign: bool,
    /// Open the branch in the project's IDE (Create branch).
    #[serde(default = "yes")]
    pub open_ide: bool,
}

impl Default for StartPrefs {
    fn default() -> Self {
        StartPrefs { in_progress: true, assign: true, open_ide: true }
    }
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

fn default_zoom() -> u32 {
    100
}

fn default_dormant_days() -> u32 {
    90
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
            zoom: default_zoom(),
            open_counts: Default::default(),
            notifications: true,
            refresh_secs: default_refresh(),
            agents: AgentPrefs::default(),
            dormant_days: default_dormant_days(),
            start: StartPrefs::default(),
            projects: ProjectPrefs::default(),
            notify: NotifyKinds::default(),
            check_updates: true,
            update_repo: None,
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
    /// The stored item couldn't be read (access denied) or understood: saving would replace
    /// every token in it with just the new one, so it's refused.
    unreadable: bool,
}

static VAULT: Mutex<Option<Vault>> = Mutex::new(None);

/// Sandboxed test runs keep their (fake) secrets in a plain file next to the sandbox instead of
/// the keychain, so they never prompt for, read or overwrite the real tokens.
#[cfg(feature = "sandbox")]
fn sandbox_vault() -> Option<PathBuf> {
    std::env::var_os("ULTIRA_SANDBOX").map(|dir| PathBuf::from(dir).join("vault.json"))
}

#[cfg(not(feature = "sandbox"))]
fn sandbox_vault() -> Option<PathBuf> {
    None
}

fn vault_entry() -> Result<keyring::Entry> {
    Ok(keyring::Entry::new(KEYCHAIN_SERVICE, VAULT_ACCOUNT)?)
}

enum Stored {
    Found(String),
    Absent,
    Unreadable,
}

/// The vault's raw JSON. On macOS it's read through Apple's `security` tool: the keychain
/// remembers "Always Allow" per *reading app*, and for an unsigned or self-signed app that is
/// the exact build — so every rebuild of Ultira would ask again. `/usr/bin/security` is signed by
/// Apple and never changes, so one "Always Allow" lasts. Falls back to the keychain API.
fn read_vault() -> Stored {
    if let Some(file) = sandbox_vault() {
        return match std::fs::read_to_string(file) {
            Ok(raw) => Stored::Found(raw),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Stored::Absent,
            Err(_) => Stored::Unreadable,
        };
    }
    #[cfg(target_os = "macos")]
    if let Ok(out) = std::process::Command::new("/usr/bin/security")
        .args(["find-generic-password", "-s", KEYCHAIN_SERVICE, "-a", VAULT_ACCOUNT, "-w"])
        .output()
    {
        if out.status.success() {
            return match String::from_utf8(out.stdout) {
                Ok(text) => Stored::Found(unhex(text.trim_end_matches('\n'))),
                Err(_) => Stored::Unreadable,
            };
        }
        // 44 = item not found: nothing stored yet (or only legacy items).
        if out.status.code() == Some(44) {
            return Stored::Absent;
        }
        // Denied or cancelled: the keychain API below can still ask.
    }
    match vault_entry().map(|e| e.get_password()) {
        Ok(Ok(raw)) => Stored::Found(raw),
        Ok(Err(keyring::Error::NoEntry)) => Stored::Absent,
        _ => Stored::Unreadable,
    }
}

/// `security -w` prints data with non-printable or non-ASCII bytes as hex; JSON never is hex.
fn unhex(text: &str) -> String {
    let looks_hex = text.len().is_multiple_of(2) && !text.is_empty() && text.bytes().all(|b| b.is_ascii_hexdigit());
    if !looks_hex {
        return text.to_string();
    }
    let bytes: Option<Vec<u8>> = (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok()).collect();
    bytes.and_then(|b| String::from_utf8(b).ok()).unwrap_or_else(|| text.to_string())
}

/// Writes the vault through `security` too (data on stdin, never in argv), so Ultira itself
/// never needs write access to the item; falls back to the keychain API.
fn write_vault(json: &str) -> Result<()> {
    if let Some(file) = sandbox_vault() {
        return std::fs::write(file, json).context("saving the sandbox vault");
    }
    #[cfg(target_os = "macos")]
    {
        use std::io::Write;
        let hex: String = json.bytes().map(|b| format!("{b:02x}")).collect();
        let command = format!("add-generic-password -U -s {KEYCHAIN_SERVICE} -a {VAULT_ACCOUNT} -T /usr/bin/security -X {hex}\n");
        let written = std::process::Command::new("/usr/bin/security")
            .arg("-i")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .and_then(|mut child| {
                child.stdin.take().map(|mut stdin| stdin.write_all(command.as_bytes())).transpose()?;
                child.wait()
            });
        // `security -i` doesn't report per-command failures in its exit code: verify instead.
        if written.is_ok() && matches!(read_vault(), Stored::Found(ref back) if back == json) {
            return Ok(());
        }
    }
    vault_entry()?.set_password(json).context("saving to the keychain")
}

fn with_vault<R>(f: impl FnOnce(&mut Vault) -> R) -> R {
    let mut guard = VAULT.lock().unwrap_or_else(|e| e.into_inner());
    let vault = guard.get_or_insert_with(|| {
        let (secrets, unreadable) = match read_vault() {
            Stored::Found(raw) => match serde_json::from_str(&raw) {
                Ok(secrets) => (secrets, false),
                Err(_) => (BTreeMap::new(), true),
            },
            Stored::Absent => (BTreeMap::new(), false),
            Stored::Unreadable => (BTreeMap::new(), true),
        };
        Vault { secrets, missing: BTreeSet::new(), unreadable }
    });
    f(vault)
}

fn save(vault: &Vault) -> Result<()> {
    if vault.unreadable {
        anyhow::bail!(
            "Ultira couldn't read your saved tokens from the keychain (access denied?), and saving now would erase them. Restart Ultira and choose Always Allow."
        );
    }
    write_vault(&serde_json::to_string(&vault.secrets)?)
}

/// Tokens stored by older versions in one item each: moved into the vault on first use.
fn take_legacy(account: &str) -> Option<String> {
    if sandbox_vault().is_some() {
        return None;
    }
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
    fn vault_text_from_security_tool() {
        assert_eq!(unhex(r#"{"a":"b"}"#), r#"{"a":"b"}"#);
        let json = r#"{"k":"ü"}"#;
        let hex: String = json.bytes().map(|b| format!("{b:02x}")).collect();
        assert_eq!(unhex(&hex), json);
    }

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
