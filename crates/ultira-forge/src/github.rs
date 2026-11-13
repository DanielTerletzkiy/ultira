//! GitHub through the search API. The token comes from `gh auth token` unless one is configured.

use anyhow::{Context, Result};
use serde_json::Value;

use crate::http::{self, Call, encode};
use crate::merge_checks::{self, MergeChecks};
use crate::{Build, BuildState, Check, Comment, MergeStrategy, NewPullRequest, PrState, Provider, PullRequest, Query, RepoRef, Review, Reviewer};

pub(crate) const API: &str = "https://api.github.com";
/// The most a list request may ask GitHub for.
const PAGE: u64 = 100;
/// Pages of a PR's reviews Ultira reads at most.
const REVIEW_PAGES: u64 = 10;

pub struct GitHub {
    auth: String,
    agent: ureq::Agent,
}

impl GitHub {
    pub fn new(token: &str) -> Self {
        GitHub { auth: format!("Bearer {}", token.trim()), agent: http::agent() }
    }

    pub(crate) fn auth_header(&self) -> &str {
        &self.auth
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
            description: v["body"].as_str().unwrap_or_default().into(),
            linked_issues: Vec::new(),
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
        merge_checks: MergeChecks::NotLoaded,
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
        if let Some(body) = v["body"].as_str() {
            pr.description = body.into();
        }
        // A deleted fork leaves `head.repo` null: still not origin's branch.
        pr.from_fork = v["head"]["repo"]["full_name"].as_str() != v["base"]["repo"]["full_name"].as_str();
        let reviews = self.reviews(pr)?;
        // What reviews said is in the conversation the preview lists, so it counts as comments.
        let said = conversation(&[], &reviews, &Value::Null).len() as u64;
        let comments = v["comments"].as_u64().unwrap_or(0) + v["review_comments"].as_u64().unwrap_or(0) + said;
        pr.comments = Some(comments as u32);

        // Latest verdict per reviewer, plus requested reviewers who haven't answered yet.
        let mut verdicts = verdicts(&reviews);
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
        pr.merge_checks = match pr.state {
            PrState::Open => self.checks_from(pr, &v).unwrap_or_else(|e| MergeChecks::Unknown(merge_checks::unknown_because(&e))),
            _ => MergeChecks::NotLoaded,
        };
        Ok(())
    }

    /// Whether GitHub would merge it now (`mergeable_state`), and for a blocked one what the
    /// target branch's rules ask for.
    pub fn merge_checks(&self, pr: &PullRequest) -> Result<MergeChecks> {
        let pull = http::get(&self.agent, &format!("{API}/repos/{}/pulls/{}", pr.repo, pr.number), &self.auth)?;
        self.checks_from(pr, &pull)
    }

    /// [`GitHub::merge_checks`] from the PR as `pull` has it.
    fn checks_from(&self, pr: &PullRequest, pull: &Value) -> Result<MergeChecks> {
        let rules = match (pull["mergeable_state"].as_str(), pr.target_branch.as_deref()) {
            // Readable with read access; classic branch protection isn't (it needs admin).
            (Some("blocked"), Some(branch)) => http::get(&self.agent, &format!("{API}/repos/{}/rules/branches/{}", pr.repo, encode(branch)), &self.auth).unwrap_or(Value::Null),
            _ => Value::Null,
        };
        Ok(merge_checks::parse_github(pull, &rules, pr))
    }

    /// The latest conversation comments, what reviews said with their verdict and the latest
    /// comments on diff lines, newest first. GitHub lists the conversation oldest first, so the
    /// newest comments of a long thread are on its last pages.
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
        let reviews = self.reviews(pr)?;
        let diff = http::get(&self.agent, &format!("{API}/repos/{}/pulls/{}/comments?sort=created&direction=desc&per_page=20", pr.repo, pr.number), &self.auth)?;
        Ok(conversation(&pages, &reviews, &diff))
    }

    /// The PR's reviews, page by page, oldest first: the latest verdicts are on the last pages.
    /// Nothing counts them to jump there by, so this reads on while pages come full.
    fn reviews(&self, pr: &PullRequest) -> Result<Vec<Value>> {
        let mut reviews = Vec::new();
        for n in 1..=REVIEW_PAGES {
            let page = http::get(&self.agent, &format!("{API}/repos/{}/pulls/{}/reviews?per_page={PAGE}&page={n}", pr.repo, pr.number), &self.auth)?;
            let more = full(&page);
            reviews.push(page);
            if !more {
                break;
            }
        }
        Ok(reviews)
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

/// Review actions.
impl GitHub {
    fn send(&self, call: Call) -> Result<Value> {
        call.send(&self.agent, &self.auth)
    }

    /// Submits a review that says `body`: `event` is `COMMENT` or `REQUEST_CHANGES`.
    pub fn review(&self, pr: &PullRequest, event: &str, body: &str) -> Result<()> {
        self.send(review_call(pr, event, body)).map(drop)
    }

    /// Answers a comment on the diff in its thread (`thread`: the thread's first comment).
    pub fn reply(&self, pr: &PullRequest, thread: u64, text: &str) -> Result<()> {
        self.send(reply_call(pr, thread, text)).map(drop)
    }

    /// GitHub has no "unapprove": your review that gave `was` is dismissed, which only those
    /// with write access to the repository may do.
    pub fn dismiss(&self, pr: &PullRequest, was: Review) -> Result<()> {
        let me = self.me()?;
        let reviews = self.reviews(pr)?;
        let review = standing_review(&reviews, &me, was).context("GitHub has no verdict of yours on it to take back")?;
        self.send(dismiss_call(pr, review)).map(drop)
    }

    pub fn close(&self, pr: &PullRequest) -> Result<()> {
        self.send(Call::patch(format!("{API}/repos/{}/pulls/{}", pr.repo, pr.number), serde_json::json!({ "state": "closed" }))).map(drop)
    }

    /// Ready for review is GraphQL only, and takes the PR's node id.
    pub fn mark_ready(&self, pr: &PullRequest) -> Result<()> {
        let v = http::get(&self.agent, &format!("{API}/repos/{}/pulls/{}", pr.repo, pr.number), &self.auth)?;
        let id = v["node_id"].as_str().context("GitHub didn't give the pull request's node id")?;
        // GraphQL answers 200 and puts what went wrong in the body.
        match self.send(ready_call(id))?["errors"][0]["message"].as_str() {
            Some(error) => anyhow::bail!("GitHub said: {error}"),
            None => Ok(()),
        }
    }
}

fn review_call(pr: &PullRequest, event: &str, body: &str) -> Call {
    Call::post(format!("{API}/repos/{}/pulls/{}/reviews", pr.repo, pr.number), serde_json::json!({ "event": event, "body": body }))
}

fn reply_call(pr: &PullRequest, thread: u64, text: &str) -> Call {
    Call::post(format!("{API}/repos/{}/pulls/{}/comments/{thread}/replies", pr.repo, pr.number), serde_json::json!({ "body": text }))
}

fn dismiss_call(pr: &PullRequest, review: u64) -> Call {
    Call::put(
        format!("{API}/repos/{}/pulls/{}/reviews/{review}/dismissals", pr.repo, pr.number),
        serde_json::json!({ "message": "Taken back by the reviewer.", "event": "DISMISS" }),
    )
}

fn ready_call(node_id: &str) -> Call {
    Call::post(
        format!("{API}/graphql"),
        serde_json::json!({
            "query": "mutation($id: ID!) { markPullRequestReadyForReview(input: { pullRequestId: $id }) { pullRequest { isDraft } } }",
            "variables": { "id": node_id },
        }),
    )
}

/// Your review that gave `was`, while it is still your verdict: a later approval, change request
/// or dismissal replaces it, a comment doesn't.
fn standing_review(reviews: &[Value], me: &str, was: Review) -> Option<u64> {
    let state = if was == Review::Approved { "APPROVED" } else { "CHANGES_REQUESTED" };
    let latest = reviews.iter().flat_map(|page| page.as_array().into_iter().flatten()).rfind(|r| {
        r["user"]["login"].as_str().is_some_and(|login| login.eq_ignore_ascii_case(me)) && matches!(r["state"].as_str(), Some("APPROVED" | "CHANGES_REQUESTED" | "DISMISSED"))
    })?;
    if latest["state"].as_str() == Some(state) { latest["id"].as_u64() } else { None }
}

/// Each reviewer's latest verdict across the pages of reviews, oldest first.
fn verdicts(reviews: &[Value]) -> Vec<Reviewer> {
    let mut verdicts: Vec<Reviewer> = Vec::new();
    for r in reviews.iter().flat_map(|page| page.as_array().into_iter().flatten()) {
        let (Some(name), Some(state)) = (r["user"]["login"].as_str(), r["state"].as_str()) else { continue };
        let avatar = r["user"]["avatar_url"].as_str().map(str::to_string);
        let review = match state {
            "APPROVED" => Review::Approved,
            "CHANGES_REQUESTED" => Review::ChangesRequested,
            // A dismissed verdict leaves none, not the one before it.
            "DISMISSED" => {
                verdicts.retain(|v| v.name != name);
                continue;
            }
            _ => continue,
        };
        let commit = r["commit_id"].as_str().map(str::to_string);
        verdicts.retain(|v| v.name != name);
        verdicts.push(Reviewer { name: name.into(), review, avatar, commit });
    }
    verdicts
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

/// Pages of issue comments, the pages of reviews that said something and comments on the diff
/// (`diff`), newest first. A review's text leads with its verdict: requesting changes usually
/// comes with the reason. Only comments on the diff have threads; a reply goes under a thread's
/// first one.
fn conversation(pages: &[Value], reviews: &[Value], diff: &Value) -> Vec<Comment> {
    let comments = pages.iter().flat_map(|page| page.as_array().into_iter().flatten()).map(|c| Comment {
        author: c["user"]["login"].as_str().unwrap_or_default().into(),
        text: c["body"].as_str().unwrap_or_default().into(),
        created: c["created_at"].as_str().unwrap_or_default().into(),
        thread: None,
        file: None,
        verdict: None,
    });
    let on_diff = diff.as_array().into_iter().flatten().map(|c| Comment {
        author: c["user"]["login"].as_str().unwrap_or_default().into(),
        text: c["body"].as_str().unwrap_or_default().into(),
        created: c["created_at"].as_str().unwrap_or_default().into(),
        thread: c["in_reply_to_id"].as_u64().or(c["id"].as_u64()),
        file: c["path"].as_str().map(str::to_string),
        verdict: None,
    });
    // A pending review is a draft only its author sees: it has no submission time.
    let said = reviews.iter().flat_map(|page| page.as_array().into_iter().flatten()).filter_map(|r| {
        let body = r["body"].as_str().map(str::trim).filter(|b| !b.is_empty())?;
        let verdict = match r["state"].as_str() {
            Some("APPROVED") => Some("Approved"),
            Some("CHANGES_REQUESTED") => Some("Requested changes"),
            _ => None,
        };
        Some(Comment {
            author: r["user"]["login"].as_str().unwrap_or_default().into(),
            text: body.into(),
            created: r["submitted_at"].as_str()?.into(),
            thread: None,
            file: None,
            verdict,
        })
    });
    let mut all: Vec<Comment> = comments.chain(said).chain(on_diff).collect();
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
        description: v["body"].as_str().unwrap_or_default().into(),
        linked_issues: Vec::new(),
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
        merge_checks: MergeChecks::NotLoaded,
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
            serde_json::json!([{ "user": { "login": "lea" }, "state": "APPROVED", "body": "", "submitted_at": "2026-11-10T13:00:00Z" }]),
            serde_json::json!([
                { "user": { "login": "kim" }, "state": "CHANGES_REQUESTED", "body": "Needs a test for DST.", "submitted_at": "2026-11-10T12:00:00Z" },
                { "user": { "login": "me" }, "state": "PENDING", "body": "half a thought" }
            ]),
        ];
        let diff = serde_json::json!([
            { "id": 12, "in_reply_to_id": 10, "user": { "login": "lea" }, "body": "Fixed.", "path": "tz.go", "created_at": "2026-11-10T14:00:00Z" },
            { "id": 10, "user": { "login": "kim" }, "body": "Off by one?", "path": "tz.go", "created_at": "2026-11-10T11:00:00Z" }
        ]);
        let said: Vec<(String, String, Option<u64>)> = conversation(&pages, &reviews, &diff).into_iter().map(|c| (c.author.clone(), c.shown(), c.thread)).collect();
        assert_eq!(
            said,
            [
                ("lea".into(), "Fixed.".into(), Some(10)),
                ("kim".into(), "Requested changes: Needs a test for DST.".into(), None),
                ("kim".into(), "Off by one?".into(), Some(10)),
                ("lea".into(), "lea here".into(), None),
                ("kim".into(), "kim here".into(), None)
            ],
            "replies on the diff go under the thread's first comment"
        );
    }

    #[test]
    fn builds_review_calls() {
        let pr = parse_item(&serde_json::json!({
            "number": 4, "title": "Bump checkout", "state": "open", "pull_request": {},
            "repository_url": "https://api.github.com/repos/sam-rivera/dotfiles", "html_url": "https://github.com/sam-rivera/dotfiles/pull/4"
        }))
        .unwrap();
        let api = "https://api.github.com/repos/sam-rivera/dotfiles/pulls/4";
        assert_eq!(review_call(&pr, "REQUEST_CHANGES", "Pin it."), Call::post(format!("{api}/reviews"), serde_json::json!({ "event": "REQUEST_CHANGES", "body": "Pin it." })));
        assert_eq!(reply_call(&pr, 10, "Done."), Call::post(format!("{api}/comments/10/replies"), serde_json::json!({ "body": "Done." })));
        assert_eq!(dismiss_call(&pr, 3000001).url, format!("{api}/reviews/3000001/dismissals"));
        assert_eq!(dismiss_call(&pr, 3000001).body["event"], "DISMISS");
        let ready = ready_call("PR_kwDOAbc");
        assert_eq!((ready.method, ready.url.as_str()), ("POST", "https://api.github.com/graphql"));
        assert!(ready.body["query"].as_str().unwrap().contains("markPullRequestReadyForReview"));
        assert_eq!(ready.body["variables"]["id"], "PR_kwDOAbc");
    }

    #[test]
    fn only_a_standing_verdict_can_be_taken_back() {
        let review = |id: u64, who: &str, state: &str| serde_json::json!({ "id": id, "user": { "login": who }, "state": state });
        let reviews = [serde_json::json!([review(1, "Me", "CHANGES_REQUESTED"), review(2, "me", "APPROVED"), review(3, "me", "COMMENTED"), review(4, "kim", "APPROVED")])];
        assert_eq!(standing_review(&reviews, "me", Review::Approved), Some(2), "a comment after it leaves the approval standing");
        assert_eq!(standing_review(&reviews, "me", Review::ChangesRequested), None, "the approval replaced it");
        let dismissed = [serde_json::json!([review(1, "me", "APPROVED"), review(2, "me", "DISMISSED")])];
        assert_eq!(standing_review(&dismissed, "me", Review::Approved), None, "a dismissal leaves no verdict");
        let paged = [serde_json::json!([review(1, "me", "APPROVED")]), serde_json::json!([review(2, "me", "CHANGES_REQUESTED")])];
        assert_eq!(standing_review(&paged, "me", Review::Approved), None, "the change request on the next page replaced it");
        assert_eq!(standing_review(&paged, "me", Review::ChangesRequested), Some(2));
    }

    #[test]
    fn the_latest_verdict_may_be_on_a_later_page() {
        let review = |who: &str, state: &str| serde_json::json!({ "user": { "login": who }, "state": state });
        let pages = [
            serde_json::json!([review("kim", "APPROVED"), review("sam", "CHANGES_REQUESTED")]),
            serde_json::json!([review("kim", "CHANGES_REQUESTED"), review("sam", "DISMISSED"), review("kim", "COMMENTED")]),
        ];
        let verdicts: Vec<(String, Review)> = verdicts(&pages).into_iter().map(|r| (r.name, r.review)).collect();
        assert_eq!(verdicts, [("kim".to_string(), Review::ChangesRequested)]);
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
