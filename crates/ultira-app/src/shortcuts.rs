//! Keyboard shortcuts that follow the page you're on. One table drives both the key bindings
//! and the `?` cheat sheet, so they never disagree.
//!
//! The root view carries the key context `Ultira` plus `page = …`; single-key shortcuts also
//! require `!Input`, so they never fire while you type in a text field (Enter or Escape leaves
//! a search field).

use gpui_kit::component::input::InputState;
use gpui_kit::component::{StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use crate::theme::px;
use ultira_atlassian::IssueSummary;

use crate::hub::{Hub, ProjectFilter, View};
use crate::agents::AgentFilter;
use crate::modal::ModalElement;
use crate::nav::{Back, Forward};
use crate::pulls::{PrFilter, PrTab};
use crate::theme::{BORDER, CARD, TEXT_FAINT, TEXT_MUTED, c};
use crate::ui;

actions!(
    ultira,
    [
        GoHome,
        GoTickets,
        GoPulls,
        GoProjects,
        GoAgents,
        GoWork,
        GoSettings,
        SearchEverything,
        FocusPageSearch,
        Refresh,
        Dismiss,
        ToggleShortcuts,
        Next,
        Prev,
        OpenSelected,
        SwitchBranch,
        PinTicket,
        OpenInBrowser,
        StartAgent,
        FocusComment,
        ChangeStatus,
        OpenInIde,
        TabReview,
        TabMine,
        TabTicket,
        NextFilter,
        TogglePreview,
        CheckOutPr,
        CopyBranch,
        ApprovePr,
        UnapprovePr,
        RequestChanges,
        CommentOnPr,
        DeclinePr,
        ReadyForReview,
        OpenBuild,
        OpenPrTicket,
        MergePr,
        OpenPrPage,
        ShowChanges,
        ShowTimeline,
        ConfirmDialog,
        ZoomIn,
        ZoomOut,
        ResetZoom,
        Quit,
    ]
);

/// Where a shortcut applies.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    /// Everywhere, even while typing (modifier keys).
    Always,
    /// Like `Always`, and also in a dialog, the palette or the cheat sheet (zoom).
    Global,
    /// Everywhere, but not while typing.
    Anywhere,
    /// On these pages, not while typing.
    Pages(&'static [&'static str]),
}

struct Shortcut {
    binding: KeyBinding,
    keys: &'static str,
    label: &'static str,
    scope: Scope,
}

const LISTS: &[&str] = &["home", "tickets", "projects"];
/// Pages with a row cursor: the lists, a project's branches and a PR page's files.
const ROWS: &[&str] = &["home", "tickets", "pulls", "projects", "project", "agents", "pr"];
/// Where a pull request's keys act: the list's selected or previewed PR, or the open page's.
const PR: &[&str] = &["pulls", "pr"];
/// Lists with a filter box of their own.
const FILTERED: &[&str] = &["tickets", "pulls", "projects"];

fn table() -> Vec<Shortcut> {
    macro_rules! s {
        ($keys:literal, $shown:literal, $action:expr, $scope:expr, $label:literal) => {{
            let scope: Scope = $scope;
            // `Modal`: a dialog, the cheat sheet or a dropdown is open — only Esc acts then.
            let context = match scope {
                Scope::Always if $keys == "escape" => "Ultira".to_string(),
                Scope::Global => "Ultira".to_string(),
                Scope::Always => "Ultira && !Modal".to_string(),
                Scope::Anywhere => "Ultira && !Input && !Modal".to_string(),
                Scope::Pages(pages) => {
                    format!("Ultira && !Input && !Modal && ({})", pages.iter().map(|p| format!("page == {p}")).collect::<Vec<_>>().join(" || "))
                }
            };
            Shortcut { binding: KeyBinding::new($keys, $action, Some(&context)), keys: $shown, label: $label, scope }
        }};
    }
    vec![
        s!("cmd-1", "⌘1", GoHome, Scope::Always, "Go to Home"),
        s!("cmd-2", "⌘2", GoTickets, Scope::Always, "Go to Tickets"),
        s!("cmd-3", "⌘3", GoPulls, Scope::Always, "Go to Pull requests"),
        s!("cmd-4", "⌘4", GoProjects, Scope::Always, "Go to Projects"),
        s!("cmd-5", "⌘5", GoAgents, Scope::Always, "Go to Agents"),
        s!("cmd-6", "⌘6", GoWork, Scope::Always, "Go to Work time"),
        s!("cmd-,", "⌘,", GoSettings, Scope::Always, "Open Settings"),
        s!("cmd-k", "⌘K", SearchEverything, Scope::Always, "Search everything or run a command (type > for commands only)"),
        s!("cmd-r", "⌘R", Refresh, Scope::Always, "Refresh this page"),
        s!("cmd-[", "⌘[", Back, Scope::Always, "Back to the page before"),
        s!("cmd-]", "⌘]", Forward, Scope::Always, "Forward again"),
        // ⌘+ is ⌘= on a US keyboard and its own key on a German one; ⌘⇧= is bound below too.
        s!("cmd-+", "⌘+", ZoomIn, Scope::Global, "Zoom in (bigger text and layout)"),
        s!("cmd-=", "⌘=", ZoomIn, Scope::Global, "Zoom in (bigger text and layout)"),
        s!("cmd--", "⌘-", ZoomOut, Scope::Global, "Zoom out"),
        s!("cmd-0", "⌘0", ResetZoom, Scope::Global, "Reset the zoom to 100 %"),
        s!("escape", "Esc", Dismiss, Scope::Always, "Clear the search or filter · leave the field · close · back to the list"),
        // macOS delivers the produced character (Shift+/ on US, Shift+ß on German) as `?`.
        s!("?", "?", ToggleShortcuts, Scope::Anywhere, "Show these shortcuts"),
        s!("/", "/", FocusPageSearch, Scope::Pages(FILTERED), "Filter this list"),
        s!("j", "J", Next, Scope::Pages(ROWS), "Next row"),
        s!("down", "↓", Next, Scope::Pages(ROWS), "Next row"),
        s!("k", "K", Prev, Scope::Pages(ROWS), "Previous row"),
        s!("up", "↑", Prev, Scope::Pages(ROWS), "Previous row"),
        s!("enter", "⏎", OpenSelected, Scope::Pages(LISTS), "Open the selected row"),
        s!("enter", "⏎", OpenPrPage, Scope::Pages(&["pulls"]), "Open the selected pull request's page: its changes and timeline"),
        // Leaves Ultira for the agent's app or terminal: the sheet says so, like the row's button.
        s!("enter", "⏎", OpenSelected, Scope::Pages(&["agents"]), "Bring the selected agent to the front"),
        s!("enter", "⏎", SwitchBranch, Scope::Pages(&["project"]), "Switch to the selected branch (no IDE)"),
        s!("o", "O", OpenInIde, Scope::Pages(&["projects", "project"]), "Open in the preferred IDE"),
        s!("1", "1", TabReview, Scope::Pages(&["pulls"]), "Review requests (the ones that need you first)"),
        s!("2", "2", TabMine, Scope::Pages(&["pulls"]), "Opened by you"),
        s!("3", "3", TabTicket, Scope::Pages(&["pulls"]), "Linked to the pinned (or open) ticket"),
        s!("f", "F", NextFilter, Scope::Pages(&["pulls"]), "Next quick filter"),
        s!("space", "Space", TogglePreview, Scope::Pages(&["pulls"]), "Preview the selected pull request (or close it)"),
        s!("space", "Space", TogglePreview, Scope::Pages(&["agents"]), "Peek at the selected agent's recent activity (or close it)"),
        s!("1", "1", ShowChanges, Scope::Pages(&["pr"]), "Its changes: the files and their diffs"),
        s!("2", "2", ShowTimeline, Scope::Pages(&["pr"]), "Its timeline"),
        s!("o", "O", OpenInBrowser, Scope::Pages(PR), "Open it in Bitbucket or GitHub"),
        s!("c", "C", CheckOutPr, Scope::Pages(PR), "Check its branch out and open the IDE (asks before making a new folder)"),
        s!("y", "Y", CopyBranch, Scope::Pages(PR), "Copy its branch name"),
        s!("a", "A", ApprovePr, Scope::Pages(PR), "Approve it"),
        s!("u", "U", UnapprovePr, Scope::Pages(PR), "Take back your approval or change request"),
        s!("r", "R", RequestChanges, Scope::Pages(PR), "Request changes, saying what"),
        s!("w", "W", CommentOnPr, Scope::Pages(PR), "Write a comment"),
        s!("e", "E", ReadyForReview, Scope::Pages(PR), "Mark your draft ready for review"),
        s!("m", "M", MergePr, Scope::Pages(PR), "Merge it when it's ready (asks first)"),
        s!("d", "D", DeclinePr, Scope::Pages(PR), "Decline it, or close it on GitHub (asks first)"),
        s!("b", "B", OpenBuild, Scope::Pages(PR), "Open its build (the failing one first) to re-run it"),
        s!("t", "T", OpenPrTicket, Scope::Pages(PR), "Open its Jira ticket (the first it names)"),
        s!("w", "W", PinTicket, Scope::Pages(&["home", "tickets", "ticket"]), "Work on this ticket (pin / unpin)"),
        s!("o", "O", OpenInBrowser, Scope::Pages(&["ticket"]), "Open in Jira"),
        s!("a", "A", StartAgent, Scope::Pages(&["ticket"]), "Start an agent on this ticket"),
        s!("c", "C", FocusComment, Scope::Pages(&["ticket"]), "Write a comment"),
        s!("s", "S", ChangeStatus, Scope::Pages(&["ticket"]), "Change the status"),
    ]
}

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys(table().into_iter().map(|s| s.binding));
    // In the open palette, Cmd-K again selects the query, so typing replaces it.
    cx.bind_keys([KeyBinding::new("cmd-k", SearchEverything, Some(crate::palette::CONTEXT))]);
    cx.bind_keys([KeyBinding::new("cmd-q", Quit, None)]);
    cx.bind_keys([KeyBinding::new("cmd-shift-=", ZoomIn, Some("Ultira"))]);
    // In a dialog, Enter runs the primary button unless another button has focus (Enter clicks
    // that one); Cmd-Enter runs it whatever has focus.
    let enter = format!("{} && !{}", crate::modal::DIALOG, crate::modal::CONTROL);
    cx.bind_keys([KeyBinding::new("enter", ConfirmDialog, Some(&enter)), KeyBinding::new("cmd-enter", ConfirmDialog, Some(crate::modal::DIALOG))]);
    cx.on_action(|_: &Quit, cx| cx.quit());
    // macOS people look for Settings… (⌘,) and Quit in the app menu.
    cx.set_menus([
        Menu::new("Ultira").items([MenuItem::action("Settings…", GoSettings), MenuItem::separator(), MenuItem::action("Quit Ultira", Quit)]),
        Menu::new("View").items([MenuItem::action("Zoom In", ZoomIn), MenuItem::action("Zoom Out", ZoomOut), MenuItem::action("Actual Size", ResetZoom)]),
    ]);
}

impl Hub {
    /// `page` key of the root key context.
    pub(crate) fn page_id(&self) -> &'static str {
        match self.view {
            _ if self.pr_page.open.is_some() => "pr",
            View::Home => "home",
            View::Tickets if self.ticket_open && self.current_issue().is_some() => "ticket",
            // No list under it for j/k, Enter or W to act on unseen.
            View::Tickets if self.ticket_loading_shown() => "ticket-loading",
            View::Tickets => "tickets",
            View::PullRequests => "pulls",
            View::Projects if self.project_open && self.selected.is_some() => "project",
            View::Projects => "projects",
            View::Agents if self.agents_page.worktrees => "worktrees",
            View::Agents => "agents",
            View::Work => "work",
            View::Settings => "settings",
        }
    }

    pub(crate) fn key_context(&self) -> KeyContext {
        let mut context = KeyContext::default();
        context.add("Ultira");
        context.set("page", self.page_id());
        if self.modal_open {
            context.add("Modal");
        }
        context
    }

    /// After moving to another page (a click on a row, the rail, a section key), the page takes
    /// focus so its shortcuts work right away.
    pub(crate) fn refocus_on_page_change(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // An open overlay holds focus (see `modal`) and adds `Modal` to the key context. The status
        // menu restores focus itself when it closes, so it only counts for `Modal`.
        self.settle_status_menu(window, cx);
        let overlay = self.hold_focus(window, cx);
        // The sheet's first step takes focus once it is known, inside the sheet holding it.
        self.focus_wrap_up(window, cx);
        self.modal_open = overlay || self.status_menu.is_open();

        let page = self.page_id();
        if self.focused_page == page {
            return;
        }
        self.focused_page = page;
        // The page you left drew these: unseen, Esc would close them before anything you see.
        self.close_answer_box(cx);
        self.confirm_remove = None;
        // A page that changes under the palette (a ticket finished loading) leaves you typing
        // there; Esc then gives focus to the page, the field you came from may be gone. Under a
        // dialog, the page gets focus when the dialog closes.
        match self.palette.as_mut() {
            Some(palette) => palette.return_focus = None,
            None if !overlay => window.focus(&self.focus, cx),
            None => {}
        }
    }

    /// The filter box of this view's list, if it has one.
    pub(crate) fn list_search(&self) -> Option<&Entity<InputState>> {
        match self.view {
            _ if self.pr_page.open.is_some() => None,
            View::Tickets => Some(&self.ticket_search),
            View::PullRequests => Some(&self.pr_search),
            View::Projects => Some(&self.project_search),
            View::Home | View::Agents | View::Work | View::Settings => None,
        }
    }

    /// Wires every shortcut action onto the root element.
    pub(crate) fn on_shortcuts(&self, root: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        root.on_action(cx.listener(|this, _: &GoHome, _, cx| this.go_to(View::Home, cx)))
            .on_action(cx.listener(|this, _: &GoTickets, _, cx| this.go_to(View::Tickets, cx)))
            .on_action(cx.listener(|this, _: &GoPulls, _, cx| this.go_to(View::PullRequests, cx)))
            .on_action(cx.listener(|this, _: &GoProjects, _, cx| this.go_to(View::Projects, cx)))
            .on_action(cx.listener(|this, _: &GoAgents, _, cx| this.go_to(View::Agents, cx)))
            .on_action(cx.listener(|this, _: &GoWork, _, cx| this.go_to(View::Work, cx)))
            // The app menu's Settings… (⌘,) gets here even while a dialog is open.
            .on_action(cx.listener(|this, _: &GoSettings, _, cx| {
                if !this.modal_open {
                    this.go_to(View::Settings, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &SearchEverything, window, cx| this.open_palette(window, cx)))
            .on_action(cx.listener(|this, _: &FocusPageSearch, window, cx| {
                if let Some(input) = this.list_search().cloned() {
                    focus_all(&input, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Refresh, _, cx| this.refresh_page(cx)))
            .on_action(cx.listener(|this, _: &ZoomIn, _, cx| this.zoom_by(crate::theme::ZOOM_STEP as i32, cx)))
            .on_action(cx.listener(|this, _: &ZoomOut, _, cx| this.zoom_by(-(crate::theme::ZOOM_STEP as i32), cx)))
            .on_action(cx.listener(|this, _: &ResetZoom, _, cx| this.zoom_by(0, cx)))
            .on_action(cx.listener(|this, _: &Dismiss, window, cx| this.dismiss(window, cx)))
            .on_action(cx.listener(|this, _: &ToggleShortcuts, _, cx| {
                this.shortcuts_open = !this.shortcuts_open;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &Next, _, cx| this.move_cursor(1, cx)))
            .on_action(cx.listener(|this, _: &Prev, _, cx| this.move_cursor(-1, cx)))
            .on_action(cx.listener(|this, _: &OpenSelected, _, cx| this.open_cursor(cx)))
            .on_action(cx.listener(|this, _: &SwitchBranch, _, cx| this.switch_to_cursor(cx)))
            .on_action(cx.listener(|this, _: &PinTicket, _, cx| {
                let target = if this.view == View::Home {
                    this.home_cursor().cloned()
                } else {
                    this.current_issue().filter(|_| this.ticket_open).map(|i| i.summary.clone()).or_else(|| this.ticket_cursor(cx).cloned())
                };
                if let Some(issue) = target {
                    let pinned = this.context.as_ref().is_some_and(|c| c.key == issue.key);
                    this.set_context((!pinned).then_some(issue), cx);
                }
            }))
            .on_action(cx.listener(|this, _: &OpenInBrowser, _, cx| {
                let url = if this.view == View::PullRequests || this.pr_page.open.is_some() { this.pr_target(cx).map(|pr| pr.url) } else { this.current_issue().map(|i| i.url.clone()) };
                if let Some(url) = url {
                    crate::sandbox::open_url(cx, &url);
                }
            }))
            .on_action(cx.listener(|this, _: &StartAgent, window, cx| this.open_agent_dialog(window, cx)))
            .on_action(cx.listener(|this, _: &FocusComment, window, cx| this.comment.update(cx, |s, cx| s.focus(window, cx))))
            .on_action(cx.listener(|this, _: &ChangeStatus, _, cx| this.open_status_menu(cx)))
            .on_action(cx.listener(|this, _: &OpenInIde, _, cx| {
                if let Some(project) = this.selected_project() {
                    let (ide, path) = (project.preferred.as_ref().map(|p| p.0.clone()).unwrap_or_default(), project.path.clone());
                    this.open_in(&ide, path, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &TabReview, _, cx| this.set_pr_tab(PrTab::Reviewing, cx)))
            .on_action(cx.listener(|this, _: &TabMine, _, cx| this.set_pr_tab(PrTab::Mine, cx)))
            .on_action(cx.listener(|this, _: &TabTicket, _, cx| {
                if this.pr_ticket().is_some() {
                    this.set_pr_tab(PrTab::Ticket, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &NextFilter, _, cx| {
                let tab = this.pr_tab;
                let narrowing = this.pr_filters.of_mut(tab);
                narrowing.filter = narrowing.filter.next(tab);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &TogglePreview, _, cx| {
                if this.view == View::Agents {
                    this.peek_at_cursor(cx);
                } else {
                    this.toggle_preview(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &CheckOutPr, _, cx| this.on_pr_target(Hub::checkout_pr, cx)))
            .on_action(cx.listener(|this, _: &CopyBranch, _, cx| this.on_pr_target(Hub::copy_branch, cx)))
            .on_action(cx.listener(|this, _: &ApprovePr, _, cx| this.on_pr_target(Hub::approve_pr, cx)))
            .on_action(cx.listener(|this, _: &UnapprovePr, _, cx| this.on_pr_target(Hub::unapprove_pr, cx)))
            .on_action(cx.listener(|this, _: &RequestChanges, _, cx| this.on_pr_target(Hub::request_changes_pr, cx)))
            .on_action(cx.listener(|this, _: &CommentOnPr, _, cx| this.on_pr_target(Hub::comment_pr, cx)))
            .on_action(cx.listener(|this, _: &ReadyForReview, _, cx| this.on_pr_target(Hub::ready_pr, cx)))
            .on_action(cx.listener(|this, _: &MergePr, _, cx| this.on_pr_target(Hub::merge_pr, cx)))
            .on_action(cx.listener(|this, _: &DeclinePr, _, cx| this.on_pr_target(Hub::decline_pr, cx)))
            .on_action(cx.listener(|this, _: &OpenBuild, _, cx| this.on_pr_target(Hub::open_build, cx)))
            .on_action(cx.listener(|this, _: &OpenPrPage, _, cx| {
                // The row under the cursor, else the one previewed.
                let id = this.pr_cursor.clone().filter(|c| this.pr_rows(cx).contains(c)).or_else(|| this.pr_preview.clone());
                if let Some(id) = id {
                    this.open_pr_page(&id, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ShowChanges, _, cx| this.set_page_tab(crate::pr_page::PageTab::Changes, cx)))
            .on_action(cx.listener(|this, _: &ShowTimeline, _, cx| this.set_page_tab(crate::pr_page::PageTab::Timeline, cx)))
            .on_action(cx.listener(|this, _: &OpenPrTicket, _, cx| this.open_pr_ticket(cx)))
    }

    /// Runs a PR action on the previewed PR, else the one under the cursor.
    fn on_pr_target(&mut self, run: fn(&mut Hub, &ultira_forge::PullRequest, &mut Context<Hub>), cx: &mut Context<Self>) {
        if let Some(pr) = self.pr_target(cx) {
            run(self, &pr, cx);
        }
    }

    /// Switches view, always to its list (Back returns to the page you were on).
    pub(crate) fn go_to(&mut self, view: View, cx: &mut Context<Self>) {
        self.ticket_open = false;
        self.project_open = false;
        self.pr_page.open = None;
        self.set_view(view, cx);
    }

    fn refresh_page(&mut self, cx: &mut Context<Self>) {
        match self.page_id() {
            "ticket" => self.refresh_open_ticket_now(cx),
            "pr" => self.refresh_pr_page(cx),
            "tickets" if self.jira.is_some() => self.load_issues(cx),
            "pulls" => self.refresh_prs(cx),
            "projects" | "project" => self.rescan(cx),
            "agents" => self.refresh_agents(cx),
            "worktrees" => {
                self.rescan(cx);
                self.refresh_agents(cx);
            }
            "home" => {
                if self.jira.is_some() {
                    self.load_issues(cx);
                }
                self.load_pr_overview(cx);
                self.load_prs(cx);
                self.refresh_agents(cx);
            }
            _ => {}
        }
        cx.notify();
    }

    /// Escape: close what's open, else clear the search you're in, else leave the text field,
    /// else go back to the list, else clear the list's search, else its stat-card filter.
    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed_in = [&self.ticket_search, &self.project_search, &self.pr_search]
            .into_iter()
            .find(|i| i.read(cx).focus_handle(cx).is_focused(window) && !i.read(cx).value().is_empty())
            .cloned();
        if self.palette.is_some() {
            self.close_palette(window, cx);
        } else if self.shortcuts_open {
            self.shortcuts_open = false;
        } else if self.confirm.is_some() {
            self.confirm = None;
        } else if self.wrap_ups.sheet.is_some() {
            self.close_wrap_up(cx);
        } else if self.agent_dialog.is_some() {
            // A running start keeps its dialog (and its error, if any).
            if !self.agent_dialog.as_ref().is_some_and(|d| d.busy) {
                self.agent_dialog = None;
            }
        } else if self.branch_dialog.is_some() {
            self.branch_dialog = None;
        } else if self.bulk.ask.is_some() {
            self.close_cleanup_ask(cx);
        } else if self.pr_dialog.is_some() {
            if !self.pr_dialog.as_ref().is_some_and(|d| d.busy) {
                self.pr_dialog = None;
            }
        } else if self.confirm_remove.is_some() {
            self.confirm_remove = None;
        } else if self.answering.composing() {
            self.close_answer_box(cx);
        } else if let Some(input) = typed_in {
            self.clear_search(&input, window, cx);
        } else if !self.focus.is_focused(window) {
            window.focus(&self.focus, cx);
        } else if self.composer_shown() {
            self.cancel_composer(cx);
        } else if self.pr_page.open.is_some() {
            self.close_pr_page(cx);
        } else if self.pr_preview.is_some() && self.view == View::PullRequests {
            self.pr_preview = None;
        } else if self.ticket_open && self.view == View::Tickets {
            self.leave_ticket(cx);
        } else if self.project_open && self.view == View::Projects {
            self.project_open = false;
        } else if let Some(input) = self.list_search().filter(|i| !i.read(cx).value().is_empty()).cloned() {
            self.clear_search(&input, window, cx);
        } else if self.view == View::Agents && self.agents_page.worktrees {
            self.agents_page.worktrees = false;
        } else if self.view == View::Agents && self.agents_page_peek() {
            self.agents_page.peek = None;
        } else if self.view == View::Projects && self.project_filter != ProjectFilter::All {
            self.set_project_filter(ProjectFilter::All, cx);
        } else if self.view == View::PullRequests && self.pr_filters.of(self.pr_tab).filter != PrFilter::All {
            self.pr_filters.of_mut(self.pr_tab).filter = PrFilter::All;
        } else if self.view == View::Agents && self.agents_page.filter != AgentFilter::All {
            self.agents_page.filter = AgentFilter::All;
        }
        cx.notify();
    }

    /// The ticket under the Tickets list's cursor, if the search leaves it in the list.
    pub(crate) fn ticket_cursor(&self, cx: &App) -> Option<&IssueSummary> {
        let key = self.selected_issue.as_ref()?;
        self.filtered_issues(cx).into_iter().find(|i| &i.key == key)
    }

    /// Enter in a search: the results take focus, with the cursor on the first one unless it is
    /// among them already, so a second Enter opens a row you can see.
    pub(crate) fn focus_results(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        let shown = match self.view {
            View::Home => self.home_cursor().is_some(),
            View::Tickets => self.ticket_cursor(cx).is_some(),
            View::PullRequests => self.pr_cursor.as_ref().is_some_and(|c| self.pr_rows(cx).contains(c)),
            View::Agents => self.agent_cursor().is_some(),
            View::Projects | View::Work | View::Settings => true,
        };
        if !shown {
            self.move_cursor(1, cx);
        }
    }

    /// j/k on the list pages.
    fn move_cursor(&mut self, by: isize, cx: &mut Context<Self>) {
        let step = |at: Option<usize>, len: usize| -> Option<usize> {
            if len == 0 {
                return None;
            }
            Some(match at {
                None => if by > 0 { 0 } else { len - 1 },
                Some(i) => i.saturating_add_signed(by).min(len - 1),
            })
        };
        if self.pr_page.open.is_some() {
            return self.step_page_file(by, cx);
        }
        match self.view {
            View::Home | View::Tickets => {
                let keys: Vec<String> = if self.view == View::Home {
                    self.assigned_by_status().iter().take(crate::home::HOME_ROWS).map(|i| i.key.clone()).collect()
                } else {
                    self.filtered_issues(cx).iter().map(|i| i.key.clone()).collect()
                };
                let at = self.selected_issue.as_ref().and_then(|k| keys.iter().position(|x| x == k));
                if let Some(i) = step(at, keys.len()) {
                    self.selected_issue = Some(keys[i].clone());
                }
            }
            View::Projects if self.project_open => self.move_branch_cursor(by),
            View::Projects => {
                let at = self.selected.and_then(|s| self.visible.iter().position(|v| *v == s));
                if let Some(i) = step(at, self.visible.len()) {
                    self.selected = Some(self.visible[i]);
                }
            }
            View::PullRequests => {
                // Remember which PR, not which row: filters and refreshes reorder the list.
                let ids = self.pr_rows(cx);
                let at = self.pr_cursor.as_ref().and_then(|c| ids.iter().position(|id| id == c));
                self.pr_cursor = step(at, ids.len()).map(|i| ids[i].clone());
                if let Some(id) = self.pr_cursor.clone() {
                    self.show_departed(&id, cx);
                }
                // An open preview follows the cursor: the keys act on the row you see selected.
                if let Some(id) = self.pr_cursor.clone().filter(|_| self.pr_preview.is_some()) {
                    self.preview_pr(id, cx);
                }
            }
            View::Agents => {
                let ids: Vec<String> = self.listed_agents().iter().map(|a| a.session_id.clone()).collect();
                let at = self.agents_page.cursor.as_ref().and_then(|c| ids.iter().position(|id| id == c));
                self.agents_page.cursor = step(at, ids.len()).map(|i| ids[i].clone());
            }
            _ => {}
        }
        cx.notify();
    }

    fn open_cursor(&mut self, cx: &mut Context<Self>) {
        match self.view {
            View::Home => {
                if let Some(key) = self.home_cursor().map(|i| i.key.clone()) {
                    self.open_ticket(key, cx);
                }
            }
            View::Tickets => {
                if let Some(key) = self.ticket_cursor(cx).map(|i| i.key.clone()) {
                    self.open_ticket(key, cx);
                }
            }
            View::Projects => {
                if let Some(index) = self.selected {
                    self.open_project(index, cx);
                }
            }
            // The preview pane; O opens the provider's page.
            View::PullRequests => {
                if let Some(id) = self.pr_cursor.clone().filter(|c| self.pr_rows(cx).contains(c)) {
                    self.preview_pr(id, cx);
                }
            }
            // Like the row's jump button; an ended session has none and unfolds what it left.
            View::Agents => match self.agent_cursor().cloned() {
                Some(agent) if agent.state == ultira_agents::State::Done => self.toggle_agent_changes(crate::agents::PAGE_PLACE, &agent, cx),
                Some(agent) => self.open_agent(&agent, cx),
                None => {}
            },
            _ => {}
        }
    }

    /// The agent under the Agents page's cursor, if the filters leave it listed.
    pub(crate) fn agent_cursor(&self) -> Option<&ultira_agents::Agent> {
        let id = self.agents_page.cursor.as_ref()?;
        self.listed_agents().into_iter().find(|a| &a.session_id == id)
    }

    /// `?`: the shortcuts for this page, then the ones that work everywhere.
    pub(crate) fn render_shortcuts(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.shortcuts_open {
            return None;
        }
        let page = self.page_id();
        let mut here: Vec<(String, &str)> = Vec::new();
        let mut everywhere: Vec<(String, &str)> = Vec::new();
        for s in table() {
            // Two keys for one thing (j / ↓): show them together once.
            let list = match s.scope {
                Scope::Pages(pages) if pages.contains(&page) => &mut here,
                Scope::Pages(_) => continue,
                _ => &mut everywhere,
            };
            match list.iter_mut().find(|(_, label)| *label == s.label) {
                Some(entry) => entry.0 = format!("{} {}", entry.0, s.keys),
                None => list.push((s.keys.to_string(), s.label)),
            }
        }
        let section = |title: &str, rows: Vec<(String, &str)>| {
            v_flex().gap_2().child(ui::section_label(title)).children(rows.into_iter().map(|(keys, label)| {
                h_flex()
                    .gap_3()
                    .child(h_flex().w(px(110.)).flex_shrink_0().gap_1().children(keys.split(' ').map(ui::kbd)))
                    .child(div().flex_1().min_w_0().text_size(px(14.)).text_color(c(TEXT_MUTED)).child(label.to_string()))
            }))
        };
        Some(
            div()
                .id("shortcuts-backdrop")
                .absolute()
                .inset_0()
                // The page underneath gets no hover, tooltips or clicks.
                .occlude()
                .bg(gpui_kit::black().opacity(0.6))
                .flex()
                .items_center()
                .justify_center()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.shortcuts_open = false;
                    cx.notify();
                }))
                .child(
                    v_flex()
                        .id("shortcuts")
                        .w(px(520.))
                        // Never wider than the window (a high zoom, a small window).
                        .max_w(relative(0.94))
                        // Long pages (Pull requests) list more keys than a small window is tall:
                        // title and footer stay, the lists scroll.
                        .max_h(relative(0.94))
                        .p_5()
                        .gap_5()
                        .rounded(px(14.))
                        .bg(c(CARD))
                        .border_1()
                        .border_color(c(BORDER))
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(h_flex().child(div().flex_1().text_size(px(20.)).font_bold().child("Keyboard shortcuts")).child(ui::kbd("Esc")))
                        .child(
                            v_flex()
                                .id("shortcuts-lists")
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .gap_5()
                                .when(!here.is_empty(), |el| el.child(section("On this page", here)))
                                .child(section("Everywhere", everywhere)),
                        )
                        .child(div().text_size(px(12.)).text_color(c(TEXT_FAINT)).child("Single keys pause while you type in a field. In a search, Enter goes to the results. ⌘K runs these and more by name: type > for commands only."))
                        .trap("shortcuts", &self.shortcuts_focus),
                )
                .into_any_element(),
        )
    }
}

/// The shortcut table as palette commands (label, keys, action): what works on `page` and
/// everywhere, minus the keys that only move around a list or open the palette itself, and those
/// that act on the page's subject: the palette names it in its own commands for them.
pub(crate) fn palette_actions(page: &str) -> Vec<(&'static str, String, Box<dyn Action>)> {
    let mut out: Vec<(&'static str, String, Box<dyn Action>)> = Vec::new();
    for s in table() {
        let action = s.binding.action();
        if !in_palette(action) {
            continue;
        }
        if let Scope::Pages(pages) = s.scope
            && !pages.contains(&page)
        {
            continue;
        }
        match out.iter_mut().find(|(label, ..)| *label == s.label) {
            Some(entry) => entry.1 = format!("{} {}", entry.1, s.keys),
            None => out.push((s.label, s.keys.to_string(), action.boxed_clone())),
        }
    }
    out
}

fn in_palette(action: &dyn Action) -> bool {
    let kind = action.as_any();
    let moves = kind.is::<SearchEverything>() || kind.is::<Dismiss>() || kind.is::<Next>() || kind.is::<Prev>() || kind.is::<OpenSelected>() || kind.is::<SwitchBranch>();
    let ticket = kind.is::<PinTicket>() || kind.is::<StartAgent>() || kind.is::<FocusComment>() || kind.is::<ChangeStatus>() || kind.is::<OpenInBrowser>();
    let pr = kind.is::<CheckOutPr>() || kind.is::<CopyBranch>() || kind.is::<ApprovePr>() || kind.is::<UnapprovePr>() || kind.is::<RequestChanges>() || kind.is::<CommentOnPr>();
    let pr = pr || kind.is::<DeclinePr>() || kind.is::<ReadyForReview>() || kind.is::<OpenBuild>() || kind.is::<MergePr>() || kind.is::<OpenPrPage>();
    !(moves || ticket || pr || kind.is::<OpenInIde>())
}

/// The keys that run `action` on `page` ("A"), shown beside the palette's command that does the same.
pub(crate) fn keys_for(action: &dyn Action, page: &str) -> Option<String> {
    let keys: Vec<&str> = table()
        .into_iter()
        .filter(|s| s.binding.action().partial_eq(action) && !matches!(s.scope, Scope::Pages(pages) if !pages.contains(&page)))
        .map(|s| s.keys)
        .collect();
    (!keys.is_empty()).then(|| keys.join(" "))
}

/// Focuses a search with its text selected, so typing replaces it.
pub(crate) fn focus_all(input: &Entity<InputState>, window: &mut Window, cx: &mut Context<Hub>) {
    input.update(cx, |s, cx| {
        s.focus(window, cx);
        s.select_all(window, cx);
    });
}

#[cfg(test)]
mod tests {
    use super::{ApprovePr, GoHome, OpenInBrowser, Scope, keys_for, palette_actions, table};

    #[test]
    fn no_key_is_bound_twice_on_the_same_page() {
        let shortcuts = table();
        for (i, a) in shortcuts.iter().enumerate() {
            for b in &shortcuts[i + 1..] {
                if a.keys != b.keys {
                    continue;
                }
                let clash = match (a.scope, b.scope) {
                    (Scope::Pages(x), Scope::Pages(y)) => x.iter().any(|p| y.contains(p)),
                    _ => true,
                };
                assert!(!clash, "{} is bound to both '{}' and '{}'", a.keys, a.label, b.label);
            }
        }
    }

    #[test]
    fn a_command_shows_the_keys_that_do_the_same_on_its_page() {
        assert_eq!(keys_for(&ApprovePr, "pulls").as_deref(), Some("A"));
        assert_eq!(keys_for(&ApprovePr, "home"), None);
        assert_eq!(keys_for(&OpenInBrowser, "ticket").as_deref(), Some("O"));
        assert_eq!(keys_for(&GoHome, "settings").as_deref(), Some("⌘1"));
        // The subject's own commands name it: the table's unnamed "Approve it" stays out.
        assert!(!palette_actions("pulls").iter().any(|(label, ..)| *label == "Approve it"));
        assert!(palette_actions("pulls").iter().any(|(label, ..)| *label == "Next quick filter"));
    }
}
