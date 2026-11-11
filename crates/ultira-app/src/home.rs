//! Home: everything at a glance, like the original Ultira dashboard — your tickets, the PRs that
//! need you, and how far the ticket you work on has come.

use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use ultira_atlassian::{IssueSummary, StatusCategory};
use ultira_forge::Review;

use crate::hub::{Hub, View};
use crate::progress::Next;
use crate::pulls::{PrTab, pr_row};
use crate::shell::{page_body, page_header};
use crate::theme::{self, GREEN, TEXT, TEXT_FAINT, TEXT_MUTED, c};
use crate::tickets::{ago, type_hex, type_icon};
use crate::ui::{self, TooltipText};

pub(crate) const HOME_ROWS: usize = 7;

impl Hub {
    /// My tickets: in progress first, then to do, then done; most urgent first within each.
    /// The sidebar search narrows them.
    pub(crate) fn home_issues(&self, cx: &App) -> Vec<&IssueSummary> {
        let q = self.search_query(cx);
        let mut issues: Vec<_> = self.issues.iter().filter(|i| crate::tickets::issue_matches(i, &q)).collect();
        issues.sort_by_key(|i| {
            let status = match i.status.category {
                StatusCategory::InProgress => 0,
                StatusCategory::ToDo => 1,
                StatusCategory::Done => 2,
            };
            (status, crate::tickets::priority_rank(i.priority.as_deref()))
        });
        issues
    }

    /// The ticket under Home's keyboard cursor, if Home shows it.
    pub(crate) fn home_cursor(&self, cx: &App) -> Option<&IssueSummary> {
        let key = self.selected_issue.as_ref()?;
        self.home_issues(cx).into_iter().take(HOME_ROWS).find(|i| &i.key == key)
    }

    pub(crate) fn render_home_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let doing = self.issues.iter().filter(|i| i.status.category == StatusCategory::InProgress).count();
        let review = self.reviewing.pull_requests.len();
        let mine_open = self.mine.pull_requests.iter().filter(|p| p.state.is_open()).count();
        let approved = self.mine.pull_requests.iter().filter(|p| p.reviewers.iter().any(|r| r.review == Review::Approved)).count();
        let changes = self.mine.pull_requests.iter().filter(|p| p.reviewers.iter().any(|r| r.review == Review::ChangesRequested)).count();

        let mut parts = Vec::new();
        if review > 0 {
            parts.push(format!("{review} pull request{} waiting for your review", if review == 1 { "" } else { "s" }));
        }
        if changes > 0 {
            parts.push(format!("changes requested on {changes} of yours"));
        }
        if let Some(ctx) = &self.context {
            parts.push(format!("working on {}", ctx.key));
        } else if doing > 0 {
            parts.push(format!("{doing} ticket{} in progress", if doing == 1 { "" } else { "s" }));
        }
        let subtitle = if parts.is_empty() { "All caught up.".to_string() } else { capitalize(&parts.join(" · ")) };

        let header = page_header(self.greeting(), subtitle).child(ui::icon_button("refresh-home", IconName::RefreshCw).tooltip_key("Refresh", "⌘R").on_click(cx.listener(|this, _, _, cx| {
            if this.jira.is_some() {
                this.load_issues(cx);
            }
            this.load_pr_overview(cx);
            this.load_prs(cx);
        })));

        let caption = |text: String| div().text_size(px(13.)).text_color(c(TEXT_MUTED)).child(text);
        let stats = h_flex()
            .flex_shrink_0()
            .gap_4()
            .child(ui::stat_card(IconName::Eye, "Needs your review", review.to_string(), caption(if review == 0 { "nothing waiting".into() } else { "pull requests".into() })))
            .child(ui::stat_card(
                IconName::GitPullRequest,
                "Your open PRs",
                mine_open.to_string(),
                // Never show a silent 0 when a provider failed.
                if self.mine.errors.is_empty() {
                    caption(format!("{approved} approved · {changes} changes requested"))
                } else {
                    caption("Couldn't load all providers — see Pull requests".into()).text_color(c(theme::RED))
                },
            ))
            .child(ui::stat_card(IconName::CircleDot, "Tickets in progress", doing.to_string(), caption(format!("{} in {}", self.issues.len(), self.query.label().to_lowercase()))))
            .child(ui::stat_card(
                IconName::Crosshair,
                "Working on",
                self.context.as_ref().map(|c| c.key.clone()).unwrap_or_else(|| "—".into()),
                caption(self.context.as_ref().map(|c| c.status.name.clone()).unwrap_or_else(|| "pin a ticket to track it".into())),
            ));

        v_flex()
            .size_full()
            .child(header)
            .child(
                page_body("home-page").child(stats).child(
                    h_flex()
                        .flex_shrink_0()
                        .items_start()
                        .gap_5()
                        .child(v_flex().flex_1().min_w_0().gap_5().child(self.render_home_tickets(cx)))
                        .child(
                            v_flex()
                                .w(px(460.))
                                .flex_shrink_0()
                                .gap_5()
                                .when_some(self.render_working_on(cx), |el, card| el.child(card))
                                .child(self.render_home_agents(cx))
                                .child(self.render_home_prs(cx)),
                        ),
                ),
            )
            .into_any_element()
    }

    fn render_home_tickets(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let issues = self.home_issues(cx);
        let subtitle = if issues.len() == self.issues.len() { self.query.label().to_string() } else { format!("{} of {} in {}", issues.len(), self.issues.len(), self.query.label().to_lowercase()) };
        let card = ui::card().child(
            ui::card_header("My tickets", subtitle).child(
                ui::outline_button("all-tickets", None, "View all").h(px(28.)).text_size(px(13.)).on_click(cx.listener(|this, _, _, cx| {
                    this.ticket_open = false;
                    // All of what My tickets shows: a search typed here comes along.
                    this.search_view = View::Tickets;
                    this.set_view(View::Tickets, cx);
                })),
            ),
        );
        if self.jira.is_none() {
            return card.child(
                ui::empty(IconName::Ticket, "Connect Jira", "See your tickets next to your pull requests.")
                    .child(ui::primary_button("home-connect-jira", None, "Open settings").mt_2().on_click(cx.listener(|this, _, _, cx| this.set_view(View::Settings, cx)))),
            );
        }
        let rows: Vec<AnyElement> = issues
            .into_iter()
            .take(HOME_ROWS)
            .map(|issue| {
                let key = issue.key.clone();
                let pinned = self.context.as_ref().is_some_and(|c| c.key == issue.key);
                let prs = self.prs_for_ticket(&issue.key).pull_requests;
                ui::table_row(SharedString::from(format!("home-issue-{}", issue.key)), self.selected_issue.as_ref() == Some(&issue.key))
                    .on_click(cx.listener(move |this, _, _, cx| this.open_ticket(key.clone(), cx)))
                    .child(ui::icon_tile(type_icon(&issue.issue_type), type_hex(&issue.issue_type), 32.))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_size(px(15.)).font_medium().truncate().child(issue.summary.clone()))
                            .child(
                                h_flex()
                                    .gap_2()
                                    .text_size(px(13.))
                                    .text_color(c(TEXT_FAINT))
                                    .child(issue.key.clone())
                                    .child("·")
                                    .child(crate::tickets::priority_badge(issue.priority.as_deref()).text_size(px(13.)))
                                    .child("·")
                                    .child(ago(&issue.updated))
                                    .when(pinned, |el| el.child(ui::dot(theme::accent(), 6.)).child(div().text_color(c(TEXT_MUTED)).child("working on"))),
                            ),
                    )
                    // PR awareness right on the ticket row.
                    .children(prs.first().map(|pr| ui::pill(format!("#{} {}", pr.number, pr.state.label().to_lowercase()), crate::details::pr_hex(pr.state))))
                    .child(h_flex().w(px(140.)).justify_end().child(ui::pill(issue.status.name.clone(), theme::status_hex(issue.status.category))))
                    .into_any_element()
            })
            .collect();
        let query = self.search.read(cx).value().trim().to_string();
        card.when(rows.is_empty(), |el| {
            el.child(if query.is_empty() || self.issues.is_empty() {
                ui::empty(IconName::Ticket, "No tickets", "Nothing in this view.")
            } else {
                ui::no_matches(format!("None of your tickets matches “{query}”."), self.clear_search_button("home-clear-search", cx))
            })
        })
        .children(rows)
    }

    fn render_home_prs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tab = if self.pr_tab == PrTab::Mine { PrTab::Mine } else { PrTab::Reviewing };
        let found = self.prs_for(tab);
        let seg = |id: &'static str, label: String, value: PrTab| {
            ui::segment(id, label, tab == value).on_click(cx.listener(move |this, _, _, cx| this.set_pr_tab(value, cx)))
        };
        ui::card()
            .child(
                ui::card_header("Pull requests", "")
                    .child(
                        ui::segmented()
                            .child(seg("home-review", format!("Review · {}", self.reviewing.pull_requests.len()), PrTab::Reviewing))
                            .child(seg("home-mine", format!("Mine · {}", self.mine.pull_requests.len()), PrTab::Mine)),
                    ),
            )
            .when(!found.errors.is_empty(), |el| el.child(div().pt_3().child(ui::warning_banner(&found.errors, found.carried))))
            .map(|el| {
                if self.forges.is_empty() && found.pull_requests.is_empty() {
                    el.child(
                        ui::empty(IconName::GitPullRequest, "No provider connected", "Connect Bitbucket or GitHub to see your pull requests here.").child(
                            ui::primary_button("home-connect-pr", None, "Connect").mt_2().on_click(cx.listener(|this, _, _, cx| {
                                this.settings_section = crate::settings::SettingsSection::BitbucketCloud;
                                this.set_view(View::Settings, cx);
                            })),
                        ),
                    )
                } else if found.pull_requests.is_empty() {
                    el.child(ui::empty(
                        IconName::GitPullRequest,
                        if self.overview_loading { "Looking…" } else if tab == PrTab::Reviewing { "Inbox zero" } else { "All clear" },
                        if tab == PrTab::Reviewing { "Nothing is waiting for your review." } else { "You have no open pull requests." },
                    ))
                } else {
                    el.children(found.pull_requests.iter().take(HOME_ROWS).enumerate().map(|(i, pr)| pr_row(1000 + i, pr, false)))
                }
            })
            .when(found.pull_requests.len() > HOME_ROWS, |el| {
                el.child(
                    h_flex()
                        .id("home-all-prs")
                        .h(px(44.))
                        .px_5()
                        .border_t_1()
                        .border_color(c(theme::BORDER_SUBTLE))
                        .text_size(px(14.))
                        .text_color(c(TEXT_MUTED))
                        .cursor_pointer()
                        .hover(|el| el.text_color(c(TEXT)))
                        .on_click(cx.listener(|this, _, _, cx| this.set_view(View::PullRequests, cx)))
                        .child(format!("View all {}", found.pull_requests.len())),
                )
            })
    }

    /// The pinned ticket's journey: branch → push → pull request → merge, with its branches and PRs.
    fn render_working_on(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ctx = self.context.as_ref()?;
        let mut progress = self.work_progress(&ctx.key);
        let done = progress.done();
        let key = ctx.key.clone();
        let next = progress.next.as_ref().map(|next| {
            let (icon, tip) = match next {
                Next::CreateBranch => (IconName::GitBranchPlus, "Pick a project to create the branch in".to_string()),
                Next::Push { branch, .. } => (IconName::CloudUpload, format!("Push {branch} to origin")),
                Next::CreatePr { branch, .. } => (IconName::GitPullRequestCreate, format!("Open a pull request for {branch}")),
                Next::OnPr { .. } => (IconName::ExternalLink, "Opens the pull request".to_string()),
            };
            (capitalize(&next.label()), icon, tip)
        });
        let action = progress.next.take();

        Some(
            ui::card()
                .border_color(theme::tint(theme::accent(), 0.35))
                .child(ui::card_header("Working on", "").child(ui::dot_pill("Live", GREEN)))
                .child(
                    v_flex()
                        .px_5()
                        .pb_5()
                        .gap_3()
                        .child(
                            v_flex()
                                .child(div().text_size(px(13.)).text_color(c(TEXT_FAINT)).child(ctx.key.clone()))
                                .child(div().text_size(px(20.)).font_semibold().line_clamp(2).child(ctx.summary.clone())),
                        )
                        .child(ui::progress(done, progress.steps.len(), theme::accent()))
                        .child(h_flex().children(progress.steps.iter().map(|(label, ok)| {
                            h_flex()
                                .flex_1()
                                .gap_1()
                                .text_size(px(12.))
                                .text_color(if *ok { c(TEXT) } else { c(TEXT_FAINT) })
                                .child(Icon::new(if *ok { IconName::CircleCheck } else { IconName::Circle }).xsmall())
                                .child(label.to_string())
                        })))
                        .children(progress.branches.iter().take(3).map(|(project, branch)| {
                            h_flex()
                                .gap_2()
                                .text_size(px(14.))
                                .text_color(c(TEXT_MUTED))
                                .child(Icon::new(IconName::GitBranch).xsmall())
                                .child(div().truncate().child(format!("{} · {}", self.projects[*project].name, branch)))
                        }))
                        .children(progress.prs.iter().take(3).map(|pr| {
                            h_flex()
                                .gap_2()
                                .text_size(px(14.))
                                .text_color(c(TEXT_MUTED))
                                .child(Icon::new(crate::details::pr_icon(pr.state)).xsmall().text_color(c(crate::details::pr_hex(pr.state))))
                                .child(div().flex_1().truncate().child(format!("#{} {}", pr.number, pr.title)))
                        }))
                        .when_some(progress.pr_note, |el, note| el.child(ui::faint(capitalize(&note))))
                        .child(
                            h_flex()
                                .pt_1()
                                .gap_2()
                                .child(ui::outline_button("home-open-ticket", None, "Open ticket").on_click(cx.listener(move |this, _, _, cx| this.open_ticket(key.clone(), cx))))
                                .when_some(next, |el, (label, icon, tip)| {
                                    el.child(ui::accent_button("home-next", Some(icon), label).tooltip_text(tip).on_click(cx.listener(move |this, _, window, cx| {
                                        match &action {
                                            Some(Next::CreateBranch) | None => {
                                                this.project_open = false;
                                                this.set_view(View::Projects, cx);
                                            }
                                            Some(Next::Push { project, branch, .. }) => this.push_branch(*project, branch.clone(), cx),
                                            Some(Next::CreatePr { project, branch }) => this.open_pr_dialog(*project, branch.clone(), window, cx),
                                            Some(Next::OnPr { url, .. }) => crate::sandbox::open_url(cx, url),
                                        }
                                    })))
                                }),
                        ),
                )
                .into_any_element(),
        )
    }
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}
