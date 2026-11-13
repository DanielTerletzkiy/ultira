//! Change detection between two refreshes: what's new about your tickets and pull requests.
//! Pure data in, events out, so it is easy to test; `notify` turns events into notifications.
//!
//! Only genuinely new things become events:
//! - something that *appears* (an assignment, a review request) must have been updated since the
//!   previous check — a months-old PR that shows up because a new repository got scanned, or
//!   because a lookup failed last time, isn't news;
//! - a detail change (approvals, builds, comments) only counts when both checks actually had
//!   that detail, so a lookup that failed once doesn't look like a change later;
//! - your own doings aren't news: your approvals and change requests are left out, a PR you
//!   already reviewed isn't "review requested", and comments are only counted on your own PRs;
//! - appearances carry the item's update time in their [`Event::key`]; the [`Ledger`]
//!   remembers keys already notified, across restarts, so the same appearance is never announced
//!   twice while a genuinely new one (re-assigned later, review re-requested) still is. Detail
//!   changes need no ledger: they only fire on a transition between two checks;
//! - a PR that leaves the lists (they only hold open PRs) is looked up once more, so whether it
//!   was merged, declined or just stopped asking for your review is known ([`Snapshot::gone`]);
//!   a lookup that fails is tried again at the next checks ([`Snapshot::unresolved`]);
//! - a merge or decline of your own isn't news either ([`PrSnapshot::closed_by_me`]).
//!
//! What was announced also goes to the [`Activity`] log (Home's Activity card), and [`Reviewed`]
//! remembers which commit each of your reviews was on.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use chrono::{DateTime, Duration, Utc};
use ultira_atlassian::IssueSummary;
use serde_json::{Value, json};
use ultira_forge::{BuildState, PrState, PullRequest, Review};

/// Clock skew and API lag between "updated" stamps and our check times.
const SLACK: Duration = Duration::minutes(10);
/// Ledger entries older than this are forgotten.
const LEDGER_DAYS: i64 = 120;
/// Checks that try to look up a PR that left the lists before its fate counts as unknown: one
/// deleted outright never answers.
const LOOKUP_TRIES: u32 = 5;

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
    /// Details (verdicts, tasks, build, comments) were fetched, so "none" really means none.
    pub details: bool,
    /// Whether reviewer verdicts were known (lists without them can't tell "nobody approved").
    pub reviewers_known: bool,
    pub approvers: BTreeSet<String>,
    pub blockers: BTreeSet<String>,
    pub build: Option<BuildState>,
    pub comments: Option<u32>,
    /// Waiting for my review: in the review list and not reviewed by me yet.
    pub review_requested: bool,
    /// My verdict, `None` when I'm not (or no longer) one of its reviewers.
    pub my_review: Option<Review>,
    /// One of my own PRs.
    pub mine: bool,
    /// I merged or declined it myself, as the provider says (or Ultira did it, see `notify`).
    pub closed_by_me: bool,
}

impl PrSnapshot {
    /// `me` are your names on the providers, so your own verdicts can be left out.
    pub fn of(pr: &PullRequest, in_review_list: bool, me: &[String]) -> Self {
        let is_me = |name: &str| me.iter().any(|m| m.eq_ignore_ascii_case(name));
        let reviewed_by_me = pr.reviewers.iter().any(|r| is_me(&r.name) && r.review != ultira_forge::Review::Pending);
        PrSnapshot {
            id: pr.identity(),
            title: pr.title.clone(),
            repo: pr.repo.clone(),
            number: pr.number,
            url: pr.url.clone(),
            state: pr.state,
            updated: parse_time(&pr.updated),
            details: pr.details,
            reviewers_known: pr.details || !pr.reviewers.is_empty(),
            approvers: pr.approvers().into_iter().filter(|n| !is_me(n)).map(str::to_string).collect(),
            blockers: pr.changes_requested_by().into_iter().filter(|n| !is_me(n)).map(str::to_string).collect(),
            build: pr.build.map(|b| b.state),
            comments: pr.comments,
            review_requested: in_review_list && !reviewed_by_me,
            my_review: pr.my_review(me).map(|r| r.review),
            mine: !in_review_list,
            closed_by_me: pr.closed_by.as_deref().is_some_and(is_me),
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
    /// PRs the previous check listed and this one doesn't, as a lookup of each found them (taken
    /// as review requests: [`diff`] goes by what they were before).
    pub gone: BTreeMap<String, PrSnapshot>,
    /// The listed PRs themselves, so the next check can look up those that leave the lists.
    pub pulls: Vec<PullRequest>,
    /// PRs that left the lists whose lookup failed: the next check asks again.
    pub unresolved: Vec<Unresolved>,
}

/// A PR that left the lists and couldn't be looked up yet, with what it was when last listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unresolved {
    pub pr: PullRequest,
    pub was: PrSnapshot,
    /// Checks whose lookup failed so far.
    pub tries: u32,
}

impl Snapshot {
    pub fn new(taken: DateTime<Utc>, assigned: &[IssueSummary], mine: &[PullRequest], reviewing: &[PullRequest], gone: &[PullRequest], me: &[String]) -> Self {
        let mut prs = BTreeMap::new();
        for pr in mine {
            prs.insert(pr.identity(), PrSnapshot::of(pr, false, me));
        }
        // Your own PR never becomes "waiting for your review", whatever a list says.
        for pr in reviewing {
            prs.entry(pr.identity()).or_insert_with(|| PrSnapshot::of(pr, true, me));
        }
        let gone = gone.iter().filter(|pr| !prs.contains_key(&pr.identity())).map(|pr| (pr.identity(), PrSnapshot::of(pr, true, me))).collect();
        let assigned = assigned.iter().map(|i| (i.key.clone(), TicketSnapshot { summary: i.summary.clone(), updated: parse_time(&i.updated) })).collect();
        Snapshot { taken, assigned, prs, gone, pulls: mine.iter().chain(reviewing).cloned().collect(), unresolved: Vec::new() }
    }

    /// The PRs that left the lists but whose lookup `failed`, to ask again next time, as long as
    /// what they were is known (from `last`) and they haven't failed too often.
    pub fn with_unresolved(mut self, failed: Vec<PullRequest>, last: Option<&Snapshot>) -> Self {
        let Some(last) = last else { return self };
        self.unresolved = failed
            .into_iter()
            .filter_map(|pr| {
                let id = pr.identity();
                let (was, tries) = match last.unresolved.iter().find(|u| u.pr.identity() == id) {
                    Some(u) => (u.was.clone(), u.tries + 1),
                    None => (last.prs.get(&id)?.clone(), 1),
                };
                (tries < LOOKUP_TRIES).then_some(Unresolved { pr, was, tries })
            })
            .collect();
        self
    }

    /// What `id` was when last listed: in this check's lists, or as it left them.
    fn last_seen(&self, id: &str) -> Option<&PrSnapshot> {
        self.prs.get(id).or_else(|| self.unresolved.iter().find(|u| u.pr.identity() == id).map(|u| &u.was))
    }

    /// For a check Jira didn't answer: the tickets stay `last`'s, and so does the time they're new
    /// since, so only PR changes are news now and a ticket handed to you meanwhile still is once
    /// Jira answers.
    pub fn keep_tickets_of(mut self, last: &Snapshot) -> Self {
        self.assigned.clone_from(&last.assigned);
        self.taken = last.taken;
        self
    }
}

/// Why a PR left your review queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Left {
    Merged,
    Declined,
    /// Still open, but you're no longer one of its reviewers.
    Removed,
    /// You approved it or requested changes: it's off your plate until the author answers.
    Reviewed(Review),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Assigned { key: String, summary: String, updated: Option<DateTime<Utc>> },
    ReviewRequested(PrSnapshot),
    Approved { pr: PrSnapshot, by: Vec<String> },
    ChangesRequested { pr: PrSnapshot, by: Vec<String> },
    BuildFailed(PrSnapshot),
    BuildFixed(PrSnapshot),
    Merged(PrSnapshot),
    Declined(PrSnapshot),
    /// A PR you were asked to review left your queue: closed, your request removed, or your
    /// review given. `pending`: you hadn't reviewed it.
    LeftQueue { pr: PrSnapshot, why: Left, pending: bool },
    Comments { pr: PrSnapshot, new: u32 },
    /// Someone @mentioned you in a ticket comment you haven't answered.
    Mentioned { key: String, summary: String, by: String, comment: String, at: Option<DateTime<Utc>> },
}

impl Event {
    /// The PR it is about.
    pub fn pr(&self) -> Option<&PrSnapshot> {
        match self {
            Event::ReviewRequested(pr) | Event::BuildFailed(pr) | Event::BuildFixed(pr) | Event::Merged(pr) | Event::Declined(pr) => Some(pr),
            Event::Approved { pr, .. } | Event::ChangesRequested { pr, .. } | Event::LeftQueue { pr, .. } | Event::Comments { pr, .. } => Some(pr),
            Event::Assigned { .. } | Event::Mentioned { .. } => None,
        }
    }

    /// Ledger key for appearances (an item showing up in a list, which can flap when lookups
    /// fail): the item plus its update time, so a later re-assignment or re-request is new
    /// again. Transitions (approvals, builds, merges, comments) have none: they only fire when
    /// two consecutive checks both saw the item and its details.
    pub fn key(&self) -> Option<String> {
        let at = |t: Option<DateTime<Utc>>| t.map(|t| t.timestamp().to_string()).unwrap_or_default();
        match self {
            Event::Assigned { key, updated, .. } => Some(format!("assigned|{key}|{}", at(*updated))),
            Event::ReviewRequested(pr) => Some(format!("review|{}|{}", pr.id, at(pr.updated))),
            Event::Mentioned { key, comment, .. } => Some(format!("mention|{key}|{comment}")),
            _ => None,
        }
    }
}

/// Whether something stamped `updated` changed after `since` (unknown stamps count as old).
fn fresh(updated: Option<DateTime<Utc>>, since: DateTime<Utc>) -> bool {
    updated.is_some_and(|t| t >= since - SLACK)
}

/// Events between the previous and the current snapshot. PRs that left both lists are reported
/// as their lookup found them ([`Snapshot::gone`]).
pub fn diff(before: &Snapshot, after: &Snapshot) -> Vec<Event> {
    let since = before.taken;
    let mut events = Vec::new();
    for (key, ticket) in &after.assigned {
        if !before.assigned.contains_key(key) && fresh(ticket.updated, since) {
            events.push(Event::Assigned { key: key.clone(), summary: ticket.summary.clone(), updated: ticket.updated });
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
        if let Some(verdict @ (Review::Approved | Review::ChangesRequested)) = now.my_review
            && was.review_requested
            && !now.review_requested
            && !was.mine
            && now.state.is_open()
        {
            events.push(Event::LeftQueue { pr: now.clone(), why: Left::Reviewed(verdict), pending: false });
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
        // A build becoming red: from another state, or from "no build yet" when both checks
        // really fetched the details ("unknown → failed" would just be a lookup gap).
        let both_detailed = was.details && now.details;
        match (was.build, now.build) {
            (Some(prev), Some(BuildState::Failed)) if prev != BuildState::Failed => events.push(Event::BuildFailed(now.clone())),
            (None, Some(BuildState::Failed)) if both_detailed => events.push(Event::BuildFailed(now.clone())),
            (Some(BuildState::Failed), Some(BuildState::Passed)) => events.push(Event::BuildFixed(now.clone())),
            _ => {}
        }
        events.extend(closed(was, now, true));
        // Comments on your own PRs only: on others' PRs most new comments are your own replies.
        if let (Some(old), Some(new)) = (was.comments, now.comments)
            && new > old
            && now.mine
        {
            events.push(Event::Comments { pr: now.clone(), new: new - old });
        }
    }
    for (id, now) in &after.gone {
        if let Some(was) = before.last_seen(id) {
            events.extend(closed(was, now, false));
        }
    }
    events
}

/// The PR was merged or declined since the last check: for your own PRs that, for review
/// requests that they left your queue. A review request that left the lists (`listed` false)
/// while still open, no longer naming you as a reviewer, was taken off your queue.
fn closed(was: &PrSnapshot, now: &PrSnapshot, listed: bool) -> Option<Event> {
    let why = match now.state {
        PrState::Merged | PrState::Declined if now.state == was.state => return None,
        PrState::Merged => Left::Merged,
        PrState::Declined => Left::Declined,
        PrState::Open | PrState::Draft if !listed && !was.mine && now.my_review.is_none() => Left::Removed,
        PrState::Open | PrState::Draft => return None,
    };
    Some(match why {
        Left::Merged if was.mine => Event::Merged(now.clone()),
        Left::Declined if was.mine => Event::Declined(now.clone()),
        why => Event::LeftQueue { pr: now.clone(), why, pending: was.review_requested && now.review_requested },
    })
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
        let (path, seen) = load("notified.json");
        Ledger { path, seen: serde_json::from_value(seen).unwrap_or_default() }
    }

    /// Drops appearances already notified and records the new ones; transitions pass through.
    pub fn take_new(&mut self, events: Vec<Event>, now: DateTime<Utc>) -> Vec<Event> {
        let fresh: Vec<Event> = events.into_iter().filter(|e| e.key().is_none_or(|k| !self.seen.contains_key(&k))).collect();
        let keys: Vec<String> = fresh.iter().filter_map(Event::key).collect();
        if keys.is_empty() {
            return fresh;
        }
        for key in keys {
            self.seen.insert(key, now.timestamp());
        }
        let cutoff = (now - Duration::days(LEDGER_DAYS)).timestamp();
        self.seen.retain(|_, at| *at >= cutoff);
        self.save();
        fresh
    }

    fn save(&self) {
        save(self.path.as_ref(), &json!(self.seen));
    }
}

/// `name` in Ultira's data folder, and what it holds (`null` when missing or unreadable).
pub(crate) fn load(name: &str) -> (Option<PathBuf>, Value) {
    let path = dirs::data_dir().map(|d| d.join("ultira").join(name));
    let value = path.as_ref().and_then(|p| std::fs::read(p).ok()).and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
    (path, value)
}

pub(crate) fn save(path: Option<&PathBuf>, value: &Value) {
    let Some(path) = path else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(bytes) = serde_json::to_vec(value) {
        let _ = std::fs::write(path, bytes);
    }
}

/// The commit each of your reviews was on, for providers that don't say (Bitbucket): taken
/// when Ultira first sees the verdict, kept while the verdict stands, so commits pushed after it
/// show the PR as updated since your review. A verdict seen for the first time is assumed to be
/// on the current commit: the best there is to know.
#[derive(Debug, Default)]
pub struct Reviewed {
    path: Option<PathBuf>,
    /// PR identity → (verdict, commit, when noted).
    verdicts: BTreeMap<String, (String, String, i64)>,
}

impl Reviewed {
    pub fn load() -> Self {
        let (path, verdicts) = load("reviewed.json");
        Reviewed { path, verdicts: serde_json::from_value(verdicts).unwrap_or_default() }
    }

    /// Notes your new verdicts on `prs` (`me`: your names) and forgets withdrawn ones.
    pub fn observe<'a>(&mut self, prs: impl Iterator<Item = &'a PullRequest>, me: &[String], now: DateTime<Utc>) {
        let mut changed = false;
        for pr in prs {
            let (Some(head), Some(mine)) = (&pr.head, pr.my_review(me)) else { continue };
            let Some(verdict) = verdict(mine.review) else {
                changed |= self.verdicts.remove(&pr.identity()).is_some();
                continue;
            };
            if self.verdicts.get(&pr.identity()).is_none_or(|(was, ..)| was != verdict) {
                self.verdicts.insert(pr.identity(), (verdict.to_string(), head.clone(), now.timestamp()));
                changed = true;
            }
        }
        if changed {
            self.save(now);
        }
    }

    /// Notes `review`, which you just gave on `pr`'s head from Ultira (`Pending`: took back),
    /// even when it says what your last one did: taken back and given again between two checks,
    /// it is still on the new head.
    pub fn gave(&mut self, pr: &PullRequest, review: Review, now: DateTime<Utc>) {
        match (verdict(review), &pr.head) {
            (Some(verdict), Some(head)) => self.verdicts.insert(pr.identity(), (verdict.to_string(), head.clone(), now.timestamp())),
            (Some(_), None) => return,
            (None, _) => self.verdicts.remove(&pr.identity()),
        };
        self.save(now);
    }

    fn save(&mut self, now: DateTime<Utc>) {
        let cutoff = (now - Duration::days(LEDGER_DAYS)).timestamp();
        self.verdicts.retain(|_, (.., at)| *at >= cutoff);
        save(self.path.as_ref(), &json!(self.verdicts));
    }

    /// The commit your standing verdict on `pr` was on.
    pub fn commit(&self, pr: &PullRequest) -> Option<&str> {
        self.verdicts.get(&pr.identity()).map(|(_, commit, _)| commit.as_str())
    }
}

/// How [`Reviewed`] stores a verdict; none for `Pending`.
fn verdict(review: Review) -> Option<&'static str> {
    match review {
        Review::Approved => Some("approved"),
        Review::ChangesRequested => Some("changes"),
        Review::Pending => None,
    }
}

/// One thing that happened, as Home's Activity card lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// [`Event::key`] for appearances, else made unique by its time.
    pub key: String,
    pub at: i64,
    pub title: String,
    pub body: String,
    /// Where it leads (a `notify::Link` tag).
    pub tag: String,
    /// The ticket it is about, so opening the ticket marks it read.
    pub ticket: Option<String>,
    pub read: bool,
}

/// Everything announced (or that would have been, with notifications off), newest first and
/// persisted, with what you have looked at.
#[derive(Debug, Default)]
pub struct Activity {
    path: Option<PathBuf>,
    pub entries: Vec<Entry>,
}

/// Entries kept; older ones fall off.
const ACTIVITY_KEPT: usize = 200;

impl Activity {
    pub fn load() -> Self {
        let (path, value) = load("activity.json");
        let entries = value
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|e| {
                Some(Entry {
                    key: e["key"].as_str()?.into(),
                    at: e["at"].as_i64()?,
                    title: e["title"].as_str()?.into(),
                    body: e["body"].as_str().unwrap_or_default().into(),
                    tag: e["tag"].as_str().unwrap_or_default().into(),
                    ticket: e["ticket"].as_str().map(str::to_string),
                    read: e["read"].as_bool().unwrap_or(true),
                })
            })
            .collect();
        Activity { path, entries }
    }

    /// Adds entries not logged yet (by key), newest first.
    pub fn add(&mut self, new: Vec<Entry>) {
        let mut added = false;
        for entry in new {
            if !self.entries.iter().any(|e| e.key == entry.key) {
                self.entries.push(entry);
                added = true;
            }
        }
        if added {
            self.entries.sort_by_key(|e| std::cmp::Reverse(e.at));
            self.entries.truncate(ACTIVITY_KEPT);
            self.save();
        }
    }

    pub fn unread(&self) -> usize {
        self.entries.iter().filter(|e| !e.read).count()
    }

    /// Marks the entries `which` selects as read.
    pub fn mark_read(&mut self, which: impl Fn(&Entry) -> bool) {
        let mut changed = false;
        for entry in self.entries.iter_mut().filter(|e| !e.read && which(e)) {
            entry.read = true;
            changed = true;
        }
        if changed {
            self.save();
        }
    }

    fn save(&self) {
        let entries: Vec<Value> = self
            .entries
            .iter()
            .map(|e| json!({ "key": e.key, "at": e.at, "title": e.title, "body": e.body, "tag": e.tag, "ticket": e.ticket, "read": e.read }))
            .collect();
        save(self.path.as_ref(), &Value::Array(entries));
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
            details: true,
            reviewers_known: true,
            approvers: BTreeSet::new(),
            blockers: BTreeSet::new(),
            build: Some(BuildState::Running),
            comments: Some(comments),
            review_requested: false,
            my_review: None,
            mine: true,
            closed_by_me: false,
        }
    }

    fn snap(taken: DateTime<Utc>, prs: Vec<PrSnapshot>, assigned: &[(&str, i64)]) -> Snapshot {
        Snapshot {
            taken,
            assigned: assigned.iter().map(|(k, ago)| (k.to_string(), TicketSnapshot { summary: format!("{k} summary"), updated: Some(t(*ago)) })).collect(),
            prs: prs.into_iter().map(|p| (p.id.clone(), p)).collect(),
            gone: BTreeMap::new(),
            pulls: Vec::new(),
            unresolved: Vec::new(),
        }
    }

    /// A review request (not yet reviewed by me) as the review list has it.
    fn request() -> PrSnapshot {
        PrSnapshot { review_requested: true, my_review: Some(Review::Pending), mine: false, ..pr(0) }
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
        before_pr.details = false;
        before_pr.reviewers_known = false;
        before_pr.build = None;
        before_pr.comments = None;
        let mut now = pr(5);
        now.approvers.insert("Alex".into());
        now.build = Some(BuildState::Failed);
        assert!(diff(&snap(t(3), vec![before_pr], &[]), &snap(t(0), vec![now], &[])).is_empty());
    }

    #[test]
    fn checks_without_jira_report_prs_and_keep_tickets_for_later() {
        let before = snap(t(90), vec![pr(1)], &[("ABC-1", 600)]);
        // Jira didn't answer (no tickets came back); a PR got a comment.
        let outage = snap(t(20), vec![pr(2)], &[]).keep_tickets_of(&before);
        assert!(matches!(diff(&before, &outage)[..], [Event::Comments { new: 1, .. }]));
        // Jira answers again: ABC-2, handed over 40 min ago during the outage, is still news.
        let events = diff(&outage, &snap(t(0), vec![pr(2)], &[("ABC-1", 600), ("ABC-2", 40)]));
        assert!(matches!(&events[..], [Event::Assigned { key, .. }] if key == "ABC-2"));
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
    fn ledger_never_repeats_an_appearance_but_allows_a_new_one() {
        let mut ledger = Ledger::default();
        let mut review = pr(0);
        review.review_requested = true;
        let event = Event::ReviewRequested(review.clone());
        assert_eq!(ledger.take_new(vec![event.clone()], t(0)).len(), 1);
        assert!(ledger.take_new(vec![event], t(0)).is_empty(), "flapping list: same appearance again");
        review.updated = Some(t(-60));
        assert_eq!(ledger.take_new(vec![Event::ReviewRequested(review)], t(0)).len(), 1, "re-requested later");
        // Transitions aren't ledgered: a second approval round is news again.
        let approved = Event::Approved { pr: pr(0), by: vec!["Alex".into()] };
        assert_eq!(ledger.take_new(vec![approved.clone()], t(0)).len(), 1);
        assert_eq!(ledger.take_new(vec![approved], t(0)).len(), 1);
    }

    #[test]
    fn first_red_build_after_a_push_counts_when_details_were_fetched() {
        let mut before = pr(0);
        before.build = None;
        let mut now = pr(0);
        now.build = Some(BuildState::Failed);
        assert!(matches!(diff(&snap(t(3), vec![before], &[]), &snap(t(0), vec![now], &[]))[0], Event::BuildFailed(_)));
    }

    #[test]
    fn my_own_review_activity_is_not_news() {
        use ultira_forge::{Provider, PullRequest, Review, Reviewer};
        let me = vec!["Daniel Terletzkiy".to_string()];
        let base = PullRequest {
            provider: Provider::BitbucketCloud,
            details: true,
            repo: "ws/r".into(),
            number: 1,
            title: "ABC-1".into(),
            description: String::new(),
            linked_issues: Vec::new(),
            state: PrState::Open,
            author: "Alex".into(),
            author_avatar: None,
            source_branch: None,
            target_branch: None,
            url: "https://x/1".into(),
            updated: "2026-11-10T11:59:00Z".into(),
            reviewers: vec![Reviewer { name: "Daniel Terletzkiy".into(), review: Review::Pending, avatar: None, commit: None }],
            comments: Some(0),
            tasks: None,
            build: None,
            head: None,
            checks: Vec::new(),
            open_tasks: Vec::new(),
            from_fork: false,
            closed_by: None,
            merge_checks: Default::default(),
        };
        let mut approved = base.clone();
        approved.reviewers[0].review = Review::Approved;
        let before = Snapshot::new(t(3), &[], &[], &[base], &[], &me);
        let after = Snapshot::new(t(0), &[], &[], &[approved], &[], &me);
        assert!(before.prs.values().all(|p| p.review_requested));
        assert!(after.prs.values().all(|p| !p.review_requested), "already reviewed by me");
        // Only that it left your queue, which the Activity log notes quietly.
        let events = diff(&before, &after);
        assert!(matches!(events.as_slice(), [Event::LeftQueue { why: Left::Reviewed(Review::Approved), pending: false, .. }]), "{events:?}");
    }

    #[test]
    fn a_review_request_that_left_the_lists_says_why() {
        let before = snap(t(3), vec![request()], &[]);
        let gone = |state: PrState, my_review: Option<Review>| {
            let mut after = snap(t(0), vec![], &[]);
            let now = PrSnapshot { state, my_review, ..request() };
            after.gone.insert(now.id.clone(), now);
            diff(&before, &after)
        };
        let why = |events: Vec<Event>| match events.as_slice() {
            [Event::LeftQueue { why, pending, .. }] => Some((*why, *pending)),
            _ => None,
        };
        assert_eq!(why(gone(PrState::Merged, Some(Review::Pending))), Some((Left::Merged, true)), "merged without your review");
        assert_eq!(why(gone(PrState::Declined, Some(Review::Pending))), Some((Left::Declined, true)));
        assert_eq!(why(gone(PrState::Open, None)), Some((Left::Removed, true)));
        assert_eq!(gone(PrState::Open, Some(Review::Pending)), [], "still asks you: it only fell out of a list");
        assert!(diff(&before, &snap(t(0), vec![], &[])).is_empty(), "a failed lookup says nothing");
    }

    #[test]
    fn your_own_pr_that_left_the_list_was_merged() {
        let before = snap(t(3), vec![pr(0)], &[]);
        let mut after = snap(t(0), vec![], &[]);
        after.gone.insert(pr(0).id, PrSnapshot { state: PrState::Merged, ..pr(0) });
        assert!(matches!(diff(&before, &after).as_slice(), [Event::Merged(_)]));
    }

    #[test]
    fn a_departure_whose_lookup_failed_is_asked_about_again() {
        let pull = |state| PullRequest {
            provider: ultira_forge::Provider::BitbucketCloud,
            repo: "ws/repo".into(),
            number: 7,
            title: "ABC-1 thing".into(),
            description: String::new(),
            linked_issues: Vec::new(),
            state,
            author: "Alex Kim".into(),
            author_avatar: None,
            source_branch: None,
            target_branch: None,
            url: "https://x/7".into(),
            updated: String::new(),
            details: true,
            reviewers: Vec::new(),
            comments: None,
            tasks: None,
            build: None,
            head: None,
            checks: Vec::new(),
            open_tasks: Vec::new(),
            from_fork: false,
            closed_by: None,
            merge_checks: Default::default(),
        };
        let me = ["Sam Rivera".to_string()];
        let listed = Snapshot::new(t(9), &[], &[pull(PrState::Open)], &[], &[], &me);
        // It left the list; looking it up failed (a 429): nothing to say yet, but it's kept.
        let failed = Snapshot::new(t(6), &[], &[], &[], &[], &me).with_unresolved(vec![pull(PrState::Open)], Some(&listed));
        assert!(diff(&listed, &failed).is_empty());
        assert_eq!(failed.unresolved.len(), 1);
        // The next check finds out.
        let found = Snapshot::new(t(3), &[], &[], &[], &[pull(PrState::Merged)], &me);
        assert!(matches!(diff(&failed, &found).as_slice(), [Event::Merged(_)]));
        // One that never answers (deleted) is given up after a few checks.
        let mut last = failed;
        for _ in 1..LOOKUP_TRIES {
            last = Snapshot::new(t(0), &[], &[], &[], &[], &me).with_unresolved(vec![pull(PrState::Open)], Some(&last));
        }
        assert!(last.unresolved.is_empty());
        // Who closed it, as the provider says: you, under any of your names.
        let by = |name: &str| PrSnapshot::of(&PullRequest { closed_by: Some(name.into()), ..pull(PrState::Merged) }, false, &["Sam Rivera".into(), "samr".into()]).closed_by_me;
        assert!(by("SamR") && !by("Alex Kim"));
    }

    #[test]
    fn a_verdict_keeps_the_commit_it_was_first_seen_on() {
        use ultira_forge::{Provider, Reviewer};
        let me = vec!["Sam Rivera".to_string()];
        let mut pr = PullRequest {
            provider: Provider::BitbucketCloud,
            details: true,
            repo: "acme/api".into(),
            number: 214,
            title: "PAY-305".into(),
            description: String::new(),
            linked_issues: Vec::new(),
            state: PrState::Open,
            author: "Priya".into(),
            author_avatar: None,
            source_branch: None,
            target_branch: None,
            url: "https://bitbucket.org/acme/api/pull-requests/214".into(),
            updated: String::new(),
            reviewers: vec![Reviewer { name: "Sam Rivera".into(), review: Review::ChangesRequested, avatar: None, commit: None }],
            comments: None,
            tasks: None,
            build: None,
            head: Some("aaa111".into()),
            checks: Vec::new(),
            open_tasks: Vec::new(),
            from_fork: false,
            closed_by: None,
            merge_checks: Default::default(),
        };
        let mut reviewed = Reviewed::default();
        reviewed.observe([&pr].into_iter(), &me, t(0));
        assert_eq!(reviewed.commit(&pr), Some("aaa111"));
        pr.head = Some("bbb222".into());
        reviewed.observe([&pr].into_iter(), &me, t(0));
        assert_eq!(reviewed.commit(&pr), Some("aaa111"), "a push doesn't move your verdict");
        assert_eq!(pr.queue(&me, reviewed.commit(&pr)), ultira_forge::Queue::Updated);
        pr.reviewers[0].review = Review::Approved;
        reviewed.observe([&pr].into_iter(), &me, t(0));
        assert_eq!(reviewed.commit(&pr), Some("bbb222"), "a new verdict is on the new commit");
        pr.reviewers[0].review = Review::Pending;
        reviewed.observe([&pr].into_iter(), &me, t(0));
        assert_eq!(reviewed.commit(&pr), None);

        pr.reviewers[0].review = Review::Approved;
        reviewed.observe([&pr].into_iter(), &me, t(0));
        pr.head = Some("ccc333".into());
        reviewed.gave(&pr, Review::Approved, t(0));
        assert_eq!(reviewed.commit(&pr), Some("ccc333"), "approved again from Ultira, unseen in between");
        reviewed.gave(&pr, Review::Pending, t(0));
        assert_eq!(reviewed.commit(&pr), None, "taken back");
    }

    #[test]
    fn activity_logs_each_entry_once_newest_first() {
        let entry = |key: &str, at: i64, ticket: Option<&str>| Entry {
            key: key.into(),
            at,
            title: key.into(),
            body: String::new(),
            tag: String::new(),
            ticket: ticket.map(str::to_string),
            read: false,
        };
        let mut activity = Activity::default();
        activity.add(vec![entry("a", 1, Some("ABC-1")), entry("b", 2, None)]);
        activity.add(vec![entry("a", 1, Some("ABC-1"))]);
        assert_eq!(activity.entries.iter().map(|e| e.key.as_str()).collect::<Vec<_>>(), ["b", "a"]);
        activity.mark_read(|e| e.ticket.as_deref() == Some("ABC-1"));
        assert_eq!(activity.unread(), 1);
    }

    #[test]
    fn parses_all_provider_timestamps() {
        for s in ["2026-11-09T10:00:00.000+0100", "2026-11-09T09:00:00.000000+00:00", "2026-11-09T09:00:00Z"] {
            assert_eq!(parse_time(s), Some(DateTime::parse_from_rfc3339("2026-11-09T09:00:00Z").unwrap().with_timezone(&Utc)), "{s}");
        }
    }
}
