//! Home: everything at a glance, like the original Ultira dashboard — your tickets, the PRs that
//! need you, and how far the ticket you work on has come.

use gpui_kit::assets::IconName;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{Icon, Selectable, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use crate::theme::px;
use ultira_atlassian::{IssueSummary, StatusCategory};
use ultira_forge::{Found, PullRequest};

use crate::hub::{Hub, View};
use crate::jira_status::Trouble;
use crate::progress::Next;
use crate::pulls::{PrTab, listed, pr_row, standing_summary};
use crate::settings::SettingsSection;
use crate::shell::{page_body, page_header};
use crate::theme::{self, GREEN, TEXT, TEXT_FAINT, TEXT_MUTED, c};
use crate::tickets::{ago, type_hex, type_icon};
use crate::ui::{self, TooltipText};

pub(crate) const HOME_ROWS: usize = 7;
/// Entries the Activity card shows.
const ACTIVITY_ROWS: usize = 8;

/// What pinning does, wherever it is offered.
pub(crate) const PIN_HINT: &str = "Home and the sidebar then track its branch, push, pull request and merge. Jira isn't changed.";

impl Hub {
    /// Your assigned tickets: in progress first, then to do; most urgent first within each.
    pub(crate) fn assigned_by_status(&self) -> Vec<&IssueSummary> {
        let mut issues: Vec<_> = self.assigned.iter().collect();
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
    pub(crate) fn home_cursor(&self) -> Option<&IssueSummary> {
        let key = self.selected_issue.as_ref()?;
        self.assigned_by_status().into_iter().take(HOME_ROWS).find(|i| &i.key == key)
    }

    pub(crate) fn render_home_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let doing = self.assigned.iter().filter(|i| i.status.category == StatusCategory::InProgress).count();
        let review = self.review_count();
        let mine_open: Vec<&PullRequest> = self.mine.pull_requests.iter().filter(|p| p.state.is_open()).collect();
        let blocked = self.blocked_mine().len();
        let setup = self.render_setup(cx);

        // Everything Needs you lists, counted as its headers count it.
        let waiting = self.agents_needing_you();
        let (mentions, fresh) = self.unread_for_you(&waiting.iter().filter_map(|a| a.issue_key()).collect::<Vec<_>>());
        let mut parts = Vec::new();
        match waiting.len() {
            0 => {}
            1 => parts.push("1 agent needs you".to_string()),
            n => parts.push(format!("{n} agents need you")),
        }
        match review {
            Some(n) if n > 0 => parts.push(format!("{} waiting for your review", ui::count(n, "pull request"))),
            None if !self.reviewing.errors.is_empty() => parts.push("can't see your reviews right now".to_string()),
            _ => {}
        }
        if blocked > 0 {
            parts.push(format!("{blocked} of yours blocked"));
        }
        if !mentions.is_empty() {
            parts.push(ui::count(mentions.len(), "new mention"));
        }
        if !fresh.is_empty() {
            parts.push(ui::count(fresh.len(), "new ticket"));
        }
        match self.jira_trouble.as_ref().map(|t| t.trouble) {
            Some(Trouble::Rejected) => parts.push("Jira needs a new token".to_string()),
            Some(Trouble::Forbidden) => parts.push("Jira refused access".to_string()),
            Some(_) => parts.push("can't see your tickets right now".to_string()),
            None => {}
        }
        if let Some(ctx) = &self.context {
            parts.push(format!("working on {}", ctx.key));
        } else if doing > 0 && self.jira_trouble.is_none() {
            parts.push(format!("{} in progress", ui::count(doing, "ticket")));
        }
        // "All caught up" only when every source answered and nothing waits. No PR provider yet
        // (before the login check, or none at all, which the setup card covers) isn't an answer.
        let subtitle = if setup.is_some() {
            "Connect your tools to see your day here.".to_string()
        } else if !parts.is_empty() {
            capitalize(&parts.join(" · "))
        } else if review.is_some() {
            "All caught up.".to_string()
        } else {
            "Checking what needs you…".to_string()
        };

        let refreshing = self.issues_loading || self.prs_refreshing();
        let header = page_header(self.greeting(), subtitle).child(ui::refresh_button("refresh-home", refreshing).tooltip_key("Refresh", "⌘R").on_click(cx.listener(|this, _, _, cx| {
            if this.jira.is_some() {
                this.load_issues(cx);
            }
            this.load_pr_overview(cx);
            this.load_prs(cx);
        })));

        let caption = |text: String| div().text_size(px(13.)).text_color(c(TEXT_MUTED)).child(text);
        // An overview card's caption: why its number is missing, else `known`.
        let pr_caption = |found: &Found, known: String| match self.unavailable(found) {
            Some(note) => caption(note).text_color(c(theme::AMBER)),
            None if self.forges.is_empty() && self.forges_checked => caption("no provider connected".into()),
            None if !self.overview_known(found) => caption("loading…".into()),
            None => caption(known),
        };
        // The PR cards open their list on the PR page.
        let open_list = |card: Div, id: &'static str, tip: &'static str, tab: PrTab| {
            card.id(id).cursor_pointer().hover(|el| el.bg(c(theme::HOVER))).tooltip_text(tip).on_click(cx.listener(move |this, _, window, cx| this.show_whole_list(tab, window, cx)))
        };
        // Stretched like the PR page's: a caption saying why Jira is missing can take two lines.
        let stats = h_flex()
            .flex_shrink_0()
            .flex_wrap()
            .items_stretch()
            .gap_4()
            .child(open_list(
                ui::stat_card(
                    IconName::Eye,
                    "Needs your review",
                    self.review_count_label(),
                    pr_caption(&self.reviewing, match (review, self.reviews_age()) {
                        (_, Some(age)) => format!("Updated {age}"),
                        (Some(0), None) => "nothing waiting".into(),
                        _ => "pull requests".into(),
                    }),
                ),
                "home-stat-review",
                "Show your review requests, the ones that need you first",
                PrTab::Reviewing,
            ))
            .child(open_list(
                ui::stat_card(
                    IconName::GitPullRequest,
                    "Your open PRs",
                    if self.overview_known(&self.mine) { mine_open.len().to_string() } else { "—".into() },
                    pr_caption(&self.mine, standing_summary(mine_open.iter().copied())),
                ),
                "home-stat-mine",
                "Show your open pull requests",
                PrTab::Mine,
            ))
            .child({
                let doing = if self.tickets_known() { doing.to_string() } else { "—".into() };
                let note = match (&self.jira, self.jira_note()) {
                    (None, _) => caption("Jira not connected".into()),
                    (Some(_), Some(note)) => caption(note).text_color(c(theme::AMBER)),
                    (Some(_), None) if !self.tickets_known() => caption("loading…".into()),
                    (Some(_), None) => caption(format!("of {} assigned to you", self.assigned.len())),
                };
                ui::stat_card(IconName::CircleDot, "Tickets in progress", doing, note)
            })
            .child(self.render_working_tile(cx));
        let stacked = crate::theme::page_width() < 900.;

        v_flex()
            .size_full()
            .child(header)
            .child(
                page_body("home-page").track_scroll(&self.pr_page.home_scroll).children(setup).child(stats).child(
                    h_flex()
                        .flex_shrink_0()
                        .items_start()
                        .gap_5()
                        // Too narrow for both columns side by side (a high zoom): one under the other.
                        .when(stacked, |el| el.flex_col().items_stretch())
                        .child(v_flex().flex_1().min_w_0().gap_5().child(self.render_home_tickets(cx)).child(self.render_activity(cx)))
                        .child(
                            v_flex()
                                .when(stacked, |el| el.w_full())
                                .when(!stacked, |el| el.w(px(460.)))
                                .flex_shrink_0()
                                .gap_5()
                                .child(self.render_home_work(cx))
                                .when_some(self.render_working_on(cx), |el, card| el.child(card))
                                .child(self.render_home_agents(cx))
                                .child(self.render_home_prs(cx)),
                        ),
                ),
            )
            .into_any_element()
    }

    /// First run: what to connect before Home can show your day. Shown while Jira or every PR
    /// provider is missing; projects and agents are listed too, so the whole picture is clear.
    fn render_setup(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (jira, forges) = (self.jira.is_some(), !self.forges.is_empty());
        if jira && (forges || !self.forges_checked) {
            return None;
        }
        let roots = self.roots.iter().map(|r| crate::projects::short_home(r)).collect::<Vec<_>>().join(", ");
        let steps = [
            (jira, "Connect Jira", "Your tickets, their status and comments.".to_string(), SettingsSection::Jira),
            (forges, "Connect Bitbucket or GitHub", "Your pull requests and the reviews waiting for you.".to_string(), SettingsSection::BitbucketCloud),
            (
                !self.projects.is_empty(),
                "Find your projects",
                match self.projects.len() {
                    _ if self.scanning => format!("Looking in {roots}…"),
                    0 => format!("No git repositories in {roots} yet."),
                    n => format!("{} in {roots}.", ui::count(n, "project")),
                },
                SettingsSection::Projects,
            ),
            (
                !self.agent_sources.is_empty(),
                "AI agents",
                if self.agent_sources.is_empty() { "Optional: Claude Code sessions show up here once it's installed." } else { "Claude Code found: its sessions show up on Home." }.to_string(),
                SettingsSection::Agents,
            ),
        ];
        let done = steps.iter().filter(|(ok, ..)| *ok).count();
        Some(
            ui::card()
                .flex_shrink_0()
                .border_color(theme::tint(theme::accent(), 0.35))
                .child(ui::card_header("Set up Ultira", format!("{done} of {} done", steps.len())))
                .children(steps.into_iter().enumerate().map(|(i, (ok, title, detail, section))| {
                    h_flex()
                        .px_5()
                        .py_3()
                        .gap_3()
                        .border_t_1()
                        .border_color(c(theme::BORDER_SUBTLE))
                        .child(Icon::new(if ok { IconName::CircleCheck } else { IconName::Circle }).text_color(c(if ok { GREEN } else { TEXT_FAINT })))
                        .child(v_flex().flex_1().min_w_0().child(div().font_medium().child(title)).child(ui::faint(detail)))
                        .when(!ok, |el| {
                            let label = if matches!(section, SettingsSection::Jira | SettingsSection::BitbucketCloud) { "Connect" } else { "Settings" };
                            el.child(ui::outline_button(("setup", i), None, label).on_click(cx.listener(move |this, _, _, cx| {
                                this.settings_section = section;
                                this.set_view(View::Settings, cx);
                            })))
                        })
                }))
                .child(
                    div()
                        .px_5()
                        .py_3()
                        .border_t_1()
                        .border_color(c(theme::BORDER_SUBTLE))
                        .child(ui::faint("Needs you, on the left, lists what waits on you. Pin the ticket you're on with Work on this to follow it from branch to merge.")),
                )
                .into_any_element(),
        )
    }

    /// The Working-on tile: the pinned ticket, or a picker of your tickets that says what pinning does.
    fn render_working_tile(&self, cx: &mut Context<Self>) -> AnyElement {
        let caption = |text: String| div().text_size(px(13.)).text_color(c(TEXT_MUTED)).child(text);
        if let Some(ctx) = &self.context {
            return ui::stat_card(IconName::Crosshair, "Working on", ctx.key.clone(), caption(ctx.status.name.clone())).into_any_element();
        }
        let picks: Vec<IssueSummary> = self.assigned_by_status().into_iter().filter(|i| i.status.category != StatusCategory::Done).take(6).cloned().collect();
        let none = match (&self.jira, self.jira_note()) {
            (None, _) => "Connect Jira to pick one.".to_string(),
            (Some(_), Some(note)) => format!("{note}: your tickets show up once it answers."),
            (Some(_), None) if !self.tickets_known() => "Asking Jira for your tickets…".to_string(),
            (Some(_), None) => "No open tickets are assigned to you.".to_string(),
        };
        let hub = cx.entity().downgrade();
        Popover::new("pick-working-on")
            .anchor(Anchor::TopRight)
            .trigger_style(StyleRefinement::default().flex_1())
            .trigger(PickTile { open: false })
            .w(px(360.))
            .content(move |_, _, cx| {
                let popover = cx.entity().downgrade();
                v_flex()
                    .gap_1()
                    .child(div().text_size(px(14.)).font_semibold().child("Which ticket are you on?"))
                    .child(div().pb_2().text_size(px(13.)).text_color(c(TEXT_MUTED)).child(PIN_HINT))
                    .when(picks.is_empty(), |el| el.child(ui::faint(none.clone())))
                    .children(picks.iter().enumerate().map(|(i, issue)| {
                        let (hub, popover, pick) = (hub.clone(), popover.clone(), issue.clone());
                        h_flex()
                            .id(("pick", i))
                            .h(px(34.))
                            .px_2()
                            .gap_2()
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(|el| el.bg(c(theme::HOVER)))
                            .on_click(move |_, window, cx| {
                                hub.update(cx, |this, cx| this.set_context(Some(pick.clone()), cx)).ok();
                                popover.update(cx, |state, cx| state.dismiss(window, cx)).ok();
                            })
                            .child(div().flex_shrink_0().text_size(px(13.)).text_color(c(TEXT_FAINT)).child(issue.key.clone()))
                            .child(ui::truncated(issue.summary.clone()).flex_1().text_size(px(14.)))
                            .child(div().flex_shrink_0().text_size(px(12.)).text_color(c(theme::status_hex(issue.status.category))).child(issue.status.name.clone()))
                    }))
            })
            .into_any_element()
    }

    fn render_home_tickets(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let issues = self.assigned_by_status();
        let subtitle = match self.tickets_age() {
            Some(age) => format!("As of {age}"),
            None if self.jira.is_some() => "In progress first, by priority".to_string(),
            None => String::new(),
        };
        let card = ui::card().child(
            ui::card_header("My tickets", subtitle).child(
                ui::outline_button("all-tickets", None, "View all").h(px(28.)).text_size(px(13.)).on_click(cx.listener(|this, _, window, cx| {
                    this.ticket_open = false;
                    // All of them: a filter left on the Tickets list would hide some.
                    let filter = this.ticket_search.clone();
                    this.clear_search(&filter, window, cx);
                    if this.query != ultira_atlassian::IssueQuery::Assigned {
                        this.set_query(ultira_atlassian::IssueQuery::Assigned, cx);
                    }
                    this.set_view(View::Tickets, cx);
                })),
            ),
        );
        if self.jira.is_none() {
            return card.child(
                ui::empty(IconName::Ticket, "Connect Jira", "See your tickets next to your pull requests.").child(ui::primary_button("home-connect-jira", None, "Open settings").mt_2().on_click(cx.listener(|this, _, _, cx| {
                    this.settings_section = SettingsSection::Jira;
                    this.set_view(View::Settings, cx);
                }))),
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
                            .child(
                                div()
                                    .id(SharedString::from(format!("home-title-{}", issue.key)))
                                    .text_size(px(15.))
                                    .font_medium()
                                    .truncate()
                                    .tooltip_text(issue.summary.clone())
                                    .child(issue.summary.clone()),
                            )
                            // The PR sits with the key, so the title keeps the row's width.
                            .child(
                                h_flex()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .gap_2p5()
                                    .text_size(px(13.))
                                    .text_color(c(TEXT_FAINT))
                                    .child(div().flex_shrink_0().child(issue.key.clone()))
                                    .child(crate::tickets::priority_badge(issue.priority.as_deref()).flex_shrink_0().text_size(px(13.)))
                                    .children(prs.first().map(|pr| {
                                        ui::pill(format!("#{} {}", pr.number, pr.state.label().to_lowercase()), crate::details::pr_hex(pr.state)).h(px(18.)).text_size(px(12.))
                                    }))
                                    .when(pinned, |el| {
                                        el.child(div().id(SharedString::from(format!("home-pinned-{}", issue.key))).tooltip_text("You're working on this").child(ui::dot(theme::accent(), 7.)))
                                    })
                                    .children(self.ticket_agent_mark("home", &issue.key)),
                            ),
                    )
                    .child(
                        v_flex()
                            .flex_shrink_0()
                            .items_end()
                            .gap_1()
                            .child(ui::pill(issue.status.name.clone(), theme::status_hex(issue.status.category)))
                            .child(div().text_size(px(12.)).text_color(c(TEXT_FAINT)).child(ago(&issue.updated))),
                    )
                    .into_any_element()
            })
            .collect();
        // Never "nothing is assigned to you" before Jira said so.
        let empty = match (&self.jira_trouble, self.tickets_known()) {
            (Some(_), _) => ui::empty(IconName::Ticket, "No answer from Jira", "Your tickets show up once Jira answers."),
            (None, false) => ui::empty(IconName::Ticket, "Looking…", "Asking Jira for your tickets."),
            (None, true) => ui::empty(IconName::Ticket, "No tickets", "Nothing open is assigned to you."),
        };
        card.children(self.render_jira_trouble("home-fix-jira", !rows.is_empty(), cx)).when(rows.is_empty(), |el| el.child(empty)).children(rows)
    }

    fn render_home_prs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tab = if self.pr_tab == PrTab::Mine { PrTab::Mine } else { PrTab::Reviewing };
        let found = self.prs_for(tab);
        let me = self.me_names();
        // Only what is your turn, which the tab's dot and the stat card count; the whole list (the
        // tab's count) is on the PR page.
        let rows: Vec<PullRequest> = match tab {
            PrTab::Reviewing => self.needing_review().into_iter().cloned().collect(),
            _ => listed(&found, tab).cloned().collect(),
        };
        // The list "View all" opens, as the tabs count it: one declined from Ultira has left.
        let whole = listed(&found, tab).count();
        let seg = |id: &'static str, label: String, value: PrTab| {
            ui::segment(id, label, tab == value).on_click(cx.listener(move |this, _, _, cx| this.set_pr_tab(value, cx)))
        };
        // The same tab as the PR page's: it counts the list "View all" opens, a dot while some need you.
        let (review_label, needs_you, review_tip) = self.review_tab();
        ui::card()
            .child(
                ui::card_header("Pull requests", "")
                    .child(
                        ui::segmented()
                            .child(seg("home-review", review_label, PrTab::Reviewing).tooltip_text(review_tip).when(needs_you, |el| el.gap_1p5().child(ui::dot(theme::AMBER, 7.))))
                            .child(seg("home-mine", format!("Mine · {}", self.overview_count(&self.mine)), PrTab::Mine)),
                    ),
            )
            .when(!found.errors.is_empty(), |el| el.child(div().pt_3().child(ui::warning_banner(&found.errors, found.carried))))
            .map(|el| {
                if self.forges.is_empty() && self.forges_checked && whole == 0 {
                    el.child(
                        ui::empty(IconName::GitPullRequest, "No provider connected", "Connect Bitbucket or GitHub to see your pull requests here.").child(
                            ui::primary_button("home-connect-pr", None, "Connect").mt_2().on_click(cx.listener(|this, _, _, cx| {
                                this.settings_section = SettingsSection::BitbucketCloud;
                                this.set_view(View::Settings, cx);
                            })),
                        ),
                    )
                } else if rows.is_empty() && whole > 0 && self.overview_known(&found) {
                    el.child(ui::empty(IconName::GitPullRequest, "Nothing needs you", "The rest wait on others: their authors or other reviewers."))
                } else if rows.is_empty() && whole > 0 {
                    // A provider didn't answer: its review requests may need you.
                    el.child(ui::empty(IconName::GitPullRequest, "No answer yet", "Which review requests need you shows once every provider answers."))
                } else if rows.is_empty() {
                    // Never "Inbox zero" before the first answer or while a provider fails.
                    el.child(match (self.overview_loading || !self.overview_loaded, found.errors.is_empty(), tab) {
                        (_, false, PrTab::Reviewing) => ui::empty(IconName::GitPullRequest, "No answer yet", "Your review requests show up once the provider answers."),
                        (_, false, _) => ui::empty(IconName::GitPullRequest, "No answer yet", "Your pull requests show up once the provider answers."),
                        (true, true, _) => ui::empty(IconName::GitPullRequest, "Looking…", "Asking your providers for pull requests."),
                        (false, true, PrTab::Reviewing) => ui::empty(IconName::GitPullRequest, "Inbox zero", "Nothing is waiting for your review."),
                        (false, true, _) => ui::empty(IconName::GitPullRequest, "All clear", "You have no open pull requests."),
                    })
                } else {
                    el.children(rows.iter().take(HOME_ROWS).enumerate().map(|(i, pr)| {
                        let target = pr.identity();
                        pr_row(1000 + i, pr, self.review_of(pr), false, &me, self.render_row_tickets(&format!("home-pr-{i}"), pr, true, cx)).on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                            this.click_pr_row(target.clone(), event.click_count(), true, window, cx);
                        }))
                    }))
                }
            })
            .when(whole > rows.len().min(HOME_ROWS), |el| {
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
                        .on_click(cx.listener(move |this, _, window, cx| this.show_whole_list(tab, window, cx)))
                        .child(format!("View all {whole}")),
                )
            })
    }

    /// What happened lately (what notifications announced, or would have), newest first; a dot
    /// marks what you haven't looked at. Opening a ticket or previewing a PR marks its entries read.
    fn render_activity(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let unread = self.activity.unread();
        let entries: Vec<crate::watch::Entry> = self.activity.entries.iter().take(ACTIVITY_ROWS).cloned().collect();
        ui::card()
            .child(
                ui::card_header("Activity", if unread > 0 { format!("{unread} new") } else { String::new() }).when(unread > 0, |el| {
                    el.child(ui::outline_button("activity-read", None, "Mark all read").h(px(28.)).text_size(px(13.)).on_click(cx.listener(|this, _, _, cx| {
                        this.activity.mark_read(|_| true);
                        cx.notify();
                    })))
                }),
            )
            .when(entries.is_empty(), |el| {
                el.child(div().px_5().pb_4().child(ui::faint("Nothing yet. New tickets, review requests, approvals, builds, comments and mentions show up here as they happen.")))
            })
            .children(entries.into_iter().enumerate().map(|(i, entry)| {
                let at = chrono::DateTime::from_timestamp(entry.at, 0).map(|t| ago(&t.to_rfc3339())).unwrap_or_default();
                let (key, tag) = (entry.key.clone(), entry.tag.clone());
                h_flex()
                    .id(("activity", i))
                    .px_5()
                    .py_2()
                    .gap_3()
                    .border_t_1()
                    .border_color(c(theme::BORDER_SUBTLE))
                    .cursor_pointer()
                    .hover(|el| el.bg(c(theme::HOVER)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.activity.mark_read(|e| e.key == key);
                        if let Some(link) = crate::notify::Link::parse(&tag) {
                            this.follow(link, cx);
                        }
                        cx.notify();
                    }))
                    .child(div().w(px(8.)).flex_shrink_0().when(!entry.read, |el| el.child(ui::dot(theme::accent(), 8.))))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(ui::truncated(entry.title).text_size(px(14.)).when(!entry.read, |el| el.font_medium()).text_color(c(if entry.read { TEXT_MUTED } else { TEXT })))
                            .child(ui::truncated(entry.body.replace('\n', " · ")).text_size(px(13.)).text_color(c(TEXT_FAINT))),
                    )
                    .child(div().flex_shrink_0().text_size(px(12.)).text_color(c(TEXT_FAINT)).child(at))
            }))
    }

    /// The pinned ticket's journey: branch → push → pull request → merge, with its branches and PRs.
    fn render_working_on(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ctx = self.context.as_ref()?;
        let mut progress = self.work_progress(&ctx.key);
        let done = progress.done();
        let key = ctx.key.clone();
        let next = progress.next.as_ref().map(|next| {
            let (icon, tip) = match next {
                Next::CreateBranch => (IconName::GitBranchPlus, "Pick the project and name the branch; it can also move the ticket to In Progress".to_string()),
                Next::Commit { project, branch } => {
                    let ide = self.projects[*project].preferred.as_ref().map_or("your IDE", |(id, _)| ultira_ide::product_name(id));
                    (IconName::SquareCode, format!("Nothing is committed on {branch} yet: opens it in {ide}"))
                }
                Next::Push { branch, .. } => (IconName::CloudUpload, format!("Push {branch} to origin")),
                Next::CreatePr { branch, .. } => (IconName::GitPullRequestCreate, format!("Open a pull request for {branch}")),
                Next::OnPr { .. } => (IconName::ExternalLink, "Opens the pull request".to_string()),
                Next::WrapUp => (IconName::ListChecks, "Move the ticket on, delete its merged branch and worktree, unpin it: asks first".to_string()),
            };
            (capitalize(&next.label()), icon, tip)
        });
        let action = progress.next.take();

        Some(
            ui::card()
                .border_color(theme::tint(theme::accent(), 0.35))
                .child(ui::card_header("Working on", "").child(match self.tickets_age() {
                    Some(age) => ui::dot_pill(format!("As of {age}"), theme::AMBER),
                    None if self.jira_trouble.is_some() => ui::dot_pill("Not updating", theme::AMBER),
                    None => ui::dot_pill("Live", GREEN),
                }))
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
                                .child(ui::truncated(format!("{} · {}", self.projects[*project].name, branch)))
                        }))
                        .children(progress.prs.iter().take(3).map(|pr| {
                            h_flex()
                                .gap_2()
                                .text_size(px(14.))
                                .text_color(c(TEXT_MUTED))
                                .child(Icon::new(crate::details::pr_icon(pr.state)).xsmall().text_color(c(crate::details::pr_hex(pr.state))))
                                .child(ui::truncated(format!("#{} {}", pr.number, pr.title)).flex_1())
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
                                            Some(Next::CreateBranch) => {
                                                if let Some(ticket) = this.context.clone() {
                                                    this.open_branch_dialog(ticket, None, window, cx);
                                                }
                                            }
                                            Some(Next::Commit { project, branch }) => this.open_branch(*project, branch.clone(), cx),
                                            Some(Next::Push { project, branch, .. }) => this.push_branch(*project, branch.clone(), cx),
                                            Some(Next::CreatePr { project, branch }) => this.open_pr_dialog(*project, branch.clone(), window, cx),
                                            Some(Next::OnPr { url, .. }) => crate::sandbox::open_url(cx, url),
                                            Some(Next::WrapUp) => this.wrap_up(cx),
                                            None => {}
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

/// The empty Working-on tile, as the trigger of its ticket picker.
#[derive(IntoElement)]
struct PickTile {
    open: bool,
}

impl Selectable for PickTile {
    fn selected(mut self, selected: bool) -> Self {
        self.open = selected;
        self
    }

    fn is_selected(&self) -> bool {
        self.open
    }
}

impl RenderOnce for PickTile {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let caption = h_flex().gap_1().text_size(px(13.)).text_color(c(TEXT_MUTED)).child("pick the ticket you're on").child(Icon::new(IconName::ChevronDown).xsmall());
        ui::stat_card(IconName::Crosshair, "Working on", "—", caption)
            .id("pick-working-on-tile")
            .size_full()
            .cursor_pointer()
            .hover(|el| el.border_color(theme::tint(theme::accent(), 0.5)))
            .when(self.open, |el| el.border_color(c(theme::accent())))
            .tooltip_text(format!("Pin the ticket you're on. {PIN_HINT}"))
    }
}
