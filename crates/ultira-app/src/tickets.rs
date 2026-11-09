//! Tickets view: saved Jira searches, the full ticket (ADF description, comments, transitions),
//! and pinning a ticket as the working context.

use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::Input;
use gpui_kit::component::{Icon, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use ultira_atlassian::{Issue, IssueQuery, IssueSummary, Jira, JiraConfig};

use crate::adf_view;
use crate::hub::{Hub, View};
use crate::theme::{self, DIVIDER, PRIMARY, TEXT_FAINT, TEXT_MUTED, c, tint};
use crate::ui::{self, TooltipText};

impl Hub {
    /// Connects with the saved site/email and the keychain token, if both exist.
    pub(crate) fn connect_saved(&mut self, cx: &mut Context<Self>) {
        let Some(config) = self.config.jira.clone() else { return };
        let Some(token) = ultira_atlassian::load_token(&config) else { return };
        self.connect(&config, &token, cx);
    }

    pub(crate) fn connect(&mut self, config: &JiraConfig, token: &str, cx: &mut Context<Self>) {
        let jira = Arc::new(Jira::new(config, token));
        self.jira = Some(jira.clone());
        self.me = None;
        self.jira_error = None;
        let context_key = self.config.context_issue.clone();
        self.background(
            cx,
            move || {
                let me = jira.myself();
                let context = context_key.and_then(|k| jira.issue(&k).ok()).map(|i| i.summary);
                (me, context)
            },
            |this, (me, context), cx| match me {
                Ok(me) => {
                    this.set_message(format!("Connected to Jira as {}", me.name));
                    this.me = Some(me);
                    if context.is_some() {
                        this.context = context;
                        this.apply_filter(cx);
                    }
                    this.load_issues(cx);
                }
                Err(err) => {
                    this.jira_error = Some(format!("{err:#}").into());
                    this.set_message(format!("Jira: {err:#}"));
                }
            },
        );
    }

    pub(crate) fn load_issues(&mut self, cx: &mut Context<Self>) {
        let Some(jira) = self.jira.clone() else { return };
        let query = self.query;
        self.issues_loading = true;
        self.background(cx, move || jira.search(query.jql(), 50), move |this, result, cx| {
            this.issues_loading = false;
            if this.query != query {
                return;
            }
            match result {
                Ok(issues) => {
                    this.issues = issues;
                    this.jira_error = None;
                    if this.selected_issue.is_none()
                        && let Some(first) = this.issues.first().map(|i| i.key.clone())
                    {
                        this.select_issue(first, cx);
                    }
                }
                Err(err) => this.jira_error = Some(format!("{err:#}").into()),
            }
        });
    }

    pub(crate) fn select_issue(&mut self, key: String, cx: &mut Context<Self>) {
        let Some(jira) = self.jira.clone() else { return };
        self.selected_issue = Some(key.clone());
        self.issue_loading = true;
        self.background(
            cx,
            move || (jira.issue(&key), jira.transitions(&key).unwrap_or_default()),
            |this, (issue, transitions), _| {
                this.issue_loading = false;
                match issue {
                    Ok(issue) if this.selected_issue.as_deref() == Some(issue.summary.key.as_str()) => {
                        // Keep the pinned context fresh (status changes etc.).
                        if this.context.as_ref().is_some_and(|c| c.key == issue.summary.key) {
                            this.context = Some(issue.summary.clone());
                        }
                        this.issue = Some(issue);
                        this.transitions = transitions;
                    }
                    Ok(_) => {}
                    Err(err) => this.set_message(format!("Could not load ticket: {err:#}")),
                }
            },
        );
    }

    fn run_transition(&mut self, key: String, id: String, name: String, cx: &mut Context<Self>) {
        let Some(jira) = self.jira.clone() else { return };
        self.set_message(format!("{key} → {name}…"));
        let k = key.clone();
        self.background(cx, move || jira.transition(&k, &id), move |this, result, cx| {
            match result {
                Ok(()) => this.set_message(format!("{key} moved to {name}")),
                Err(err) => this.set_message(format!("Transition failed: {err:#}")),
            }
            this.select_issue(key, cx);
            this.load_issues(cx);
        });
    }

    fn post_comment(&mut self, key: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(jira) = self.jira.clone() else { return };
        let text = self.comment.read(cx).value().to_string();
        if text.trim().is_empty() {
            return;
        }
        self.comment.update(cx, |input, cx| input.set_value("", window, cx));
        let k = key.clone();
        self.background(cx, move || jira.add_comment(&k, &text), move |this, result, cx| {
            match result {
                Ok(()) => this.set_message(format!("Comment added to {key}")),
                Err(err) => this.set_message(format!("Comment failed: {err:#}")),
            }
            this.select_issue(key, cx);
        });
    }

    fn set_query(&mut self, query: IssueQuery, cx: &mut Context<Self>) {
        self.query = query;
        self.issues.clear();
        self.load_issues(cx);
    }

    fn filtered_issues(&self, cx: &App) -> Vec<&IssueSummary> {
        let q = self.search.read(cx).value().to_lowercase();
        self.issues
            .iter()
            .filter(|i| q.is_empty() || i.key.to_lowercase().contains(&q) || i.summary.to_lowercase().contains(&q))
            .collect()
    }

    pub(crate) fn render_tickets(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.jira.is_none() {
            return ui::card()
                .size_full()
                .child(ui::card_header(IconName::Ticket, "Tickets", div()))
                .child(
                    ui::empty("Connect Jira to see your tickets.").child(
                        Button::new("go-settings")
                            .primary()
                            .label("Connect Jira")
                            .on_click(cx.listener(|this, _, _, cx| this.set_view(View::Settings, cx))),
                    ),
                )
                .into_any_element();
        }
        v_flex()
            .size_full()
            .gap_2()
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .gap_2()
                    .items_stretch()
                    .child(self.render_issue_card(cx))
                    .child(self.render_branches_card(cx)),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .gap_2()
                    .items_stretch()
                    .child(self.render_list_card(cx))
                    .child(self.render_comments_card(cx))
                    .child(self.render_pull_requests_card()),
            )
            .into_any_element()
    }

    fn current_issue(&self) -> Option<&Issue> {
        self.issue.as_ref().filter(|i| Some(&i.summary.key) == self.selected_issue.as_ref())
    }

    fn render_issue_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let card = ui::card().flex_1().h_full();
        let Some(issue) = self.current_issue() else {
            return card.child(ui::empty(if self.issue_loading { "Loading ticket…" } else { "Select a ticket" }));
        };
        let s = &issue.summary;
        let pinned = self.context.as_ref().is_some_and(|c| c.key == s.key);
        let url = issue.url.clone();
        let key = s.key.clone();

        let header = h_flex()
            .flex_shrink_0()
            .px_3()
            .py_3()
            .gap_3()
            .child(ui::status_tile(s.status.category, 56.))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(div().text_size(px(22.)).truncate().child(s.summary.clone()))
                    .child(
                        h_flex()
                            .gap_3()
                            .text_color(c(TEXT_MUTED))
                            .child(
                                div()
                                    .id("open-in-jira")
                                    .cursor_pointer()
                                    .hover(|d| d.text_color(c(PRIMARY)))
                                    .on_click(move |_, _, cx| cx.open_url(&url))
                                    .child(Icon::new(IconName::Link).small()),
                            )
                            .child(
                                div()
                                    .id("pin")
                                    .cursor_pointer()
                                    .text_color(if pinned { c(PRIMARY) } else { c(TEXT_MUTED) })
                                    .hover(|d| d.text_color(c(PRIMARY)))
                                    .on_click(cx.listener({
                                        let summary = s.clone();
                                        move |this, _, _, cx| {
                                            let next = (!pinned).then(|| summary.clone());
                                            this.set_context(next, cx);
                                        }
                                    }))
                                    .child(Icon::new(IconName::Crosshair).small()),
                            )
                            .child(div().text_size(px(13.)).font_bold().child(ui::spaced(&s.key)))
                            .when_some(issue.parent.clone(), |el, (pk, _)| {
                                el.child(ui::faint(format!("in {pk}")))
                            }),
                    ),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .gap_1()
                    .child(ui::tab("current-status", s.status.name.clone(), None, true).text_color(c(theme::status_hex(s.status.category))).bg(tint(theme::status_hex(s.status.category), 0.14)))
                    .children(self.transitions.iter().filter(|t| t.to.name != s.status.name).map(|t| {
                        let (k, id, name) = (key.clone(), t.id.clone(), t.name.clone());
                        ui::tab(SharedString::from(format!("tr-{}", t.id)), t.name.clone(), None, false)
                            .on_click(cx.listener(move |this, _, _, cx| this.run_transition(k.clone(), id.clone(), name.clone(), cx)))
                    })),
            );

        let side_row = |icon: IconName, value: AnyElement| {
            h_flex().gap_2().min_h(px(30.)).text_size(px(14.)).child(Icon::new(icon).small().text_color(c(PRIMARY))).child(value)
        };
        let person = |name: Option<&str>| match name {
            Some(n) => h_flex().gap_2().child(ui::avatar(n, 22.)).child(n.to_string()).into_any_element(),
            None => div().text_color(c(TEXT_MUTED)).child("Unassigned").into_any_element(),
        };
        let sidebar = v_flex()
            .id("issue-sidebar")
            .w(px(230.))
            .flex_shrink_0()
            .h_full()
            .overflow_y_scroll()
            .px_3()
            .gap_1()
            .border_l_1()
            .border_color(c(DIVIDER))
            .child(ui::caption("Sidebar").pb_1())
            .child(side_row(IconName::User, person(s.assignee.as_ref().map(|u| u.name.as_str()))))
            .child(side_row(IconName::Megaphone, person(issue.reporter.as_ref().map(|u| u.name.as_str()))))
            .child(side_row(IconName::Plus, div().child(ago(&issue.created)).into_any_element()))
            .child(side_row(IconName::Pencil, div().child(ago(&s.updated)).into_any_element()))
            .child(side_row(IconName::TriangleAlert, div().child(s.priority.clone().unwrap_or_else(|| "No priority".into())).into_any_element()))
            .when(!issue.labels.is_empty(), |el| {
                el.child(side_row(
                    IconName::Tag,
                    h_flex().flex_wrap().gap_1().children(issue.labels.iter().map(|l| ui::chip(l.clone(), PRIMARY))).into_any_element(),
                ))
            });

        let description = v_flex()
            .id("issue-description")
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .px_3()
            .gap_2()
            .child(ui::caption("Description").flex_shrink_0())
            .child(
                div().flex_shrink_0().child(if issue.description.is_empty() {
                    ui::faint("No description")
                } else {
                    adf_view::render("desc", &issue.description, cx)
                }),
            );

        card.child(header).child(h_flex().flex_1().min_h_0().items_start().pb_3().child(description).child(sidebar))
    }

    /// Ultira's "Branches & Commits" → Local: every project, those with a branch for the ticket first,
    /// with the folder button switching the project onto the ticket's branch.
    fn render_branches_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let issue = self.current_issue().map(|i| i.summary.clone());
        let mut order: Vec<usize> = self.visible.clone();
        if let Some(issue) = &issue {
            order.sort_by_key(|&i| !self.projects[i].has_branch_for(&issue.key));
        }
        let rows: Vec<AnyElement> = order.iter().map(|&i| self.render_branch_row(i, issue.as_ref(), cx).into_any_element()).collect();
        ui::card()
            .flex_1()
            .h_full()
            .child(ui::card_header(
                IconName::Layers,
                "Branches & Commits",
                h_flex()
                    .gap_1()
                    .child(ui::tab("server", "Server", None, false).text_color(c(TEXT_FAINT)).tooltip_text("Bitbucket / GitHub — coming next"))
                    .child(ui::tab("local", "Local", None, true)),
            ))
            .child(v_flex().id("branch-rows").flex_1().min_h_0().overflow_y_scroll().p_2().gap_1().children(rows))
    }

    fn render_branch_row(&self, index: usize, issue: Option<&IssueSummary>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let project = &self.projects[index];
        let ticket_branch = issue.and_then(|i| {
            project.status.as_ref()?.branches.iter().find(|b| ultira_git::branch_mentions(b, &i.key)).cloned()
        });
        let target = issue.map(|i| ticket_branch.clone().unwrap_or_else(|| crate::projects::branch_name(&i.key, &i.summary)));
        let dirty = project.dirty_files() > 0;
        let tooltip = match (&ticket_branch, &target) {
            (Some(b), _) => format!("Open {b}"),
            (None, Some(t)) if dirty => format!("Create {t} in a new worktree (keeps your changes)"),
            (None, Some(t)) => format!("Create {t} and open"),
            (None, None) => "Open project".into(),
        };
        let branch_label = match (&ticket_branch, issue) {
            (Some(_), Some(i)) => div().text_color(c(PRIMARY)).child(ui::spaced(&i.key)),
            _ => h_flex()
                .gap_1()
                .text_color(c(TEXT_FAINT))
                .child(Icon::new(IconName::GitBranch).xsmall())
                .child(ui::spaced(&project.branch().unwrap_or("detached").to_uppercase())),
        };
        ui::item(("branch-row", index))
            .h(px(52.))
            .pl_3()
            .pr_1()
            .gap_3()
            .when(ticket_branch.is_some(), |el| el.bg(tint(PRIMARY, 0.1)))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_size(px(16.)).font_semibold().truncate().child(project.name.clone()))
                    .child(ui::faint(crate::projects::short_home(&project.path)).truncate()),
            )
            .when(dirty, |el| el.child(ui::chip(format!("{}", project.dirty_files()), theme::WARNING)))
            .child(div().text_size(px(11.)).font_bold().child(branch_label))
            .child(
                ui::icon_button(("open-project", index), IconName::FolderOpen, PRIMARY)
                    .tooltip_text(tooltip)
                    .on_click(cx.listener(move |this, _, _, cx| match &target {
                        Some(branch) => this.open_branch(index, branch.clone(), cx),
                        None => {
                            let project = &this.projects[index];
                            if let Some((ide, _)) = project.preferred.clone() {
                                this.open_in(&ide, project.path.clone(), cx);
                            }
                        }
                    })),
            )
    }

    fn render_list_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let issues = self.filtered_issues(cx);
        let rows: Vec<_> = issues.iter().map(|issue| self.render_issue_row(issue, cx)).collect();
        let query_text = self.search.read(cx).value().trim().to_uppercase();
        let direct_key = ultira_git::issue_key(&query_text).filter(|k| *k == query_text && !issues.iter().any(|i| &i.key == k));
        let count = issues.len();
        let query_icon = |q: IssueQuery| match q {
            IssueQuery::Assigned => IconName::UserCheck,
            IssueQuery::Recent => IconName::Clock,
            IssueQuery::Reported => IconName::Megaphone,
            IssueQuery::Watching => IconName::Eye,
        };

        ui::card()
            .flex_1()
            .h_full()
            .child(ui::card_header(
                query_icon(self.query),
                self.query.label(),
                div().text_color(c(TEXT_MUTED)).child(count.to_string()),
            ))
            .when_some(self.jira_error.clone(), |el, err| el.child(div().p_3().text_size(px(13.)).text_color(c(theme::ERROR)).child(err)))
            .when_some(direct_key, |el, key| {
                el.child(
                    div().p_2().child(
                        ui::text_button("load-key", &format!("Open {key}"), PRIMARY)
                            .on_click(cx.listener(move |this, _, _, cx| this.select_issue(key.clone(), cx))),
                    ),
                )
            })
            .child(
                v_flex()
                    .id("issue-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_2()
                    .gap_1()
                    .when(count == 0 && !self.issues_loading, |el| el.child(ui::empty("No tickets")))
                    .children(rows),
            )
            .child(
                ui::bottom_bar()
                    .children(IssueQuery::ALL.map(|q| {
                        ui::tab(SharedString::from(q.label()), q.label(), Some(query_icon(q)), self.query == q)
                            .flex_1()
                            .on_click(cx.listener(move |this, _, _, cx| this.set_query(q, cx)))
                    }))
                    .child(
                        ui::icon_button("refresh-issues", IconName::RefreshCw, theme::TEXT)
                            .tooltip_text("Refresh")
                            .on_click(cx.listener(|this, _, _, cx| this.load_issues(cx))),
                    ),
            )
    }

    fn render_issue_row(&self, issue: &IssueSummary, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let selected = self.selected_issue.as_deref() == Some(issue.key.as_str());
        let pinned = self.context.as_ref().is_some_and(|c| c.key == issue.key);
        let hex = theme::status_hex(issue.status.category);
        let key = issue.key.clone();
        ui::item(SharedString::from(format!("issue-{}", issue.key)))
            .h(px(56.))
            .pr_3()
            .gap_3()
            .overflow_hidden()
            .when(selected, |el| el.bg(tint(hex, 0.16)).text_color(c(hex)))
            .on_click(cx.listener(move |this, _, _, cx| this.select_issue(key.clone(), cx)))
            .child(ui::status_tile(issue.status.category, 56.))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_size(px(15.)).font_semibold().truncate().child(issue.summary.clone()))
                    .child(
                        h_flex()
                            .gap_2()
                            .text_size(px(12.))
                            .font_bold()
                            .when(!selected, |el| el.text_color(c(TEXT_MUTED)))
                            .child(ui::spaced(&issue.key))
                            .when(pinned, |el| el.child(Icon::new(IconName::Crosshair).xsmall().text_color(c(PRIMARY)))),
                    ),
            )
            .child(
                v_flex()
                    .flex_shrink_0()
                    .items_end()
                    .gap_1()
                    .child(ui::chip(issue.status.name.to_uppercase(), hex))
                    .child(
                        div()
                            .text_size(px(12.))
                            .when(!selected, |el| el.text_color(c(TEXT_MUTED)))
                            .child(ago(&issue.updated)),
                    ),
            )
    }

    fn render_comments_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let issue = self.current_issue();
        let key = issue.map(|i| i.summary.key.clone());
        ui::card()
            .w(px(340.))
            .flex_shrink_0()
            .h_full()
            .child(ui::card_header(
                IconName::MessageSquare,
                "Comments",
                div().text_color(c(TEXT_MUTED)).child(issue.map(|i| i.comments.len().to_string()).unwrap_or_default()),
            ))
            .child(
                v_flex()
                    .id("comments")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_2()
                    .gap_2()
                    .when(issue.is_some_and(|i| i.comments.is_empty()), |el| el.child(ui::empty("No comments yet")))
                    .children(issue.into_iter().flat_map(|i| i.comments.iter()).enumerate().map(|(n, comment)| {
                        let author = comment.author.as_ref().map(|a| a.name.clone()).unwrap_or_default();
                        ui::surface_item()
                            .flex_shrink_0()
                            .p_3()
                            .child(adf_view::render(&format!("comment-{n}"), &comment.body, cx))
                            .child(
                                h_flex()
                                    .pt_2()
                                    .mt_2()
                                    .gap_2()
                                    .border_t_1()
                                    .border_color(c(DIVIDER))
                                    .text_size(px(13.))
                                    .text_color(c(TEXT_MUTED))
                                    .child(ui::avatar(&author, 20.))
                                    .child(div().flex_1().truncate().child(author))
                                    .child(ago(&comment.created)),
                            )
                    })),
            )
            .child(
                ui::bottom_bar()
                    .px_2()
                    .child(div().flex_1().child(Input::new(&self.comment).appearance(false)))
                    .when_some(key, |el, key| {
                        el.child(
                            ui::icon_button("send-comment", IconName::SendHorizontal, theme::TEXT_MUTED)
                                .tooltip_text("Send comment")
                                .on_click(cx.listener(move |this, _, window, cx| this.post_comment(key.clone(), window, cx))),
                        )
                    }),
            )
    }

    fn render_pull_requests_card(&self) -> impl IntoElement {
        ui::card()
            .flex_1()
            .h_full()
            .child(ui::card_header(
                IconName::GitPullRequest,
                "Pull Requests",
                h_flex().gap_1().child(ui::chip("0", theme::ERROR)).child(ui::chip("0", theme::ERROR)).child(ui::chip("0", theme::ERROR)),
            ))
            .child(ui::empty("Bitbucket and GitHub pull requests for this ticket come next."))
    }
}

/// "5m ago", "3h ago", "2d ago", or the date for anything older than a week.
pub(crate) fn ago(iso: &str) -> String {
    let Ok(time) = chrono::DateTime::parse_from_str(iso, "%Y-%m-%dT%H:%M:%S%.f%z") else {
        return iso.to_string();
    };
    let secs = (chrono::Utc::now() - time.with_timezone(&chrono::Utc)).num_seconds().max(0);
    match secs {
        0..60 => "just now".into(),
        60..3600 => format!("{}m ago", secs / 60),
        3600..86400 => format!("{}h ago", secs / 3600),
        86400..604800 => format!("{}d ago", secs / 86400),
        _ => time.format("%d %b %Y").to_string(),
    }
}
