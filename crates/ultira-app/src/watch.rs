//! Change detection between two refreshes: what's new about your tickets and pull requests.
//! Pure data in, events out, so it is easy to test; `notify` turns events into notifications.
//!
//! Only genuinely new things become events:
//! - something that *appears* (an assignment, a review request) must have been updated since the
//!   previous check — a months-old PR that shows up because a new repository got scanned, or
//!   because a lookup failed last time, isn't news;
//! - a detail change (approvals, builds, comments) only counts when both checks actually had
//!   that detail, so a lookup that failed once doesn't look like a change later;
//! - every event has a stable [`Event::key`]; the [`Ledger`] remembers keys already notified,
//!   across restarts, so nothing is ever announced twice.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use chrono::{DateTime, Duration, Utc};
use ultira_atlassian::IssueSummary;
use ultira_forge::{BuildState, PrState, PullRequest};

/// Clock skew and API lag between "updated" stamps and our check times.
const SLACK: Duration = Duration::minutes(10);
/// Ledger entries older than this are forgotten.
const LEDGER_DAYS: i64 = 120;

/// What we remember about a PR between refreshes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrSnapshot {
    pub id: String,
    pub title: String,
    pub repo: String,
    pub number: u64,
    pub url: String,
    pub state: PrState,
    pub updated: Option<DateTime<Utc>>,
    /// Whether reviewer verdicts were known (lists without them can't tell "nobody approved").
    pub reviewers_known: bool,
    pub approvers: BTreeSet<String>,
    pub blockers: BTreeSet<String>,
    pub build: Option<BuildState>,
    pub comments: Option<u32>,
    /// Whether it showed up in "waiting for my review".
    pub review_requested: bool,
}

impl PrSnapshot {
    pub fn of(pr: &PullRequest, review_requested: bool) -> Self {
        PrSnapshot {
            id: pr.identity(),
            title: pr.title.clone(),
            repo: pr.repo.clone(),
            number: pr.number,
            url: pr.url.clone(),
            state: pr.state,
            updated: parse_time(&pr.updated),
            reviewers_known: !pr.reviewers.is_empty(),
            approvers: pr.approvers().into_iter().map(str::to_string).collect(),
            blockers: pr.changes_requested_by().into_iter().map(str::to_string).collect(),
            build: pr.build.map(|b| b.state),
            comments: pr.comments,
            review_requested,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TicketSnapshot {
    pub summary: String,
    pub updated: Option<DateTime<Utc>>,
}

/// Everything watched, keyed for diffing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub taken: DateTime<Utc>,
    /// Assigned ticket key → summary and last update.
    pub assigned: BTreeMap<String, TicketSnapshot>,
    /// PR identity → snapshot.
    pub prs: BTreeMap<String, PrSnapshot>,
}

impl Snapshot {
    pub fn new(taken: DateTime<Utc>, assigned: &[IssueSummary], mine: &[PullRequest], reviewing: &[PullRequest]) -> Self {
        let mut prs = BTreeMap::new();
        for pr in mine {
            prs.insert(pr.identity(), PrSnapshot::of(pr, false));
        }
        for pr in reviewing {
            prs.insert(pr.identity(), PrSnapshot::of(pr, true));
        }
        let assigned = assigned.iter().map(|i| (i.key.clone(), TicketSnapshot { summary: i.summary.clone(), updated: parse_time(&i.updated) })).collect();
        Snapshot { taken, assigned, prs }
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

impl Event {
    /// Stable identity of what happened, for the [`Ledger`]. Repeatable events (a build failing
    /// again, more comments) include what makes this occurrence distinct.
    pub fn key(&self) -> String {
        let at = |pr: &PrSnapshot| pr.updated.map(|t| t.timestamp().to_string()).unwrap_or_default();
        match self {
            Event::Assigned { key, .. } => format!("assigned|{key}"),
            Event::ReviewRequested(pr) => format!("review|{}", pr.id),
            Event::Approved { pr, by } => format!("approved|{}|{}", pr.id, by.join(",")),
            Event::ChangesRequested { pr, by } => format!("changes|{}|{}", pr.id, by.join(",")),
            Event::BuildFailed(pr) => format!("build-failed|{}|{}", pr.id, at(pr)),
            Event::BuildFixed(pr) => format!("build-fixed|{}|{}", pr.id, at(pr)),
            Event::Merged(pr) => format!("merged|{}", pr.id),
            Event::Declined(pr) => format!("declined|{}", pr.id),
            Event::Comments { pr, .. } => format!("comments|{}|{}", pr.id, pr.comments.unwrap_or(0)),
        }
    }
}

/// Whether something stamped `updated` changed after `since` (unknown stamps count as old).
fn fresh(updated: Option<DateTime<Utc>>, since: DateTime<Utc>) -> bool {
    updated.is_some_and(|t| t >= since - SLACK)
}

/// Events between the previous and the current snapshot. PRs that vanished from both lists
/// (merged or closed elsewhere) aren't reported: their final state is unknown.
pub fn diff(before: &Snapshot, after: &Snapshot) -> Vec<Event> {
    let since = before.taken;
    let mut events = Vec::new();
    for (key, ticket) in &after.assigned {
        if !before.assigned.contains_key(key) && fresh(ticket.updated, since) {
            events.push(Event::Assigned { key: key.clone(), summary: ticket.summary.clone() });
        }
    }
    for (id, now) in &after.prs {
        let Some(was) = before.prs.get(id) else {
            if now.review_requested && fresh(now.updated, since) {
                events.push(Event::ReviewRequested(now.clone()));
            }
            continue;
        };
        if now.review_requested && !was.review_requested && fresh(now.updated, since) {
            events.push(Event::ReviewRequested(now.clone()));
        }
        if was.reviewers_known && now.reviewers_known {
            let approved: Vec<String> = now.approvers.difference(&was.approvers).cloned().collect();
            if !approved.is_empty() {
                events.push(Event::Approved { pr: now.clone(), by: approved });
            }
            let blocked: Vec<String> = now.blockers.difference(&was.blockers).cloned().collect();
            if !blocked.is_empty() {
                events.push(Event::ChangesRequested { pr: now.clone(), by: blocked });
            }
        }
        // Only transitions between two known build states; "unknown → failed" is a lookup gap.
        match (was.build, now.build) {
            (Some(prev), Some(BuildState::Failed)) if prev != BuildState::Failed => events.push(Event::BuildFailed(now.clone())),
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
        if let (Some(old), Some(new)) = (was.comments, now.comments)
            && new > old
        {
            events.push(Event::Comments { pr: now.clone(), new: new - old });
        }
    }
    events
}

/// Keys of everything already notified, persisted so restarts and flapping lists can't repeat
/// a notification.
#[derive(Debug, Default)]
pub struct Ledger {
    path: Option<PathBuf>,
    seen: BTreeMap<String, i64>,
}

impl Ledger {
    pub fn load() -> Self {
        let path = dirs::data_dir().map(|d| d.join("ultira/notified.json"));
        let seen = path
            .as_ref()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|bytes| serde_json::from_slice::<BTreeMap<String, i64>>(&bytes).ok())
            .unwrap_or_default();
        Ledger { path, seen }
    }

    /// Keeps the events not notified before and records them as notified.
    pub fn take_new(&mut self, events: Vec<Event>, now: DateTime<Utc>) -> Vec<Event> {
        let fresh: Vec<Event> = events.into_iter().filter(|e| !self.seen.contains_key(&e.key())).collect();
        if fresh.is_empty() {
            return fresh;
        }
        for event in &fresh {
            self.seen.insert(event.key(), now.timestamp());
        }
        let cutoff = (now - Duration::days(LEDGER_DAYS)).timestamp();
        self.seen.retain(|_, at| *at >= cutoff);
        self.save();
        fresh
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(bytes) = serde_json::to_vec(&self.seen) {
            let _ = std::fs::write(path, bytes);
        }
    }
}

/// Jira (`+0100`), Bitbucket (`+00:00`, microseconds) and GitHub (`Z`) timestamps.
pub fn parse_time(iso: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(iso)
        .or_else(|_| DateTime::parse_from_str(iso, "%Y-%m-%dT%H:%M:%S%.f%z"))
        .ok()
        .map(|t| t.with_timezone(&Utc))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(minutes_ago: i64) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-11-10T12:00:00Z").unwrap().with_timezone(&Utc) - Duration::minutes(minutes_ago)
    }

    fn pr(comments: u32) -> PrSnapshot {
        PrSnapshot {
            id: "https://x/7".into(),
            title: "ABC-1 thing".into(),
            repo: "ws/repo".into(),
            number: 7,
            url: "https://x/7".into(),
            state: PrState::Open,
            updated: Some(t(1)),
            reviewers_known: true,
            approvers: BTreeSet::new(),
            blockers: BTreeSet::new(),
            build: Some(BuildState::Running),
            comments: Some(comments),
            review_requested: false,
        }
    }

    fn snap(taken: DateTime<Utc>, prs: Vec<PrSnapshot>, assigned: &[(&str, i64)]) -> Snapshot {
        Snapshot {
            taken,
            assigned: assigned.iter().map(|(k, ago)| (k.to_string(), TicketSnapshot { summary: format!("{k} summary"), updated: Some(t(*ago)) })).collect(),
            prs: prs.into_iter().map(|p| (p.id.clone(), p)).collect(),
        }
    }

    #[test]
    fn nothing_changed_means_no_events() {
        let s = snap(t(3), vec![pr(1)], &[("ABC-1", 60)]);
        assert!(diff(&s, &s).is_empty());
    }

    #[test]
    fn new_assignment_and_review_request() {
        let before = snap(t(3), vec![], &[("ABC-1", 600)]);
        let mut review = pr(0);
        review.review_requested = true;
        let after = snap(t(0), vec![review], &[("ABC-1", 600), ("ABC-2", 1)]);
        let events = diff(&before, &after);
        assert!(matches!(&events[0], Event::Assigned { key, .. } if key == "ABC-2"));
        assert!(matches!(events[1], Event::ReviewRequested(_)));
        assert_eq!(events.len(), 2);
    }

    #[test]
    fn old_items_appearing_are_not_news() {
        // A months-old review request and assignment show up (new repo scanned, lookup recovered).
        let before = snap(t(3), vec![], &[]);
        let mut stale = pr(0);
        stale.review_requested = true;
        stale.updated = Some(t(60 * 24 * 90));
        let after = snap(t(0), vec![stale], &[("ABC-9", 60 * 24 * 30)]);
        assert!(diff(&before, &after).is_empty());
    }

    #[test]
    fn approvals_changes_builds_merges_and_comments() {
        let before = snap(t(3), vec![pr(1)], &[]);
        let mut now = pr(3);
        now.approvers.insert("Alex".into());
        now.blockers.insert("Kim".into());
        now.build = Some(BuildState::Failed);
        now.state = PrState::Merged;
        let events = diff(&before, &snap(t(0), vec![now], &[]));
        assert!(matches!(&events[0], Event::Approved { by, .. } if by == &["Alex".to_string()]));
        assert!(matches!(&events[1], Event::ChangesRequested { by, .. } if by == &["Kim".to_string()]));
        assert!(matches!(events[2], Event::BuildFailed(_)));
        assert!(matches!(events[3], Event::Merged(_)));
        assert!(matches!(events[4], Event::Comments { new: 2, .. }));
    }

    #[test]
    fn details_missing_last_time_are_not_changes() {
        let mut before_pr = pr(0);
        before_pr.reviewers_known = false;
        before_pr.build = None;
        before_pr.comments = None;
        let mut now = pr(5);
        now.approvers.insert("Alex".into());
        now.build = Some(BuildState::Failed);
        assert!(diff(&snap(t(3), vec![before_pr], &[]), &snap(t(0), vec![now], &[])).is_empty());
    }

    #[test]
    fn fixed_build_is_reported_once() {
        let mut failed = pr(0);
        failed.build = Some(BuildState::Failed);
        let mut passed = pr(0);
        passed.build = Some(BuildState::Passed);
        assert!(matches!(diff(&snap(t(3), vec![failed], &[]), &snap(t(0), vec![passed.clone()], &[]))[0], Event::BuildFixed(_)));
        assert!(diff(&snap(t(3), vec![passed.clone()], &[]), &snap(t(0), vec![passed], &[])).is_empty());
    }

    #[test]
    fn ledger_never_repeats() {
        let mut ledger = Ledger::default();
        let mut review = pr(0);
        review.review_requested = true;
        let event = Event::ReviewRequested(review);
        assert_eq!(ledger.take_new(vec![event.clone()], t(0)).len(), 1);
        assert!(ledger.take_new(vec![event], t(0)).is_empty());
    }

    #[test]
    fn parses_all_provider_timestamps() {
        for s in ["2026-11-09T10:00:00.000+0100", "2026-11-09T09:00:00.000000+00:00", "2026-11-09T09:00:00Z"] {
            assert_eq!(parse_time(s), Some(DateTime::parse_from_rfc3339("2026-11-09T09:00:00Z").unwrap().with_timezone(&Utc)), "{s}");
        }
    }
}
