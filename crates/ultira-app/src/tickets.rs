//! Tickets view: saved Jira searches, the full ticket (ADF description, comments, transitions),
//! and pinning a ticket as the working context.

use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::Input;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{ActiveTheme, Icon, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use ultira_atlassian::{IssueQuery, IssueSummary, Jira, JiraConfig, Status, StatusCategory};

use crate::adf_view;
use crate::hub::{Hub, View, empty, row, section};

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
            return empty("Connect Jira to see your tickets.", cx)
                .gap_3()
                .child(
                    Button::new("go-settings")
                        .primary()
                        .label("Connect Jira")
                        .on_click(cx.listener(|this, _, _, cx| this.set_view(View::Settings, cx))),
                )
                .into_any_element();
        }
        h_flex().size_full().child(self.render_issue_list(cx)).child(self.render_issue(cx)).into_any_element()
    }

    fn render_issue_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let issues = self.filtered_issues(cx);
        let rows: Vec<_> = issues.iter().map(|issue| self.render_issue_row(issue, cx)).collect();
        let query_text = self.search.read(cx).value().trim().to_uppercase();
        let theme = cx.theme();
        let direct_key = ultira_git::issue_key(&query_text).filter(|k| *k == query_text && !issues.iter().any(|i| &i.key == k));

        v_flex()
            .w(px(420.))
            .h_full()
            .flex_shrink_0()
            .border_r_1()
            .border_color(theme.border)
            .bg(theme.sidebar)
            .child(
                h_flex().p_2().gap_1().border_b_1().border_color(theme.border).children(IssueQuery::ALL.map(|q| {
                    Button::new(SharedString::from(q.label()))
                        .ghost()
                        .xsmall()
                        .label(q.label())
                        .toggled(self.query == q)
                        .on_click(cx.listener(move |this, _, _, cx| this.set_query(q, cx)))
                })),
            )
            .when_some(self.jira_error.clone(), |el, err| {
                el.child(div().p_3().text_xs().text_color(theme.danger).child(err))
            })
            .when_some(direct_key, |el, key| {
                el.child(
                    div().p_2().child(
                        Button::new("load-key")
                            .outline()
                            .small()
                            .w_full()
                            .icon(IconName::Search)
                            .label(format!("Open {key}"))
                            .on_click(cx.listener(move |this, _, _, cx| this.select_issue(key.clone(), cx))),
                    ),
                )
            })
            .when(issues.is_empty() && !self.issues_loading, |el| {
                el.child(div().p_4().text_sm().text_color(theme.muted_foreground).child("No tickets"))
            })
            .child(
                v_flex()
                    .id("issue-list")
                    .flex_1()
                    .overflow_y_scroll()
                    .children(rows),
            )
    }

    fn render_issue_row(&self, issue: &IssueSummary, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let selected = self.selected_issue.as_deref() == Some(issue.key.as_str());
        let pinned = self.context.as_ref().is_some_and(|c| c.key == issue.key);
        let key = issue.key.clone();
        v_flex()
            .id(SharedString::from(format!("issue-{}", issue.key)))
            .w_full()
            .px_3()
            .py_2()
            .gap_1()
            .border_l_2()
            .border_color(if selected { theme.primary } else { theme.transparent })
            .when(selected, |el| el.bg(theme.list_active))
            .hover(|el| el.bg(theme.list_hover))
            .on_click(cx.listener(move |this, _, _, cx| this.select_issue(key.clone(), cx)))
            .child(
                h_flex()
                    .gap_2()
                    .text_xs()
                    .child(type_icon(&issue.issue_type))
                    .child(div().font_semibold().text_color(theme.muted_foreground).child(issue.key.clone()))
                    .when(pinned, |el| el.child(Icon::new(IconName::Crosshair).xsmall().text_color(theme.primary)))
                    .child(div().flex_1())
                    .child(lozenge(&issue.status, cx)),
            )
            .child(div().text_sm().line_clamp(2).child(issue.summary.clone()))
            .child(
                h_flex()
                    .gap_2()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .when_some(issue.priority.clone(), |el, p| el.child(p))
                    .child("·")
                    .child(ago(&issue.updated)),
            )
    }

    fn render_issue(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(issue) = self.issue.as_ref().filter(|i| Some(&i.summary.key) == self.selected_issue.as_ref()) else {
            return empty(if self.issue_loading { "Loading ticket…" } else { "Select a ticket" }, cx).into_any_element();
        };
        let theme = cx.theme().clone();
        let s = &issue.summary;
        let pinned = self.context.as_ref().is_some_and(|c| c.key == s.key);
        let key = s.key.clone();
        let url = issue.url.clone();

        // Local branches for this ticket across all projects.
        let branches: Vec<(usize, String)> = self
            .projects
            .iter()
            .enumerate()
            .flat_map(|(i, p)| {
                p.status
                    .iter()
                    .flat_map(|st| st.branches.iter())
                    .filter(|b| ultira_git::branch_mentions(b, &s.key))
                    .map(move |b| (i, b.clone()))
            })
            .collect();

        let main = v_flex()
            .flex_1()
            .min_w_0()
            .gap_5()
            .child(
                v_flex()
                    .gap_2()
                    .child(
                        h_flex()
                            .gap_2()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .when_some(issue.parent.clone(), |el, (pk, ps)| {
                                el.child(format!("{pk} {ps}")).child("/")
                            })
                            .child(type_icon(&s.issue_type))
                            .child(
                                div()
                                    .id("issue-key")
                                    .font_semibold()
                                    .cursor_pointer()
                                    .hover(|d| d.underline())
                                    .on_click(move |_, _, cx| cx.open_url(&url))
                                    .child(s.key.clone()),
                            ),
                    )
                    .child(div().text_2xl().font_semibold().child(s.summary.clone()))
                    .child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .child(
                                Button::new("pin")
                                    .when(pinned, |b| b.outline())
                                    .when(!pinned, |b| b.primary())
                                    .small()
                                    .icon(IconName::Crosshair)
                                    .label(if pinned { "Clear context" } else { "Work on this" })
                                    .tooltip("Scope projects, branches and pull requests to this ticket")
                                    .on_click(cx.listener({
                                        let summary = s.clone();
                                        move |this, _, _, cx| {
                                            let next = (!pinned).then(|| summary.clone());
                                            this.set_context(next, cx);
                                        }
                                    })),
                            )
                            .children(self.transitions.iter().map(|t| {
                                let (k, id, name) = (key.clone(), t.id.clone(), t.name.clone());
                                Button::new(SharedString::from(format!("tr-{}", t.id)))
                                    .outline()
                                    .small()
                                    .label(t.name.clone())
                                    .tooltip(format!("Move to {}", t.to.name))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.run_transition(k.clone(), id.clone(), name.clone(), cx)
                                    }))
                            })),
                    ),
            )
            .child(
                v_flex()
                    .gap_2()
                    .child(section("Description", IconName::FileText, cx))
                    .child(if issue.description.is_empty() {
                        div().text_sm().text_color(theme.muted_foreground).child("No description")
                    } else {
                        adf_view::render("desc", &issue.description, cx)
                    }),
            )
            .child(
                v_flex()
                    .gap_3()
                    .child(section("Comments", IconName::MessageSquare, cx))
                    .children(issue.comments.iter().enumerate().map(|(i, c)| {
                        h_flex()
                            .items_start()
                            .gap_3()
                            .child(avatar(c.author.as_ref().map(|a| a.name.as_str()).unwrap_or("?"), cx))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_1()
                                    .child(
                                        h_flex()
                                            .gap_2()
                                            .text_xs()
                                            .child(div().font_semibold().child(c.author.as_ref().map(|a| a.name.clone()).unwrap_or_default()))
                                            .child(div().text_color(theme.muted_foreground).child(ago(&c.created))),
                                    )
                                    .child(adf_view::render(&format!("comment-{i}"), &c.body, cx)),
                            )
                    }))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(div().flex_1().child(Input::new(&self.comment).small()))
                            .child(Button::new("send").small().icon(IconName::SendHorizontal).on_click(cx.listener({
                                let key = key.clone();
                                move |this, _, window, cx| this.post_comment(key.clone(), window, cx)
                            }))),
                    ),
            );

        let field = |label: &'static str, value: AnyElement| {
            v_flex()
                .gap_1()
                .child(div().text_xs().text_color(theme.muted_foreground).child(label))
                .child(div().text_sm().child(value))
        };
        let side = v_flex()
            .w(px(240.))
            .flex_shrink_0()
            .gap_4()
            .p_4()
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .child(field("Status", h_flex().child(lozenge(&s.status, cx)).into_any_element()))
            .child(field("Assignee", person(s.assignee.as_ref().map(|u| u.name.as_str()), cx)))
            .child(field("Reporter", person(issue.reporter.as_ref().map(|u| u.name.as_str()), cx)))
            .child(field("Priority", div().child(s.priority.clone().unwrap_or_else(|| "None".into())).into_any_element()))
            .when(!issue.labels.is_empty(), |el| {
                el.child(field(
                    "Labels",
                    h_flex().flex_wrap().gap_1().children(issue.labels.iter().map(|l| Tag::secondary().small().child(l.clone()))).into_any_element(),
                ))
            })
            .child(field("Created", div().child(ago(&issue.created)).into_any_element()))
            .child(field("Updated", div().child(ago(&s.updated)).into_any_element()))
            .child(
                v_flex()
                    .gap_1()
                    .child(div().text_xs().text_color(theme.muted_foreground).child("Local branches"))
                    .when(branches.is_empty(), |el| {
                        el.child(div().text_xs().text_color(theme.muted_foreground).child("None yet — pin the ticket and create one from Projects"))
                    })
                    .children(branches.into_iter().enumerate().map(|(i, (project, branch))| {
                        let name = self.projects[project].name.clone();
                        let b = branch.clone();
                        row(("ticket-branch", i), cx)
                            .h(px(36.))
                            .child(Icon::new(IconName::GitBranch).xsmall())
                            .child(
                                v_flex()
                                    .min_w_0()
                                    .child(div().text_xs().font_medium().truncate().child(name))
                                    .child(div().text_xs().text_color(theme.muted_foreground).truncate().child(branch)),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| this.open_branch(project, b.clone(), cx)))
                    })),
            );

        h_flex()
            .id("issue-detail")
            .flex_1()
            .min_w_0()
            .h_full()
            .items_start()
            .overflow_y_scroll()
            .p_5()
            .gap_5()
            .child(main)
            .child(side)
            .into_any_element()
    }
}

/// Jira-style status lozenge: grey to do, blue in progress, green done.
pub(crate) fn lozenge(status: &Status, cx: &App) -> Div {
    let color: Hsla = match status.category {
        StatusCategory::ToDo => cx.theme().muted_foreground,
        StatusCategory::InProgress => rgb(0x1d7afc).into(),
        StatusCategory::Done => rgb(0x22a06b).into(),
    };
    div()
        .px_1p5()
        .rounded_sm()
        .bg(color.opacity(0.18))
        .text_color(color)
        .text_xs()
        .font_bold()
        .child(status.name.to_uppercase())
}

fn type_icon(issue_type: &str) -> impl IntoElement {
    let (icon, color) = match issue_type.to_lowercase().as_str() {
        "bug" => (IconName::Bug, 0xe2483d),
        "story" => (IconName::Bookmark, 0x22a06b),
        "epic" => (IconName::Zap, 0x8270db),
        t if t.contains("sub") => (IconName::ListTree, 0x1d7afc),
        _ => (IconName::SquareCheck, 0x1d7afc),
    };
    Icon::new(icon).xsmall().text_color(rgb(color))
}

fn avatar(name: &str, cx: &App) -> Div {
    let initials: String = name.split_whitespace().filter_map(|w| w.chars().next()).take(2).collect();
    div()
        .size(px(28.))
        .flex_shrink_0()
        .rounded_full()
        .bg(cx.theme().primary.opacity(0.25))
        .text_color(cx.theme().primary)
        .text_xs()
        .font_bold()
        .flex()
        .items_center()
        .justify_center()
        .child(initials)
}

fn person(name: Option<&str>, cx: &App) -> AnyElement {
    match name {
        Some(name) => h_flex().gap_2().child(avatar(name, cx).size(px(22.))).child(name.to_string()).into_any_element(),
        None => div().text_color(cx.theme().muted_foreground).child("Unassigned").into_any_element(),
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
