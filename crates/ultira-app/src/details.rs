//! The ticket page's right column: details, branches (local checkouts or what the server knows
//! via Jira), commits and pull requests — each its own card.

use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use crate::theme::px;
use ultira_agents::State;
use ultira_forge::{PrState, PullRequest, Queue, RepoRef, same_repo};
use ultira_git::{NewWorktreeReason, Plan, RepoStatus, Switching};

use crate::hub::{BranchTab, Hub};
use crate::theme::{self, BLUE, BORDER, GREEN, RED, TEXT, TEXT_FAINT, TEXT_MUTED, VIOLET, c};
use crate::tickets::ago;
use crate::toast::ToastKind;
use crate::ui::{self, TooltipText};

impl Hub {
    pub(crate) fn render_ticket_side(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(issue) = self.current_issue() else { return div().into_any_element() };
        let s = &issue.summary;
        let prop = |label: &'static str, value: AnyElement| {
            h_flex()
                .flex_shrink_0()
                .min_h(px(34.))
                .px_5()
                .gap_3()
                .child(div().w(px(84.)).flex_shrink_0().text_size(px(14.)).text_color(c(TEXT_FAINT)).child(label))
                .child(div().flex_1().min_w_0().text_size(px(14.)).child(value))
        };
        let person = |user: Option<&ultira_atlassian::User>| match user {
            Some(u) => h_flex()
                .gap_2()
                .child(ui::avatar_img(&u.name, u.avatar.as_deref(), 22.))
                .child(div().truncate().child(u.name.clone()))
                .into_any_element(),
            None => div().text_color(c(TEXT_MUTED)).child("Unassigned").into_any_element(),
        };

        let details = ui::card()
            .flex_shrink_0()
            .child(ui::card_header("Details", "").child(self.render_status_select(&s.status.name, theme::status_hex(s.status.category), cx)))
            .child(
                v_flex()
                    .pb_3()
                    .child(prop("Assignee", person(s.assignee.as_ref())))
                    .child(prop("Reporter", person(issue.reporter.as_ref())))
                    .child(prop("Priority", crate::tickets::priority_badge(s.priority.as_deref()).text_size(px(15.)).text_color(c(TEXT)).into_any_element()))
                    .child(prop("Created", div().child(ago(&issue.created)).into_any_element()))
                    .child(prop("Updated", div().child(ago(&s.updated)).into_any_element()))
                    .when(!issue.labels.is_empty(), |el| {
                        el.child(prop(
                            "Labels",
                            h_flex().flex_wrap().gap_1().children(issue.labels.iter().map(|l| ui::pill(l.clone(), VIOLET))).into_any_element(),
                        ))
                    }),
            );

        let seg = |id: &'static str, label: &'static str, value: BranchTab| {
            ui::segment(id, label, self.branch_tab == value).on_click(cx.listener(move |this, _, _, cx| {
                this.branch_tab = value;
                cx.notify();
            }))
        };
        let branches = ui::card()
            .flex_shrink_0()
            .child(ui::card_header("Branches", "").child(ui::segmented().child(seg("branches-local", "Local", BranchTab::Local)).child(seg("branches-server", "Server", BranchTab::Server))))
            .child(match self.branch_tab {
                BranchTab::Local => self.render_local_branches(&s.key, cx),
                BranchTab::Server => self.render_server_branches(cx),
            });

        let prs = self.prs_for_ticket(&s.key).pull_requests;
        let me = self.me_names();
        let looking = self.ticket_prs_loading(&s.key);
        let pulls = ui::card()
            .flex_shrink_0()
            .child(ui::card_header("Pull requests", if looking && prs.is_empty() { String::new() } else { prs.len().to_string() }))
            .when(prs.is_empty(), |el| el.child(div().px_5().pb_4().child(ui::faint(if looking { "Looking for pull requests…" } else { "None linked yet" }))))
            .children(prs.iter().enumerate().map(|(i, pr)| {
                let target = pr.identity();
                // A double-click opens its page; a click its side panel, unless a second follows.
                compact_pr(i, pr, self.review_of(pr), &me).on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    this.click_pr_row(target.clone(), event.click_count(), true, window, cx);
                }))
            }));

        let agents = self.render_agents_panel(crate::agents::TICKET_PLACE, self.agents_for_ticket(&s.key), true, cx);
        let side = v_flex().flex_shrink_0().gap_5();
        let side = if side_stacked() { side.w_full() } else { side.w(px(380.)) };
        side.child(details).child(branches).child(pulls).child(agents).into_any_element()
    }

    /// Local checkouts of the ticket's branches, with open / create-PR actions.
    fn render_local_branches(&self, key: &str, cx: &mut Context<Self>) -> AnyElement {
        let rows: Vec<(usize, String)> = self
            .projects
            .iter()
            .enumerate()
            .flat_map(|(i, p)| p.status.iter().flat_map(|s| s.branches.iter()).filter(|b| ultira_git::branch_mentions(b, key)).map(move |b| (i, b.clone())))
            .collect();
        if rows.is_empty() {
            return v_flex()
                .px_5()
                .pb_4()
                .gap_3()
                .child(ui::faint("No local branch yet. Pick a project and create one for this ticket."))
                .child(ui::outline_button("create-ticket-branch", Some(IconName::GitBranchPlus), "Create a branch").on_click(cx.listener(|this, _, window, cx| {
                    if let Some(ticket) = this.current_issue().map(|i| i.summary.clone()) {
                        this.open_branch_dialog(ticket, None, window, cx);
                    }
                })))
                .into_any_element();
        }
        v_flex()
            .pb_2()
            .children(rows.into_iter().enumerate().map(|(n, (project, branch))| {
                let p = &self.projects[project];
                let name = p.name.clone();
                let (place, tip) = self.branch_place(project, &branch, true);
                let ahead = self.to_push(project, &branch);
                let ide = p.preferred.as_ref().map(|i| i.0.clone());
                let open_branch = branch.clone();
                side_row(("local-branch", n))
                    .child(ui::icon_tile(IconName::GitBranch, theme::accent(), 30.))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(ui::truncated(name).text_size(px(14.)).font_medium())
                            .child(ui::truncated(if ahead > 0 { format!("{branch} · {place} · {ahead} to push") } else { format!("{branch} · {place}") }).text_size(px(13.)).text_color(c(TEXT_FAINT))),
                    )
                    .children(self.pr_for_branch(project, &branch).map(|pr| pr_pill(SharedString::from(format!("local-pr-{n}")), pr)))
                    .child(self.branch_actions("local", n, project, &branch, cx))
                    .when_some(ide, |el, ide| {
                        el.child(
                            crate::projects::ide_button(("open-local", n), &ide)
                                .tooltip_text(tip)
                                .on_click(cx.listener(move |this, _, _, cx| this.open_branch(project, open_branch.clone(), cx))),
                        )
                    })
            }))
            .into_any_element()
    }

    /// Commits on a local branch that its (still existing) upstream lacks.
    pub(crate) fn to_push(&self, project: usize, branch: &str) -> u32 {
        let info = self.projects[project].status.as_ref().and_then(|s| s.branch_info.get(branch));
        info.filter(|i| i.has_upstream && !i.upstream_gone).map_or(0, |i| i.ahead)
    }

    /// Push while commits wait for it, and Create PR unless an open, draft or merged one exists
    /// or the branch is merged or its remote branch gone.
    pub(crate) fn branch_actions(&self, id: &str, n: usize, project: usize, branch: &str, cx: &mut Context<Self>) -> Div {
        h_flex().children(self.push_button(id, n, project, branch, cx)).children(self.create_pr_button(id, n, project, branch, cx))
    }

    /// Push, while the branch has commits its upstream lacks.
    pub(crate) fn push_button(&self, id: &str, n: usize, project: usize, branch: &str, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let ahead = self.to_push(project, branch);
        let push_branch = branch.to_string();
        (ahead > 0).then(|| {
            ui::ghost_icon(SharedString::from(format!("{id}-push-{n}")), IconName::CloudUpload)
                .tooltip_text(format!("Push {ahead} commit{} to origin", if ahead == 1 { "" } else { "s" }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.push_branch(project, push_branch.clone(), cx);
                }))
        })
    }

    /// Create PR, unless an open, draft or merged one exists or the branch is merged or its
    /// remote branch gone.
    pub(crate) fn create_pr_button(&self, id: &str, n: usize, project: usize, branch: &str, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let gone = self.projects[project].status.as_ref().and_then(|s| s.branch_info.get(branch)).is_some_and(|i| i.upstream_gone);
        let creatable = !gone && !self.branch_finished(project, branch) && self.pr_for_branch(project, branch).is_none_or(|pr| pr.state == PrState::Declined);
        let pr_branch = branch.to_string();
        creatable.then(|| {
            ui::ghost_icon(SharedString::from(format!("{id}-create-pr-{n}")), IconName::GitPullRequestCreate)
                .tooltip_text("Create pull request")
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.open_pr_dialog(project, pr_branch.clone(), window, cx);
                }))
        })
    }

    /// Where `branch` lives in the project, and what opening it (`open`: in the IDE) or switching
    /// to it will do about it.
    pub(crate) fn branch_place(&self, project: usize, branch: &str, open: bool) -> (String, String) {
        let p = &self.projects[project];
        let ide = p.preferred.as_ref().map_or("your IDE", |(id, _)| ultira_ide::product_name(id));
        // A new worktree opens in the IDE either way: there is nothing to switch to otherwise.
        let in_ide = p.preferred.as_ref().map(|(id, _)| format!(", in {}", ultira_ide::product_name(id))).unwrap_or_default();
        let Some(status) = p.status.as_ref() else { return ("".into(), format!("Open in {ide}")) };
        let current = status.branch.clone().unwrap_or_else(|| "a detached HEAD".into());
        let agents = self.main_checkout_agents(project);
        let plan = match status.checkout_plan(branch, self.switching(project)) {
            // An agent works there, whatever else: only a new worktree will do.
            Plan::NewWorktree(_) if self.switching(project) == Switching::Never => Plan::NewWorktree(NewWorktreeReason::MainCheckoutBusy),
            plan => plan,
        };
        let (place, tip) = match plan {
            Plan::Current => ("checked out".into(), if open { format!("Open {} in {ide}", p.name) } else { format!("{branch} is checked out") }),
            Plan::InWorktree(path) => {
                let place = match self.agent_in_worktree(&path) {
                    Some(a) => format!("{} works on it in a worktree", a.tool.name()),
                    None if path.components().any(|c| c.as_os_str() == ".claude") => "in a Claude Code worktree".into(),
                    None => "in a worktree".into(),
                };
                let what = if open { format!("Opens the worktree in {ide}") } else { "Checked out in a worktree".to_string() };
                let tip = format!("{what}\n{}\nRemove it to switch {} to {branch}", crate::projects::short_home(&path), p.name);
                (place, tip)
            }
            Plan::Switch => {
                let and_open = if open { format!(" and open it in {ide}") } else { String::new() };
                let (place, tip) = (format!("switches from {current}"), format!("Switch {} from {current} to {branch}{and_open}", p.name));
                // Any agent left in the main checkout is idle (a busy one keeps it as it is).
                match agents.first() {
                    Some(a) => (format!("{place}, where {} is idle", a.tool.name()), format!("{tip}\n{} is idle there and will continue on {branch}", a.tool.name())),
                    None => (place, tip),
                }
            }
            // On a detached HEAD there is no branch for a stash to wait on: only a new worktree.
            Plan::NewWorktree(reason @ NewWorktreeReason::LocalChanges) if status.branch.is_some() => (
                format!("asks first: {} on {current}", ui::count(status.dirty_files, "changed file")),
                format!("{}\nAsks whether to stash them and switch, or open {branch} in a new worktree{in_ide}", self.worktree_reason(project, reason)),
            ),
            Plan::NewWorktree(reason @ NewWorktreeReason::UntrackedFiles(n)) => (
                format!("asks first: {} on {current}", ui::count(n, "untracked file")),
                format!(
                    "{}, which a switch would take along to {branch}\nAsks whether to switch anyway or open {branch} in a new worktree{in_ide}",
                    self.worktree_reason(project, reason)
                ),
            ),
            Plan::NewWorktree(reason) => (
                "asks first: only in a new worktree".into(),
                format!("{}, so {branch} can only open in a new worktree next to it{in_ide}\nAsks first", self.worktree_reason(project, reason)),
            ),
        };
        if status.branches.iter().any(|b| b == branch) {
            return (place, tip);
        }
        (place, format!("New branch {branch} {}\n{tip}", new_branch_from(status)))
    }

    /// Why a branch gets a new worktree instead of the project's main checkout, as a clause.
    pub(crate) fn worktree_reason(&self, project: usize, reason: NewWorktreeReason) -> String {
        let p = &self.projects[project];
        let on = p.branch().unwrap_or("a detached HEAD");
        match reason {
            NewWorktreeReason::LocalChanges => format!("{} has uncommitted changes on {on}", p.name),
            NewWorktreeReason::OperationInProgress(what) => format!("{} is in the middle of {what}", p.name),
            NewWorktreeReason::UnsavedDetachedCommits => format!("{} is on a detached HEAD with commits no branch has", p.name),
            NewWorktreeReason::MainCheckoutBusy => {
                let agent = self.main_checkout_agents(project).into_iter().find(|a| a.state != State::Idle);
                format!("{} is busy in {}", agent.map_or("an agent", |a| a.tool.name()), p.name)
            }
            NewWorktreeReason::UntrackedFiles(n) => format!("{} has {} on {on}", p.name, ui::count(n, "untracked file")),
            NewWorktreeReason::UntrackedInTheWay => format!("{} has untracked or ignored files the branch would overwrite", p.name),
        }
    }

    /// The project's repository on its forge, from its `origin` remote.
    pub(crate) fn project_repo(&self, project: usize) -> Option<RepoRef> {
        let server = self.forges.bitbucket_server.as_ref().map(|s| s.host().to_string());
        RepoRef::parse(self.projects[project].status.as_ref()?.remote_url.as_deref()?, server.as_deref())
    }

    /// The PR belongs to this project's repository, not just to a branch of the same name
    /// (see [`PullRequest::in_repo`]).
    pub(crate) fn pr_in_project(&self, pr: &PullRequest, project: usize) -> bool {
        let others = (0..self.projects.len()).filter(|&i| i != project).filter_map(|i| self.project_repo(i));
        self.project_repo(project).is_some_and(|repo| pr.in_repo(&repo, others))
    }

    /// Branches and commits Jira's development panel knows about (pushed to Bitbucket / GitHub).
    fn render_server_branches(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.dev_loading && self.remote_branches.is_empty() {
            return div().px_5().pb_4().child(ui::faint("Asking Jira…")).into_any_element();
        }
        let branches = v_flex()
            .when(self.remote_branches.is_empty(), |el| el.child(div().px_5().pb_3().child(ui::faint("No branches linked in Jira yet."))))
            .children(self.remote_branches.iter().enumerate().map(|(n, b)| {
                let url = b.url.clone();
                let pr = self.known_prs().filter(|p| p.source_branch.as_deref() == Some(b.name.as_str()) && same_repo(&p.repo, &b.repo)).min_by_key(|p| p.state);
                let local = (0..self.projects.len()).find(|&i| self.project_repo(i).is_some_and(|r| same_repo(&b.repo, &r.full_name())));
                let create_url = b.create_pr_url.clone();
                let branch = b.name.clone();
                side_row(("server-branch", n))
                    .on_click(move |_, _, cx| crate::sandbox::open_url(cx, &url))
                    .child(ui::icon_tile(IconName::Cloud, BLUE, 30.))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(ui::truncated(b.name.clone()).text_size(px(14.)).font_medium())
                            .child(ui::truncated(b.last_commit.as_ref().map(|c| c.message.clone()).unwrap_or_else(|| b.repo.clone())).text_size(px(13.)).text_color(c(TEXT_FAINT))),
                    )
                    .children(pr.map(|pr| pr_pill(SharedString::from(format!("server-pr-{n}")), pr)))
                    .map(|el| match local {
                        Some(project) => el.child(self.branch_actions("server", n, project, &branch, cx)),
                        None if pr.is_none_or(|pr| pr.state == PrState::Declined) => {
                            el.child(ui::ghost_icon(("server-create-pr", n), IconName::GitPullRequestCreate).tooltip_text("Create pull request").on_click(cx.listener(
                                move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    match &create_url {
                                        Some(url) => crate::sandbox::open_url(cx, url),
                                        None => this.toast(ToastKind::Info, "Clone the repository to create a pull request from Ultira", None),
                                    }
                                },
                            )))
                        }
                        None => el,
                    })
            }));
        let commits = v_flex()
            .mt_2()
            .pt_2()
            .border_t_1()
            .border_color(c(BORDER))
            .child(h_flex().px_5().py_2().child(ui::th(&format!("Commits · {}", self.commits.len()))))
            .when(self.commits.is_empty(), |el| el.child(div().px_5().pb_3().child(ui::faint("No commits linked in Jira yet."))))
            .children(self.commits.iter().take(20).enumerate().map(|(n, commit)| {
                let url = commit.url.clone();
                side_row(("commit", n))
                    .on_click(move |_, _, cx| crate::sandbox::open_url(cx, &url))
                    .child(
                        Icon::new(if commit.merge { IconName::GitMerge } else { IconName::GitCommitHorizontal })
                            .small()
                            .text_color(if commit.merge { c(VIOLET) } else { c(TEXT_FAINT) }),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(ui::truncated(commit.message.clone()).text_size(px(14.)))
                            .child(ui::faint(format!("{} · {} · {}", commit.id, commit.author, ago(&commit.timestamp))).truncate()),
                    )
            }));
        v_flex().pb_2().child(branches).child(commits).into_any_element()
    }
}

/// `from origin/main (local main is 2 behind)`: where a new branch would start (see
/// [`ultira_git::checkout_branch`]).
pub(crate) fn new_branch_from(status: &RepoStatus) -> String {
    let base = status.new_branch_base();
    let default = status.default_branch.as_deref().unwrap_or_default();
    match status.branch_info.get(default).map_or(0, |i| i.behind) {
        behind if behind > 0 && base.starts_with("origin/") => format!("from {base} (local {default} is {behind} behind)"),
        _ => format!("from {base}"),
    }
}

fn side_row(id: impl Into<ElementId>) -> Stateful<Div> {
    h_flex().id(id).flex_shrink_0().min_h(px(50.)).px_5().gap_3().cursor_pointer().hover(|el| el.bg(c(theme::HOVER)))
}

/// `#217 draft`, opening the PR on click.
pub(crate) fn pr_pill(id: impl Into<ElementId>, pr: &PullRequest) -> Stateful<Div> {
    let url = pr.url.clone();
    let tip = format!("Pull request #{} · {} · {}\nClick to open it in {}", pr.number, pr_state_label(pr.state), pr.title, pr.provider.label());
    div()
        .id(id)
        .flex_shrink_0()
        .cursor_pointer()
        .child(ui::pill(format!("#{} {}", pr.number, pr_state_label(pr.state)), pr_hex(pr.state)))
        .tooltip_text(tip)
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            crate::sandbox::open_url(cx, &url);
        })
}

pub(crate) fn pr_state_label(state: PrState) -> &'static str {
    match state {
        PrState::Open => "open",
        PrState::Draft => "draft",
        PrState::Merged => "merged",
        PrState::Declined => "declined",
    }
}

pub(crate) fn pr_hex(state: PrState) -> u32 {
    match state {
        PrState::Open => GREEN,
        PrState::Draft => TEXT_MUTED,
        PrState::Merged => VIOLET,
        PrState::Declined => RED,
    }
}

pub(crate) fn pr_icon(state: PrState) -> IconName {
    match state {
        PrState::Merged => IconName::GitMerge,
        PrState::Declined => IconName::GitPullRequestClosed,
        PrState::Draft => IconName::GitPullRequestDraft,
        PrState::Open => IconName::GitPullRequest,
    }
}

/// A PR on the ticket page (`review`: where it stands for you when it asks for your review); the
/// caller decides what a click does.
fn compact_pr(index: usize, pr: &PullRequest, review: Option<Queue>, me: &[String]) -> Stateful<Div> {
    let (badge, hex) = crate::pulls::badge(pr, review);
    side_row(("side-pr", index))
        .items_start()
        .py_3()
        .child(ui::icon_tile(pr_icon(pr.state), pr_hex(pr.state), 30.))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(ui::truncated(pr.title.clone()).text_size(px(14.)).text_color(c(TEXT)))
                .child(
                    ui::truncated(match (&pr.source_branch, &pr.target_branch) {
                        (Some(s), Some(t)) => format!("#{} · {s} → {t}", pr.number),
                        _ => format!("#{} · {}", pr.number, pr.repo),
                    })
                    .text_size(px(13.))
                    .text_color(c(TEXT_FAINT)),
                )
                .child(crate::pulls::pr_facts(pr, me, review, false).flex_wrap()),
        )
        .child(ui::pill(badge, hex))
}

/// The ticket page's side column (Details, branches, PRs, agents) goes under the description
/// where the page can't hold both side by side (a high zoom, a small window).
pub(crate) fn side_stacked() -> bool {
    crate::theme::page_width() < 820.
}
