//! Native notifications for what changed since the last check: new assignments, review requests,
//! approvals, requested changes, builds, merges and comments. Every notification deep-links:
//! clicking a ticket opens it in Ultira, PR notifications open the PR (or its ticket). A PR leaving
//! your review queue is only logged, unless you have to know now ([`announced`]). An agent that
//! asks or waits for you is answered from its notification (see `answer`).
//!
//! macOS only delivers notifications to apps launched from a bundle (`scripts/bundle-macos.sh`);
//! under `cargo run` GPUI turns them into no-ops.

use std::path::Path;
use std::time::Duration;

use gpui_kit::*;
use ultira_atlassian::{IssueQuery, NotifyKinds};
use ultira_forge::Query;

use crate::hub::{Hub, View};
use crate::watch::{self, Event, Left, PrSnapshot, Snapshot};

/// Granularity of the scheduler; the configured interval is a multiple of this.
const TICK: Duration = Duration::from_secs(5);
/// Bitbucket Cloud can only find "waiting for my review" repo by repo (~1 request each), so that
/// scan and a full detail refresh run at most this often, whatever the interval.
const FULL_EVERY: Duration = Duration::from_secs(5 * 60);
const MAX_PER_CHECK: usize = 5;
/// How far back a mention still needs an answer.
const MENTION_DAYS: u32 = 7;
pub(crate) const INTERVALS: &[(u64, &str)] = &[(30, "30 s"), (60, "1 min"), (180, "3 min"), (300, "5 min"), (600, "10 min"), (900, "15 min")];

/// One kind's on/off in the config.
pub(crate) type Switch = fn(&mut NotifyKinds) -> &mut bool;

/// The kinds of change Settings turns on and off one by one: label, what it covers, its switch.
pub(crate) const KINDS: &[(&str, &str, Switch)] = &[
    ("New tickets", "assigned to you", |k| &mut k.assigned),
    ("Review requests", "someone asks for your review, or no longer does", |k| &mut k.review_requests),
    ("Reviews", "approvals and requested changes", |k| &mut k.reviews),
    ("Builds", "failing, or passing again", |k| &mut k.builds),
    ("Merges", "merged or declined", |k| &mut k.merges),
    ("Comments", "new comments on your pull requests", |k| &mut k.comments),
    ("Mentions", "@mentions in ticket comments", |k| &mut k.mentions),
];

/// Whether the event's kind is switched on.
fn wanted(kinds: &NotifyKinds, event: &Event) -> bool {
    match event {
        Event::Assigned { .. } => kinds.assigned,
        Event::ReviewRequested(_) => kinds.review_requests,
        Event::Approved { .. } | Event::ChangesRequested { .. } => kinds.reviews,
        Event::BuildFailed(_) | Event::BuildFixed(_) => kinds.builds,
        Event::Merged(_) | Event::Declined(_) => kinds.merges,
        Event::LeftQueue { why: Left::Removed, .. } => kinds.review_requests,
        Event::LeftQueue { why: Left::Reviewed(_), .. } => kinds.reviews,
        Event::LeftQueue { .. } => kinds.merges,
        Event::Comments { .. } => kinds.comments,
        Event::Mentioned { .. } => kinds.mentions,
    }
}

/// Whether the event gets a notification, not only an Activity entry: of a PR leaving your
/// review queue only a removed request and a decline before you reviewed it (a merge needs
/// nothing from you, your own review you know about), and never what you did yourself.
fn announced(event: &Event) -> bool {
    match event {
        _ if by_you(event) => false,
        Event::LeftQueue { why: Left::Removed, .. } => true,
        Event::LeftQueue { why: Left::Declined, pending, .. } => *pending,
        Event::LeftQueue { .. } => false,
        _ => true,
    }
}

/// A merge or decline you did yourself, or your own review.
fn by_you(event: &Event) -> bool {
    match event {
        Event::Merged(pr) | Event::Declined(pr) | Event::LeftQueue { pr, why: Left::Merged | Left::Declined, .. } => pr.closed_by_me,
        Event::LeftQueue { why: Left::Reviewed(_), .. } => true,
        _ => false,
    }
}

/// Whether macOS shows what Ultira posts: only an app started from its bundle may notify, so a
/// bare binary (`cargo run`) can't. A sandbox logs them instead, which always works.
pub(crate) fn deliverable() -> bool {
    crate::sandbox::active() || !cfg!(target_os = "macos") || std::env::current_exe().is_ok_and(|exe| in_bundle(&exe))
}

fn in_bundle(exe: &Path) -> bool {
    exe.ancestors().any(|dir| dir.extension().is_some_and(|ext| ext == "app"))
}

/// Where a notification leads; encoded in the notification tag so it survives the round trip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Link {
    Ticket(String),
    /// An AI agent session, by session id.
    Agent(String),
    /// A permission request of an agent session (see [`crate::answer::Ask`]).
    Ask { session: String, ask: u64 },
    Pr { url: String, ticket: Option<String> },
}

impl Link {
    pub(crate) fn tag(&self) -> String {
        match self {
            Link::Ticket(key) => format!("ticket|{key}"),
            Link::Agent(id) => format!("agent|{id}"),
            Link::Ask { session, ask } => format!("ask|{session}|{ask}"),
            Link::Pr { url, ticket } => format!("pr|{}|{url}", ticket.clone().unwrap_or_default()),
        }
    }

    pub(crate) fn parse(tag: &str) -> Option<Link> {
        let mut parts = tag.splitn(3, '|');
        match (parts.next()?, parts.next()?, parts.next()) {
            ("ticket", key, None) => Some(Link::Ticket(key.to_string())),
            ("agent", id, None) => Some(Link::Agent(id.to_string())),
            ("ask", session, Some(ask)) => Some(Link::Ask { session: session.to_string(), ask: ask.parse().ok()? }),
            ("pr", ticket, Some(url)) => Some(Link::Pr { url: url.to_string(), ticket: (!ticket.is_empty()).then(|| ticket.to_string()) }),
            _ => None,
        }
    }
}

pub(crate) fn action(id: &str, label: &str) -> SystemNotificationAction {
    SystemNotificationAction { id: id.into(), label: label.into() }
}

fn pr_link(pr: &PrSnapshot) -> Link {
    Link::Pr { url: pr.url.clone(), ticket: ultira_git::issue_key(&pr.title) }
}

/// Turns one event into a notification.
fn notification(event: &Event) -> SystemNotification {
    let pr_note = |pr: &PrSnapshot, title: String| {
        let link = pr_link(pr);
        let mut actions = vec![action("open", "Open pull request")];
        if let Link::Pr { ticket: Some(key), .. } = &link {
            actions.push(action("ticket", &format!("Show {key}")));
        }
        SystemNotification { tag: link.tag().into(), title: title.into(), body: format!("{}\n{} #{}", pr.title, pr.repo, pr.number).into(), actions }
    };
    match event {
        Event::Assigned { key, summary, .. } => SystemNotification {
            tag: Link::Ticket(key.clone()).tag().into(),
            title: format!("New ticket for you · {key}").into(),
            body: summary.clone().into(),
            actions: vec![action("open", "Open in Ultira"), action("jira", "Open in Jira")],
        },
        Event::ReviewRequested(pr) => pr_note(pr, "Review requested".into()),
        Event::Approved { pr, by } => pr_note(pr, format!("Approved by {}", by.join(", "))),
        Event::ChangesRequested { pr, by } => pr_note(pr, format!("Changes requested by {}", by.join(", "))),
        Event::BuildFailed(pr) => pr_note(pr, "Build failed".into()),
        Event::BuildFixed(pr) => pr_note(pr, "Build fixed".into()),
        Event::Merged(pr) | Event::LeftQueue { pr, why: Left::Merged, .. } if pr.closed_by_me => pr_note(pr, "You merged it".into()),
        Event::Declined(pr) | Event::LeftQueue { pr, why: Left::Declined, .. } if pr.closed_by_me => pr_note(pr, "You declined it".into()),
        Event::Merged(pr) => pr_note(pr, "Pull request merged".into()),
        Event::Declined(pr) => pr_note(pr, "Pull request declined".into()),
        Event::LeftQueue { pr, why, pending } => pr_note(pr, left_title(*why, *pending).into()),
        Event::Comments { pr, new } => pr_note(pr, format!("{new} new comment{}", if *new == 1 { "" } else { "s" })),
        Event::Mentioned { key, summary, by, .. } => SystemNotification {
            tag: Link::Ticket(key.clone()).tag().into(),
            title: format!("{by} mentioned you · {key}").into(),
            body: summary.clone().into(),
            actions: vec![action("open", "Open in Ultira"), action("jira", "Open in Jira")],
        },
    }
}

/// What became of a PR that left your review queue.
fn left_title(why: Left, pending: bool) -> &'static str {
    match (why, pending) {
        (Left::Merged, true) => "Merged without your review",
        (Left::Merged, false) => "Merged, off your review queue",
        (Left::Declined, true) => "Declined before your review",
        (Left::Declined, false) => "Declined, off your review queue",
        (Left::Removed, _) => "Your review is no longer requested",
        (Left::Reviewed(ultira_forge::Review::ChangesRequested), _) => "You requested changes",
        (Left::Reviewed(_), _) => "You approved",
    }
}

/// The Activity card's entry for an event noticed at `now` (a mention: when it was written).
fn entry(event: &Event, now: chrono::DateTime<chrono::Utc>) -> watch::Entry {
    let note = notification(event);
    let ticket = match Link::parse(&note.tag) {
        Some(Link::Ticket(key)) | Some(Link::Pr { ticket: Some(key), .. }) => Some(key),
        _ => None,
    };
    watch::Entry {
        key: event.key().unwrap_or_else(|| format!("{}|{}|{}", note.tag, note.title, now.timestamp())),
        at: match event {
            Event::Mentioned { at: Some(at), .. } => at.timestamp(),
            _ => now.timestamp(),
        },
        title: note.title.to_string(),
        body: note.body.to_string(),
        tag: note.tag.to_string(),
        ticket,
        // Your own doing: noted, nothing to look at.
        read: by_you(event),
    }
}

impl Hub {
    /// Registers the click handler and starts the periodic check.
    pub(crate) fn start_notifications(&mut self, cx: &mut Context<Self>) {
        let hub = cx.entity().downgrade();
        cx.on_system_notification_response(move |response, cx| {
            hub.update(cx, |this, cx| this.on_notification(response, cx)).ok();
        });
        if crate::pulls::demo_mode() {
            return;
        }
        self.plan_next_check();
        cx.spawn(async move |this, cx| {
            let mut waited = Duration::ZERO;
            loop {
                cx.background_executor().timer(TICK).await;
                waited += TICK;
                // Re-read every tick so a changed interval applies right away.
                let Ok(interval) = this.read_with(cx, |this, _| Duration::from_secs(this.config.refresh_secs.max(30))) else { break };
                if waited < interval {
                    continue;
                }
                waited = Duration::ZERO;
                if this.update(cx, |this, cx| this.tick(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// One scheduled refresh: light every interval, full every few minutes.
    fn tick(&mut self, cx: &mut Context<Self>) {
        self.plan_next_check();
        let full = self.last_full.is_none_or(|at| at.elapsed() >= FULL_EVERY);
        // A light check reuses the last full scan's Bitbucket Cloud review requests; after that
        // scan failed there is nothing to reuse (it would read as "none waiting"), so scan them
        // again. Other providers are asked on every check anyway.
        let rescan = full || self.reviewing.failed.contains(&ultira_forge::Provider::BitbucketCloud);
        self.check_for_changes(rescan, cx);
        // A resting Jira isn't asked about the open ticket either (see `jira_resting`).
        if !self.jira_resting() {
            self.refresh_open_ticket(full, cx);
        }
        self.follow_pinned_prs(full, cx);
    }

    /// Notes when the next scheduled check runs, for "retrying at 14:32".
    fn plan_next_check(&mut self) {
        // Checked: a hand-edited interval can be too large for an `Instant`.
        self.next_check = std::time::Instant::now().checked_add(Duration::from_secs(self.config.refresh_secs.max(30)));
    }

    /// Re-reads the open ticket now (after an agent commented or moved it).
    pub(crate) fn refresh_open_ticket_now(&mut self, cx: &mut Context<Self>) {
        self.refresh_open_ticket(false, cx);
    }

    /// Re-reads the open ticket (status, description, comments) without flicker; on full ticks
    /// also its pull requests, branches and commits.
    fn refresh_open_ticket(&mut self, full: bool, cx: &mut Context<Self>) {
        let (Some(jira), Some(key)) = (self.jira.clone(), self.selected_issue.clone()) else { return };
        if self.current_issue().is_none() {
            return;
        }
        self.background(
            cx,
            move || {
                let issue = jira.issue(&key);
                // A refused login isn't tried again at once (see `jira_resting`).
                let transitions = issue.as_ref().ok().and_then(|_| jira.transitions(&key).ok());
                (issue, transitions)
            },
            move |this, (issue, transitions), cx| {
                let issue = match issue {
                    Ok(issue) => issue,
                    Err(err) => {
                        this.jira_refused(&err);
                        return;
                    }
                };
                if Some(&issue.summary.key) != this.selected_issue.as_ref() {
                    return;
                }
                if this.context.as_ref().is_some_and(|c| c.key == issue.summary.key) {
                    this.context = Some(issue.summary.clone());
                }
                this.issue = Some(issue);
                if let Some(transitions) = transitions {
                    this.transitions = transitions;
                }
                this.fetch_avatars(cx);
                if full {
                    this.load_prs(cx);
                    this.load_dev(cx);
                }
            },
        );
    }

    /// Refreshes assigned tickets and PRs, then notifies about differences to the last check.
    /// Light checks reuse PR details that can't have changed and skip the per-repo review scan.
    pub(crate) fn check_for_changes(&mut self, full: bool, cx: &mut Context<Self>) {
        // Before the first scan finds the projects there are no Bitbucket Cloud workspaces to ask,
        // and that empty answer would become the baseline: PRs leaving the lists meanwhile would
        // go unnoticed.
        if self.scanning && self.projects.is_empty() {
            return;
        }
        let jira = self.jira.clone().filter(|_| !self.jira_resting());
        let forges = self.forges.clone();
        let repos = self.repos(None);
        let previous: Vec<ultira_forge::PullRequest> = self.mine.pull_requests.iter().chain(&self.reviewing.pull_requests).cloned().collect();
        // What an action from Ultira shows meanwhile is its effect, not fetched details to reuse.
        let acting: std::collections::BTreeSet<String> = previous.iter().map(ultira_forge::PullRequest::identity).filter(|id| self.acting_on(id)).collect();
        // Only what was actually waiting for review carries over (never your own PRs from `mine`).
        let previous_reviewing: Vec<ultira_forge::PullRequest> = self.reviewing.pull_requests.clone();
        let mut me: Vec<String> = self.me.iter().map(|u| u.name.clone()).collect();
        me.extend(self.my_names.iter().cloned());
        // What the last compared check listed or couldn't look up: those no list has any more are
        // looked up. Full checks also look again at PRs whose review was taken off you while they
        // were open: they may have been merged since, and branch pills and Cmd-K show them.
        let mut listed_before: Vec<ultira_forge::PullRequest> = self.watch.iter().flat_map(|w| w.pulls.iter().chain(w.unresolved.iter().map(|u| &u.pr))).cloned().collect();
        if full {
            listed_before.extend(self.closed.prs.iter().filter(|d| d.why == Left::Removed && d.pr.state.is_open()).map(|d| d.pr.clone()));
        }
        // Jira has no search for mentions: reading comments is the expensive part, so full checks only.
        let mentions_of = self.me.clone().filter(|_| full);
        if full {
            self.last_full = Some(std::time::Instant::now());
        }
        self.background(
            cx,
            move || {
                // Unfiltered: a ticket handed to you in a quiet space is still news.
                let assigned = jira.as_ref().map(|j| j.search_all(IssueQuery::Assigned.jql(), 100));
                // After a refusal, not one more failed login (see `jira_resting`).
                let mentions = jira.as_ref().zip(mentions_of).filter(|_| matches!(assigned, Some(Ok(_)))).and_then(|(j, me)| j.mentions(&me, MENTION_DAYS).ok());
                let mut mine = forges.find(&Query::Mine, &repos);
                let mut reviewing = forges.find_with(&Query::Reviewing, &repos, full);
                if !full {
                    // Keep the Bitbucket Cloud review requests from the last full scan.
                    reviewing.merge(previous_reviewing.iter().filter(|p| p.provider == ultira_forge::Provider::BitbucketCloud && p.state.is_open()).cloned());
                }
                // Details only change when the PR does (or while a build is still running).
                let mut stale = std::collections::BTreeSet::new();
                for pr in mine.pull_requests.iter_mut().chain(reviewing.pull_requests.iter_mut()) {
                    match previous.iter().find(|p| p.identity() == pr.identity()) {
                        Some(earlier)
                            if !full && !acting.contains(&pr.identity()) && earlier.updated == pr.updated && earlier.build.is_none_or(|b| b.state != ultira_forge::BuildState::Running) =>
                        {
                            pr.reuse_details(earlier)
                        }
                        _ => {
                            stale.insert(pr.identity());
                        }
                    }
                }
                forges.enrich_where(&mut mine, |pr| stale.contains(&pr.identity()));
                forges.enrich_where(&mut reviewing, |pr| stale.contains(&pr.identity()));
                if full || me.len() <= 1 {
                    me.extend(forges.my_names());
                }
                let (gone, unresolved) = crate::closed::look_up_gone(&forges, listed_before, &mine, &reviewing, &me);
                (assigned, mentions, mine, reviewing, (gone, unresolved), me)
            },
            move |this, (assigned, mentions, mut mine, mut reviewing, (gone, unresolved), mut me), cx| {
                // Jira failed (or rests): the PR lists still update below, and only they are
                // compared, never a ticket list that only looks empty.
                let jira_answered = match &assigned {
                    Some(Ok(_)) => true,
                    Some(Err(err)) => {
                        this.jira_failed(err);
                        false
                    }
                    None => this.jira.is_none(),
                };
                let assigned = assigned.and_then(Result::ok).unwrap_or_default();
                // A provider that failed would make its PRs look gone and later "new" again: keep
                // comparing against the last complete picture until every provider answers.
                let complete = mine.errors.is_empty() && reviewing.errors.is_empty();
                me.sort();
                me.dedup();
                this.my_names = me.clone();
                let now = chrono::Utc::now();
                this.reviewed.observe(mine.pull_requests.iter().chain(&reviewing.pull_requests), &me, now);
                if let Some(mentions) = mentions {
                    // The first check only takes stock: mentions from before Ultira ran are listed, not announced.
                    let events = mentions
                        .iter()
                        .map(|m| Event::Mentioned {
                            key: m.key.clone(),
                            summary: m.summary.clone(),
                            by: m.author.clone(),
                            comment: m.comment_id.clone(),
                            at: watch::parse_time(&m.created),
                        })
                        .collect();
                    let fresh = this.notified.take_new(events, now);
                    this.activity.add(fresh.iter().map(|e| entry(e, now)).collect());
                    if this.config.notifications && this.mentions_known {
                        this.notify_events(fresh, cx);
                    }
                    this.mentions_known = true;
                    this.mentions = mentions;
                }
                let mut snapshot = Snapshot::new(now, &assigned, &mine.pull_requests, &reviewing.pull_requests, &gone, &me).with_unresolved(unresolved, this.watch.as_ref());
                // Merged or declined here: yours, whatever the provider says (Bitbucket Server doesn't).
                for pr in snapshot.gone.values_mut().chain(snapshot.prs.values_mut()).filter(|p| this.closed_here.contains(&p.id)) {
                    pr.closed_by_me = true;
                }
                // The snapshot above is the raw answer; the screen keeps what failed providers had.
                mine.keep_failed_from(&this.mine);
                reviewing.keep_failed_from(&this.reviewing);
                this.mine = mine;
                this.reviewing = reviewing;
                this.overview_loaded = true;
                this.refresh_preview(cx);
                this.mark_synced(full);
                this.recheck_logins(cx);
                this.fetch_avatars(cx);
                this.load_pr_tickets(cx);
                if this.jira.is_some() && jira_answered {
                    // Jira didn't answer when it connected: who you are is still missing.
                    if this.me.is_none() {
                        this.identify(false, cx);
                    } else {
                        this.load_issues(cx);
                    }
                }
                if !complete && this.watch.is_some() {
                    return;
                }
                let snapshot = if jira_answered {
                    snapshot
                } else {
                    let Some(previous) = &this.watch else { return };
                    snapshot.keep_tickets_of(previous)
                };
                this.closed_here.retain(|id| !snapshot.gone.contains_key(id));
                if let Some(previous) = this.watch.replace(snapshot.clone()) {
                    // Record even with notifications off, so turning them on doesn't replay history.
                    let events = this.notified.take_new(watch::diff(&previous, &snapshot), now);
                    this.activity.add(events.iter().map(|e| entry(e, now)).collect());
                    this.note_departures(&events, gone, now);
                    // Once per PR, however many events it had.
                    let changed: std::collections::BTreeSet<String> = events.iter().filter_map(Event::pr).map(|pr| pr.id.clone()).collect();
                    for id in changed {
                        this.refresh_pr(&id, cx);
                    }
                    if this.config.notifications {
                        this.notify_events(events, cx);
                    }
                }
            },
        );
    }

    /// Keeps the PRs that left your lists for the "Recently closed" group and search.
    fn note_departures(&mut self, events: &[Event], gone: Vec<ultira_forge::PullRequest>, now: chrono::DateTime<chrono::Utc>) {
        let listed: Vec<&ultira_forge::PullRequest> = self.mine.pull_requests.iter().chain(&self.reviewing.pull_requests).collect();
        let open = listed.iter().filter(|pr| pr.state.is_open()).map(|pr| pr.identity()).collect();
        let prs: Vec<ultira_forge::PullRequest> = gone.into_iter().chain(listed.into_iter().cloned()).collect();
        self.closed.record(events, &prs, &open, now);
    }

    fn notify_events(&mut self, events: Vec<Event>, cx: &mut Context<Self>) {
        let events: Vec<Event> = events.into_iter().filter(|e| announced(e) && wanted(&self.config.notify, e)).collect();
        let extra = events.len().saturating_sub(MAX_PER_CHECK);
        for event in events.iter().take(MAX_PER_CHECK) {
            crate::sandbox::notify(cx, notification(event));
        }
        if extra > 0 {
            crate::sandbox::notify(cx, SystemNotification {
                tag: "summary".into(),
                title: format!("{extra} more updates").into(),
                body: "Open Ultira to see everything that changed.".into(),
                actions: Vec::new(),
            });
        }
    }

    /// Deep links: tickets and the PRs Ultira knows open in Ultira (a PR's ticket on request),
    /// other PRs in the browser. An agent's notification answers it (see `answer`).
    pub(crate) fn on_notification(&mut self, response: SystemNotificationResponse, cx: &mut Context<Self>) {
        match (Link::parse(&response.tag), response.action_id.as_deref()) {
            (Some(link @ (Link::Ask { .. } | Link::Agent(_))), Some(action)) => self.answer_from_notification(link, action, cx),
            (Some(Link::Ticket(key)), Some("jira")) => {
                if let Some(jira) = &self.jira {
                    crate::sandbox::open_url(cx, &jira.issue_url(&key));
                }
            }
            (Some(Link::Pr { ticket: Some(key), .. }), Some("ticket")) => {
                cx.activate(true);
                self.open_ticket(key, cx);
            }
            (Some(link), _) => {
                cx.activate(true);
                self.follow(link, cx);
            }
            (None, _) => {
                cx.activate(true);
                self.set_view(View::Home, cx);
            }
        }
    }

    /// Goes where a notification or an Activity entry leads.
    pub(crate) fn follow(&mut self, link: Link, cx: &mut Context<Self>) {
        match link {
            Link::Ticket(key) => self.open_ticket(key, cx),
            Link::Pr { url, .. } => {
                let known = self.known_prs().find(|p| p.url == url).cloned();
                match known {
                    Some(pr) => self.open_pr(&pr.identity(), None, cx),
                    None => crate::sandbox::open_url(cx, &url),
                }
            }
            Link::Agent(id) => match self.agents.iter().find(|a| a.session_id == id).cloned() {
                Some(agent) => self.open_agent(&agent, cx),
                None => self.set_view(View::Home, cx),
            },
            // Where it can be answered: its row, with the request and its buttons.
            Link::Ask { session, .. } => match self.agents.iter().find(|a| a.session_id == session).cloned() {
                Some(agent) => self.show_agent(&agent, cx),
                None => self.set_view(View::Home, cx),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use ultira_atlassian::NotifyKinds;

    use super::{Link, announced, entry, in_bundle, notification, wanted};
    use crate::watch::{Event, Left, PrSnapshot};

    #[test]
    fn kinds_switch_off_one_by_one() {
        let kinds = NotifyKinds { assigned: false, ..NotifyKinds::default() };
        let assigned = Event::Assigned { key: "PAY-330".into(), summary: "Incident".into(), updated: None };
        let mention = Event::Mentioned { key: "PAY-311".into(), summary: "Retries".into(), by: "Priya".into(), comment: "1".into(), at: None };
        assert!(!wanted(&kinds, &assigned));
        assert!(wanted(&kinds, &mention));
        assert!(wanted(&NotifyKinds::default(), &assigned));
    }

    #[test]
    fn a_pr_leaving_your_queue_notifies_only_when_it_concerns_you() {
        let pr = ultira_forge::PullRequest {
            provider: ultira_forge::Provider::BitbucketCloud,
            repo: "acme/web-shop".into(),
            number: 84,
            title: "SHOP-137 Share a wishlist".into(),
            description: String::new(),
            linked_issues: Vec::new(),
            state: ultira_forge::PrState::Merged,
            author: "Alex Kim".into(),
            author_avatar: None,
            source_branch: None,
            target_branch: None,
            url: "https://bitbucket.org/acme/web-shop/pull-requests/84".into(),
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
        let left = |why: Left, pending: bool| Event::LeftQueue { pr: PrSnapshot::of(&pr, true, &[]), why, pending };
        assert!(announced(&left(Left::Removed, false)));
        assert!(announced(&left(Left::Declined, true)));
        assert!(!announced(&left(Left::Declined, false)));
        assert!(!announced(&left(Left::Merged, true)), "logged in Activity only");
        assert!(!announced(&left(Left::Reviewed(ultira_forge::Review::Approved), false)));
        // What you did yourself is noted, read, and never announced.
        let yours = |event: Event| (announced(&event), entry(&event, chrono::Utc::now()).read, notification(&event).title.to_string());
        let mut snapshot = PrSnapshot::of(&pr, false, &[]);
        assert_eq!(yours(Event::Merged(snapshot.clone())), (true, false, "Pull request merged".into()));
        snapshot.closed_by_me = true;
        assert_eq!(yours(Event::Merged(snapshot.clone())), (false, true, "You merged it".into()));
        assert_eq!(yours(Event::LeftQueue { pr: snapshot, why: Left::Declined, pending: true }), (false, true, "You declined it".into()));
    }

    #[test]
    fn only_a_bundled_app_can_notify() {
        assert!(in_bundle(Path::new("/Applications/Ultira.app/Contents/MacOS/ultira")));
        assert!(!in_bundle(Path::new("/Users/sam/ultira/target/debug/ultira")));
    }

    #[test]
    fn links_survive_the_tag_round_trip() {
        for link in [
            Link::Ticket("ABC-1".into()),
            Link::Pr { url: "https://bitbucket.org/ws/r/pull-requests/7".into(), ticket: Some("ABC-1".into()) },
            Link::Pr { url: "https://github.com/o/r/pull/3".into(), ticket: None },
            Link::Agent("f0dd25de-5a36".into()),
            Link::Ask { session: "f0dd25de-5a36".into(), ask: 7 },
        ] {
            assert_eq!(Link::parse(&link.tag()), Some(link));
        }
        assert_eq!(Link::parse("summary"), None);
        assert_eq!(Link::parse("ask|f0dd25de-5a36|seven"), None);
    }
}
