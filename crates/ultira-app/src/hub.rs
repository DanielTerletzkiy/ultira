//! The main window's state and background-task plumbing. Rendering lives in `shell` (frame) and
//! one module per view.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;
use ultira_atlassian::{Config, Issue, IssueQuery, IssueSummary, Jira, Transition, User};
use ultira_forge::dev_status::{Commit, RemoteBranch};
use ultira_forge::{Forges, Found};
use ultira_ide::Catalog;

use crate::dialog::PrDialog;
use crate::pulls::{ForgeStatus, PrTab};
use crate::scan::{self, Project};
use crate::settings::{SettingsForm, SettingsSection};
use crate::toast::{ToastAction, ToastKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Home,
    Projects,
    Tickets,
    PullRequests,
    Agents,
    Work,
    Settings,
}

/// Project list order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectSort {
    LastUsed,
    MostUsed,
    Name,
}

/// Which projects the list shows (the Projects stat cards toggle them).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectFilter {
    All,
    /// Those with uncommitted changes.
    Changed,
    /// Those with checkouts besides the main one.
    Worktrees,
    /// Those with commits no remote has.
    Unpushed,
    /// Those whose checked-out branch lacks commits its upstream has, as of the last fetch.
    Behind,
    /// Those with merged branches to delete or finished worktrees to remove.
    Cleanup,
}

impl ProjectFilter {
    pub(crate) fn keeps(self, hub: &Hub, index: usize) -> bool {
        let project = &hub.projects[index];
        match self {
            ProjectFilter::All => true,
            ProjectFilter::Changed => project.dirty_files() > 0,
            ProjectFilter::Worktrees => project.status.as_ref().is_some_and(|s| s.worktrees.len() > 1),
            ProjectFilter::Unpushed => !project.unpushed_branches().is_empty(),
            ProjectFilter::Behind => project.status.as_ref().is_some_and(|s| s.behind > 0),
            ProjectFilter::Cleanup => hub.needs_cleanup(index),
        }
    }
}

/// Ticket list order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TicketSort {
    /// As Jira returns them (most recently updated or viewed first).
    Jira,
    Priority,
}

/// Which branches the ticket panel lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BranchTab {
    Local,
    Server,
}

pub struct Hub {
    pub(crate) view: View,
    pub(crate) config: Config,
    /// The Tickets list's filter (Cmd-K searches everything, see `palette`).
    pub(crate) ticket_search: Entity<InputState>,
    /// The Cmd-K launcher, while it is open.
    pub(crate) palette: Option<crate::palette::Palette>,
    /// What is running right now ("Pushing PAY-311…"), in the footer; results are toasts.
    pub(crate) message: Option<SharedString>,
    pub(crate) toasts: crate::toast::Toasts,

    // Projects
    pub(crate) catalog: Arc<Catalog>,
    pub(crate) roots: Vec<PathBuf>,
    pub(crate) projects: Vec<Project>,
    /// Indices into `projects` that match the search box (context matches first).
    pub(crate) visible: Vec<usize>,
    pub(crate) selected: Option<usize>,
    pub(crate) scanning: bool,
    pub(crate) project_search: Entity<InputState>,
    pub(crate) project_sort: ProjectSort,
    pub(crate) project_filter: ProjectFilter,
    /// Keyboard cursor in the open project's branch list (the branch's name).
    pub(crate) branch_cursor: Option<String>,
    /// Fetch all, Pull all and the branch cleanup across the listed projects.
    pub(crate) bulk: crate::bulk::Bulk,
    /// Branches deleted from the open project's page, still shown in their rows.
    pub(crate) deleted_branches: Vec<crate::branches::Deleted>,

    // Jira
    pub(crate) jira: Option<Arc<Jira>>,
    pub(crate) me: Option<User>,
    pub(crate) query: IssueQuery,
    pub(crate) ticket_sort: TicketSort,
    /// The Tickets list: the tickets of `query`.
    pub(crate) issues: Vec<IssueSummary>,
    /// Your open assigned tickets, whatever view the Tickets list shows: Home, the rail badge and
    /// Needs you count these, so picking another view there changes nothing else.
    pub(crate) assigned: Vec<IssueSummary>,
    /// Each Tickets view's last answer and when it came: switching views while Jira fails shows
    /// what it had, not an empty list.
    pub(crate) ticket_lists: HashMap<IssueQuery, (std::time::Instant, Vec<IssueSummary>)>,
    pub(crate) issues_loading: bool,
    /// Why Jira didn't answer last time; `None` while it does (see `jira_status`).
    pub(crate) jira_trouble: Option<crate::jira_status::JiraTrouble>,
    /// When Jira last answered with your tickets; until then an empty list means nothing.
    pub(crate) tickets_synced: Option<std::time::Instant>,
    /// Jira spaces whose tickets are left out (archived or quiet), as of the last ticket load.
    pub(crate) hidden_spaces: Vec<ultira_atlassian::HiddenSpace>,
    /// Keys of the Jira site's projects, to tell ticket keys in text from look-alikes.
    pub(crate) jira_projects: Vec<String>,
    pub(crate) selected_issue: Option<String>,
    pub(crate) issue: Option<Issue>,
    /// Jira's numeric ids of tickets loaded so far (the development panel needs them).
    pub(crate) issue_ids: HashMap<String, String>,
    /// The ticket being loaded, until its answer comes: an earlier one answering late doesn't
    /// end it.
    pub(crate) issue_loading: Option<String>,
    pub(crate) transitions: Vec<Transition>,
    pub(crate) status_menu: crate::status_select::StatusMenu,
    /// Tickets the loaded PRs name, looked up for their chips (see `pr_tickets`).
    pub(crate) linked: crate::pr_tickets::LinkedTickets,
    /// The root view's focus: page shortcuts apply while it (not a text field) has focus.
    pub(crate) focus: FocusHandle,
    /// Page the focus was last placed for (see `refocus_on_page_change`).
    pub(crate) focused_page: &'static str,
    pub(crate) shortcuts_open: bool,
    pub(crate) shortcuts_focus: FocusHandle,
    /// Keyboard cursor in the PR list (the PR's identity).
    pub(crate) pr_cursor: Option<String>,
    /// The PR shown in the PR page's preview pane (its identity).
    pub(crate) pr_preview: Option<String>,
    /// The preview pane's latest comments, per PR identity.
    pub(crate) pr_comments: HashMap<String, crate::pulls::Comments>,
    /// Verdicts and comments on their way, and the composer under the preview.
    pub(crate) review: crate::review::ReviewState,
    pub(crate) pr_sort: crate::pulls::PrSort,
    /// A pull request's own page, open over the view you were on (see `pr_page`).
    pub(crate) pr_page: crate::pr_page::PrPages,
    /// A dialog, the cheat sheet or a dropdown is open (adds `Modal` to the key context).
    pub(crate) modal_open: bool,
    /// The panel of the overlay that holds focus (see `modal`).
    pub(crate) held: Option<FocusHandle>,
    pub(crate) comment: Entity<InputState>,
    /// @mention suggestions while typing a comment.
    pub(crate) people_picker: crate::people_picker::PeoplePicker,
    /// The ticket every action is scoped to; `None` shows everything.
    pub(crate) context: Option<IssueSummary>,
    /// Tickets: the selected ticket's page is open (otherwise the list).
    pub(crate) ticket_open: bool,
    /// Projects: the selected project's page is open (otherwise the list).
    pub(crate) project_open: bool,
    pub(crate) branch_tab: BranchTab,
    pub(crate) remote_branches: Vec<RemoteBranch>,
    pub(crate) commits: Vec<Commit>,
    pub(crate) dev_loading: bool,

    // Pull requests
    pub(crate) forges: Forges,
    pub(crate) forge_status: Vec<ForgeStatus>,
    pub(crate) pr_tab: PrTab,
    /// Each tab's quick filter and Hide drafts.
    pub(crate) pr_filters: crate::pulls::PrFilters,
    pub(crate) pr_search: Entity<InputState>,
    /// Each ticket's own PR lookup (repo search + Jira's development panel), by key, so a page
    /// never shows another ticket's list while its own loads.
    pub(crate) ticket_prs: HashMap<String, Found>,
    /// Tickets whose PR lookup is running, with the latest request's number (older answers
    /// are dropped).
    pub(crate) prs_looking: HashMap<String, u32>,
    /// The last lookup's number (a ticket's PRs, a PR's comments); never reused, so a late answer
    /// can't pass for a newer one.
    pub(crate) prs_request: u32,
    /// Open PRs you authored / waiting for your review, refreshed in the background.
    pub(crate) mine: Found,
    pub(crate) reviewing: Found,
    pub(crate) overview_loading: bool,
    /// `mine` and `reviewing` have answered once; before that, empty lists mean nothing.
    pub(crate) overview_loaded: bool,
    /// The providers' logins were checked once; before that, no provider doesn't mean none is
    /// set up.
    pub(crate) forges_checked: bool,
    pub(crate) pr_dialog: Option<PrDialog>,
    pub(crate) agent_dialog: Option<crate::agent_dialog::AgentDialog>,
    pub(crate) branch_dialog: Option<crate::branch_dialog::BranchDialog>,
    /// What the last background check saw; notifications report the difference.
    pub(crate) watch: Option<crate::watch::Snapshot>,
    pub(crate) git_watch: Option<crate::gitwatch::GitWatch>,
    pub(crate) history: crate::nav::History,
    /// Notifications already shown (persisted), so nothing is announced twice.
    pub(crate) notified: crate::watch::Ledger,
    /// What happened, for Home's Activity card (persisted, with what you've seen).
    pub(crate) activity: crate::watch::Activity,
    /// The commit each of your reviews was on (persisted).
    pub(crate) reviewed: crate::watch::Reviewed,
    /// PRs that left your lists this week (persisted), for the Pull requests page and search.
    pub(crate) closed: crate::closed::Closed,
    /// The Pull requests page shows its "Recently closed" group open.
    pub(crate) closed_open: bool,
    /// PRs merged or declined through Ultira whose departure no check has noted yet: news to
    /// nobody.
    pub(crate) closed_here: std::collections::HashSet<String>,
    /// Recent ticket comments that @mention you and that you haven't answered.
    pub(crate) mentions: Vec<ultira_atlassian::Mention>,
    /// Mentions were read since Jira connected. Until then a list only takes stock: the first one
    /// can come long after the first check (Jira connected later, a lookup failed).
    pub(crate) mentions_known: bool,
    /// Your names on the PR providers (plus Jira's), to tell your own activity apart.
    pub(crate) my_names: Vec<String>,
    pub(crate) mcp_bridge: crate::mcp::Bridge,
    /// Whether Claude Code has Ultira's MCP server; `None` until known.
    pub(crate) mcp_registration: Option<crate::mcp::Registration>,
    /// Running AI agents, refreshed live (see `agents.rs`).
    pub(crate) agents: Vec<ultira_agents::Agent>,
    pub(crate) agent_sources: Arc<ultira_agents::Agents>,
    pub(crate) agent_watch: Option<crate::agents::AgentWatch>,
    pub(crate) agent_tracking: crate::agents::AgentTracking,
    pub(crate) agents_page: crate::agents::AgentsPage,
    /// Permission requests from Claude Code's hook, the reply being typed, the hook's setup.
    pub(crate) answering: crate::answer::Answering,
    /// Worktree whose Remove button was clicked once (asks to confirm).
    pub(crate) confirm_remove: Option<crate::cleanup::Armed>,
    pub(crate) cleanup: crate::cleanup::Cleanup,
    /// The question before a merge, deleting branches or a switch changes stand in the way of.
    pub(crate) confirm: Option<crate::confirm::Confirm>,
    /// What's left to do after a merge: the ticket, the branch, its worktree, the pin.
    pub(crate) wrap_ups: crate::wrap_up::WrapUps,
    pub(crate) confirm_focus: FocusHandle,
    /// Worktree removals running or refused, by path.
    pub(crate) removals: std::collections::HashMap<std::path::PathBuf, crate::cleanup::Removal>,
    pub(crate) dirty_repos: crate::gitwatch::DirtyRepos,
    /// When the last full (expensive) background check ran.
    pub(crate) last_full: Option<std::time::Instant>,
    /// When the next background check runs: what failed is asked again then.
    pub(crate) next_check: Option<std::time::Instant>,

    /// Weekly work time by presence on the work network (see `worktime`).
    pub(crate) work: crate::worktime::WorkTime,
    pub(crate) work_tab: crate::work_page::WorkTab,
    /// The Work time page's field for a network to add (`172.28.100.0/22`).
    pub(crate) work_network: Entity<InputState>,
    pub(crate) work_bonus: Entity<InputState>,
    /// The day whose came/left time is being corrected, and its field (`08:00-17:30`).
    pub(crate) work_edit: Option<chrono::NaiveDate>,
    pub(crate) work_span: Entity<InputState>,
    /// absence.io's API key, while connecting, and how the connection stands.
    pub(crate) absence_id: Entity<InputState>,
    pub(crate) absence_key: Entity<InputState>,
    pub(crate) absence: crate::work_page::AbsenceState,

    pub(crate) settings: SettingsForm,
    pub(crate) settings_section: SettingsSection,
    /// The latest Ultira release, as far as the last check found.
    pub(crate) update: crate::update::UpdateState,

    #[cfg(feature = "screenshot")]
    pub(crate) screenshot: crate::screenshot::Screenshot,
    _subscriptions: Vec<Subscription>,
}

impl Hub {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let config = Config::load();
        let roots = scan::roots(&config.projects);
        let ticket_search = cx.new(|cx| InputState::new(window, cx).placeholder("Filter by key or title"));
        let comment = cx.new(|cx| InputState::new(window, cx).placeholder("Comment on this ticket"));
        let project_search = cx.new(|cx| InputState::new(window, cx).placeholder("Filter by name, path or branch"));
        let pr_search = cx.new(|cx| InputState::new(window, cx).placeholder("Search title, repo, branch, author, #"));
        let settings = SettingsForm::new(&config, window, cx);
        let absence_id = cx.new(|cx| InputState::new(window, cx).placeholder("Key identifier (id)"));
        let absence_key = cx.new(|cx| InputState::new(window, cx).placeholder("Key").masked(true));
        let work_network = cx.new(|cx| InputState::new(window, cx).placeholder("Another network, like 172.28.100.0/22"));
        let work_bonus = cx.new(|cx| InputState::new(window, cx).placeholder("Hours that count double, like 20:00-08:00"));
        let work_span = cx.new(|cx| InputState::new(window, cx).placeholder("08:00-17:30"));
        let subscriptions = vec![
            // Enter in a list's search goes to the results, so j/k and Enter work on them.
            cx.subscribe_in(&ticket_search, window, |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } => this.focus_results(window, cx),
                _ => {}
            }),
            cx.subscribe_in(&pr_search, window, |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } => this.focus_results(window, cx),
                _ => {}
            }),
            cx.subscribe_in(&project_search, window, |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => this.apply_filter(cx),
                InputEvent::PressEnter { .. } => this.focus_results(window, cx),
                _ => {}
            }),
            cx.subscribe_in(&settings.root, window, |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.add_root(window, cx);
                }
            }),
            cx.subscribe_in(&settings.hide, window, |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.hide_typed(window, cx);
                }
            }),
            cx.subscribe_in(&comment, window, |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => this.comment_typed(cx),
                InputEvent::Blur if this.people_picker.is_open() => this.close_people(cx),
                // With the @mention list open, Enter goes to the list and never posts.
                InputEvent::PressEnter { shift: false, .. } if this.pick_person(None, window, cx) => {}
                InputEvent::PressEnter { shift: false, .. } => {
                    if let Some(key) = this.selected_issue.clone() {
                        this.post_comment(key, window, cx);
                    }
                }
                _ => {}
            }),
            cx.subscribe_in(&work_network, window, |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.add_typed_network(window, cx);
                }
            }),
            cx.subscribe_in(&work_bonus, window, |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.set_typed_bonus(window, cx);
                }
            }),
            cx.subscribe_in(&work_span, window, |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => this.set_typed_span(window, cx),
                InputEvent::Blur => {
                    this.work_edit = None;
                    cx.notify();
                }
                _ => {}
            }),
            cx.subscribe_in(&absence_key, window, |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.connect_absence(window, cx);
                }
            }),
            // Narrow layouts (see `theme::narrow`) follow the window's width.
            cx.observe_window_bounds(window, |_, window, _| crate::theme::note_window(window)),
        ];
        crate::theme::note_window(window);

        let mut hub = Self {
            view: View::Home,
            config,
            ticket_search,
            palette: None,
            message: None,
            toasts: Default::default(),
            catalog: Arc::default(),
            roots,
            projects: Vec::new(),
            visible: Vec::new(),
            selected: None,
            scanning: false,
            project_search,
            project_sort: ProjectSort::LastUsed,
            project_filter: ProjectFilter::All,
            branch_cursor: None,
            bulk: Default::default(),
            deleted_branches: Vec::new(),
            jira: None,
            me: None,
            query: IssueQuery::Assigned,
            ticket_sort: TicketSort::Jira,
            issues: Vec::new(),
            assigned: Vec::new(),
            ticket_lists: HashMap::new(),
            issues_loading: false,
            jira_trouble: None,
            tickets_synced: None,
            hidden_spaces: Vec::new(),
            jira_projects: Vec::new(),
            selected_issue: None,
            issue: None,
            issue_ids: HashMap::new(),
            issue_loading: None,
            transitions: Vec::new(),
            status_menu: crate::status_select::StatusMenu::new(cx),
            linked: Default::default(),
            focus: cx.focus_handle(),
            focused_page: "",
            shortcuts_open: false,
            shortcuts_focus: cx.focus_handle(),
            pr_cursor: None,
            pr_preview: None,
            pr_comments: HashMap::new(),
            review: Default::default(),
            pr_sort: crate::pulls::PrSort::Updated,
            pr_page: Default::default(),
            modal_open: false,
            held: None,
            comment,
            people_picker: Default::default(),
            context: None,
            ticket_open: false,
            project_open: false,
            branch_tab: BranchTab::Local,
            remote_branches: Vec::new(),
            commits: Vec::new(),
            dev_loading: false,
            forges: Forges::default(),
            forge_status: Vec::new(),
            pr_tab: PrTab::Reviewing,
            pr_filters: Default::default(),
            pr_search,
            ticket_prs: HashMap::new(),
            prs_looking: HashMap::new(),
            prs_request: 0,
            mine: Found::default(),
            reviewing: Found::default(),
            overview_loading: false,
            overview_loaded: false,
            forges_checked: false,
            pr_dialog: None,
            agent_dialog: None,
            branch_dialog: None,
            watch: None,
            last_full: None,
            next_check: None,
            git_watch: None,
            history: Default::default(),
            notified: crate::watch::Ledger::load(),
            activity: crate::watch::Activity::load(),
            reviewed: crate::watch::Reviewed::load(),
            closed: crate::closed::Closed::load(),
            closed_open: false,
            closed_here: Default::default(),
            mentions: Vec::new(),
            mentions_known: false,
            my_names: Vec::new(),
            mcp_bridge: crate::mcp::Bridge::Off,
            mcp_registration: None,
            agents: Vec::new(),
            agent_sources: Arc::new(ultira_agents::Agents::detect()),
            agent_watch: None,
            agent_tracking: Default::default(),
            agents_page: Default::default(),
            answering: Default::default(),
            confirm_remove: None,
            cleanup: Default::default(),
            confirm: None,
            wrap_ups: Default::default(),
            confirm_focus: cx.focus_handle(),
            removals: Default::default(),
            dirty_repos: Default::default(),
            work: if crate::pulls::demo_mode() { Default::default() } else { crate::worktime::WorkTime::load() },
            work_tab: crate::work_page::WorkTab::Week,
            work_network,
            work_bonus,
            work_edit: None,
            work_span,
            absence_id,
            absence_key,
            absence: Default::default(),
            settings,
            settings_section: SettingsSection::Jira,
            update: Default::default(),
            #[cfg(feature = "screenshot")]
            screenshot: Default::default(),
            _subscriptions: subscriptions,
        };
        hub.rescan(cx);
        // Demo screenshots must never talk to the real, saved accounts.
        if !crate::pulls::demo_mode() {
            hub.connect_saved(cx);
        }
        hub.connect_forges(cx);
        hub.start_notifications(cx);
        hub.start_agents(cx);
        hub.start_mcp(cx);
        hub.start_work_tracking(cx);
        hub.start_update_checks(cx);
        window.focus(&hub.focus, cx);
        #[cfg(feature = "screenshot")]
        crate::screenshot::apply_demo(&mut hub, window, cx);
        #[cfg(feature = "screenshot")]
        crate::drive::start(window, cx);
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

    /// Like [`Hub::background`], for a `done` that needs the window (to change a text field).
    pub(crate) fn background_in<T: Send + 'static>(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
        work: impl FnOnce() -> T + Send + 'static,
        done: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            let result = cx.background_executor().spawn(async move { work() }).await;
            this.update_in(cx, |this, window, cx| {
                done(this, result, window, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Shows what is running in the footer, until [`Hub::settle_message`] with the same text.
    pub(crate) fn set_message(&mut self, message: impl Into<SharedString>) {
        self.message = Some(message.into());
    }

    /// Clears the footer unless another job has put its own message there meanwhile.
    pub(crate) fn settle_message(&mut self, message: &str) {
        if self.message.as_deref() == Some(message) {
            self.message = None;
        }
    }

    pub(crate) fn rescan(&mut self, cx: &mut Context<Self>) {
        if self.scanning {
            return;
        }
        self.scanning = true;
        let config = self.config.clone();
        let scanned = config.projects.clone();
        self.background(cx, move || scan::scan(&config), move |this, (catalog, projects), cx| {
            let selected_path = this.selected_project().map(|p| p.path.clone());
            let before: Vec<PathBuf> = this.projects.iter().map(|p| p.path.clone()).collect();
            crate::projects::set_ide_icons(&catalog);
            this.catalog = catalog;
            this.projects = projects;
            this.follow_moved_projects(&before);
            this.watch_projects(cx);
            this.scanning = false;
            if crate::pulls::demo_mode() {
                this.agents = crate::agents::demo_agents(this);
            }
            this.apply_filter(cx);
            this.selected = selected_path
                .and_then(|path| this.projects.iter().position(|p| p.path == path))
                .or_else(|| this.visible.first().copied());
            // Repository list changed; refresh the PR overview.
            this.load_pr_overview(cx);
            #[cfg(feature = "screenshot")]
            if let Some(name) = crate::screenshot::Screenshot::select() {
                this.selected = this.projects.iter().position(|p| p.name == name).or(this.selected);
            }
            // Folders added or hidden, or projects opened or given a default IDE, while this scan
            // ran: its catalog and list don't have them.
            if this.config.projects != scanned {
                this.rescan(cx);
            }
        });
    }

    /// Open dialogs hold project indices, which a rescan reorders: point them at the same
    /// repositories again (`before`: the folders by old index). A pick whose project went away
    /// is cleared, so nothing runs in whichever repository took its place.
    fn follow_moved_projects(&mut self, before: &[PathBuf]) {
        let projects = &self.projects;
        let moved = |i: usize| before.get(i).and_then(|path| projects.iter().position(|p| &p.path == path));
        if let Some(d) = self.branch_dialog.as_mut() {
            d.picker.project = d.picker.project.and_then(moved);
        }
        if let Some(d) = self.agent_dialog.as_mut() {
            d.picker.project = d.picker.project.and_then(moved);
        }
    }

    /// The Tickets list's filter text, trimmed and lowercased.
    pub(crate) fn ticket_query(&self, cx: &App) -> String {
        self.ticket_search.read(cx).value().trim().to_lowercase()
    }

    /// Empties a search field; its subscription re-filters the list.
    pub(crate) fn clear_search(&self, input: &Entity<InputState>, window: &mut Window, cx: &mut Context<Self>) {
        input.update(cx, |s, cx| s.clean(window, cx));
    }

    pub(crate) fn apply_filter(&mut self, cx: &mut Context<Self>) {
        let q = self.project_search.read(cx).value().trim().to_lowercase();
        let key = self.context.as_ref().map(|c| c.key.clone());
        let mut visible: Vec<usize> = self
            .projects
            .iter()
            .enumerate()
            .filter(|(i, _)| self.project_filter.keeps(self, *i))
            .filter(|(_, p)| crate::projects::search_match(p, &q).is_some())
            .map(|(i, _)| i)
            .collect();
        let opens = |i: usize| self.config.open_counts.get(&self.projects[i].path.to_string_lossy().to_string()).copied().unwrap_or(0);
        match self.project_sort {
            ProjectSort::LastUsed => visible.sort_by_key(|&i| std::cmp::Reverse(self.projects[i].last_used)),
            ProjectSort::MostUsed => visible.sort_by_key(|&i| std::cmp::Reverse((opens(i), self.projects[i].ide_uses, self.projects[i].last_used))),
            ProjectSort::Name => visible.sort_by_key(|&i| self.projects[i].name.to_lowercase()),
        }
        if let Some(key) = &key {
            // Stable sort: projects that already have a branch for the ticket float to the top.
            visible.sort_by_key(|&i| !self.projects[i].has_branch_for(key));
        }
        self.visible = visible;
        // An open project page stays on its project, whatever the list shows.
        if !self.project_open && self.selected.is_none_or(|s| !self.visible.contains(&s)) {
            self.selected = self.visible.first().copied();
        }
        cx.notify();
    }

    pub(crate) fn set_project_sort(&mut self, sort: ProjectSort, cx: &mut Context<Self>) {
        self.project_sort = sort;
        self.apply_filter(cx);
    }

    pub(crate) fn set_project_filter(&mut self, filter: ProjectFilter, cx: &mut Context<Self>) {
        self.project_filter = filter;
        self.apply_filter(cx);
    }

    /// Remembers that a project was opened through Ultira, and in which IDE: for "most used",
    /// "last used" and the IDE it opens in next time. IDEs write their own history late or not
    /// at all, so Ultira doesn't wait for it.
    pub(crate) fn count_open(&mut self, path: &std::path::Path, ide_id: &str) {
        let Some(index) = self.project_around(path) else { return };
        let project = &mut self.projects[index];
        let key = project.path.to_string_lossy().to_string();
        *self.config.open_counts.entry(key.clone()).or_default() += 1;
        let now = std::time::SystemTime::now();
        let at = now.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        self.config.projects.opened.insert(key, ultira_atlassian::Opened { ide: ide_id.to_string(), at });
        let catalog = Arc::make_mut(&mut self.catalog);
        catalog.add_usage(ultira_ide::Usage { project: project.path.clone(), ide_id: ide_id.to_string(), last_opened: Some(now) });
        project.rank_ides(catalog);
        self.config.save().ok();
    }

    /// Remembers that Ultira opened a project's folder in a terminal or Finder: using it as much
    /// as an IDE opening, for "most used" and "last used", but no IDE to open it in next time.
    pub(crate) fn count_visit(&mut self, path: &std::path::Path) {
        let Some(index) = self.project_around(path) else { return };
        let project = &mut self.projects[index];
        let key = project.path.to_string_lossy().to_string();
        *self.config.open_counts.entry(key.clone()).or_default() += 1;
        let now = std::time::SystemTime::now();
        self.config.projects.visited.insert(key, now.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()));
        let catalog = Arc::make_mut(&mut self.catalog);
        catalog.add_visit(project.path.clone(), now);
        project.rank_ides(catalog);
        self.config.save().ok();
    }

    /// The project `path` is in: its folder, or one of its worktrees, which sit next to the repo
    /// (`<repo>.worktrees/…`), not inside it.
    fn project_around(&self, path: &std::path::Path) -> Option<usize> {
        self.projects.iter().position(|p| path.starts_with(&p.path) || p.status.as_ref().is_some_and(|s| s.worktrees.iter().any(|w| path.starts_with(&w.path))))
    }

    pub(crate) fn selected_project(&self) -> Option<&Project> {
        self.projects.get(self.selected?)
    }

    pub(crate) fn set_view(&mut self, view: View, cx: &mut Context<Self>) {
        if view == View::Settings && self.view != View::Settings {
            // Registered from a terminal meanwhile? Settings shows it.
            self.check_mcp_registration(cx);
        }
        self.view = view;
        self.pr_page.open = None;
        self.settings.error = None;
        // Not while Jira rests: every visit would ask again (see `jira_resting`); refresh still does.
        if view == View::Tickets && self.issues.is_empty() && self.jira.is_some() && !self.jira_resting() {
            self.load_issues(cx);
        }
        if view == View::PullRequests && self.pr_tab == PrTab::Ticket && self.pr_ticket().is_none() {
            self.pr_tab = PrTab::Reviewing;
        }
        cx.notify();
    }

    /// Pins `issue` (or unpins); replacing another pinned ticket says so, with Undo.
    pub(crate) fn set_context(&mut self, issue: Option<IssueSummary>, cx: &mut Context<Self>) {
        let replaced = self.context.clone().filter(|old| issue.as_ref().is_some_and(|new| new.key != old.key));
        let new_key = issue.as_ref().map(|i| i.key.clone()).unwrap_or_default();
        self.pin(issue, cx);
        if let Some(old) = replaced {
            let text = format!("Working on {new_key} now, instead of {}", old.key);
            self.toast(ToastKind::Info, text, Some(ToastAction::new("Undo", move |this, cx| this.pin(Some(old.clone()), cx))));
        }
    }

    fn pin(&mut self, issue: Option<IssueSummary>, cx: &mut Context<Self>) {
        self.config.context_issue = issue.as_ref().map(|i| i.key.clone());
        self.save_config();
        // No footer message: the Working-on card shows the change, a third copy is only noise.
        let key = issue.as_ref().map(|i| i.key.clone());
        self.context = issue;
        if let Some(key) = key.filter(|k| !self.ticket_prs.contains_key(k)) {
            self.load_ticket_prs(key, cx);
        }
        if self.pr_tab == PrTab::Ticket && self.pr_ticket().is_none() {
            self.pr_tab = PrTab::Reviewing;
        }
        self.apply_filter(cx);
    }
}
