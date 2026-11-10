//! The window frame: one sidebar (workspace, search, navigation, pinned ticket, progress card,
//! account) and the page area every view renders into.

use gpui_kit::assets::IconName;
use gpui_kit::component::input::Input;
use gpui_kit::component::{Icon, Sizable, StyledExt, TitleBar, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use ultira_forge::PrState;

use ultira_atlassian::IssueQuery;

use crate::hub::{Hub, View};
use crate::nav;
use crate::pulls::PrTab;
use crate::theme::{self, APP, BORDER, CARD, GREEN, MAIN, SIDEBAR, SURFACE, TEXT, TEXT_FAINT, TEXT_MUTED, c};
use crate::ui::{self, TooltipText};

impl Hub {
    /// Progress of the pinned ticket: branch → pushed → pull request → merged.
    fn context_steps(&self) -> [(&'static str, bool); 4] {
        let Some(ctx) = &self.context else { return [("", false); 4] };
        let prs = self.prs_mentioning(&ctx.key);
        let has_pr = !prs.is_empty();
        let merged = prs.iter().any(|p| p.state == PrState::Merged);
        let branch = self.projects.iter().any(|p| p.has_branch_for(&ctx.key));
        let pushed = !self.remote_branches.is_empty() || has_pr;
        [("Branch", branch || pushed), ("Push", pushed), ("Pull request", has_pr), ("Merge", merged)]
    }

    fn sidebar_link(&self, id: SharedString, swatch: u32, text: String, key: String, cx: &mut Context<Self>) -> AnyElement {
        h_flex()
            .id(id)
            .flex_shrink_0()
            .h(px(34.))
            .px_3()
            .gap_3()
            .rounded(px(8.))
            .cursor_pointer()
            .text_size(px(15.))
            .text_color(c(TEXT_MUTED))
            .hover(|el| el.bg(c(theme::HOVER)).text_color(c(TEXT)))
            .on_click(cx.listener(move |this, _, _, cx| this.open_ticket(key.clone(), cx)))
            .child(div().size(px(9.)).flex_shrink_0().rounded(px(2.)).bg(c(swatch)))
            .child(div().flex_1().truncate().child(text))
            .into_any_element()
    }

    /// Icon rail (like the reference's left column): the active view sits on an accent tile,
    /// badges keep tickets and PRs visible from every screen.
    fn render_rail(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let doing = self.issues.iter().filter(|i| i.status.category == ultira_atlassian::StatusCategory::InProgress).count();
        let item = |id: &'static str, icon: IconName, tip: &'static str, view: View, badge: usize| {
            let active = self.view == view;
            div()
                .id(id)
                .relative()
                .size(px(46.))
                .rounded(px(14.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .when(active, |el| el.bg(c(theme::accent())).text_color(c(theme::on_accent())))
                .when(!active, |el| el.text_color(c(TEXT_MUTED)).hover(|el| el.bg(c(theme::HOVER)).text_color(c(TEXT))))
                .tooltip_text(tip)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.view == view {
                        this.ticket_open = false;
                        this.project_open = false;
                    }
                    this.set_view(view, cx);
                }))
                .child(Icon::new(icon).size(px(20.)))
                .when(badge > 0, |el| {
                    el.child(
                        div()
                            .absolute()
                            .top(px(2.))
                            .right(px(2.))
                            .min_w(px(17.))
                            .h(px(17.))
                            .px(px(4.))
                            .rounded_full()
                            .bg(c(theme::RED))
                            .border_2()
                            .border_color(c(APP))
                            .text_size(px(10.))
                            .font_bold()
                            .text_color(c(0xffffff))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(badge.to_string()),
                    )
                })
        };
        v_flex()
            .w(px(72.))
            .flex_shrink_0()
            .h_full()
            .items_center()
            .pt_2()
            .pb_3()
            .gap_2()
            .bg(c(APP))
            .border_r_1()
            .border_color(c(BORDER))
            .child(
                div()
                    .size(px(40.))
                    .mb_2()
                    .rounded(px(12.))
                    .border_1()
                    .border_color(theme::tint(theme::accent(), 0.5))
                    .text_color(c(theme::accent()))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Icon::new(IconName::Diamond).size(px(20.))),
            )
            .child(item("rail-home", IconName::House, "Home", View::Home, 0))
            .child(item("rail-tickets", IconName::Ticket, "Tickets", View::Tickets, doing))
            .child(item("rail-prs", IconName::GitPullRequest, "Pull requests", View::PullRequests, self.reviewing.pull_requests.len()))
            .child(item("rail-projects", IconName::FolderGit2, "Projects", View::Projects, 0))
            .child(div().flex_1())
            .child(item("rail-settings", IconName::Settings, "Settings", View::Settings, 0))
    }

    /// The per-view list (the part that worked so well in the chat-style layout), plus "Needs you".
    fn render_view_list(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = Vec::new();
        match self.view {
            View::Tickets => {
                out.push(ui::section_label("Views").into_any_element());
                for q in IssueQuery::ALL {
                    let active = self.query == q;
                    out.push(
                        ui::nav_item(SharedString::from(format!("view-{}", q.label())), crate::tickets::query_icon(q), q.label(), active.then_some(self.issues.len()), active)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.ticket_open = false;
                                this.set_query(q, cx);
                            }))
                            .into_any_element(),
                    );
                }
            }
            View::PullRequests => {
                out.push(ui::section_label("Filters").into_any_element());
                let mut tabs = vec![
                    (PrTab::Reviewing, IconName::Eye, "Waiting for review".to_string(), self.reviewing.pull_requests.len()),
                    (PrTab::Mine, IconName::User, "Opened by me".to_string(), self.mine.pull_requests.len()),
                ];
                if let Some(issue) = self.current_issue() {
                    tabs.push((PrTab::Ticket, IconName::Ticket, format!("Ticket {}", issue.summary.key), self.prs.pull_requests.len()));
                }
                for (tab, icon, label, count) in tabs {
                    out.push(
                        ui::nav_item(SharedString::from(format!("prtab-{tab:?}")), icon, label, Some(count), self.pr_tab == tab)
                            .on_click(cx.listener(move |this, _, _, cx| this.set_pr_tab(tab, cx)))
                            .into_any_element(),
                    );
                }
            }
            View::Settings => {
                out.push(ui::section_label("Settings").into_any_element());
                for section in crate::settings::SettingsSection::ALL {
                    out.push(
                        ui::nav_item(SharedString::from(format!("set-{}", section.label())), section.icon(), section.label(), None, self.settings_section == section)
                            .child(ui::dot(self.section_hex(section), 7.))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.settings_section = section;
                                cx.notify();
                            }))
                            .into_any_element(),
                    );
                }
            }
            View::Home | View::Projects => {}
        }

        // Needs you: reviews waiting and tickets in progress, on every screen.
        let reviews: Vec<_> = self.reviewing.pull_requests.iter().take(3).map(|p| (p.url.clone(), p.title.clone(), p.number)).collect();
        let doing: Vec<_> = self
            .issues
            .iter()
            .filter(|i| i.status.category == ultira_atlassian::StatusCategory::InProgress)
            .filter(|i| self.context.as_ref().is_none_or(|c| c.key != i.key))
            .take(3)
            .map(|i| (i.key.clone(), i.summary.clone()))
            .collect();
        let agents: Vec<ultira_agents::Agent> = self.agents_needing_you().into_iter().take(3).cloned().collect();
        if !reviews.is_empty() || !doing.is_empty() || !agents.is_empty() || self.context.is_some() {
            out.push(ui::section_label("Needs you").into_any_element());
        }
        if let Some(ctx) = self.context.clone() {
            out.push(self.sidebar_link("pinned-context".into(), theme::accent(), format!("{} · {}", ctx.key, ctx.summary), ctx.key, cx));
        }
        // Agents waiting for an answer or stuck come first: they block work right now.
        for (i, agent) in agents.into_iter().enumerate() {
            let hex = crate::agents::state_hex(agent.state);
            let tooltip = format!("{} · {}", agent.tool.name(), agent.state.label());
            out.push(
                h_flex()
                    .id(("needs-agent", i))
                    .flex_shrink_0()
                    .h(px(34.))
                    .px_3()
                    .gap_3()
                    .rounded(px(8.))
                    .cursor_pointer()
                    .text_size(px(15.))
                    .text_color(c(TEXT_MUTED))
                    .hover(|el| el.bg(c(theme::HOVER)).text_color(c(TEXT)))
                    .tooltip_text(tooltip)
                    .child(Icon::new(IconName::Bot).xsmall().text_color(c(hex)))
                    .child(div().flex_1().truncate().child(agent.title()))
                    .on_click(cx.listener(move |this, _, _, cx| this.open_agent(&agent, cx)))
                    .into_any_element(),
            );
        }
        for (url, title, number) in reviews {
            out.push(
                h_flex()
                    .id(SharedString::from(format!("needs-review-{number}-{url}")))
                    .flex_shrink_0()
                    .h(px(34.))
                    .px_3()
                    .gap_3()
                    .rounded(px(8.))
                    .cursor_pointer()
                    .text_size(px(15.))
                    .text_color(c(TEXT_MUTED))
                    .hover(|el| el.bg(c(theme::HOVER)).text_color(c(TEXT)))
                    .tooltip_text(format!("Review #{number}"))
                    .on_click(move |_, _, cx| cx.open_url(&url))
                    .child(Icon::new(IconName::Eye).xsmall().text_color(c(theme::AMBER)))
                    .child(div().flex_1().truncate().child(title))
                    .into_any_element(),
            );
        }
        for (key, summary) in doing {
            out.push(self.sidebar_link(format!("doing-{key}").into(), theme::BLUE, summary, key, cx));
        }
        out
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let site = self.config.jira.as_ref().map(|j| j.site.trim_start_matches("https://").trim_end_matches(".atlassian.net").to_string());
        let title = match self.view {
            View::Home => "Home",
            View::Tickets => "Tickets",
            View::Projects => "Projects",
            View::PullRequests => "Pull requests",
            View::Settings => "Settings",
        };
        let list = self.render_view_list(cx);

        v_flex()
            .w(px(256.))
            .flex_shrink_0()
            .h_full()
            .px_3()
            .pb_3()
            .bg(c(SIDEBAR))
            .border_r_1()
            .border_color(c(BORDER))
            .child(
                v_flex()
                    .flex_shrink_0()
                    .h(px(52.))
                    .px_1()
                    .justify_center()
                    .child(div().text_size(px(17.)).font_semibold().child(title))
                    .child(div().text_size(px(12.)).text_color(c(TEXT_MUTED)).truncate().child(match &site {
                        Some(site) => format!("Ultira · {site}"),
                        None => "Ultira".to_string(),
                    })),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .mt_1()
                    .h(px(36.))
                    .pl_3()
                    .pr_2()
                    .gap_1()
                    .rounded(px(8.))
                    .bg(c(SURFACE))
                    .border_1()
                    .border_color(c(BORDER))
                    .child(Icon::new(IconName::Search).small().text_color(c(TEXT_FAINT)))
                    .child(div().flex_1().child(Input::new(&self.search).small().appearance(false)))
                    .child(ui::kbd("⌘K")),
            )
            .child(v_flex().id("view-list").flex_1().min_h_0().overflow_y_scroll().gap(px(2.)).children(list))
            .when_some(self.render_context_card(cx), |el, card| el.child(card))
            .child(self.render_account(cx))
    }

    /// Like the "Round is live" card: the ticket you work on and how far it got.
    fn render_context_card(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ctx = self.context.as_ref()?;
        let steps = self.context_steps();
        let done = steps.iter().take_while(|(_, d)| *d).count();
        let next = steps.iter().find(|(_, d)| !d).map(|(s, _)| *s);
        let key = ctx.key.clone();
        Some(
            v_flex()
                .id("context-card")
                .flex_shrink_0()
                .mt_3()
                .p_3()
                .gap_2()
                .rounded(px(12.))
                .bg(c(CARD))
                .border_1()
                .border_color(c(BORDER))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| this.open_ticket(key.clone(), cx)))
                .child(
                    h_flex()
                        .gap_2()
                        .child(ui::dot(GREEN, 7.))
                        .child(div().flex_1().text_size(px(14.)).font_medium().child("Working on"))
                        .child(
                            div()
                                .id("clear-context")
                                .text_color(c(TEXT_FAINT))
                                .hover(|el| el.text_color(c(TEXT)))
                                .tooltip_text("Stop working on this ticket")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.set_context(None, cx);
                                }))
                                .child(Icon::new(IconName::X).xsmall()),
                        ),
                )
                .child(div().text_size(px(13.)).text_color(c(TEXT_MUTED)).line_clamp(2).child(format!("{} {}", ctx.key, ctx.summary)))
                .child(ui::progress(done, steps.len(), theme::accent()))
                .child(div().text_size(px(12.)).text_color(c(TEXT_FAINT)).child(match next {
                    Some(step) => format!("Next up: {}", step.to_lowercase()),
                    None => "Merged — nice work".to_string(),
                }))
                .into_any_element(),
        )
    }

    fn render_account(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (name, role) = match (&self.jira, &self.me) {
            (Some(_), Some(me)) => (me.name.clone(), "Jira connected".to_string()),
            (Some(_), None) => ("Connecting…".to_string(), "Jira".to_string()),
            (None, _) => ("Ultira".to_string(), "Jira not connected".to_string()),
        };
        let status = self.message.clone().map(|m| m.to_string()).unwrap_or(role);
        h_flex()
            .flex_shrink_0()
            .mt_2()
            .pt_3()
            .px_1()
            .gap_3()
            .border_t_1()
            .border_color(c(BORDER))
            .child(ui::avatar_img(&name, self.me.as_ref().and_then(|m| m.avatar.as_deref()), 32.))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_size(px(14.)).font_semibold().truncate().child(name))
                    .child(div().text_size(px(12.)).text_color(c(TEXT_MUTED)).truncate().child(status)),
            )
            .child(ui::ghost_icon("shortcuts", IconName::Keyboard).tooltip_text("Keyboard shortcuts (?)").on_click(cx.listener(|this, _, _, cx| {
                this.shortcuts_open = true;
                cx.notify();
            })))
            .child(ui::ghost_icon("refresh", IconName::RefreshCw).tooltip_text("Refresh everything").on_click(cx.listener(|this, _, _, cx| {
                this.rescan(cx);
                if this.jira.is_some() {
                    this.load_issues(cx);
                }
                this.load_prs(cx);
            })))
    }
}

/// Page header: title + subtitle on the left; callers append actions.
pub(crate) fn page_header(title: impl Into<SharedString>, subtitle: impl Into<SharedString>) -> Div {
    h_flex()
        .flex_shrink_0()
        .px_8()
        .pt_5()
        .pb_5()
        .gap_3()
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(div().text_size(px(22.)).font_semibold().truncate().child(title.into()))
                .child(div().text_size(px(14.)).text_color(c(TEXT_MUTED)).truncate().child(subtitle.into())),
        )
}

/// Scrolling page body.
pub(crate) fn page_body(id: impl Into<ElementId>) -> Stateful<Div> {
    v_flex().id(id).flex_1().min_h_0().overflow_y_scroll().px_8().pb_8().gap_5()
}

impl Render for Hub {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(feature = "screenshot")]
        {
            // `ULTIRA_DIALOG=1` opens the Create PR dialog on the first project with a ticket branch.
            if std::env::var_os("ULTIRA_DIALOG").is_some() && !self.screenshot.dialog_opened && !self.projects.is_empty() {
                self.screenshot.dialog_opened = true;
                let key = self.selected_issue.clone().unwrap_or_default();
                if let Some((project, branch)) = self.projects.iter().enumerate().find_map(|(i, p)| {
                    p.status.as_ref()?.branches.iter().find(|b| ultira_git::branch_mentions(b, &key)).map(|b| (i, b.clone()))
                }) {
                    self.open_pr_dialog(project, branch, window, cx);
                }
            }
            // `ULTIRA_AGENT_DIALOG=1` opens the Start agent dialog on the demo ticket.
            if std::env::var_os("ULTIRA_AGENT_DIALOG").is_some() && self.agent_dialog.is_none() && !self.projects.is_empty() && self.current_issue().is_some() {
                self.open_agent_dialog(window, cx);
            }
            self.screenshot.tick(!self.scanning && !self.projects.is_empty() && !self.issue_loading, window, cx);
        }

        self.record_page();
        self.refocus_on_page_change(window, cx);
        self.sync_status_select(window, cx);
        let page = match self.view {
            View::Home => self.render_home_page(cx),
            View::Tickets if self.ticket_open && self.current_issue().is_some() => self.render_ticket_page(cx),
            View::Tickets => self.render_tickets_page(cx),
            View::Projects if self.project_open && self.selected.is_some() => self.render_project_page(cx),
            View::Projects => self.render_projects_page(cx),
            View::PullRequests => self.render_prs_page(cx),
            View::Settings => self.render_settings_page(window, cx),
        };

        let root = div()
            .id("ultira-root")
            .key_context(self.key_context())
            .track_focus(&self.focus)
            // Clicking where nothing takes focus gives it to the page, so its shortcuts work.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if window.focused(cx).is_none() {
                        window.focus(&this.focus, cx);
                    }
                }),
            );
        self.on_shortcuts(root, cx)
            .relative()
            .size_full()
            .on_mouse_down(MouseButton::Navigate(NavigationDirection::Back), cx.listener(|this, _, _, cx| this.go(-1, cx)))
            .on_mouse_down(MouseButton::Navigate(NavigationDirection::Forward), cx.listener(|this, _, _, cx| this.go(1, cx)))
            .on_action(cx.listener(|this, _: &nav::Back, _, cx| this.go(-1, cx)))
            .on_action(cx.listener(|this, _: &nav::Forward, _, cx| this.go(1, cx)))
            .bg(c(APP))
            .text_color(c(TEXT))
            .text_size(px(15.))
            .child(
                v_flex().size_full().child(TitleBar::new().bg(c(APP)).border_b_0()).child(
                    h_flex()
                        .flex_1()
                        .min_h_0()
                        .child(self.render_rail(cx))
                        .child(self.render_sidebar(cx))
                        .child(v_flex().flex_1().min_w_0().h_full().bg(c(MAIN)).child(page)),
                ),
            )
            .when_some(self.render_pr_dialog(cx), |el, dialog| el.child(dialog))
            .when_some(self.render_agent_dialog(cx), |el, dialog| el.child(dialog))
            .when_some(self.render_shortcuts(cx), |el, sheet| el.child(sheet))
    }
}
