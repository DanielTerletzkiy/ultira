//! Native notifications for what changed since the last check: new assignments, review requests,
//! approvals, requested changes, builds, merges and comments. Every notification deep-links:
//! clicking a ticket opens it in Ultira, PR notifications open the PR (or its ticket).
//!
//! macOS only delivers notifications to apps launched from a bundle (`scripts/bundle-macos.sh`);
//! under `cargo run` GPUI turns them into no-ops.

use std::time::Duration;

use gpui_kit::*;
use ultira_atlassian::IssueQuery;
use ultira_forge::Query;

use crate::hub::{Hub, View};
use crate::watch::{self, Event, PrSnapshot, Snapshot};

const CHECK_EVERY: Duration = Duration::from_secs(3 * 60);
const MAX_PER_CHECK: usize = 5;

/// Where a notification leads; encoded in the notification tag so it survives the round trip.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Link {
    Ticket(String),
    Pr { url: String, ticket: Option<String> },
}

impl Link {
    fn tag(&self) -> String {
        match self {
            Link::Ticket(key) => format!("ticket|{key}"),
            Link::Pr { url, ticket } => format!("pr|{}|{url}", ticket.clone().unwrap_or_default()),
        }
    }

    fn parse(tag: &str) -> Option<Link> {
        let mut parts = tag.splitn(3, '|');
        match (parts.next()?, parts.next()?, parts.next()) {
            ("ticket", key, None) => Some(Link::Ticket(key.to_string())),
            ("pr", ticket, Some(url)) => Some(Link::Pr { url: url.to_string(), ticket: (!ticket.is_empty()).then(|| ticket.to_string()) }),
            _ => None,
        }
    }
}

fn action(id: &str, label: &str) -> SystemNotificationAction {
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
        Event::Assigned { key, summary } => SystemNotification {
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
        Event::Merged(pr) => pr_note(pr, "Pull request merged".into()),
        Event::Declined(pr) => pr_note(pr, "Pull request declined".into()),
        Event::Comments { pr, new } => pr_note(pr, format!("{new} new comment{}", if *new == 1 { "" } else { "s" })),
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
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(CHECK_EVERY).await;
                if this.update(cx, |this, cx| this.check_for_changes(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Refreshes assigned tickets and PRs, then notifies about differences to the last check.
    pub(crate) fn check_for_changes(&mut self, cx: &mut Context<Self>) {
        let jira = self.jira.clone();
        let forges = self.forges.clone();
        let repos = self.repos(None);
        self.background(
            cx,
            move || {
                let assigned = jira.and_then(|j| j.search(IssueQuery::Assigned.jql(), 100).ok());
                let (mut mine, mut reviewing) = (forges.find(&Query::Mine, &repos), forges.find(&Query::Reviewing, &repos));
                forges.enrich(&mut mine);
                forges.enrich(&mut reviewing);
                (assigned, mine, reviewing)
            },
            |this, (assigned, mine, reviewing), cx| {
                // A failed lookup must not look like "everything disappeared" next time.
                let assigned = match assigned {
                    Some(list) => list,
                    None => return,
                };
                let snapshot = Snapshot::new(&assigned, &mine.pull_requests, &reviewing.pull_requests);
                this.mine = mine;
                this.reviewing = reviewing;
                this.fetch_avatars(cx);
                if this.jira.is_some() {
                    this.load_issues(cx);
                }
                if let Some(previous) = this.watch.replace(snapshot.clone())
                    && this.config.notifications
                {
                    this.notify_events(watch::diff(&previous, &snapshot), cx);
                }
            },
        );
    }

    fn notify_events(&mut self, events: Vec<Event>, cx: &mut Context<Self>) {
        let extra = events.len().saturating_sub(MAX_PER_CHECK);
        for event in events.iter().take(MAX_PER_CHECK) {
            cx.show_system_notification(notification(event));
        }
        if extra > 0 {
            cx.show_system_notification(SystemNotification {
                tag: "summary".into(),
                title: format!("{extra} more updates").into(),
                body: "Open Ultira to see everything that changed.".into(),
                actions: Vec::new(),
            });
        }
    }

    /// Deep links: tickets open in Ultira, PRs in the browser (or their ticket in Ultira).
    fn on_notification(&mut self, response: SystemNotificationResponse, cx: &mut Context<Self>) {
        match (Link::parse(&response.tag), response.action_id.as_deref()) {
            (Some(Link::Ticket(key)), Some("jira")) => {
                if let Some(jira) = &self.jira {
                    cx.open_url(&jira.issue_url(&key));
                }
            }
            (Some(Link::Ticket(key)), _) | (Some(Link::Pr { ticket: Some(key), .. }), Some("ticket")) => {
                cx.activate(true);
                self.open_ticket(key, cx);
            }
            (Some(Link::Pr { url, .. }), _) => cx.open_url(&url),
            (None, _) => {
                cx.activate(true);
                self.set_view(View::Home, cx);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Link;

    #[test]
    fn links_survive_the_tag_round_trip() {
        for link in [
            Link::Ticket("ABC-1".into()),
            Link::Pr { url: "https://bitbucket.org/ws/r/pull-requests/7".into(), ticket: Some("ABC-1".into()) },
            Link::Pr { url: "https://github.com/o/r/pull/3".into(), ticket: None },
        ] {
            assert_eq!(Link::parse(&link.tag()), Some(link));
        }
        assert_eq!(Link::parse("summary"), None);
    }
}
