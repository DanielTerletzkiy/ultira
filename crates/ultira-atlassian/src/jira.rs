//! Jira Cloud REST v3 (descriptions and comments as ADF).

use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use base64::Engine;
use serde_json::{Value, json};
use ultira_adf::Block;

use crate::JiraConfig;

const LIST_FIELDS: &[&str] = &["summary", "status", "issuetype", "priority", "assignee", "updated", "project"];
const ISSUE_FIELDS: &[&str] = &[
    "summary", "status", "issuetype", "priority", "assignee", "reporter", "updated", "created", "project",
    "description", "labels", "parent", "comment",
];

/// Saved searches offered in the ticket list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IssueQuery {
    Assigned,
    Reported,
    Recent,
    Watching,
}

impl IssueQuery {
    pub const ALL: [IssueQuery; 4] = [IssueQuery::Assigned, IssueQuery::Recent, IssueQuery::Reported, IssueQuery::Watching];

    pub fn label(self) -> &'static str {
        match self {
            IssueQuery::Assigned => "Assigned",
            IssueQuery::Recent => "Recent",
            IssueQuery::Reported => "Reported",
            IssueQuery::Watching => "Watching",
        }
    }

    pub fn jql(self) -> &'static str {
        match self {
            IssueQuery::Assigned => "assignee = currentUser() AND statusCategory != Done ORDER BY updated DESC",
            IssueQuery::Reported => "reporter = currentUser() ORDER BY updated DESC",
            IssueQuery::Recent => "issuekey IN issueHistory() ORDER BY lastViewed DESC",
            IssueQuery::Watching => "watcher = currentUser() AND statusCategory != Done ORDER BY updated DESC",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusCategory {
    ToDo,
    InProgress,
    Done,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub name: String,
    pub category: StatusCategory,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    pub account_id: String,
    pub name: String,
    /// 48px avatar image URL.
    pub avatar: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IssueSummary {
    pub key: String,
    pub summary: String,
    pub status: Status,
    pub issue_type: String,
    pub priority: Option<String>,
    pub assignee: Option<User>,
    /// ISO 8601 as sent by Jira.
    pub updated: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Issue {
    /// Numeric id, needed by the development-panel API.
    pub id: String,
    pub summary: IssueSummary,
    pub url: String,
    pub reporter: Option<User>,
    pub created: String,
    pub labels: Vec<String>,
    pub parent: Option<(String, String)>,
    pub description: Vec<Block>,
    pub comments: Vec<Comment>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Comment {
    pub author: Option<User>,
    pub created: String,
    pub body: Vec<Block>,
}

/// A comment that @mentions you.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mention {
    pub key: String,
    pub summary: String,
    pub comment_id: String,
    pub author: String,
    /// ISO 8601 as sent by Jira.
    pub created: String,
}

/// A ticket Jira's full-text search found, with its text to tell where it matched.
#[derive(Debug, Clone, PartialEq)]
pub struct TextHit {
    pub summary: IssueSummary,
    /// Plain text, as are the comments.
    pub description: String,
    pub comments: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transition {
    pub id: String,
    pub name: String,
    pub to: Status,
}

/// How long the list of spaces is trusted before asking again.
const SPACES_TTL: Duration = Duration::from_secs(60 * 60);
/// After a failed refresh, keep using the old list this long before trying again.
const SPACES_RETRY: Duration = Duration::from_secs(5 * 60);

/// A Jira project ("space") whose tickets Ultira leaves out of every list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HiddenSpace {
    pub key: String,
    pub name: String,
    /// `None`: archived or trashed; otherwise the date of the space's last ticket update.
    pub last_activity: Option<String>,
}

/// What Ultira needs to know about a space to decide whether to hide it.
#[derive(Debug, Clone)]
struct Space {
    key: String,
    name: String,
    archived: bool,
    /// Last update of any ticket in the space.
    last_update: Option<chrono::DateTime<chrono::FixedOffset>>,
}

/// Blocking client; call it from a background thread.
pub struct Jira {
    site: String,
    /// Where API requests go: the site itself, or a sandbox's fake Jira.
    api: String,
    auth: String,
    agent: ureq::Agent,
    /// Archived and live spaces with their last activity, and when they were fetched.
    spaces: Mutex<Option<(Instant, Vec<Space>)>>,
    /// Spaces without ticket activity for this many days are hidden; 0 hides only archived ones.
    dormant_days: AtomicU32,
}

impl Jira {
    pub fn new(config: &JiraConfig, token: &str) -> Self {
        let credentials = base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", config.email, token.trim()));
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(20)))
            .http_status_as_error(false)
            .build()
            .into();
        Jira {
            site: config.site.clone(),
            api: sandbox_api().unwrap_or_else(|| config.site.clone()),
            auth: format!("Basic {credentials}"),
            agent,
            spaces: Mutex::new(None),
            dormant_days: AtomicU32::new(0),
        }
    }

    pub fn issue_url(&self, key: &str) -> String {
        format!("{}/browse/{key}", self.site)
    }

    /// Downloads an image; sends credentials only to the Jira site itself.
    pub fn fetch_image(&self, url: &str) -> Result<Vec<u8>> {
        // A sandbox's fake Jira is the only host it may reach.
        if sandbox_api().is_some() && !url.starts_with(&self.api) {
            bail!("sandbox: no requests outside the fake Jira");
        }
        let mut request = self.agent.get(url).header("User-Agent", "ultira");
        if url.starts_with(&self.api) {
            request = request.header("Authorization", &self.auth);
        }
        let mut response = request.call()?;
        let code = response.status().as_u16();
        if !(200..300).contains(&code) {
            bail!("HTTP {code}");
        }
        Ok(response.body_mut().with_config().limit(2 * 1024 * 1024).read_to_vec()?)
    }

    /// Raw GET for endpoints without a typed wrapper (e.g. the development panel).
    pub fn get_json(&self, path: &str) -> Result<Value> {
        self.get(path)
    }

    fn get(&self, path: &str) -> Result<Value> {
        let response = self
            .agent
            .get(format!("{}{path}", self.api))
            .header("Authorization", &self.auth)
            .header("Accept", "application/json")
            .call()?;
        read(response)
    }

    /// GET with query parameters, encoded.
    fn get_query(&self, path: &str, params: &[(&str, &str)]) -> Result<Value> {
        let mut request = self.agent.get(format!("{}{path}", self.api)).header("Authorization", &self.auth).header("Accept", "application/json");
        for (name, value) in params {
            request = request.query(*name, *value);
        }
        read(request.call()?)
    }

    fn post(&self, path: &str, body: &Value) -> Result<Value> {
        let response = self
            .agent
            .post(format!("{}{path}", self.api))
            .header("Authorization", &self.auth)
            .header("Accept", "application/json")
            .send_json(body)?;
        read(response)
    }

    fn put(&self, path: &str, body: &Value) -> Result<Value> {
        let response = self
            .agent
            .put(format!("{}{path}", self.api))
            .header("Authorization", &self.auth)
            .header("Accept", "application/json")
            .send_json(body)?;
        read(response)
    }

    pub fn myself(&self) -> Result<User> {
        user(&self.get("/rest/api/3/myself")?).context("unexpected /myself response")
    }

    /// Tickets matching `jql`, minus those in archived or dormant spaces (see [`Jira::hidden_spaces`]).
    /// For what you browse; watchers and explicit queries use [`Jira::search_all`].
    pub fn search(&self, jql: &str, max: u32) -> Result<Vec<IssueSummary>> {
        let mut issues = self.search_all(jql, max)?;
        let hidden = self.hidden_spaces();
        issues.retain(|i| !hidden.iter().any(|h| h.key == project_key(&i.key)));
        Ok(issues)
    }

    /// Every ticket matching `jql`, whatever its space.
    pub fn search_all(&self, jql: &str, max: u32) -> Result<Vec<IssueSummary>> {
        let body = json!({ "jql": jql, "fields": LIST_FIELDS, "maxResults": max });
        parse_search(&self.post("/rest/api/3/search/jql", &body)?)
    }

    /// The tickets with these keys (`ABC-12`), whatever their space; a key Jira doesn't know or
    /// won't show you (deleted, moved, no access) is just missing from the answer. One search for
    /// all of them; only when Jira refuses that (it rejects the whole query over one unknown key)
    /// one per key. A refusal of the login or a rate limit is an error.
    pub fn issues_by_key(&self, keys: &[String]) -> Result<Vec<IssueSummary>> {
        let keys: Vec<&String> = keys.iter().filter(|k| k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')).collect();
        let jql = |keys: &[&String]| format!("key in ({})", keys.iter().map(|k| k.as_str()).collect::<Vec<_>>().join(","));
        if keys.is_empty() {
            return Ok(Vec::new());
        }
        let unknown = |err: &anyhow::Error| err.downcast_ref::<JiraError>().is_some_and(|e| e.code == 400 || e.code == 404);
        match self.search_all(&jql(&keys), keys.len() as u32) {
            Err(err) if unknown(&err) && keys.len() > 1 => {
                let mut found = Vec::new();
                for key in keys {
                    match self.search_all(&jql(&[key]), 1) {
                        Ok(issues) => found.extend(issues),
                        Err(err) if unknown(&err) => {}
                        Err(err) => return Err(err),
                    }
                }
                Ok(found)
            }
            Err(err) if unknown(&err) => Ok(Vec::new()),
            answer => answer,
        }
    }

    /// Tickets whose summary, description or comments contain every word of `text`, in any order,
    /// in the spaces you browse; Jira folds plurals and verb forms ("retrying" finds "retry"), and
    /// a word also counts as the start of one, while it's still being typed.
    pub fn search_text(&self, text: &str, max: u32) -> Result<Vec<TextHit>> {
        let Some(jql) = text_jql(text) else { return Ok(Vec::new()) };
        let fields: Vec<&str> = LIST_FIELDS.iter().copied().chain(["description", "comment"]).collect();
        let page = self.post("/rest/api/3/search/jql", &json!({ "jql": jql, "fields": fields, "maxResults": max }))?;
        let hidden = self.hidden_spaces();
        let issues = page["issues"].as_array().context("search response has no issues array")?;
        Ok(issues
            .iter()
            .filter_map(|v| {
                let summary = summary(v)?;
                let text = |doc: &Value| ultira_adf::plain_text(&ultira_adf::parse(doc));
                let comments = v["fields"]["comment"]["comments"].as_array().into_iter().flatten().map(|c| text(&c["body"])).collect();
                Some(TextHit { summary, description: text(&v["fields"]["description"]), comments })
            })
            .filter(|hit| !hidden.iter().any(|h| h.key == project_key(&hit.summary.key)))
            .collect())
    }

    /// Keys of the spaces Jira has, live or archived (cached like [`Jira::hidden_spaces`]), to
    /// tell ticket keys in text from look-alikes such as `UTF-8`.
    pub fn project_keys(&self) -> Vec<String> {
        self.spaces().into_iter().map(|s| s.key).collect()
    }

    /// Hide spaces without ticket activity for `days` (0: only archived ones). Takes effect on
    /// the next search; the cached space list stays valid.
    pub fn set_dormant_days(&self, days: u32) {
        self.dormant_days.store(days, Ordering::Relaxed);
    }

    /// Spaces whose tickets are left out: archived or trashed ones, and live ones where no ticket
    /// changed for the configured number of days.
    pub fn hidden_spaces(&self) -> Vec<HiddenSpace> {
        hidden(&self.spaces(), self.dormant_days.load(Ordering::Relaxed), chrono::Utc::now())
    }

    /// All spaces, cached for an hour. When a refresh fails the previous list stays in use (and
    /// is retried a few minutes later), so hidden tickets don't flicker back; with nothing cached
    /// yet, nothing is hidden.
    fn spaces(&self) -> Vec<Space> {
        let mut cache = self.spaces.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, spaces)) = cache.as_ref()
            && at.elapsed() < SPACES_TTL
        {
            return spaces.clone();
        }
        // Archived tickets rarely reach search anyway, so that list is a bonus, not a requirement.
        let archived = self.project_pages("status=archived&status=deleted").unwrap_or_default();
        let Some(live) = self.project_pages("expand=insight") else {
            let stale = cache.as_ref().map(|(_, spaces)| spaces.clone()).unwrap_or_default();
            if !stale.is_empty() {
                *cache = Some((Instant::now() - SPACES_TTL + SPACES_RETRY, stale.clone()));
            }
            return stale;
        };
        let spaces: Vec<Space> = archived.iter().map(|p| space(p, true)).chain(live.iter().map(|p| space(p, false))).collect();
        *cache = Some((Instant::now(), spaces.clone()));
        spaces
    }

    /// Every page of `/project/search` with the given query; `None` if any page fails, so a
    /// partial list is never trusted for an hour.
    fn project_pages(&self, query: &str) -> Option<Vec<Value>> {
        let mut all = Vec::new();
        loop {
            let page = self.get(&format!("/rest/api/3/project/search?{query}&maxResults=100&startAt={}", all.len())).ok()?;
            let values = page["values"].as_array().cloned().unwrap_or_default();
            let done = values.is_empty() || page["isLast"].as_bool().unwrap_or(true);
            all.extend(values);
            if done {
                return Some(all);
            }
        }
    }

    pub fn issue(&self, key: &str) -> Result<Issue> {
        let value = self.get(&format!("/rest/api/3/issue/{key}?fields={}", ISSUE_FIELDS.join(",")))?;
        parse_issue(&value, &self.issue_url(key))
    }

    pub fn transitions(&self, key: &str) -> Result<Vec<Transition>> {
        let value = self.get(&format!("/rest/api/3/issue/{key}/transitions"))?;
        Ok(value["transitions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|t| {
                Some(Transition { id: t["id"].as_str()?.into(), name: t["name"].as_str()?.into(), to: status(&t["to"]) })
            })
            .collect())
    }

    pub fn transition(&self, key: &str, transition_id: &str) -> Result<()> {
        self.post(&format!("/rest/api/3/issue/{key}/transitions"), &json!({ "transition": { "id": transition_id } }))?;
        Ok(())
    }

    /// Assigns the ticket to `account_id`, or unassigns it.
    pub fn assign(&self, key: &str, account_id: Option<&str>) -> Result<()> {
        self.put(&format!("/rest/api/3/issue/{key}/assignee"), &json!({ "accountId": account_id }))?;
        Ok(())
    }

    /// Comments of the last `days` that mention you and that you haven't answered on the ticket
    /// since, on tickets assigned to, reported or watched by you. Jira has no search for
    /// mentions, so this reads those tickets' comments.
    pub fn mentions(&self, me: &User, days: u32) -> Result<Vec<Mention>> {
        let jql = format!("(assignee = currentUser() OR reporter = currentUser() OR watcher = currentUser()) AND updated >= -{days}d ORDER BY updated DESC");
        let page = self.post("/rest/api/3/search/jql", &json!({ "jql": jql, "fields": ["summary", "comment"], "maxResults": 50 }))?;
        Ok(mentions_in(&page, &me.account_id, chrono::Utc::now() - chrono::Duration::days(i64::from(days))))
    }

    /// People who can see the ticket, and so can be @mentioned on it, whose name or email
    /// matches `query`. App accounts (bots) are left out.
    pub fn mentionable_users(&self, key: &str, query: &str, max: u32) -> Result<Vec<User>> {
        let max = max.to_string();
        let value = self.get_query("/rest/api/3/user/viewissue/search", &[("issueKey", key), ("query", query), ("maxResults", &max)])?;
        Ok(value
            .as_array()
            .into_iter()
            .flatten()
            .filter(|u| u["accountType"].as_str().is_none_or(|t| t == "atlassian") && u["active"].as_bool() != Some(false))
            .filter_map(user)
            .collect())
    }

    /// Posts a comment whose `mentions` are real mentions, so those people are notified.
    pub fn add_comment_with_mentions(&self, key: &str, text: &str, mentions: &[ultira_adf::MentionSpan]) -> Result<()> {
        self.post(&format!("/rest/api/3/issue/{key}/comment"), &json!({ "body": ultira_adf::doc_with_mentions(text, mentions) }))?;
        Ok(())
    }

    pub fn add_comment(&self, key: &str, text: &str) -> Result<()> {
        self.add_comment_with_mentions(key, text, &[])
    }
}

/// Words Jira's text search ignores (its English stop words); a query of only these finds nothing.
const STOP_WORDS: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "but", "by", "for", "if", "in", "into", "is", "it", "no", "not", "of", "on", "or", "such", "that",
    "the", "their", "then", "there", "these", "they", "this", "to", "was", "will", "with",
];

/// JQL for tickets containing every word of `text` (as typed or as a word's start); `None` when
/// no word is left to search for. Lucene's special characters split words, so nothing needs
/// escaping and a stray `"` or `*` can't break the query.
fn text_jql(text: &str) -> Option<String> {
    let lower = text.to_lowercase();
    let words: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() > 1 && !STOP_WORDS.contains(w)).collect();
    if words.is_empty() {
        return None;
    }
    let clauses: Vec<String> = words.iter().map(|w| format!("(text ~ \"{w}\" OR text ~ \"{w}*\")")).collect();
    Some(format!("{} ORDER BY updated DESC", clauses.join(" AND ")))
}

/// The mentions of `account_id` in a search page's comments since `since`, minus those followed
/// by a comment of your own on the same ticket (you answered).
fn mentions_in(page: &Value, account_id: &str, since: chrono::DateTime<chrono::Utc>) -> Vec<Mention> {
    let time = |c: &Value| c["created"].as_str().and_then(|t| chrono::DateTime::parse_from_str(t, "%Y-%m-%dT%H:%M:%S%.f%#z").ok());
    let mut out = Vec::new();
    for issue in page["issues"].as_array().into_iter().flatten() {
        let comments: Vec<&Value> = issue["fields"]["comment"]["comments"].as_array().into_iter().flatten().collect();
        let mine = |c: &Value| c["author"]["accountId"].as_str() == Some(account_id);
        let answered = comments.iter().filter(|c| mine(c)).filter_map(|c| time(c)).max();
        for c in comments.iter().filter(|c| !mine(c)) {
            let Some(at) = time(c) else { continue };
            if at < since || answered.is_some_and(|a| a > at) || !mentions(&c["body"], account_id) {
                continue;
            }
            out.push(Mention {
                key: issue["key"].as_str().unwrap_or_default().into(),
                summary: issue["fields"]["summary"].as_str().unwrap_or_default().into(),
                comment_id: c["id"].as_str().unwrap_or_default().into(),
                author: c["author"]["displayName"].as_str().unwrap_or_default().into(),
                created: c["created"].as_str().unwrap_or_default().into(),
            });
        }
    }
    out
}

/// Whether an ADF node or any node inside it is a mention of `account_id`.
fn mentions(node: &Value, account_id: &str) -> bool {
    (node["type"].as_str() == Some("mention") && node["attrs"]["id"].as_str() == Some(account_id))
        || node["content"].as_array().is_some_and(|nodes| nodes.iter().any(|n| mentions(n, account_id)))
}

fn space(p: &Value, archived: bool) -> Space {
    let last_update = p["insight"]["lastIssueUpdateTime"].as_str().and_then(|t| chrono::DateTime::parse_from_str(t, "%Y-%m-%dT%H:%M:%S%.f%#z").ok());
    Space {
        key: p["key"].as_str().unwrap_or_default().to_string(),
        name: p["name"].as_str().unwrap_or_default().to_string(),
        archived: archived || p["archived"].as_bool().unwrap_or(false),
        last_update,
    }
}

/// Archived spaces, plus live ones quiet for `dormant_days` (when not 0). A live space without
/// any ticket update has no tickets to hide.
fn hidden(spaces: &[Space], dormant_days: u32, now: chrono::DateTime<chrono::Utc>) -> Vec<HiddenSpace> {
    let cutoff = now - chrono::Duration::days(i64::from(dormant_days));
    let mut hidden: Vec<HiddenSpace> = spaces
        .iter()
        .filter_map(|s| {
            let last_activity = match (s.archived, s.last_update) {
                (true, _) => None,
                (false, Some(last)) if dormant_days > 0 && last < cutoff => Some(last.format("%Y-%m-%d").to_string()),
                _ => return None,
            };
            Some(HiddenSpace { key: s.key.clone(), name: s.name.clone(), last_activity })
        })
        .collect();
    hidden.sort_by(|a, b| a.key.cmp(&b.key));
    hidden.dedup_by(|a, b| a.key == b.key);
    hidden
}

/// Sandboxed test runs send every Jira request to a fake Jira (`ULTIRA_SANDBOX_JIRA`).
#[cfg(feature = "sandbox")]
fn sandbox_api() -> Option<String> {
    std::env::var("ULTIRA_SANDBOX_JIRA").ok().map(|base| base.trim_end_matches('/').to_string())
}

#[cfg(not(feature = "sandbox"))]
fn sandbox_api() -> Option<String> {
    None
}

/// "FFMTF" for "FFMTF-2070".
fn project_key(issue_key: &str) -> &str {
    issue_key.rsplit_once('-').map_or(issue_key, |(project, _)| project)
}

/// Jira answered with an error status. Lets callers tell a rejected login (401, 403) or a rate
/// limit (429) from an outage, and how long Jira asked them to wait.
#[derive(Debug)]
pub struct JiraError {
    pub code: u16,
    pub retry_after: Option<Duration>,
    pub message: String,
}

impl std::fmt::Display for JiraError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for JiraError {}

fn read(mut response: ureq::http::Response<ureq::Body>) -> Result<Value> {
    let code = response.status().as_u16();
    let retry_after = response.headers().get("Retry-After").and_then(|v| v.to_str().ok()?.trim().parse().ok()).map(Duration::from_secs);
    let text = response.body_mut().read_to_string().unwrap_or_default();
    if !(200..300).contains(&code) {
        let detail = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| {
                let messages: Vec<String> = v["errorMessages"]
                    .as_array()?
                    .iter()
                    .filter_map(|m| m.as_str().map(str::to_string))
                    .collect();
                (!messages.is_empty()).then(|| messages.join("; "))
            })
            .unwrap_or_else(|| text.chars().take(200).collect());
        let message = match code {
            401 => "Jira rejected the credentials (401). Check email and API token.".to_string(),
            403 => format!("No permission (403): {detail}"),
            404 => format!("Not found (404): {detail}"),
            429 => "Too many requests (429): Jira is rate limiting Ultira for a while".to_string(),
            _ => format!("Jira returned {code}: {detail}"),
        };
        return Err(JiraError { code, retry_after, message }.into());
    }
    if text.trim().is_empty() {
        return Ok(Value::Null);
    }
    Ok(serde_json::from_str(&text)?)
}

fn user(v: &Value) -> Option<User> {
    Some(User {
        account_id: v["accountId"].as_str()?.into(),
        name: v["displayName"].as_str().unwrap_or_default().into(),
        avatar: v["avatarUrls"]["48x48"].as_str().map(str::to_string),
    })
}

fn status(v: &Value) -> Status {
    let category = match v["statusCategory"]["key"].as_str() {
        Some("done") => StatusCategory::Done,
        Some("indeterminate") => StatusCategory::InProgress,
        _ => StatusCategory::ToDo,
    };
    Status { name: v["name"].as_str().unwrap_or("Unknown").into(), category }
}

fn summary(v: &Value) -> Option<IssueSummary> {
    let f = &v["fields"];
    Some(IssueSummary {
        key: v["key"].as_str()?.into(),
        summary: f["summary"].as_str().unwrap_or_default().into(),
        status: status(&f["status"]),
        issue_type: f["issuetype"]["name"].as_str().unwrap_or_default().into(),
        priority: f["priority"]["name"].as_str().map(str::to_string),
        assignee: user(&f["assignee"]),
        updated: f["updated"].as_str().unwrap_or_default().into(),
    })
}

fn parse_search(v: &Value) -> Result<Vec<IssueSummary>> {
    let issues = v["issues"].as_array().context("search response has no issues array")?;
    Ok(issues.iter().filter_map(summary).collect())
}

fn parse_issue(v: &Value, url: &str) -> Result<Issue> {
    let f = &v["fields"];
    Ok(Issue {
        id: v["id"].as_str().unwrap_or_default().into(),
        summary: summary(v).context("issue response has no key")?,
        url: url.into(),
        reporter: user(&f["reporter"]),
        created: f["created"].as_str().unwrap_or_default().into(),
        labels: f["labels"].as_array().into_iter().flatten().filter_map(|l| l.as_str().map(str::to_string)).collect(),
        parent: f["parent"]["key"]
            .as_str()
            .map(|k| (k.to_string(), f["parent"]["fields"]["summary"].as_str().unwrap_or_default().to_string())),
        description: ultira_adf::parse(&f["description"]),
        comments: f["comment"]["comments"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|c| Comment {
                author: user(&c["author"]),
                created: c["created"].as_str().unwrap_or_default().into(),
                body: ultira_adf::parse(&c["body"]),
            })
            .collect(),
    })
}

/// Parses a raw `/rest/api/3/issue/{key}` response; used for offline fixtures.
pub fn issue_from_json(v: &Value, url: &str) -> Result<Issue> {
    parse_issue(v, url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hides_archived_and_quiet_spaces() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-11-10T12:00:00Z").unwrap().to_utc();
        let live = |key: &str, last: &str| space(&json!({ "key": key, "name": key, "insight": { "lastIssueUpdateTime": last } }), false);
        let spaces = vec![
            live("BUSY", "2026-11-09T19:53:45.507+0200"),
            live("ZULU", "2026-01-02T03:04:05.000Z"),
            live("QUIET", "2026-06-11T19:53:45.507+0200"),
            space(&json!({ "key": "EMPTY", "name": "Empty" }), false),
            space(&json!({ "key": "OLD", "name": "Old" }), true),
        ];
        let keys = |days| hidden(&spaces, days, now).into_iter().map(|h| (h.key, h.last_activity)).collect::<Vec<_>>();
        assert_eq!(keys(90), vec![("OLD".into(), None), ("QUIET".into(), Some("2026-06-11".into())), ("ZULU".into(), Some("2026-01-02".into()))]);
        assert_eq!(keys(0), vec![("OLD".into(), None)]);
        assert_eq!(keys(365), vec![("OLD".into(), None)]);
        assert_eq!(keys(400), vec![("OLD".into(), None)]);
    }

    #[test]
    fn finds_unanswered_mentions() {
        let since = chrono::DateTime::parse_from_rfc3339("2026-11-03T00:00:00Z").unwrap().to_utc();
        let comment = |id: &str, who: &str, at: &str, mention: Option<&str>| {
            let mut content = vec![json!({ "type": "text", "text": "see " })];
            content.extend(mention.map(|m| json!({ "type": "mention", "attrs": { "id": m, "text": "@Sam" } })));
            json!({ "id": id, "author": { "accountId": who, "displayName": who }, "created": at,
                    "body": { "type": "doc", "content": [{ "type": "paragraph", "content": content }] } })
        };
        let page = json!({ "issues": [
            { "key": "PAY-311", "fields": { "summary": "Webhooks", "comment": { "comments": [
                comment("1", "priya", "2026-11-09T10:00:00.000+0100", Some("sam")),
                comment("2", "jonas", "2026-11-09T11:00:00.000+0100", Some("jonas")),
            ] } } },
            { "key": "SHOP-142", "fields": { "summary": "Coupons", "comment": { "comments": [
                comment("3", "maria", "2026-11-08T10:00:00.000+0100", Some("sam")),
                comment("4", "sam", "2026-11-08T12:00:00.000+0100", None),
            ] } } },
            { "key": "OPS-1", "fields": { "summary": "Old", "comment": { "comments": [
                comment("5", "alex", "2026-10-01T10:00:00.000+0100", Some("sam")),
            ] } } }
        ]});
        let found = mentions_in(&page, "sam", since);
        assert_eq!(found.iter().map(|m| (m.key.as_str(), m.comment_id.as_str())).collect::<Vec<_>>(), [("PAY-311", "1")], "answered and old ones are left out");
        assert_eq!(found[0].author, "priya");
    }

    #[test]
    fn text_search_wants_every_word_whole_or_started() {
        assert_eq!(
            text_jql("Webhooks retrying").as_deref(),
            Some("(text ~ \"webhooks\" OR text ~ \"webhooks*\") AND (text ~ \"retrying\" OR text ~ \"retrying*\") ORDER BY updated DESC")
        );
        assert_eq!(text_jql("the \"pay-311\"*").as_deref(), Some("(text ~ \"pay\" OR text ~ \"pay*\") AND (text ~ \"311\" OR text ~ \"311*\") ORDER BY updated DESC"));
        assert_eq!(text_jql("to a ?"), None);
    }

    #[test]
    fn project_key_is_everything_before_the_number() {
        assert_eq!(project_key("FFMTF-2070"), "FFMTF");
        assert_eq!(project_key("MY-PROJ-12"), "MY-PROJ");
    }

    fn fixture() -> Value {
        serde_json::from_str(include_str!("../tests/fixtures/issue.json")).unwrap()
    }

    #[test]
    fn parses_issue_with_adf_and_comments() {
        let issue = parse_issue(&fixture(), "https://x/browse/FFMTF-1523").unwrap();
        assert_eq!(issue.summary.key, "FFMTF-1523");
        assert_eq!(issue.summary.status, Status { name: "In Progress".into(), category: StatusCategory::InProgress });
        assert_eq!(issue.summary.priority.as_deref(), Some("Critical"));
        assert_eq!(issue.parent, Some(("FFMTF-1400".into(), "Registry migration".into())));
        assert!(matches!(issue.description[0], Block::Heading { level: 2, .. }));
        assert_eq!(issue.comments.len(), 2);
        assert_eq!(issue.comments[0].author.as_ref().unwrap().name, "Daniel Terletzkiy");
    }

    #[test]
    fn parses_search_results() {
        let v = json!({ "issues": [fixture(), { "key": "ABC-1", "fields": {
            "summary": "s", "status": { "name": "Done", "statusCategory": { "key": "done" } }
        }}]});
        let list = parse_search(&v).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[1].status.category, StatusCategory::Done);
        assert_eq!(list[1].assignee, None);
    }
}
