//! Pull requests: provider connections, lookups (ticket / mine / reviewing, kept fresh in the
//! background) and the Pull Requests page.

use std::borrow::Cow;
use std::sync::Arc;
use std::time::Instant;

use gpui_kit::assets::IconName;
use gpui_kit::component::input::Input;
use gpui_kit::component::{Icon, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use ultira_atlassian::{load_secret, secret};
use ultira_forge::{BitbucketCloud, BitbucketServer, Forges, Found, GitHub, PrState, Provider, PullRequest, Query, RepoRef, Review, dev_status};

use crate::details::{pr_hex, pr_icon};
use crate::hub::{Hub, View};
use crate::shell::{page_body, page_header};
use crate::theme::{self, GREEN, RED, TEXT, TEXT_FAINT, TEXT_MUTED, c};
use crate::tickets::ago;
use crate::ui::{self, TooltipText};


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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrFilter {
    All,
    /// You're a reviewer and haven't approved yet.
    NotApprovedByMe,
    Approved,
    ChangesRequested,
    BuildFailing,
    OpenTasks,
}

impl PrFilter {
    const ALL: [PrFilter; 6] =
        [PrFilter::All, PrFilter::NotApprovedByMe, PrFilter::Approved, PrFilter::ChangesRequested, PrFilter::BuildFailing, PrFilter::OpenTasks];

    /// The next chip (F on the PR page).
    pub(crate) fn next(self) -> Self {
        let i = Self::ALL.iter().position(|f| *f == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }

    fn label(self) -> &'static str {
        match self {
            PrFilter::All => "All",
            PrFilter::NotApprovedByMe => "Not approved by me",
            PrFilter::Approved => "Approved",
            PrFilter::ChangesRequested => "Changes requested",
            PrFilter::BuildFailing => "Build failing",
            PrFilter::OpenTasks => "Open tasks",
        }
    }

    fn matches(self, pr: &PullRequest, me: Option<&str>) -> bool {
        match self {
            PrFilter::All => true,
            PrFilter::NotApprovedByMe => me.is_some_and(|me| pr.reviewers.iter().any(|r| r.name == me && r.review != Review::Approved)),
            PrFilter::Approved => pr.reviewers.iter().any(|r| r.review == Review::Approved),
            PrFilter::ChangesRequested => pr.reviewers.iter().any(|r| r.review == Review::ChangesRequested),
            PrFilter::BuildFailing => pr.build.is_some_and(|b| b.state == ultira_forge::BuildState::Failed),
            PrFilter::OpenTasks => pr.tasks.is_some_and(|t| t.open > 0),
        }
    }
}

/// Free-text match on title, repository, branches, author and `#number`.
fn pr_matches_text(pr: &PullRequest, query: &str) -> bool {
    query.is_empty()
        || [Some(pr.title.as_str()), Some(pr.repo.as_str()), pr.source_branch.as_deref(), pr.target_branch.as_deref(), Some(pr.author.as_str())]
            .into_iter()
            .flatten()
            .any(|t| t.to_lowercase().contains(query))
        || query.trim_start_matches('#') == pr.number.to_string()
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

    /// Every PR Ultira knows of: the tickets' lookups, yours and those waiting for your review.
    pub(crate) fn known_prs(&self) -> impl Iterator<Item = &PullRequest> {
        self.ticket_prs.values().chain([&self.mine, &self.reviewing]).flat_map(|f| f.pull_requests.iter())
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

    /// How many PRs wait for your review, when that is known.
    pub(crate) fn review_count(&self) -> Option<usize> {
        self.overview_known(&self.reviewing).then_some(self.reviewing.pull_requests.len())
    }

    /// An overview list's size for a label, "—" while it isn't known.
    pub(crate) fn overview_count(&self, found: &Found) -> String {
        if self.overview_known(found) { found.pull_requests.len().to_string() } else { "—".into() }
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
                this.overview_loading = false;
                this.overview_loaded = true;
                this.mark_synced(true);
                this.recheck_logins(cx);
                this.fetch_avatars(cx);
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
        let jira = self.jira.clone();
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
                let found = find_ticket_prs(jira.as_deref().filter(|_| !id.is_empty()), &forges, &id, &key, &repos, &all_repos);
                (key, found)
            },
            move |this, (key, mut found), cx| {
                if this.prs_looking.get(&key) != Some(&request) {
                    return;
                }
                if let Some(earlier) = this.ticket_prs.get(&key) {
                    found.keep_failed_from(earlier);
                }
                this.prs_looking.remove(&key);
                this.ticket_prs.insert(key, found);
                this.fetch_avatars(cx);
            },
        );
    }

    /// The current PR tab narrowed by the list's search box.
    fn texted_prs(&self, cx: &App) -> Vec<PullRequest> {
        let q = self.pr_search.read(cx).value().trim().to_lowercase();
        let found = self.prs_for(self.pr_tab);
        found.pull_requests.iter().filter(|pr| pr_matches_text(pr, &q)).cloned().collect()
    }

    /// Chips offered on this tab ("Not approved by me" only where you review).
    fn pr_filters(&self) -> Vec<PrFilter> {
        PrFilter::ALL.into_iter().filter(|f| *f != PrFilter::NotApprovedByMe || (self.pr_tab == PrTab::Reviewing && self.me.is_some())).collect()
    }

    fn active_pr_filter(&self) -> PrFilter {
        if self.pr_filters().contains(&self.pr_filter) { self.pr_filter } else { PrFilter::All }
    }

    /// Exactly the rows the PR list shows, in order (also what the keyboard cursor walks).
    pub(crate) fn shown_prs(&self, cx: &App) -> Vec<PullRequest> {
        let me = self.me.as_ref().map(|u| u.name.as_str());
        let filter = self.active_pr_filter();
        self.texted_prs(cx).into_iter().filter(|pr| filter.matches(pr, me)).collect()
    }

    pub(crate) fn render_prs_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let ticket = self.pr_ticket();
        let tab = self.pr_tab;
        let found = self.prs_for(tab);
        let caption = |text: String| div().text_size(px(13.)).text_color(c(TEXT_MUTED)).child(text);
        let merged_mine = self.mine.pull_requests.iter().filter(|p| p.state == PrState::Merged).count();
        let approved = self.mine.pull_requests.iter().filter(|p| p.reviewers.iter().any(|r| r.review == Review::Approved)).count();
        let changes = self.mine.pull_requests.iter().filter(|p| p.reviewers.iter().any(|r| r.review == Review::ChangesRequested)).count();
        // Counts of your PRs are no answer while that list isn't known.
        let mine_stat = |n: usize| if self.overview_known(&self.mine) { n.to_string() } else { "—".into() };

        let seg = |id: &'static str, label: String, value: PrTab, tip: &'static str, key: &'static str| {
            ui::segment(id, label, tab == value).tooltip_key(tip, key).on_click(cx.listener(move |this, _, _, cx| this.set_pr_tab(value, cx)))
        };
        let mut segmented = ui::segmented()
            .child(seg("prs-reviewing", format!("Review · {}", self.overview_count(&self.reviewing)), PrTab::Reviewing, "Waiting for your review", "1"))
            .child(seg("prs-mine", format!("Mine · {}", self.overview_count(&self.mine)), PrTab::Mine, "Opened by you", "2"));
        if let Some(key) = &ticket {
            segmented = segmented.child(seg("prs-ticket", format!("Ticket: {key}"), PrTab::Ticket, "Linked to this ticket", "3"));
        }
        let header = page_header("Pull requests", self.provider_summary())
            .child(segmented)
            .child(ui::refresh_button("refresh-prs", self.prs_refreshing()).tooltip_key("Refresh", "⌘R").on_click(cx.listener(|this, _, _, cx| {
                this.load_pr_overview(cx);
                this.load_prs(cx);
            })));

        let stats = h_flex()
            .flex_shrink_0()
            .gap_4()
            .child(ui::stat_card(
                IconName::Eye,
                "Waiting for you",
                self.overview_count(&self.reviewing),
                match unavailable(&self.reviewing) {
                    Some(note) => caption(note).text_color(c(theme::AMBER)),
                    None => caption(self.reviews_age().map_or("review requested".into(), |age| format!("Updated {age}"))),
                },
            ))
            .child(ui::stat_card(
                IconName::GitPullRequest,
                "Opened by you",
                self.overview_count(&self.mine),
                match unavailable(&self.mine) {
                    Some(note) => caption(note).text_color(c(theme::AMBER)),
                    None => caption(format!("{merged_mine} merged recently")),
                },
            ))
            .child(ui::stat_card(IconName::CircleCheck, "Approved", mine_stat(approved), caption("of your open PRs".into())))
            .child(ui::stat_card(IconName::MessageSquareWarning, "Changes requested", mine_stat(changes), caption("need another look".into())));

        let title = match tab {
            PrTab::Reviewing => "Waiting for your review".to_string(),
            PrTab::Mine => "Opened by you".to_string(),
            PrTab::Ticket => format!("Linked to {}", ticket.clone().unwrap_or_default()),
        };
        let me = self.me.as_ref().map(|u| u.name.as_str());
        let texted = self.texted_prs(cx);
        let filters = self.pr_filters();
        let filter = self.active_pr_filter();
        let shown = self.shown_prs(cx);
        let cursor = self.pr_cursor.clone();
        let chips = h_flex().px_5().pb_3().gap_2().flex_wrap().children(filters.iter().map(|&f| {
            let n = texted.iter().filter(|pr| f.matches(pr, me)).count();
            let active = f == filter;
            h_flex()
                .id(SharedString::from(format!("pr-filter-{}", f.label())))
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
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.pr_filter = f;
                    cx.notify();
                }))
                .child(f.label())
                .child(div().opacity(0.7).child(n.to_string()))
        }));
        let list = if self.forges.is_empty() && self.forges_checked && tab != PrTab::Ticket && found.pull_requests.is_empty() {
            ui::empty(IconName::GitPullRequest, "No provider connected", "Connect Bitbucket or GitHub to see the pull requests you opened and the ones waiting for your review.")
                .child(ui::primary_button("connect-provider", None, "Connect a provider").mt_2().on_click(cx.listener(|this, _, _, cx| {
                    this.settings_section = crate::settings::SettingsSection::BitbucketCloud;
                    this.set_view(View::Settings, cx);
                })))
                .into_any_element()
        } else if found.pull_requests.is_empty() {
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
            if texted.is_empty() {
                ui::no_matches(format!("No pull request here matches “{query}”."), self.clear_search_button("prs-clear-search", cx))
            } else {
                let matching = if query.is_empty() { String::new() } else { format!(" of the {} matching “{query}”", texted.len()) };
                ui::no_matches(
                    format!("None{matching} fits the “{}” filter.", filter.label()),
                    ui::outline_button("show-all-prs", None, "Show all").on_click(cx.listener(|this, _, _, cx| {
                        this.pr_filter = PrFilter::All;
                        cx.notify();
                    })),
                )
            }
            .into_any_element()
        } else {
            let me = self.me_names();
            v_flex().children(shown.iter().enumerate().map(|(i, pr)| pr_row(i, pr, true, &me).when(cursor.as_deref() == Some(pr.identity().as_str()), |el| el.bg(c(theme::SELECTED))))).into_any_element()
        };
        let count = if found.pull_requests.is_empty() && tab != PrTab::Ticket && !self.overview_known(&found) {
            "—".to_string()
        } else if shown.len() == found.pull_requests.len() {
            format!("{}", shown.len())
        } else {
            format!("{} of {}", shown.len(), found.pull_requests.len())
        };
        let table = ui::card()
            .flex_shrink_0()
            .child(ui::card_header(title, count).child(
                div().w(px(280.)).child(Input::new(&self.pr_search)
                    .small()
                    .prefix(Icon::new(IconName::Search).small().text_color(c(TEXT_MUTED)))
                    .when(self.pr_search.read(cx).value().is_empty(), |i| i.suffix(ui::kbd("/")))
                    .cleanable(true)),
            ))
            .child(chips)
            .when(!found.errors.is_empty(), |el| el.child(ui::warning_banner(&found.errors, found.carried)))
            .child(list);

        v_flex().size_full().child(header).child(page_body("prs-page").child(stats).child(table)).into_any_element()
    }

    /// The PR lists are being fetched on request (background checks don't count).
    pub(crate) fn prs_refreshing(&self) -> bool {
        self.overview_loading || !self.prs_looking.is_empty()
    }

    /// "Bitbucket ✓ · GitHub ✓" style connection summary.
    pub(crate) fn provider_summary(&self) -> String {
        // A provider that didn't answer is still connected (it's kept); its lists say what's missing.
        let connected: Vec<&str> = self.forge_status.iter().filter(|s| self.forges.supports(s.provider)).map(|s| s.provider.label()).collect();
        if connected.is_empty() { "No provider connected yet".into() } else { format!("Connected: {}", connected.join(", ")) }
    }
}

/// A PR row: state tile, title + details, reviewers, comments, state pill. `me`: your names,
/// so your own reviews read "you".
pub(crate) fn pr_row(index: usize, pr: &PullRequest, wide: bool, me: &[String]) -> Stateful<Div> {
    let url = pr.url.clone();
    let hex = pr_hex(pr.state);
    let branches = match (&pr.source_branch, &pr.target_branch) {
        (Some(s), Some(t)) if wide => Some(format!("{s} → {t}")),
        _ => None,
    };
    let details: Vec<String> = [Some(format!("#{}", pr.number)), Some(pr.repo.clone()), branches, Some(ago(&pr.updated))]
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        .collect();
    ui::table_row(("pr", index), false)
        .py_2()
        .tooltip_text(format!("Open in {}", pr.provider.label()))
        .on_click(move |_, _, cx| crate::sandbox::open_url(cx, &url))
        .child(ui::icon_tile(pr_icon(pr.state), hex, 34.))
        .child(ui::avatar_img(&pr.author, pr.author_avatar.as_deref(), 26.))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(div().text_size(px(15.)).font_medium().text_color(c(TEXT)).truncate().child(pr.title.clone()))
                .child(ui::faint(details.join("  ·  ")).truncate())
                .child(pr_facts(pr, me, !wide)),
        )
        .when(wide, |el| {
            el.child(h_flex().gap_1().children(pr.reviewers.iter().take(5).map(|r| {
                let ring = match r.review {
                    Review::Approved => c(GREEN),
                    Review::ChangesRequested => c(RED),
                    Review::Pending => c(theme::CARD),
                };
                ui::avatar_img(&r.name, r.avatar.as_deref(), 26.).border_2().border_color(ring)
            })))
        })
        .child(ui::pill(pr.state.label().to_lowercase(), hex))
}

/// "Bitbucket Cloud unavailable · retrying" while a provider of `found` doesn't answer.
pub(crate) fn unavailable(found: &Found) -> Option<String> {
    if found.errors.is_empty() {
        return None;
    }
    let names: Vec<&str> = found.failed.iter().map(|p| p.label()).collect();
    Some(format!("{} unavailable · retrying", if names.is_empty() { "A provider".to_string() } else { names.join(", ") }))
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

/// Review verdicts, tasks, build and comments of a PR, most pressing first: a failed build or
/// requested changes come before approvals and passing builds.
fn facts(pr: &PullRequest, me: &[String]) -> Vec<Fact> {
    use ultira_forge::BuildState;
    let fact = |rank: u8, icon, hex, full: String, short: String| (rank, Fact { icon, hex, full, short });
    let approvers = pr.approvers();
    let blockers = pr.changes_requested_by();
    let pending = pr.reviewers.len() - approvers.len() - blockers.len();
    let mut facts = Vec::new();
    if !blockers.is_empty() {
        let n = blockers.len().to_string();
        facts.push(fact(1, IconName::CircleX, RED, verdict(blockers, me, "Changes requested by", "You requested changes"), n));
    }
    if !approvers.is_empty() {
        let n = approvers.len().to_string();
        facts.push(fact(6, IconName::CircleCheck, GREEN, verdict(approvers, me, "Approved by", "You approved"), n));
    }
    if pending > 0 {
        facts.push(fact(4, IconName::Clock, TEXT_MUTED, format!("{} pending", ui::count(pending, "review")), pending.to_string()));
    }
    if let Some(t) = pr.tasks {
        let short = format!("{}/{}", t.total - t.open, t.total);
        facts.push(if t.open == 0 {
            fact(7, IconName::ListChecks, GREEN, format!("{} done", ui::count(t.total as usize, "task")), short)
        } else {
            fact(2, IconName::ListTodo, theme::AMBER, format!("{} of {} open", t.open, ui::count(t.total as usize, "task")), short)
        });
    }
    if let Some(b) = pr.build {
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

/// A PR's facts as one line. `compact` (narrow cards) spells out only the most pressing one and
/// keeps the rest to icon counts with the words in a tooltip, so nothing that matters is cut off.
pub(crate) fn pr_facts(pr: &PullRequest, me: &[String], compact: bool) -> Div {
    h_flex().gap_x_3().gap_y(px(2.)).min_w_0().overflow_hidden().children(facts(pr, me).into_iter().enumerate().map(|(i, f)| {
        let short = compact && i > 0;
        h_flex()
            .id(("fact", i))
            .flex_shrink_0()
            .gap_1()
            .text_size(px(12.))
            .text_color(c(f.hex))
            .child(Icon::new(f.icon).xsmall())
            .child(if short { f.short } else { f.full.clone() })
            .when(short, |el| el.tooltip_text(f.full))
    }))
}

#[cfg(test)]
mod tests {
    use super::facts;
    use ultira_forge::{Build, BuildState, PrState, Provider, PullRequest, Review, Reviewer, Tasks};

    fn pr() -> PullRequest {
        PullRequest {
            provider: Provider::BitbucketCloud,
            repo: "acme/web-shop".into(),
            number: 87,
            title: "SHOP-142 Coupon codes".into(),
            state: PrState::Open,
            author: "Alex Kim".into(),
            author_avatar: None,
            source_branch: None,
            target_branch: None,
            url: String::new(),
            updated: String::new(),
            details: true,
            reviewers: vec![
                Reviewer { name: "Sam Rivera".into(), review: Review::Approved, avatar: None },
                Reviewer { name: "Maria Lopez".into(), review: Review::Pending, avatar: None },
            ],
            comments: Some(3),
            tasks: Some(Tasks { open: 1, total: 1 }),
            build: Some(Build { state: BuildState::Failed, passed: 1, total: 3 }),
        }
    }

    fn texts(pr: &PullRequest) -> Vec<String> {
        facts(pr, &["sam rivera".into()]).into_iter().map(|f| f.full).collect()
    }

    #[test]
    fn the_most_pressing_fact_comes_first() {
        assert_eq!(texts(&pr()), ["Build failed 1/3", "1 of 1 task open", "1 review pending", "You approved", "3 comments"]);
    }

    #[test]
    fn your_own_review_reads_you() {
        let mut pr = pr();
        pr.reviewers[1].review = Review::Approved;
        assert!(texts(&pr).contains(&"Approved by you, Maria L.".to_string()));
        pr.reviewers[0].review = Review::ChangesRequested;
        assert!(texts(&pr).contains(&"You requested changes".to_string()));
    }
}
