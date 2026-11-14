//! Tickets: a list page (stats + ticket table) and a ticket page (description, activity and the
//! details column), transitions, comments, and pinning a ticket as the working context.

use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::component::input::Input;
use gpui_kit::component::{Icon, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use crate::theme::px;
use ultira_adf::Block;
use ultira_atlassian::{Issue, IssueQuery, IssueSummary, Jira, JiraConfig};
use ultira_forge::dev_status;

use crate::adf_view;
use crate::hub::{Hub, TicketSort, View};
use crate::shell::{page_body, page_header};
use crate::toast::{ToastAction, ToastKind};
use crate::theme::{self, AMBER, BLUE, BORDER, GREEN, RED, SURFACE, TEXT_FAINT, TEXT_MUTED, c};
use crate::ui::{self, TooltipText};

impl Hub {
    /// Connects with the saved site/email and the keychain token, if both exist.
    pub(crate) fn connect_saved(&mut self, cx: &mut Context<Self>) {
        let Some(config) = self.config.jira.clone() else { return };
        let Some(token) = ultira_atlassian::load_token(&config) else { return };
        self.connect(&config, &token, false, cx);
    }

    /// `announce`: a toast says who it connected as (after Save & connect, not on every start).
    pub(crate) fn connect(&mut self, config: &JiraConfig, token: &str, announce: bool, cx: &mut Context<Self>) {
        let jira = Arc::new(Jira::new(config, token));
        jira.set_dormant_days(self.config.dormant_days);
        self.jira = Some(jira);
        self.me = None;
        self.mentions_known = false;
        self.jira_trouble = None;
        self.identify(announce, cx);
    }

    /// Asks Jira who you are (again, when it didn't answer at the start), then loads the tickets.
    pub(crate) fn identify(&mut self, announce: bool, cx: &mut Context<Self>) {
        let Some(jira) = self.jira.clone() else { return };
        let context_key = self.config.context_issue.clone();
        let site = self.config.jira.as_ref().map(|j| j.site.trim_start_matches("https://").to_string()).unwrap_or_default();
        self.background(
            cx,
            move || {
                let me = jira.myself();
                let context = context_key.and_then(|k| jira.issue(&k).ok());
                (me, context)
            },
            move |this, (me, context), cx| match me {
                Ok(me) => {
                    if announce {
                        this.toast(ToastKind::Done, format!("Connected to {site} as {}", me.name), None);
                    }
                    this.me = Some(me);
                    this.fetch_avatars(cx);
                    this.load_jira_projects(cx);
                    if let Some(issue) = context {
                        let key = issue.summary.key.clone();
                        this.issue_ids.insert(key.clone(), issue.id);
                        this.context = Some(issue.summary);
                        this.load_ticket_prs(key, cx);
                        this.apply_filter(cx);
                    }
                    this.load_issues(cx);
                }
                // Home, the sidebar, Tickets and Settings show it for as long as it lasts.
                Err(err) => this.jira_failed(&err),
            },
        );
    }

    pub(crate) fn load_issues(&mut self, cx: &mut Context<Self>) {
        let Some(jira) = self.jira.clone() else { return };
        let query = self.query;
        self.issues_loading = true;
        self.background(
            cx,
            move || {
                let result = jira.search(query.jql(), 50);
                // After a failure the rest would only fail too: with a rejected token, each one
                // more failed login towards Atlassian's captcha.
                let answered = result.is_ok();
                let assigned = (answered && query != IssueQuery::Assigned).then(|| jira.search(IssueQuery::Assigned.jql(), 50));
                (result, assigned, if answered { jira.hidden_spaces() } else { Vec::new() })
            },
            move |this, (result, assigned, hidden), cx| {
                this.issues_loading = false;
                // A failure keeps the lists as they were, so they show the last answer, marked stale.
                match result.as_ref().err().or(assigned.as_ref().and_then(|a| a.as_ref().err())) {
                    Some(err) => this.jira_failed(err),
                    None => {
                        this.jira_answered();
                        this.hidden_spaces = hidden;
                        // Jira didn't answer when it connected (a refresh found it back): who you
                        // are is still missing, and the footer and Settings still say "Connecting…".
                        if this.me.is_none() {
                            this.identify(false, cx);
                        }
                    }
                }
                match (&result, assigned) {
                    (_, Some(Ok(assigned))) => {
                        this.ticket_lists.insert(IssueQuery::Assigned, (std::time::Instant::now(), assigned.clone()));
                        this.assigned = assigned;
                    }
                    (Ok(issues), None) => this.assigned = issues.clone(),
                    _ => {}
                }
                if let Ok(issues) = &result {
                    this.ticket_lists.insert(query, (std::time::Instant::now(), issues.clone()));
                }
                if this.query != query {
                    return;
                }
                if let Ok(issues) = result {
                    this.issues = issues;
                    this.fetch_avatars(cx);
                    if this.selected_issue.is_none()
                        && let Some(first) = this.issues.first().map(|i| i.key.clone())
                    {
                        this.select_issue(first, cx);
                    }
                }
            },
        );
    }

    /// Settings → Jira: hide spaces without ticket activity for `days` (0: only archived ones).
    pub(crate) fn set_dormant_days(&mut self, days: u32, cx: &mut Context<Self>) {
        self.config.dormant_days = days;
        self.save_config();
        if let Some(jira) = &self.jira {
            jira.set_dormant_days(days);
        }
        self.load_issues(cx);
        cx.notify();
    }

    pub(crate) fn select_issue(&mut self, key: String, cx: &mut Context<Self>) {
        let Some(jira) = self.jira.clone() else { return };
        // The Server tab lists what Jira links to the open ticket: never the previous one's. The
        // list cursor (j/k) moves `selected_issue` without loading, so compare the loaded ticket.
        if self.current_issue().is_none_or(|i| i.summary.key != key) {
            self.remote_branches.clear();
            self.commits.clear();
        }
        self.selected_issue = Some(key.clone());
        self.issue_loading = Some(key.clone());
        let wanted = key.clone();
        self.background(
            cx,
            move || (jira.issue(&key), jira.transitions(&key).unwrap_or_default()),
            move |this, (issue, transitions), cx| {
                if this.issue_loading.as_deref() == Some(wanted.as_str()) {
                    this.issue_loading = None;
                }
                match issue {
                    Ok(issue) if this.selected_issue.as_deref() == Some(issue.summary.key.as_str()) => {
                        // Keep the pinned context fresh (status changes etc.).
                        if this.context.as_ref().is_some_and(|c| c.key == issue.summary.key) {
                            this.context = Some(issue.summary.clone());
                        }
                        let key = issue.summary.key.clone();
                        this.issue_ids.insert(key.clone(), issue.id.clone());
                        this.issue = Some(issue);
                        this.transitions = transitions;
                        this.fetch_avatars(cx);
                        this.load_ticket_prs(key, cx);
                        this.load_dev(cx);
                    }
                    Ok(_) => {}
                    Err(err) if this.selected_issue.as_deref() == Some(wanted.as_str()) => {
                        this.toast(ToastKind::Failed, format!("Couldn't load {wanted}: {err:#}"), None)
                    }
                    Err(_) => {}
                }
            },
        );
    }

    /// Moves ticket `key` by transition `id` to the status `name`.
    pub(crate) fn run_transition(&mut self, key: String, id: String, name: String, cx: &mut Context<Self>) {
        let Some(jira) = self.jira.clone() else { return };
        let busy = format!("{key} → {name}…");
        self.set_message(busy.clone());
        // Wherever it is moved from (its page, a PR's ticket chip), the newest status Ultira has.
        let previous = self.loaded_tickets().filter(|i| i.key == key).last().map(|i| i.status.name.clone());
        let k = key.clone();
        // Undo is the workflow's way back to the status it had, when there is one.
        let work = move || {
            jira.transition(&k, &id)?;
            let back = previous.and_then(|previous| jira.transitions(&k).ok()?.into_iter().find(|t| t.to.name == previous));
            anyhow::Ok(back)
        };
        self.background(cx, work, move |this, result, cx| {
            this.settle_message(&busy);
            let moved = result.is_ok();
            match result {
                Ok(back) => {
                    let undo = back.map(|back| {
                        let key = key.clone();
                        ToastAction::new("Undo", move |this, cx| this.run_transition(key.clone(), back.id.clone(), back.to.name.clone(), cx))
                    });
                    this.toast(ToastKind::Done, format!("{key} moved to {name}"), undo);
                }
                Err(err) => this.toast(ToastKind::Failed, format!("Couldn't move {key} to {name}: {err:#}"), None),
            }
            this.ticket_moved(&key, moved.then_some(name.as_str()), cx);
            // Undo runs from wherever you are now: re-read the ticket, never open it again.
            if this.selected_issue.as_deref() == Some(key.as_str()) {
                this.select_issue(key, cx);
            }
            this.load_issues(cx);
        });
    }

    pub(crate) fn post_comment(&mut self, key: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(jira) = self.jira.clone() else { return };
        let (text, mentions) = self.comment_content(cx);
        if text.trim().is_empty() {
            return;
        }
        // Who gets notified, as the toast says it.
        let mut named: Vec<&str> = Vec::new();
        for name in mentions.iter().filter_map(|m| text.get(m.range.clone())?.strip_prefix('@')) {
            if !named.contains(&name) {
                named.push(name);
            }
        }
        let done = match named.as_slice() {
            [] => format!("Comment added to {key}"),
            names => format!("Comment added to {key}, mentioning {}", names.join(", ")),
        };
        let draft = self.comment.read(cx).content();
        self.comment.update(cx, |input, cx| input.set_value("", window, cx));
        // No change event for this: reset the @mention list, so an Esc here doesn't carry over.
        self.close_people(cx);
        let k = key.clone();
        self.background_in(window, cx, move || jira.add_comment_with_mentions(&k, &text, &mentions), move |this, result, window, cx| {
            match result {
                Ok(()) => this.toast(ToastKind::Done, done, None),
                Err(err) => {
                    this.toast(ToastKind::Failed, format!("Couldn't comment on {key}: {err:#}"), None);
                    // The comment comes back, mentions and all, unless you went on to another.
                    if this.selected_issue.as_deref() == Some(key.as_str()) && this.comment.read(cx).value().is_empty() {
                        this.comment.update(cx, |input, cx| input.set_value(draft, window, cx));
                    }
                }
            }
            this.select_issue(key, cx);
        });
    }

    /// How old the list shown is, while Jira doesn't answer: each view has its own answer.
    fn list_age(&self) -> Option<String> {
        self.jira_trouble.as_ref()?;
        Some(ui::since(self.ticket_lists.get(&self.query)?.0.elapsed()))
    }

    /// Shows the view's last answer until Jira gives a new one (or doesn't).
    pub(crate) fn set_query(&mut self, query: IssueQuery, cx: &mut Context<Self>) {
        self.query = query;
        self.issues = self.ticket_lists.get(&query).map(|(_, list)| list.clone()).unwrap_or_default();
        self.load_issues(cx);
    }

    /// The ticket list, narrowed by its filter box.
    pub(crate) fn filtered_issues(&self, cx: &App) -> Vec<&IssueSummary> {
        let q = self.ticket_query(cx);
        let mut issues: Vec<&IssueSummary> = self.issues.iter().filter(|i| issue_matches(i, &q)).collect();
        if self.ticket_sort == TicketSort::Priority {
            // Stable: equal priorities keep Jira's order.
            issues.sort_by_key(|i| priority_rank(i.priority.as_deref()));
        }
        issues
    }

    pub(crate) fn set_ticket_sort(&mut self, sort: TicketSort, cx: &mut Context<Self>) {
        self.ticket_sort = sort;
        cx.notify();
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

    /// Opens a ticket's page (from the table, the sidebar or the working-on card).
    pub(crate) fn open_ticket(&mut self, key: String, cx: &mut Context<Self>) {
        self.view = View::Tickets;
        self.ticket_open = true;
        self.pr_page.open = None;
        // Seen: its mentions and the assignment leave Needs you.
        self.activity.mark_read(|e| e.ticket.as_deref() == Some(key.as_str()));
        if self.selected_issue.as_deref() != Some(key.as_str()) || self.current_issue().is_none() {
            self.select_issue(key, cx);
        }
        cx.notify();
    }

    pub(crate) fn greeting(&self) -> String {
        let hour = chrono::Local::now().format("%H").to_string().parse::<u32>().unwrap_or(12);
        let part = match hour {
            5..12 => "Good morning",
            12..18 => "Good afternoon",
            _ => "Good evening",
        };
        match self.me.as_ref().and_then(|m| m.name.split_whitespace().next().map(str::to_string)) {
            Some(first) => format!("{part}, {first}"),
            None => part.to_string(),
        }
    }

    pub(crate) fn render_tickets_page(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.jira.is_none() {
            return v_flex()
                .size_full()
                .child(page_header("Tickets", "Your Jira work, next to your code"))
                .child(
                    ui::empty(IconName::Ticket, "Connect Jira", "Add your Jira Cloud site and an API token to see tickets, comment and move them across the board.").child(
                        ui::primary_button("go-settings", None, "Open settings").mt_2().on_click(cx.listener(|this, _, _, cx| this.set_view(View::Settings, cx))),
                    ),
                )
                .into_any_element();
        }
        use ultira_atlassian::StatusCategory::*;
        let issues = self.filtered_issues(cx);
        let count = |cat| self.issues.iter().filter(|i| i.status.category == cat).count();
        let (todo, doing, done) = (count(ToDo), count(InProgress), count(Done));
        let urgent = self.issues.iter().filter(|i| i.status.category != Done && priority_rank(i.priority.as_deref()) <= 1).count();

        let rows: Vec<AnyElement> = issues.iter().map(|i| self.render_ticket_row(i, cx).into_any_element()).collect();
        let query_text = self.ticket_query(cx).to_uppercase();
        let direct_key = ultira_git::issue_key(&query_text).filter(|k| *k == query_text && !issues.iter().any(|i| &i.key == k));
        let shown = issues.len();
        let narrow = theme::narrow();

        // Named like the other sections; the views switch in the sidebar.
        let header = page_header(format!("Tickets · {}", self.query.label()), query_note(self.query))
            .child(
                div().w(px(260.)).child(
                    Input::new(&self.ticket_search)
                        .h(px(34.))
                        .prefix(Icon::new(IconName::Search).small().text_color(c(TEXT_FAINT)))
                        .when(self.ticket_search.read(cx).value().is_empty(), |i| i.suffix(ui::kbd("/")))
                        .cleanable(true),
                ),
            )
            .child(ui::refresh_button("refresh-tickets", self.issues_loading).tooltip_key("Refresh", "⌘R").on_click(cx.listener(|this, _, _, cx| this.load_issues(cx))));

        let stat_caption = |text: String| div().text_size(px(13.)).text_color(c(TEXT_MUTED)).child(text);
        // Jira didn't answer and nothing is left from before: "—", never a 0.
        let note = self.jira_note();
        let stat = |n: usize| if note.is_some() && self.issues.is_empty() { "—".to_string() } else { n.to_string() };
        let first_caption = match &note {
            Some(note) => stat_caption(note.clone()).text_color(c(AMBER)),
            None => stat_caption(format!("of {} in this view", self.issues.len())),
        };
        let stats = h_flex()
            .flex_shrink_0()
            .flex_wrap()
            .gap_4()
            .child(ui::stat_card(IconName::CircleDot, "In progress", stat(doing), first_caption))
            .child(ui::stat_card(IconName::ListTodo, "To do", stat(todo), stat_caption(if done > 0 { format!("{done} done") } else { "not started".into() })))
            .child(ui::stat_card(IconName::ChevronsUp, "Urgent", stat(urgent), stat_caption("high or highest priority".into())));

        let jira_order = if self.query == IssueQuery::Recent { "Last viewed" } else { "Updated" };
        let sort = |id: &'static str, label: &'static str, value: TicketSort| {
            ui::segment(id, label, self.ticket_sort == value).on_click(cx.listener(move |this, _, _, cx| this.set_ticket_sort(value, cx)))
        };
        let table = ui::card()
            .flex_shrink_0()
            .child(
                ui::card_header(self.query.label(), {
                    let count = if shown == self.issues.len() { ui::count(shown, "ticket") } else { format!("{shown} of {}", ui::count(self.issues.len(), "ticket")) };
                    match self.list_age() {
                        _ if self.issues.is_empty() && note.is_some() => String::new(),
                        Some(age) => format!("{count} · as of {age}"),
                        None => count,
                    }
                })
                    .when(self.issues_loading, |el| el.child(ui::faint("Loading…")))
                    .child(ui::faint("Sort"))
                    .child(ui::segmented().child(sort("sort-jira", jira_order, TicketSort::Jira)).child(sort("sort-priority", "Priority", TicketSort::Priority))),
            )
            .children(self.render_jira_trouble("tickets-fix-jira", !self.issues.is_empty(), cx))
            .child(
                h_flex()
                    .px_5()
                    .pb_2()
                    .gap_4()
                    .child(ui::th("Ticket").flex_1())
                    .child(ui::th("Status").w(px(150.)))
                    // Narrow (a high zoom, a small window): the title keeps the room, priority
                    // moves under it and the assignee is left out.
                    .when(!narrow, |el| el.child(ui::th("Priority").w(px(90.))))
                    .when(!narrow && self.query != IssueQuery::Assigned, |el| el.child(ui::th("Assignee").w(px(170.))))
                    .child(ui::th("Updated").w(px(80.)).text_right()),
            )
            .when_some(direct_key, |el, key| {
                el.child(
                    ui::table_row("load-key", false)
                        .child(ui::icon_tile(IconName::Search, TEXT_MUTED, 32.))
                        .child(div().flex_1().child(format!("Open {key}")))
                        .on_click(cx.listener(move |this, _, _, cx| this.open_ticket(key.clone(), cx))),
                )
            })
            .when(shown == 0 && !self.issues_loading, |el| {
                el.child(if note.is_some() && self.issues.is_empty() {
                    ui::empty(IconName::Ticket, "No answer from Jira", "The tickets of this view show up once Jira answers.")
                } else if query_text.is_empty() {
                    ui::empty(IconName::Ticket, "Nothing here", "No tickets match this view.")
                } else {
                    ui::no_matches(format!("No ticket in {} matches “{}”.", self.query.label().to_lowercase(), self.ticket_search.read(cx).value().trim()), self.clear_search_button("tickets-clear-search", cx))
                })
            })
            .children(rows);

        v_flex()
            .size_full()
            .child(header)
            .child(page_body("tickets-page").child(stats).child(table))
            .into_any_element()
    }

    fn render_ticket_row(&self, issue: &IssueSummary, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let pinned = self.context.as_ref().is_some_and(|c| c.key == issue.key);
        let key = issue.key.clone();
        let assignee = issue.assignee.as_ref().map(|a| (a.name.clone(), a.avatar.clone()));
        let narrow = theme::narrow();
        ui::table_row(SharedString::from(format!("issue-{}", issue.key)), self.selected_issue.as_deref() == Some(issue.key.as_str()))
            .on_click(cx.listener(move |this, _, _, cx| this.open_ticket(key.clone(), cx)))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_3()
                    .child(ui::icon_tile(type_icon(&issue.issue_type), type_hex(&issue.issue_type), 32.))
                    .child(
                        v_flex()
                            .min_w_0()
                            .child(ui::truncated(issue.summary.clone()).text_size(px(15.)).font_medium())
                            .child(
                                h_flex()
                                    .gap_2()
                                    .text_size(px(13.))
                                    .text_color(c(TEXT_FAINT))
                                    .child(issue.key.clone())
                                    .when(narrow, |el| el.child(priority_badge(issue.priority.as_deref()).text_size(px(13.))))
                                    .when(pinned, |el| el.child(ui::dot_pill("working on", theme::accent()).h(px(18.)).text_size(px(11.))))
                                    .children(self.ticket_agent_mark("tickets", &issue.key)),
                            ),
                    ),
            )
            .child(h_flex().w(px(150.)).child(ui::pill(issue.status.name.clone(), theme::status_hex(issue.status.category))))
            .when(!narrow, |el| el.child(h_flex().w(px(90.)).child(priority_badge(issue.priority.as_deref()))))
            // All yours in Assigned: the column would repeat your name on every row.
            .when(!narrow && self.query != IssueQuery::Assigned, |el| {
                el.child(h_flex().w(px(170.)).gap_2().text_size(px(14.)).text_color(c(TEXT_MUTED)).map(|el| match assignee {
                    Some((name, avatar)) => el.child(ui::avatar_img(&name, avatar.as_deref(), 22.)).child(div().truncate().child(name)),
                    None => el.child("Unassigned"),
                }))
            })
            .child(div().w(px(80.)).text_right().text_size(px(13.)).text_color(c(TEXT_FAINT)).child(ago(&issue.updated)))
    }

    /// The ticket you opened is still loading, and its own page says so
    /// ([`Hub::render_ticket_loading`]) rather than the list meanwhile. A reload of the ticket
    /// already shown keeps its page: the comment box you may be typing in stays put.
    pub(crate) fn ticket_loading_shown(&self) -> bool {
        self.ticket_open && self.issue_loading.is_some() && self.issue_loading == self.selected_issue && self.current_issue().is_none()
    }

    /// The page of a ticket that is still loading (opened from a link, the sidebar or Cmd-K):
    /// its key and title as far as Ultira knows them, never the list it was opened over.
    pub(crate) fn render_ticket_loading(&self, cx: &mut Context<Self>) -> AnyElement {
        let key = self.selected_issue.clone().unwrap_or_default();
        let known = self.context.iter().chain(&self.assigned).chain(&self.issues).find(|i| i.key == key);
        let title = known.map_or_else(|| key.clone(), |i| i.summary.clone());
        let header = h_flex()
            .flex_shrink_0()
            .pl_5()
            .child(ui::icon_button("back", IconName::ChevronLeft).tooltip_key(if self.ticket_from_pr_page() { "Back to the pull request" } else { "All tickets" }, "Esc").on_click(cx.listener(|this, _, _, cx| this.leave_ticket(cx))))
            .child(page_header(title, format!("{key} · loading…")).pl_4().flex_1().min_w_0());
        v_flex()
            .size_full()
            .child(header)
            .child(page_body("ticket-loading").child(ui::card().child(ui::empty(IconName::Ticket, format!("Loading {key}…"), "Asking Jira for the ticket, its comments and its pull requests."))))
            .into_any_element()
    }

    pub(crate) fn render_ticket_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(issue) = self.current_issue() else { return div().into_any_element() };
        let s = &issue.summary;
        let pinned = self.context.as_ref().is_some_and(|c| c.key == s.key);
        let url = issue.url.clone();
        let key = s.key.clone();
        let subtitle = match &issue.parent {
            Some((pk, ps)) => format!("{} · {} · in {pk} {ps}", s.key, s.issue_type),
            None => format!("{} · {}", s.key, s.issue_type),
        };

        let header = h_flex()
            .flex_shrink_0()
            .pl_5()
            .child(ui::icon_button("back", IconName::ChevronLeft).tooltip_key(if self.ticket_from_pr_page() { "Back to the pull request" } else { "All tickets" }, "Esc").on_click(cx.listener(|this, _, _, cx| this.leave_ticket(cx))))
            .child(
                page_header(s.summary.clone(), subtitle)
                    .pl_4()
                    .flex_1()
                    .min_w_0()
                    .child(ui::outline_button("open-in-jira", Some(IconName::ExternalLink), "Open in Jira").tooltip_key("Open in Jira", "O").on_click(move |_, _, cx| crate::sandbox::open_url(cx, &url)))
                    .child({
                        let summary = s.clone();
                        let on_click = cx.listener(move |this, _, _, cx| {
                            let next = (!pinned).then(|| summary.clone());
                            this.set_context(next, cx);
                        });
                        if pinned {
                            ui::outline_button("pin", Some(IconName::Check), "Working on it").tooltip_key("Stop working on it (Jira isn't changed)", "W").on_click(on_click)
                        } else {
                            let instead = self.context.as_ref().map(|c| format!(", instead of {}", c.key)).unwrap_or_default();
                            let tip = format!("Pin it as the ticket you're on{instead}. {}", crate::home::PIN_HINT);
                            ui::accent_button("pin", Some(IconName::Crosshair), "Work on this").tooltip_key(tip, "W").on_click(on_click)
                        }
                    }),
            );

        let links = self.doc_links(cx);
        let description = ui::card()
            .flex_shrink_0()
            .child(ui::card_header("Description", issue.reporter.as_ref().map(|r| format!("by {} · {}", r.name, ago(&issue.created))).unwrap_or_default()))
            .child(div().px_5().pb_5().child(if issue.description.is_empty() {
                ui::faint("No description").into_any_element()
            } else {
                adf_view::render("desc", &issue.description, &links, cx).into_any_element()
            }));

        let activity = ui::card()
            .flex_shrink_0()
            .child(ui::card_header("Activity", ui::count(issue.comments.len(), "comment")))
            .children(issue.comments.iter().enumerate().map(|(i, comment)| {
                let author = comment.author.as_ref().map(|a| a.name.as_str()).unwrap_or("Someone");
                let avatar = comment.author.as_ref().and_then(|a| a.avatar.as_deref());
                comment_row(&format!("comment-{i}"), author, avatar, &comment.created, &comment.body, &links, cx)
            }))
            .child(
                self.with_people_picker(
                    h_flex()
                        .m_4()
                        .h(px(42.))
                        .px_3()
                        .gap_2()
                        .rounded(px(8.))
                        .bg(c(SURFACE))
                        .border_1()
                        .border_color(c(BORDER))
                        .child(div().flex_1().child(Input::new(&self.comment).appearance(false)))
                        .child(ui::ghost_icon("send-comment", IconName::SendHorizontal).tooltip_text("Send (Enter) · @ mentions someone").on_click(cx.listener({
                            let key = key.clone();
                            move |this, _, window, cx| this.post_comment(key.clone(), window, cx)
                        }))),
                    cx,
                ),
            );

        v_flex()
            .size_full()
            .child(header)
            .child(
                h_flex()
                    // Its own scroll position per ticket: one opened from a link starts at the top.
                    .id(SharedString::from(format!("ticket-page-{key}")))
                    // Kept while a PR page opened from it covers it.
                    .track_scroll(&self.pr_page.ticket_scroll(&key))
                    .flex_1()
                    .min_h_0()
                    .items_start()
                    .overflow_y_scroll()
                    .px_8()
                    .pb_8()
                    .gap_5()
                    // Too narrow for the side column beside the text (a high zoom): it goes under it.
                    .when(crate::details::side_stacked(), |el| el.flex_col().items_stretch())
                    .child(v_flex().flex_1().min_w_0().gap_5().child(description).child(activity))
                    .child(self.render_ticket_side(cx)),
            )
            .into_any_element()
    }


}

/// One activity entry: avatar, name and time, then the ADF body.
fn comment_row(id: &str, author: &str, avatar: Option<&str>, time: &str, body: &[Block], links: &crate::doc_links::Links, cx: &App) -> AnyElement {
    h_flex()
        .flex_shrink_0()
        .items_start()
        .px_5()
        .py_3()
        .gap_3()
        .border_t_1()
        .border_color(c(theme::BORDER_SUBTLE))
        .child(ui::avatar_img(author, avatar, 32.))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(h_flex().gap_2().child(div().text_size(px(15.)).font_semibold().child(author.to_string())).child(ui::faint(ago(time))))
                .child(div().text_color(c(0xd6d6da)).child(adf_view::render(id, body, links, cx))),
        )
        .into_any_element()
}

/// What a ticket view lists, under the page title.
fn query_note(query: IssueQuery) -> &'static str {
    match query {
        IssueQuery::Assigned => "Open tickets assigned to you",
        IssueQuery::Recent => "Tickets you looked at lately",
        IssueQuery::Reported => "Tickets you reported",
        IssueQuery::Watching => "Open tickets you watch",
    }
}

/// Search by key or summary, words in any order (see [`crate::matcher`]); an empty query
/// matches everything.
pub(crate) fn issue_matches(issue: &IssueSummary, q: &str) -> bool {
    crate::matcher::score(q, &[&issue.key, &issue.summary]).is_some()
}

pub(crate) fn query_icon(q: IssueQuery) -> IconName {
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
        "epic" => theme::VIOLET,
        _ => theme::BLUE,
    }
}

/// Same as [`ago`] for a filesystem/IDE timestamp.
pub(crate) fn ago_time(time: std::time::SystemTime) -> String {
    ago(&chrono::DateTime::<chrono::Utc>::from(time).to_rfc3339())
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

/// Sort rank of a Jira priority, most urgent first. Names cover Jira's default scheme and the
/// classic Blocker…Trivial one; unknown or missing priorities sit with Medium.
pub(crate) fn priority_rank(name: Option<&str>) -> u8 {
    match name.unwrap_or_default().to_lowercase().as_str() {
        "blocker" | "highest" | "critical" | "showstopper" | "urgent" => 0,
        "high" | "major" => 1,
        "low" | "minor" => 3,
        "lowest" | "trivial" => 4,
        _ => 2,
    }
}

/// Jira-style priority marker: coloured arrows plus the name.
pub(crate) fn priority_badge(name: Option<&str>) -> Div {
    let (icon, hex) = match (name, priority_rank(name)) {
        (None, _) => (IconName::Minus, TEXT_FAINT),
        (_, 0) => (IconName::ChevronsUp, RED),
        (_, 1) => (IconName::ChevronUp, RED),
        (_, 3) => (IconName::ChevronDown, BLUE),
        (_, 4) => (IconName::ChevronsDown, BLUE),
        _ => (IconName::Equal, AMBER),
    };
    h_flex()
        .gap_1p5()
        .text_size(px(14.))
        .text_color(c(TEXT_MUTED))
        .child(Icon::new(icon).small().text_color(c(hex)))
        .child(div().truncate().child(name.unwrap_or("None").to_string()))
}


#[cfg(test)]
mod tests {
    use super::priority_rank;

    #[test]
    fn priorities_rank_most_urgent_first() {
        let names = [Some("Lowest"), None, Some("Critical"), Some("Medium"), Some("High"), Some("Minor"), Some("Blocker")];
        let mut sorted = names;
        sorted.sort_by_key(|n| priority_rank(*n));
        assert_eq!(sorted, [Some("Critical"), Some("Blocker"), Some("High"), None, Some("Medium"), Some("Minor"), Some("Lowest")]);
    }
}
