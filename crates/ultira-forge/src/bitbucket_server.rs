//! Bitbucket Data Center REST 1.0 with an HTTP access token (Bearer).

use std::sync::OnceLock;

use anyhow::{Context, Result};
use serde_json::Value;

use crate::http::{self, Call, encode};
use crate::merge_checks::{self, MergeChecks};
use crate::{Build, BuildState, Check, Comment, MergeStrategy, NewPullRequest, PrState, Provider, PullRequest, Query, ReasonNotPosted, RepoRef, Review, Reviewer, Tasks, parallel};

pub struct BitbucketServer {
    /// `https://bitbucket.example.com`, without trailing slash.
    base: String,
    host: String,
    auth: String,
    agent: ureq::Agent,
    slug: OnceLock<String>,
}

impl BitbucketServer {
    pub fn new(base_url: &str, token: &str) -> Self {
        let base = base_url.trim().trim_end_matches('/');
        let base = if base.starts_with("http") { base.to_string() } else { format!("https://{base}") };
        let host = base.split("://").nth(1).unwrap_or_default().split(['/', ':']).next().unwrap_or_default().to_lowercase();
        BitbucketServer { base, host, auth: format!("Bearer {}", token.trim()), agent: http::agent(), slug: OnceLock::new() }
    }

    /// Host name, used to recognise this server's remotes.
    pub fn host(&self) -> &str {
        &self.host
    }

    pub(crate) fn auth_header(&self) -> &str {
        &self.auth
    }

    /// `https://bitbucket.example.com`, for requests built elsewhere in the crate.
    pub(crate) fn base(&self) -> &str {
        &self.base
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
            "reviewers": self.default_reviewers(repo, pr),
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

    /// The default reviewers for this source and target, as `create` sends them: the API doesn't
    /// add them on its own like the web UI does. None when they can't be read, so the PR still opens.
    fn default_reviewers(&self, repo: &RepoRef, pr: &NewPullRequest) -> Value {
        let (project, name) = (encode(&repo.owner), encode(&repo.name));
        let lookup = || -> Result<Vec<Value>> {
            let id = self.get(&format!("/rest/api/latest/projects/{project}/repos/{name}"))?["id"].as_u64().context("no repository id")?;
            let users = self.get(&format!(
                "/rest/default-reviewers/1.0/projects/{project}/repos/{name}/reviewers?sourceRepoId={id}&targetRepoId={id}&sourceRefId={}&targetRefId={}",
                encode(&format!("refs/heads/{}", pr.source_branch)),
                encode(&format!("refs/heads/{}", pr.target_branch)),
            ))?;
            Ok(reviewer_names(&users, &self.slug().unwrap_or_default()))
        };
        lookup().unwrap_or_default().into()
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
            if !full.description.is_empty() {
                pr.description = full.description;
            }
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
        // The tickets Bitbucket's Jira integration links to it; a server without it just says 404.
        let jira = Self::pr_path(pr).replacen("/rest/api/latest/", "/rest/jira/1.0/", 1);
        if let Ok(issues) = self.get(&format!("{jira}/issues")) {
            pr.linked_issues = linked_issues(&issues);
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
        pr.merge_checks = match pr.state {
            PrState::Open => self.merge_checks(pr).unwrap_or_else(|e| MergeChecks::Unknown(merge_checks::unknown_because(&e))),
            _ => MergeChecks::NotLoaded,
        };
        Ok(())
    }

    /// Whether Bitbucket would merge it now, and the vetoes of the checks that fail.
    pub fn merge_checks(&self, pr: &PullRequest) -> Result<MergeChecks> {
        Ok(MergeChecks::Known(merge_checks::parse_server(&self.get(&format!("{}/merge", Self::pr_path(pr)))?)))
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
                thread: a["comment"]["id"].as_u64(),
                file: a["commentAnchor"]["path"].as_str().map(str::to_string),
                verdict: None,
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

/// Review actions.
impl BitbucketServer {
    fn send(&self, call: Call) -> Result<Value> {
        call.send(&self.agent, &self.auth)
    }

    /// Your user slug, which the participant endpoints are addressed by: Bitbucket names the
    /// signed-in user of every answer in `X-AUSERNAME`, and the user search has that user's slug.
    fn slug(&self) -> Result<String> {
        if let Some(slug) = self.slug.get() {
            return Ok(slug.clone());
        }
        let url = format!("{}/rest/api/latest/dashboard/pull-requests?limit=1", self.base);
        let name = http::get_with_header(&self.agent, &url, &self.auth, "X-AUSERNAME")?.1.context("Bitbucket didn't say whose token this is")?;
        let users = self.get(&format!("/rest/api/latest/users?filter={}&limit=100", encode(&name)))?;
        let slug = user_slug(&users, &name).with_context(|| format!("Bitbucket has no user {name}"))?;
        Ok(self.slug.get_or_init(|| slug).clone())
    }

    /// Sets your status on the PR: `APPROVED`, `NEEDS_WORK` or `UNAPPROVED` (neither).
    pub fn set_status(&self, pr: &PullRequest, status: &str) -> Result<()> {
        self.send(status_call(&self.base, pr, &self.slug()?, status)).map(drop)
    }

    /// Marks it as needing work, then says why in a comment.
    pub fn request_changes(&self, pr: &PullRequest, why: &str) -> Result<()> {
        self.set_status(pr, "NEEDS_WORK")?;
        self.comment(pr, why, None).map_err(|err| ReasonNotPosted(format!("{err:#}")).into())
    }

    /// Comments on the PR, or under the comment `parent`.
    pub fn comment(&self, pr: &PullRequest, text: &str, parent: Option<u64>) -> Result<()> {
        self.send(comment_call(&self.base, pr, text, parent)).map(drop)
    }

    /// Declines it at the version read along with it.
    pub fn decline(&self, pr: &PullRequest) -> Result<()> {
        let now = self.get(&Self::pr_path(pr))?;
        self.send(decline_call(&self.base, pr, now["version"].as_i64().unwrap_or(0))).map(drop)
    }

    /// Clears the draft flag (Data Center 8.18 and later). An update may reset what it leaves
    /// out, so the title, description and reviewers go along as they are now.
    pub fn mark_ready(&self, pr: &PullRequest) -> Result<()> {
        let now = self.get(&Self::pr_path(pr))?;
        if self.send(ready_call(&self.base, pr, &now))?["draft"].as_bool() == Some(true) {
            anyhow::bail!("Bitbucket kept it a draft: mark it ready on Bitbucket");
        }
        Ok(())
    }
}

fn status_call(base: &str, pr: &PullRequest, slug: &str, status: &str) -> Call {
    Call::put(format!("{base}{}/participants/{}", BitbucketServer::pr_path(pr), encode(slug)), serde_json::json!({ "status": status }))
}

fn comment_call(base: &str, pr: &PullRequest, text: &str, parent: Option<u64>) -> Call {
    let mut body = serde_json::json!({ "text": text });
    if let Some(id) = parent {
        body["parent"] = serde_json::json!({ "id": id });
    }
    Call::post(format!("{base}{}/comments", BitbucketServer::pr_path(pr)), body)
}

fn decline_call(base: &str, pr: &PullRequest, version: i64) -> Call {
    Call::post(format!("{base}{}/decline?version={version}", BitbucketServer::pr_path(pr)), serde_json::json!({}))
}

/// The update that takes the PR out of draft, from the PR as it is `now`.
fn ready_call(base: &str, pr: &PullRequest, now: &Value) -> Call {
    let mut body = serde_json::json!({ "version": now["version"], "draft": false });
    for field in ["title", "description"] {
        if !now[field].is_null() {
            body[field] = now[field].clone();
        }
    }
    if let Some(reviewers) = now["reviewers"].as_array() {
        body["reviewers"] = reviewers.iter().filter_map(|r| Some(serde_json::json!({ "user": { "name": r["user"]["name"].as_str()? } }))).collect();
    }
    Call::put(format!("{base}{}", BitbucketServer::pr_path(pr)), body)
}

/// `{"user": {"name": …}}` for each default reviewer but `me` (a slug): Bitbucket refuses the
/// author as a reviewer.
fn reviewer_names(users: &Value, me: &str) -> Vec<Value> {
    let users = users.as_array().into_iter().flatten().filter(|u| u["slug"].as_str() != Some(me));
    users.filter_map(|u| Some(serde_json::json!({ "user": { "name": u["name"].as_str()? } }))).collect()
}

/// The slug of the user called `name` in an answer of the user search.
fn user_slug(users: &Value, name: &str) -> Option<String> {
    let user = users["values"].as_array()?.iter().find(|u| u["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(name)))?;
    user["slug"].as_str().map(str::to_string)
}

/// `FFMTF-2065` from the Jira integration's `[{ "key": "FFMTF-2065", "url": … }]`.
fn linked_issues(issues: &Value) -> Vec<String> {
    issues.as_array().into_iter().flatten().filter_map(|i| i["key"].as_str().map(str::to_string)).collect()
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
        description: v["description"].as_str().unwrap_or_default().into(),
        linked_issues: Vec::new(),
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
        merge_checks: MergeChecks::NotLoaded,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_reviewers_leave_out_the_author() {
        let users = serde_json::json!([{ "name": "Me", "slug": "me" }, { "name": "Kim", "slug": "kim" }]);
        assert_eq!(reviewer_names(&users, "me"), [serde_json::json!({ "user": { "name": "Kim" } })]);
    }

    #[test]
    fn reads_the_tickets_jira_links() {
        let issues = serde_json::json!([{ "key": "FFMTF-2065", "url": "https://jira/browse/FFMTF-2065" }, { "url": "no key" }, { "key": "PAY-1" }]);
        assert_eq!(linked_issues(&issues), ["FFMTF-2065", "PAY-1"]);
        assert!(linked_issues(&serde_json::json!({ "errors": [] })).is_empty());
    }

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

    #[test]
    fn builds_review_calls() {
        let page = serde_json::json!({ "values": [{
            "id": 42, "title": "FFMTHV-542 new tariff", "state": "OPEN",
            "toRef": { "displayId": "integration", "repository": { "slug": "hhv-core", "project": { "key": "VVTHV" } } },
            "links": { "self": [{ "href": "https://bitbucket.example.com/projects/VVTHV/repos/hhv-core/pull-requests/42" }] }
        }]});
        let pr = &parse_page(&page)[0];
        let (base, api) = ("https://bitbucket.example.com", "https://bitbucket.example.com/rest/api/latest/projects/VVTHV/repos/hhv-core/pull-requests/42");
        assert_eq!(status_call(base, pr, "daniel.t", "NEEDS_WORK"), Call::put(format!("{api}/participants/daniel.t"), serde_json::json!({ "status": "NEEDS_WORK" })));
        assert_eq!(status_call(base, pr, "jo@corp", "APPROVED").url, format!("{api}/participants/jo%40corp"));
        assert_eq!(comment_call(base, pr, "Why?", None), Call::post(format!("{api}/comments"), serde_json::json!({ "text": "Why?" })));
        assert_eq!(comment_call(base, pr, "Done.", Some(7)).body, serde_json::json!({ "text": "Done.", "parent": { "id": 7 } }));
        assert_eq!(decline_call(base, pr, 3).url, format!("{api}/decline?version=3"));
        let now = serde_json::json!({ "version": 5, "title": "T", "description": "D", "draft": true, "reviewers": [{ "user": { "name": "kim", "slug": "kim" }, "status": "APPROVED" }] });
        assert_eq!(
            ready_call(base, pr, &now),
            Call::put(api.to_string(), serde_json::json!({ "version": 5, "draft": false, "title": "T", "description": "D", "reviewers": [{ "user": { "name": "kim" } }] }))
        );
    }

    #[test]
    fn finds_your_slug_among_similar_users() {
        let users = serde_json::json!({ "values": [
            { "name": "daniel.terletzkiy2", "slug": "daniel.terletzkiy2" },
            { "name": "Daniel.Terletzkiy", "slug": "daniel.terletzkiy" }
        ]});
        assert_eq!(user_slug(&users, "daniel.terletzkiy").as_deref(), Some("daniel.terletzkiy"));
        assert_eq!(user_slug(&users, "someone"), None);
    }
}
