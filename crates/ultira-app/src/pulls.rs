//! Pull requests: provider connections, lookups (ticket / mine / reviewing, kept fresh in the
//! background) and the Pull Requests page.

use std::sync::Arc;

use gpui_kit::assets::IconName;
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


#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrTab {
    /// PRs for the selected ticket (Jira's development panel + repo search).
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
}

/// Screenshot demos must not hit real accounts.
pub(crate) fn demo_mode() -> bool {
    cfg!(feature = "screenshot") && std::env::var_os("ULTIRA_DEMO_ISSUE").is_some()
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
            move || {
                let mut forges = Forges::default();
                let mut status = Vec::new();
                let mut report = |provider, result: anyhow::Result<String>| match result {
                    Ok(name) => {
                        status.push(ForgeStatus { provider, message: format!("Connected as {name}"), ok: true });
                        true
                    }
                    Err(err) => {
                        status.push(ForgeStatus { provider, message: format!("{err:#}"), ok: false });
                        false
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
            },
            |this, (forges, status), cx| {
                this.forges = forges;
                this.forge_status = status;
                this.load_pr_overview(cx);
                this.load_prs(cx);
            },
        );
    }

    /// Remotes of the scanned projects; with `issue_key`, only projects that have a branch for it.
    fn repos(&self, issue_key: Option<&str>) -> Vec<RepoRef> {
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
        cx.notify();
    }

    /// The list a PR tab shows.
    pub(crate) fn prs_for(&self, tab: PrTab) -> &Found {
        match tab {
            PrTab::Ticket => &self.prs,
            PrTab::Mine => &self.mine,
            PrTab::Reviewing => &self.reviewing,
        }
    }

    /// Every known PR that mentions `key`, across the ticket, mine and reviewing lists.
    pub(crate) fn prs_mentioning(&self, key: &str) -> Vec<&PullRequest> {
        let mut seen = std::collections::HashSet::new();
        [&self.prs, &self.mine, &self.reviewing]
            .into_iter()
            .flat_map(|f| f.pull_requests.iter())
            .filter(|p| p.mentions(key) && seen.insert(p.identity()))
            .collect()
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
            move || (forges.find(&Query::Mine, &repos), forges.find(&Query::Reviewing, &repos)),
            |this, (mine, reviewing), _| {
                this.mine = mine;
                this.reviewing = reviewing;
                this.overview_loading = false;
            },
        );
    }

    /// PRs for the selected ticket: Jira's development panel plus a search of local repos with a
    /// branch for it.
    pub(crate) fn load_prs(&mut self, cx: &mut Context<Self>) {
        if demo_mode() {
            return;
        }
        let Some((id, key)) = self.current_issue().map(|i| (i.id.clone(), i.summary.key.clone())) else {
            self.prs = Found::default();
            return;
        };
        let jira = self.jira.clone();
        if self.forges.is_empty() && jira.is_none() {
            self.prs = Found::default();
            return;
        }
        let forges = self.forges.clone();
        let repos = self.repos(Some(&key));
        let request = key.clone();
        self.prs_request = request.clone();
        self.prs_loading = true;
        self.background(
            cx,
            move || {
                let mut found = forges.find(&Query::Issue(key), &repos);
                if let Some(jira) = jira {
                    for app in dev_status::APPLICATION_TYPES {
                        if let Ok(response) = jira.get_json(&dev_status::path(&id, app)) {
                            found.merge(dev_status::parse(&response));
                        }
                    }
                    found.sort();
                }
                found
            },
            move |this, found, _| {
                if this.prs_request == request {
                    this.prs = found;
                    this.prs_loading = false;
                }
            },
        );
    }

    pub(crate) fn render_prs_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let ticket = self.current_issue().map(|i| i.summary.key.clone());
        let tab = self.pr_tab;
        let found = self.prs_for(tab);
        let caption = |text: String| div().text_size(px(13.)).text_color(c(TEXT_MUTED)).child(text);
        let merged_mine = self.mine.pull_requests.iter().filter(|p| p.state == PrState::Merged).count();
        let approved = self.mine.pull_requests.iter().filter(|p| p.reviewers.iter().any(|r| r.review == Review::Approved)).count();
        let changes = self.mine.pull_requests.iter().filter(|p| p.reviewers.iter().any(|r| r.review == Review::ChangesRequested)).count();

        let seg = |id: &'static str, label: String, value: PrTab| {
            ui::segment(id, label, tab == value).on_click(cx.listener(move |this, _, _, cx| this.set_pr_tab(value, cx)))
        };
        let mut segmented = ui::segmented()
            .child(seg("prs-reviewing", format!("Review · {}", self.reviewing.pull_requests.len()), PrTab::Reviewing))
            .child(seg("prs-mine", format!("Mine · {}", self.mine.pull_requests.len()), PrTab::Mine));
        if let Some(key) = &ticket {
            segmented = segmented.child(seg("prs-ticket", key.clone(), PrTab::Ticket));
        }
        let header = page_header("Pull requests", self.provider_summary())
            .child(segmented)
            .child(ui::icon_button("refresh-prs", IconName::RefreshCw).tooltip_text("Refresh").on_click(cx.listener(|this, _, _, cx| {
                this.load_pr_overview(cx);
                this.load_prs(cx);
            })));

        let stats = h_flex()
            .flex_shrink_0()
            .gap_4()
            .child(ui::stat_card(IconName::Eye, "Waiting for you", self.reviewing.pull_requests.len().to_string(), caption("review requested".into())))
            .child(ui::stat_card(IconName::GitPullRequest, "Opened by you", self.mine.pull_requests.len().to_string(), caption(format!("{merged_mine} merged recently"))))
            .child(ui::stat_card(IconName::CircleCheck, "Approved", approved.to_string(), caption("of your open PRs".into())))
            .child(ui::stat_card(IconName::MessageSquareWarning, "Changes requested", changes.to_string(), caption("need another look".into())));

        let title = match tab {
            PrTab::Reviewing => "Waiting for your review".to_string(),
            PrTab::Mine => "Opened by you".to_string(),
            PrTab::Ticket => format!("Linked to {}", ticket.clone().unwrap_or_default()),
        };
        let list = if self.forges.is_empty() && tab != PrTab::Ticket && found.pull_requests.is_empty() {
            ui::empty(IconName::GitPullRequest, "No provider connected", "Connect Bitbucket or GitHub to see the pull requests you opened and the ones waiting for your review.")
                .child(ui::primary_button("connect-provider", None, "Connect a provider").mt_2().on_click(cx.listener(|this, _, _, cx| {
                    this.settings_section = crate::settings::SettingsSection::BitbucketCloud;
                    this.set_view(View::Settings, cx);
                })))
                .into_any_element()
        } else if found.pull_requests.is_empty() {
            let loading = if tab == PrTab::Ticket { self.prs_loading } else { self.overview_loading };
            let (t, text) = match (loading, tab) {
                (true, _) => ("Looking…", "Asking your providers for pull requests."),
                (false, PrTab::Mine) => ("All clear", "You have no open pull requests."),
                (false, PrTab::Reviewing) => ("Inbox zero", "Nothing is waiting for your review."),
                (false, PrTab::Ticket) => ("Nothing yet", "No pull requests are linked to this ticket."),
            };
            ui::empty(IconName::GitPullRequest, t, text).into_any_element()
        } else {
            v_flex().children(found.pull_requests.iter().enumerate().map(|(i, pr)| pr_row(i, pr, true))).into_any_element()
        };
        let table = ui::card()
            .flex_shrink_0()
            .child(ui::card_header(title, format!("{}", found.pull_requests.len())))
            .children(found.errors.iter().map(|e| div().px_5().pb_2().text_size(px(13.)).text_color(c(RED)).child(e.clone())))
            .child(list);

        v_flex().size_full().child(header).child(page_body("prs-page").child(stats).child(table)).into_any_element()
    }

    /// "Bitbucket ✓ · GitHub ✓" style connection summary.
    pub(crate) fn provider_summary(&self) -> String {
        let connected: Vec<&str> = self.forge_status.iter().filter(|s| s.ok).map(|s| s.provider.label()).collect();
        if connected.is_empty() { "No provider connected yet".into() } else { format!("Connected: {}", connected.join(", ")) }
    }
}

/// A PR row: state tile, title + details, reviewers, comments, state pill.
pub(crate) fn pr_row(index: usize, pr: &PullRequest, wide: bool) -> impl IntoElement {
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
        .h(px(64.))
        .tooltip_text(format!("Open in {}", pr.provider.label()))
        .on_click(move |_, _, cx| cx.open_url(&url))
        .child(ui::icon_tile(pr_icon(pr.state), hex, 34.))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(div().text_size(px(15.)).font_medium().text_color(c(TEXT)).truncate().child(pr.title.clone()))
                .child(ui::faint(details.join("  ·  ")).truncate()),
        )
        .when(wide, |el| {
            el.child(h_flex().gap_1().children(pr.reviewers.iter().take(4).map(|r| {
                let ring = match r.review {
                    Review::Approved => c(GREEN),
                    Review::ChangesRequested => c(RED),
                    Review::Pending => c(theme::CARD),
                };
                ui::avatar(&r.name, 26.).border_2().border_color(ring)
            })))
        })
        .when_some(pr.comments.filter(|n| *n > 0 && wide), |el, n| {
            el.child(h_flex().gap_1().text_size(px(13.)).text_color(c(TEXT_MUTED)).child(Icon::new(IconName::MessageSquare).xsmall()).child(n.to_string()))
        })
        .child(ui::pill(pr.state.label().to_lowercase(), hex))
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
