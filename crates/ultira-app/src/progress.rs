//! How far a ticket's work has come (branch → push → pull request → merge) and what is next.
//! Home's Working-on card and the sidebar card both read it, so they never disagree.

use ultira_atlassian::StatusCategory;
use ultira_forge::{BuildState, CheckKind, PrState, PullRequest, Standing};

use crate::hub::Hub;

pub(crate) struct Progress {
    /// Local branches for the ticket, as (project, branch).
    pub branches: Vec<(usize, String)>,
    pub prs: Vec<PullRequest>,
    pub steps: [(&'static str, bool); 4],
    pub next: Option<Next>,
    /// Where the open PR stands: "draft · 0/2 approved · build failed".
    pub pr_note: Option<String>,
}

pub(crate) enum Next {
    CreateBranch,
    /// The branch has no commits of its own: nothing to push or review yet.
    Commit { project: usize, branch: String },
    /// `commits` is 0 when the branch was never pushed.
    Push { project: usize, branch: String, commits: u32 },
    CreatePr { project: usize, branch: String },
    /// Something to do on the open PR itself.
    OnPr { todo: &'static str, url: String },
    /// Merged: move the ticket on, clean up its branch and worktree, unpin it.
    WrapUp,
}

impl Next {
    /// Lower case, for "Next up: …".
    pub fn label(&self) -> String {
        match self {
            Next::CreateBranch => "create branch".into(),
            Next::Commit { .. } => "commit your work".into(),
            Next::Push { commits: 0 | 1, .. } => "push".into(),
            Next::Push { commits, .. } => format!("push {commits} commits"),
            Next::CreatePr { .. } => "create pull request".into(),
            Next::OnPr { todo, .. } => todo.to_string(),
            Next::WrapUp => "wrap up".into(),
        }
    }
}

impl Progress {
    /// The ticked steps, for the bar: the same ticks the step row shows under it. Push comes
    /// unticked while an open PR's branch here has commits to push, and the PR step stays done.
    pub fn done(&self) -> usize {
        self.steps.iter().filter(|(_, done)| *done).count()
    }
}

impl Hub {
    /// The progress of ticket `key`, from its local branches (and their upstreams) and its PRs.
    pub(crate) fn work_progress(&self, key: &str) -> Progress {
        let branches: Vec<(usize, String)> = self
            .projects
            .iter()
            .enumerate()
            .flat_map(|(i, p)| p.status.iter().flat_map(|s| s.branches.iter()).filter(|b| ultira_git::branch_mentions(b, key)).map(move |b| (i, b.clone())))
            .collect();
        let prs = self.prs_for_ticket(key).pull_requests;
        let info = |(project, branch): &(usize, String)| self.projects[*project].status.as_ref().and_then(|s| s.branch_info.get(branch)).cloned().unwrap_or_default();
        let live = |b: &(usize, String)| {
            let info = info(b);
            info.has_upstream && !info.upstream_gone
        };
        let has_pr = prs.iter().any(|p| p.state != PrState::Declined);
        let merged = prs.iter().any(|p| p.state == PrState::Merged);
        let open = prs.iter().find(|p| p.state.is_open());
        // The open PR's branch here, and the commits it has that origin lacks.
        let local = open.and_then(|pr| branches.iter().find(|(project, branch)| pr.source_branch.as_deref() == Some(branch.as_str()) && self.pr_in_project(pr, *project)));
        let ahead = local.map_or(0, |(project, branch)| self.to_push(*project, branch));
        // A pushed branch without commits of its own has nothing on origin to review, and one
        // with commits origin lacks is still to push, as "Next up" says: an open PR doesn't
        // tick Push while its branch here is ahead.
        let pushed = ahead == 0 && (has_pr || branches.iter().any(|b| live(b) && !info(b).empty && self.to_push(b.0, &b.1) == 0));
        let steps = [
            ("Branch", has_pr || !branches.is_empty()),
            ("Push", pushed),
            (if open.is_some_and(|p| p.state == PrState::Draft) { "Draft PR" } else { "PR" }, has_pr),
            ("Merge", merged),
        ];

        let (next, pr_note) = match open {
            Some(pr) => {
                let mut note = pr_note(pr);
                if ahead > 0 {
                    note.push(format!("{ahead} to push"));
                }
                let next = match (pr_todo(pr), local) {
                    // Merging now would leave the local commits out.
                    ("merge", Some((project, branch))) if ahead > 0 => Next::Push { project: *project, branch: branch.clone(), commits: ahead },
                    (todo, _) => Next::OnPr { todo, url: pr.url.clone() },
                };
                (Some(next), Some(note.join(" · ")))
            }
            // Until the ticket is done and its branches are gone.
            None if merged => {
                let done = self.context.as_ref().is_some_and(|c| c.key == key && c.status.category == StatusCategory::Done);
                ((!done || !branches.is_empty()).then_some(Next::WrapUp), None)
            }
            None => {
                let next = match branches.first() {
                    None => Next::CreateBranch,
                    Some(first) if info(first).empty => Next::Commit { project: first.0, branch: first.1.clone() },
                    Some((project, branch)) => {
                        let commits = self.to_push(*project, branch);
                        if !live(&(*project, branch.clone())) || commits > 0 {
                            Next::Push { project: *project, branch: branch.clone(), commits }
                        } else {
                            Next::CreatePr { project: *project, branch: branch.clone() }
                        }
                    }
                };
                (Some(next), None)
            }
        };
        Progress { branches, prs, steps, next, pr_note }
    }
}

/// What an open PR needs before it can be merged, from [`PullRequest::standing`] like its badge,
/// Needs you and Merge, so "Next up" never says otherwise. Blocked: its first blocker.
fn pr_todo(pr: &PullRequest) -> &'static str {
    let failed = pr.build.is_some_and(|b| b.state == BuildState::Failed);
    match pr.standing() {
        // Worth fixing before anyone is asked to look.
        Standing::Draft if failed => "fix build",
        Standing::Draft => "mark ready for review",
        Standing::Blocked if !pr.changes_requested_by().is_empty() => "address review",
        Standing::Blocked if failed => "fix build",
        Standing::Blocked if pr.tasks.is_some_and(|t| t.open > 0) => "resolve tasks",
        Standing::Blocked => match crate::pulls::check_blockers(pr).first().map(|c| c.kind) {
            Some(CheckKind::CommitsBehind) => "update branch",
            Some(CheckKind::Conflicts) => "resolve conflicts",
            Some(CheckKind::Comments) => "resolve comments",
            Some(CheckKind::Tasks) => "resolve tasks",
            _ => "fix merge checks",
        },
        Standing::WaitingForReview => "get reviews",
        Standing::WaitingForBuild => "wait for build",
        // Bitbucket decides, and says why if it refuses.
        Standing::Ready | Standing::ChecksUnknown => "merge",
        Standing::Merged | Standing::Declined => "nothing",
    }
}

/// The open PR's state in short words.
fn pr_note(pr: &PullRequest) -> Vec<String> {
    let mut note = Vec::new();
    if pr.state == PrState::Draft {
        note.push("draft".to_string());
    }
    if !pr.reviewers.is_empty() {
        note.push(format!("{}/{} approved", pr.approvers().len(), pr.reviewers.len()));
    }
    if !pr.changes_requested_by().is_empty() {
        note.push("changes requested".into());
    }
    if let Some(t) = pr.tasks.filter(|t| t.open > 0) {
        note.push(format!("{} task{} open", t.open, if t.open == 1 { "" } else { "s" }));
    }
    note.extend(pr.build.and_then(|b| match b.state {
        BuildState::Failed => Some("build failed".to_string()),
        BuildState::Running => Some("build running".into()),
        BuildState::Passed | BuildState::Stopped => None,
    }));
    note
}

#[cfg(test)]
mod tests {
    use super::*;
    use ultira_forge::{Build, Provider, Review, Reviewer, Tasks};

    fn pr(state: PrState) -> PullRequest {
        PullRequest {
            provider: Provider::BitbucketCloud,
            repo: "acme/payments-api".into(),
            number: 217,
            title: "PAY-311 Retry webhooks".into(),
            description: String::new(),
            linked_issues: Vec::new(),
            state,
            author: "Sam Rivera".into(),
            author_avatar: None,
            source_branch: Some("feature/PAY-311-retry-webhooks".into()),
            target_branch: Some("main".into()),
            url: "https://bitbucket.org/acme/payments-api/pull-requests/217".into(),
            updated: String::new(),
            details: true,
            reviewers: vec![Reviewer { name: "Priya Natarajan".into(), review: Review::Pending, avatar: None, commit: None }],
            comments: None,
            tasks: None,
            build: None,
            head: None,
            checks: Vec::new(),
            open_tasks: Vec::new(),
            from_fork: false,
            closed_by: None,
            merge_checks: Default::default(),
        }
    }

    #[test]
    fn the_bar_counts_the_ticks_the_steps_show() {
        let progress = |steps| Progress { branches: Vec::new(), prs: Vec::new(), steps, next: None, pr_note: None };
        // An open PR whose branch here has a commit to push: Push open, PR still done.
        assert_eq!(progress([("Branch", true), ("Push", false), ("PR", true), ("Merge", false)]).done(), 2);
        assert_eq!(progress([("Branch", true), ("Push", true), ("PR", true), ("Merge", false)]).done(), 3);
    }

    #[test]
    fn a_failing_build_comes_before_the_draft() {
        let mut draft = pr(PrState::Draft);
        assert_eq!(pr_todo(&draft), "mark ready for review");
        draft.build = Some(Build { state: BuildState::Failed, passed: 1, total: 2 });
        assert_eq!(pr_todo(&draft), "fix build");
        assert_eq!(pr_note(&draft).join(" · "), "draft · 0/1 approved · build failed");
    }

    #[test]
    fn next_up_agrees_with_where_the_pr_stands() {
        let mut open = pr(PrState::Open);
        open.tasks = Some(Tasks { open: 1, total: 1 });
        assert_eq!((open.standing(), pr_todo(&open)), (Standing::Blocked, "resolve tasks"), "blocked before anyone reviews");
        let mut draft = pr(PrState::Draft);
        draft.reviewers[0].review = Review::ChangesRequested;
        assert_eq!(pr_todo(&draft), "mark ready for review", "the badge says Draft");
        let mut unknown = pr(PrState::Open);
        unknown.reviewers[0].review = Review::Approved;
        unknown.details = false;
        assert_eq!((unknown.standing(), pr_todo(&unknown)), (Standing::WaitingForBuild, "wait for build"), "Merge would refuse it");
    }

    #[test]
    fn an_approved_pr_with_everything_done_is_ready_to_merge() {
        let mut open = pr(PrState::Open);
        assert_eq!(pr_todo(&open), "get reviews");
        open.reviewers[0].review = Review::Approved;
        open.tasks = Some(Tasks { open: 1, total: 2 });
        assert_eq!(pr_todo(&open), "resolve tasks");
        open.tasks = Some(Tasks { open: 0, total: 2 });
        assert_eq!(pr_todo(&open), "merge");
        open.reviewers[0].review = Review::ChangesRequested;
        assert_eq!(pr_todo(&open), "address review");
    }
}
