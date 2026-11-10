//! Tickets view: Jira searches as channels in the sidebar, the ticket as a channel page
//! (description and comments as messages), transitions, and pinning a ticket as the working context.

use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::Input;
use gpui_kit::component::{Icon, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use ultira_adf::Block;
use ultira_atlassian::{Issue, IssueQuery, IssueSummary, Jira, JiraConfig};
use ultira_forge::dev_status;

use crate::adf_view;
use crate::hub::{Hub, View};
use crate::theme::{self, BORDER, GREEN, HOVER, RED, SURFACE, TEXT, TEXT_FAINT, TEXT_MUTED, c};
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
            |this, (issue, transitions), cx| {
                this.issue_loading = false;
                match issue {
                    Ok(issue) if this.selected_issue.as_deref() == Some(issue.summary.key.as_str()) => {
                        // Keep the pinned context fresh (status changes etc.).
                        if this.context.as_ref().is_some_and(|c| c.key == issue.summary.key) {
                            this.context = Some(issue.summary.clone());
                        }
                        this.issue = Some(issue);
                        this.transitions = transitions;
                        if this.pr_tab == crate::pulls::PrTab::Ticket {
                            this.load_prs(cx);
                        }
                        this.load_dev(cx);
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

    pub(crate) fn post_comment(&mut self, key: String, window: &mut Window, cx: &mut Context<Self>) {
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

    /// Branches and commits Jira's development panel links to the ticket (the Server tab).
    pub(crate) fn load_dev(&mut self, cx: &mut Context<Self>) {
        if crate::pulls::demo_mode() {
            return;
        }
        let (Some(jira), Some(issue)) = (self.jira.clone(), self.current_issue()) else { return };
        let (id, key) = (issue.id.clone(), issue.summary.key.clone());
        self.dev_loading = true;
        self.background(
            cx,
            move || {
                let mut branches = Vec::new();
                let mut commits = Vec::new();
                for app in dev_status::APPLICATION_TYPES {
                    if let Ok(v) = jira.get_json(&dev_status::path_for(&id, app, "branch")) {
                        branches.extend(dev_status::parse_branches(&v));
                    }
                    if let Ok(v) = jira.get_json(&dev_status::path_for(&id, app, "repository")) {
                        commits.extend(dev_status::parse_commits(&v));
                    }
                }
                branches.dedup_by(|a, b| a.url == b.url);
                commits.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
                commits.dedup_by(|a, b| a.id == b.id);
                (branches, commits)
            },
            move |this, (branches, commits), _| {
                if this.selected_issue.as_deref() == Some(key.as_str()) {
                    this.remote_branches = branches;
                    this.commits = commits;
                    this.dev_loading = false;
                }
            },
        );
    }

    pub(crate) fn current_issue(&self) -> Option<&Issue> {
        self.issue.as_ref().filter(|i| Some(&i.summary.key) == self.selected_issue.as_ref())
    }

    pub(crate) fn render_tickets_sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.jira.is_none() {
            return v_flex()
                .child(ui::header().child(div().font_semibold().child("Tickets")))
                .child(div().p_4().child(ui::muted("Connect Jira in Settings to list your tickets here.")))
                .into_any_element();
        }
        let issues = self.filtered_issues(cx);
        let rows: Vec<AnyElement> = issues.iter().map(|i| self.render_issue_row(i, cx).into_any_element()).collect();
        let query_text = self.search.read(cx).value().trim().to_uppercase();
        let direct_key = ultira_git::issue_key(&query_text).filter(|k| *k == query_text && !issues.iter().any(|i| &i.key == k));
        let count = issues.len();

        v_flex()
            .size_full()
            .child(ui::header().child(div().flex_1().font_semibold().child("Tickets")).when(self.issues_loading, |el| {
                el.child(ui::faint("loading…"))
            }))
            .child(
                v_flex()
                    .id("ticket-sidebar")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_2()
                    .pb_2()
                    .child(ui::category("Views"))
                    .children(IssueQuery::ALL.map(|q| {
                        let active = self.query == q;
                        ui::channel(SharedString::from(q.label()), active)
                            .child(Icon::new(query_icon(q)).small())
                            .child(div().flex_1().child(q.label()))
                            .when(active, |el| el.child(ui::faint(count.to_string())))
                            .on_click(cx.listener(move |this, _, _, cx| this.set_query(q, cx)))
                    }))
                    .child(ui::category(format!("{} — {count}", self.query.label())))
                    .when_some(self.jira_error.clone(), |el, err| {
                        el.child(div().px_2().py_1().text_size(px(13.)).text_color(c(RED)).child(err))
                    })
                    .when_some(direct_key, |el, key| {
                        el.child(
                            ui::channel("load-key", false)
                                .child(Icon::new(IconName::Search).small())
                                .child(format!("Open {key}"))
                                .on_click(cx.listener(move |this, _, _, cx| this.select_issue(key.clone(), cx))),
                        )
                    })
                    .children(rows),
            )
            .into_any_element()
    }

    fn render_issue_row(&self, issue: &IssueSummary, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let selected = self.selected_issue.as_deref() == Some(issue.key.as_str());
        let pinned = self.context.as_ref().is_some_and(|c| c.key == issue.key);
        let key = issue.key.clone();
        ui::channel(SharedString::from(format!("issue-{}", issue.key)), selected)
            .min_h(px(48.))
            .py_1()
            .on_click(cx.listener(move |this, _, _, cx| this.select_issue(key.clone(), cx)))
            .child(ui::avatar_status_icon(type_icon(&issue.issue_type), type_hex(&issue.issue_type), theme::status_hex(issue.status.category)))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_size(px(14.)).font_medium().truncate().child(issue.summary.clone()))
                    .child(
                        h_flex()
                            .gap_1()
                            .text_size(px(12.))
                            .text_color(c(TEXT_FAINT))
                            .child(issue.key.clone())
                            .child("·")
                            .child(div().truncate().child(issue.status.name.clone())),
                    ),
            )
            .when(pinned, |el| el.child(ui::dot(GREEN, 8.)))
    }

    pub(crate) fn render_ticket_main(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.jira.is_none() {
            return ui::empty(IconName::Ticket, "No Jira yet", "Connect your Jira Cloud site to see tickets, comment and move them across the board.")
                .child(
                    Button::new("go-settings")
                        .primary()
                        .label("Connect Jira")
                        .on_click(cx.listener(|this, _, _, cx| this.set_view(View::Settings, cx))),
                )
                .into_any_element();
        }
        let Some(issue) = self.current_issue() else {
            let (title, text) = if self.issue_loading { ("Loading…", "") } else { ("Pick a ticket", "Choose a ticket on the left to read it here.") };
            return ui::empty(IconName::Ticket, title, text).into_any_element();
        };
        let s = &issue.summary;
        let pinned = self.context.as_ref().is_some_and(|c| c.key == s.key);
        let url = issue.url.clone();
        let key = s.key.clone();

        let header = ui::header()
            .child(Icon::new(type_icon(&s.issue_type)).small().text_color(c(type_hex(&s.issue_type))))
            .child(div().text_size(px(14.)).text_color(c(TEXT_FAINT)).flex_shrink_0().child(s.key.clone()))
            .child(div().font_semibold().truncate().child(s.summary.clone()))
            .child(div().flex_1())
            .child(
                Button::new("pin")
                    .small()
                    .when(pinned, |b| b.outline())
                    .when(!pinned, |b| b.primary())
                    .icon(IconName::Crosshair)
                    .label(if pinned { "Working on it" } else { "Work on this" })
                    .tooltip("Scope projects, branches and pull requests to this ticket")
                    .on_click(cx.listener({
                        let summary = s.clone();
                        move |this, _, _, cx| {
                            let next = (!pinned).then(|| summary.clone());
                            this.set_context(next, cx);
                        }
                    })),
            )
            .child(ui::icon_button("open-in-jira", IconName::ExternalLink).tooltip_text("Open in Jira").on_click(move |_, _, cx| cx.open_url(&url)))
            .child(
                ui::icon_button("toggle-details", IconName::PanelRight)
                    .when(self.show_details, |el| el.text_color(c(TEXT)))
                    .tooltip_text("Show details")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_details = !this.show_details;
                        cx.notify();
                    })),
            );

        let status_hex = theme::status_hex(s.status.category);
        let intro = v_flex()
            .flex_shrink_0()
            .px_4()
            .pt_6()
            .pb_4()
            .gap_2()
            .child(ui::icon_avatar(type_icon(&s.issue_type), type_hex(&s.issue_type), 64.))
            .child(div().text_size(px(28.)).font_bold().child(s.summary.clone()))
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .text_size(px(14.))
                    .text_color(c(TEXT_MUTED))
                    .child(ui::pill(s.status.name.clone(), status_hex))
                    .children(self.transitions.iter().filter(|t| t.to.name != s.status.name).map(|t| {
                        let (k, id, name) = (key.clone(), t.id.clone(), t.name.clone());
                        div()
                            .id(SharedString::from(format!("tr-{}", t.id)))
                            .h(px(20.))
                            .px(px(8.))
                            .rounded_full()
                            .border_1()
                            .border_color(c(BORDER))
                            .flex()
                            .items_center()
                            .text_size(px(12.))
                            .font_semibold()
                            .text_color(c(TEXT_MUTED))
                            .cursor_pointer()
                            .hover(|el| el.bg(c(HOVER)).text_color(c(TEXT)))
                            .tooltip_text(format!("Move to {}", t.to.name))
                            .on_click(cx.listener(move |this, _, _, cx| this.run_transition(k.clone(), id.clone(), name.clone(), cx)))
                            .child(format!("→ {}", t.name))
                    }))
                    .child(div().flex_1())
                    .when_some(issue.parent.clone(), |el, (pk, ps)| el.child(ui::faint(format!("in {pk} {ps}")).truncate().max_w(px(300.)))),
            );

        let reporter = issue.reporter.as_ref().map(|u| u.name.as_str()).unwrap_or("Someone");
        let mut messages = vec![message("desc", reporter, &issue.created, "created this ticket", &issue.description, cx)];
        if issue.description.is_empty() {
            messages.pop();
            messages.push(message("desc", reporter, &issue.created, "created this ticket without a description", &[], cx));
        }
        for (i, comment) in issue.comments.iter().enumerate() {
            let author = comment.author.as_ref().map(|a| a.name.as_str()).unwrap_or("Someone");
            messages.push(message(&format!("comment-{i}"), author, &comment.created, "", &comment.body, cx));
        }

        let composer = div().flex_shrink_0().px_4().pb_5().pt_1().child(
            h_flex()
                .h(px(48.))
                .px_3()
                .gap_2()
                .rounded(px(8.))
                .bg(c(SURFACE))
                .child(Icon::new(IconName::MessageSquare).small().text_color(c(TEXT_FAINT)))
                .child(div().flex_1().child(Input::new(&self.comment).appearance(false)))
                .child(ui::icon_button("send-comment", IconName::SendHorizontal).tooltip_text("Send (Enter)").on_click(cx.listener({
                    let key = key.clone();
                    move |this, _, window, cx| this.post_comment(key.clone(), window, cx)
                }))),
        );

        v_flex()
            .size_full()
            .child(header)
            .child(
                ui::main_column("ticket-page")
                    .child(intro)
                    .child(div().flex_shrink_0().mx_4().mb_2().h(px(1.)).bg(c(BORDER)))
                    .children(messages)
                    .child(div().flex_shrink_0().h(px(12.))),
            )
            .child(composer)
            .into_any_element()
    }
}

/// A Discord chat message: avatar, name + timestamp, then the ADF body.
fn message(id: &str, author: &str, time: &str, action: &str, body: &[Block], cx: &App) -> AnyElement {
    h_flex()
        .id(SharedString::from(format!("msg-{id}")))
        .flex_shrink_0()
        .items_start()
        .px_4()
        .py_2()
        .gap_4()
        .hover(|el| el.bg(c(0x232328)))
        .child(ui::avatar(author, 40.))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(
                    h_flex()
                        .gap_2()
                        .child(div().text_size(px(15.)).font_semibold().child(author.to_string()))
                        .when(!action.is_empty(), |el| el.child(div().text_size(px(14.)).text_color(c(TEXT_MUTED)).child(action.to_string())))
                        .child(ui::faint(ago(time))),
                )
                .when(!body.is_empty(), |el| el.child(div().text_color(c(0xdbdee1)).child(adf_view::render(id, body, cx)))),
        )
        .into_any_element()
}

fn query_icon(q: IssueQuery) -> IconName {
    match q {
        IssueQuery::Assigned => IconName::UserCheck,
        IssueQuery::Recent => IconName::Clock,
        IssueQuery::Reported => IconName::Megaphone,
        IssueQuery::Watching => IconName::Eye,
    }
}

pub(crate) fn type_icon(issue_type: &str) -> IconName {
    match issue_type.to_lowercase().as_str() {
        "bug" => IconName::Bug,
        "story" => IconName::Bookmark,
        "epic" => IconName::Zap,
        t if t.contains("sub") => IconName::ListTree,
        _ => IconName::SquareCheck,
    }
}

pub(crate) fn type_hex(issue_type: &str) -> u32 {
    match issue_type.to_lowercase().as_str() {
        "bug" => RED,
        "story" => GREEN,
        "epic" => 0x9b7cff,
        _ => theme::BLURPLE,
    }
}

/// "5m ago", "3h ago", "2d ago", or the date for anything older than a week.
pub(crate) fn ago(iso: &str) -> String {
    let parsed = chrono::DateTime::parse_from_rfc3339(iso).or_else(|_| chrono::DateTime::parse_from_str(iso, "%Y-%m-%dT%H:%M:%S%.f%z"));
    let Ok(time) = parsed else { return iso.to_string() };
    let secs = (chrono::Utc::now() - time.with_timezone(&chrono::Utc)).num_seconds().max(0);
    match secs {
        0..60 => "just now".into(),
        60..3600 => format!("{}m ago", secs / 60),
        3600..86400 => format!("{}h ago", secs / 3600),
        86400..604800 => format!("{}d ago", secs / 86400),
        _ => time.format("%d %b %Y").to_string(),
    }
}
