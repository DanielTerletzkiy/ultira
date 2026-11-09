//! The main window: shared state, the title bar with view switcher and ticket context,
//! and background-task plumbing. Each view renders from its own module.

use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme, Icon, Sizable, StyledExt, TitleBar, h_flex, v_flex};
use gpui_kit::*;
use ultira_atlassian::{Config, Issue, IssueQuery, IssueSummary, Jira, Transition, User};
use ultira_ide::Catalog;

use crate::scan::{self, Project};
use crate::settings::SettingsForm;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Projects,
    Tickets,
    Settings,
}

pub struct Hub {
    pub(crate) view: View,
    pub(crate) config: Config,
    pub(crate) search: Entity<InputState>,
    pub(crate) message: Option<SharedString>,

    // Projects
    pub(crate) catalog: Arc<Catalog>,
    pub(crate) roots: Vec<PathBuf>,
    pub(crate) projects: Vec<Project>,
    /// Indices into `projects` that match the search box (context matches first).
    pub(crate) visible: Vec<usize>,
    pub(crate) selected: Option<usize>,
    pub(crate) scanning: bool,

    // Jira
    pub(crate) jira: Option<Arc<Jira>>,
    pub(crate) me: Option<User>,
    pub(crate) query: IssueQuery,
    pub(crate) issues: Vec<IssueSummary>,
    pub(crate) issues_loading: bool,
    pub(crate) jira_error: Option<SharedString>,
    pub(crate) selected_issue: Option<String>,
    pub(crate) issue: Option<Issue>,
    pub(crate) issue_loading: bool,
    pub(crate) transitions: Vec<Transition>,
    pub(crate) comment: Entity<InputState>,
    /// The ticket every action is scoped to; `None` shows everything.
    pub(crate) context: Option<IssueSummary>,

    pub(crate) settings: SettingsForm,

    #[cfg(feature = "screenshot")]
    pub(crate) screenshot: crate::screenshot::Screenshot,
    _subscriptions: Vec<Subscription>,
}

impl Hub {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let config = Config::load();
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search…"));
        let comment = cx.new(|cx| InputState::new(window, cx).placeholder("Add a comment…"));
        let settings = SettingsForm::new(&config, window, cx);
        let subscriptions = vec![cx.subscribe_in(&search, window, |this, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                this.apply_filter(cx);
            }
        })];

        let mut hub = Self {
            view: View::Projects,
            config,
            search,
            message: None,
            catalog: Arc::default(),
            roots: scan::default_roots(),
            projects: Vec::new(),
            visible: Vec::new(),
            selected: None,
            scanning: false,
            jira: None,
            me: None,
            query: IssueQuery::Assigned,
            issues: Vec::new(),
            issues_loading: false,
            jira_error: None,
            selected_issue: None,
            issue: None,
            issue_loading: false,
            transitions: Vec::new(),
            comment,
            context: None,
            settings,
            #[cfg(feature = "screenshot")]
            screenshot: Default::default(),
            _subscriptions: subscriptions,
        };
        hub.rescan(cx);
        hub.connect_saved(cx);
        #[cfg(feature = "screenshot")]
        crate::screenshot::apply_demo(&mut hub, cx);
        hub
    }

    /// Runs `work` on a background thread, then `done` on the UI thread with its result.
    pub(crate) fn background<T: Send + 'static>(
        &mut self,
        cx: &mut Context<Self>,
        work: impl FnOnce() -> T + Send + 'static,
        done: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
    ) {
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { work() }).await;
            this.update(cx, |this, cx| {
                done(this, result, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn set_message(&mut self, message: impl Into<SharedString>) {
        self.message = Some(message.into());
    }

    pub(crate) fn rescan(&mut self, cx: &mut Context<Self>) {
        if self.scanning {
            return;
        }
        self.scanning = true;
        let roots = self.roots.clone();
        self.background(cx, move || scan::scan(&roots), |this, (catalog, projects), cx| {
            let selected_path = this.selected_project().map(|p| p.path.clone());
            this.catalog = catalog;
            this.projects = projects;
            this.scanning = false;
            this.set_message(format!("{} projects", this.projects.len()));
            this.apply_filter(cx);
            this.selected = selected_path
                .and_then(|path| this.projects.iter().position(|p| p.path == path))
                .or_else(|| this.visible.first().copied());
            #[cfg(feature = "screenshot")]
            if let Some(name) = crate::screenshot::Screenshot::select() {
                this.selected = this.projects.iter().position(|p| p.name == name).or(this.selected);
            }
        });
    }

    pub(crate) fn apply_filter(&mut self, cx: &mut Context<Self>) {
        let query = self.search.read(cx).value().to_lowercase();
        let key = self.context.as_ref().map(|c| c.key.clone());
        let mut visible: Vec<usize> = self
            .projects
            .iter()
            .enumerate()
            .filter(|(_, p)| {
                query.is_empty()
                    || p.name.to_lowercase().contains(&query)
                    || p.status.as_ref().is_some_and(|s| s.branches.iter().any(|b| b.to_lowercase().contains(&query)))
            })
            .map(|(i, _)| i)
            .collect();
        if let Some(key) = &key {
            // Stable sort: projects that already have a branch for the ticket float to the top.
            visible.sort_by_key(|&i| !self.projects[i].has_branch_for(key));
        }
        self.visible = visible;
        if self.selected.is_none_or(|s| !self.visible.contains(&s)) {
            self.selected = self.visible.first().copied();
        }
        cx.notify();
    }

    pub(crate) fn selected_project(&self) -> Option<&Project> {
        self.projects.get(self.selected?)
    }

    pub(crate) fn set_view(&mut self, view: View, cx: &mut Context<Self>) {
        self.view = view;
        if view == View::Tickets && self.issues.is_empty() && self.jira.is_some() {
            self.load_issues(cx);
        }
        cx.notify();
    }

    pub(crate) fn set_context(&mut self, issue: Option<IssueSummary>, cx: &mut Context<Self>) {
        self.config.context_issue = issue.as_ref().map(|i| i.key.clone());
        if let Err(err) = self.config.save() {
            self.set_message(format!("Could not save config: {err:#}"));
        }
        if let Some(issue) = &issue {
            self.set_message(format!("Context: {} — actions are now scoped to this ticket", issue.key));
        } else {
            self.set_message("Context cleared");
        }
        self.context = issue;
        self.apply_filter(cx);
    }

    fn render_title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let tab = |id: &'static str, label: &'static str, icon: IconName, view: View| {
            Button::new(id)
                .ghost()
                .small()
                .icon(icon)
                .label(label)
                .toggled(self.view == view)
                .on_click(cx.listener(move |this, _, _, cx| this.set_view(view, cx)))
        };

        TitleBar::new().child(
            h_flex()
                .w_full()
                .pr_2()
                .gap_3()
                .child(
                    h_flex()
                        .gap_2()
                        .child(Icon::new(IconName::Diamond).text_color(theme.primary))
                        .child(div().font_semibold().text_sm().child("ULTIRA")),
                )
                .child(
                    h_flex()
                        .gap_1()
                        .child(tab("tab-projects", "Projects", IconName::FolderGit2, View::Projects))
                        .child(tab("tab-tickets", "Tickets", IconName::Ticket, View::Tickets))
                        .child(tab("tab-settings", "Settings", IconName::Settings, View::Settings)),
                )
                .child(div().flex_1().max_w(px(380.)).child(Input::new(&self.search).small().prefix(Icon::new(IconName::Search).small())))
                .child(div().flex_1())
                .child(self.render_context_chip(cx))
                .child(
                    Button::new("rescan")
                        .ghost()
                        .small()
                        .icon(IconName::RefreshCw)
                        .loading(self.scanning || self.issues_loading)
                        .tooltip("Refresh projects and tickets")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.rescan(cx);
                            if this.jira.is_some() {
                                this.load_issues(cx);
                            }
                        })),
                ),
        )
    }

    fn render_context_chip(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let Some(ctx) = &self.context else {
            return h_flex()
                .gap_1()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(Icon::new(IconName::Globe).xsmall())
                .child("All work")
                .into_any_element();
        };
        let key = ctx.key.clone();
        h_flex()
            .id("context-chip")
            .max_w(px(320.))
            .h(px(24.))
            .pl_2()
            .gap_1()
            .rounded_md()
            .bg(theme.primary.opacity(0.15))
            .border_1()
            .border_color(theme.primary.opacity(0.5))
            .text_xs()
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.set_view(View::Tickets, cx);
                this.select_issue(key.clone(), cx);
            }))
            .child(Icon::new(IconName::Crosshair).xsmall().text_color(theme.primary))
            .child(div().font_semibold().text_color(theme.primary).child(ctx.key.clone()))
            .child(div().truncate().child(ctx.summary.clone()))
            .child(
                Button::new("clear-context")
                    .ghost()
                    .xsmall()
                    .icon(IconName::X)
                    .tooltip("Clear context")
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.set_context(None, cx);
                    })),
            )
            .into_any_element()
    }

    fn render_status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let jira = match (&self.jira, &self.me) {
            (Some(_), Some(me)) => format!("Jira: {}", me.name),
            (Some(_), None) => "Jira: connecting…".to_string(),
            (None, _) => "Jira: not connected".to_string(),
        };
        h_flex()
            .h(px(26.))
            .px_3()
            .gap_4()
            .border_t_1()
            .border_color(theme.border)
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(div().flex_1().truncate().child(self.message.clone().unwrap_or_default()))
            .child(jira)
            .child(format!("{} IDEs", self.catalog.installed.len()))
    }
}

impl Render for Hub {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(feature = "screenshot")]
        self.screenshot.tick(!self.scanning && !self.projects.is_empty() && !self.issue_loading, window, cx);
        let body = match self.view {
            View::Projects => self.render_projects(cx).into_any_element(),
            View::Tickets => self.render_tickets(cx).into_any_element(),
            View::Settings => self.render_settings(window, cx).into_any_element(),
        };
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.render_title_bar(cx))
            .child(div().flex_1().min_h_0().child(body))
            .child(self.render_status_bar(cx))
    }
}

/// Section heading used by every view.
pub(crate) fn section(title: &'static str, icon: IconName, cx: &App) -> impl IntoElement {
    h_flex()
        .gap_2()
        .pb_1()
        .border_b_1()
        .border_color(cx.theme().border)
        .text_xs()
        .font_semibold()
        .text_color(cx.theme().muted_foreground)
        .child(Icon::new(icon).xsmall())
        .child(title.to_uppercase())
}

pub(crate) fn row(id: impl Into<ElementId>, cx: &App) -> Stateful<Div> {
    h_flex().id(id).h(px(32.)).px_2().gap_2().rounded_md().hover(|el| el.bg(cx.theme().list_hover))
}

/// Placeholder for empty panes.
pub(crate) fn empty(text: impl Into<SharedString>, cx: &App) -> Div {
    v_flex().size_full().items_center().justify_center().text_sm().text_color(cx.theme().muted_foreground).child(text.into())
}
