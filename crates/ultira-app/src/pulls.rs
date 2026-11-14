//! Pull requests: provider connections, lookups (ticket / mine / reviewing, kept fresh in the
//! background) and the Pull Requests page.

use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::{ContextMenuExt, DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_kit::component::{Icon, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use crate::theme::px;
use ultira_agents::State;
use ultira_atlassian::{load_secret, secret};
use ultira_forge::{BitbucketCloud, BitbucketServer, BuildState, CheckKind, CheckStatus, Forges, Found, GitHub, MergeCheck, MergeChecks, MergeRefused, MergeStrategy, PrState, Provider, PullRequest, Query, Queue, RepoRef, Review, Standing, dev_status};
use ultira_git::{Plan, Switching};

use crate::confirm::Confirm;
use crate::details::{pr_hex, pr_icon};
use crate::hub::{Hub, View};
use crate::projects::short_home;
use crate::scan;
use crate::shell::{page_body, page_header};
use crate::theme::{self, GREEN, RED, TEXT, TEXT_FAINT, TEXT_MUTED, c};
use crate::tickets::ago;
use crate::toast::{ToastAction, ToastKind};
use crate::ui::{self, TooltipText};

/// Comments the preview pane lists, newest first.
const PREVIEW_COMMENTS: usize = 5;

/// A PR's latest comments as the preview pane has them.
#[derive(Default)]
pub(crate) struct Comments {
    /// The PR's update time and comment count they were asked for: when either moves, they are
    /// asked for again. `None`: asked for again whatever the PR says (see [`Hub::refresh_pr`]).
    version: Option<(String, Option<u32>)>,
    /// The last list that came in, newest first; it stays while a newer one loads.
    list: Option<Vec<ultira_forge::Comment>>,
    /// Why the last fetch failed; the list, if any, is from before it.
    error: Option<String>,
    /// The fetch whose answer counts (its [`Hub::prs_request`] number): an earlier one that
    /// answers late has older comments.
    loading: Option<u32>,
}

impl Comments {
    /// The comments shown, newest first (none before the first list comes in).
    pub(crate) fn shown(&self) -> &[ultira_forge::Comment] {
        self.list.as_deref().unwrap_or_default()
    }

    /// A comment of yours just posted, listed until the next fetch has it.
    pub(crate) fn add_posted(&mut self, comment: ultira_forge::Comment) {
        if let Some(list) = self.list.as_mut() {
            list.insert(0, comment);
        }
    }
}

/// Every PR for a ticket: a search of repos with a branch for it, your own PRs for it in any
/// state (merged ones lose their branch), and Jira's development panel; with details.
pub(crate) fn find_ticket_prs(jira: Option<&ultira_atlassian::Jira>, forges: &Forges, issue_id: &str, key: &str, repos: &[RepoRef], all_repos: &[RepoRef]) -> Found {
    let mut found = forges.find(&Query::Issue(key.to_string()), repos);
    let mine = forges.find(&Query::MineFor(key.to_string()), all_repos);
    found.merge(mine.pull_requests);
    found.errors.extend(mine.errors);
    found.failed.extend(mine.failed);
    if let Some(jira) = jira {
        for app in dev_status::APPLICATION_TYPES {
            if let Ok(response) = jira.get_json(&dev_status::path(issue_id, app)) {
                found.merge(dev_status::parse(&response));
            }
        }
    }
    found.sort();
    forges.enrich(&mut found);
    found
}

/// Quick filters over the PR list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PrFilter {
    #[default]
    All,
    Ready,
    Blocked,
    ChangesRequested,
    BuildFailing,
    OpenTasks,
}

impl PrFilter {
    /// The chips a tab offers. Review requests go without Ready and Blocked: those say where a PR
    /// stands for its author, and where it stands for you is its group.
    fn chips(tab: PrTab) -> &'static [PrFilter] {
        match tab {
            PrTab::Reviewing => &[PrFilter::All, PrFilter::ChangesRequested, PrFilter::BuildFailing, PrFilter::OpenTasks],
            PrTab::Mine | PrTab::Ticket => &[PrFilter::All, PrFilter::Ready, PrFilter::Blocked, PrFilter::ChangesRequested, PrFilter::BuildFailing, PrFilter::OpenTasks],
        }
    }

    /// The tab's next chip (F on the PR page).
    pub(crate) fn next(self, tab: PrTab) -> Self {
        let chips = Self::chips(tab);
        let i = chips.iter().position(|f| *f == self).unwrap_or(0);
        chips[(i + 1) % chips.len()]
    }

    fn label(self) -> &'static str {
        match self {
            PrFilter::All => "All",
            PrFilter::Ready => "Ready to merge",
            PrFilter::Blocked => "Blocked",
            PrFilter::ChangesRequested => "Changes requested",
            PrFilter::BuildFailing => "Build failing",
            PrFilter::OpenTasks => "Open tasks",
        }
    }

    /// `review`: where `pr` stands for you when it asks for your review. Its badge says that
    /// instead of Ready or Blocked, so those chips leave it out (the Ticket tab lists both kinds).
    fn matches(self, pr: &PullRequest, review: Option<Queue>) -> bool {
        match self {
            PrFilter::All => true,
            PrFilter::Ready => review.is_none() && pr.standing() == Standing::Ready,
            PrFilter::Blocked => review.is_none() && pr.standing() == Standing::Blocked,
            PrFilter::ChangesRequested => pr.reviewers.iter().any(|r| r.review == Review::ChangesRequested),
            PrFilter::BuildFailing => pr.build.is_some_and(|b| b.state == BuildState::Failed),
            PrFilter::OpenTasks => pr.tasks.is_some_and(|t| t.open > 0),
        }
    }
}

/// What narrows one PR tab's list. Every tab keeps its own, so Hide drafts or a chip picked on
/// one list never hides rows of another (your own failing draft, say).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Narrowing {
    pub(crate) filter: PrFilter,
    pub(crate) hide_drafts: bool,
}

impl Narrowing {
    fn keeps(self, pr: &PullRequest, review: Option<Queue>) -> bool {
        self.filter.matches(pr, review) && !(self.hide_drafts && pr.state == PrState::Draft)
    }

    /// "the “Blocked” filter and Hide drafts": what leaves rows out.
    fn names(self) -> String {
        let filter = (self.filter != PrFilter::All).then(|| format!("the “{}” filter", self.filter.label()));
        [filter, self.hide_drafts.then(|| "Hide drafts".to_string())].into_iter().flatten().collect::<Vec<_>>().join(" and ")
    }
}

/// Each PR tab's [`Narrowing`].
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct PrFilters {
    reviewing: Narrowing,
    mine: Narrowing,
    ticket: Narrowing,
}

impl PrFilters {
    pub(crate) fn of(&self, tab: PrTab) -> Narrowing {
        match tab {
            PrTab::Reviewing => self.reviewing,
            PrTab::Mine => self.mine,
            PrTab::Ticket => self.ticket,
        }
    }

    pub(crate) fn of_mut(&mut self, tab: PrTab) -> &mut Narrowing {
        match tab {
            PrTab::Reviewing => &mut self.reviewing,
            PrTab::Mine => &mut self.mine,
            PrTab::Ticket => &mut self.ticket,
        }
    }
}

/// PR list order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrSort {
    /// Most recently updated first.
    Updated,
    /// Least recently updated first: what has waited longest.
    WaitingLongest,
    /// Most pressing first (blocked, then ready, then waiting), then by the ticket's priority.
    Priority,
}

/// Free-text match on title, repository, branches and author, words in any order (see
/// [`crate::matcher`]), or the number (`#87` only that).
pub(crate) fn pr_matches_text(pr: &PullRequest, query: &str) -> bool {
    if let Some(number) = query.strip_prefix('#') {
        return number == pr.number.to_string();
    }
    let fields: Vec<&str> = [Some(pr.title.as_str()), Some(pr.repo.as_str()), pr.source_branch.as_deref(), pr.target_branch.as_deref(), Some(pr.author.as_str())].into_iter().flatten().collect();
    crate::matcher::score(query, &fields).is_some() || query == pr.number.to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrTab {
    /// PRs for [`Hub::pr_ticket`] (Jira's development panel + repo search).
    Ticket,
    Mine,
    Reviewing,
}

/// Outcome of connecting one provider, shown in Settings.
#[derive(Debug, Clone)]
pub struct ForgeStatus {
    pub provider: Provider,
    pub message: String,
    pub ok: bool,
    /// When its review requests last came in complete ("updated 12 s ago").
    pub synced: Option<Instant>,
}

/// Screenshot demos must not hit real accounts.
pub(crate) fn demo_mode() -> bool {
    cfg!(feature = "screenshot") && std::env::var_os("ULTIRA_DEMO_ISSUE").is_some()
}

/// Every configured provider's client with its login checked. A provider that didn't answer
/// (rate limit, outage) is kept, so every refresh asks again and the lists say it's missing
/// instead of "no provider"; only rejected credentials drop it.
fn check_logins(config: &ultira_atlassian::Config) -> (Forges, Vec<ForgeStatus>) {
    let mut forges = Forges::default();
    let mut status = Vec::new();
    let mut report = |provider: Provider, result: anyhow::Result<String>| match result {
        Ok(name) => {
            status.push(ForgeStatus { provider, message: format!("Connected as {name}"), ok: true, synced: None });
            true
        }
        Err(err) => {
            let rejected = err.downcast_ref::<ultira_forge::Rejected>().is_some();
            let message = if rejected { format!("{} doesn't accept the saved token any more (401): paste a new one", provider.label()) } else { format!("{err:#}") };
            status.push(ForgeStatus { provider, message, ok: false, synced: None });
            !rejected
        }
    };
    if let Some(login) = &config.bitbucket_cloud_login
        && let Some(token) = load_secret(&secret::bitbucket_cloud(login))
    {
        let client = Arc::new(BitbucketCloud::new(login, &token));
        if report(Provider::BitbucketCloud, client.me().map(|(_, name)| name)) {
            forges.bitbucket_cloud = Some(client);
        }
    }
    if let Some(url) = &config.bitbucket_server_url
        && let Some(token) = load_secret(&secret::bitbucket_server(url))
    {
        let client = Arc::new(BitbucketServer::new(url, &token));
        if report(Provider::BitbucketServer, client.me().map(|_| client.host().to_string())) {
            forges.bitbucket_server = Some(client);
        }
    }
    let github = match load_secret(secret::GITHUB) {
        Some(token) => Some((GitHub::new(&token), "")),
        None if config.github_use_gh => GitHub::from_gh_cli().map(|g| (g, " (gh CLI)")),
        None => None,
    };
    if let Some((client, via)) = github {
        let client = Arc::new(client);
        if report(Provider::GitHub, client.me().map(|login| format!("{login}{via}"))) {
            forges.github = Some(client);
        }
    }
    (forges, status)
}

/// Logs in with credentials typed in Settings, before they are saved: who they belong to.
/// `login` is the Bitbucket Cloud email or the Bitbucket Server URL.
pub(crate) fn try_login(provider: Provider, login: &str, token: &str) -> anyhow::Result<String> {
    match provider {
        Provider::BitbucketCloud => BitbucketCloud::new(login, token).me().map(|(_, name)| name),
        Provider::BitbucketServer => {
            let client = BitbucketServer::new(login, token);
            client.me().map(|_| client.host().to_string())
        }
        Provider::GitHub => GitHub::new(token).me(),
    }
}

impl Hub {
    /// (Re)builds every provider client from config + keychain (+ `gh`), checking each login.
    pub(crate) fn connect_forges(&mut self, cx: &mut Context<Self>) {
        if demo_mode() {
            return;
        }
        let config = self.config.clone();
        self.background(
            cx,
            move || check_logins(&config),
            |this, (forges, mut status), cx| {
                this.forges = forges;
                for s in &mut status {
                    s.synced = this.forge_status.iter().find(|old| old.provider == s.provider).and_then(|old| old.synced);
                }
                this.forge_status = status;
                this.forges_checked = true;
                this.load_pr_overview(cx);
                this.load_prs(cx);
            },
        );
    }

    /// A provider kept after a failed login check is checked again once its lists answer, so
    /// Settings and the PR page don't keep reporting the rate limit or outage it started with.
    pub(crate) fn recheck_logins(&mut self, cx: &mut Context<Self>) {
        let answered = |p: &Provider| self.forges.supports(*p) && !self.mine.failed.contains(p) && !self.reviewing.failed.contains(p);
        if !self.forge_status.iter().any(|s| !s.ok && answered(&s.provider)) {
            return;
        }
        let config = self.config.clone();
        self.background(cx, move || check_logins(&config).1, |this, status, cx| {
            // Only settle what still fails: a reconnect from Settings meanwhile has the last word.
            for fresh in status {
                if let Some(s) = this.forge_status.iter_mut().find(|s| s.provider == fresh.provider && !s.ok) {
                    *s = ForgeStatus { synced: s.synced, ..fresh };
                }
            }
            cx.notify();
        });
    }

    /// Remotes of the scanned projects; with `issue_key`, only projects that have a branch for it.
    pub(crate) fn repos(&self, issue_key: Option<&str>) -> Vec<RepoRef> {
        let server_host = self.forges.bitbucket_server.as_ref().map(|s| s.host().to_string());
        let mut repos: Vec<RepoRef> = self
            .projects
            .iter()
            .filter(|p| issue_key.is_none_or(|k| p.has_branch_for(k)))
            .filter_map(|p| p.status.as_ref()?.remote_url.as_deref())
            .filter_map(|url| RepoRef::parse(url, server_host.as_deref()))
            .collect();
        repos.sort_by_key(RepoRef::full_name);
        repos.dedup();
        repos
    }

    pub(crate) fn set_pr_tab(&mut self, tab: PrTab, cx: &mut Context<Self>) {
        self.pr_tab = tab;
        self.pr_cursor = None;
        // The keys act on the preview: not on a PR this tab doesn't list.
        if self.pr_preview.as_ref().is_some_and(|id| !self.prs_for(tab).pull_requests.iter().any(|p| &p.identity() == id)) {
            self.pr_preview = None;
        }
        cx.notify();
    }

    /// The list a PR tab shows.
    pub(crate) fn prs_for(&self, tab: PrTab) -> Cow<'_, Found> {
        match tab {
            PrTab::Ticket => Cow::Owned(self.pr_ticket().map(|key| self.prs_for_ticket(&key)).unwrap_or_default()),
            PrTab::Mine => Cow::Borrowed(&self.mine),
            PrTab::Reviewing => Cow::Borrowed(&self.reviewing),
        }
    }

    /// The ticket the PR page's third tab is about: the one you work on, else the ticket whose
    /// page the Tickets view still shows (the tab names it).
    pub(crate) fn pr_ticket(&self) -> Option<String> {
        self.context.as_ref().map(|c| c.key.clone()).or_else(|| self.current_issue().filter(|_| self.ticket_open).map(|i| i.summary.key.clone()))
    }

    /// Every PR Ultira knows of: the tickets' lookups, yours and those waiting for your review,
    /// and those that left your lists this week.
    pub(crate) fn known_prs(&self) -> impl Iterator<Item = &PullRequest> {
        self.ticket_prs.values().chain([&self.mine, &self.reviewing]).flat_map(|f| f.pull_requests.iter()).chain(self.closed.prs.iter().map(|d| &d.pr))
    }

    /// Every known PR for a ticket: its own lookup plus your open and review-requested PRs that
    /// mention it. Home, the ticket page, branch rows and the PR page all read this, so they agree.
    pub(crate) fn prs_for_ticket(&self, key: &str) -> Found {
        let mut found = Found::default();
        // The overview lists are refreshed most often: their copies win.
        found.merge([&self.mine, &self.reviewing].into_iter().flat_map(|f| f.pull_requests.iter()).filter(|pr| pr.mentions(key)).cloned());
        if let Some(own) = self.ticket_prs.get(key) {
            found.merge(own.pull_requests.iter().cloned());
            found.errors.clone_from(&own.errors);
            found.carried = own.carried;
        }
        found.sort();
        found
    }

    /// `found` (one of the overview lists) can be counted: it answered, and no provider is
    /// missing from it without its last PRs carried over (a partial count would pass for all).
    pub(crate) fn overview_known(&self, found: &Found) -> bool {
        self.overview_loaded && (found.errors.is_empty() || found.carried)
    }

    /// Where a PR you were asked to review stands for you.
    pub(crate) fn queue_of(&self, pr: &PullRequest) -> Queue {
        pr.queue(&self.me_names(), self.reviewed.commit(pr))
    }

    /// Where `pr` stands for you when it is one of your review requests, wherever it is listed;
    /// `None` for every other PR, which goes by where it stands for its author.
    pub(crate) fn review_of(&self, pr: &PullRequest) -> Option<Queue> {
        self.reviewing.pull_requests.iter().any(|p| p.identity() == pr.identity()).then(|| self.queue_of(pr))
    }

    /// The open review requests by queue (Needs you first), most recently updated first within
    /// each: one declined from Ultira leaves at once, not at the next check.
    pub(crate) fn review_queue(&self) -> Vec<(Queue, &PullRequest)> {
        let mut prs: Vec<(Queue, &PullRequest)> = self.reviewing.pull_requests.iter().filter(|pr| pr.state.is_open()).map(|pr| (self.queue_of(pr), pr)).collect();
        prs.sort_by(|(qa, a), (qb, b)| qa.cmp(qb).then_with(|| b.updated.cmp(&a.updated)));
        prs
    }

    /// Review requests that are your turn: not reviewed yet, or commits came in since you did.
    pub(crate) fn needing_review(&self) -> Vec<&PullRequest> {
        self.review_queue().into_iter().filter(|(q, _)| q.needs_you()).map(|(_, pr)| pr).collect()
    }

    /// How many PRs need your review, when that is known. Every "needs your review" count (Home,
    /// the rail, Needs you, the stat cards and the review list's header) is this; a tab or filter
    /// that opens the whole list counts that list.
    pub(crate) fn review_count(&self) -> Option<usize> {
        self.overview_known(&self.reviewing).then(|| self.needing_review().len())
    }

    /// "4" (or "—" while unknown): [`Hub::review_count`] for labels.
    pub(crate) fn review_count_label(&self) -> String {
        self.review_count().map_or("—".into(), |n| n.to_string())
    }

    /// The Review tab, on Home and the PR page: its label counts the list it opens (all review
    /// requests), as the sidebar's "Review requests" does; whether some need your review (its
    /// dot, which the "Needs your review" cards count); and its tooltip, saying both numbers.
    pub(crate) fn review_tab(&self) -> (String, bool, String) {
        let asked = self.overview_count(&self.reviewing);
        (format!("Review · {asked}"), self.review_count().unwrap_or(0) > 0, review_split(&self.review_count_label(), &asked))
    }

    /// Your open PRs something blocks that only you can fix: changes requested, a failed build or
    /// open tasks. The same as their Blocked badge, so every count of them agrees.
    pub(crate) fn blocked_mine(&self) -> Vec<&PullRequest> {
        self.mine.pull_requests.iter().filter(|pr| pr.standing() == Standing::Blocked).collect()
    }

    /// A PR Ultira knows, by identity; the overview lists' copies are the freshest.
    pub(crate) fn pr_by_id(&self, id: &str) -> Option<&PullRequest> {
        [&self.reviewing, &self.mine]
            .into_iter()
            .chain(self.ticket_prs.values())
            .flat_map(|f| f.pull_requests.iter())
            .find(|pr| pr.identity() == id)
            .or_else(|| self.closed.get(id).map(|d| &d.pr))
    }

    /// The Jira priority of the PR's ticket, when Ultira has the ticket (lower is more urgent).
    fn ticket_priority(&self, pr: &PullRequest) -> u8 {
        let key = ultira_git::issue_key(&pr.title).or_else(|| pr.source_branch.as_deref().and_then(ultira_git::issue_key));
        let priority = key.and_then(|key| {
            self.assigned.iter().chain(&self.issues).chain(self.issue.iter().map(|i| &i.summary)).find(|i| i.key == key).and_then(|i| i.priority.clone())
        });
        crate::tickets::priority_rank(priority.as_deref())
    }

    /// An overview list's open PRs for a label, "—" while it isn't known: what its tab lists, so
    /// one closed from Ultira leaves the count with its row.
    pub(crate) fn overview_count(&self, found: &Found) -> String {
        if self.overview_known(found) { found.pull_requests.iter().filter(|pr| pr.state.is_open()).count().to_string() } else { "—".into() }
    }

    /// Notes which providers just answered the review requests in full. `scanned_cloud`: whether
    /// Bitbucket Cloud's per-repository scan ran (light checks reuse its last answer).
    pub(crate) fn mark_synced(&mut self, scanned_cloud: bool) {
        let now = Instant::now();
        for s in &mut self.forge_status {
            let asked = scanned_cloud || s.provider != Provider::BitbucketCloud;
            if asked && self.forges.supports(s.provider) && !self.reviewing.failed.contains(&s.provider) {
                s.synced = Some(now);
            }
        }
    }

    /// "12 s ago": how old the review requests are, going by the provider that answered longest
    /// ago. `None` until every connected provider answered once.
    pub(crate) fn reviews_age(&self) -> Option<String> {
        let connected = self.forge_status.iter().filter(|s| self.forges.supports(s.provider));
        let oldest = connected.map(|s| s.synced).collect::<Option<Vec<_>>>()?.into_iter().min()?;
        Some(ui::since(oldest.elapsed()))
    }

    /// Your names on Jira and the providers, so your own reviews read "you".
    pub(crate) fn me_names(&self) -> Vec<String> {
        self.me.iter().map(|u| u.name.clone()).chain(self.my_names.iter().cloned()).collect()
    }

    /// The ticket's PR lookup hasn't answered yet (or is running again).
    pub(crate) fn ticket_prs_loading(&self, key: &str) -> bool {
        self.prs_looking.contains_key(key) || !self.ticket_prs.contains_key(key)
    }

    /// The PR from `branch` in this project: an open one, else a merged or declined one.
    pub(crate) fn pr_for_branch(&self, project: usize, branch: &str) -> Option<&PullRequest> {
        self.known_prs()
            .filter(|pr| pr.source_branch.as_deref() == Some(branch) && self.pr_in_project(pr, project))
            .min_by_key(|pr| pr.state)
    }

    /// Opened-by-me and waiting-for-review lists; kept fresh in the background for every screen.
    pub(crate) fn load_pr_overview(&mut self, cx: &mut Context<Self>) {
        if demo_mode() || self.forges.is_empty() {
            return;
        }
        let forges = self.forges.clone();
        let repos = self.repos(None);
        self.overview_loading = true;
        self.background(
            cx,
            move || {
                let (mut mine, mut reviewing) = (forges.find(&Query::Mine, &repos), forges.find(&Query::Reviewing, &repos));
                // Approvals, tasks and builds aren't in list responses; fetch them per PR.
                forges.enrich(&mut mine);
                forges.enrich(&mut reviewing);
                (mine, reviewing)
            },
            |this, (mut mine, mut reviewing), cx| {
                mine.keep_failed_from(&this.mine);
                reviewing.keep_failed_from(&this.reviewing);
                this.mine = mine;
                this.reviewing = reviewing;
                let me = this.me_names();
                this.reviewed.observe(this.mine.pull_requests.iter().chain(&this.reviewing.pull_requests), &me, chrono::Utc::now());
                this.overview_loading = false;
                this.overview_loaded = true;
                this.refresh_preview(cx);
                this.mark_synced(true);
                this.recheck_logins(cx);
                this.fetch_avatars(cx);
                this.load_pr_tickets(cx);
                // The first full load is the baseline later checks are compared with.
                if this.watch.is_none() {
                    this.check_for_changes(true, cx);
                }
            },
        );
    }

    /// Looks up the PRs of the open ticket and of the one you work on.
    pub(crate) fn load_prs(&mut self, cx: &mut Context<Self>) {
        let open = self.current_issue().map(|i| i.summary.key.clone());
        let pinned = self.context.as_ref().map(|c| c.key.clone()).filter(|k| open.as_ref() != Some(k));
        for key in open.into_iter().chain(pinned) {
            self.load_ticket_prs(key, cx);
        }
    }

    /// PRs for one ticket: Jira's development panel plus a search of local repos with a branch
    /// for it. Kept under its key, so it never shows up on another ticket.
    pub(crate) fn load_ticket_prs(&mut self, key: String, cx: &mut Context<Self>) {
        if demo_mode() {
            return;
        }
        // A resting Jira's development panel could only fail: each of its requests one more failed
        // login (see `jira_resting`). Refreshing the tickets is what finds out it answers again.
        let jira = self.jira.clone().filter(|_| !self.jira_resting());
        if self.forges.is_empty() && jira.is_none() {
            self.prs_looking.remove(&key);
            self.ticket_prs.insert(key, Found::default());
            return;
        }
        self.prs_request += 1;
        let request = self.prs_request;
        self.prs_looking.insert(key.clone(), request);
        let id = self.issue_ids.get(&key).cloned().unwrap_or_default();
        let forges = self.forges.clone();
        let repos = self.repos(Some(&key));
        let all_repos = self.repos(None);
        self.background(
            cx,
            move || {
                // A ticket pinned from a list was never opened: the development panel needs its id.
                let id = match &jira {
                    Some(jira) if id.is_empty() => jira.get_json(&format!("/rest/api/3/issue/{key}?fields=none")).ok().and_then(|v| Some(v["id"].as_str()?.to_string())).unwrap_or_default(),
                    _ => id,
                };
                let found = find_ticket_prs(jira.as_deref().filter(|_| !id.is_empty()), &forges, &id, &key, &repos, &all_repos);
                (key, id, found)
            },
            move |this, (key, id, mut found), cx| {
                if !id.is_empty() {
                    this.issue_ids.entry(key.clone()).or_insert(id);
                }
                if this.prs_looking.get(&key) != Some(&request) {
                    return;
                }
                if let Some(earlier) = this.ticket_prs.get(&key) {
                    found.keep_failed_from(earlier);
                }
                this.prs_looking.remove(&key);
                let before = this.prs_for_ticket(&key).pull_requests;
                this.ticket_prs.insert(key.clone(), found);
                this.notice_merged(&key, &before, cx);
                // A teammate's PR on the Ticket tab is in no other list that refreshes it.
                this.refresh_preview(cx);
                this.fetch_avatars(cx);
                this.load_pr_tickets(cx);
            },
        );
    }

    /// The current PR tab narrowed by the list's search box and its Hide drafts.
    fn texted_prs(&self, cx: &App) -> Vec<PullRequest> {
        let q = self.pr_search.read(cx).value().trim().to_lowercase();
        let hide_drafts = self.pr_filters.of(self.pr_tab).hide_drafts;
        let found = self.prs_for(self.pr_tab);
        listed(&found, self.pr_tab).filter(|pr| pr_matches_text(pr, &q) && !(hide_drafts && pr.state == PrState::Draft)).cloned().collect()
    }

    /// Exactly the rows the PR list shows, in order (also what the keyboard cursor walks): the
    /// review requests grouped by where they stand for you, each group in the chosen order.
    pub(crate) fn shown_prs(&self, cx: &App) -> Vec<PullRequest> {
        let filter = self.pr_filters.of(self.pr_tab).filter;
        let mut prs: Vec<PullRequest> = self.texted_prs(cx).into_iter().filter(|pr| filter.matches(pr, self.review_of(pr))).collect();
        match self.pr_sort {
            PrSort::Updated => prs.sort_by(|a, b| b.updated.cmp(&a.updated)),
            PrSort::WaitingLongest => prs.sort_by(|a, b| a.updated.cmp(&b.updated)),
            PrSort::Priority => prs.sort_by_key(|pr| (pr.standing(), self.ticket_priority(pr), pr.updated.clone())),
        }
        if self.pr_tab == PrTab::Reviewing {
            let me = self.me_names();
            prs.sort_by_key(|pr| pr.queue(&me, self.reviewed.commit(pr)));
        }
        prs
    }

    /// The whole list of `tab` on the PR page, as Home counts it: no filter, search or Hide drafts
    /// left over from earlier narrows it.
    pub(crate) fn show_whole_list(&mut self, tab: PrTab, window: &mut Window, cx: &mut Context<Self>) {
        self.show_list_of(tab, PrFilter::All, window, cx);
    }

    /// The list of `tab` with only `filter` on (drafts too): what a count of it holds.
    pub(crate) fn show_list_of(&mut self, tab: PrTab, filter: PrFilter, window: &mut Window, cx: &mut Context<Self>) {
        *self.pr_filters.of_mut(tab) = Narrowing { filter, hide_drafts: false };
        let search = self.pr_search.clone();
        self.clear_search(&search, window, cx);
        self.set_pr_tab(tab, cx);
        self.go_to(View::PullRequests, cx);
    }

    /// Shows `tab` with `filter` (a stat card's click), drafts too: the card counts them.
    fn show_prs(&mut self, tab: PrTab, filter: PrFilter, cx: &mut Context<Self>) {
        *self.pr_filters.of_mut(tab) = Narrowing { filter, hide_drafts: false };
        self.set_pr_tab(tab, cx);
        self.set_view(View::PullRequests, cx);
    }

    /// The tab of the Pull requests page that lists the PR (the Ticket tab: the pinned ticket's,
    /// else the open one's), or whose "Recently closed" group does.
    pub(crate) fn pr_tab_of(&self, id: &str) -> Option<PrTab> {
        [PrTab::Reviewing, PrTab::Mine, PrTab::Ticket]
            .into_iter()
            .find(|&tab| self.prs_for(tab).pull_requests.iter().any(|p| p.identity() == id))
            .or_else(|| self.closed.get(id).map(|d| if d.mine { PrTab::Mine } else { PrTab::Reviewing }))
    }

    /// The PR on its page: the tab that lists it, with the cursor on it and its preview open, and
    /// whatever hid its row turned off (the search only given a window to clear it in). A PR no
    /// tab lists (only another ticket's lookup has it) opens on the provider's page instead.
    pub(crate) fn open_pr(&mut self, id: &str, window: Option<&mut Window>, cx: &mut Context<Self>) {
        let Some(tab) = self.pr_tab_of(id) else {
            if let Some(url) = self.known_prs().find(|p| p.identity() == id).map(|p| p.url.clone()) {
                crate::sandbox::open_url(cx, &url);
            }
            return;
        };
        // Not `go_to`: from a ticket's page, the Ticket tab is that ticket's.
        self.set_view(View::PullRequests, cx);
        self.set_pr_tab(tab, cx);
        if !self.shown_prs(cx).iter().any(|p| p.identity() == id) {
            *self.pr_filters.of_mut(tab) = Narrowing::default();
            if let Some(window) = window {
                let search = self.pr_search.clone();
                self.clear_search(&search, window, cx);
            }
        }
        self.show_departed(id, cx);
        self.pr_cursor = Some(id.to_string());
        self.preview_pr(id.to_string(), cx);
    }

    /// Shows the PR in the preview pane and fetches its latest comments.
    pub(crate) fn preview_pr(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(pr) = self.pr_by_id(&id).cloned() else { return };
        self.pr_preview = Some(id);
        self.activity.mark_read(|e| e.tag.ends_with(&pr.url));
        self.want_pr_tickets(&pr, cx);
        self.load_comments(pr, false, cx);
        cx.notify();
    }

    /// Fetches the PR's comments unless those of its current version (update time and comment
    /// count) are there or on their way; `again` asks anyway.
    fn load_comments(&mut self, pr: PullRequest, again: bool, cx: &mut Context<Self>) {
        let id = pr.identity();
        let version = Some((pr.updated.clone(), pr.comments));
        let current = self.pr_comments.get(&id).is_some_and(|c| c.version == version && (c.loading.is_some() || (c.list.is_some() && c.error.is_none())));
        if current && !again {
            return;
        }
        self.prs_request += 1;
        let request = self.prs_request;
        let comments = self.pr_comments.entry(id.clone()).or_default();
        comments.version = version;
        comments.loading = Some(request);
        let forges = self.forges.clone();
        self.background(cx, move || forges.comments(&pr).map_err(|e| format!("{e:#}")), move |this, result, _| {
            let Some(comments) = this.pr_comments.get_mut(&id).filter(|c| c.loading == Some(request)) else { return };
            comments.loading = None;
            match result {
                Ok(list) => (comments.list, comments.error) = (Some(list), None),
                Err(err) => comments.error = Some(err),
            }
        });
    }

    /// A notification said the PR changed: its comments are fetched again whatever its update
    /// time and comment count say, right away while it is previewed.
    pub(crate) fn refresh_pr(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(comments) = self.pr_comments.get_mut(id) {
            comments.version = None;
        }
        if self.pr_preview.as_deref() == Some(id) {
            self.refresh_preview(cx);
        }
    }

    /// After a refresh: the previewed PR may have changed, and with it its comments.
    pub(crate) fn refresh_preview(&mut self, cx: &mut Context<Self>) {
        if let Some(pr) = self.pr_preview.as_deref().and_then(|id| self.pr_by_id(id)).cloned() {
            self.load_comments(pr, false, cx);
        }
    }

    /// Refresh on the PR page: the lists, and the previewed PR's comments even when the PR looks
    /// unchanged, so Refresh always shows the newest.
    pub(crate) fn refresh_prs(&mut self, cx: &mut Context<Self>) {
        self.load_pr_overview(cx);
        self.load_prs(cx);
        if let Some(pr) = self.pr_preview.as_deref().and_then(|id| self.pr_by_id(id)).cloned() {
            self.load_comments(pr, true, cx);
        }
    }

    /// Space on the PR page: previews the row under the cursor, or closes its preview.
    pub(crate) fn toggle_preview(&mut self, cx: &mut Context<Self>) {
        match self.pr_cursor.clone() {
            Some(id) if self.pr_preview.as_ref() != Some(&id) => self.preview_pr(id, cx),
            _ => {
                self.pr_preview = None;
                cx.notify();
            }
        }
    }

    /// What a PR action applies to: the previewed PR, else the one under the cursor while the
    /// list shows it (a filter, Hide drafts or the search may have hidden its row since).
    pub(crate) fn pr_target(&self, cx: &App) -> Option<PullRequest> {
        // On its own page, the page's PR.
        if self.pr_page.open.is_some() {
            return self.page_pr();
        }
        if let Some(pr) = self.pr_preview.as_deref().and_then(|id| self.pr_by_id(id)) {
            return Some(pr.clone());
        }
        let id = self.pr_cursor.as_deref()?;
        self.pr_rows(cx).iter().any(|row| row == id).then(|| self.pr_by_id(id).cloned()).flatten()
    }

    /// The local clone of the PR's repository.
    fn pr_project(&self, pr: &PullRequest) -> Option<usize> {
        (0..self.projects.len()).find(|&i| self.pr_in_project(pr, i))
    }

    /// The local clone and branch Check out uses, or why there is none.
    pub(crate) fn checkout_target(&self, pr: &PullRequest) -> Result<(usize, String), String> {
        match (self.pr_project(pr), &pr.source_branch) {
            (Some(index), Some(branch)) if !pr.from_fork => Ok((index, branch.clone())),
            _ => Err(checkout_blocker(pr)),
        }
    }

    /// Whether Check out just opens the PR's branch where the last scan saw it checked out, so
    /// what the menu, ⌘K and the button say promises no question that never comes. Check out
    /// itself reads git again.
    pub(crate) fn checkout_opens_in_place(&self, pr: &PullRequest) -> bool {
        let Ok((index, branch)) = self.checkout_target(pr) else { return false };
        self.projects[index].status.as_ref().is_some_and(|status| opens_in_place(&status.checkout_plan(&branch, Switching::Never)))
    }

    /// Check out (C, the button, the menu and ⌘K alike): opens the PR's branch where it is checked
    /// out already, and asks first when that would make a new folder. Git is read again rather
    /// than the last scan (a worktree made since then already has the branch), and asked by the
    /// same rule the checkout itself follows, so the question never names a folder it won't make.
    pub(crate) fn checkout_pr(&mut self, pr: &PullRequest, cx: &mut Context<Self>) {
        let (index, branch) = match self.checkout_target(pr) {
            Ok(target) => target,
            Err(why) => {
                self.toast_about(pr.repo.clone(), ToastKind::Failed, format!("Can't check out #{}: {why}", pr.number), None);
                cx.notify();
                return;
            }
        };
        let about = format!("check out {}", pr.url);
        if self.asking(&about).is_some() {
            return;
        }
        let project = &self.projects[index];
        let (repo, name, ide) = (project.path.clone(), project.name.clone(), project.preferred.as_ref().map(|(id, _)| ultira_ide::product_name(id).to_string()));
        let pr = pr.clone();
        let lookup = (repo.clone(), branch.clone());
        self.background(
            cx,
            move || ultira_git::status(&lookup.0).is_ok_and(|status| opens_in_place(&status.checkout_plan(&lookup.1, Switching::Never))),
            move |this, in_place, cx| {
                if in_place {
                    return this.check_out_pr_now(&pr, cx);
                }
                let folder = short_home(&ultira_git::worktree_path(&repo, &branch));
                let mut ask = Confirm::new(about, IconName::FolderGit2, theme::accent(), format!("Check out #{} in a new worktree?", pr.number), format!("{} · {}", pr.title, pr.repo), "Check out");
                for (label, value) in checkout_facts(&branch, &folder, ide.as_deref()) {
                    ask = ask.fact(label, value);
                }
                let note = format!("{name} itself stays as it is: the branch gets its own folder next to it.");
                this.ask(ask.note(note).run(move |this, cx| this.check_out_pr_now(&pr, cx)), cx);
            },
        );
    }

    /// Checks the PR's branch out next to your own work (a worktree, the main checkout stays as it
    /// is) and opens it in the project's IDE.
    fn check_out_pr_now(&mut self, pr: &PullRequest, cx: &mut Context<Self>) {
        let (index, branch) = match self.checkout_target(pr) {
            Ok(target) => target,
            Err(why) => {
                self.toast_about(pr.repo.clone(), ToastKind::Failed, format!("Can't check out #{}: {why}", pr.number), None);
                return;
            }
        };
        let project = &self.projects[index];
        let (repo, ide, name) = (project.path.clone(), project.preferred.as_ref().map(|(id, _)| id.clone()), project.name.clone());
        let catalog = self.catalog.clone();
        // An agent's checkout never changes under it: no fast-forward there.
        let held: Vec<PathBuf> = self.agents.iter().filter(|a| a.state != State::Done).map(|a| a.cwd.clone()).collect();
        let busy = format!("Checking out {branch}…");
        self.set_message(busy.clone());
        self.background(
            cx,
            move || (ultira_git::review_worktree(&repo, &branch, &held).map_err(|e| format!("{e:#}")), scan::project(&catalog, &repo), branch),
            move |this, (result, refreshed, branch), cx| {
                this.settle_message(&busy);
                this.put_project(refreshed);
                this.apply_filter(cx);
                match result {
                    Ok(opened) => {
                        let path = opened.checkout.path().to_path_buf();
                        let place = match &opened.checkout {
                            ultira_git::Checkout::NewWorktree(..) => format!("new worktree {}", short_home(&path)),
                            _ => match this.agent_in_worktree(&path) {
                                Some(agent) => format!("already checked out in {} · {} works there, so it wasn't updated to origin", short_home(&path), agent.tool.name()),
                                None => format!("already checked out in {}", short_home(&path)),
                            },
                        };
                        let open = ToastAction::new("Reveal", move |_, cx| crate::sandbox::reveal(cx, &path));
                        match ide.and_then(|ide| this.launch_ide(&ide, opened.checkout.path())) {
                            Some(Ok(ide)) => this.toast_about(&name, ToastKind::Done, format!("{branch}: {place} · opening in {ide}"), Some(open)),
                            Some(Err(err)) => this.toast_about(&name, ToastKind::Failed, format!("{branch}: {place}. {err}"), Some(open)),
                            None => this.toast_about(&name, ToastKind::Done, format!("{branch}: {place}"), Some(open)),
                        }
                    }
                    Err(err) => this.toast_about(&name, ToastKind::Failed, format!("Couldn't check out {branch}: {err}"), None),
                }
            },
        );
    }

    pub(crate) fn copy_branch(&mut self, pr: &PullRequest, cx: &mut Context<Self>) {
        match &pr.source_branch {
            Some(branch) => {
                crate::sandbox::copy(cx, branch.clone());
                self.toast(ToastKind::Info, format!("Copied {branch}"), None);
            }
            None => self.toast(ToastKind::Failed, format!("{} didn't say which branch #{} is from", pr.provider.label(), pr.number), None),
        }
        cx.notify();
    }

    pub(crate) fn approve_pr(&mut self, pr: &PullRequest, cx: &mut Context<Self>) {
        if let Err(why) = self.can_approve(pr) {
            self.toast_about(pr.repo.clone(), ToastKind::Failed, format!("Can't approve #{}: {why}", pr.number), None);
            cx.notify();
            return;
        }
        self.act_on_pr(pr, crate::review::Act::Approve, cx);
    }

    /// Why you can't approve `pr` from here, if you can't.
    pub(crate) fn can_approve(&self, pr: &PullRequest) -> Result<(), &'static str> {
        let me = self.me_names();
        if !pr.state.is_open() {
            Err("it isn't open")
        } else if self.is_mine(pr) {
            Err("it's your own")
        } else if pr.my_review(&me).is_some_and(|r| r.review == Review::Approved) {
            Err("you approved it already")
        } else {
            Ok(())
        }
    }

    /// Merging can't be undone: it asks first, naming the PR, its branches, the commit you saw
    /// and the strategy the provider will use. Commits on your copy of the branch that were never
    /// pushed would be left out, so then it offers to push them first.
    /// The provider's merge checks are read again meanwhile: one that fails now stops it there.
    pub(crate) fn merge_pr(&mut self, pr: &PullRequest, cx: &mut Context<Self>) {
        if !pr.mergeable() {
            self.toast_about(pr.repo.clone(), ToastKind::Failed, format!("#{} isn't ready to merge: {}", pr.number, standing_note(pr, &self.me_names())), None);
            cx.notify();
            return;
        }
        let about = format!("merge {}", pr.url);
        if self.asking(&about).is_some() {
            return;
        }
        let into = pr.target_branch.clone().unwrap_or_else(|| "its target branch".into());
        let from = pr.source_branch.clone().unwrap_or_else(|| "its branch".into());
        let head = pr.head.as_deref().map(|h| h.chars().take(7).collect::<String>()).unwrap_or_else(|| "unknown".into());
        let unpushed = self.unpushed_for(pr);
        // The warning names the branch: a long name in the button would push it out of the modal.
        let button = if unpushed.is_some() { "Push first".to_string() } else { format!("Merge #{}", pr.number) };
        let mut ask = Confirm::new(about.clone(), IconName::GitMerge, theme::VIOLET, format!("Merge #{} into {into}?", pr.number), format!("{} · {}", pr.title, pr.repo), button)
            .fact("Branches", format!("{from} → {into}"))
            .fact("Strategy", "looking it up…")
            .fact("Merge checks", "reading them…")
            .fact("Commit", format!("{head}, the one you saw: if more were pushed since, nothing is merged"));
        ask = match &unpushed {
            Some((path, branch, n)) => {
                let (path, branch) = (path.clone(), branch.clone());
                ask.warning(format!("{} on your {branch} {} never pushed: the merge would leave them out. This can't be undone.", ui::count(*n as usize, "commit"), if *n == 1 { "was" } else { "were" }))
                    .run(move |this, cx| {
                        if let Some(index) = this.projects.iter().position(|p| p.path == path) {
                            this.push_branch(index, branch, cx);
                        }
                    })
            }
            None => ask.warning("This can't be undone."),
        };
        self.ask(ask, cx);
        let (forges, target, pr) = (self.forges.clone(), pr.clone(), pr.clone());
        let read = move || (forges.merge_strategy(&target).map_err(|e| format!("{e:#}")), forges.merge_checks(&target).map_err(|e| format!("{e:#}")));
        self.background(cx, read, move |this, (strategy, checks), cx| {
            let id = pr.identity();
            // What the provider says now goes on the row too, whatever is answered here.
            if let Ok(checks) = &checks {
                this.edit_pr(&id, |p| p.merge_checks = checks.clone());
                this.refresh_pr(&id, cx);
            }
            let provider = pr.provider.label();
            let Some(ask) = this.asking(&about) else { return };
            let stopping = checks.as_ref().ok().and_then(|c| c.summary(false));
            match &checks {
                Ok(checks @ MergeChecks::Known(_)) => {
                    let (passed, total) = checks.tally();
                    let advice = checks.stopping(true).len();
                    ask.set_fact("Merge checks", match (stopping.is_some(), advice, total) {
                        (true, ..) => format!("{passed} of {total} pass"),
                        (false, 0, 0) => "none blocks it".to_string(),
                        (false, 0, _) => format!("all {total} pass"),
                        (false, n, _) => format!("{passed} of {total} pass; {provider} doesn't enforce the {}", if n == 1 { "other" } else { "others" }),
                    });
                }
                Ok(MergeChecks::Unknown(why)) => ask.set_fact("Merge checks", format!("unknown: {why}. {provider} may refuse the merge")),
                Ok(MergeChecks::NotLoaded) => ask.set_fact("Merge checks", format!("not read: {provider} may refuse the merge")),
                Err(err) => ask.set_fact("Merge checks", format!("unknown: {err}. {provider} may refuse the merge")),
            }
            if let Ok(strategy) = &strategy {
                ask.set_fact("Strategy", strategy.label.clone());
            }
            match (strategy, stopping) {
                (_, Some(why)) => ask.block(format!("{provider}'s merge checks block it now: {}", lower_first(&why))),
                (Ok(strategy), None) => {
                    let merge = move |this: &mut Hub, cx: &mut Context<Hub>| this.merge_now(pr, strategy, cx);
                    if unpushed.is_some() {
                        ask.set_alternative("Merge without them", merge);
                    } else {
                        ask.set_run(merge);
                    }
                }
                (Err(err), None) => {
                    ask.set_fact("Strategy", format!("unknown, so Ultira won't merge it: {err}"));
                    ask.block("Without the strategy there is nothing to confirm: close this and merge again to retry");
                }
            }
            cx.notify();
        });
    }

    /// Commits on your local copy of the PR's branch that were never pushed, as (project folder,
    /// branch, count). A fork's branch isn't on origin: a local branch of that name is another one.
    fn unpushed_for(&self, pr: &PullRequest) -> Option<(PathBuf, String, u32)> {
        let branch = pr.source_branch.as_deref().filter(|_| !pr.from_fork)?;
        (0..self.projects.len())
            .filter(|&i| self.pr_in_project(pr, i))
            .map(|i| (self.projects[i].path.clone(), branch.to_string(), self.to_push(i, branch)))
            .find(|(.., n)| *n > 0)
    }

    fn merge_now(&mut self, pr: PullRequest, strategy: MergeStrategy, cx: &mut Context<Self>) {
        let forges = self.forges.clone();
        let id = pr.identity();
        let (label, repo) = (format!("#{} {}", pr.number, pr.title), pr.repo.clone());
        let into = pr.target_branch.as_deref().map(|t| format!(" into {t}")).unwrap_or_default();
        let done = format!("Merged {label}{into} ({})", strategy.label);
        let busy = format!("Merging {label}…");
        self.set_message(busy.clone());
        let merged = pr.clone();
        let merge = move || {
            forges.merge(&pr, &strategy).map_err(|e| {
                // A refusal names the check that fails and brings the checks as they are now.
                let checks = e.downcast_ref::<MergeRefused>().map(|refused| refused.checks.clone()).filter(|c| c.known().is_some());
                (write_hint(&e, pr.provider), checks)
            })
        };
        self.background(cx, merge, move |this, result, cx| {
            this.settle_message(&busy);
            match result {
                Ok(()) => {
                    this.pr_page_changed(&id, cx);
                    this.closed_here.insert(id);
                    let wrap_up = this.merged_here(merged, cx);
                    this.toast_about(repo, ToastKind::Done, done, wrap_up);
                }
                Err((err, checks)) => {
                    if let Some(checks) = checks {
                        this.edit_pr(&id, |p| p.merge_checks = checks.clone());
                        this.refresh_pr(&id, cx);
                    }
                    let (url, provider) = (merged.url.clone(), merged.provider.label());
                    let open = ToastAction::new(format!("Open in {provider}"), move |_, cx| crate::sandbox::open_url(cx, &url));
                    this.toast_about(repo, ToastKind::Failed, format!("Couldn't merge {label}: {err}"), Some(open));
                }
            }
            this.load_pr_overview(cx);
            this.load_prs(cx);
        });
    }

    pub(crate) fn render_prs_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let ticket = self.pr_ticket();
        let tab = self.pr_tab;
        let found = self.prs_for(tab);
        let me = self.me_names();
        let caption = |text: String| div().text_size(px(13.)).text_color(c(TEXT_MUTED)).child(text);
        let open_mine: Vec<&PullRequest> = self.mine.pull_requests.iter().filter(|p| p.state.is_open()).collect();
        let ready = open_mine.iter().filter(|p| p.standing() == Standing::Ready).count();
        let blocked = open_mine.iter().filter(|p| p.standing() == Standing::Blocked).count();
        // Counts of your PRs are no answer while that list isn't known.
        let mine_stat = |n: usize| if self.overview_known(&self.mine) { n.to_string() } else { "—".into() };

        let seg = |id: &'static str, label: String, value: PrTab, tip: String, key: &'static str| {
            ui::segment(id, label, tab == value).tooltip_key(tip, key).on_click(cx.listener(move |this, _, _, cx| this.set_pr_tab(value, cx)))
        };
        // The Review tab counts the list it opens, as the sidebar's "Review requests" and the Mine
        // tab do; a dot while some of them need you, which the stat card below counts.
        let asked = self.overview_count(&self.reviewing);
        let (review_label, needs_you, review_tip) = self.review_tab();
        let mut segmented = ui::segmented()
            .child(seg("prs-reviewing", review_label, PrTab::Reviewing, review_tip, "1").when(needs_you, |el| el.gap_1p5().child(ui::dot(theme::AMBER, 7.))))
            .child(seg("prs-mine", format!("Mine · {}", self.overview_count(&self.mine)), PrTab::Mine, "Opened by you".into(), "2"));
        if let Some(key) = &ticket {
            segmented = segmented.child(seg("prs-ticket", format!("Ticket: {key}"), PrTab::Ticket, "Linked to this ticket".into(), "3"));
        }
        let header = page_header("Pull requests", self.provider_summary())
            .child(segmented)
            .child(ui::refresh_button("refresh-prs", self.prs_refreshing()).tooltip_key("Refresh", "⌘R").on_click(cx.listener(|this, _, _, cx| this.refresh_prs(cx))));

        // Each card shows its list: they look clickable, so they are.
        let narrowing = self.pr_filters.of(tab);
        let filter = narrowing.filter;
        let stat = |id: &'static str, card: Div, tip: &'static str, shows: (PrTab, PrFilter)| {
            card.id(id)
                .cursor_pointer()
                .hover(|el| el.bg(c(theme::HOVER)))
                .when((tab, filter) == shows, |el| el.border_color(theme::tint(theme::accent(), 0.6)))
                .tooltip_text(tip)
                .on_click(cx.listener(move |this, _, _, cx| this.show_prs(shows.0, shows.1, cx)))
        };
        let stats = h_flex()
            .flex_shrink_0()
            .flex_wrap()
            .items_stretch()
            .gap_4()
            .child(stat(
                "stat-review",
                ui::stat_card(
                    IconName::Eye,
                    "Needs your review",
                    self.review_count_label(),
                    match self.unavailable(&self.reviewing) {
                        Some(note) => caption(note).text_color(c(theme::AMBER)),
                        None => caption(format!("of {asked} review request{}{}", if asked == "1" { "" } else { "s" }, self.reviews_age().map(|age| format!(" · updated {age}")).unwrap_or_default())),
                    },
                ),
                "Show your review requests, the ones that need you first",
                (PrTab::Reviewing, PrFilter::All),
            ))
            .child(stat(
                "stat-mine",
                ui::stat_card(
                    IconName::GitPullRequest,
                    "Opened by you",
                    self.overview_count(&self.mine),
                    match self.unavailable(&self.mine) {
                        Some(note) => caption(note).text_color(c(theme::AMBER)),
                        None => caption(standing_summary(open_mine.iter().copied())),
                    },
                ),
                "Show your open pull requests",
                (PrTab::Mine, PrFilter::All),
            ))
            .child(stat(
                "stat-ready",
                ui::stat_card(IconName::CircleCheck, "Ready to merge", mine_stat(ready), caption("of yours: approved, every merge check passes".into())),
                "Show your pull requests that are ready to merge",
                (PrTab::Mine, PrFilter::Ready),
            ))
            .child(stat(
                "stat-blocked",
                ui::stat_card(IconName::CircleX, "Blocked", mine_stat(blocked), caption("of yours: changes, builds, tasks or merge checks".into())),
                "Show your blocked pull requests",
                (PrTab::Mine, PrFilter::Blocked),
            ));

        let title = match tab {
            // All of them, not only the ones that need you: the header says what the list holds.
            PrTab::Reviewing => "Review requests".to_string(),
            PrTab::Mine => "Opened by you".to_string(),
            PrTab::Ticket => format!("Linked to {}", ticket.clone().unwrap_or_default()),
        };
        let texted = self.texted_prs(cx);
        let reviews: Vec<Option<Queue>> = texted.iter().map(|pr| self.review_of(pr)).collect();
        let shown = self.shown_prs(cx);
        let all: Vec<&PullRequest> = listed(&found, tab).collect();
        // The rows shown that need your review: the list's header and its "Nothing needs your
        // review" line count these, not the ones a search hides.
        let needs_shown = if tab == PrTab::Reviewing { shown.iter().filter(|pr| self.queue_of(pr).needs_you()).count() } else { 0 };
        let cursor = self.pr_cursor.clone();
        let preview = self.pr_preview.as_deref().and_then(|id| self.pr_by_id(id));
        let chip = |id: SharedString, active: bool| {
            h_flex()
                .id(id)
                .h(px(28.))
                .px_3()
                .gap_1p5()
                .rounded_full()
                .cursor_pointer()
                .text_size(px(13.))
                .border_1()
                .map(|el| {
                    if active {
                        el.bg(c(theme::accent())).border_color(c(theme::accent())).text_color(c(theme::on_accent()))
                    } else {
                        el.border_color(c(theme::BORDER)).text_color(c(TEXT_MUTED)).hover(|h| h.bg(c(theme::HOVER)))
                    }
                })
        };
        let drafts = all.iter().filter(|p| p.state == PrState::Draft).count();
        let sort = |id: &'static str, label: &'static str, value: PrSort| {
            ui::segment(id, label, self.pr_sort == value).on_click(cx.listener(move |this, _, _, cx| {
                this.pr_sort = value;
                cx.notify();
            }))
        };
        let chips = h_flex()
            .px_5()
            .pb_3()
            .gap_2()
            .flex_wrap()
            .children(PrFilter::chips(tab).iter().map(|&f| {
                let n = texted.iter().zip(&reviews).filter(|(pr, review)| f.matches(pr, **review)).count();
                chip(SharedString::from(format!("pr-filter-{}", f.label())), f == filter)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.pr_filters.of_mut(tab).filter = f;
                        cx.notify();
                    }))
                    .child(f.label())
                    .child(div().opacity(0.7).child(n.to_string()))
            }))
            .when(drafts > 0, |el| {
                el.child(
                    chip("pr-hide-drafts".into(), narrowing.hide_drafts)
                        .tooltip_text(if narrowing.hide_drafts { "Show drafts again" } else { "Leave drafts out of this list" })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let narrowing = this.pr_filters.of_mut(tab);
                            narrowing.hide_drafts = !narrowing.hide_drafts;
                            cx.notify();
                        }))
                        .child(Icon::new(if narrowing.hide_drafts { IconName::EyeOff } else { IconName::Eye }).xsmall())
                        .child("Hide drafts")
                        .child(div().opacity(0.7).child(drafts.to_string())),
                )
            })
            .child(
                h_flex()
                    .ml_auto()
                    .gap_2()
                    .child(ui::faint("Sort"))
                    .child(
                        ui::segmented()
                            .child(sort("pr-sort-updated", "Updated", PrSort::Updated))
                            .child(sort("pr-sort-waiting", "Waiting longest", PrSort::WaitingLongest))
                            .child(sort("pr-sort-priority", "Priority", PrSort::Priority)),
                    ),
            );
        let list = if self.forges.is_empty() && self.forges_checked && tab != PrTab::Ticket && all.is_empty() {
            ui::empty(IconName::GitPullRequest, "No provider connected", "Connect Bitbucket or GitHub to see the pull requests you opened and the ones waiting for your review.")
                .child(ui::primary_button("connect-provider", None, "Connect a provider").mt_2().on_click(cx.listener(|this, _, _, cx| {
                    this.settings_section = crate::settings::SettingsSection::BitbucketCloud;
                    this.set_view(View::Settings, cx);
                })))
                .into_any_element()
        } else if all.is_empty() {
            let loading = match (tab, &ticket) {
                (PrTab::Ticket, Some(key)) => self.ticket_prs_loading(key),
                _ => self.overview_loading || !self.overview_loaded,
            };
            let (t, text) = match (loading, tab) {
                (true, _) => ("Looking…", "Asking your providers for pull requests."),
                // Never "Inbox zero" for a list a provider didn't answer.
                (false, _) if !found.errors.is_empty() => ("No answer yet", "The list fills in once the provider answers."),
                (false, PrTab::Mine) => ("All clear", "You have no open pull requests."),
                (false, PrTab::Reviewing) => ("Inbox zero", "Nothing is waiting for your review."),
                (false, PrTab::Ticket) => ("Nothing yet", "No pull requests are linked to this ticket."),
            };
            ui::empty(IconName::GitPullRequest, t, text).into_any_element()
        } else if shown.is_empty() {
            // Name exactly what hides the rows, and offer to undo that.
            let query = self.pr_search.read(cx).value().trim().to_string();
            if texted.is_empty() && !query.is_empty() {
                // "Recently closed" below may have it.
                let open = if filter == PrFilter::All && !self.departed(tab, &query.to_lowercase()).is_empty() { " open" } else { "" };
                ui::no_matches(format!("No{open} pull request here matches “{query}”."), self.clear_search_button("prs-clear-search", cx))
            } else if texted.is_empty() {
                ui::no_matches("Only drafts here, and drafts are hidden.", ui::outline_button("show-drafts", None, "Show drafts").on_click(cx.listener(move |this, _, _, cx| {
                    this.pr_filters.of_mut(tab).hide_drafts = false;
                    cx.notify();
                })))
            } else {
                let matching = if query.is_empty() { String::new() } else { format!(" of the {} matching “{query}”", texted.len()) };
                ui::no_matches(
                    format!("None{matching} fits the “{}” filter.", filter.label()),
                    ui::outline_button("show-all-prs", None, "Show all").on_click(cx.listener(move |this, _, _, cx| {
                        this.pr_filters.of_mut(tab).filter = PrFilter::All;
                        cx.notify();
                    })),
                )
            }
            .into_any_element()
        } else {
            let queues: Vec<Option<Queue>> = shown.iter().map(|pr| (tab == PrTab::Reviewing).then(|| self.queue_of(pr))).collect();
            let mut rows = Vec::new();
            if tab == PrTab::Reviewing && filter == PrFilter::All && needs_shown == 0 {
                rows.push(div().px_5().pb_3().child(ui::faint(nothing_needs_you(self.review_count()))).into_any_element());
            }
            for (i, pr) in shown.iter().enumerate() {
                if let Some(queue) = queues[i].filter(|q| i == 0 || queues[i - 1] != Some(*q)) {
                    rows.push(queue_header(queue, queues.iter().filter(|q| **q == Some(queue)).count()).into_any_element());
                }
                let id = pr.identity();
                let (selected, previewed) = (cursor.as_deref() == Some(id.as_str()), preview.is_some_and(|p| p.identity() == id));
                let review = queues[i].or_else(|| self.review_of(pr));
                rows.push(
                    pr_row(i, pr, review, preview.is_none(), &me, self.render_row_tickets(&format!("pr-row-{i}"), pr, preview.is_some(), cx))
                        .when(selected || previewed, ui::selected_row)
                        .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                            if this.click_pr_row(id.clone(), event.click_count(), false, window, cx) {
                                this.pr_cursor = Some(id.clone());
                                this.preview_pr(id.clone(), cx);
                            }
                        }))
                        .context_menu(self.pr_menu(pr, cx))
                        .into_any_element(),
                );
            }
            // Rows the search would show but this tab's chip or Hide drafts leaves out.
            let query = self.pr_search.read(cx).value().trim().to_lowercase();
            let hidden: Vec<&PullRequest> = all.iter().copied().filter(|pr| pr_matches_text(pr, &query) && !narrowing.keeps(pr, self.review_of(pr))).collect();
            if !hidden.is_empty() {
                rows.push(hidden_note(&hidden, &me, narrowing).child(ui::outline_button("show-hidden-prs", None, "Show all").on_click(cx.listener(move |this, _, _, cx| {
                    *this.pr_filters.of_mut(tab) = Narrowing::default();
                    cx.notify();
                }))).into_any_element());
            }
            v_flex().children(rows).into_any_element()
        };
        let count = if all.is_empty() && tab != PrTab::Ticket && !self.overview_known(&found) {
            "—".to_string()
        } else if shown.len() == all.len() {
            format!("{}", shown.len())
        } else {
            format!("{} of {}", shown.len(), all.len())
        };
        // Of the rows it counts: never "2 need you" over rows that don't hold them.
        let count = match tab {
            PrTab::Reviewing if count != "—" => with_needs_you(count, needs_shown),
            _ => count,
        };
        let table = ui::card()
            .flex_shrink_0()
            .child(ui::card_header(title, count).child(
                div().w(px(if preview.is_some() { 200. } else { 280. })).child(Input::new(&self.pr_search)
                    .small()
                    .prefix(Icon::new(IconName::Search).small().text_color(c(TEXT_MUTED)))
                    .when(self.pr_search.read(cx).value().is_empty(), |i| i.suffix(ui::kbd("/")))
                    .cleanable(true)),
            ))
            .child(chips)
            .when(!found.errors.is_empty(), |el| el.child(ui::warning_banner(&found.errors, found.carried)))
            .child(list)
            .when(filter == PrFilter::All, |el| el.children(self.render_closed(tab, &self.pr_search.read(cx).value().trim().to_lowercase(), cx)));
        // The list and the preview scroll apart, so the preview is in view next to any row; the
        // composer stays in view under it.
        let preview = preview.map(|pr| {
            v_flex()
                .flex_shrink_0()
                .gap_3()
                .child(v_flex().id("pr-preview-scroll").min_h_0().overflow_y_scroll().child(self.render_pr_preview(pr, cx)))
                .children(self.render_composer(pr, cx))
        });

        v_flex()
            .size_full()
            .child(header)
            .child(
                page_body("prs-page")
                    .child(stats)
                    .child(h_flex().flex_1().min_h_0().items_stretch().gap_5().child(v_flex().id("prs-list").flex_1().min_w_0().overflow_y_scroll().track_scroll(&self.pr_page.prs_scroll).child(table)).children(preview)),
            )
            .into_any_element()
    }

    /// The preview pane: why the PR stands where it does (reviewers, builds, tasks, the latest
    /// comments) and what to do about it, without leaving Ultira.
    fn render_pr_preview(&self, pr: &PullRequest, cx: &mut Context<Self>) -> AnyElement {
        let me = self.me_names();
        let review = self.review_of(pr);
        let (label, hex) = badge(pr, review);
        let section = |title: String| div().px_5().pt_4().pb_1().child(ui::th(&title));
        let target = pr.clone();
        let act = |button: Stateful<Div>, run: fn(&mut Hub, &PullRequest, &mut Context<Hub>), cx: &mut Context<Hub>| {
            let pr = target.clone();
            button.on_click(cx.listener(move |this, _, _, cx| run(this, &pr, cx)))
        };
        let branches = match (&pr.source_branch, &pr.target_branch) {
            (Some(s), Some(t)) => format!("{s} → {t}"),
            (Some(s), None) => s.clone(),
            _ => String::new(),
        };
        // Why it is where it is: what blocks your own, or that a review request is your turn.
        let note = match review {
            Some(queue) => review_note(pr, queue).map(|note| (note, theme::accent())),
            None => match pr.standing() {
                Standing::Blocked => Some((standing_note(pr, &me), RED)),
                // What its merge checks still ask for, or that they couldn't be read.
                Standing::WaitingForReview if approvals_needed(pr).is_some() => Some((standing_note(pr, &me), theme::AMBER)),
                Standing::ChecksUnknown => Some((standing_note(pr, &me), theme::AMBER)),
                _ => None,
            },
        };
        let checks: Vec<AnyElement> = if pr.checks.is_empty() {
            let text = match pr.build {
                Some(b) => format!("{} of {} passed", b.passed, b.total),
                None if pr.details => "No builds reported".into(),
                None => "Not loaded yet".into(),
            };
            vec![div().px_5().py_1().child(ui::faint(text)).into_any_element()]
        } else {
            let mut checks = pr.checks.clone();
            checks.sort_by_key(|c| c.state != BuildState::Failed);
            checks
                .into_iter()
                .enumerate()
                .map(|(i, check)| {
                    let (icon, hex) = build_icon(check.state);
                    let url = check.url.clone();
                    h_flex()
                        .id(("preview-check", i))
                        .px_5()
                        .py_1()
                        .gap_2()
                        .text_size(px(14.))
                        .child(Icon::new(icon).small().text_color(c(hex)))
                        .child(ui::truncated(check.name).flex_1())
                        .when_some(url, |el, url| {
                            el.cursor_pointer()
                                .hover(|el| el.bg(c(theme::HOVER)))
                                .tooltip_text("Open the build log")
                                .on_click(move |_, _, cx| crate::sandbox::open_url(cx, &url))
                                .child(Icon::new(IconName::ExternalLink).xsmall().text_color(c(TEXT_FAINT)))
                        })
                        .into_any_element()
                })
                .collect()
        };
        let fetched = self.pr_comments.get(&pr.identity());
        let error = fetched.and_then(|f| f.error.as_deref());
        let sending = self.render_sending(pr);
        let nothing_sent = sending.is_empty();
        let problem = |text: String, hex: u32| div().px_5().py_1().text_size(px(13.)).text_color(c(hex)).child(text);
        let comments: AnyElement = match fetched.and_then(|f| f.list.as_ref()) {
            None => match error {
                Some(err) => problem(format!("Couldn't load the comments: {err}"), RED).into_any_element(),
                None => div().px_5().py_1().child(ui::faint("Loading comments…")).into_any_element(),
            },
            Some(list) if list.is_empty() && error.is_none() && nothing_sent => div().px_5().py_1().child(ui::faint("No comments yet")).into_any_element(),
            // The last list stays, saying it may not be the newest.
            Some(list) => v_flex()
                .when_some(error, |el, err| el.child(problem(format!("Couldn't check for newer comments: {err}"), theme::AMBER)))
                .children(list.iter().take(PREVIEW_COMMENTS).enumerate().map(|(i, comment)| self.render_comment(pr, i, comment, cx)))
                .into_any_element(),
        };
        // GitHub doesn't count what reviews say; the list has it.
        let listed = fetched.and_then(|f| f.list.as_ref()).map_or(0, |list| list.len() as u32);
        let total = pr.comments.map(|n| format!(" · {}", n.max(listed))).unwrap_or_default();
        let copy = act(ui::ghost_icon("preview-copy", IconName::Copy).size(px(22.)), Hub::copy_branch, cx).tooltip_key("Copy the branch name", "Y");

        ui::card()
            .id("pr-preview")
            .w(px(380.))
            .flex_shrink_0()
            .pb_4()
            .child(
                h_flex()
                    .px_5()
                    .pt_4()
                    .gap_2()
                    .child(ui::pill(label, hex))
                    .child(ui::truncated(format!("#{} · {}", pr.number, pr.repo)).flex_1().text_size(px(13.)).text_color(c(TEXT_FAINT)))
                    .child(ui::ghost_icon("close-preview", IconName::X).tooltip_key("Close", "Space").on_click(cx.listener(|this, _, _, cx| {
                        this.pr_preview = None;
                        cx.notify();
                    }))),
            )
            .child(div().px_5().pt_2().text_size(px(16.)).font_semibold().child(self.render_pr_title("preview-title", pr, cx)))
            .when(!branches.is_empty(), |el| {
                el.child(h_flex().px_5().pt_1().gap_1().child(ui::truncated(branches).text_size(px(13.)).text_color(c(TEXT_FAINT))).child(copy))
            })
            .children(self.render_pr_tickets("preview", pr, cx).map(|row| div().px_5().pt_2().child(row)))
            .child(
                h_flex()
                    .px_5()
                    .pt_2()
                    .gap_2()
                    .child(ui::avatar_img(&pr.author, pr.author_avatar.as_deref(), 20.))
                    .child(ui::faint(format!("{} · updated {}", pr.author, ago(&pr.updated)))),
            )
            .when_some(note, |el, (note, hex)| el.child(div().px_5().pt_3().text_size(px(14.)).font_medium().text_color(c(hex)).child(note)))
            .child(self.render_review_actions(pr, cx))
            .child(
                h_flex()
                    .px_5()
                    .pt_2()
                    .gap_2()
                    .flex_wrap()
                    .child({
                        let id = pr.identity();
                        ui::outline_button("preview-page", Some(IconName::Maximize2), "Open PR page")
                            .tooltip_key("Its changes and timeline, on a page of its own", "⏎")
                            .on_click(cx.listener(move |this, _, _, cx| this.open_pr_page(&id, cx)))
                    })
                    .child(act(ui::outline_button("preview-checkout", Some(IconName::GitBranch), "Check out"), Hub::checkout_pr, cx).tooltip_key(
                        match self.checkout_target(pr) {
                            Ok(_) if self.checkout_opens_in_place(pr) => "Open the branch in the IDE where it's checked out".to_string(),
                            Ok((i, _)) => format!("Check the branch out in a new worktree next to {} and open it in the IDE (asks first)", self.projects[i].name),
                            Err(why) => why,
                        },
                        "C",
                    ))
                    .child(act(ui::outline_button("preview-open", Some(IconName::ExternalLink), format!("Open in {}", pr.provider.label())), |_, pr, cx| {
                        crate::sandbox::open_url(cx, &pr.url)
                    }, cx).tooltip_key("Open it in the browser", "O"))
                    .child(
                        Button::new("preview-more")
                            .outline()
                            .icon(IconName::Ellipsis)
                            .tooltip(format!("{}, merge, its build and the rest", crate::review::decline_label(pr.provider)))
                            .dropdown_menu_with_anchor(Anchor::TopRight, self.pr_menu(pr, cx)),
                    ),
            )
            .children(self.render_pr_description("preview-description", pr, cx).map(|text| v_flex().child(section("Description".into())).child(div().px_5().py_1().child(text))))
            .child(section(format!("Reviewers · {}", pr.reviewers.len())))
            .when(pr.reviewers.is_empty(), |el| el.child(div().px_5().py_1().child(ui::faint(if pr.details { "Nobody asked yet" } else { "Not loaded yet" }))))
            .children(pr.reviewers.iter().map(|r| {
                let you = me.iter().any(|m| m.eq_ignore_ascii_case(&r.name));
                let (verdict, hex) = verdict_label(r.review);
                h_flex()
                    .px_5()
                    .py_1()
                    .gap_2()
                    .text_size(px(14.))
                    .child(ui::avatar_img(&r.name, r.avatar.as_deref(), 22.))
                    .child(div().flex_1().min_w_0().truncate().child(if you { format!("{} (you)", r.name) } else { r.name.clone() }))
                    .child(div().text_size(px(13.)).text_color(c(hex)).child(verdict))
            }))
            .child(section("Builds".into()))
            .children(checks)
            .children(merge_checks_section(pr))
            .when_some(pr.tasks.filter(|t| t.total > 0), |el, tasks| {
                el.child(section(format!("Tasks · {} of {} open", tasks.open, tasks.total))).children(pr.open_tasks.iter().map(|task| {
                    h_flex()
                        .px_5()
                        .py_1()
                        .gap_2()
                        .items_start()
                        .text_size(px(14.))
                        .child(Icon::new(IconName::Square).xsmall().mt(px(3.)).text_color(c(theme::AMBER)))
                        .child(div().flex_1().min_w_0().child(task.clone()))
                }))
            })
            .child(h_flex().items_end().child(section(format!("Latest comments{total}")).flex_1()).child(div().pr_4().child(self.render_comment_button(pr, cx))))
            .children(sending)
            .child(comments)
            .into_any_element()
    }

    /// A PR row's right-click menu: what the preview pane offers, without opening it.
    pub(crate) fn pr_menu(&self, pr: &PullRequest, cx: &mut Context<Self>) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let hub = cx.entity().downgrade();
        let pr = pr.clone();
        let checkout = self.checkout_target(&pr).map(|_| ());
        // "…" only while it asks first.
        let checkout_label = if self.checkout_opens_in_place(&pr) { "Check out" } else { "Check out…" };
        let branch = pr.source_branch.as_ref().map(|_| ()).ok_or_else(|| "branch unknown".to_string());
        let approve = self.can_approve(&pr).map_err(str::to_string);
        let taken_back = self.can_unapprove(&pr).ok();
        let changes = self.can_request_changes(&pr).map_err(str::to_string);
        let merge = if pr.mergeable() { Ok(()) } else { Err(lower_first(&standing_note(&pr, &self.me_names()))) };
        let ready = self.can_mark_ready(&pr).map_err(str::to_string);
        let decline = if pr.state.is_open() { Ok(()) } else { Err("it isn't open".to_string()) };
        let build = pr.build_link().map(|_| ()).ok_or_else(|| "no build link".to_string());
        let open = format!("Open in {}", pr.provider.label());
        let decline_label = format!("{}…", crate::review::decline_label(pr.provider));
        move |menu, _, _| {
            let item = |label: &str, icon: IconName, run: fn(&mut Hub, &PullRequest, &mut Context<Hub>)| {
                let (hub, pr) = (hub.clone(), pr.clone());
                PopupMenuItem::new(label.to_string()).icon(icon).on_click(move |_, _, cx| {
                    hub.update(cx, |this, cx| run(this, &pr, cx)).ok();
                })
            };
            let maybe = |allowed: &Result<(), String>, label: &str, icon: IconName, run: fn(&mut Hub, &PullRequest, &mut Context<Hub>)| match allowed {
                Ok(()) => item(label, icon, run),
                Err(why) => PopupMenuItem::new(disabled_label(label, why)).icon(icon).disabled(true),
            };
            menu.item(item("Preview", IconName::PanelRight, |this, pr, cx| {
                this.pr_cursor = Some(pr.identity());
                this.preview_pr(pr.identity(), cx);
            }))
            .item(item(&open, IconName::ExternalLink, |_, pr, cx| crate::sandbox::open_url(cx, &pr.url)))
            .separator()
            .item(maybe(&checkout, checkout_label, IconName::GitBranch, Hub::checkout_pr))
            .item(maybe(&branch, "Copy branch name", IconName::Copy, Hub::copy_branch))
            .separator()
            .item(match taken_back {
                Some(Review::Approved) => item("Unapprove", IconName::Undo2, Hub::unapprove_pr),
                _ => maybe(&approve, "Approve", IconName::CircleCheck, Hub::approve_pr),
            })
            .item(match taken_back {
                Some(Review::ChangesRequested) => item("Withdraw your change request", IconName::Undo2, Hub::unapprove_pr),
                _ => maybe(&changes, "Request changes…", IconName::MessageSquareWarning, Hub::request_changes_pr),
            })
            .item(item("Comment…", IconName::MessageSquarePlus, Hub::comment_pr))
            .separator()
            .map(|menu| if pr.state == PrState::Draft { menu.item(maybe(&ready, "Ready for review", IconName::GitPullRequestArrow, Hub::ready_pr)) } else { menu })
            .item(maybe(&merge, "Merge", IconName::GitMerge, Hub::merge_pr))
            .item(maybe(&decline, &decline_label, IconName::GitPullRequestClosed, Hub::decline_pr))
            .item(maybe(&build, "Open its build", IconName::ExternalLink, Hub::open_build))
        }
    }

    /// The PR lists are being fetched on request (background checks don't count).
    pub(crate) fn prs_refreshing(&self) -> bool {
        self.overview_loading || !self.prs_looking.is_empty()
    }

    /// "Connected: GitHub · Bitbucket rate limited · retrying at 14:32": a provider that doesn't
    /// answer is still connected (it's kept), but never reads as fine.
    pub(crate) fn provider_summary(&self) -> String {
        let connected: Vec<Provider> = self.forge_status.iter().filter(|s| self.forges.supports(s.provider)).map(|s| s.provider).collect();
        if connected.is_empty() {
            return "No provider connected yet".into();
        }
        let (failing, fine): (Vec<Provider>, Vec<Provider>) = connected.into_iter().partition(|p| self.provider_trouble(*p).is_some());
        let mut parts: Vec<String> = Vec::new();
        if !fine.is_empty() {
            parts.push(format!("Connected: {}", fine.iter().map(|p| p.label()).collect::<Vec<_>>().join(", ")));
        }
        parts.extend(failing.into_iter().map(|p| format!("{} {}", p.label(), self.provider_trouble(p).unwrap_or_default())));
        parts.join(" · ")
    }

    /// "rate limited · retrying at 14:32" while a connected provider's lists don't answer.
    pub(crate) fn provider_trouble(&self, provider: Provider) -> Option<String> {
        let error = [&self.reviewing, &self.mine].into_iter().find_map(|found| found.failed.iter().zip(&found.errors).find(|(p, _)| **p == provider).map(|(_, e)| e))?;
        Some(self.trouble_note(error.contains("(429)")))
    }

    /// "Bitbucket Cloud rate limited · retrying at 14:32" while a provider of `found` doesn't
    /// answer: the same words and time as the PR page's header.
    pub(crate) fn unavailable(&self, found: &Found) -> Option<String> {
        if found.errors.is_empty() {
            return None;
        }
        let names: Vec<&str> = found.failed.iter().map(|p| p.label()).collect();
        let names = if names.is_empty() { "A provider".to_string() } else { names.join(", ") };
        Some(format!("{names} {}", self.trouble_note(found.errors.iter().all(|e| e.contains("(429)")))))
    }

    fn trouble_note(&self, rate_limited: bool) -> String {
        let retry = self.next_check.map_or("retrying".into(), ui::retry_note);
        if rate_limited { format!("rate limited · {retry}") } else { format!("unavailable · {retry}") }
    }

    /// A provider's Settings status: its login, unless its lists don't answer right now.
    pub(crate) fn forge_status_line(&self, provider: Provider) -> AnyElement {
        let status = self.forge_status.iter().find(|s| s.provider == provider);
        match (status, self.provider_trouble(provider)) {
            (Some(s), Some(trouble)) if s.ok => {
                let text = format!("{} {trouble} ({})", provider.label(), s.message.replacen("Connected", "connected", 1));
                // Wraps: with a server's long host it's wider than the space beside the buttons.
                h_flex()
                    .min_w_0()
                    .items_start()
                    .gap_2()
                    .text_size(px(14.))
                    .text_color(c(theme::AMBER))
                    .child(ui::dot(theme::AMBER, 8.).mt(px(6.)))
                    .child(div().min_w_0().child(text))
                    .into_any_element()
            }
            _ => status_line(status).into_any_element(),
        }
    }
}

/// A PR row: state tile, title + details, reviewers, where it stands (for you, when it is one of
/// your review requests: `review`). `me`: your names, so your own reviews read "you". The caller
/// decides what a click does.
/// `tickets`: the chips of the tickets it names (see `pr_tickets`), after the title; on a narrow
/// row (not `wide`) after the details under it, so the title keeps the line.
pub(crate) fn pr_row(index: usize, pr: &PullRequest, review: Option<Queue>, wide: bool, me: &[String], tickets: Option<AnyElement>) -> Stateful<Div> {
    let branches = match (&pr.source_branch, &pr.target_branch) {
        (Some(s), Some(t)) if wide => Some(format!("{s} → {t}")),
        _ => None,
    };
    let details: Vec<String> = [Some(format!("#{}", pr.number)), Some(pr.repo.clone()), branches, Some(ago(&pr.updated))]
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        .collect();
    let (title_tickets, detail_tickets) = if wide { (tickets, None) } else { (None, tickets) };
    // Whole parts only: "#12 · shop-api" rather than "#12 · shop-a…"; the first ends in "…" when
    // even it doesn't fit, and hovering shows them all when some are cut.
    let details = ui::whole_parts(("pr-details", index), details, "  ·  ", 21.5).text_size(px(13.)).text_color(c(TEXT_FAINT));
    let (label, hex) = badge(pr, review);
    let lines = v_flex()
        .flex_1()
        .min_w_0()
        .gap(px(2.))
        .child(h_flex().min_w_0().gap_2().child(details.flex_1()).children(detail_tickets))
        .child(pr_facts(pr, me, review, !wide).flex_wrap().h(px(20.)));
    let title = h_flex().min_w_0().gap_2().child(ui::truncated(pr.title.clone()).flex_shrink(1.).text_size(px(15.)).font_medium().text_color(c(TEXT))).children(title_tickets);
    // Narrow (Home, beside the side panel): the badge sits beside the lines under the title, so
    // the title has the row's whole width.
    let (pill, lines) = if wide { (Some(ui::pill(label, hex)), lines) } else { (None, h_flex().flex_1().min_w_0().gap_2().child(lines).child(ui::pill(label, hex))) };
    ui::table_row(("pr", index), false)
        .py_2()
        .child(ui::icon_tile(pr_icon(pr.state), pr_hex(pr.state), 34.))
        .child(div().id(("pr-author", index)).child(ui::avatar_img(&pr.author, pr.author_avatar.as_deref(), 26.)).tooltip_text(format!("{} – author", pr.author)))
        .child(v_flex().flex_1().min_w_0().gap(px(2.)).child(title).child(lines))
        .when(wide, |el| {
            el.child(h_flex().gap_1().children(pr.reviewers.iter().take(5).enumerate().map(|(i, r)| {
                let ring = match r.review {
                    Review::Approved => c(GREEN),
                    Review::ChangesRequested => c(RED),
                    Review::Pending => c(theme::CARD),
                };
                let you = if me.iter().any(|m| m.eq_ignore_ascii_case(&r.name)) { " (you)" } else { "" };
                div()
                    .id(SharedString::from(format!("pr-reviewer-{index}-{i}")))
                    .child(ui::avatar_img(&r.name, r.avatar.as_deref(), 26.).border_2().border_color(ring))
                    .tooltip_text(format!("{}{you} – {}", r.name, verdict_label(r.review).0.to_lowercase()))
            })))
        })
        .children(pill)
}

/// The heading of one review-queue group, with how many it holds.
fn queue_header(queue: Queue, n: usize) -> Stateful<Div> {
    let why = match queue {
        Queue::NeedsYou => "Asking for your review; you haven't reviewed them yet. They need you",
        Queue::Updated => "You reviewed them, and commits came in since. They need you again",
        Queue::WaitingOnAuthor => "You requested changes; the author hasn't pushed since",
        Queue::YouApproved => "You approved them, and nothing changed since",
        Queue::Draft => "Not ready for review yet",
    };
    h_flex()
        .id(SharedString::from(format!("queue-{queue:?}")))
        .px_5()
        .pt_3()
        .pb_1()
        .gap_2()
        .border_t_1()
        .border_color(c(theme::BORDER_SUBTLE))
        .text_size(px(12.))
        .font_medium()
        .text_color(c(if queue.needs_you() { theme::accent() } else { TEXT_FAINT }))
        .tooltip_text(why)
        .child(queue.label().to_uppercase())
        .child(div().text_color(c(TEXT_FAINT)).child(n.to_string()))
}

/// Under a list that leaves rows out: how many, by what, and the failing builds of your own PRs
/// among them (`me`: your names), which shouldn't go unseen; another author's is theirs to fix.
/// The caller adds the button that shows them.
fn hidden_note(hidden: &[&PullRequest], me: &[String], narrowing: Narrowing) -> Div {
    let failing: Vec<String> = hidden
        .iter()
        .filter(|pr| me.iter().any(|m| m.eq_ignore_ascii_case(&pr.author)) && pr.build.is_some_and(|b| b.state == BuildState::Failed))
        .map(|pr| format!("#{}", pr.number))
        .collect();
    let mut text = format!("{} hidden by {}", ui::count(hidden.len(), "more pull request"), narrowing.names());
    match failing.as_slice() {
        [] => {}
        [one] => text.push_str(&format!(" · {one} has a failing build")),
        many => text.push_str(&format!(" · {} have failing builds", many.join(", "))),
    }
    h_flex()
        .px_5()
        .py_3()
        .gap_3()
        .border_t_1()
        .border_color(c(theme::BORDER_SUBTLE))
        .text_size(px(13.))
        .text_color(c(if failing.is_empty() { TEXT_FAINT } else { theme::AMBER }))
        .child(Icon::new(if failing.is_empty() { IconName::EyeOff } else { IconName::TriangleAlert }).small())
        .child(div().flex_1().min_w_0().child(text))
}

/// The PRs `tab` lists before any narrowing, of `found` (its whole list). Review requests and
/// yours only while open: one declined from Ultira leaves at once, as every count of them says,
/// not at the next check ("Recently closed" has it then). The Ticket tab lists closed ones too.
pub(crate) fn listed(found: &Found, tab: PrTab) -> impl Iterator<Item = &PullRequest> {
    found.pull_requests.iter().filter(move |pr| tab == PrTab::Ticket || pr.state.is_open())
}

/// Whether Check out just opens the branch where it is checked out already (the main checkout
/// included, also while being rebased there) rather than making a new folder for it.
fn opens_in_place(plan: &Plan) -> bool {
    matches!(plan, Plan::Current | Plan::InWorktree(_))
}

/// What Check out's question names: the branch, the folder it makes and the IDE that opens.
fn checkout_facts(branch: &str, folder: &str, ide: Option<&str>) -> [(&'static str, String); 3] {
    [
        ("Branch", branch.to_string()),
        ("New folder", folder.to_string()),
        ("Opens in", ide.map_or_else(|| "no IDE: none is set for this project".to_string(), str::to_string)),
    ]
}

/// How many review requests need you, as a sentence for a tooltip.
pub(crate) fn needing_words(needs: usize) -> String {
    match needs {
        0 => "None needs your review right now".to_string(),
        1 => "1 needs your review".to_string(),
        n => format!("{n} need your review"),
    }
}

/// The Review tab's tooltip: all review requests (the tab's count) and how many of them need
/// your review (its dot), so the two read as the two numbers they are.
fn review_split(needs: &str, asked: &str) -> String {
    if asked == "—" {
        return "Not every provider has answered: no count yet".to_string();
    }
    let requests = if asked == "1" { "review request" } else { "review requests" };
    let needing = match needs {
        "0" => "none needs your review".to_string(),
        "1" => "1 needs your review".to_string(),
        n => format!("{n} need your review"),
    };
    format!("{asked} {requests} · {needing}")
}

/// The review list's count with how many of the rows it counts need you ("5 · 2 need you");
/// only the count when none do, so it never sits over "Nothing needs your review" claiming
/// otherwise.
fn with_needs_you(count: String, needs: usize) -> String {
    match needs {
        0 => count,
        1 => format!("{count} · 1 needs you"),
        n => format!("{count} · {n} need you"),
    }
}

/// The line over a review list in which no row needs you. `needing`: how many of all your review
/// requests do; a search hides those then, and the line says so rather than "nothing". Unknown
/// while a provider didn't answer: its review requests may need you.
fn nothing_needs_you(needing: Option<usize>) -> String {
    match needing {
        None => "None of these needs your review, but not every provider answered: theirs may.".to_string(),
        Some(0) => "Nothing needs your review right now.".to_string(),
        Some(1) => "None of these needs your review; the 1 that does is hidden by the search.".to_string(),
        Some(n) => format!("None of these needs your review; the {n} that do are hidden by the search."),
    }
}

/// The PR's one badge: where it stands, or for one of your review requests (`review`) where it
/// stands for you. A reviewer reads "Blocked" as nothing to do, so that stays for authors.
pub(crate) fn badge(pr: &PullRequest, review: Option<Queue>) -> (&'static str, u32) {
    match review {
        Some(Queue::NeedsYou) => ("Needs your review", theme::accent()),
        Some(Queue::Updated) => ("New commits", theme::accent()),
        Some(Queue::WaitingOnAuthor) => ("Waiting on author", TEXT_MUTED),
        Some(Queue::YouApproved) => ("You approved", GREEN),
        Some(Queue::Draft) | None => standing_pill(pr.standing()),
    }
}

/// Why a review request is your turn, as its reviewer sees it: whose turn it is ("Needs your
/// review") and whether it can be reviewed now ("build passing · 2 tasks open", maybe empty).
/// `None` while it isn't your turn.
fn your_turn(pr: &PullRequest, queue: Queue) -> Option<(&'static str, String)> {
    let turn = match queue {
        Queue::NeedsYou => "Needs your review",
        Queue::Updated => "New commits since your review",
        Queue::WaitingOnAuthor | Queue::YouApproved | Queue::Draft => return None,
    };
    let build = pr.build.map(|b| match b.state {
        BuildState::Passed => "build passing",
        BuildState::Failed => "build failing",
        BuildState::Running => "build running",
        BuildState::Stopped => "build stopped",
    });
    let tasks = pr.tasks.filter(|t| t.open > 0).map(|t| format!("{} open", ui::count(t.open as usize, "task")));
    Some((turn, [build.map(str::to_string), tasks].into_iter().flatten().collect::<Vec<_>>().join(" · ")))
}

/// [`your_turn`] in one line: "Needs your review · build passing · 2 tasks open".
fn review_note(pr: &PullRequest, queue: Queue) -> Option<String> {
    let (turn, why) = your_turn(pr, queue)?;
    Some(if why.is_empty() { turn.to_string() } else { format!("{turn} · {why}") })
}

/// The PR's badge by where it stands for its author.
fn standing_pill(standing: Standing) -> (&'static str, u32) {
    match standing {
        Standing::Ready => ("Ready to merge", GREEN),
        Standing::ChecksUnknown => ("Approved · checks unknown", theme::AMBER),
        Standing::Blocked => ("Blocked", RED),
        Standing::WaitingForBuild => ("Waiting for build", theme::AMBER),
        Standing::WaitingForReview => ("Waiting for review", theme::BLUE),
        Standing::Draft => ("Draft", TEXT_MUTED),
        Standing::Merged => ("Merged", theme::VIOLET),
        Standing::Declined => ("Declined", RED),
    }
}

/// What blocks the PR, most pressing first: "changes requested by Maria", "build failed",
/// "1 task open". First names keep it short; your own verdict reads "you".
fn blockers(pr: &PullRequest, me: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let by: Vec<String> = pr
        .changes_requested_by()
        .into_iter()
        .map(|name| if me.iter().any(|m| m.eq_ignore_ascii_case(name)) { "you".to_string() } else { name.split_whitespace().next().unwrap_or(name).to_string() })
        .collect();
    if !by.is_empty() {
        out.push(format!("changes requested by {}", by.join(", ")));
    }
    if pr.build.is_some_and(|b| b.state == BuildState::Failed) {
        out.push("build failed".into());
    }
    if let Some(t) = pr.tasks.filter(|t| t.open > 0) {
        out.push(format!("{} open", ui::count(t.open as usize, "task")));
    }
    out.extend(check_blockers(pr).into_iter().filter(|c| c.kind != CheckKind::Approvals).map(|c| lower_first(&check_need(c))));
    out
}

/// The provider's merge checks that keep the PR from being ready, beyond what Ultira names
/// itself (changes requested, a failed build, open tasks) and what only waits for a build.
pub(crate) fn check_blockers(pr: &PullRequest) -> Vec<&MergeCheck> {
    let failed = pr.build.is_some_and(|b| b.state == BuildState::Failed);
    let running = pr.build.is_some_and(|b| b.state == BuildState::Running);
    let tasks_open = pr.tasks.is_some_and(|t| t.open > 0);
    let changes = !pr.changes_requested_by().is_empty();
    pr.merge_checks
        .stopping(true)
        .into_iter()
        .filter(|c| c.status != CheckStatus::Pending)
        .filter(|c| match c.kind {
            CheckKind::Tasks => !tasks_open,
            CheckKind::ChangesRequested => !changes,
            CheckKind::Builds => !failed && !running,
            _ => true,
        })
        .collect()
}

/// What a check needs, saying so when the provider would merge anyway.
fn check_need(check: &MergeCheck) -> String {
    if check.blocking || check.status != CheckStatus::Failed {
        check.need().to_string()
    } else {
        format!("{} (not enforced)", check.need())
    }
}

/// The approvals a merge check still asks for: "Needs 2 approvals (has 1)".
fn approvals_needed(pr: &PullRequest) -> Option<String> {
    check_blockers(pr).into_iter().find(|c| c.kind == CheckKind::Approvals).map(check_need)
}

/// A menu item that can't run now, with why, without brackets in brackets: "Merge — needs 2
/// approvals, has 1".
fn disabled_label(label: &str, why: &str) -> String {
    format!("{label} — {}", why.replace(" (", ", ").replace(['(', ')'], ""))
}

fn lower_first(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map(|first| first.to_lowercase().chain(chars).collect()).unwrap_or_default()
}

/// Where the PR stands, in one line: "Blocked: changes requested by Maria · 1 task open".
pub(crate) fn standing_note(pr: &PullRequest, me: &[String]) -> String {
    match pr.standing() {
        Standing::Blocked => format!("Blocked: {}", blockers(pr, me).join(" · ")),
        Standing::WaitingForReview => approvals_needed(pr).unwrap_or_else(|| "Waiting for review".into()),
        Standing::WaitingForBuild => "Approved, waiting for the build".into(),
        Standing::ChecksUnknown => format!("Approved · {}'s merge checks unknown", pr.provider.label()),
        standing => standing_pill(standing).0.into(),
    }
}

/// "1 ready · 2 blocked · 1 waiting": open PRs by where they stand.
pub(crate) fn standing_summary<'a>(prs: impl Iterator<Item = &'a PullRequest>) -> String {
    let (mut ready, mut unknown, mut blocked, mut waiting, mut drafts) = (0, 0, 0, 0, 0);
    for pr in prs {
        match pr.standing() {
            Standing::Ready => ready += 1,
            Standing::ChecksUnknown => unknown += 1,
            Standing::Blocked => blocked += 1,
            Standing::WaitingForBuild | Standing::WaitingForReview => waiting += 1,
            Standing::Draft => drafts += 1,
            Standing::Merged | Standing::Declined => {}
        }
    }
    let draft = if drafts == 1 { "draft" } else { "drafts" };
    let parts: Vec<String> = [(ready, "ready"), (unknown, "approved, checks unknown"), (blocked, "blocked"), (waiting, "waiting"), (drafts, draft)]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, what)| format!("{n} {what}"))
        .collect();
    if parts.is_empty() { "none open".into() } else { parts.join(" · ") }
}

/// The preview's "Merge checks" section, like the provider's own list: each check with a pass
/// or fail icon and, while it fails, what it needs. Open PRs only.
pub(crate) fn merge_checks_section(pr: &PullRequest) -> Vec<AnyElement> {
    if pr.state != PrState::Open {
        return Vec::new();
    }
    let provider = pr.provider.label();
    let line = |text: String, hex: u32| div().px_5().py_1().text_size(px(13.)).text_color(c(hex)).child(text).into_any_element();
    let listed = pr.merge_checks.listed();
    let (passed, total) = pr.merge_checks.tally();
    let title = if total > 0 { format!("Merge checks · {passed} of {total} passed") } else { "Merge checks".to_string() };
    let mut out = vec![div().px_5().pt_4().pb_1().child(ui::th(&title)).into_any_element()];
    match &pr.merge_checks {
        MergeChecks::NotLoaded => out.push(div().px_5().py_1().child(ui::faint(if pr.details { "Not read for this pull request" } else { "Not loaded yet" })).into_any_element()),
        MergeChecks::Unknown(why) => out.push(line(format!("Couldn't read {provider}'s merge checks: {why}. Merging may still be refused."), theme::AMBER)),
        MergeChecks::Known(_) if listed.is_empty() => out.push(div().px_5().py_1().child(ui::faint(format!("None of {provider}'s merge checks blocks it"))).into_any_element()),
        MergeChecks::Known(_) => out.extend(listed.into_iter().enumerate().map(|(i, check)| {
            let (icon, hex) = merge_check_icon(check);
            let need = (check.status != CheckStatus::Passed).then(|| check_need(check));
            h_flex()
                .id(("preview-merge-check", i))
                .px_5()
                .py_1()
                .gap_2()
                .items_start()
                .text_size(px(14.))
                .child(Icon::new(icon).small().mt(px(2.)).text_color(c(hex)))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(check.name.clone())
                        .when_some(need.filter(|need| *need != check.name), |el, need| el.child(div().text_size(px(13.)).text_color(c(hex)).child(need))),
                )
                .into_any_element()
        })),
    }
    out
}

/// The merge checks in one line, for the PR page's header: the tally and, while one doesn't
/// pass, the first that doesn't (by name and what it needs) and how many more, with the icon
/// and colour of the worst. `None` for a PR that isn't open.
pub(crate) fn merge_checks_line(pr: &PullRequest) -> Option<(IconName, u32, String)> {
    if pr.state != PrState::Open {
        return None;
    }
    let provider = pr.provider.label();
    Some(match &pr.merge_checks {
        MergeChecks::NotLoaded => (IconName::ShieldCheck, TEXT_FAINT, format!("Merge checks · {}", if pr.details { "not read for this pull request" } else { "not loaded yet" })),
        MergeChecks::Unknown(why) => (IconName::ShieldAlert, theme::AMBER, format!("Merge checks unknown: {why}. Merging may still be refused")),
        MergeChecks::Known(_) => {
            let listed = pr.merge_checks.listed();
            let (passed, total) = pr.merge_checks.tally();
            // Failing ones first, the blocking before advice; then what still runs.
            let mut open: Vec<&&MergeCheck> = listed.iter().filter(|c| c.status != CheckStatus::Passed).collect();
            open.sort_by_key(|c| (c.status != CheckStatus::Failed, !c.blocking));
            match open.first() {
                None if total == 0 => (IconName::ShieldCheck, GREEN, format!("Merge checks · none of {provider}'s blocks it")),
                None => (IconName::ShieldCheck, GREEN, format!("Merge checks · all {total} passed")),
                Some(first) => {
                    let (_, hex) = merge_check_icon(first);
                    let need = check_need(first);
                    let what = if need == first.name { need } else { format!("{}: {}", first.name, lower_first(&need)) };
                    let more = if open.len() > 1 { format!(" · {} more", open.len() - 1) } else { String::new() };
                    (IconName::ShieldAlert, hex, format!("Merge checks · {passed} of {total} passed · {what}{more}"))
                }
            }
        }
    })
}

/// A merge check's icon: passed, failing (red where it blocks, amber where it's advice),
/// still running or not evaluated.
fn merge_check_icon(check: &MergeCheck) -> (IconName, u32) {
    match check.status {
        CheckStatus::Passed => (IconName::CircleCheck, GREEN),
        CheckStatus::Failed if check.blocking => (IconName::CircleAlert, RED),
        CheckStatus::Failed => (IconName::CircleAlert, theme::AMBER),
        CheckStatus::Pending => (IconName::LoaderCircle, theme::AMBER),
        CheckStatus::Unknown => (IconName::CircleDot, TEXT_FAINT),
    }
}

fn verdict_label(review: Review) -> (&'static str, u32) {
    match review {
        Review::Approved => ("Approved", GREEN),
        Review::ChangesRequested => ("Changes requested", RED),
        Review::Pending => ("Not reviewed yet", TEXT_MUTED),
    }
}

fn build_icon(state: BuildState) -> (IconName, u32) {
    match state {
        BuildState::Passed => (IconName::CircleCheck, GREEN),
        BuildState::Failed => (IconName::CircleX, RED),
        BuildState::Running => (IconName::LoaderCircle, theme::AMBER),
        BuildState::Stopped => (IconName::CircleSlash, TEXT_MUTED),
    }
}

/// Why the PR can't be checked out here.
fn checkout_blocker(pr: &PullRequest) -> String {
    match pr.source_branch {
        None => format!("{} didn't say which branch it is from", pr.provider.label()),
        Some(_) if pr.from_fork => "its branch is in a fork, not on origin".to_string(),
        Some(_) => format!("{} isn't cloned in your projects folders", pr.repo),
    }
}

/// A refused write usually means the token may only read: say which scope it needs.
pub(crate) fn write_hint(err: &anyhow::Error, provider: Provider) -> String {
    let text = format!("{err:#}");
    match provider {
        Provider::BitbucketCloud if text.contains("(403)") => format!("{text}. The API token needs the write:pullrequest scope (Settings › Bitbucket Cloud)"),
        _ => text,
    }
}


/// Provider row for Settings: status dot + message.
pub(crate) fn status_line(status: Option<&ForgeStatus>) -> impl IntoElement {
    let (hex, text) = match status {
        Some(s) if s.ok => (GREEN, s.message.clone()),
        Some(s) => (RED, s.message.clone()),
        None => (TEXT_FAINT, "Not connected".to_string()),
    };
    h_flex().gap_2().text_size(px(14.)).text_color(c(hex)).child(ui::dot(hex, 8.)).child(text)
}

/// "Daniel Terletzkiy" → "Daniel T." so several names fit on one line.
fn short_name(name: &str) -> String {
    let mut parts = name.split_whitespace();
    match (parts.next(), parts.last()) {
        (Some(first), Some(last)) => format!("{first} {}.", last.chars().next().unwrap_or_default()),
        (Some(first), None) => first.to_string(),
        _ => name.to_string(),
    }
}

/// One thing to know about a PR: spelled out (`full`) or as an icon count (`short`).
struct Fact {
    icon: IconName,
    hex: u32,
    full: String,
    short: String,
}

/// "Approved by you, Alex K.", or `only_you` when it's just you.
fn verdict(names: Vec<&str>, me: &[String], by: &str, only_you: &str) -> String {
    let (you, others): (Vec<&str>, Vec<&str>) = names.into_iter().partition(|n| me.iter().any(|m| m.eq_ignore_ascii_case(n)));
    if others.is_empty() {
        return only_you.to_string();
    }
    let names: Vec<String> = you.first().map(|_| "you".to_string()).into_iter().chain(others.into_iter().map(short_name)).collect();
    format!("{by} {}", names.join(", "))
}

/// Review verdicts, tasks, build and comments of a PR, most pressing first. One headline says
/// why it is where it is, and what it says isn't repeated: what blocks your own PR ("Blocked:
/// changes requested by Maria · 1 task open"), or for one of your review requests (`review`)
/// whether it can be reviewed now ("Build passing · 2 tasks open"; that it's your turn, its
/// badge says). A review request is never "Blocked" to you: its open tasks and red builds are
/// its author's to fix.
fn facts(pr: &PullRequest, me: &[String], review: Option<Queue>) -> Vec<Fact> {
    let fact = |rank: u8, icon, hex, full: String, short: String| (rank, Fact { icon, hex, full, short });
    let blocked = review.is_none() && pr.standing() == Standing::Blocked;
    let reviewable = review.and_then(|queue| your_turn(pr, queue)).map(|(_, why)| why).filter(|why| !why.is_empty()).map(|mut why| {
        why[..1].make_ascii_uppercase();
        why
    });
    let approvers = pr.approvers();
    let changes = pr.changes_requested_by();
    let pending = pr.reviewers.len() - approvers.len() - changes.len();
    let mut facts = Vec::new();
    if blocked {
        facts.push(fact(0, IconName::CircleX, RED, standing_note(pr, me), String::new()));
    } else if !changes.is_empty() {
        let n = changes.len().to_string();
        facts.push(fact(1, IconName::CircleX, RED, verdict(changes, me, "Changes requested by", "You requested changes"), n));
    }
    if let Some(note) = &reviewable {
        facts.push(fact(0, IconName::Eye, theme::accent(), note.clone(), String::new()));
    }
    // More approvals than it has, as the provider's merge checks ask: why it still waits.
    if let Some(need) = approvals_needed(pr).filter(|_| review.is_none() && pr.standing() == Standing::WaitingForReview) {
        facts.push(fact(0, IconName::CircleAlert, theme::AMBER, need, String::new()));
    }
    // A review request's merge checks are its author's: an unreviewed PR always lacks approvals.
    facts.extend(merge_checks_fact(pr).filter(|_| review.is_none()).map(|(rank, icon, hex, full, short)| fact(rank, icon, hex, full, short)));
    if !approvers.is_empty() {
        let n = approvers.len().to_string();
        facts.push(fact(6, IconName::CircleCheck, GREEN, verdict(approvers, me, "Approved by", "You approved"), n));
    }
    if pending > 0 {
        facts.push(fact(4, IconName::Clock, TEXT_MUTED, format!("{} pending", ui::count(pending, "review")), pending.to_string()));
    }
    if let Some(t) = pr.tasks {
        let short = format!("{}/{}", t.total - t.open, t.total);
        if t.open == 0 {
            facts.push(fact(7, IconName::ListChecks, GREEN, format!("{} done", ui::count(t.total as usize, "task")), short));
        } else if !blocked && reviewable.is_none() {
            facts.push(fact(2, IconName::ListTodo, theme::AMBER, format!("{} of {} open", t.open, ui::count(t.total as usize, "task")), short));
        }
    }
    if let Some(b) = pr.build.filter(|b| !(blocked && b.state == BuildState::Failed) && reviewable.is_none()) {
        let short = format!("{}/{}", b.passed, b.total);
        facts.push(match b.state {
            BuildState::Failed => fact(0, IconName::CircleX, RED, format!("Build failed {short}"), short),
            BuildState::Running => fact(3, IconName::LoaderCircle, theme::AMBER, format!("Build running {short}"), short),
            BuildState::Stopped => fact(5, IconName::CircleSlash, TEXT_MUTED, "Build stopped".into(), String::new()),
            BuildState::Passed => fact(8, IconName::CircleCheck, GREEN, format!("Build passed {short}"), short),
        });
    }
    if let Some(n) = pr.comments.filter(|n| *n > 0) {
        facts.push(fact(9, IconName::MessageSquare, TEXT_MUTED, ui::count(n as usize, "comment"), n.to_string()));
    }
    facts.sort_by_key(|(rank, _)| *rank);
    facts.into_iter().map(|(_, f)| f).collect()
}

/// The provider's merge checks in a few characters: "5 of 6 merge checks pass" ("5/6"), with
/// the color of the worst one. Open PRs only, and only once read.
fn merge_checks_fact(pr: &PullRequest) -> Option<(u8, IconName, u32, String, String)> {
    if pr.state != PrState::Open {
        return None;
    }
    match &pr.merge_checks {
        MergeChecks::Known(_) => {
            let (passed, listed) = pr.merge_checks.tally();
            let stopping = pr.merge_checks.stopping(true);
            let hex = if stopping.iter().any(|c| c.blocking && c.status == CheckStatus::Failed) {
                RED
            } else if stopping.is_empty() && passed == listed {
                GREEN
            } else {
                theme::AMBER
            };
            let short = format!("{passed}/{listed}");
            (listed > 0).then(|| (if passed == listed { 8 } else { 5 }, IconName::ShieldCheck, hex, format!("{passed} of {listed} merge checks pass"), short))
        }
        MergeChecks::Unknown(_) => Some((5, IconName::ShieldCheck, theme::AMBER, "Merge checks unknown".into(), "?".into())),
        MergeChecks::NotLoaded => None,
    }
}

/// A PR's facts as one line (`review`: as [`facts`] takes it). `compact` (narrow cards) spells
/// out only the most pressing one and keeps the rest to icon counts with the words in a tooltip,
/// so nothing that matters is cut off.
/// A fact that doesn't fit drops off whole ("3 comm" never shows); the first ends in "…" when even
/// it doesn't.
pub(crate) fn pr_facts(pr: &PullRequest, me: &[String], review: Option<Queue>, compact: bool) -> Div {
    h_flex().gap_x_3().gap_y(px(2.)).min_w_0().overflow_hidden().children(facts(pr, me, review).into_iter().enumerate().map(|(i, f)| {
        let short = compact && i > 0;
        h_flex()
            .id(("fact", i))
            .map(|el| if i == 0 { el.min_w_0().flex_shrink(1.) } else { el.flex_shrink_0() })
            .gap_1()
            .text_size(px(12.))
            .text_color(c(f.hex))
            .child(Icon::new(f.icon).xsmall().flex_shrink_0())
            .child(if short { div().child(f.short).into_any_element() } else { ui::truncated(f.full.clone()).into_any_element() })
            .when(short, |el| el.tooltip_text(f.full))
    }))
}

#[cfg(test)]
mod tests {
    use super::{PrFilter, PrFilters, PrTab, badge, checkout_facts, facts, needing_words, nothing_needs_you, opens_in_place, pr_matches_text, review_note, review_split, standing_summary, with_needs_you};
    use ultira_forge::{Build, BuildState, CheckKind, CheckStatus, MergeCheck, MergeChecks, PrState, Provider, PullRequest, Queue, Review, Reviewer, Standing, Tasks};

    fn pr() -> PullRequest {
        PullRequest {
            provider: Provider::BitbucketCloud,
            repo: "acme/web-shop".into(),
            number: 87,
            title: "SHOP-142 Coupon codes".into(),
            description: String::new(),
            linked_issues: Vec::new(),
            state: PrState::Open,
            author: "Alex Kim".into(),
            author_avatar: None,
            source_branch: None,
            target_branch: None,
            url: String::new(),
            updated: String::new(),
            details: true,
            reviewers: vec![
                Reviewer { name: "Sam Rivera".into(), review: Review::Approved, avatar: None, commit: None },
                Reviewer { name: "Maria Lopez".into(), review: Review::Pending, avatar: None, commit: None },
            ],
            comments: Some(3),
            tasks: Some(Tasks { open: 1, total: 1 }),
            build: Some(Build { state: BuildState::Failed, passed: 1, total: 3 }),
            head: None,
            checks: Vec::new(),
            open_tasks: Vec::new(),
            from_fork: false,
            closed_by: None,
            merge_checks: Default::default(),
        }
    }

    fn texts(pr: &PullRequest) -> Vec<String> {
        reviewed(pr, None)
    }

    #[test]
    fn the_list_search_finds_half_remembered_words() {
        let mut pr = pr();
        pr.source_branch = Some("feature/SHOP-142-coupon-validation".into());
        let finds = |q: &str| pr_matches_text(&pr, q);
        assert!(finds("") && finds("coupons shop") && finds("validating coupon") && finds("alex web-shop"), "any order, any form, any field");
        assert!(finds("cuopon"), "one typo in a longer word");
        assert!(finds("#87") && finds("87") && !finds("#8"), "#87 is only the number");
        assert!(!finds("payments"));
    }

    /// The facts as `review` (one of your review requests, where it stands for you) shows them.
    fn reviewed(pr: &PullRequest, review: Option<Queue>) -> Vec<String> {
        facts(pr, &["sam rivera".into()], review).into_iter().map(|f| f.full).collect()
    }

    #[test]
    fn the_most_pressing_fact_comes_first() {
        assert_eq!(texts(&pr()), ["Blocked: build failed · 1 task open", "1 review pending", "You approved", "3 comments"]);
    }

    #[test]
    fn blocked_names_who_and_what() {
        let mut pr = pr();
        pr.build = Some(Build { state: BuildState::Passed, passed: 3, total: 3 });
        pr.reviewers[1].review = Review::ChangesRequested;
        assert_eq!(texts(&pr)[0], "Blocked: changes requested by Maria · 1 task open");
        pr.tasks = Some(Tasks { open: 0, total: 1 });
        pr.reviewers[1].review = Review::Pending;
        assert_eq!(texts(&pr)[..2], ["1 review pending", "You approved"], "nothing blocks: no headline");
        let mut draft = pr.clone();
        draft.state = PrState::Draft;
        assert_eq!(standing_summary([&pr, &draft].into_iter()), "1 approved, checks unknown · 1 draft", "never “ready” unread");
        pr.merge_checks = MergeChecks::Known(Vec::new());
        assert_eq!(standing_summary([&pr, &pr, &draft].into_iter()), "2 ready · 1 draft");
    }

    /// check24/thv-infrastructure #192: one build passed, one approval, Bitbucket's branch
    /// asks for two. The row said "Ready to merge"; Merge failed with "HTTP 400".
    #[test]
    fn a_pr_short_of_approvals_says_how_many_it_needs() {
        let mut pr = pr();
        pr.reviewers = ["Jonas Weber", "Priya N", "Alex Kim", "Maria Lopez", "Chen Wei"].iter().map(|n| Reviewer { name: (*n).into(), review: Review::Pending, avatar: None, commit: None }).collect();
        pr.reviewers[0].review = Review::Approved;
        pr.author = "Sam Rivera".into();
        (pr.tasks, pr.comments) = (None, None);
        pr.build = Some(Build { state: BuildState::Passed, passed: 1, total: 1 });
        let check = |kind, name: &str, status, need: &str| MergeCheck { kind, name: name.into(), status, blocking: status == CheckStatus::Failed, problem: (status != CheckStatus::Passed).then(|| need.into()), precondition: false };
        pr.merge_checks = MergeChecks::Known(vec![
            check(CheckKind::Approvals, "2+ approvals", CheckStatus::Failed, "Needs 2 approvals (has 1)"),
            check(CheckKind::CommitsBehind, "Up to 49 commits behind the destination branch", CheckStatus::Passed, ""),
            check(CheckKind::Approvals, "1+ approval from default reviewers", CheckStatus::Passed, ""),
            check(CheckKind::ChangesRequested, "No changes requested", CheckStatus::Passed, ""),
            check(CheckKind::Comments, "All comments resolved", CheckStatus::Passed, ""),
            check(CheckKind::Tasks, "All tasks resolved", CheckStatus::Passed, ""),
        ]);
        assert_eq!(badge(&pr, None).0, "Waiting for review", "not “Ready to merge”");
        assert!(!pr.mergeable() && !PrFilter::Ready.matches(&pr, None));
        assert_eq!(texts(&pr), ["Needs 2 approvals (has 1)", "4 reviews pending", "5 of 6 merge checks pass", "Approved by Jonas W.", "Build passed 1/1"]);
        assert_eq!(super::standing_note(&pr, &[]), "Needs 2 approvals (has 1)");

        // Something other than approvals blocks: named after "Blocked".
        pr.reviewers[1].review = Review::Approved;
        let MergeChecks::Known(checks) = &mut pr.merge_checks else { unreachable!() };
        checks[0].status = CheckStatus::Passed;
        checks[1] = check(CheckKind::CommitsBehind, "Up to 49 commits behind the destination branch", CheckStatus::Failed, "52 commits behind the destination branch (up to 49)");
        assert_eq!(texts(&pr)[0], "Blocked: 52 commits behind the destination branch (up to 49)");
        assert_eq!(badge(&pr, None).0, "Blocked");

        // Unread: approved, never "Ready to merge".
        pr.merge_checks = MergeChecks::Unknown("this token may not read them (403)".into());
        assert_eq!(badge(&pr, None).0, "Approved · checks unknown");
        assert!(pr.mergeable(), "Merge may try: Bitbucket decides and says why");
        assert!(texts(&pr).contains(&"Merge checks unknown".to_string()));
    }

    #[test]
    fn a_disabled_menu_item_says_why_without_nested_brackets() {
        assert_eq!(super::disabled_label("Merge", "needs 2 approvals (has 1)"), "Merge — needs 2 approvals, has 1");
        assert_eq!(super::disabled_label("Open its build", "no build link"), "Open its build — no build link");
        assert_eq!(super::disabled_label("Merge", &super::lower_first("Blocked: changes requested by Maria")), "Merge — blocked: changes requested by Maria", "names keep their capitals");
    }

    /// The PR page's one line of merge checks names the one that fails, so it is never only in
    /// the folded list.
    #[test]
    fn the_merge_check_line_names_what_fails() {
        let mut pr = pr();
        let check = |name: &str, status, blocking, need: Option<&str>| MergeCheck { kind: CheckKind::Approvals, name: name.into(), status, blocking, problem: need.map(str::to_string), precondition: false };
        let line = |pr: &PullRequest| super::merge_checks_line(pr).map(|(_, hex, text)| (hex, text));
        assert_eq!(line(&pr), Some((super::TEXT_FAINT, "Merge checks · not read for this pull request".to_string())));
        pr.merge_checks = MergeChecks::Known(vec![
            check("All tasks resolved", CheckStatus::Failed, false, Some("Tasks are still open")),
            check("2+ approvals", CheckStatus::Failed, true, Some("Needs 2 approvals (has 1)")),
            check("No changes requested", CheckStatus::Passed, true, None),
            check("Builds pass", CheckStatus::Pending, false, None),
        ]);
        assert_eq!(line(&pr), Some((super::RED, "Merge checks · 1 of 4 passed · 2+ approvals: needs 2 approvals (has 1) · 2 more".to_string())), "the blocking failure first");
        pr.merge_checks = MergeChecks::Known(vec![check("No changes requested", CheckStatus::Passed, true, None), check("2+ approvals", CheckStatus::Passed, true, None)]);
        assert_eq!(line(&pr), Some((super::GREEN, "Merge checks · all 2 passed".to_string())));
        pr.state = PrState::Merged;
        assert_eq!(line(&pr), None);
    }

    #[test]
    fn your_own_review_reads_you() {
        let mut pr = pr();
        pr.reviewers[1].review = Review::Approved;
        assert!(texts(&pr).contains(&"Approved by you, Maria L.".to_string()));
        pr.reviewers[0].review = Review::ChangesRequested;
        assert_eq!(texts(&pr)[0], "Blocked: changes requested by you · build failed · 1 task open");
    }

    #[test]
    fn a_review_request_is_never_blocked_to_its_reviewer() {
        let me = ["sam rivera".to_string()];
        let mut pr = pr();
        pr.reviewers[0].review = Review::Pending;
        pr.build = Some(Build { state: BuildState::Passed, passed: 2, total: 2 });
        pr.tasks = Some(Tasks { open: 2, total: 3 });
        assert_eq!((pr.standing(), badge(&pr, None).0), (Standing::Blocked, "Blocked"), "its author's list");
        let queue = pr.queue(&me, None);
        assert_eq!(badge(&pr, Some(queue)).0, "Needs your review");
        assert_eq!(review_note(&pr, queue).as_deref(), Some("Needs your review · build passing · 2 tasks open"));
        assert_eq!(reviewed(&pr, Some(queue)), ["Build passing · 2 tasks open", "2 reviews pending", "3 comments"], "its badge says whose turn");
        assert!(PrFilter::Blocked.matches(&pr, None) && !PrFilter::Blocked.matches(&pr, Some(queue)), "the Ticket tab's Blocked chip goes by the badge");
        pr.reviewers[0].review = Review::ChangesRequested;
        let queue = pr.queue(&me, None);
        assert_eq!((queue, badge(&pr, Some(queue)).0), (Queue::WaitingOnAuthor, "Waiting on author"));
        assert_eq!(reviewed(&pr, Some(queue))[..2], ["You requested changes", "2 of 3 tasks open"], "nothing is your turn: just the facts");
    }

    #[test]
    fn each_tab_keeps_its_own_filter() {
        let mut filters = PrFilters::default();
        *filters.of_mut(PrTab::Reviewing) = super::Narrowing { filter: PrFilter::OpenTasks, hide_drafts: true };
        let mut draft = pr();
        draft.state = PrState::Draft;
        assert!(!filters.of(PrTab::Reviewing).keeps(&draft, None));
        assert!(filters.of(PrTab::Mine).keeps(&draft, None), "your own failing draft stays in your list");
        assert_eq!(filters.of(PrTab::Reviewing).names(), "the “Open tasks” filter and Hide drafts");
        assert!(!PrFilter::chips(PrTab::Reviewing).contains(&PrFilter::Blocked), "where a request stands for you is its group");
        assert_eq!([PrFilter::OpenTasks.next(PrTab::Reviewing), PrFilter::Blocked.next(PrTab::Mine)], [PrFilter::All, PrFilter::ChangesRequested]);
    }

    #[test]
    fn needs_your_review_only_ever_counts_what_needs_you() {
        assert_eq!(review_split("2", "5"), "5 review requests · 2 need your review");
        assert_eq!(review_split("1", "5"), "5 review requests · 1 needs your review");
        assert_eq!(review_split("0", "1"), "1 review request · none needs your review");
        assert_eq!(review_split("—", "—"), "Not every provider has answered: no count yet", "never “— review requests”");
        assert_eq!(with_needs_you("5".into(), 2), "5 · 2 need you");
        assert_eq!(needing_words(0), "None needs your review right now");
        assert_eq!(needing_words(1), "1 needs your review");
        assert_eq!(needing_words(3), "3 need your review");
        assert_eq!(with_needs_you("3 of 5".into(), 1), "3 of 5 · 1 needs you");
        assert_eq!(with_needs_you("5".into(), 0), "5", "never a number over “Nothing needs your review”");
        assert_eq!(nothing_needs_you(Some(0)), "Nothing needs your review right now.");
        assert!(nothing_needs_you(None).contains("not every provider answered"), "never “nothing” while one didn't");
        assert_eq!(nothing_needs_you(Some(2)), "None of these needs your review; the 2 that do are hidden by the search.");
        // "Need you" is the two your-turn groups together, never the name of one of them.
        assert!(Queue::ALL.iter().all(|q| !q.label().to_lowercase().contains("need")));
    }

    #[test]
    fn check_out_asks_only_before_making_a_folder() {
        let wt = |path: &str, branch: Option<&str>, missing: bool| ultira_git::Worktree {
            path: path.into(),
            branch: branch.map(str::to_string),
            is_main: path == "/r/shop",
            dirty_files: 0,
            missing,
            detached_at: None,
        };
        let worktrees = vec![wt("/r/shop", Some("main"), false), wt("/r/shop.worktrees/gone", Some("SHOP-9"), true), wt("/r/shop.worktrees/SHOP-142", Some("SHOP-142"), false)];
        let status = ultira_git::RepoStatus { worktrees, ..Default::default() };
        let in_place = |status: &ultira_git::RepoStatus, branch: &str| opens_in_place(&status.checkout_plan(branch, ultira_git::Switching::Never));
        assert!(in_place(&status, "SHOP-142"), "already there: just open it");
        assert!(in_place(&status, "main"), "the main checkout counts too");
        assert!(!in_place(&status, "SHOP-9"), "a deleted folder holds nothing: ask");
        // Being rebased in the main checkout: git lists it detached, yet the checkout opens it there.
        let rebasing = ultira_git::RepoStatus { operation: Some(ultira_git::Operation { what: "a rebase", branch: Some("SHOP-7".into()) }), ..status };
        assert!(in_place(&rebasing, "SHOP-7"));
        let facts = checkout_facts("feature/x", "~/r/shop.worktrees/feature-x", Some("WebStorm"));
        assert_eq!(facts.map(|(_, v)| v), ["feature/x", "~/r/shop.worktrees/feature-x", "WebStorm"]);
        assert_eq!(checkout_facts("b", "f", None)[2].1, "no IDE: none is set for this project");
    }
}
