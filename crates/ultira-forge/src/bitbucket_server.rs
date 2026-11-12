//! Bitbucket Data Center REST 1.0 with an HTTP access token (Bearer).

use anyhow::Result;
use serde_json::Value;

use crate::http::{self, encode};
use crate::{Build, BuildState, Check, Comment, MergeStrategy, NewPullRequest, PrState, Provider, PullRequest, Query, RepoRef, Review, Reviewer, Tasks, parallel};

pub struct BitbucketServer {
    /// `https://bitbucket.example.com`, without trailing slash.
    base: String,
    host: String,
    auth: String,
    agent: ureq::Agent,
}

impl BitbucketServer {
    pub fn new(base_url: &str, token: &str) -> Self {
        let base = base_url.trim().trim_end_matches('/');
        let base = if base.starts_with("http") { base.to_string() } else { format!("https://{base}") };
        let host = base.split("://").nth(1).unwrap_or_default().split(['/', ':']).next().unwrap_or_default().to_lowercase();
        BitbucketServer { base, host, auth: format!("Bearer {}", token.trim()), agent: http::agent() }
    }

    /// Host name, used to recognise this server's remotes.
    pub fn host(&self) -> &str {
        &self.host
    }

    pub(crate) fn auth_header(&self) -> &str {
        &self.auth
    }

    fn get(&self, path: &str) -> Result<Value> {
        http::get(&self.agent, &format!("{}{path}", self.base), &self.auth)
    }

    /// Display name of the token's user, as a connection check.
    pub fn me(&self) -> Result<String> {
        // The dashboard needs a valid user token, so it doubles as an auth check.
        self.get("/rest/api/latest/dashboard/pull-requests?limit=1")?;
        Ok("connected".into())
    }

    pub fn create(&self, repo: &RepoRef, pr: &NewPullRequest) -> Result<PullRequest> {
        let body = serde_json::json!({
            "title": pr.title,
            "description": pr.description,
            "draft": pr.draft,
            "fromRef": { "id": format!("refs/heads/{}", pr.source_branch) },
            "toRef": { "id": format!("refs/heads/{}", pr.target_branch) },
        });
        let url = format!(
            "{}/rest/api/latest/projects/{}/repos/{}/pull-requests",
            self.base,
            encode(&repo.owner),
            encode(&repo.name)
        );
        parse_pr(&http::post(&self.agent, &url, &self.auth, &body)?)
            .ok_or_else(|| anyhow::anyhow!("unexpected response to create pull request"))
    }

    /// `/rest/api/latest/projects/P/repos/r/pull-requests/N`.
    fn pr_path(pr: &PullRequest) -> String {
        let (project, repo) = pr.repo.split_once('/').unwrap_or_default();
        format!("/rest/api/latest/projects/{}/repos/{}/pull-requests/{}", encode(project), encode(repo), pr.number)
    }

    /// Adds reviewers' verdicts, open tasks and build status to `pr`, and brings its state up to date.
    pub fn enrich(&self, pr: &mut PullRequest) -> Result<()> {
        let v = self.get(&Self::pr_path(pr))?;
        if let Some(full) = parse_pr(&v) {
            pr.state = full.state;
            if !full.updated.is_empty() {
                pr.updated = full.updated;
            }
            pr.reviewers = full.reviewers;
            pr.comments = full.comments.or(pr.comments);
            pr.from_fork = full.from_fork;
        }
        let open = v["properties"]["openTaskCount"].as_u64().unwrap_or(0) as u32;
        let resolved = v["properties"]["resolvedTaskCount"].as_u64().unwrap_or(0) as u32;
        if open + resolved > 0 {
            pr.tasks = Some(Tasks { open, total: open + resolved });
        }
        pr.head = v["fromRef"]["latestCommit"].as_str().map(str::to_string);
        if let Some(commit) = &pr.head {
            let builds = self.get(&format!("/rest/build-status/1.0/commits/{commit}?limit=100"))?;
            pr.checks = builds["values"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|b| Check {
                    name: b["name"].as_str().or(b["key"].as_str()).unwrap_or("build").into(),
                    state: match b["state"].as_str() {
                        Some("SUCCESSFUL") => BuildState::Passed,
                        Some("FAILED") => BuildState::Failed,
                        Some("INPROGRESS") => BuildState::Running,
                        _ => BuildState::Stopped,
                    },
                    url: b["url"].as_str().map(str::to_string),
                })
                .collect();
            pr.build = Build::combine(pr.checks.iter().map(|c| c.state));
        }
        Ok(())
    }

    /// The latest comments, newest first, from the PR's activity.
    pub fn comments(&self, pr: &PullRequest) -> Result<Vec<Comment>> {
        let page = self.get(&format!("{}/activities?limit=50", Self::pr_path(pr)))?;
        Ok(page["values"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|a| a["action"].as_str() == Some("COMMENTED"))
            .map(|a| Comment {
                author: a["comment"]["author"]["displayName"].as_str().unwrap_or_default().into(),
                text: a["comment"]["text"].as_str().unwrap_or_default().into(),
                created: a["comment"]["createdDate"].as_i64().and_then(chrono::DateTime::from_timestamp_millis).map(|d| d.to_rfc3339()).unwrap_or_default(),
            })
            .collect())
    }

    /// The repository's default (its project's, unless the repository overrides it).
    pub fn merge_strategy(&self, pr: &PullRequest) -> Result<MergeStrategy> {
        let (project, repo) = pr.repo.split_once('/').unwrap_or_default();
        let settings = self.get(&format!("/rest/api/latest/projects/{}/repos/{}/settings/pull-requests", encode(project), encode(repo)))?;
        let default = &settings["mergeConfig"]["defaultStrategy"];
        Ok(match (default["id"].as_str(), default["name"].as_str()) {
            (Some(id), Some(name)) => MergeStrategy::new(id, name),
            _ => MergeStrategy::new("", "the repository's default"),
        })
    }

    /// Merges only while the head is still `head`, at the version read along with it, so a PR
    /// that changes meanwhile isn't merged blind either.
    pub fn merge(&self, pr: &PullRequest, head: &str, strategy: &MergeStrategy) -> Result<()> {
        let path = Self::pr_path(pr);
        let now = self.get(&path)?;
        if !crate::same_commit(now["fromRef"]["latestCommit"].as_str().unwrap_or_default(), head) {
            return Err(crate::head_moved());
        }
        let version = now["version"].as_i64().unwrap_or(0);
        let body = if strategy.id.is_empty() { serde_json::json!({}) } else { serde_json::json!({ "strategyId": strategy.id }) };
        http::post(&self.agent, &format!("{}{path}/merge?version={version}", self.base), &self.auth, &body).map(|_| ())
    }

    pub fn find(&self, query: &Query, repos: &[RepoRef]) -> Result<Vec<PullRequest>> {
        match query {
            Query::Mine => Ok(parse_page(&self.get("/rest/api/latest/dashboard/pull-requests?role=AUTHOR&state=OPEN&limit=50")?)),
            Query::Reviewing => {
                Ok(parse_page(&self.get("/rest/api/latest/dashboard/pull-requests?role=REVIEWER&state=OPEN&limit=50")?))
            }
            Query::MineFor(_) => {
                Ok(parse_page(&self.get("/rest/api/latest/dashboard/pull-requests?role=AUTHOR&state=ALL&order=NEWEST&limit=100")?))
            }
            Query::Issue(key) => parallel(repos, |repo| {
                let path = format!(
                    "/rest/api/latest/projects/{}/repos/{}/pull-requests?state=ALL&filterText={}&limit=25",
                    encode(&repo.owner),
                    encode(&repo.name),
                    encode(key)
                );
                match self.get(&path) {
                    Ok(page) => Ok(parse_page(&page)),
                    Err(err) if err.to_string().contains("(404)") || err.to_string().contains("(403)") => Ok(Vec::new()),
                    Err(err) => Err(err),
                }
            }),
        }
    }
}

fn parse_page(page: &Value) -> Vec<PullRequest> {
    page["values"].as_array().into_iter().flatten().filter_map(parse_pr).collect()
}

fn parse_pr(v: &Value) -> Option<PullRequest> {
    let state = match (v["state"].as_str()?, v["draft"].as_bool().unwrap_or(false)) {
        ("OPEN", true) => PrState::Draft,
        ("OPEN", false) => PrState::Open,
        ("MERGED", _) => PrState::Merged,
        _ => PrState::Declined,
    };
    let repo = &v["toRef"]["repository"];
    let updated = v["updatedDate"]
        .as_i64()
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(|d| d.to_rfc3339())
        .unwrap_or_default();
    Some(PullRequest {
        provider: Provider::BitbucketServer,
        details: false,
        repo: format!("{}/{}", repo["project"]["key"].as_str().unwrap_or_default(), repo["slug"].as_str().unwrap_or_default()),
        number: v["id"].as_u64()?,
        title: v["title"].as_str().unwrap_or_default().into(),
        state,
        author: v["author"]["user"]["displayName"].as_str().unwrap_or_default().into(),
        author_avatar: v["author"]["user"]["links"]["self"][0]["href"].as_str().map(|href| format!("{href}/avatar.png?s=64")),
        source_branch: v["fromRef"]["displayId"].as_str().map(str::to_string),
        target_branch: v["toRef"]["displayId"].as_str().map(str::to_string),
        url: v["links"]["self"][0]["href"].as_str()?.into(),
        updated,
        reviewers: v["reviewers"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|r| Reviewer {
                name: r["user"]["displayName"].as_str().unwrap_or_default().into(),
                avatar: r["user"]["links"]["self"][0]["href"].as_str().map(|href| format!("{href}/avatar.png?s=64")),
                review: match r["status"].as_str() {
                    Some("APPROVED") => Review::Approved,
                    Some("NEEDS_WORK") => Review::ChangesRequested,
                    _ => Review::Pending,
                },
                commit: None,
            })
            .collect(),
        comments: v["properties"]["commentCount"].as_u64().map(|c| c as u32),
        tasks: None,
        build: None,
        head: None,
        checks: Vec::new(),
        open_tasks: Vec::new(),
        from_fork: v["fromRef"]["repository"]["id"].as_u64().is_some_and(|from| Some(from) != repo["id"].as_u64()),
        closed_by: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dashboard_page() {
        let page = serde_json::json!({ "values": [{
            "id": 42, "title": "FFMTHV-542 new tariff", "state": "OPEN",
            "author": { "user": { "displayName": "Daniel" } },
            "fromRef": { "displayId": "feature/FFMTHV-542" },
            "toRef": { "displayId": "integration", "repository": { "slug": "hhv-core", "project": { "key": "VVTHV" } } },
            "links": { "self": [{ "href": "https://bitbucket.check24.de/projects/VVTHV/repos/hhv-core/pull-requests/42" }] },
            "updatedDate": 1762682400000_i64,
            "reviewers": [{ "user": { "displayName": "Kim" }, "status": "NEEDS_WORK" }],
            "properties": { "commentCount": 5 }
        }]});
        let pr = &parse_page(&page)[0];
        assert_eq!((pr.repo.as_str(), pr.number, pr.state), ("VVTHV/hhv-core", 42, PrState::Open));
        assert_eq!(pr.reviewers[0].review, Review::ChangesRequested);
        assert!(pr.updated.starts_with("2025-11-09"));
        assert_eq!(BitbucketServer::new("bitbucket.check24.de/", "t").host(), "bitbucket.check24.de");
    }
}
