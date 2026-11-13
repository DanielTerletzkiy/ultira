//! Pull requests from Bitbucket Cloud, Bitbucket Data Center and GitHub, behind one model.
//!
//! Every client is blocking; call them from a background thread. [`Forges`] fans a query out to
//! all configured providers and keeps going when one of them fails.

mod bitbucket_cloud;
mod bitbucket_server;
pub mod changes;
pub mod dev_status;
mod github;
mod http;
mod merge_checks;
mod remote;
mod review;
pub mod timeline;

use std::sync::Arc;

pub use bitbucket_cloud::BitbucketCloud;
pub use bitbucket_server::BitbucketServer;
pub use github::GitHub;
pub use http::Rejected;
pub use merge_checks::{CheckKind, CheckStatus, MergeCheck, MergeChecks, MergeRefused};
pub use remote::{Provider, RepoRef};
pub use review::ReasonNotPosted;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PrState {
    Open,
    Draft,
    Merged,
    Declined,
}

impl PrState {
    pub fn label(self) -> &'static str {
        match self {
            PrState::Open => "OPEN",
            PrState::Draft => "DRAFT",
            PrState::Merged => "MERGED",
            PrState::Declined => "DECLINED",
        }
    }

    pub fn is_open(self) -> bool {
        matches!(self, PrState::Open | PrState::Draft)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Review {
    Pending,
    Approved,
    ChangesRequested,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reviewer {
    pub name: String,
    pub review: Review,
    pub avatar: Option<String>,
    /// The commit the verdict was given on, when the provider says (GitHub).
    pub commit: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequest {
    pub provider: Provider,
    /// `workspace/repo`, `PROJECT/repo` or `owner/repo`.
    pub repo: String,
    pub number: u64,
    pub title: String,
    /// The PR's description as written (Markdown); empty when the provider didn't send it.
    pub description: String,
    /// Tickets the provider itself links to the PR (Bitbucket Data Center's Jira integration).
    pub linked_issues: Vec<String>,
    pub state: PrState,
    pub author: String,
    pub author_avatar: Option<String>,
    pub source_branch: Option<String>,
    pub target_branch: Option<String>,
    pub url: String,
    /// ISO 8601.
    pub updated: String,
    /// Reviewers' verdicts, tasks, build and comments were fetched (not just list data), so an
    /// empty value means "none", not "unknown".
    pub details: bool,
    pub reviewers: Vec<Reviewer>,
    pub comments: Option<u32>,
    /// Open / total review tasks (Bitbucket only).
    pub tasks: Option<Tasks>,
    /// Combined CI result for the source commit.
    pub build: Option<Build>,
    /// The source branch's latest commit.
    pub head: Option<String>,
    /// The checks `build` combines, by name (empty when the provider only gives counts).
    pub checks: Vec<Check>,
    /// What the open tasks ask for (Bitbucket only).
    pub open_tasks: Vec<String>,
    /// The source branch lives in another repository (a fork), so `origin` doesn't have it.
    pub from_fork: bool,
    /// Who merged or declined it (a display name or login), where the provider's details say.
    pub closed_by: Option<String>,
    /// The provider's own merge checks (open, non-draft PRs with details).
    pub merge_checks: MergeChecks,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Tasks {
    pub open: u32,
    pub total: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildState {
    Passed,
    Failed,
    Running,
    Stopped,
}

/// One CI check on the source commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub name: String,
    pub state: BuildState,
    pub url: Option<String>,
}

/// A comment on a pull request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comment {
    pub author: String,
    pub text: String,
    /// ISO 8601.
    pub created: String,
    /// The comment a reply goes under; `None` where the provider doesn't thread comments
    /// (GitHub's conversation), so a reply quotes this one instead.
    pub thread: Option<u64>,
    /// The file a comment on the diff is about.
    pub file: Option<String>,
    /// What a review that said something decided ("Requested changes"): shown with its text,
    /// never quoted as the reviewer's words.
    pub verdict: Option<&'static str>,
}

impl Comment {
    /// The text as the preview shows it, after the review's verdict if it has one.
    pub fn shown(&self) -> String {
        match self.verdict {
            Some(verdict) => format!("{verdict}: {}", self.text),
            None => self.text.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Build {
    pub state: BuildState,
    pub passed: u32,
    pub total: u32,
}

impl Build {
    /// Folds individual check results into one: any failure fails, anything running is running.
    pub fn combine(states: impl IntoIterator<Item = BuildState>) -> Option<Build> {
        let states: Vec<BuildState> = states.into_iter().collect();
        if states.is_empty() {
            return None;
        }
        let passed = states.iter().filter(|s| **s == BuildState::Passed).count() as u32;
        let state = if states.contains(&BuildState::Failed) {
            BuildState::Failed
        } else if states.contains(&BuildState::Running) {
            BuildState::Running
        } else if states.contains(&BuildState::Stopped) {
            BuildState::Stopped
        } else {
            BuildState::Passed
        };
        Some(Build { state, passed, total: states.len() as u32 })
    }
}

impl PullRequest {
    /// Takes reviewers, tasks, build and comments from an earlier fetch of the same PR, and the
    /// branches GitHub's search doesn't name. A comment count the list itself has is the freshest
    /// there is, so it stays: a new comment doesn't always move the PR's update time.
    pub fn reuse_details(&mut self, earlier: &PullRequest) {
        self.reviewers = earlier.reviewers.clone();
        self.tasks = earlier.tasks;
        self.build = earlier.build;
        self.checks = earlier.checks.clone();
        self.open_tasks = earlier.open_tasks.clone();
        self.merge_checks = earlier.merge_checks.clone();
        self.head = self.head.take().or_else(|| earlier.head.clone());
        self.source_branch = self.source_branch.take().or_else(|| earlier.source_branch.clone());
        self.target_branch = self.target_branch.take().or_else(|| earlier.target_branch.clone());
        self.from_fork |= earlier.from_fork;
        self.comments = self.comments.or(earlier.comments);
        self.details = earlier.details;
    }

    pub fn approvers(&self) -> Vec<&str> {
        self.reviewers.iter().filter(|r| r.review == Review::Approved).map(|r| r.name.as_str()).collect()
    }

    pub fn changes_requested_by(&self) -> Vec<&str> {
        self.reviewers.iter().filter(|r| r.review == Review::ChangesRequested).map(|r| r.name.as_str()).collect()
    }

    /// Where the PR stands, as one answer. Without details (build and tasks unknown) an approved
    /// PR is never called ready: it waits for its build as far as Ultira knows. Ready means the
    /// provider's merge checks were read and every one passes; unread ones leave it at
    /// [`Standing::ChecksUnknown`].
    pub fn standing(&self) -> Standing {
        self.standing_with(true)
    }

    /// Whether Merge may try: it is ready, or only the provider's merge checks are unknown, or
    /// only checks the provider doesn't enforce fail (it would merge, as its own page would).
    pub fn mergeable(&self) -> bool {
        matches!(self.standing_with(false), Standing::Ready | Standing::ChecksUnknown)
    }

    /// `strict`: a failed merge check counts even where the provider doesn't enforce it.
    fn standing_with(&self, strict: bool) -> Standing {
        match self.state {
            PrState::Draft => return Standing::Draft,
            PrState::Merged => return Standing::Merged,
            PrState::Declined => return Standing::Declined,
            PrState::Open => {}
        }
        let build_running = self.build.is_some_and(|b| b.state == BuildState::Running);
        let failed = self.build.is_some_and(|b| b.state == BuildState::Failed);
        let tasks_open = self.tasks.is_some_and(|t| t.open > 0);
        let stopping = self.merge_checks.stopping(strict);
        // A check still running, or "needs a passing build" while one runs, waits for the build.
        let waits = |c: &&MergeCheck| c.status == CheckStatus::Pending || (c.kind == CheckKind::Builds && build_running);
        let blocks = stopping.iter().any(|c| c.kind != CheckKind::Approvals && !waits(c));
        if failed || tasks_open || blocks || self.reviewers.iter().any(|r| r.review == Review::ChangesRequested) {
            Standing::Blocked
        } else if self.approvers().is_empty() || stopping.iter().any(|c| c.kind == CheckKind::Approvals) {
            Standing::WaitingForReview
        } else if !self.details || build_running || stopping.iter().any(waits) {
            Standing::WaitingForBuild
        } else if self.merge_checks.known().is_none_or(|checks| checks.iter().any(|c| c.status == CheckStatus::Unknown)) {
            Standing::ChecksUnknown
        } else {
            Standing::Ready
        }
    }

    /// Your own verdict on the PR; `me` are your names on the providers.
    pub fn my_review(&self, me: &[String]) -> Option<&Reviewer> {
        self.reviewers.iter().find(|r| me.iter().any(|m| m.eq_ignore_ascii_case(&r.name)))
    }

    /// Where a PR you were asked to review stands for you. `reviewed`: the commit your verdict
    /// was on as Ultira recorded it, for providers that don't say.
    pub fn queue(&self, me: &[String], reviewed: Option<&str>) -> Queue {
        if self.state == PrState::Draft {
            return Queue::Draft;
        }
        let Some(mine) = self.my_review(me).filter(|r| r.review != Review::Pending) else { return Queue::NeedsYou };
        let reviewed = mine.commit.as_deref().or(reviewed);
        let moved = matches!((reviewed, self.head.as_deref()), (Some(was), Some(now)) if !same_commit(was, now));
        match mine.review {
            _ if moved => Queue::Updated,
            Review::ChangesRequested => Queue::WaitingOnAuthor,
            _ => Queue::YouApproved,
        }
    }
}

/// Where an open PR stands: what happens next, one answer per PR.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Standing {
    /// Changes requested, a failed build, open tasks or a failing merge check other than
    /// approvals.
    Blocked,
    /// Approved, nothing blocks it, its build passed (or it has none) and every one of the
    /// provider's merge checks passes.
    Ready,
    /// Like [`Standing::Ready`] as far as Ultira sees, but the provider's merge checks couldn't
    /// be read: it may still refuse the merge.
    ChecksUnknown,
    /// Approved and unblocked; the build is still running.
    WaitingForBuild,
    /// Nobody approved it yet, or not as many as its merge checks ask for.
    WaitingForReview,
    Draft,
    Merged,
    Declined,
}

/// Where a PR you were asked to review stands for you, in the order the review list shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Queue {
    /// You haven't reviewed it yet.
    NeedsYou,
    /// You reviewed it and commits came in since.
    Updated,
    /// You requested changes and the author hasn't pushed since.
    WaitingOnAuthor,
    /// You approved it and nothing changed since.
    YouApproved,
    Draft,
}

impl Queue {
    pub const ALL: [Queue; 5] = [Queue::NeedsYou, Queue::Updated, Queue::WaitingOnAuthor, Queue::YouApproved, Queue::Draft];

    /// It's your turn: what Home, the rail and Needs you count.
    pub fn needs_you(self) -> bool {
        matches!(self, Queue::NeedsYou | Queue::Updated)
    }

    /// The group's name in the review list. "Needs you" is never one: that is both of the
    /// your-turn groups ([`Queue::needs_you`]), as every count of them says.
    pub fn label(self) -> &'static str {
        match self {
            Queue::NeedsYou => "Not reviewed yet",
            Queue::Updated => "Updated since your review",
            Queue::WaitingOnAuthor => "Waiting on author",
            Queue::YouApproved => "You approved",
            Queue::Draft => "Drafts",
        }
    }
}

/// Short (Bitbucket) and full (GitHub) hashes of one commit compare equal.
fn same_commit(a: &str, b: &str) -> bool {
    !a.is_empty() && !b.is_empty() && (a.starts_with(b) || b.starts_with(a))
}

/// How a merge combines a PR's commits into its target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeStrategy {
    /// The provider's name for it, sent along with the merge: `merge`, `squash_fast_forward`, `no-ff`.
    pub id: String,
    /// What to call it: "Merge commit", "Squash".
    pub label: String,
}

impl MergeStrategy {
    pub fn new(id: &str, label: &str) -> Self {
        Self { id: id.to_string(), label: label.to_string() }
    }
}

/// Why a merge was refused: the PR's head moved after Ultira showed it.
fn head_moved() -> anyhow::Error {
    anyhow::anyhow!("it has new commits since you looked: refresh and review them first")
}

impl PullRequest {
    /// Whether the PR belongs to `issue_key` by branch, title or description, matching whole keys only.
    pub fn mentions(&self, issue_key: &str) -> bool {
        [Some(self.title.as_str()), self.source_branch.as_deref(), Some(self.description.as_str())]
            .into_iter()
            .flatten()
            .any(|text| mentions_key(text, issue_key))
    }

    /// Whether the PR is in `repo` (a branch name alone can exist in many repositories). The same
    /// name under another owner (a fork's upstream) or without one counts too, unless one of the
    /// `others` (the other local repositories) is that repository, or without an owner has that
    /// name as well.
    pub fn in_repo(&self, repo: &RepoRef, mut others: impl Iterator<Item = RepoRef>) -> bool {
        if self.provider != repo.provider || !same_repo(self.repo.rsplit('/').next().unwrap_or_default(), &repo.name) {
            return false;
        }
        if self.repo.contains('/') && same_repo(&self.repo, &repo.full_name()) {
            return true;
        }
        !others.any(|r| r.provider == self.provider && same_repo(&self.repo, &r.full_name()))
    }

    /// Stable identity across providers and lookups, for de-duplication (see [`pr_identity`]).
    pub fn identity(&self) -> String {
        pr_identity(&self.url)
    }

    /// Whether `other` is this PR seen through another source whose URL doesn't match (Jira's
    /// development panel, a renamed repository): same provider, number and title, plus either the
    /// same repository or the same source branch. PR numbers repeat across repositories (and bots
    /// reuse titles), so number and title alone never suffice.
    pub fn same_as(&self, other: &PullRequest) -> bool {
        if self.identity() == other.identity() {
            return true;
        }
        let same_branch = matches!((&self.source_branch, &other.source_branch), (Some(a), Some(b)) if a == b);
        let branches_conflict = matches!((&self.source_branch, &other.source_branch), (Some(a), Some(b)) if a != b);
        self.provider == other.provider
            && self.number == other.number
            && !self.title.trim().is_empty()
            && self.title.trim() == other.title.trim()
            && !branches_conflict
            && (same_repo(&self.repo, &other.repo) || same_branch)
    }

    /// Fills what this copy lacks from another copy of the same PR.
    fn absorb(&mut self, other: PullRequest) {
        self.source_branch = self.source_branch.take().or(other.source_branch);
        self.target_branch = self.target_branch.take().or(other.target_branch);
        self.author_avatar = self.author_avatar.take().or(other.author_avatar);
        if self.author.is_empty() {
            self.author = other.author;
        }
        if self.repo.is_empty() {
            self.repo = other.repo;
        }
        self.head = self.head.take().or(other.head);
        self.from_fork |= other.from_fork;
        if !self.details && (other.details || self.reviewers.is_empty()) {
            self.reviewers = other.reviewers;
            self.tasks = other.tasks;
            self.build = other.build;
            self.checks = other.checks;
            self.open_tasks = other.open_tasks;
            self.merge_checks = other.merge_checks;
            self.comments = other.comments.or(self.comments);
            self.details = other.details;
        }
    }
}

/// Whether two `owner/name` repository paths (any case) are the same repository: `acme/api` and
/// `other/api` are not. One without an owner (Jira's development panel can omit it) can only be
/// compared by name. Empty never matches.
pub fn same_repo(a: &str, b: &str) -> bool {
    let (a, b) = (a.trim().to_lowercase(), b.trim().to_lowercase());
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if a.contains('/') && b.contains('/') {
        return a == b;
    }
    a.rsplit('/').next() == b.rsplit('/').next()
}

/// A PR's stable identity across providers and lookups, for de-duplication: its URL without
/// scheme, `www.`, query, fragment, trailing slash or sub-page (`/diff`, `/overview`),
/// lowercased, so the same PR from different sources compares equal.
pub fn pr_identity(url: &str) -> String {
    let url = url.trim().to_lowercase();
    let url = url.split(['?', '#']).next().unwrap_or_default();
    let url = url.split_once("://").map_or(url, |(_, rest)| rest);
    let url = url.strip_prefix("www.").unwrap_or(url);
    // Cut after the number: `…/pull-requests/114/diff` → `…/pull-requests/114`. Only a marker
    // followed by digits counts (an owner or repo may itself be called `pull`).
    for marker in ["/pull-requests/", "/pullrequests/", "/pull/"] {
        for (at, _) in url.match_indices(marker) {
            let start = at + marker.len();
            let digits = url[start..].find(|c: char| !c.is_ascii_digit()).map_or(url.len(), |n| start + n);
            let ends_cleanly = url[digits..].is_empty() || url[digits..].starts_with('/');
            if digits > start && ends_cleanly {
                return url[..digits].to_string();
            }
        }
    }
    url.trim_end_matches('/').to_string()
}

/// `ABC-12` in `feature/ABC-12-x` but not in `ABC-123`.
pub fn mentions_key(text: &str, key: &str) -> bool {
    text.match_indices(key).any(|(i, _)| {
        let before = text[..i].chars().next_back();
        let after = text[i + key.len()..].chars().next();
        !before.is_some_and(|c| c.is_ascii_alphanumeric()) && !after.is_some_and(|c| c.is_ascii_digit())
    })
}

/// A pull request to open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewPullRequest {
    pub title: String,
    pub description: String,
    pub source_branch: String,
    pub target_branch: String,
    pub draft: bool,
}

/// What a lookup asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Query {
    /// Open PRs you authored.
    Mine,
    /// Open PRs where you are a reviewer.
    Reviewing,
    /// PRs (any state) for a ticket, searched in the given repositories.
    Issue(String),
    /// PRs you authored (any state) for a ticket, searched account- or workspace-wide, so merged
    /// PRs are found after their branch is gone.
    MineFor(String),
}

/// Result of a fan-out: whatever succeeded, plus one message per provider that failed.
#[derive(Debug, Default, Clone)]
pub struct Found {
    pub pull_requests: Vec<PullRequest>,
    pub errors: Vec<String>,
    /// Providers that didn't answer: their PRs are missing, not gone.
    pub failed: Vec<Provider>,
    /// Some PRs of the failed providers are from an earlier answer ([`Found::keep_failed_from`]).
    pub carried: bool,
}

impl Found {
    pub fn merge(&mut self, prs: impl IntoIterator<Item = PullRequest>) {
        for pr in prs {
            match self.pull_requests.iter_mut().find(|p| p.same_as(&pr)) {
                Some(existing) => existing.absorb(pr),
                None => self.pull_requests.push(pr),
            }
        }
    }

    /// Fills in, from an earlier answer, the PRs of providers that failed this time, so an outage
    /// or a rate limit keeps the last known list instead of showing nothing.
    pub fn keep_failed_from(&mut self, previous: &Found) {
        if self.failed.is_empty() {
            return;
        }
        let failed = self.failed.clone();
        let kept: Vec<PullRequest> = previous.pull_requests.iter().filter(|pr| failed.contains(&pr.provider)).cloned().collect();
        self.carried = !kept.is_empty();
        self.merge(kept);
        self.sort();
    }

    /// Open first, then by most recent update.
    pub fn sort(&mut self) {
        self.pull_requests.sort_by(|a, b| (!a.state.is_open()).cmp(&!b.state.is_open()).then_with(|| b.updated.cmp(&a.updated)));
    }
}

/// The configured providers.
#[derive(Default, Clone)]
pub struct Forges {
    pub bitbucket_cloud: Option<Arc<BitbucketCloud>>,
    pub bitbucket_server: Option<Arc<BitbucketServer>>,
    pub github: Option<Arc<GitHub>>,
}

impl Forges {
    pub fn is_empty(&self) -> bool {
        self.bitbucket_cloud.is_none() && self.bitbucket_server.is_none() && self.github.is_none()
    }

    /// Opens a pull request in `repo` with whichever provider hosts it.
    pub fn create(&self, repo: &RepoRef, pr: &NewPullRequest) -> anyhow::Result<PullRequest> {
        match repo.provider {
            Provider::BitbucketCloud => self.bitbucket_cloud.as_ref().map(|c| c.create(repo, pr)),
            Provider::BitbucketServer => self.bitbucket_server.as_ref().map(|c| c.create(repo, pr)),
            Provider::GitHub => self.github.as_ref().map(|c| c.create(repo, pr)),
        }
        .unwrap_or_else(|| anyhow::bail!("{} is not connected — connect it in Settings", repo.provider.label()))
    }

    /// The PR's latest comments, newest first (not part of [`Forges::enrich`]: one more request
    /// per PR, asked for when a PR is looked at).
    pub fn comments(&self, pr: &PullRequest) -> anyhow::Result<Vec<Comment>> {
        match pr.provider {
            Provider::BitbucketCloud => self.bitbucket_cloud.as_ref().map(|c| c.comments(pr)),
            Provider::BitbucketServer => self.bitbucket_server.as_ref().map(|c| c.comments(pr)),
            Provider::GitHub => self.github.as_ref().map(|c| c.comments(pr)),
        }
        .unwrap_or_else(|| anyhow::bail!("{} is not connected", pr.provider.label()))
    }

    /// Approves the PR as you.
    pub fn approve(&self, pr: &PullRequest) -> anyhow::Result<()> {
        match pr.provider {
            Provider::BitbucketCloud => self.bitbucket_cloud.as_ref().map(|c| c.approve(pr)),
            Provider::BitbucketServer => self.bitbucket_server.as_ref().map(|c| c.set_status(pr, "APPROVED")),
            Provider::GitHub => self.github.as_ref().map(|c| c.approve(pr)),
        }
        .unwrap_or_else(|| anyhow::bail!("{} is not connected", pr.provider.label()))
    }

    /// How merging the PR would combine its commits into the target: the repository's (or target
    /// branch's) default, or on GitHub the first it allows of merge commit, squash and rebase.
    pub fn merge_strategy(&self, pr: &PullRequest) -> anyhow::Result<MergeStrategy> {
        match pr.provider {
            Provider::BitbucketCloud => self.bitbucket_cloud.as_ref().map(|c| c.merge_strategy(pr)),
            Provider::BitbucketServer => self.bitbucket_server.as_ref().map(|c| c.merge_strategy(pr)),
            Provider::GitHub => self.github.as_ref().map(|c| c.merge_strategy(pr)),
        }
        .unwrap_or_else(|| anyhow::bail!("{} is not connected", pr.provider.label()))
    }

    /// Merges the PR with `strategy` (as [`Forges::merge_strategy`] named it to you), only while
    /// its head is still the commit Ultira showed: commits pushed since were never reviewed here.
    ///
    /// When the provider refuses, its merge checks are read again: the error is then a
    /// [`MergeRefused`] naming the check that fails, with the checks as they are now.
    pub fn merge(&self, pr: &PullRequest, strategy: &MergeStrategy) -> anyhow::Result<()> {
        let Some(head) = pr.head.as_deref() else { anyhow::bail!("its latest commit isn't known: refresh and try again") };
        let result = match pr.provider {
            Provider::BitbucketCloud => self.bitbucket_cloud.as_ref().map(|c| c.merge(pr, head, strategy)),
            Provider::BitbucketServer => self.bitbucket_server.as_ref().map(|c| c.merge(pr, head, strategy)),
            Provider::GitHub => self.github.as_ref().map(|c| c.merge(pr, head, strategy)),
        }
        .unwrap_or_else(|| anyhow::bail!("{} is not connected", pr.provider.label()));
        let Err(err) = result else { return Ok(()) };
        let text = format!("{err:#}");
        // A moved head, a refused login, a rate limit or an outage say all there is to say.
        if err.is::<Rejected>() || text == head_moved().to_string() || text.contains("(403)") || text.contains("(429)") || text.starts_with("HTTP 5") {
            return Err(err);
        }
        let said = merge_checks::without_code(&text);
        let checks = match self.merge_checks(pr)? {
            // Unreadable now: what the refusal itself names ("1 failed merge check: 2+ approvals").
            MergeChecks::Unknown(why) => merge_checks::named_in(&said).unwrap_or(MergeChecks::Unknown(why)),
            checks => checks,
        };
        Err(MergeRefused { provider: pr.provider, checks, said }.into())
    }

    /// The provider's merge checks for the PR as they are now (see [`MergeChecks`]); ones it
    /// won't show are [`MergeChecks::Unknown`], with why.
    pub fn merge_checks(&self, pr: &PullRequest) -> anyhow::Result<MergeChecks> {
        let read = match pr.provider {
            Provider::BitbucketCloud => self.bitbucket_cloud.as_ref().map(|c| c.merge_checks(pr)),
            Provider::BitbucketServer => self.bitbucket_server.as_ref().map(|c| c.merge_checks(pr)),
            Provider::GitHub => self.github.as_ref().map(|c| c.merge_checks(pr)),
        };
        match read {
            Some(read) => Ok(read.unwrap_or_else(|e| MergeChecks::Unknown(merge_checks::unknown_because(&e)))),
            None => anyhow::bail!("{} is not connected", pr.provider.label()),
        }
    }

    /// Fills in reviewers' verdicts, tasks and build status for up to 60 PRs, in parallel.
    /// A PR whose details can't be fetched keeps the data it already had.
    pub fn enrich(&self, found: &mut Found) {
        self.enrich_where(found, |_| true);
    }

    /// [`Forges::enrich`] for the PRs `needs` selects only.
    pub fn enrich_where(&self, found: &mut Found, needs: impl Fn(&PullRequest) -> bool) {
        let mut targets: Vec<&mut PullRequest> = found.pull_requests.iter_mut().filter(|pr| needs(pr)).take(60).collect();
        let chunk = targets.len().div_ceil(8).max(1);
        std::thread::scope(|s| {
            for part in targets.chunks_mut(chunk) {
                s.spawn(move || {
                    for pr in part.iter_mut() {
                        // Best effort: on failure the PR simply keeps its list data.
                        let result = match pr.provider {
                            Provider::BitbucketCloud => self.bitbucket_cloud.as_ref().map(|c| c.enrich(pr)),
                            Provider::BitbucketServer => self.bitbucket_server.as_ref().map(|c| c.enrich(pr)),
                            Provider::GitHub => self.github.as_ref().map(|c| c.enrich(pr)),
                        };
                        if matches!(result, Some(Ok(()))) {
                            pr.details = true;
                            // Fetched and absent means zero (Bitbucket Server omits a zero count).
                            pr.comments = pr.comments.or(Some(0));
                        }
                    }
                });
            }
        });
    }

    /// Downloads an image (avatars), authenticating against whichever provider hosts it.
    pub fn fetch_image(&self, url: &str) -> anyhow::Result<Vec<u8>> {
        let host = url.split("://").nth(1).unwrap_or_default().split(['/', ':']).next().unwrap_or_default().to_lowercase();
        let auth = if host.ends_with("bitbucket.org") {
            self.bitbucket_cloud.as_ref().map(|c| c.auth_header())
        } else if self.bitbucket_server.as_ref().is_some_and(|s| s.host() == host) {
            self.bitbucket_server.as_ref().map(|s| s.auth_header())
        } else {
            None
        };
        http::get_bytes(&http::agent(), url, auth)
    }

    /// How the providers name you (Bitbucket Cloud display name, GitHub login), best effort.
    /// Bitbucket Server has no "who am I"; its display name usually matches Jira's.
    pub fn my_names(&self) -> Vec<String> {
        let mut names = Vec::new();
        names.extend(self.bitbucket_cloud.as_ref().and_then(|c| c.me().ok()).map(|(_, name)| name));
        names.extend(self.github.as_ref().and_then(|g| g.me().ok()));
        names.retain(|n| !n.is_empty());
        names
    }

    pub fn supports(&self, provider: Provider) -> bool {
        match provider {
            Provider::BitbucketCloud => self.bitbucket_cloud.is_some(),
            Provider::BitbucketServer => self.bitbucket_server.is_some(),
            Provider::GitHub => self.github.is_some(),
        }
    }

    /// Runs `query` against every provider in parallel. `repos` are the local projects' remotes;
    /// providers without a cross-repository API search those.
    pub fn find(&self, query: &Query, repos: &[RepoRef]) -> Found {
        self.find_with(query, repos, true)
    }

    /// Like [`Forges::find`]; with `scan_cloud_repos == false`, Bitbucket Cloud's "reviewing" lookup
    /// (one request per repository) is skipped, for frequent lightweight checks.
    pub fn find_with(&self, query: &Query, repos: &[RepoRef], scan_cloud_repos: bool) -> Found {
        let repos_for = |p: Provider| repos.iter().filter(|r| r.provider == p).cloned().collect::<Vec<_>>();
        let mut found = Found::default();
        std::thread::scope(|s| {
            let mut jobs = Vec::new();
            if let Some(cloud) = self.bitbucket_cloud.as_ref().filter(|_| scan_cloud_repos || *query != Query::Reviewing) {
                let repos = repos_for(Provider::BitbucketCloud);
                jobs.push((Provider::BitbucketCloud, s.spawn(move || cloud.find(query, &repos))));
            }
            if let Some(server) = &self.bitbucket_server {
                let repos = repos_for(Provider::BitbucketServer);
                jobs.push((Provider::BitbucketServer, s.spawn(move || server.find(query, &repos))));
            }
            if let Some(github) = &self.github {
                let repos = repos_for(Provider::GitHub);
                jobs.push((Provider::GitHub, s.spawn(move || github.find(query, &repos))));
            }
            for (provider, job) in jobs {
                let name = if provider == Provider::BitbucketCloud { "Bitbucket Cloud" } else { provider.label() };
                match job.join() {
                    Ok(Ok(prs)) => found.merge(prs),
                    Ok(Err(err)) => {
                        found.errors.push(format!("{name}: {err:#}"));
                        found.failed.push(provider);
                    }
                    Err(_) => {
                        found.errors.push(format!("{name}: lookup crashed"));
                        found.failed.push(provider);
                    }
                }
            }
        });
        if let Query::Issue(key) | Query::MineFor(key) = query {
            found.pull_requests.retain(|pr| pr.mentions(key));
        }
        found.sort();
        found
    }
}

/// Runs `f` over `items` on up to 8 threads, collecting successes and the first error.
pub(crate) fn parallel<T: Sync, R: Send>(
    items: &[T],
    f: impl Fn(&T) -> anyhow::Result<Vec<R>> + Sync,
) -> anyhow::Result<Vec<R>> {
    if items.is_empty() {
        return Ok(Vec::new());
    }
    let chunk = items.len().div_ceil(8);
    let results: Vec<anyhow::Result<Vec<R>>> = std::thread::scope(|s| {
        let handles: Vec<_> = items
            .chunks(chunk)
            .map(|part| {
                let f = &f;
                s.spawn(move || {
                    let mut out = Vec::new();
                    for item in part {
                        out.extend(f(item)?);
                    }
                    Ok(out)
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap_or_else(|_| Err(anyhow::anyhow!("worker crashed")))).collect()
    });
    let mut out = Vec::new();
    let mut first_error = None;
    for result in results {
        match result {
            Ok(items) => out.extend(items),
            Err(err) => first_error = first_error.or(Some(err)),
        }
    }
    // Partial results beat none; only fail when nothing came back at all.
    match first_error {
        Some(err) if out.is_empty() => Err(err),
        _ => Ok(out),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_pr_from_two_sources_is_merged() {
        let mut found = Found::default();
        let mut search = pr("https://bitbucket.org/check24/fvk/pull-requests/114", PrState::Open, "2026-11-10");
        search.title = "FFMTF-2070 provision".into();
        search.source_branch = Some("FFMTF-2070-provision".into());
        search.target_branch = None;
        let mut panel = pr("http://www.bitbucket.org/Check24/fvk/pull-requests/114/diff?x=1", PrState::Open, "2026-11-10");
        panel.title = "FFMTF-2070 provision".into();
        panel.target_branch = None;
        let mut renamed = pr("https://bitbucket.org/check24/archive-fvk/pull-requests/114", PrState::Open, "2026-11-10");
        renamed.title = "FFMTF-2070 provision ".into();
        renamed.source_branch = None;
        renamed.target_branch = Some("main".into());
        let mut other = pr("https://bitbucket.org/check24/other/pull-requests/114", PrState::Open, "2026-11-10");
        other.title = "Something else".into();
        // GitHub search results have no branch: same number and title in another repo is another PR.
        let mut bot_a = pr("https://github.com/org/a/pull/12", PrState::Open, "2026-11-10");
        bot_a.title = "Bump lodash".into();
        bot_a.source_branch = None;
        let mut bot_b = pr("https://github.com/org/b/pull/12", PrState::Open, "2026-11-10");
        bot_b.title = "Bump lodash".into();
        bot_b.source_branch = None;
        bot_b.repo = "org/b".into();
        let mut bots = Found::default();
        bots.merge([bot_a, bot_b]);
        assert_eq!(bots.pull_requests.len(), 2);
        assert_eq!(pr("https://github.com/pull/tools/pull/7/files", PrState::Open, "").identity(), "github.com/pull/tools/pull/7");
        renamed.source_branch = Some("FFMTF-2070-provision".into());
        found.merge([search, panel, renamed, other]);
        let seen: Vec<(String, u64, String)> = found.pull_requests.iter().map(|p| (p.identity(), p.number, p.title.clone())).collect();
        assert_eq!(found.pull_requests.len(), 2, "{seen:?}");
        assert_eq!(found.pull_requests[0].target_branch.as_deref(), Some("main"), "details filled from the duplicate");
    }

    pub(crate) fn pr(url: &str, state: PrState, updated: &str) -> PullRequest {
        PullRequest {
            provider: Provider::GitHub,
            details: false,
            repo: "o/r".into(),
            // The trailing number of the URL, like real PR links.
            number: url.trim_end_matches('/').rsplit(['/', '?']).find_map(|p| p.parse().ok()).unwrap_or(1),
            title: "ABC-12 fix".into(),
            description: String::new(),
            linked_issues: Vec::new(),
            state,
            author: "me".into(),
            author_avatar: None,
            source_branch: Some("feature/ABC-12-x".into()),
            target_branch: None,
            url: url.into(),
            updated: updated.into(),
            reviewers: vec![],
            comments: None,
            tasks: None,
            build: None,
            head: None,
            checks: Vec::new(),
            open_tasks: Vec::new(),
            from_fork: false,
            closed_by: None,
            merge_checks: MergeChecks::default(),
        }
    }

    #[test]
    fn failed_provider_keeps_its_last_prs() {
        let mut gh = pr("https://github.com/o/r/pull/1", PrState::Open, "2026-11-01");
        gh.provider = Provider::GitHub;
        let mut cloud = pr("https://bitbucket.org/o/r/pull-requests/2", PrState::Open, "2026-11-02");
        cloud.provider = Provider::BitbucketCloud;
        let previous = Found { pull_requests: vec![gh.clone(), cloud.clone()], ..Default::default() };

        // GitHub answered (its PR is gone now), Bitbucket Cloud was rate limited.
        let mut now = Found { failed: vec![Provider::BitbucketCloud], errors: vec!["429".into()], ..Default::default() };
        now.keep_failed_from(&previous);
        assert!(now.carried);
        assert_eq!(now.pull_requests.iter().map(|p| p.url.as_str()).collect::<Vec<_>>(), vec![cloud.url.as_str()]);

        // Everyone answered: nothing is carried over.
        let mut fresh = Found::default();
        fresh.keep_failed_from(&previous);
        assert!(fresh.pull_requests.is_empty() && !fresh.carried);
    }

    #[test]
    fn reused_details_keep_a_fresher_comment_count() {
        let mut earlier = pr("https://x/1", PrState::Open, "2026-11-10");
        earlier.details = true;
        earlier.comments = Some(3);
        let mut now = pr("https://x/1", PrState::Open, "2026-11-10");
        now.comments = Some(5);
        now.reuse_details(&earlier);
        assert_eq!((now.comments, now.details), (Some(5), true), "the list counted two new comments");
        now.comments = None;
        now.reuse_details(&earlier);
        assert_eq!(now.comments, Some(3), "a list without a count (GitHub's search) keeps the last one");
    }

    #[test]
    fn reused_details_keep_the_branches_a_search_leaves_out() {
        let mut earlier = pr("https://x/1", PrState::Open, "2026-11-10");
        (earlier.source_branch, earlier.target_branch, earlier.from_fork) = (Some("fix".into()), Some("main".into()), true);
        let mut now = pr("https://x/1", PrState::Open, "2026-11-10");
        now.source_branch = None;
        now.reuse_details(&earlier);
        assert_eq!((now.source_branch.as_deref(), now.target_branch.as_deref(), now.from_fork), (Some("fix"), Some("main"), true));
    }

    #[test]
    fn same_repo_tells_owners_apart() {
        assert!(same_repo("VVTHV/hhv-core", "vvthv/HHV-core"));
        assert!(!same_repo("acme/api", "other/api"), "same name, another owner");
        assert!(same_repo("api", "acme/api"), "no owner: by name");
        assert!(!same_repo("acme/api", "acme/api-docs"));
        assert!(!same_repo("", "") && !same_repo("", "acme/api"));
    }

    #[test]
    fn a_pr_is_only_in_its_own_repository() {
        let repo = |url: &str| RepoRef::parse(url, None).unwrap();
        let (acme, other, fork) = (repo("git@github.com:acme/api.git"), repo("git@github.com:other/api.git"), repo("git@github.com:me/api.git"));
        let mut p = pr("https://github.com/other/api/pull/110", PrState::Open, "");
        p.repo = "other/api".into();
        assert!(p.in_repo(&other, [acme.clone()].into_iter()));
        assert!(!p.in_repo(&acme, [other.clone()].into_iter()), "same name, but the other local project is that repository");
        assert!(p.in_repo(&fork, [acme.clone()].into_iter()), "a fork, its upstream not cloned");
        assert!(!p.in_repo(&repo("git@github.com:other/web.git"), std::iter::empty()));
        p.repo = "api".into();
        assert!(p.in_repo(&acme, std::iter::empty()), "no owner, one candidate");
        assert!(!p.in_repo(&acme, [other.clone()].into_iter()), "no owner, two candidates");
        p.repo = "other/api".into();
        p.provider = Provider::BitbucketCloud;
        assert!(!p.in_repo(&other, std::iter::empty()), "another provider");
    }

    #[test]
    fn matches_whole_keys() {
        assert!(pr("u", PrState::Open, "").mentions("ABC-12"));
        assert!(!pr("u", PrState::Open, "").mentions("ABC-1"));
        assert!(mentions_key("ABC-12", "ABC-12"));
        assert!(!mentions_key("XABC-12", "ABC-12"));
    }

    #[test]
    fn merge_dedups_and_sort_puts_open_first() {
        let mut found = Found::default();
        found.merge([
            pr("https://x/1", PrState::Merged, "2026-11-09"),
            pr("https://x/2", PrState::Open, "2026-10-01"),
            pr("https://X/1/", PrState::Merged, "2026-11-09"),
        ]);
        found.sort();
        assert_eq!(found.pull_requests.len(), 2);
        assert_eq!(found.pull_requests[0].state, PrState::Open);
    }

    #[test]
    fn one_standing_per_pr() {
        let mut p = pr("https://x/1", PrState::Open, "");
        p.details = true;
        p.reviewers = vec![reviewer("Alex", Review::Approved), reviewer("Maria", Review::Pending)];
        assert_eq!(p.standing(), Standing::ChecksUnknown, "one approval, but the provider's merge checks weren't read");
        assert!(p.mergeable(), "Merge may try: the provider decides");
        p.merge_checks = MergeChecks::Known(Vec::new());
        assert_eq!(p.standing(), Standing::Ready, "one approval, nothing blocks");
        p.build = Some(Build { state: BuildState::Running, passed: 1, total: 2 });
        assert_eq!(p.standing(), Standing::WaitingForBuild);
        p.tasks = Some(Tasks { open: 1, total: 2 });
        assert_eq!(p.standing(), Standing::Blocked, "approved but a task is open");
        p.tasks = None;
        p.reviewers[1].review = Review::ChangesRequested;
        assert_eq!(p.standing(), Standing::Blocked, "approved and changes requested");
        p.reviewers.clear();
        p.build = None;
        assert_eq!(p.standing(), Standing::WaitingForReview);
        p.state = PrState::Draft;
        p.build = Some(Build { state: BuildState::Failed, passed: 0, total: 1 });
        assert_eq!(p.standing(), Standing::Draft, "a draft is a draft first");
    }

    #[test]
    fn your_review_queue() {
        let me = ["sam rivera".to_string()];
        let mut p = pr("https://x/1", PrState::Open, "");
        p.head = Some("abc123def456".into());
        p.reviewers = vec![reviewer("Sam Rivera", Review::Pending), reviewer("Alex", Review::Approved)];
        assert_eq!(p.queue(&me, None), Queue::NeedsYou);
        p.reviewers[0].review = Review::Approved;
        assert_eq!(p.queue(&me, Some("abc123def456")), Queue::YouApproved);
        assert_eq!(p.queue(&me, None), Queue::YouApproved, "no record: assume nothing moved");
        assert_eq!(p.queue(&me, Some("0000aaaa1111")), Queue::Updated, "commits since your approval");
        p.reviewers[0].review = Review::ChangesRequested;
        assert_eq!(p.queue(&me, Some("abc123def456")), Queue::WaitingOnAuthor);
        p.reviewers[0].commit = Some("abc123def4567890".into());
        assert_eq!(p.queue(&me, Some("0000aaaa1111")), Queue::WaitingOnAuthor, "the provider's commit wins, full hash vs short");
        assert!(Queue::Updated.needs_you() && !Queue::WaitingOnAuthor.needs_you());
        p.state = PrState::Draft;
        assert_eq!(p.queue(&me, None), Queue::Draft);
    }

    /// check24/thv-infrastructure #192: build passed, one approval of the two its branch asks
    /// for. Ultira called it "Ready to merge"; Bitbucket refused the merge.
    #[test]
    fn needing_a_second_approval_is_not_ready() {
        let mut p = pr("https://bitbucket.org/check24/thv-infrastructure/pull-requests/192", PrState::Open, "");
        p.provider = Provider::BitbucketCloud;
        p.details = true;
        p.reviewers = vec![reviewer("Jonas", Review::Approved), reviewer("Priya", Review::Pending), reviewer("Alex", Review::Pending)];
        p.build = Some(Build { state: BuildState::Passed, passed: 1, total: 1 });
        p.merge_checks = MergeChecks::Known(merge_checks::parse_cloud(&merge_checks::tests::pr_192()));
        assert_eq!(p.standing(), Standing::WaitingForReview, "never Ready while a check fails");
        assert!(!p.mergeable(), "Merge isn't offered: Bitbucket enforces the check");
        assert_eq!(p.merge_checks.summary(false).as_deref(), Some("Needs 2 approvals (has 1)"));
        p.reviewers[1].review = Review::Approved;
        p.merge_checks = MergeChecks::Known(merge_checks::parse_cloud(&serde_json::json!({ "values": [] })));
        assert_eq!(p.standing(), Standing::Ready, "read again after the second approval: all pass");

        // A check that isn't approvals blocks; an unknown one keeps it from Ready only.
        let check = |kind, status, blocking| MergeCheck { kind, name: "x".into(), status, blocking, problem: None, precondition: false };
        p.merge_checks = MergeChecks::Known(vec![check(CheckKind::CommitsBehind, CheckStatus::Failed, true)]);
        assert_eq!(p.standing(), Standing::Blocked);
        p.merge_checks = MergeChecks::Known(vec![check(CheckKind::Comments, CheckStatus::Failed, false)]);
        assert_eq!((p.standing(), p.mergeable()), (Standing::Blocked, true), "not enforced: not ready, but Bitbucket would merge it");
        p.merge_checks = MergeChecks::Known(vec![check(CheckKind::Builds, CheckStatus::Pending, true)]);
        assert_eq!(p.standing(), Standing::WaitingForBuild);
        p.merge_checks = MergeChecks::Known(vec![check(CheckKind::Conflicts, CheckStatus::Unknown, false)]);
        assert_eq!(p.standing(), Standing::ChecksUnknown);
        p.merge_checks = MergeChecks::Unknown("403".into());
        assert_eq!((p.standing(), p.mergeable()), (Standing::ChecksUnknown, true));
    }

    fn reviewer(name: &str, review: Review) -> Reviewer {
        Reviewer { name: name.into(), review, avatar: None, commit: None }
    }

    #[test]
    fn combines_build_states() {
        use BuildState::*;
        assert_eq!(Build::combine([]), None);
        assert_eq!(Build::combine([Passed, Passed]), Some(Build { state: Passed, passed: 2, total: 2 }));
        assert_eq!(Build::combine([Passed, Running]).unwrap().state, Running);
        assert_eq!(Build::combine([Running, Failed, Passed]).unwrap(), Build { state: Failed, passed: 1, total: 3 });
    }

    #[test]
    fn parallel_keeps_partial_results() {
        let items = [1, 2, 3];
        let out = parallel(&items, |i| if *i == 2 { anyhow::bail!("boom") } else { Ok(vec![*i]) }).unwrap();
        assert_eq!(out, vec![1, 3]);
        assert!(parallel(&[1], |_| -> anyhow::Result<Vec<i32>> { anyhow::bail!("boom") }).is_err());
    }
}
