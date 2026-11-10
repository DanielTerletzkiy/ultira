//! Jira Cloud REST v3 (descriptions and comments as ADF).

use std::time::Duration;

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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transition {
    pub id: String,
    pub name: String,
    pub to: Status,
}

/// Blocking client; call it from a background thread.
pub struct Jira {
    site: String,
    auth: String,
    agent: ureq::Agent,
}

impl Jira {
    pub fn new(config: &JiraConfig, token: &str) -> Self {
        let credentials = base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", config.email, token.trim()));
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(20)))
            .http_status_as_error(false)
            .build()
            .into();
        Jira { site: config.site.clone(), auth: format!("Basic {credentials}"), agent }
    }

    pub fn issue_url(&self, key: &str) -> String {
        format!("{}/browse/{key}", self.site)
    }

    /// Downloads an image; sends credentials only to the Jira site itself.
    pub fn fetch_image(&self, url: &str) -> Result<Vec<u8>> {
        let mut request = self.agent.get(url).header("User-Agent", "ultira");
        if url.starts_with(&self.site) {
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
            .get(format!("{}{path}", self.site))
            .header("Authorization", &self.auth)
            .header("Accept", "application/json")
            .call()?;
        read(response)
    }

    fn post(&self, path: &str, body: &Value) -> Result<Value> {
        let response = self
            .agent
            .post(format!("{}{path}", self.site))
            .header("Authorization", &self.auth)
            .header("Accept", "application/json")
            .send_json(body)?;
        read(response)
    }

    pub fn myself(&self) -> Result<User> {
        user(&self.get("/rest/api/3/myself")?).context("unexpected /myself response")
    }

    pub fn search(&self, jql: &str, max: u32) -> Result<Vec<IssueSummary>> {
        let body = json!({ "jql": jql, "fields": LIST_FIELDS, "maxResults": max });
        parse_search(&self.post("/rest/api/3/search/jql", &body)?)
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

    pub fn add_comment(&self, key: &str, text: &str) -> Result<()> {
        self.post(&format!("/rest/api/3/issue/{key}/comment"), &json!({ "body": ultira_adf::doc_from_text(text) }))?;
        Ok(())
    }
}

fn read(mut response: ureq::http::Response<ureq::Body>) -> Result<Value> {
    let code = response.status().as_u16();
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
        match code {
            401 => bail!("Jira rejected the credentials (401). Check email and API token."),
            403 => bail!("No permission (403): {detail}"),
            404 => bail!("Not found (404): {detail}"),
            _ => bail!("Jira returned {code}: {detail}"),
        }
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
