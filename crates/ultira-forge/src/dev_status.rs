//! Jira's development panel (`/rest/dev-status/latest/issue/detail`): the pull requests Jira has
//! linked to an issue, across every connected Bitbucket and GitHub. Undocumented but stable;
//! the application type is `bitbucket` on newer sites and `stash` on older ones.

use serde_json::Value;

use crate::{PrState, Provider, PullRequest, Review, Reviewer};

/// Application types to ask for, in order.
pub const APPLICATION_TYPES: &[&str] = &["bitbucket", "stash", "GitHub"];

pub fn path(issue_id: &str, application_type: &str) -> String {
    path_for(issue_id, application_type, "pullrequest")
}

/// `data_type` is `pullrequest`, `branch` or `repository` (commits).
pub fn path_for(issue_id: &str, application_type: &str, data_type: &str) -> String {
    format!("/rest/dev-status/latest/issue/detail?issueId={issue_id}&applicationType={application_type}&dataType={data_type}")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commit {
    pub id: String,
    pub message: String,
    pub author: String,
    /// ISO 8601.
    pub timestamp: String,
    pub url: String,
    pub merge: bool,
    pub repo: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteBranch {
    pub name: String,
    pub repo: String,
    pub url: String,
    /// The provider's "create pull request" page for this branch, when Jira knows it.
    pub create_pr_url: Option<String>,
    pub last_commit: Option<Commit>,
}

fn commit(v: &Value, repo: &str) -> Option<Commit> {
    Some(Commit {
        id: v["displayId"].as_str().or(v["id"].as_str())?.chars().take(10).collect(),
        message: v["message"].as_str().unwrap_or_default().lines().next().unwrap_or_default().into(),
        author: v["author"]["name"].as_str().unwrap_or_default().into(),
        timestamp: v["authorTimestamp"].as_str().unwrap_or_default().into(),
        url: v["url"].as_str().unwrap_or_default().into(),
        merge: v["merge"].as_bool().unwrap_or(false),
        repo: repo.into(),
    })
}

/// Branches Jira linked to the issue (`dataType=branch`).
pub fn parse_branches(response: &Value) -> Vec<RemoteBranch> {
    response["detail"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|d| d["branches"].as_array().into_iter().flatten())
        .filter_map(|b| {
            let repo = b["url"].as_str().and_then(repo_from_url).unwrap_or_else(|| b["repository"]["name"].as_str().unwrap_or_default().to_string());
            Some(RemoteBranch {
                name: b["name"].as_str()?.into(),
                url: b["url"].as_str().unwrap_or_default().into(),
                create_pr_url: b["createPullRequestUrl"].as_str().filter(|u| !u.is_empty()).map(str::to_string),
                last_commit: commit(&b["lastCommit"], &repo),
                repo,
            })
        })
        .collect()
}

/// Commits Jira linked to the issue (`dataType=repository`), newest first.
pub fn parse_commits(response: &Value) -> Vec<Commit> {
    let mut commits: Vec<Commit> = response["detail"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|d| d["repositories"].as_array().into_iter().flatten())
        .flat_map(|r| {
            let repo = r["name"].as_str().unwrap_or_default().to_string();
            r["commits"].as_array().into_iter().flatten().filter_map(move |c| commit(c, &repo))
        })
        .collect();
    commits.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
    commits
}

pub fn parse(response: &Value) -> Vec<PullRequest> {
    response["detail"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|d| d["pullRequests"].as_array().into_iter().flatten())
        .filter_map(parse_pr)
        .collect()
}

/// `owner/name` of the repository a PR or branch link points into, like the providers' own APIs
/// name it (Jira's `repositoryName` can be a bare or display name): `bitbucket.org/ws/repo/…`,
/// `github.com/owner/repo/…`, Bitbucket Data Center's `…/projects/KEY/repos/slug/…` and
/// `…/users/name/repos/slug/…` (`~name/slug`).
fn repo_from_url(url: &str) -> Option<String> {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest).split(['?', '#']).next()?;
    let mut segments = rest.split('/').filter(|s| !s.is_empty());
    let host = segments.next()?.to_lowercase();
    let path: Vec<&str> = segments.collect();
    match host.trim_start_matches("www.") {
        "bitbucket.org" | "github.com" => (path.len() >= 2).then(|| format!("{}/{}", path[0], path[1])),
        _ => path.windows(4).find(|w| matches!(w[0], "projects" | "users") && w[2] == "repos").map(|w| {
            let owner = if w[0] == "users" { format!("~{}", w[1]) } else { w[1].to_string() };
            format!("{owner}/{}", w[3])
        }),
    }
}

fn parse_pr(v: &Value) -> Option<PullRequest> {
    let url = v["url"].as_str()?.to_string();
    let provider = if url.contains("github.com") {
        Provider::GitHub
    } else if url.contains("bitbucket.org") {
        Provider::BitbucketCloud
    } else {
        Provider::BitbucketServer
    };
    let number = v["id"].as_str().map(|s| s.trim_start_matches('#').to_string()).or_else(|| v["id"].as_u64().map(|n| n.to_string()))?;
    let state = match v["status"].as_str().unwrap_or_default() {
        "OPEN" => PrState::Open,
        "DRAFT" => PrState::Draft,
        "MERGED" => PrState::Merged,
        _ => PrState::Declined,
    };
    Some(PullRequest {
        provider,
        details: false,
        repo: repo_from_url(&url).unwrap_or_else(|| v["repositoryName"].as_str().unwrap_or_default().into()),
        number: number.parse().ok()?,
        title: v["name"].as_str().unwrap_or_default().into(),
        description: String::new(),
        linked_issues: Vec::new(),
        state,
        author: v["author"]["name"].as_str().unwrap_or_default().into(),
        author_avatar: v["author"]["avatar"].as_str().map(str::to_string),
        source_branch: v["source"]["branch"].as_str().map(str::to_string),
        target_branch: v["destination"]["branch"].as_str().map(str::to_string),
        url,
        updated: v["lastUpdate"].as_str().unwrap_or_default().into(),
        reviewers: v["reviewers"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|r| Reviewer {
                name: r["name"].as_str().unwrap_or_default().into(),
                avatar: r["avatar"].as_str().map(str::to_string),
                review: if r["approved"].as_bool() == Some(true) { Review::Approved } else { Review::Pending },
                commit: None,
            })
            .collect(),
        comments: v["commentCount"].as_u64().map(|c| c as u32),
        tasks: None,
        build: None,
        head: None,
        checks: Vec::new(),
        open_tasks: Vec::new(),
        from_fork: false,
        closed_by: None,
        merge_checks: Default::default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_development_panel() {
        let v = serde_json::json!({ "errors": [], "detail": [{ "pullRequests": [{
            "id": "#100", "name": "FFMTF-2070 restrict iptables", "url": "https://bitbucket.org/check24/fvk-infrastructure/pull-requests/100",
            "status": "MERGED", "author": { "name": "Daniel Terletzkiy" }, "repositoryName": "check24/fvk-infrastructure",
            "source": { "branch": "FFMTF-2070-go-live" }, "destination": { "branch": "main" },
            "reviewers": [{ "name": "Alex", "approved": true }], "lastUpdate": "2026-11-09T10:00:00.000+0100", "commentCount": 1
        }]}]});
        let prs = parse(&v);
        assert_eq!(prs.len(), 1);
        assert_eq!((prs[0].number, prs[0].state, prs[0].provider), (100, PrState::Merged, Provider::BitbucketCloud));
        assert_eq!(prs[0].repo, "check24/fvk-infrastructure");
        assert_eq!(prs[0].reviewers[0].review, Review::Approved);
        assert!(path("77229", "bitbucket").contains("issueId=77229&applicationType=bitbucket"));
    }

    #[test]
    fn repository_from_links() {
        assert_eq!(repo_from_url("https://bitbucket.check24.de/projects/VVTHV/repos/hhv-core/pull-requests/42/overview").as_deref(), Some("VVTHV/hhv-core"));
        assert_eq!(repo_from_url("https://bitbucket.check24.de/users/daniel.terletzkiy/repos/dots/pull-requests/3").as_deref(), Some("~daniel.terletzkiy/dots"));
        assert_eq!(repo_from_url("https://git.example.com/bitbucket/projects/AB/repos/x/browse?at=refs/heads/y").as_deref(), Some("AB/x"));
        assert_eq!(repo_from_url("https://bitbucket.org/check24/fvk/branch/FFMTF-2070-go-live").as_deref(), Some("check24/fvk"));
        assert_eq!(repo_from_url("https://www.github.com/o/r/pull/12#discussion").as_deref(), Some("o/r"));
        assert_eq!(repo_from_url("https://bitbucket.org/check24"), None);
        assert_eq!(repo_from_url("https://gitlab.example.com/a/b/-/merge_requests/1"), None);

        // A display name from Jira is replaced by the repository the link points into.
        let v = serde_json::json!({ "detail": [{ "pullRequests": [{
            "id": "#42", "name": "x", "url": "https://bitbucket.check24.de/projects/VVTHV/repos/hhv-core/pull-requests/42",
            "status": "OPEN", "repositoryName": "HHV Core"
        }]}]});
        assert_eq!(parse(&v)[0].repo, "VVTHV/hhv-core");
    }

    #[test]
    fn parses_branches_and_commits() {
        let branches = serde_json::json!({ "detail": [{ "branches": [{
            "name": "FFMTF-2070-go-live", "url": "https://bitbucket.org/check24/fvk/branch/FFMTF-2070-go-live",
            "createPullRequestUrl": "https://bitbucket.org/check24/fvk/pull-requests/new?source=FFMTF-2070-go-live",
            "repository": { "name": "check24/fvk" },
            "lastCommit": { "displayId": "a1b2c3d4e5f6", "message": "FFMTF-2070 harden\n\nbody", "author": { "name": "Daniel" },
                            "authorTimestamp": "2026-11-09T10:00:00.000+0100", "url": "https://x/c", "merge": false }
        }]}]});
        let b = &parse_branches(&branches)[0];
        assert_eq!((b.name.as_str(), b.repo.as_str()), ("FFMTF-2070-go-live", "check24/fvk"));
        assert!(b.create_pr_url.is_some());
        assert_eq!(b.last_commit.as_ref().unwrap().message, "FFMTF-2070 harden");
        assert_eq!(b.last_commit.as_ref().unwrap().id, "a1b2c3d4e5");

        let repos = serde_json::json!({ "detail": [{ "repositories": [{ "name": "check24/fvk", "commits": [
            { "displayId": "old", "message": "one", "author": { "name": "A" }, "authorTimestamp": "2026-11-01T10:00:00.000+0100" },
            { "displayId": "new", "message": "Merge pull request #2", "merge": true, "author": { "name": "B" }, "authorTimestamp": "2026-11-08T10:00:00.000+0100" }
        ]}]}]});
        let commits = parse_commits(&repos);
        assert_eq!(commits.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["new", "old"]);
        assert!(commits[0].merge);
    }
}
