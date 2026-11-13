//! PRs that left your lists in the last week: merged, declined, or no longer asking for your
//! review. The providers' lists only hold open PRs, so without this a PR you were waiting on
//! vanished from the Pull requests page and from search the moment it closed.

use std::collections::BTreeSet;
use std::path::PathBuf;

use chrono::{DateTime, Duration, Utc};
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use crate::theme::px;
use serde_json::{Value, json};
use ultira_forge::{Forges, Found, PrState, Provider, PullRequest};

use crate::hub::Hub;
use crate::pulls::PrTab;
use crate::theme::{self, RED, TEXT, TEXT_FAINT, c};
use crate::ui::{self, TooltipText};
use crate::watch::{Event, Left};

/// How long a PR stays listed after it left.
const KEPT_DAYS: i64 = 7;

/// A PR that left your lists, as last seen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Departed {
    pub pr: PullRequest,
    /// Merged, declined or removed (a review of yours keeps it listed).
    pub why: Left,
    /// When Ultira noticed (Unix seconds).
    pub at: i64,
    /// One of your own PRs, else a review request.
    pub mine: bool,
}

impl Departed {
    /// The row's pill: what became of it.
    fn label(&self) -> (&'static str, u32) {
        match self.why {
            Left::Merged => ("Merged", theme::VIOLET),
            Left::Declined => ("Declined", RED),
            _ => ("Review removed", TEXT_FAINT),
        }
    }
}

/// The week's departed PRs (persisted), newest first.
#[derive(Debug, Default)]
pub(crate) struct Closed {
    path: Option<PathBuf>,
    pub prs: Vec<Departed>,
}

impl Closed {
    pub fn load() -> Self {
        let (path, value) = crate::watch::load("closed.json");
        let prs = value.as_array().into_iter().flatten().filter_map(from_json).collect();
        let mut closed = Closed { path, prs };
        closed.prune(|_| false, Utc::now());
        closed
    }

    pub fn get(&self, id: &str) -> Option<&Departed> {
        self.prs.iter().find(|d| d.pr.identity() == id)
    }

    /// Takes a fresher copy of a departed PR, without saving it.
    fn update(&mut self, pr: PullRequest) {
        if let Some(departed) = self.prs.iter_mut().find(|d| d.pr.identity() == pr.identity()) {
            departed.pr = pr;
        }
    }

    /// Notes the PRs `events` say were merged, declined or taken off your queue, from their
    /// latest copies in `prs`, and forgets those `listed` again (a review re-requested).
    pub fn record(&mut self, events: &[Event], prs: &[PullRequest], listed: &BTreeSet<String>, now: DateTime<Utc>) {
        let before = self.prs.clone();
        // Fresher copies of those noted before: a PR whose review was taken off you merges later.
        for departed in &mut self.prs {
            if let Some(pr) = prs.iter().find(|p| p.details && p.identity() == departed.pr.identity()) {
                departed.pr = pr.clone();
            }
        }
        for event in events {
            let (snapshot, why, mine) = match event {
                Event::Merged(pr) => (pr, Left::Merged, true),
                Event::Declined(pr) => (pr, Left::Declined, true),
                Event::LeftQueue { pr, why: why @ (Left::Merged | Left::Declined | Left::Removed), .. } => (pr, *why, false),
                _ => continue,
            };
            let Some(pr) = prs.iter().find(|p| p.identity() == snapshot.id) else { continue };
            self.prs.retain(|d| d.pr.identity() != snapshot.id);
            self.prs.push(Departed { pr: pr.clone(), why, at: now.timestamp(), mine });
        }
        self.prune(|id| listed.contains(id), now);
        if self.prs != before {
            self.save();
        }
    }

    /// Drops what is listed again or older than a week, newest first.
    fn prune(&mut self, listed: impl Fn(&str) -> bool, now: DateTime<Utc>) {
        let cutoff = (now - Duration::days(KEPT_DAYS)).timestamp();
        self.prs.retain(|d| d.at >= cutoff && !listed(&d.pr.identity()));
        self.prs.sort_by_key(|d| std::cmp::Reverse(d.at));
    }

    fn save(&self) {
        crate::watch::save(self.path.as_ref(), &Value::Array(self.prs.iter().map(to_json).collect()));
    }
}

/// What a lookup finds of the PRs in `before` that neither `mine` nor `reviewing` lists any
/// more, by their providers that answered: merged or declined ones, and open ones that no
/// longer name you (`me`) as a reviewer; then those whose lookup failed, to ask again. Open ones
/// that still name you just fell out of a list (a project no longer scanned), and with your
/// names unknown nobody can tell.
pub(crate) fn look_up_gone(forges: &Forges, before: Vec<PullRequest>, mine: &Found, reviewing: &Found, me: &[String]) -> (Vec<PullRequest>, Vec<PullRequest>) {
    let mut seen: BTreeSet<String> = mine.pull_requests.iter().chain(&reviewing.pull_requests).map(PullRequest::identity).collect();
    let answered = |p: Provider| !mine.failed.contains(&p) && !reviewing.failed.contains(&p);
    let pull_requests = before
        .into_iter()
        .filter(|pr| pr.state.is_open() && answered(pr.provider) && seen.insert(pr.identity()))
        // Cleared so a successful lookup can be told from details fetched earlier.
        .map(|pr| PullRequest { details: false, ..pr })
        .collect();
    let mut gone = Found { pull_requests, ..Found::default() };
    if gone.pull_requests.is_empty() {
        return (Vec::new(), Vec::new());
    }
    forges.enrich(&mut gone);
    let (mut found, failed): (Vec<PullRequest>, Vec<PullRequest>) = gone.pull_requests.into_iter().partition(|pr| pr.details);
    found.retain(|pr| !pr.state.is_open() || (!me.is_empty() && pr.my_review(me).is_none()));
    (found, failed)
}

impl Hub {
    /// The departed PRs a tab of the Pull requests page lists, matching the list's search.
    pub(crate) fn departed(&self, tab: PrTab, query: &str) -> Vec<&Departed> {
        let mine = match tab {
            PrTab::Mine => true,
            PrTab::Reviewing => false,
            PrTab::Ticket => return Vec::new(),
        };
        self.closed.prs.iter().filter(|d| d.mine == mine && crate::pulls::pr_matches_text(&d.pr, query)).collect()
    }

    /// The rows j/k walk on the Pull requests page, in order: the list's, then those of
    /// "Recently closed" (walking onto one opens the group).
    pub(crate) fn pr_rows(&self, cx: &App) -> Vec<String> {
        let mut rows: Vec<String> = self.shown_prs(cx).iter().map(PullRequest::identity).collect();
        if self.pr_filters.of(self.pr_tab).filter == crate::pulls::PrFilter::All {
            let query = self.pr_search.read(cx).value().trim().to_lowercase();
            rows.extend(self.departed(self.pr_tab, &query).iter().map(|d| d.pr.identity()));
        }
        rows
    }

    /// Opens the "Recently closed" group on the departed PR `id`. One an earlier session saved
    /// has no details (reviewers, builds): they are fetched for its preview.
    pub(crate) fn show_departed(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(departed) = self.closed.get(id) else { return };
        self.closed_open = true;
        if departed.pr.details {
            return;
        }
        let mut found = Found { pull_requests: vec![departed.pr.clone()], ..Found::default() };
        let forges = self.forges.clone();
        self.background(
            cx,
            move || {
                forges.enrich(&mut found);
                found.pull_requests.pop().filter(|pr| pr.details)
            },
            |this, pr, _| {
                if let Some(pr) = pr {
                    this.closed.update(pr);
                }
            },
        );
    }

    /// The "Recently closed" group under a PR list: collapsed to its heading unless opened, or
    /// while the search matches some of it.
    pub(crate) fn render_closed(&self, tab: PrTab, query: &str, cx: &mut Context<Self>) -> Option<AnyElement> {
        let departed = self.departed(tab, query);
        if departed.is_empty() {
            return None;
        }
        let open = self.closed_open || !query.is_empty();
        let why = if tab == PrTab::Mine {
            "Your pull requests merged or declined in the last 7 days"
        } else {
            "Merged, declined or no longer asking for your review, in the last 7 days"
        };
        let header = h_flex()
            .id("closed-header")
            .px_5()
            .pt_3()
            .pb_1()
            .gap_2()
            .border_t_1()
            .border_color(c(theme::BORDER_SUBTLE))
            .text_size(px(12.))
            .font_medium()
            .text_color(c(TEXT_FAINT))
            .cursor_pointer()
            .hover(|el| el.text_color(c(TEXT)))
            .tooltip_text(why)
            .on_click(cx.listener(|this, _, _, cx| {
                this.closed_open = !this.closed_open;
                cx.notify();
            }))
            .child(Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight }).xsmall())
            .child("RECENTLY CLOSED")
            .child(departed.len().to_string());
        let cursor = self.pr_cursor.as_deref();
        let rows = departed.into_iter().enumerate().map(|(i, d)| {
            let id = d.pr.identity();
            let (label, hex) = d.label();
            let at = DateTime::from_timestamp(d.at, 0).map(|t| crate::tickets::ago(&t.to_rfc3339())).unwrap_or_default();
            let details = format!("#{}  ·  {}  ·  {} {at}", d.pr.number, d.pr.repo, label.to_lowercase());
            let selected = cursor == Some(id.as_str()) || self.pr_preview.as_deref() == Some(id.as_str());
            ui::table_row(("closed", i), false)
                .py_2()
                .when(selected, |el| el.bg(c(theme::SELECTED)))
                .child(ui::icon_tile(crate::details::pr_icon(d.pr.state), crate::details::pr_hex(d.pr.state), 34.).opacity(0.7))
                .child(ui::avatar_img(&d.pr.author, d.pr.author_avatar.as_deref(), 26.))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(ui::truncated(d.pr.title.clone()).text_size(px(15.)).text_color(c(theme::TEXT_MUTED)))
                        .child(ui::truncated(details).text_size(px(13.)).text_color(c(TEXT_FAINT))),
                )
                .child(ui::pill(label, hex))
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    if this.click_pr_row(id.clone(), event.click_count(), false, window, cx) {
                        this.show_departed(&id, cx);
                        this.pr_cursor = Some(id.clone());
                        this.preview_pr(id.clone(), cx);
                    }
                }))
        });
        Some(v_flex().child(header).when(open, |el| el.children(rows)).into_any_element())
    }
}

fn to_json(d: &Departed) -> Value {
    let pr = &d.pr;
    json!({
        "provider": format!("{:?}", pr.provider), "repo": pr.repo, "number": pr.number, "title": pr.title,
        "state": pr.state.label(), "author": pr.author, "author_avatar": pr.author_avatar,
        "source_branch": pr.source_branch, "target_branch": pr.target_branch, "url": pr.url, "updated": pr.updated,
        "why": match d.why { Left::Merged => "merged", Left::Declined => "declined", _ => "removed" },
        "at": d.at, "mine": d.mine,
    })
}

/// A departed PR as saved: the list data, without details (they would be a week old).
fn from_json(v: &Value) -> Option<Departed> {
    let text = |key: &str| v[key].as_str().map(str::to_string);
    let pr = PullRequest {
        provider: match v["provider"].as_str()? {
            "BitbucketCloud" => Provider::BitbucketCloud,
            "BitbucketServer" => Provider::BitbucketServer,
            "GitHub" => Provider::GitHub,
            _ => return None,
        },
        repo: text("repo")?,
        number: v["number"].as_u64()?,
        title: text("title").unwrap_or_default(),
        description: String::new(),
        linked_issues: Vec::new(),
        state: [PrState::Open, PrState::Draft, PrState::Merged, PrState::Declined].into_iter().find(|s| v["state"].as_str() == Some(s.label()))?,
        author: text("author").unwrap_or_default(),
        author_avatar: text("author_avatar"),
        source_branch: text("source_branch"),
        target_branch: text("target_branch"),
        url: text("url")?,
        updated: text("updated").unwrap_or_default(),
        details: false,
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
    let why = match v["why"].as_str()? {
        "merged" => Left::Merged,
        "declined" => Left::Declined,
        "removed" => Left::Removed,
        _ => return None,
    };
    Some(Departed { pr, why, at: v["at"].as_i64()?, mine: v["mine"].as_bool().unwrap_or(false) })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use chrono::{Duration, Utc};
    use ultira_forge::{PrState, Provider, PullRequest, Review};

    use super::{Closed, Departed, from_json, to_json};
    use crate::watch::{Event, Left, PrSnapshot};

    fn pr(number: u64) -> PullRequest {
        PullRequest {
            provider: Provider::BitbucketCloud,
            repo: "acme/web-shop".into(),
            number,
            title: format!("SHOP-{number} thing"),
            description: String::new(),
            linked_issues: Vec::new(),
            state: PrState::Merged,
            author: "Alex Kim".into(),
            author_avatar: None,
            source_branch: Some("feature".into()),
            target_branch: Some("main".into()),
            url: format!("https://bitbucket.org/acme/web-shop/pull-requests/{number}"),
            updated: "2026-11-10T11:00:00+00:00".into(),
            details: false,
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
        }
    }

    fn left(pr: &PullRequest, why: Left) -> Event {
        let me = ["Sam Rivera".to_string()];
        Event::LeftQueue { pr: PrSnapshot::of(pr, true, &me), why, pending: true }
    }

    #[test]
    fn keeps_a_week_of_departures_newest_first_and_drops_what_is_listed_again() {
        let now = Utc::now();
        let mut closed = Closed::default();
        closed.record(&[left(&pr(84), Left::Merged)], &[pr(84)], &BTreeSet::new(), now - Duration::days(8));
        closed.record(&[left(&pr(88), Left::Removed), left(&pr(89), Left::Reviewed(Review::Approved))], &[pr(88), pr(89)], &BTreeSet::new(), now - Duration::hours(1));
        closed.record(&[left(&pr(59), Left::Declined)], &[pr(59)], &BTreeSet::new(), now);
        let numbers = |c: &Closed| c.prs.iter().map(|d| d.pr.number).collect::<Vec<_>>();
        assert_eq!(numbers(&closed), [59, 88], "a week old is gone, a review of yours isn't a departure");
        closed.record(&[], &[], &BTreeSet::from([pr(88).identity()]), now);
        assert_eq!(numbers(&closed), [59], "asked for your review again");
    }

    #[test]
    fn a_removed_review_takes_the_fate_of_its_pr() {
        let now = Utc::now();
        let mut closed = Closed::default();
        let open = PullRequest { state: PrState::Open, details: true, ..pr(59) };
        closed.record(&[left(&open, Left::Removed)], std::slice::from_ref(&open), &BTreeSet::new(), now);
        // A later check looked it up again: merged since. Branch pills and Cmd-K go by this copy.
        let merged = PullRequest { state: PrState::Merged, details: true, ..pr(59) };
        closed.record(&[], &[merged], &BTreeSet::new(), now);
        assert_eq!((closed.prs[0].pr.state, closed.prs[0].why), (PrState::Merged, Left::Removed));
    }

    #[test]
    fn a_departure_survives_the_round_trip() {
        let departed = Departed { pr: pr(84), why: Left::Removed, at: 1_700_000_000, mine: false };
        assert_eq!(from_json(&to_json(&departed)), Some(departed));
    }
}
