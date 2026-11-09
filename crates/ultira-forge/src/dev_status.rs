//! Jira's development panel (`/rest/dev-status/latest/issue/detail`): the pull requests Jira has
//! linked to an issue, across every connected Bitbucket and GitHub. Undocumented but stable;
//! the application type is `bitbucket` on newer sites and `stash` on older ones.

use serde_json::Value;

use crate::{PrState, Provider, PullRequest, Review, Reviewer};

/// Application types to ask for, in order.
pub const APPLICATION_TYPES: &[&str] = &["bitbucket", "stash", "GitHub"];

pub fn path(issue_id: &str, application_type: &str) -> String {
    format!("/rest/dev-status/latest/issue/detail?issueId={issue_id}&applicationType={application_type}&dataType=pullrequest")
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
        repo: v["repositoryName"].as_str().unwrap_or_default().into(),
        number: number.parse().ok()?,
        title: v["name"].as_str().unwrap_or_default().into(),
        state,
        author: v["author"]["name"].as_str().unwrap_or_default().into(),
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
                review: if r["approved"].as_bool() == Some(true) { Review::Approved } else { Review::Pending },
            })
            .collect(),
        comments: v["commentCount"].as_u64().map(|c| c as u32),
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
        assert_eq!(prs[0].reviewers[0].review, Review::Approved);
        assert!(path("77229", "bitbucket").contains("issueId=77229&applicationType=bitbucket"));
    }
}
