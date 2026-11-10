//! Pull requests: provider connections, lookups (ticket / mine / reviewing) and the Pull Requests
//! view (filters as sidebar channels, PRs as rows in the content area).

use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::{Icon, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use ultira_atlassian::{load_secret, secret};
use ultira_forge::{BitbucketCloud, BitbucketServer, Forges, Found, GitHub, PrState, Provider, PullRequest, Query, RepoRef, Review, dev_status};

use crate::details::pr_hex as pull_request_hex;
use crate::hub::{Hub, View};
use crate::theme::{GREEN, RED, SURFACE, TEXT, TEXT_FAINT, TEXT_MUTED, c};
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


    pub(crate) fn render_prs_sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let issue = self.current_issue().map(|i| i.summary.key.clone());
        let channel = |id: &'static str, icon: IconName, label: String, tab: PrTab| {
            let active = self.pr_tab == tab;
            ui::channel(id, active)
                .child(Icon::new(icon).small())
                .child(div().flex_1().truncate().child(label))
                .when(active, |el| el.child(ui::faint(self.prs.pull_requests.len().to_string())))
                .on_click(cx.listener(move |this, _, _, cx| this.set_pr_tab(tab, cx)))
        };
        v_flex()
            .size_full()
            .child(ui::header().child(div().flex_1().font_semibold().child("Pull Requests")).when(self.prs_loading, |el| el.child(ui::faint("loading…"))))
            .child(
                v_flex()
                    .px_2()
                    .child(ui::category("Filters"))
                    .child(channel("prs-mine", IconName::User, "Opened by me".into(), PrTab::Mine))
                    .child(channel("prs-reviewing", IconName::Eye, "Waiting for my review".into(), PrTab::Reviewing))
                    .when_some(issue, |el, key| el.child(channel("prs-ticket", IconName::Ticket, format!("Ticket {key}"), PrTab::Ticket)))
                    .child(ui::category("Connected"))
                    .children([Provider::BitbucketCloud, Provider::BitbucketServer, Provider::GitHub].map(|p| {
                        let status = self.forge_status.iter().find(|s| s.provider == p);
                        let hex = match status {
                            Some(s) if s.ok => GREEN,
                            Some(_) => RED,
                            None => TEXT_FAINT,
                        };
                        h_flex()
                            .h(px(30.))
                            .px_2()
                            .gap_2()
                            .text_size(px(14.))
                            .text_color(c(TEXT_MUTED))
                            .child(ui::dot(hex, 8.))
                            .child(p.label())
                    }))
                    .child(
                        ui::channel("prs-settings", false)
                            .mt_1()
                            .child(Icon::new(IconName::Plus).small())
                            .child("Connect a provider")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.settings_section = crate::settings::SettingsSection::BitbucketCloud;
                                this.set_view(View::Settings, cx);
                            })),
                    ),
            )
            .into_any_element()
    }

    pub(crate) fn render_prs_main(&self, cx: &mut Context<Self>) -> AnyElement {
        let title = match self.pr_tab {
            PrTab::Mine => "Opened by me".to_string(),
            PrTab::Reviewing => "Waiting for my review".to_string(),
            PrTab::Ticket => format!("Ticket {}", self.current_issue().map(|i| i.summary.key.as_str()).unwrap_or("")),
        };
        let count = |pred: fn(PrState) -> bool| self.prs.pull_requests.iter().filter(|p| pred(p.state)).count();
        let header = ui::header()
            .child(Icon::new(IconName::GitPullRequest).small().text_color(c(TEXT_FAINT)))
            .child(div().font_semibold().child(title))
            .child(div().flex_1())
            .child(ui::pill(format!("{} open", count(PrState::is_open)), GREEN))
            .child(ui::pill(format!("{} merged", count(|s| s == PrState::Merged)), crate::theme::BLURPLE))
            .child(ui::pill(format!("{} declined", count(|s| s == PrState::Declined)), RED));

        let body = if self.forges.is_empty() && self.pr_tab != PrTab::Ticket {
            ui::empty(IconName::GitPullRequest, "No provider connected", "Connect Bitbucket or GitHub to see the pull requests you opened and the ones waiting for your review.")
                .child(
                    gpui_kit::component::button::Button::new("connect-provider")
                        .primary()
                        .label("Connect a provider")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.settings_section = crate::settings::SettingsSection::BitbucketCloud;
                            this.set_view(View::Settings, cx);
                        })),
                )
                .into_any_element()
        } else if self.prs.pull_requests.is_empty() {
            let (title, text) = match (self.prs_loading, self.pr_tab) {
                (true, _) => ("Looking…", "Asking your providers for pull requests."),
                (false, PrTab::Mine) => ("All clear", "You have no open pull requests."),
                (false, PrTab::Reviewing) => ("Inbox zero", "Nothing is waiting for your review."),
                (false, PrTab::Ticket) => ("Nothing yet", "No pull requests are linked to this ticket."),
            };
            ui::empty(IconName::GitPullRequest, title, text).into_any_element()
        } else {
            ui::main_column("pr-list")
                .p_4()
                .gap_2()
                .children(self.prs.errors.iter().map(|e| div().flex_shrink_0().text_size(px(13.)).text_color(c(RED)).child(e.clone())))
                .children(self.prs.pull_requests.iter().enumerate().map(|(i, pr)| render_pr(i, pr)))
                .into_any_element()
        };
        v_flex().size_full().child(header).child(body).into_any_element()
    }
}

/// A PR as a Discord-style card row: state icon, title, details, reviewers and the `#id` pill.
fn render_pr(index: usize, pr: &PullRequest) -> impl IntoElement {
    let url = pr.url.clone();
    let hex = pull_request_hex(pr.state);
    let icon = match pr.state {
        PrState::Merged => IconName::GitMerge,
        PrState::Declined => IconName::GitPullRequestClosed,
        PrState::Draft => IconName::GitPullRequestDraft,
        PrState::Open => IconName::GitPullRequest,
    };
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

    h_flex()
        .id(("pr", index))
        .flex_shrink_0()
        .px_4()
        .py_3()
        .gap_4()
        .rounded(px(8.))
        .bg(c(SURFACE))
        .cursor_pointer()
        .hover(|el| el.bg(c(crate::theme::HOVER)))
        .tooltip_text(format!("Open in {}", pr.provider.label()))
        .on_click(move |_, _, cx| cx.open_url(&url))
        .child(ui::icon_avatar(icon, hex, 40.))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(div().text_size(px(16.)).font_semibold().text_color(c(TEXT)).truncate().child(pr.title.clone()))
                .child(ui::faint(details.join("  ·  ")).truncate()),
        )
        .child(h_flex().gap_1().children(pr.reviewers.iter().take(4).map(|r| {
            let presence = match r.review {
                Review::Approved => GREEN,
                Review::ChangesRequested => RED,
                Review::Pending => TEXT_FAINT,
            };
            ui::avatar_status(&r.name, 28., presence, SURFACE)
        })))
        .when_some(pr.comments.filter(|n| *n > 0), |el, n| {
            el.child(h_flex().gap_1().text_size(px(13.)).text_color(c(TEXT_MUTED)).child(Icon::new(IconName::MessageSquare).xsmall()).child(n.to_string()))
        })
        .child(ui::pill(format!("#{}", pr.number), hex))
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
