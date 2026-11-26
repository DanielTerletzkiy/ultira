//! The window frame: one sidebar (workspace, search, navigation, pinned ticket, progress card,
//! account) and the page area every view renders into.

use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable, StyledExt, TitleBar, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use crate::theme::px;

use ultira_atlassian::{IssueQuery, IssueSummary, StatusCategory};
use ultira_forge::PullRequest;

use crate::hub::{Hub, View};
use crate::nav;
use crate::pulls::PrTab;
use crate::theme::{self, APP, BORDER, CARD, GREEN, MAIN, SIDEBAR, TEXT, TEXT_FAINT, TEXT_MUTED, c};
use crate::tickets::ago;
use crate::ui::{self, TooltipText};

impl Hub {
    /// Icon rail (like the reference's left column): the active view sits on an accent tile,
    /// badges keep tickets and PRs visible from every screen. They are plain counts, so they're
    /// neutral (red would read as an alert) and the tooltip says what they count.
    fn render_rail(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let doing = self.assigned.iter().filter(|i| i.status.category == StatusCategory::InProgress).count();
        let tickets = match (self.jira_note(), self.tickets_known()) {
            (Some(note), false) => Some(("—".to_string(), format!("Tickets · {note}"))),
            (note, _) if doing > 0 => Some((doing.to_string(), format!("Tickets · {doing} in progress{}", note.map(|n| format!(" · {n}")).unwrap_or_default()))),
            _ => None,
        };
        let prs = match (self.review_count(), self.unavailable(&self.reviewing)) {
            (None, Some(note)) => Some(("—".to_string(), format!("Pull requests · {note}"))),
            (Some(n), note) if n > 0 => Some((n.to_string(), format!("Pull requests · {n} need{} your review{}", if n == 1 { "s" } else { "" }, note.map(|n| format!(" · {n}")).unwrap_or_default()))),
            _ => None,
        };
        let waiting = self.agent_counts().get(crate::agents::AgentFilter::NeedsYou);
        let agents = (waiting > 0).then(|| (waiting.to_string(), format!("Agents · {waiting} need{} you", if waiting == 1 { "s" } else { "" })));
        let item = |id: &'static str, icon: IconName, tip: &'static str, keys: &'static str, view: View, badge: Option<(String, String)>| {
            let active = self.view == view;
            let tip = badge.as_ref().map_or(tip.to_string(), |(_, tip)| tip.clone());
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
                .tooltip_key(tip, keys)
                .on_click(cx.listener(move |this, _, _, cx| this.go_to(view, cx)))
                .child(Icon::new(icon).size(px(20.)))
                .when_some(badge, |el, (text, _)| {
                    el.child(
                        div()
                            .absolute()
                            .top(px(2.))
                            .right(px(2.))
                            .min_w(px(17.))
                            .h(px(17.))
                            .px(px(4.))
                            .rounded_full()
                            .bg(c(0x46464e))
                            .border_2()
                            .border_color(c(APP))
                            .text_size(px(10.))
                            .font_bold()
                            .text_color(c(TEXT))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(text),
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
            .child(item("rail-home", IconName::House, "Home", "⌘1", View::Home, None))
            .child(item("rail-tickets", IconName::Ticket, "Tickets", "⌘2", View::Tickets, tickets))
            .child(item("rail-prs", IconName::GitPullRequest, "Pull requests", "⌘3", View::PullRequests, prs))
            .child(item("rail-projects", IconName::FolderGit2, "Projects", "⌘4", View::Projects, None))
            .child(item("rail-agents", IconName::Bot, "Agents", "⌘5", View::Agents, agents))
            .child(item("rail-work", IconName::CalendarClock, "Work time", "⌘6", View::Work, None))
            .child(div().flex_1())
            .child(item("rail-settings", IconName::Settings, "Settings", "⌘,", View::Settings, None))
    }

    /// The per-view list (the part that worked so well in the chat-style layout), plus "Needs you".
    fn render_view_list(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = Vec::new();
        match self.view {
            View::Tickets => {
                out.push(ui::section_label("Views").into_any_element());
                for q in IssueQuery::ALL {
                    let active = self.query == q;
                    // No count while it means nothing: still loading, or Jira didn't answer.
                    let known = !self.issues.is_empty() || (!self.issues_loading && self.jira_trouble.is_none());
                    out.push(
                        ui::nav_item(SharedString::from(format!("view-{}", q.label())), crate::tickets::query_icon(q), q.label(), (active && known).then_some(self.issues.len()), active)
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
                // Named and counted as the list it opens says ("Review requests 7"); a dot while
                // some of them need you, which Needs you below counts.
                let requests = self.overview_known(&self.reviewing).then(|| crate::pulls::listed(&self.reviewing, PrTab::Reviewing).count());
                let needs = self.review_count().unwrap_or(0);
                let mut tabs = vec![
                    (PrTab::Reviewing, IconName::Eye, "Review requests".to_string(), requests),
                    (PrTab::Mine, IconName::User, "Opened by you".to_string(), self.overview_known(&self.mine).then(|| crate::pulls::listed(&self.mine, PrTab::Mine).count())),
                ];
                if let Some(key) = self.pr_ticket() {
                    let count = self.prs_for_ticket(&key).pull_requests.len();
                    tabs.push((PrTab::Ticket, IconName::Ticket, format!("Ticket: {key}"), Some(count)));
                }
                for (tab, icon, label, count) in tabs {
                    let reviews = tab == PrTab::Reviewing;
                    out.push(
                        ui::nav_item(SharedString::from(format!("prtab-{tab:?}")), icon, label, count, self.pr_tab == tab)
                            .when(reviews && needs > 0, |el| el.child(ui::dot(theme::AMBER, 7.)))
                            .when(reviews && requests.is_some(), |el| el.tooltip_text(crate::pulls::needing_words(needs)))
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
                            .when_some(self.section_hex(section), |el, hex| el.child(ui::dot(hex, 7.)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.settings_section = section;
                                this.settings.error = None;
                                cx.notify();
                            }))
                            .into_any_element(),
                    );
                }
            }
            View::Agents => out.extend(self.render_agent_filters(cx)),
            View::Work => out.extend(self.render_work_nav(cx)),
            View::Home | View::Projects => {}
        }
        // Settings lists only its sections: Needs you would compete with them for the column.
        if self.view == View::Settings {
            return out;
        }

        // Needs you, on every screen, grouped by why. What belongs here: agents waiting for you,
        // reviews that are your turn, your own PRs blocked on you (changes requested, a failed
        // build), unanswered @mentions and new assignments you haven't opened. One row per
        // ticket: a ticket whose agent waits shows up as that agent.
        let agents: Vec<ultira_agents::Agent> = self.agents_needing_you().into_iter().cloned().collect();
        let agent_keys: Vec<String> = agents.iter().filter_map(|a| a.issue_key()).collect();
        let waiting_agent = |pr: &&PullRequest| pr_key(pr).is_some_and(|k| agent_keys.contains(&k));
        let reviews: Vec<PullRequest> = self.needing_review().into_iter().filter(|pr| !waiting_agent(pr)).cloned().collect();
        let blocked: Vec<PullRequest> = self.blocked_mine().into_iter().filter(|pr| !waiting_agent(pr)).cloned().collect();
        // The headers count them all, as Home and the PR page do. A group lists the first few;
        // a line under its rows says how many more there are and where the ones listed under
        // their agent went, so no count stands over fewer rows without saying why.
        let reviews_under_agents = self.needing_review().len() - reviews.len();
        let blocked_under_agents = self.blocked_mine().len() - blocked.len();
        let (mentions, fresh) = self.unread_for_you(&agent_keys);
        let reviews_trouble = self.unavailable(&self.reviewing);
        let jira_trouble = self.jira_note();
        if agents.is_empty() && reviews.is_empty() && blocked.is_empty() && mentions.is_empty() && fresh.is_empty() && reviews_trouble.is_none() && jira_trouble.is_none() {
            return out;
        }
        out.push(ui::section_label("Needs you").into_any_element());

        if !agents.is_empty() {
            out.push(
                needs_header("needs-agents-header", "Agents", self.agent_counts().get(crate::agents::AgentFilter::NeedsYou).to_string())
                    .cursor_pointer()
                    .hover(|el| el.text_color(c(TEXT)))
                    .tooltip_text("All agents that need you: waiting for an answer, or stalled")
                    .on_click(cx.listener(|this, _, _, cx| this.show_agents(crate::agents::AgentFilter::NeedsYou, cx)))
                    .into_any_element(),
            );
        }
        let agents_rest = rest_note(agents.len(), 0);
        for (i, agent) in agents.into_iter().take(NEEDS_ROWS).enumerate() {
            // The icon says where a click goes: the agent's app or terminal.
            let (icon, go) = match self.jump(&agent).map(|jump| self.jump_words(&agent, &jump)) {
                Some((icon, _, what)) => (icon, format!("\nClick to {}{}", what[..1].to_lowercase(), &what[1..])),
                None => (IconName::Bot, String::new()),
            };
            let why = format!("{} · {}{go}", agent.tool.name(), agent.ask().unwrap_or_else(|| agent.doing()));
            out.push(
                needs_row(("needs-agent", i), icon, crate::agents::state_hex(agent.state), with_key(agent.issue_key(), agent.title()), why)
                    .on_click(cx.listener(move |this, _, _, cx| this.open_agent(&agent, cx)))
                    .into_any_element(),
            );
        }
        if let Some(note) = agents_rest {
            out.push(rest_line("needs-agents-rest", note).on_click(cx.listener(|this, _, _, cx| this.show_agents(crate::agents::AgentFilter::NeedsYou, cx))).into_any_element());
        }

        let reviews_header = !reviews.is_empty() || reviews_trouble.is_some();
        if reviews_header {
            out.push(
                needs_header("needs-reviews-header", "Reviews", self.review_count_label())
                    .cursor_pointer()
                    .hover(|el| el.text_color(c(TEXT)))
                    .tooltip_text("Pull requests waiting for your review: not reviewed yet, or changed since you did")
                    .on_click(cx.listener(|this, _, window, cx| this.show_whole_list(PrTab::Reviewing, window, cx)))
                    .into_any_element(),
            );
        }
        if let Some(note) = reviews_trouble {
            out.push(div().flex_shrink_0().px_3().pb_1().child(ui::faint(note)).into_any_element());
        }
        let reviews_rest = rest_note(reviews.len(), reviews_under_agents);
        for pr in reviews.into_iter().take(NEEDS_ROWS) {
            let why = match self.queue_of(&pr) {
                ultira_forge::Queue::Updated => format!("New commits since your review · {} #{}", pr.repo, pr.number),
                _ => format!("{} asks for your review · {} #{}", pr.author, pr.repo, pr.number),
            };
            out.push(pr_needs_row("needs-review", IconName::Eye, theme::AMBER, &pr, why, cx));
        }
        if let Some(note) = reviews_rest.filter(|_| reviews_header) {
            out.push(rest_line("needs-reviews-rest", note).on_click(cx.listener(|this, _, window, cx| this.show_whole_list(PrTab::Reviewing, window, cx))).into_any_element());
        }

        // New assignments and mentions can't show up while Jira doesn't answer: say so.
        if let Some(note) = jira_trouble {
            let fix = self.jira_trouble.as_ref().is_some_and(|t| t.trouble.needs_you());
            out.push(
                needs_header("needs-jira-header", "Tickets", String::new())
                    .cursor_pointer()
                    .hover(|el| el.text_color(c(TEXT)))
                    .tooltip_text(if fix { "Fix the Jira login in Settings" } else { "Your tickets" })
                    .on_click(cx.listener(move |this, _, _, cx| if fix { this.fix_jira_in_settings(cx) } else { this.go_to(View::Tickets, cx) }))
                    .into_any_element(),
            );
            out.push(div().flex_shrink_0().px_3().pb_1().child(ui::faint(note)).into_any_element());
        }

        if !blocked.is_empty() {
            out.push(needs_header("needs-blocked-header", "Your PRs blocked", self.blocked_mine().len().to_string()).into_any_element());
        }
        let me = self.me_names();
        let blocked_rest = rest_note(blocked.len(), blocked_under_agents).filter(|_| !blocked.is_empty());
        for pr in blocked.into_iter().take(NEEDS_ROWS) {
            let why = format!("{} · {} #{}", crate::pulls::standing_note(&pr, &me), pr.repo, pr.number);
            out.push(pr_needs_row("needs-blocked", IconName::CircleX, theme::RED, &pr, why, cx));
        }
        if let Some(note) = blocked_rest {
            // The list of what the header counts: your blocked PRs, not all of yours.
            out.push(rest_line("needs-blocked-rest", note).on_click(cx.listener(|this, _, window, cx| this.show_list_of(PrTab::Mine, crate::pulls::PrFilter::Blocked, window, cx))).into_any_element());
        }

        if !mentions.is_empty() {
            out.push(needs_header("needs-mentions-header", "Mentions", mentions.len().to_string()).into_any_element());
        }
        let mentions_rest = rest_note(mentions.len(), 0);
        for (key, why) in mentions.into_iter().take(NEEDS_ROWS) {
            let summary = self.assigned.iter().chain(&self.issues).find(|i| i.key == key).map(|i| i.summary.clone());
            let text = with_key(Some(key.clone()), summary.unwrap_or_default());
            out.push(
                needs_row(SharedString::from(format!("needs-mention-{key}")), IconName::AtSign, theme::BLUE, text, why)
                    .on_click(cx.listener(move |this, _, _, cx| this.open_ticket(key.clone(), cx)))
                    .into_any_element(),
            );
        }
        if let Some(note) = mentions_rest {
            // Mentions have no list of their own to open: the line only says they are there.
            out.push(div().flex_shrink_0().px_3().pb_1().child(ui::faint(note)).into_any_element());
        }

        if !fresh.is_empty() {
            out.push(needs_header("needs-new-header", "New for you", fresh.len().to_string()).into_any_element());
        }
        let fresh_rest = rest_note(fresh.len(), 0);
        for issue in fresh.into_iter().take(NEEDS_ROWS) {
            let why = format!("Assigned to you · {} · {}", issue.status.name, issue.priority.as_deref().unwrap_or("no priority"));
            let key = issue.key.clone();
            out.push(
                needs_row(SharedString::from(format!("needs-new-{key}")), IconName::CircleDot, theme::BLUE, format!("{} {}", issue.key, issue.summary), why)
                    .on_click(cx.listener(move |this, _, _, cx| this.open_ticket(key.clone(), cx)))
                    .into_any_element(),
            );
        }
        if let Some(note) = fresh_rest {
            out.push(rest_line("needs-new-rest", note).on_click(cx.listener(|this, _, _, cx| this.go_to(View::Tickets, cx))).into_any_element());
        }
        out
    }

    /// The unanswered @mentions (one per ticket: its key and why) and the new assignments you
    /// haven't opened that Needs you lists, and Home's greeting counts. Tickets in `agent_keys`
    /// are left out: a ticket whose agent waits for you shows up as that agent.
    pub(crate) fn unread_for_you(&self, agent_keys: &[String]) -> (Vec<(String, String)>, Vec<IssueSummary>) {
        let unread = |prefix: &str| -> Vec<&crate::watch::Entry> { self.activity.entries.iter().filter(|e| !e.read && e.key.starts_with(prefix)).collect() };
        let mut mentions: Vec<(String, String)> = Vec::new();
        for m in &self.mentions {
            let key = format!("mention|{}|{}", m.key, m.comment_id);
            if unread("mention|").iter().any(|e| e.key == key) && !agent_keys.contains(&m.key) && !mentions.iter().any(|(k, _)| *k == m.key) {
                mentions.push((m.key.clone(), format!("{} mentioned you {} · {}", m.author, ago(&m.created), m.summary)));
            }
        }
        let fresh: Vec<IssueSummary> = self
            .assigned
            .iter()
            .filter(|i| unread("assigned|").iter().any(|e| e.ticket.as_deref() == Some(i.key.as_str())))
            .filter(|i| !agent_keys.contains(&i.key) && !mentions.iter().any(|(k, _)| *k == i.key))
            .cloned()
            .collect();
        (mentions, fresh)
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let site = self.config.jira.as_ref().map(|j| j.site.trim_start_matches("https://").trim_end_matches(".atlassian.net").to_string());
        let title = match self.view {
            View::Home => "Home",
            View::Tickets => "Tickets",
            View::Projects => "Projects",
            View::PullRequests => "Pull requests",
            View::Agents => "Agents",
            View::Work => "Work time",
            View::Settings => "Settings",
        };
        let list = self.render_view_list(cx);

        v_flex()
            .w(crate::theme::sidebar_width())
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
            // Looks like a field, opens the launcher: searching never filters what's behind it.
            .child(
                h_flex()
                    .id("search-everything")
                    .flex_shrink_0()
                    .mt_1()
                    .h(px(36.))
                    .px_3()
                    .gap_2()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(c(BORDER))
                    .bg(c(CARD))
                    .cursor_pointer()
                    .text_color(c(TEXT_FAINT))
                    .hover(|el| el.bg(c(theme::HOVER)).text_color(c(TEXT_MUTED)))
                    .on_click(cx.listener(|this, _, window, cx| this.open_palette(window, cx)))
                    .child(Icon::new(IconName::Search).small())
                    .child(div().flex_1().min_w_0().truncate().text_size(px(14.)).child("Search or run…"))
                    .child(ui::kbd("⌘K")),
            )
            .child(v_flex().id("view-list").flex_1().min_h_0().overflow_y_scroll().gap(px(2.)).children(list))
            .when_some(self.render_context_card(cx), |el, card| el.child(card))
            .child(self.render_account(cx))
    }

    /// "Clear search" for a list's "No matches" state.
    pub(crate) fn clear_search_button(&self, id: &'static str, cx: &mut Context<Self>) -> Stateful<Div> {
        ui::outline_button(id, Some(IconName::X), "Clear search").on_click(cx.listener(|this, _, window, cx| {
            if let Some(input) = this.list_search().cloned() {
                this.clear_search(&input, window, cx);
            }
        }))
    }

    /// Like the "Round is live" card: the ticket you work on and how far it got.
    fn render_context_card(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ctx = self.context.as_ref()?;
        let progress = self.work_progress(&ctx.key);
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
                        // Amber: its status is from before Jira stopped answering.
                        .child(ui::dot(if self.jira_trouble.is_some() { theme::AMBER } else { GREEN }, 7.))
                        .child(div().flex_1().text_size(px(14.)).font_medium().child("Working on"))
                        .child(
                            div()
                                .id("clear-context")
                                .text_color(c(TEXT_FAINT))
                                .hover(|el| el.text_color(c(TEXT)))
                                .tooltip_text(format!("Stop working on {} (Jira isn't changed)", ctx.key))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.set_context(None, cx);
                                }))
                                .child(Icon::new(IconName::X).xsmall()),
                        ),
                )
                .child(div().text_size(px(13.)).text_color(c(TEXT_MUTED)).line_clamp(2).child(format!("{} {}", ctx.key, ctx.summary)))
                .child(ui::progress(progress.done(), progress.steps.len(), theme::accent()))
                .child(div().text_size(px(12.)).text_color(c(TEXT_FAINT)).child(match &progress.next {
                    Some(next) => format!("Next up: {}", next.label()),
                    None => "Merged — nice work".to_string(),
                }))
                .into_any_element(),
        )
    }

    /// The footer: who you are and the sync state (what runs now, else how the connection is).
    /// What an action did is a toast, so nothing here goes stale.
    fn render_account(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (name, role) = match (&self.jira, &self.me, self.jira_note()) {
            (Some(_), Some(me), note) => (me.name.clone(), note.unwrap_or_else(|| "Jira connected".to_string())),
            (Some(_), None, Some(note)) => ("Ultira".to_string(), note),
            (Some(_), None, None) => ("Connecting…".to_string(), "Jira".to_string()),
            (None, ..) => ("Ultira".to_string(), "Jira not connected".to_string()),
        };
        let refreshing = self.scanning || self.issues_loading || self.prs_refreshing();
        let status = match &self.message {
            Some(message) => message.to_string(),
            None if refreshing => "Refreshing…".to_string(),
            None => role,
        };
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
                    .child(div().id("account-status").text_size(px(12.)).text_color(c(TEXT_MUTED)).truncate().tooltip_text(status.clone()).child(status)),
            )
            .when(!crate::theme::sidebar_tight(), |el| {
                el.child(ui::ghost_icon("shortcuts", IconName::Keyboard).tooltip_text("Keyboard shortcuts (?)").on_click(cx.listener(|this, _, _, cx| {
                    this.shortcuts_open = true;
                    cx.notify();
                })))
            })
            .child(ui::ghost_icon("refresh", IconName::RefreshCw).tooltip_text("Refresh everything").on_click(cx.listener(|this, _, _, cx| {
                this.rescan(cx);
                if this.jira.is_some() {
                    this.load_issues(cx);
                }
                this.load_prs(cx);
            })))
    }
}

/// How many rows a Needs-you group lists; a line under them says how many more there are.
const NEEDS_ROWS: usize = 3;

/// Under a Needs-you group whose header counts more than its rows: what the rows leave out.
/// `listed` rows are in the group (the first [`NEEDS_ROWS`] shown) and `under_agents` more are
/// counted but shown under their agent: a ticket whose agent waits for you shows up as that
/// agent. "2 more", "1 more is under its agent", "2 more · 1 under its agent".
fn rest_note(listed: usize, under_agents: usize) -> Option<String> {
    let hidden = listed.saturating_sub(NEEDS_ROWS);
    let agent = |n: usize| if n == 1 { "its agent" } else { "their agents" };
    match (hidden, under_agents) {
        (0, 0) => None,
        (0, 1) => Some("1 more is under its agent".to_string()),
        (0, n) => Some(format!("{n} more are under their agents")),
        (m, 0) => Some(format!("{m} more")),
        (m, n) => Some(format!("{m} more · {n} under {}", agent(n))),
    }
}

/// The faint line under a Needs-you group's rows that says what they leave out; a click shows
/// the whole list.
fn rest_line(id: &'static str, note: String) -> Stateful<Div> {
    h_flex().id(id).flex_shrink_0().px_3().pb_1().cursor_pointer().text_size(px(13.)).text_color(c(TEXT_FAINT)).hover(|el| el.text_color(c(TEXT))).tooltip_text("Show them all").child(note)
}

/// Small heading of a Needs-you group, with how many there are in all.
fn needs_header(id: &'static str, title: &'static str, count: String) -> Stateful<Div> {
    h_flex().id(id).flex_shrink_0().px_3().pt_2().pb_1().gap_2().text_size(px(12.)).text_color(c(TEXT_FAINT)).child(div().flex_1().child(title)).child(count)
}

/// A Needs-you row; `why` (the tooltip) says what it waits for.
fn needs_row(id: impl Into<ElementId>, icon: IconName, hex: u32, text: String, why: String) -> Stateful<Div> {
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
        .tooltip_text(format!("{text}\n{why}"))
        .child(Icon::new(icon).xsmall().text_color(c(hex)))
        .child(div().flex_1().truncate().child(text))
}

/// A Needs-you row for a PR, led by its ticket key (else its number); opens its preview.
fn pr_needs_row(id: &str, icon: IconName, hex: u32, pr: &PullRequest, why: String, cx: &mut Context<Hub>) -> AnyElement {
    let key = pr_key(pr);
    let text = if key.is_some() { with_key(key, pr.title.clone()) } else { format!("#{} {}", pr.number, pr.title) };
    let target = pr.identity();
    needs_row(SharedString::from(format!("{id}-{}", pr.identity())), icon, hex, text, why)
        .on_click(cx.listener(move |this, _, window, cx| this.open_pr(&target, Some(window), cx)))
        .into_any_element()
}

/// The ticket a PR is for, by its title or branch.
fn pr_key(pr: &PullRequest) -> Option<String> {
    ultira_git::issue_key(&pr.title).or_else(|| pr.source_branch.as_deref().and_then(ultira_git::issue_key))
}

/// `text` led by the ticket key, unless it names it already.
fn with_key(key: Option<String>, text: String) -> String {
    match key {
        Some(key) if !text.contains(&key) => format!("{key} {text}"),
        _ => text,
    }
}

/// Page header: title + subtitle on the left; callers append actions.
pub(crate) fn page_header(title: impl Into<SharedString>, subtitle: impl Into<SharedString>) -> Div {
    h_flex()
        .flex_shrink_0()
        // Where the controls leave the title too little room (a high zoom), they go under it.
        .flex_wrap()
        .px_8()
        .pt_5()
        .pb_5()
        .gap_3()
        .child(
            v_flex()
                .flex_1()
                .min_w(px(220.))
                .gap_1()
                .child(ui::truncated(title).text_size(px(22.)).font_semibold())
                .child(ui::truncated(subtitle).text_size(px(14.)).text_color(c(TEXT_MUTED))),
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
            self.screenshot.tick(!self.scanning && !self.projects.is_empty() && self.issue_loading.is_none(), window, cx);
        }

        self.record_page();
        self.refocus_on_page_change(window, cx);
        self.settle_composer(window, cx);
        self.open_asked_reply(window, cx);
        self.time_toasts(cx);
        self.sync_pr_page(cx);
        // A PR's page covers the view it opened over, which stays as it was underneath.
        let page = match self.view {
            _ if self.pr_page.open.is_some() => self.render_pr_page(cx),
            View::Home => self.render_home_page(cx),
            View::Tickets if self.ticket_open && self.current_issue().is_some() => self.render_ticket_page(cx),
            View::Tickets if self.ticket_loading_shown() => self.render_ticket_loading(cx),
            View::Tickets => self.render_tickets_page(cx),
            View::Projects if self.project_open && self.selected.is_some() => self.render_project_page(cx),
            View::Projects => self.render_projects_page(cx),
            View::PullRequests => self.render_prs_page(cx),
            View::Agents => self.render_agents_page(cx),
            View::Work => self.render_work_page(cx),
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
            .when_some(self.render_branch_dialog(cx), |el, dialog| el.child(dialog))
            .when_some(self.render_cleanup_ask(cx), |el, ask| el.child(ask))
            .when_some(self.render_wrap_up(cx), |el, sheet| el.child(sheet))
            .when_some(self.render_confirm(cx), |el, confirm| el.child(confirm))
            .when_some(self.render_shortcuts(cx), |el, sheet| el.child(sheet))
            .when_some(self.render_palette(cx), |el, palette| el.child(palette))
            .when_some(self.render_toasts(cx), |el, toasts| el.child(toasts))
            .child(crate::tooltip::listeners())
    }
}

#[cfg(test)]
mod tests {
    use super::rest_note;

    #[test]
    fn a_group_says_where_the_rows_it_counts_but_does_not_list_are() {
        assert_eq!(rest_note(2, 0), None);
        assert_eq!(rest_note(3, 0), None);
        assert_eq!(rest_note(1, 1).as_deref(), Some("1 more is under its agent"));
        assert_eq!(rest_note(0, 2).as_deref(), Some("2 more are under their agents"));
    }

    #[test]
    fn a_group_of_more_than_it_lists_says_how_many_more() {
        assert_eq!(rest_note(4, 0).as_deref(), Some("1 more"));
        assert_eq!(rest_note(5, 0).as_deref(), Some("2 more"));
        assert_eq!(rest_note(4, 1).as_deref(), Some("1 more · 1 under its agent"));
        assert_eq!(rest_note(6, 2).as_deref(), Some("3 more · 2 under their agents"));
    }
}
