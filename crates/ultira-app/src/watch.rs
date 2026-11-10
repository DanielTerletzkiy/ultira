//! Change detection between two refreshes: what's new about your tickets and pull requests.
//! Pure data in, events out, so it is easy to test; `notify` turns events into notifications.

use std::collections::{BTreeMap, BTreeSet};

use ultira_atlassian::IssueSummary;
use ultira_forge::{BuildState, PrState, PullRequest};

/// What we remember about a PR between refreshes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrSnapshot {
    pub title: String,
    pub repo: String,
    pub number: u64,
    pub url: String,
    pub state: PrState,
    pub approvers: BTreeSet<String>,
    pub blockers: BTreeSet<String>,
    pub build: Option<BuildState>,
    pub comments: u32,
    /// Whether it showed up in "waiting for my review".
    pub review_requested: bool,
}

impl PrSnapshot {
    pub fn of(pr: &PullRequest, review_requested: bool) -> Self {
        PrSnapshot {
            title: pr.title.clone(),
            repo: pr.repo.clone(),
            number: pr.number,
            url: pr.url.clone(),
            state: pr.state,
            approvers: pr.approvers().into_iter().map(str::to_string).collect(),
            blockers: pr.changes_requested_by().into_iter().map(str::to_string).collect(),
            build: pr.build.map(|b| b.state),
            comments: pr.comments.unwrap_or(0),
            review_requested,
        }
    }
}

/// Everything watched, keyed for diffing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Snapshot {
    /// Assigned ticket key → summary.
    pub assigned: BTreeMap<String, String>,
    /// PR identity → snapshot.
    pub prs: BTreeMap<String, PrSnapshot>,
}

impl Snapshot {
    pub fn new(assigned: &[IssueSummary], mine: &[PullRequest], reviewing: &[PullRequest]) -> Self {
        let mut prs = BTreeMap::new();
        for pr in mine {
            prs.insert(pr.identity(), PrSnapshot::of(pr, false));
        }
        for pr in reviewing {
            prs.insert(pr.identity(), PrSnapshot::of(pr, true));
        }
        Snapshot { assigned: assigned.iter().map(|i| (i.key.clone(), i.summary.clone())).collect(), prs }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Assigned { key: String, summary: String },
    ReviewRequested(PrSnapshot),
    Approved { pr: PrSnapshot, by: Vec<String> },
    ChangesRequested { pr: PrSnapshot, by: Vec<String> },
    BuildFailed(PrSnapshot),
    BuildFixed(PrSnapshot),
    Merged(PrSnapshot),
    Declined(PrSnapshot),
    Comments { pr: PrSnapshot, new: u32 },
}

/// Events between the previous and the current snapshot. PRs that vanished from both lists
/// (merged or closed elsewhere) aren't reported: their final state is unknown.
pub fn diff(before: &Snapshot, after: &Snapshot) -> Vec<Event> {
    let mut events = Vec::new();
    for (key, summary) in &after.assigned {
        if !before.assigned.contains_key(key) {
            events.push(Event::Assigned { key: key.clone(), summary: summary.clone() });
        }
    }
    for (id, now) in &after.prs {
        let Some(was) = before.prs.get(id) else {
            if now.review_requested {
                events.push(Event::ReviewRequested(now.clone()));
            }
            continue;
        };
        if now.review_requested && !was.review_requested {
            events.push(Event::ReviewRequested(now.clone()));
        }
        let approved: Vec<String> = now.approvers.difference(&was.approvers).cloned().collect();
        if !approved.is_empty() {
            events.push(Event::Approved { pr: now.clone(), by: approved });
        }
        let blocked: Vec<String> = now.blockers.difference(&was.blockers).cloned().collect();
        if !blocked.is_empty() {
            events.push(Event::ChangesRequested { pr: now.clone(), by: blocked });
        }
        match (was.build, now.build) {
            (prev, Some(BuildState::Failed)) if prev != Some(BuildState::Failed) => events.push(Event::BuildFailed(now.clone())),
            (Some(BuildState::Failed), Some(BuildState::Passed)) => events.push(Event::BuildFixed(now.clone())),
            _ => {}
        }
        if now.state != was.state {
            match now.state {
                PrState::Merged => events.push(Event::Merged(now.clone())),
                PrState::Declined => events.push(Event::Declined(now.clone())),
                _ => {}
            }
        }
        if now.comments > was.comments {
            events.push(Event::Comments { pr: now.clone(), new: now.comments - was.comments });
        }
    }
    events
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pr(comments: u32) -> PrSnapshot {
        PrSnapshot {
            title: "ABC-1 thing".into(),
            repo: "ws/repo".into(),
            number: 7,
            url: "https://x/7".into(),
            state: PrState::Open,
            approvers: BTreeSet::new(),
            blockers: BTreeSet::new(),
            build: Some(BuildState::Running),
            comments,
            review_requested: false,
        }
    }

    fn snap(prs: Vec<PrSnapshot>, assigned: &[&str]) -> Snapshot {
        Snapshot {
            assigned: assigned.iter().map(|k| (k.to_string(), format!("{k} summary"))).collect(),
            prs: prs.into_iter().map(|p| (p.url.clone(), p)).collect(),
        }
    }

    #[test]
    fn nothing_changed_means_no_events() {
        let s = snap(vec![pr(1)], &["ABC-1"]);
        assert!(diff(&s, &s).is_empty());
    }

    #[test]
    fn new_assignment_and_review_request() {
        let before = snap(vec![], &["ABC-1"]);
        let mut review = pr(0);
        review.review_requested = true;
        let after = snap(vec![review], &["ABC-1", "ABC-2"]);
        let events = diff(&before, &after);
        assert!(matches!(&events[0], Event::Assigned { key, .. } if key == "ABC-2"));
        assert!(matches!(events[1], Event::ReviewRequested(_)));
        assert_eq!(events.len(), 2);
    }

    #[test]
    fn approvals_changes_builds_merges_and_comments() {
        let before = snap(vec![pr(1)], &[]);
        let mut now = pr(3);
        now.approvers.insert("Alex".into());
        now.blockers.insert("Kim".into());
        now.build = Some(BuildState::Failed);
        now.state = PrState::Merged;
        let events = diff(&before, &snap(vec![now], &[]));
        assert!(matches!(&events[0], Event::Approved { by, .. } if by == &["Alex".to_string()]));
        assert!(matches!(&events[1], Event::ChangesRequested { by, .. } if by == &["Kim".to_string()]));
        assert!(matches!(events[2], Event::BuildFailed(_)));
        assert!(matches!(events[3], Event::Merged(_)));
        assert!(matches!(events[4], Event::Comments { new: 2, .. }));
    }

    #[test]
    fn fixed_build_is_reported_once() {
        let mut failed = pr(0);
        failed.build = Some(BuildState::Failed);
        let mut passed = pr(0);
        passed.build = Some(BuildState::Passed);
        assert!(matches!(diff(&snap(vec![failed], &[]), &snap(vec![passed.clone()], &[]))[0], Event::BuildFixed(_)));
        assert!(diff(&snap(vec![passed.clone()], &[]), &snap(vec![passed], &[])).is_empty());
    }
}
