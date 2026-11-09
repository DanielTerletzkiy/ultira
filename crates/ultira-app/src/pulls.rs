//! Pull requests: provider connections, lookups (ticket / mine / reviewing) and Ultira's
//! Pull Requests card.

use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use ultira_atlassian::{load_secret, secret};
use ultira_forge::{BitbucketCloud, BitbucketServer, Forges, Found, GitHub, PrState, Provider, PullRequest, Query, RepoRef, Review, dev_status};

use crate::hub::{Hub, View};
use crate::theme::{self, ITEM_HOVER, PRIMARY, TEXT_MUTED, c, tint};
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
        self.load_prs(cx);
    }

    pub(crate) fn load_prs(&mut self, cx: &mut Context<Self>) {
        if demo_mode() {
            return;
        }
        let issue = self.current_issue().map(|i| (i.id.clone(), i.summary.key.clone()));
        let (query, repos) = match self.pr_tab {
            PrTab::Ticket => {
                let Some((_, key)) = &issue else {
                    self.prs = Found::default();
                    return;
                };
                (Query::Issue(key.clone()), self.repos(Some(key)))
            }
            PrTab::Mine => (Query::Mine, self.repos(None)),
            PrTab::Reviewing => (Query::Reviewing, self.repos(None)),
        };
        let jira = self.jira.clone().filter(|_| matches!(query, Query::Issue(_)));
        if self.forges.is_empty() && jira.is_none() {
            self.prs = Found::default();
            return;
        }
        let forges = self.forges.clone();
        let request = format!("{query:?}");
        self.prs_request = request.clone();
        self.prs_loading = true;
        self.background(
            cx,
            move || {
                let mut found = forges.find(&query, &repos);
                // Jira's development panel knows every PR linked to the ticket, even in repos
                // that aren't cloned locally.
                if let (Some(jira), Some((id, _))) = (jira, issue) {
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

    pub(crate) fn render_pull_requests_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let count = |pred: fn(PrState) -> bool| self.prs.pull_requests.iter().filter(|p| pred(p.state)).count();
        let open = count(PrState::is_open);
        let merged = count(|s| s == PrState::Merged);
        let declined = count(|s| s == PrState::Declined);
        let tab = |id: &'static str, label: &'static str, value: PrTab| {
            ui::tab(id, label, None, self.pr_tab == value)
                .h(px(28.))
                .text_size(px(13.))
                .on_click(cx.listener(move |this, _, _, cx| this.set_pr_tab(value, cx)))
        };

        let needs_provider = self.forges.is_empty() && self.pr_tab != PrTab::Ticket;
        let body = if needs_provider {
            ui::empty("Connect Bitbucket or GitHub to see your pull requests.")
                .child(
                    ui::text_button("pr-settings", "Open settings", PRIMARY)
                        .on_click(cx.listener(|this, _, _, cx| this.set_view(View::Settings, cx))),
                )
                .into_any_element()
        } else if self.prs.pull_requests.is_empty() {
            ui::empty(match (self.prs_loading, self.pr_tab) {
                (true, _) => "Looking for pull requests…",
                (false, PrTab::Ticket) if self.current_issue().is_none() => "Select a ticket",
                (false, PrTab::Ticket) => "No pull requests for this ticket yet",
                (false, PrTab::Mine) => "You have no open pull requests",
                (false, PrTab::Reviewing) => "Nothing waiting for your review",
            })
            .into_any_element()
        } else {
            v_flex()
                .id("pull-requests")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p_2()
                .gap_1()
                .children(self.prs.pull_requests.iter().enumerate().map(|(i, pr)| render_pr(i, pr)))
                .into_any_element()
        };

        ui::card()
            .flex_1()
            .h_full()
            .child(ui::card_header(
                IconName::GitPullRequest,
                "Pull Requests",
                h_flex()
                    .gap_3()
                    .child(
                        h_flex()
                            .gap_1()
                            .child(tab("pr-ticket", "Ticket", PrTab::Ticket))
                            .child(tab("pr-mine", "Mine", PrTab::Mine))
                            .child(tab("pr-reviewing", "Reviewing", PrTab::Reviewing)),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .child(ui::chip(open.to_string(), theme::WARNING))
                            .child(ui::chip(merged.to_string(), theme::SUCCESS))
                            .child(ui::chip(declined.to_string(), theme::ERROR)),
                    ),
            ))
            .children(self.prs.errors.iter().map(|e| ui::faint(e.clone()).px_3().pt_2().text_color(c(theme::ERROR))))
            .child(body)
    }
}

fn state_hex(state: PrState) -> u32 {
    match state {
        PrState::Open => PRIMARY,
        PrState::Draft => TEXT_MUTED,
        PrState::Merged => theme::SUCCESS,
        PrState::Declined => theme::ERROR,
    }
}

/// Ultira's PR row: big title, details underneath, and a `#id / STATE` block on the right.
fn render_pr(index: usize, pr: &PullRequest) -> impl IntoElement {
    let url = pr.url.clone();
    let hex = state_hex(pr.state);
    let branches = match (&pr.source_branch, &pr.target_branch) {
        (Some(s), Some(t)) => Some(format!("{s} → {t}")),
        (Some(s), None) => Some(s.clone()),
        _ => None,
    };
    let details: Vec<String> = [Some(pr.repo.clone()), branches, Some(pr.author.clone()), Some(ago(&pr.updated))]
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        .collect();

    ui::item(("pr", index))
        .h(px(68.))
        .pl_4()
        .gap_3()
        .overflow_hidden()
        .cursor_pointer()
        .tooltip_text(format!("Open in {}", pr.provider.label()))
        .on_click(move |_, _, cx| cx.open_url(&url))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(div().text_size(px(19.)).truncate().child(pr.title.clone()))
                .child(ui::faint(details.join("  ·  ")).truncate()),
        )
        .child(h_flex().gap_1().children(pr.reviewers.iter().take(4).map(|r| {
            let ring = match r.review {
                Review::Approved => c(theme::SUCCESS),
                Review::ChangesRequested => c(theme::ERROR),
                Review::Pending => tint(TEXT_MUTED, 0.0),
            };
            ui::avatar(&r.name, 24.).border_2().border_color(ring)
        })))
        .when_some(pr.comments.filter(|n| *n > 0), |el, n| {
            el.child(
                h_flex()
                    .gap_1()
                    .text_size(px(13.))
                    .text_color(c(TEXT_MUTED))
                    .child(Icon::new(IconName::MessageSquare).xsmall())
                    .child(n.to_string()),
            )
        })
        .child(
            v_flex()
                .w(px(92.))
                .h_full()
                .flex_shrink_0()
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .px_2()
                        .bg(c(ITEM_HOVER))
                        .text_size(px(13.))
                        .font_bold()
                        .child(format!("#{}", pr.number)),
                )
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .px_2()
                        .bg(tint(hex, 0.16))
                        .text_color(c(hex))
                        .text_size(px(12.))
                        .font_bold()
                        .child(pr.state.label()),
                ),
        )
}

/// Provider row for Settings: status dot + message.
pub(crate) fn status_line(status: Option<&ForgeStatus>) -> impl IntoElement {
    let (hex, text) = match status {
        Some(s) if s.ok => (theme::SUCCESS, s.message.clone()),
        Some(s) => (theme::ERROR, s.message.clone()),
        None => (TEXT_MUTED, "Not connected".to_string()),
    };
    h_flex()
        .gap_2()
        .text_size(px(14.))
        .text_color(c(hex))
        .child(div().size(px(8.)).rounded_full().bg(c(hex)))
        .child(text)
}
