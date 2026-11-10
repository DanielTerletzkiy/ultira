//! Bitbucket Data Center REST 1.0 with an HTTP access token (Bearer).

use anyhow::Result;
use serde_json::Value;

use crate::http::{self, encode};
use crate::{Build, BuildState, NewPullRequest, PrState, Provider, PullRequest, Query, RepoRef, Review, Reviewer, Tasks, parallel};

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

    /// Adds reviewers' verdicts, open tasks and build status to `pr`.
    pub fn enrich(&self, pr: &mut PullRequest) -> Result<()> {
        let (project, repo) = pr.repo.split_once('/').unwrap_or_default();
        let v = self.get(&format!(
            "/rest/api/latest/projects/{}/repos/{}/pull-requests/{}",
            encode(project),
            encode(repo),
            pr.number
        ))?;
        if let Some(full) = parse_pr(&v) {
            pr.reviewers = full.reviewers;
            pr.comments = full.comments.or(pr.comments);
        }
        let open = v["properties"]["openTaskCount"].as_u64().unwrap_or(0) as u32;
        let resolved = v["properties"]["resolvedTaskCount"].as_u64().unwrap_or(0) as u32;
        if open + resolved > 0 {
            pr.tasks = Some(Tasks { open, total: open + resolved });
        }
        if let Some(commit) = v["fromRef"]["latestCommit"].as_str() {
            let stats = self.get(&format!("/rest/build-status/1.0/commits/stats/{commit}"))?;
            let n = |k: &str| stats[k].as_u64().unwrap_or(0) as usize;
            pr.build = Build::combine(
                std::iter::repeat_n(BuildState::Passed, n("successful"))
                    .chain(std::iter::repeat_n(BuildState::Failed, n("failed")))
                    .chain(std::iter::repeat_n(BuildState::Running, n("inProgress")))
                    .chain(std::iter::repeat_n(BuildState::Stopped, n("cancelled") + n("unknown"))),
            );
        }
        Ok(())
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
            })
            .collect(),
        comments: v["properties"]["commentCount"].as_u64().map(|c| c as u32),
        tasks: None,
        build: None,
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
