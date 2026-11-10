//! The window frame, Discord-style: title bar with centred search, server rail, list sidebar with
//! the user panel at its foot, the content area, and the optional details panel.

use gpui_kit::assets::IconName;
use gpui_kit::component::input::Input;
use gpui_kit::component::{Icon, Sizable, StyledExt, TitleBar, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use crate::hub::{Hub, View};
use crate::theme::{BLURPLE, BORDER, GREEN, MAIN, RAIL, SIDEBAR, SURFACE, TEXT, TEXT_FAINT, TEXT_MUTED, c, tint};
use crate::ui::{self, TooltipText};

/// The user panel sits on a slightly darker strip than the sidebar.
const USER_PANEL: u32 = 0x141417;

impl Hub {
    fn render_title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        TitleBar::new().bg(c(RAIL)).border_b_0().child(
            h_flex()
                .w_full()
                .pr_2()
                .child(
                    h_flex()
                        .flex_1()
                        .gap_2()
                        .child(Icon::new(IconName::Diamond).size(px(16.)).text_color(c(BLURPLE)))
                        .child(div().text_size(px(13.)).font_semibold().text_color(c(TEXT_MUTED)).child("Ultira")),
                )
                .child(
                    div().w(px(440.)).h(px(26.)).rounded(px(6.)).bg(c(SURFACE)).child(
                        Input::new(&self.search)
                            .small()
                            .appearance(false)
                            .prefix(Icon::new(IconName::Search).xsmall().text_color(c(TEXT_FAINT))),
                    ),
                )
                .child(h_flex().flex_1().justify_end().gap_2().child(self.render_context_chip(cx))),
        )
    }

    /// The pinned ticket, like Discord's active-call pill.
    fn render_context_chip(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(ctx) = &self.context else {
            return h_flex()
                .gap_1()
                .text_size(px(12.))
                .text_color(c(TEXT_FAINT))
                .child(Icon::new(IconName::Globe).xsmall())
                .child("All work")
                .into_any_element();
        };
        let key = ctx.key.clone();
        h_flex()
            .id("context-chip")
            .max_w(px(320.))
            .h(px(22.))
            .pl_2()
            .pr_1()
            .gap_1()
            .rounded_full()
            .bg(tint(GREEN, 0.16))
            .text_size(px(12.))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.set_view(View::Tickets, cx);
                this.select_issue(key.clone(), cx);
            }))
            .child(ui::dot(GREEN, 8.))
            .child(div().font_bold().text_color(c(GREEN)).flex_shrink_0().child(ctx.key.clone()))
            .child(div().truncate().text_color(c(TEXT)).child(ctx.summary.clone()))
            .child(
                div()
                    .id("clear-context")
                    .size(px(18.))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(c(TEXT_MUTED))
                    .hover(|el| el.text_color(c(TEXT)))
                    .tooltip_text("Stop working on this ticket")
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.set_context(None, cx);
                    }))
                    .child(Icon::new(IconName::X).xsmall()),
            )
            .into_any_element()
    }

    fn render_rail(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let item = |id: &'static str, icon: IconName, view: View, tip: &'static str, badge: Option<usize>| {
            ui::rail_item(id, icon, self.view == view, badge)
                .tooltip_text(tip)
                .on_click(cx.listener(move |this, _, _, cx| this.set_view(view, cx)))
        };
        let reviewing = (self.pr_tab == crate::pulls::PrTab::Reviewing).then_some(self.prs.pull_requests.len());
        v_flex()
            .w(px(72.))
            .flex_shrink_0()
            .h_full()
            .pt_1()
            .bg(c(RAIL))
            .child(item("rail-tickets", IconName::Ticket, View::Tickets, "Tickets", None))
            .child(item("rail-projects", IconName::FolderGit2, View::Projects, "Projects", None))
            .child(item("rail-prs", IconName::GitPullRequest, View::PullRequests, "Pull requests", reviewing))
            .child(div().mx(px(24.)).my_1().h(px(2.)).rounded_full().bg(c(BORDER)))
            .child(div().flex_1())
            .child(item("rail-settings", IconName::Settings, View::Settings, "Settings", None))
            .child(div().h(px(8.)))
    }

    /// Discord's account strip at the bottom of the sidebar: who you are and what just happened.
    fn render_user_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (name, presence) = match (&self.jira, &self.me) {
            (Some(_), Some(me)) => (me.name.clone(), GREEN),
            (Some(_), None) => ("Connecting…".to_string(), crate::theme::YELLOW),
            (None, _) => ("Not connected".to_string(), TEXT_FAINT),
        };
        let status = self.message.clone().unwrap_or_else(|| format!("{} IDEs · {} projects", self.catalog.installed.len(), self.projects.len()).into());
        h_flex()
            .flex_shrink_0()
            .h(px(56.))
            .px_2()
            .gap_2()
            .bg(c(USER_PANEL))
            .child(ui::avatar_status(&name, 34., presence, USER_PANEL))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_size(px(14.)).font_semibold().truncate().child(name))
                    .child(div().text_size(px(12.)).text_color(c(TEXT_MUTED)).truncate().child(status)),
            )
            .child(
                ui::icon_button("refresh", IconName::RefreshCw)
                    .tooltip_text("Refresh projects, tickets and pull requests")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.rescan(cx);
                        if this.jira.is_some() {
                            this.load_issues(cx);
                        }
                        this.load_prs(cx);
                    })),
            )
            .child(
                ui::icon_button("user-settings", IconName::Settings)
                    .tooltip_text("Settings")
                    .on_click(cx.listener(|this, _, _, cx| this.set_view(View::Settings, cx))),
            )
    }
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
            self.screenshot.tick(!self.scanning && !self.projects.is_empty() && !self.issue_loading, window, cx);
        }

        let (sidebar, main, details) = match self.view {
            View::Projects => (self.render_projects_sidebar(cx), self.render_project_main(cx), None),
            View::Tickets => (
                self.render_tickets_sidebar(cx),
                self.render_ticket_main(cx),
                (self.show_details && self.current_issue().is_some()).then(|| self.render_ticket_details(cx)),
            ),
            View::PullRequests => (self.render_prs_sidebar(cx), self.render_prs_main(cx), None),
            View::Settings => (self.render_settings_sidebar(cx), self.render_settings_main(window, cx), None),
        };

        div()
            .relative()
            .size_full()
            .bg(c(RAIL))
            .text_color(c(TEXT))
            .text_size(px(15.))
            .child(
                v_flex().size_full().child(self.render_title_bar(cx)).child(
                    h_flex().flex_1().min_h_0().child(self.render_rail(cx)).child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .rounded_tl(px(12.))
                            .overflow_hidden()
                            .border_t_1()
                            .border_l_1()
                            .border_color(c(BORDER))
                            .child(
                                v_flex()
                                    .w(px(300.))
                                    .flex_shrink_0()
                                    .h_full()
                                    .bg(c(SIDEBAR))
                                    .border_r_1()
                                    .border_color(c(BORDER))
                                    .child(v_flex().flex_1().min_h_0().child(sidebar))
                                    .child(self.render_user_panel(cx)),
                            )
                            .child(v_flex().flex_1().min_w_0().h_full().bg(c(MAIN)).child(main))
                            .children(details.map(|d| {
                                v_flex()
                                    .w(px(340.))
                                    .flex_shrink_0()
                                    .h_full()
                                    .bg(c(SIDEBAR))
                                    .border_l_1()
                                    .border_color(c(BORDER))
                                    .child(d)
                            })),
                    ),
                ),
            )
            .when_some(self.render_pr_dialog(cx), |el, dialog| el.child(dialog))
    }
}
