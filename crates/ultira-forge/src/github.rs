//! GitHub through the search API. The token comes from `gh auth token` unless one is configured.

use anyhow::{Context, Result};
use serde_json::Value;

use crate::http::{self, encode};
use crate::{Build, BuildState, Check, Comment, MergeStrategy, NewPullRequest, PrState, Provider, PullRequest, Query, RepoRef, Review, Reviewer};

const API: &str = "https://api.github.com";
/// The most a list request may ask GitHub for.
const PAGE: u64 = 100;
/// Pages of a PR's reviews the preview reads at most.
const REVIEW_PAGES: u64 = 10;

pub struct GitHub {
    auth: String,
    agent: ureq::Agent,
}

impl GitHub {
    pub fn new(token: &str) -> Self {
        GitHub { auth: format!("Bearer {}", token.trim()), agent: http::agent() }
    }

    /// Reuses the GitHub CLI's login, if `gh` is installed and authenticated.
    pub fn from_gh_cli() -> Option<Self> {
        // Sandboxed test runs never use the real `gh` login.
        if cfg!(feature = "sandbox") && std::env::var_os("ULTIRA_SANDBOX").is_some() {
            return None;
        }
        let out = std::process::Command::new("gh").args(["auth", "token"]).output().ok()?;
        let token = String::from_utf8(out.stdout).ok()?;
        (out.status.success() && !token.trim().is_empty()).then(|| GitHub::new(&token))
    }

    pub fn me(&self) -> Result<String> {
        let user = http::get(&self.agent, &format!("{API}/user"), &self.auth)?;
        Ok(user["login"].as_str().context("no login in /user")?.to_string())
    }

    fn search(&self, q: &str) -> Result<Vec<PullRequest>> {
        let url = format!("{API}/search/issues?q={}&per_page=50&sort=updated", encode(q));
        let page = http::get(&self.agent, &url, &self.auth)?;
        Ok(page["items"].as_array().into_iter().flatten().filter_map(parse_item).collect())
    }

    pub fn create(&self, repo: &RepoRef, pr: &NewPullRequest) -> Result<PullRequest> {
        let body = serde_json::json!({
            "title": pr.title,
            "body": pr.description,
            "head": pr.source_branch,
            "base": pr.target_branch,
            "draft": pr.draft,
        });
        let url = format!("{API}/repos/{}/{}/pulls", repo.owner, repo.name);
        let v = http::post(&self.agent, &url, &self.auth, &body)?;
        Ok(PullRequest {
            provider: Provider::GitHub,
            details: false,
            repo: repo.full_name(),
            number: v["number"].as_u64().context("no number in response")?,
            title: v["title"].as_str().unwrap_or_default().into(),
            state: if pr.draft { PrState::Draft } else { PrState::Open },
            author: v["user"]["login"].as_str().unwrap_or_default().into(),
            author_avatar: v["user"]["avatar_url"].as_str().map(str::to_string),
            source_branch: Some(pr.source_branch.clone()),
            target_branch: Some(pr.target_branch.clone()),
            url: v["html_url"].as_str().context("no url in response")?.into(),
            updated: v["updated_at"].as_str().unwrap_or_default().into(),
            reviewers: Vec::new(),
            comments: Some(0),
            tasks: None,
            build: None,
            head: None,
            checks: Vec::new(),
            open_tasks: Vec::new(),
            from_fork: false,
            closed_by: None,
        })
    }

    /// Adds branches, reviewers' verdicts and check-run results to `pr`, and brings its state up
    /// to date.
    pub fn enrich(&self, pr: &mut PullRequest) -> Result<()> {
        let base = format!("{API}/repos/{}/pulls/{}", pr.repo, pr.number);
        let v = http::get(&self.agent, &base, &self.auth)?;
        if let Some(state) = pull_state(&v) {
            pr.state = state;
        }
        // Only the issue says who closed one without merging it.
        let closer = match pr.state {
            PrState::Merged => v["merged_by"].clone(),
            PrState::Declined => http::get(&self.agent, &format!("{API}/repos/{}/issues/{}", pr.repo, pr.number), &self.auth)?["closed_by"].take(),
            PrState::Open | PrState::Draft => Value::Null,
        };
        pr.closed_by = closer["login"].as_str().map(str::to_string);
        // An open PR keeps the search's update time (the issue's): light checks compare it with
        // the next search's to reuse these details.
        if let Some(updated) = v["updated_at"].as_str().filter(|_| !pr.state.is_open()) {
            pr.updated = updated.into();
        }
        pr.source_branch = v["head"]["ref"].as_str().map(str::to_string);
        pr.target_branch = v["base"]["ref"].as_str().map(str::to_string);
        // A deleted fork leaves `head.repo` null: still not origin's branch.
        pr.from_fork = v["head"]["repo"]["full_name"].as_str() != v["base"]["repo"]["full_name"].as_str();
        let reviews = http::get(&self.agent, &format!("{base}/reviews?per_page=100"), &self.auth)?;
        // What reviews said is in the conversation the preview lists, so it counts as comments.
        let said = conversation(&[], std::slice::from_ref(&reviews)).len() as u64;
        let comments = v["comments"].as_u64().unwrap_or(0) + v["review_comments"].as_u64().unwrap_or(0) + said;
        pr.comments = Some(comments as u32);

        // Latest verdict per reviewer, plus requested reviewers who haven't answered yet.
        let mut verdicts: Vec<Reviewer> = Vec::new();
        for r in reviews.as_array().into_iter().flatten() {
            let (Some(name), Some(state)) = (r["user"]["login"].as_str(), r["state"].as_str()) else { continue };
            let avatar = r["user"]["avatar_url"].as_str().map(str::to_string);
            let review = match state {
                "APPROVED" => Review::Approved,
                "CHANGES_REQUESTED" => Review::ChangesRequested,
                _ => continue,
            };
            let commit = r["commit_id"].as_str().map(str::to_string);
            verdicts.retain(|v| v.name != name);
            verdicts.push(Reviewer { name: name.into(), review, avatar, commit });
        }
        for r in v["requested_reviewers"].as_array().into_iter().flatten() {
            if let Some(name) = r["login"].as_str()
                && !verdicts.iter().any(|v| v.name == name)
            {
                let avatar = r["avatar_url"].as_str().map(str::to_string);
                verdicts.push(Reviewer { name: name.into(), review: Review::Pending, avatar, commit: None });
            }
        }
        pr.reviewers = verdicts;

        pr.head = v["head"]["sha"].as_str().map(str::to_string);
        if let Some(sha) = &pr.head {
            let checks = http::get(&self.agent, &format!("{API}/repos/{}/commits/{sha}/check-runs?per_page=100", pr.repo), &self.auth)?;
            pr.checks = checks["check_runs"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|c| Check {
                    name: c["name"].as_str().unwrap_or("check").into(),
                    state: match (c["status"].as_str(), c["conclusion"].as_str()) {
                        (Some("completed"), Some("success" | "neutral" | "skipped")) => BuildState::Passed,
                        (Some("completed"), Some("cancelled")) => BuildState::Stopped,
                        (Some("completed"), _) => BuildState::Failed,
                        _ => BuildState::Running,
                    },
                    url: c["html_url"].as_str().map(str::to_string),
                })
                .collect();
            pr.build = Build::combine(pr.checks.iter().map(|c| c.state));
        }
        Ok(())
    }

    /// The latest conversation comments and what reviews said with their verdict (not comments
    /// on diff lines), newest first. GitHub lists both oldest first, so the newest comments of a
    /// long thread are on its last pages.
    pub fn comments(&self, pr: &PullRequest) -> Result<Vec<Comment>> {
        let issue = format!("{API}/repos/{}/issues/{}", pr.repo, pr.number);
        let page = |n: u64| http::get(&self.agent, &format!("{issue}/comments?per_page={PAGE}&page={n}"), &self.auth);
        let mut pages = vec![page(1)?];
        if full(&pages[0]) {
            let last = http::get(&self.agent, &issue, &self.auth)?["comments"].as_u64().unwrap_or(PAGE).div_ceil(PAGE);
            if last > 2 {
                pages = vec![page(last - 1)?];
            }
            if last > 1 {
                pages.push(page(last)?);
            }
        }
        // Nothing counts the reviews to jump to their last page by: read on while pages come full.
        let mut reviews = Vec::new();
        for n in 1..=REVIEW_PAGES {
            let page = http::get(&self.agent, &format!("{API}/repos/{}/pulls/{}/reviews?per_page={PAGE}&page={n}", pr.repo, pr.number), &self.auth)?;
            let more = full(&page);
            reviews.push(page);
            if !more {
                break;
            }
        }
        Ok(conversation(&pages, &reviews))
    }

    pub fn approve(&self, pr: &PullRequest) -> Result<()> {
        let url = format!("{API}/repos/{}/pulls/{}/reviews", pr.repo, pr.number);
        http::post(&self.agent, &url, &self.auth, &serde_json::json!({ "event": "APPROVE" })).map(|_| ())
    }

    /// Without a method GitHub makes a merge commit, which a repository may not allow.
    pub fn merge_strategy(&self, pr: &PullRequest) -> Result<MergeStrategy> {
        let repo = http::get(&self.agent, &format!("{API}/repos/{}", pr.repo), &self.auth)?;
        Ok(github_strategy(&repo))
    }

    /// Merges only while the head is still `head`: GitHub answers 409 when it moved.
    pub fn merge(&self, pr: &PullRequest, head: &str, strategy: &MergeStrategy) -> Result<()> {
        let url = format!("{API}/repos/{}/pulls/{}/merge", pr.repo, pr.number);
        match http::put(&self.agent, &url, &self.auth, &serde_json::json!({ "sha": head, "merge_method": strategy.id })) {
            Err(err) if err.to_string().contains("HTTP 409") => Err(crate::head_moved()),
            result => result.map(|_| ()),
        }
    }

    pub fn find(&self, query: &Query, repos: &[RepoRef]) -> Result<Vec<PullRequest>> {
        match query {
            Query::Mine => self.search("is:pr is:open archived:false author:@me"),
            Query::Reviewing => {
                let mut prs = self.search("is:pr is:open archived:false review-requested:@me")?;
                for pr in self.search("is:pr is:open archived:false reviewed-by:@me -author:@me")? {
                    if !prs.iter().any(|p| p.url == pr.url) {
                        prs.push(pr);
                    }
                }
                Ok(prs)
            }
            Query::MineFor(key) => self.search(&format!("is:pr author:@me \"{key}\"")),
            Query::Issue(key) => {
                // Search only the owners of local GitHub projects; the whole of GitHub is noise.
                let mut owners: Vec<&str> = repos.iter().map(|r| r.owner.as_str()).collect();
                owners.sort();
                owners.dedup();
                if owners.is_empty() {
                    return Ok(Vec::new());
                }
                let scope: Vec<String> = owners.iter().map(|o| format!("user:{o}")).collect();
                self.search(&format!("is:pr \"{key}\" {}", scope.join(" ")))
            }
        }
    }
}

/// The first method the repository allows. The flags are only there for those who may push to
/// it; without them, GitHub's default.
fn github_strategy(repo: &Value) -> MergeStrategy {
    [("allow_merge_commit", "merge", "Merge commit"), ("allow_squash_merge", "squash", "Squash and merge"), ("allow_rebase_merge", "rebase", "Rebase and merge")]
        .into_iter()
        .find(|(flag, ..)| repo[*flag].as_bool() != Some(false))
        .map_or_else(|| MergeStrategy::new("merge", "Merge commit"), |(_, id, label)| MergeStrategy::new(id, label))
}

/// A list page as long as a page may be: there may be more after it.
fn full(page: &Value) -> bool {
    page.as_array().is_some_and(|p| p.len() as u64 == PAGE)
}

/// Pages of issue comments plus the pages of reviews that said something, newest first. A
/// review's text leads with its verdict: requesting changes usually comes with the reason.
fn conversation(pages: &[Value], reviews: &[Value]) -> Vec<Comment> {
    let comments = pages.iter().flat_map(|page| page.as_array().into_iter().flatten()).map(|c| Comment {
        author: c["user"]["login"].as_str().unwrap_or_default().into(),
        text: c["body"].as_str().unwrap_or_default().into(),
        created: c["created_at"].as_str().unwrap_or_default().into(),
    });
    // A pending review is a draft only its author sees: it has no submission time.
    let said = reviews.iter().flat_map(|page| page.as_array().into_iter().flatten()).filter_map(|r| {
        let body = r["body"].as_str().map(str::trim).filter(|b| !b.is_empty())?;
        let verdict = match r["state"].as_str() {
            Some("APPROVED") => "Approved: ",
            Some("CHANGES_REQUESTED") => "Requested changes: ",
            _ => "",
        };
        Some(Comment { author: r["user"]["login"].as_str().unwrap_or_default().into(), text: format!("{verdict}{body}"), created: r["submitted_at"].as_str()?.into() })
    });
    let mut all: Vec<Comment> = comments.chain(said).collect();
    all.sort_by(|a, b| b.created.cmp(&a.created));
    all
}

/// A pull request's state as the pulls API (not the search API) gives it.
fn pull_state(v: &Value) -> Option<PrState> {
    Some(match (v["state"].as_str()?, v["draft"].as_bool().unwrap_or(false), v["merged"].as_bool().unwrap_or(false)) {
        ("open", true, _) => PrState::Draft,
        ("open", false, _) => PrState::Open,
        (_, _, true) => PrState::Merged,
        _ => PrState::Declined,
    })
}

fn parse_item(v: &Value) -> Option<PullRequest> {
    let pr = v.get("pull_request")?;
    let state = match (v["state"].as_str()?, v["draft"].as_bool().unwrap_or(false), pr["merged_at"].is_string()) {
        ("open", true, _) => PrState::Draft,
        ("open", false, _) => PrState::Open,
        (_, _, true) => PrState::Merged,
        _ => PrState::Declined,
    };
    Some(PullRequest {
        provider: Provider::GitHub,
        details: false,
        repo: v["repository_url"].as_str()?.trim_start_matches("https://api.github.com/repos/").into(),
        number: v["number"].as_u64()?,
        title: v["title"].as_str().unwrap_or_default().into(),
        state,
        author: v["user"]["login"].as_str().unwrap_or_default().into(),
        author_avatar: v["user"]["avatar_url"].as_str().map(str::to_string),
        source_branch: None,
        target_branch: None,
        url: v["html_url"].as_str()?.into(),
        updated: v["updated_at"].as_str().unwrap_or_default().into(),
        reviewers: Vec::new(),
        // The search API only counts issue comments; enrich adds review comments. Leave it unknown
        // until enriched so the two never get compared.
        comments: None,
        tasks: None,
        build: None,
        head: None,
        checks: Vec::new(),
        open_tasks: Vec::new(),
        from_fork: false,
        closed_by: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_search_items() {
        let page = serde_json::json!({ "items": [
            { "number": 3, "title": "ABC-1 add hub", "state": "closed", "draft": false,
              "pull_request": { "merged_at": "2026-11-01T10:00:00Z" },
              "repository_url": "https://api.github.com/repos/DanielTerletzkiy/ultira",
              "user": { "login": "DanielTerletzkiy" }, "html_url": "https://github.com/DanielTerletzkiy/ultira/pull/3",
              "updated_at": "2026-11-01T10:00:00Z", "comments": 2 },
            { "number": 9, "title": "an issue, not a PR", "state": "open", "html_url": "x", "repository_url": "y" }
        ]});
        let prs: Vec<_> = page["items"].as_array().unwrap().iter().filter_map(parse_item).collect();
        assert_eq!(prs.len(), 1);
        assert_eq!((prs[0].repo.as_str(), prs[0].state), ("DanielTerletzkiy/ultira", PrState::Merged));
    }

    #[test]
    fn the_conversation_includes_what_reviews_said() {
        let comment = |who: &str, at: &str| serde_json::json!({ "user": { "login": who }, "body": format!("{who} here"), "created_at": at });
        let pages = [serde_json::json!([comment("kim", "2026-11-09T10:00:00Z")]), serde_json::json!([comment("lea", "2026-11-10T09:00:00Z")])];
        let reviews = [
            serde_json::json!([{ "user": { "login": "lea" }, "state": "APPROVED", "body": "", "submitted_at": "2026-11-10T11:00:00Z" }]),
            serde_json::json!([
                { "user": { "login": "kim" }, "state": "CHANGES_REQUESTED", "body": "Needs a test for DST.", "submitted_at": "2026-11-10T12:00:00Z" },
                { "user": { "login": "me" }, "state": "PENDING", "body": "half a thought" }
            ]),
        ];
        let said: Vec<(String, String)> = conversation(&pages, &reviews).into_iter().map(|c| (c.author, c.text)).collect();
        assert_eq!(said, [("kim".into(), "Requested changes: Needs a test for DST.".into()), ("lea".into(), "lea here".into()), ("kim".into(), "kim here".into())]);
    }

    #[test]
    fn merges_the_way_the_repository_allows() {
        let strategy = |repo| github_strategy(&repo).id;
        assert_eq!(strategy(serde_json::json!({ "allow_merge_commit": true, "allow_squash_merge": true })), "merge");
        assert_eq!(strategy(serde_json::json!({ "allow_merge_commit": false, "allow_squash_merge": true })), "squash");
        assert_eq!(strategy(serde_json::json!({ "allow_merge_commit": false, "allow_squash_merge": false, "allow_rebase_merge": true })), "rebase");
        assert_eq!(strategy(serde_json::json!({ "full_name": "a/b" })), "merge", "no flags without push access: GitHub's default");
    }

    #[test]
    fn reads_the_state_of_a_single_pull() {
        let state = |v: Value| pull_state(&v);
        assert_eq!(state(serde_json::json!({ "state": "closed", "merged": true })), Some(PrState::Merged));
        assert_eq!(state(serde_json::json!({ "state": "closed", "merged": false })), Some(PrState::Declined));
        assert_eq!(state(serde_json::json!({ "state": "open", "draft": true })), Some(PrState::Draft));
    }
}
