//! Bitbucket Cloud REST 2.0 with an Atlassian API token (scopes: read:pullrequest, read:repository,
//! read:user). App passwords stopped working in June 2026.

use std::sync::OnceLock;

use anyhow::{Context, Result};
use serde_json::Value;

use crate::http::{self, Call, encode};
use crate::merge_checks::{self, MergeChecks};
use crate::{Build, BuildState, Check, Comment, MergeStrategy, NewPullRequest, PrState, Provider, PullRequest, Query, ReasonNotPosted, RepoRef, Review, Reviewer, Tasks, parallel};

pub(crate) const API: &str = "https://api.bitbucket.org/2.0";
const FIELDS: &str = "next,values.id,values.title,values.state,values.draft,values.author.display_name,values.author.links.avatar.href,\
values.source.branch.name,values.source.commit.hash,values.source.repository.full_name,values.destination.branch.name,values.destination.repository.full_name,\
values.links.html.href,values.updated_on,values.comment_count,values.participants.role,\
values.participants.approved,values.participants.state,values.participants.user.display_name,\
values.participants.user.links.avatar.href,values.description";

/// The same fields for a single pull request (no `values.` prefix).
const DETAIL_FIELDS: &str = "id,title,description,state,draft,author.display_name,author.links.avatar.href,source.branch.name,source.commit.hash,source.repository.full_name,destination.branch.name,\
destination.repository.full_name,links.html.href,updated_on,comment_count,participants.role,participants.approved,\
participants.state,participants.user.display_name,participants.user.links.avatar.href,closed_by.display_name";

pub struct BitbucketCloud {
    auth: String,
    agent: ureq::Agent,
    me: OnceLock<(String, String)>,
}

impl BitbucketCloud {
    /// `login` is the Atlassian account email (or Bitbucket username for older accounts).
    pub fn new(login: &str, token: &str) -> Self {
        BitbucketCloud { auth: http::basic(login, token), agent: http::agent(), me: OnceLock::new() }
    }

    pub(crate) fn auth_header(&self) -> &str {
        &self.auth
    }

    fn get(&self, url: &str) -> Result<Value> {
        http::get(&self.agent, url, &self.auth)
    }

    /// `(uuid, display name)` of the token's account.
    pub fn me(&self) -> Result<(String, String)> {
        if let Some(me) = self.me.get() {
            return Ok(me.clone());
        }
        let user = self.get(&format!("{API}/user"))?;
        let me = (
            user["uuid"].as_str().context("no uuid in /user")?.to_string(),
            user["display_name"].as_str().unwrap_or_default().to_string(),
        );
        Ok(self.me.get_or_init(|| me).clone())
    }

    pub fn find(&self, query: &Query, repos: &[RepoRef]) -> Result<Vec<PullRequest>> {
        let (uuid, _) = self.me()?;
        match query {
            // The account-wide /pullrequests/{user} endpoint is gone (404); ask each workspace instead.
            Query::Mine => parallel(&workspaces(repos), |ws| {
                let url = format!("{API}/workspaces/{ws}/pullrequests/{}?state=OPEN&pagelen=50&fields={FIELDS}", encode(&uuid));
                self.all_pages(url, 10)
            }),
            // Newest first; a ticket's PRs are recent, so a couple of pages is plenty.
            Query::MineFor(_) => parallel(&workspaces(repos), |ws| {
                let url = format!(
                    "{API}/workspaces/{ws}/pullrequests/{}?state=OPEN&state=MERGED&state=DECLINED&sort=-updated_on&pagelen=50&fields={FIELDS}",
                    encode(&uuid)
                );
                self.all_pages(url, 2)
            }),
            Query::Reviewing => {
                let prs = parallel(repos, |repo| {
                    let q = format!("state=\"OPEN\" AND reviewers.uuid=\"{uuid}\"");
                    self.repo_prs(repo, &q, "&state=OPEN")
                })?;
                // Don't trust the filter alone: your own PRs must never ask you for a review.
                Ok(reviewing_only(prs, &self.me()?.1))
            }
            Query::Issue(key) => parallel(repos, |repo| {
                let q = format!("source.branch.name ~ \"{key}\" OR title ~ \"{key}\" OR description ~ \"{key}\"");
                self.repo_prs(repo, &q, "&state=OPEN&state=MERGED&state=DECLINED")
            }),
        }
    }

    pub fn create(&self, repo: &RepoRef, pr: &NewPullRequest) -> Result<PullRequest> {
        let body = serde_json::json!({
            "title": pr.title,
            "description": pr.description,
            "draft": pr.draft,
            "source": { "branch": { "name": pr.source_branch } },
            "destination": { "branch": { "name": pr.target_branch } },
            "close_source_branch": true,
            "reviewers": self.default_reviewers(repo),
        });
        let url = format!("{API}/repositories/{}/{}/pullrequests", repo.owner, repo.name);
        parse_pr(&http::post(&self.agent, &url, &self.auth, &body)?).context("unexpected response to create pull request")
    }

    /// The repository's default reviewers, as `create` sends them: the API doesn't add them on
    /// its own like the web UI does. None when they can't be read, so the PR still opens.
    fn default_reviewers(&self, repo: &RepoRef) -> Value {
        let url = format!("{API}/repositories/{}/{}/effective-default-reviewers?pagelen=100&fields=values.user.uuid", repo.owner, repo.name);
        let me = self.me().map(|(uuid, _)| uuid).unwrap_or_default();
        self.get(&url).map(|v| reviewer_uuids(&v, &me)).unwrap_or_default().into()
    }

    /// Adds reviewers' verdicts, open tasks and build status to `pr`, and brings its state up to date.
    pub fn enrich(&self, pr: &mut PullRequest) -> Result<()> {
        let base = pr_api(pr);
        if let Some(full) = parse_pr(&self.get(&format!("{base}?fields={DETAIL_FIELDS}"))?) {
            pr.state = full.state;
            if !full.description.is_empty() {
                pr.description = full.description;
            }
            if !full.updated.is_empty() {
                pr.updated = full.updated;
            }
            pr.reviewers = full.reviewers;
            pr.comments = full.comments.or(pr.comments);
            pr.source_branch = full.source_branch.or(pr.source_branch.take());
            pr.target_branch = full.target_branch.or(pr.target_branch.take());
            pr.head = full.head.or(pr.head.take());
            pr.from_fork = full.from_fork;
            pr.closed_by = full.closed_by;
        }
        let tasks = self.get(&format!("{base}/tasks?pagelen=100&fields=values.state,values.content.raw"))?;
        let tasks: Vec<&Value> = tasks["values"].as_array().into_iter().flatten().collect();
        if !tasks.is_empty() {
            let open: Vec<String> = tasks.iter().filter(|t| t["state"].as_str() == Some("UNRESOLVED")).map(|t| t["content"]["raw"].as_str().unwrap_or_default().to_string()).collect();
            pr.tasks = Some(Tasks { open: open.len() as u32, total: tasks.len() as u32 });
            pr.open_tasks = open;
        }
        let statuses = self.get(&format!("{base}/statuses?pagelen=50&fields=values.state,values.name,values.key,values.url"))?;
        pr.checks = statuses["values"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| {
                let state = match s["state"].as_str()? {
                    "SUCCESSFUL" => BuildState::Passed,
                    "FAILED" => BuildState::Failed,
                    "INPROGRESS" => BuildState::Running,
                    _ => BuildState::Stopped,
                };
                let name = s["name"].as_str().or(s["key"].as_str()).unwrap_or("build").to_string();
                Some(Check { name, state, url: s["url"].as_str().map(str::to_string) })
            })
            .collect();
        pr.build = Build::combine(pr.checks.iter().map(|c| c.state));
        // Best effort: unread checks only keep it from reading "Ready to merge".
        pr.merge_checks = match pr.state {
            PrState::Open => self.merge_checks(pr).unwrap_or_else(|e| MergeChecks::Unknown(merge_checks::unknown_because(&e))),
            _ => MergeChecks::NotLoaded,
        };
        Ok(())
    }

    /// What the merge endpoint checks before merging, as Bitbucket evaluates it now.
    pub fn merge_checks(&self, pr: &PullRequest) -> Result<MergeChecks> {
        Ok(MergeChecks::Known(merge_checks::parse_cloud(&self.get(&format!("{}/mergeability/checks", pr_api(pr)))?)))
    }

    /// The latest comments, newest first; deleted ones are left out.
    pub fn comments(&self, pr: &PullRequest) -> Result<Vec<Comment>> {
        let page = self.get(&format!(
            "{}/comments?pagelen=20&sort=-created_on&fields=values.id,values.user.display_name,values.content.raw,values.created_on,values.deleted,values.inline.path",
            pr_api(pr)
        ))?;
        Ok(page["values"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|c| !c["deleted"].as_bool().unwrap_or(false))
            .map(|c| Comment {
                author: c["user"]["display_name"].as_str().unwrap_or_default().into(),
                text: c["content"]["raw"].as_str().unwrap_or_default().into(),
                created: c["created_on"].as_str().unwrap_or_default().into(),
                thread: c["id"].as_u64(),
                file: c["inline"]["path"].as_str().map(str::to_string),
                verdict: None,
            })
            .collect())
    }

    pub fn approve(&self, pr: &PullRequest) -> Result<()> {
        self.send(verdict_call(pr, Review::Approved, true)).map(drop)
    }

    /// The target branch's default, which its branching model or the repository sets.
    pub fn merge_strategy(&self, pr: &PullRequest) -> Result<MergeStrategy> {
        let now = self.get(&format!("{}?fields=destination.branch.default_merge_strategy", pr_api(pr)))?;
        Ok(cloud_strategy(now["destination"]["branch"]["default_merge_strategy"].as_str()))
    }

    /// Merges only while the head is still `head`; the API itself takes no expected commit.
    pub fn merge(&self, pr: &PullRequest, head: &str, strategy: &MergeStrategy) -> Result<()> {
        let now = self.get(&format!("{}?fields=source.commit.hash", pr_api(pr)))?;
        if !crate::same_commit(now["source"]["commit"]["hash"].as_str().unwrap_or_default(), head) {
            return Err(crate::head_moved());
        }
        let body = if strategy.id.is_empty() { serde_json::json!({}) } else { serde_json::json!({ "merge_strategy": strategy.id }) };
        http::post(&self.agent, &format!("{}/merge", pr_api(pr)), &self.auth, &body).map(|_| ())
    }

    /// Follows `next` links (capped) so long lists aren't cut at one page.
    fn all_pages(&self, mut url: String, max_pages: usize) -> Result<Vec<PullRequest>> {
        let mut prs = Vec::new();
        for _ in 0..max_pages {
            let page = self.get(&url)?;
            prs.extend(parse_page(&page));
            match page["next"].as_str() {
                Some(next) => url = next.to_string(),
                None => break,
            }
        }
        Ok(prs)
    }

    fn repo_prs(&self, repo: &RepoRef, q: &str, states: &str) -> Result<Vec<PullRequest>> {
        let url = format!(
            "{API}/repositories/{}/{}/pullrequests?q={}{states}&pagelen=25&fields={FIELDS}",
            repo.owner,
            repo.name,
            encode(q)
        );
        match self.get(&url) {
            Ok(page) => Ok(parse_page(&page)),
            // Repos the token can't see are skipped, not fatal.
            Err(err) if err.to_string().contains("(404)") || err.to_string().contains("(403)") => Ok(Vec::new()),
            Err(err) => Err(err),
        }
    }
}

/// Bitbucket's names for its strategies; an unknown one is left to Bitbucket.
fn cloud_strategy(id: Option<&str>) -> MergeStrategy {
    let label = match id.unwrap_or_default() {
        "merge_commit" => "Merge commit",
        "squash" => "Squash",
        "fast_forward" => "Fast-forward",
        "squash_fast_forward" => "Squash, fast-forward only",
        "rebase_fast_forward" => "Rebase, fast-forward",
        "rebase_merge" => "Rebase, merge",
        _ => return MergeStrategy::new("", "Bitbucket's default for the target branch"),
    };
    MergeStrategy::new(id.unwrap_or_default(), label)
}

/// Review actions.
impl BitbucketCloud {
    fn send(&self, call: Call) -> Result<Value> {
        call.send(&self.agent, &self.auth)
    }

    /// Takes back your approval or change request (`was`).
    pub fn withdraw(&self, pr: &PullRequest, was: Review) -> Result<()> {
        self.send(verdict_call(pr, was, false)).map(drop)
    }

    /// Requests changes, then says why in a comment.
    pub fn request_changes(&self, pr: &PullRequest, why: &str) -> Result<()> {
        self.send(verdict_call(pr, Review::ChangesRequested, true))?;
        self.comment(pr, why, None).map_err(|err| ReasonNotPosted(format!("{err:#}")).into())
    }

    /// Comments on the PR, or under the comment `parent`.
    pub fn comment(&self, pr: &PullRequest, text: &str, parent: Option<u64>) -> Result<()> {
        self.send(comment_call(pr, text, parent)).map(drop)
    }

    pub fn decline(&self, pr: &PullRequest) -> Result<()> {
        self.send(Call::post(format!("{}/decline", pr_api(pr)), serde_json::json!({}))).map(drop)
    }

    /// Clears the draft flag. An update may reset what it leaves out, so the title, description,
    /// reviewers and close-branch setting go along as they are now.
    pub fn mark_ready(&self, pr: &PullRequest) -> Result<()> {
        let now = self.get(&format!("{}?fields=title,description,close_source_branch,reviewers.uuid", pr_api(pr)))?;
        if self.send(ready_call(pr, &now))?["draft"].as_bool() == Some(true) {
            anyhow::bail!("Bitbucket kept it a draft: mark it ready on Bitbucket");
        }
        Ok(())
    }
}

/// Gives (`give`) or takes back your approval or change request.
fn verdict_call(pr: &PullRequest, verdict: Review, give: bool) -> Call {
    let url = format!("{}/{}", pr_api(pr), if verdict == Review::Approved { "approve" } else { "request-changes" });
    if give { Call::post(url, serde_json::json!({})) } else { Call::delete(url) }
}

fn comment_call(pr: &PullRequest, text: &str, parent: Option<u64>) -> Call {
    let mut body = serde_json::json!({ "content": { "raw": text } });
    if let Some(id) = parent {
        body["parent"] = serde_json::json!({ "id": id });
    }
    Call::post(format!("{}/comments", pr_api(pr)), body)
}

/// The update that takes the PR out of draft, from its fields as they are `now`.
fn ready_call(pr: &PullRequest, now: &Value) -> Call {
    let mut body = serde_json::json!({ "draft": false });
    for field in ["title", "description", "close_source_branch"] {
        if !now[field].is_null() {
            body[field] = now[field].clone();
        }
    }
    if let Some(reviewers) = now["reviewers"].as_array() {
        body["reviewers"] = reviewers.iter().filter_map(|r| Some(serde_json::json!({ "uuid": r["uuid"].as_str()? }))).collect();
    }
    Call::put(pr_api(pr), body)
}

/// `{"uuid": …}` for each default reviewer but `me`: Bitbucket refuses the author as a reviewer.
fn reviewer_uuids(page: &Value, me: &str) -> Vec<Value> {
    let uuids = page["values"].as_array().into_iter().flatten().filter_map(|r| r["user"]["uuid"].as_str());
    uuids.filter(|u| *u != me).map(|u| serde_json::json!({ "uuid": u })).collect()
}

fn pr_api(pr: &PullRequest) -> String {
    format!("{API}/repositories/{}/pullrequests/{}", pr.repo, pr.number)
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
    Some(PullRequest {
        provider: Provider::BitbucketCloud,
        details: false,
        repo: v["destination"]["repository"]["full_name"].as_str().unwrap_or_default().into(),
        number: v["id"].as_u64()?,
        title: v["title"].as_str().unwrap_or_default().into(),
        description: v["description"].as_str().unwrap_or_default().into(),
        linked_issues: Vec::new(),
        state,
        author: v["author"]["display_name"].as_str().unwrap_or_default().into(),
        author_avatar: v["author"]["links"]["avatar"]["href"].as_str().map(str::to_string),
        source_branch: v["source"]["branch"]["name"].as_str().map(str::to_string),
        target_branch: v["destination"]["branch"]["name"].as_str().map(str::to_string),
        url: v["links"]["html"]["href"].as_str()?.into(),
        updated: v["updated_on"].as_str().unwrap_or_default().into(),
        reviewers: v["participants"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|p| p["role"].as_str() == Some("REVIEWER"))
            .map(|p| Reviewer {
                name: p["user"]["display_name"].as_str().unwrap_or_default().into(),
                avatar: p["user"]["links"]["avatar"]["href"].as_str().map(str::to_string),
                review: match (p["approved"].as_bool(), p["state"].as_str()) {
                    (Some(true), _) | (_, Some("approved")) => Review::Approved,
                    (_, Some("changes_requested")) => Review::ChangesRequested,
                    _ => Review::Pending,
                },
                commit: None,
            })
            .collect(),
        comments: v["comment_count"].as_u64().map(|c| c as u32),
        tasks: None,
        build: None,
        head: v["source"]["commit"]["hash"].as_str().map(str::to_string),
        checks: Vec::new(),
        open_tasks: Vec::new(),
        merge_checks: MergeChecks::NotLoaded,
        from_fork: v["source"]["repository"]["full_name"].as_str().is_some_and(|source| Some(source) != v["destination"]["repository"]["full_name"].as_str()),
        closed_by: v["closed_by"]["display_name"].as_str().map(str::to_string),
    })
}


/// PRs where `me` (display name) is a reviewer and not the author.
fn reviewing_only(prs: Vec<PullRequest>, me: &str) -> Vec<PullRequest> {
    if me.is_empty() {
        return prs;
    }
    prs.into_iter().filter(|pr| pr.author != me && pr.reviewers.iter().any(|r| r.name == me)).collect()
}

/// Distinct workspaces of `repos`.
fn workspaces(repos: &[RepoRef]) -> Vec<String> {
    let mut workspaces: Vec<String> = repos.iter().map(|r| r.owner.clone()).collect();
    workspaces.sort();
    workspaces.dedup();
    workspaces
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_reviewers_leave_out_the_author() {
        let page = serde_json::json!({ "values": [{ "user": { "uuid": "{me}" } }, { "user": { "uuid": "{kim}" } }, { "user": {} }] });
        assert_eq!(reviewer_uuids(&page, "{me}"), [serde_json::json!({ "uuid": "{kim}" })]);
    }

    #[test]
    fn parses_pull_request_page() {
        let page = serde_json::json!({ "values": [{
            "id": 100, "title": "FFMTF-2070 restrict iptables", "state": "OPEN", "draft": false,
            "author": { "display_name": "Daniel Terletzkiy" },
            "source": { "branch": { "name": "FFMTF-2070-go-live" }, "commit": { "hash": "4f1c2a9b7e3d" } },
            "destination": { "branch": { "name": "main" }, "repository": { "full_name": "check24/fvk-infrastructure" } },
            "links": { "html": { "href": "https://bitbucket.org/check24/fvk-infrastructure/pull-requests/100" } },
            "updated_on": "2026-11-09T10:00:00.000000+00:00", "comment_count": 3,
            "participants": [
                { "role": "REVIEWER", "approved": true, "state": "approved", "user": { "display_name": "Alex" } },
                { "role": "REVIEWER", "approved": false, "state": "changes_requested", "user": { "display_name": "Sam" } },
                { "role": "PARTICIPANT", "approved": false, "state": null, "user": { "display_name": "Bot" } }
            ]
        }, { "id": 7, "title": "x", "state": "SUPERSEDED", "links": { "html": { "href": "u" } } }]});
        let prs = parse_page(&page);
        assert_eq!(prs.len(), 2);
        let pr = &prs[0];
        assert_eq!((pr.number, pr.state, pr.repo.as_str()), (100, PrState::Open, "check24/fvk-infrastructure"));
        assert_eq!(pr.source_branch.as_deref(), Some("FFMTF-2070-go-live"));
        assert_eq!(pr.head.as_deref(), Some("4f1c2a9b7e3d"));
        assert_eq!(pr.reviewers.iter().map(|r| r.review).collect::<Vec<_>>(), [Review::Approved, Review::ChangesRequested]);
        assert!(pr.mentions("FFMTF-2070"));
        assert_eq!(prs[1].state, PrState::Declined);
        // Daniel wrote #100: never "waiting for Daniel's review"; Alex is a reviewer on it.
        assert!(reviewing_only(prs.clone(), "Daniel Terletzkiy").is_empty());
        assert_eq!(reviewing_only(prs, "Alex").len(), 1);
    }

    #[test]
    fn builds_review_calls() {
        let page = serde_json::json!({ "values": [{
            "id": 87, "title": "SHOP-142 Coupon codes", "state": "OPEN",
            "destination": { "repository": { "full_name": "acme/web-shop" } },
            "links": { "html": { "href": "https://bitbucket.org/acme/web-shop/pull-requests/87" } }
        }]});
        let pr = &parse_page(&page)[0];
        let api = "https://api.bitbucket.org/2.0/repositories/acme/web-shop/pullrequests/87";
        assert_eq!(verdict_call(pr, Review::Approved, true), Call::post(format!("{api}/approve"), serde_json::json!({})));
        assert_eq!(verdict_call(pr, Review::Approved, false), Call::delete(format!("{api}/approve")));
        assert_eq!(verdict_call(pr, Review::ChangesRequested, true).url, format!("{api}/request-changes"));
        assert_eq!(verdict_call(pr, Review::ChangesRequested, false), Call::delete(format!("{api}/request-changes")));
        assert_eq!(comment_call(pr, "Why?", None).body, serde_json::json!({ "content": { "raw": "Why?" } }));
        assert_eq!(comment_call(pr, "Done.", Some(87003)), Call::post(format!("{api}/comments"), serde_json::json!({ "content": { "raw": "Done." }, "parent": { "id": 87003 } })));
        let now = serde_json::json!({ "title": "SHOP-142 Coupon codes", "description": "", "close_source_branch": true, "reviewers": [{ "uuid": "{a1}" }, { "uuid": "{b2}" }] });
        assert_eq!(
            ready_call(pr, &now),
            Call::put(api.to_string(), serde_json::json!({ "draft": false, "title": "SHOP-142 Coupon codes", "description": "", "close_source_branch": true, "reviewers": [{ "uuid": "{a1}" }, { "uuid": "{b2}" }] }))
        );
        assert_eq!(ready_call(pr, &serde_json::json!({ "title": "x" })).body, serde_json::json!({ "draft": false, "title": "x" }), "what wasn't read isn't sent");
    }
}
