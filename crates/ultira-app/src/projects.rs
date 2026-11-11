//! Projects: a table of every local repository and a project page with IDE launchers, the
//! ticket-context action, worktrees and branches.

use std::path::{Path, PathBuf};

use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use ultira_git::{Base, Checkout, NewWorktreeReason, Plan, Switching};
use ultira_ide::{product_name, short_label};

use crate::hub::{Hub, ProjectSort};
use crate::scan;
use crate::shell::{page_body, page_header};
use crate::theme::{self, AMBER, BLUE, BORDER, GREEN, RED, TEXT_FAINT, TEXT_MUTED, c};
use crate::toast::ToastKind;
use crate::ui::{self, TooltipText};

const MAX_BRANCHES: usize = 30;

/// A switch that would take untracked files along to `branch`, waiting for the user's answer.
pub(crate) struct ConfirmSwitch {
    project: usize,
    branch: String,
    untracked: usize,
}

impl Hub {
    pub(crate) fn open_in(&mut self, ide_id: &str, path: PathBuf, cx: &mut Context<Self>) {
        match self.launch_ide(ide_id, &path) {
            Some(Ok(ide)) => self.toast(ToastKind::Info, format!("Opening {} in {ide}", short_home(&path)), None),
            Some(Err(err)) => self.toast(ToastKind::Failed, err, None),
            None => {}
        }
        cx.notify();
    }

    /// Opens `path` in the IDE: its name, or why it didn't open. `None` for an unknown IDE.
    fn launch_ide(&mut self, ide_id: &str, path: &Path) -> Option<Result<String, String>> {
        let ide = self.catalog.ide(ide_id).cloned()?;
        self.count_open(path);
        Some(match crate::sandbox::open_in_ide(&ide, path) {
            Ok(()) => Ok(ide.name),
            Err(err) => Err(format!("Couldn't open {} in {}: {err:#}", short_home(path), ide.name)),
        })
    }

    /// Gets `branch` onto disk (switch, existing worktree or new worktree) and opens it. A switch
    /// that would carry untracked files along to the other branch asks first.
    pub(crate) fn open_branch(&mut self, index: usize, branch: String, cx: &mut Context<Self>) {
        let Some(status) = self.projects.get(index).and_then(|p| p.status.as_ref()) else { return };
        if let Plan::NewWorktree(NewWorktreeReason::UntrackedFiles(untracked)) = status.checkout_plan(&branch, self.switching(index)) {
            self.confirm_switch = Some(ConfirmSwitch { project: index, branch, untracked });
            cx.notify();
            return;
        }
        self.checkout_and_open(index, branch, self.switching(index), cx);
    }

    /// How far opening a branch may change the project's main checkout.
    pub(crate) fn switching(&self, index: usize) -> Switching {
        if self.main_checkout_busy(index) { Switching::Never } else { Switching::IfClean }
    }

    fn checkout_and_open(&mut self, index: usize, branch: String, switching: Switching, cx: &mut Context<Self>) {
        let Some(project) = self.projects.get(index) else { return };
        let Some((ide_id, _)) = project.preferred.clone() else { return };
        let repo = project.path.clone();
        let catalog = self.catalog.clone();
        let busy = format!("Preparing {branch}…");
        self.set_message(busy.clone());
        let work_branch = branch.clone();
        self.background(
            cx,
            move || {
                let result = ultira_git::checkout_branch(&repo, &work_branch, switching, None);
                (result, scan::project(&catalog, &repo))
            },
            move |this, (result, refreshed), _| {
                this.settle_message(&busy);
                // Described before the refresh: the reason is about the checkout as it was.
                let result = result.map(|opened| {
                    let how = match &opened.checkout {
                        Checkout::AlreadyThere(_) => "already checked out".to_string(),
                        Checkout::Switched(_) => "switched".to_string(),
                        Checkout::NewWorktree(_, reason) => format!("new worktree, as {}", this.worktree_reason(index, *reason)),
                    };
                    (opened, how)
                });
                this.projects[index] = refreshed;
                match result {
                    Ok((opened, how)) => {
                        let created = opened.created.map(|base| format!(" · new branch {}", base_note(&base))).unwrap_or_default();
                        match this.launch_ide(&ide_id, opened.checkout.path()) {
                            Some(Err(err)) => this.toast(ToastKind::Failed, format!("{branch}: {how}{created}. {err}"), None),
                            ide => {
                                let opening = ide.and_then(Result::ok).map(|ide| format!(" · opening in {ide}")).unwrap_or_default();
                                this.toast(ToastKind::Done, format!("{branch}: {how}{created}{opening}"), None);
                            }
                        }
                    }
                    Err(err) => this.toast(ToastKind::Failed, format!("Couldn't open {branch}: {err:#}"), None),
                }
            },
        );
    }

    /// The answer to [`ConfirmSwitch`]: switch with the untracked files, or leave them where they
    /// are and open the branch in a new worktree.
    fn answer_switch(&mut self, carry: bool, cx: &mut Context<Self>) {
        let Some(ask) = self.confirm_switch.take() else { return };
        // An agent may have started in the main checkout while the question was open.
        let switching = match self.switching(ask.project) {
            Switching::IfClean if carry => Switching::CarryUntracked,
            switching => switching,
        };
        self.checkout_and_open(ask.project, ask.branch, switching, cx);
    }

    pub(crate) fn render_switch_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ask = self.confirm_switch.as_ref()?;
        let p = &self.projects[ask.project];
        let current = p.branch().unwrap_or("a detached HEAD");
        let files = ui::count(ask.untracked, "untracked file");
        let close = |this: &mut Self, cx: &mut Context<Self>| {
            this.confirm_switch = None;
            cx.notify();
        };
        Some(
            div()
                .id("switch-dialog-backdrop")
                .absolute()
                .inset_0()
                .bg(gpui_kit::black().opacity(0.7))
                .flex()
                .items_center()
                .justify_center()
                .on_click(cx.listener(move |this, _, _, cx| close(this, cx)))
                .child(
                    v_flex()
                        .id("switch-dialog")
                        .w(px(480.))
                        .rounded(px(14.))
                        .overflow_hidden()
                        .bg(c(theme::CARD))
                        .border_1()
                        .border_color(c(BORDER))
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(
                            v_flex()
                                .p_4()
                                .gap_3()
                                .child(
                                    h_flex()
                                        .gap_3()
                                        .child(ui::icon_tile(IconName::TriangleAlert, AMBER, 40.))
                                        .child(
                                            v_flex()
                                                .flex_1()
                                                .min_w_0()
                                                .child(div().text_size(px(18.)).font_bold().child(format!("Take {files} to {}?", ask.branch)).truncate())
                                                .child(ui::muted(format!("{} · on {current}", p.name)).truncate()),
                                        ),
                                )
                                .child(ui::muted(format!(
                                    "Git keeps untracked files when it switches branches, so they would show up on {} as if they belonged there. A new worktree leaves {} on {current} with its files, and opens {} next to it.",
                                    ask.branch, p.name, ask.branch
                                ))),
                        )
                        .child(
                            h_flex()
                                .p_4()
                                .gap_3()
                                .bg(c(theme::SIDEBAR))
                                .border_t_1()
                                .border_color(c(BORDER))
                                .child(ui::outline_button("switch-cancel", None, "Cancel").on_click(cx.listener(move |this, _, _, cx| close(this, cx))))
                                .child(div().flex_1())
                                .child(ui::outline_button("switch-anyway", None, "Switch anyway").on_click(cx.listener(|this, _, _, cx| this.answer_switch(true, cx))))
                                .child(
                                    ui::accent_button("switch-new-worktree", Some(IconName::FolderGit2), "New worktree")
                                        .on_click(cx.listener(|this, _, _, cx| this.answer_switch(false, cx))),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    /// Pushes `branch` to origin, then re-reads the project and its PRs.
    pub(crate) fn push_branch(&mut self, index: usize, branch: String, cx: &mut Context<Self>) {
        let Some(project) = self.projects.get(index) else { return };
        let repo = project.path.clone();
        let catalog = self.catalog.clone();
        let busy = format!("Pushing {branch}…");
        self.set_message(busy.clone());
        let work_branch = branch.clone();
        self.background(
            cx,
            move || (ultira_git::push(&repo, &work_branch), scan::project(&catalog, &repo)),
            move |this, (result, refreshed), cx| {
                this.settle_message(&busy);
                this.projects[index] = refreshed;
                match result {
                    Ok(()) => this.toast(ToastKind::Done, format!("Pushed {branch}"), None),
                    Err(err) => this.toast(ToastKind::Failed, format!("Couldn't push {branch}: {err:#}"), None),
                }
                this.load_pr_overview(cx);
                this.load_prs(cx);
            },
        );
    }

    pub(crate) fn open_project(&mut self, index: usize, cx: &mut Context<Self>) {
        self.selected = Some(index);
        self.project_open = true;
        cx.notify();
    }

    pub(crate) fn render_projects_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let changed = self.projects.iter().filter(|p| p.dirty_files() > 0).count();
        let on_ticket = self.context.as_ref().map(|ctx| self.projects.iter().filter(|p| p.has_branch_for(&ctx.key)).count());
        let worktrees: usize = self.projects.iter().filter_map(|p| p.status.as_ref()).map(|s| s.worktrees.len().saturating_sub(1)).sum();
        let caption = |text: String| div().text_size(px(13.)).text_color(c(TEXT_MUTED)).child(text);

        let sort = |id: &'static str, label: &'static str, value: ProjectSort| {
            ui::segment(id, label, self.project_sort == value).on_click(cx.listener(move |this, _, _, cx| this.set_project_sort(value, cx)))
        };
        let header = page_header("Projects", format!(
            "{} in {} · {} installed",
            if self.projects.len() == 1 { "1 repository".to_string() } else { format!("{} repositories", self.projects.len()) },
            ui::count(self.roots.len(), "folder"),
            ui::count(self.catalog.installed.len(), "IDE")
        ))
            .child(
                div().w(px(300.)).child(
                    gpui_kit::component::input::Input::new(&self.project_search)
                        .h(px(34.))
                        .prefix(Icon::new(IconName::Search).small().text_color(c(TEXT_FAINT)))
                        .when(self.project_search.read(cx).value().is_empty(), |i| i.suffix(ui::kbd("/")))
                        .cleanable(true),
                ),
            )
            .child(
                ui::segmented()
                    .child(sort("sort-recent", "Last used", ProjectSort::LastUsed))
                    .child(sort("sort-most", "Most used", ProjectSort::MostUsed))
                    .child(sort("sort-name", "Name", ProjectSort::Name)),
            )
            .child(ui::refresh_button("rescan", self.scanning).tooltip_key("Rescan folders", "⌘R").on_click(cx.listener(|this, _, _, cx| this.rescan(cx))));

        let stats = h_flex()
            .flex_shrink_0()
            .gap_4()
            .child(ui::stat_card(IconName::FolderGit2, "Repositories", self.projects.len().to_string(), caption(if self.scanning { "scanning…".into() } else { "found locally".into() })))
            .child(ui::stat_card(IconName::FilePen, "With changes", changed.to_string(), caption("uncommitted work".into())))
            .child(ui::stat_card(IconName::GitFork, "Worktrees", worktrees.to_string(), caption("besides main checkouts".into())))
            .child(ui::stat_card(
                IconName::Crosshair,
                "On your ticket",
                on_ticket.map(|n| n.to_string()).unwrap_or_else(|| "—".into()),
                caption(self.context.as_ref().map(|c| format!("have a {} branch", c.key)).unwrap_or_else(|| "pin a ticket first".into())),
            ));

        let table = ui::card()
            .flex_1()
            .min_h(px(320.))
            .child(ui::card_header("All projects", format!("{} shown", self.visible.len())))
            .child(
                h_flex()
                    .px_5()
                    .pb_2()
                    .gap_4()
                    .child(ui::th("Project").flex_1())
                    .child(ui::th("Branch").w(px(220.)))
                    .child(ui::th("Changes").w(px(90.)))
                    .child(ui::th("Opens in").w(px(150.)))
                    .child(ui::th("Last used").w(px(90.)).text_right()),
            )
            .when(self.visible.is_empty() && !self.projects.is_empty(), |el| {
                let query = self.project_search.read(cx).value().trim().to_string();
                el.child(ui::no_matches(format!("No project matches “{query}” by name, path or branch."), self.clear_search_button("projects-clear-search", cx)))
            })
            .child(
                div().flex_1().min_h_0().child(
                    uniform_list(
                        "projects",
                        self.visible.len(),
                        cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                            range.map(|row| this.render_project_row(this.visible[row], cx)).collect::<Vec<_>>()
                        }),
                    )
                    .size_full(),
                ),
            );

        v_flex()
            .size_full()
            .child(header)
            .child(v_flex().flex_1().min_h_0().px_8().pb_8().gap_5().child(stats).child(table))
            .into_any_element()
    }

    fn render_project_row(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let project = &self.projects[index];
        let branch = project.branch().unwrap_or("detached").to_string();
        let ticket = ultira_git::issue_key(&branch);
        let working_on = self.context.as_ref().filter(|c| project.has_branch_for(&c.key)).map(|c| c.key.clone());
        let ide = project.used_by.first().or(project.preferred.as_ref().map(|p| &p.0)).cloned();
        let dirty = project.dirty_files();
        ui::table_row(("project", index), self.selected == Some(index))
            .h(px(60.))
            .on_click(cx.listener(move |this, _, _, cx| this.open_project(index, cx)))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_3()
                    .child(project_tile(project, 34.))
                    .child(
                        v_flex()
                            .min_w_0()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(div().text_size(px(15.)).font_medium().truncate().child(project.name.clone()))
                                    .when_some(working_on, |el, key| {
                                        el.child(
                                            div()
                                                .id(("working-on", index))
                                                .flex_shrink_0()
                                                .child(ui::dot(theme::accent(), 7.))
                                                .tooltip_text(format!("Has a branch for {key}, the ticket you work on")),
                                        )
                                    }),
                            )
                            .child(ui::faint(short_home(&project.path)).truncate()),
                    ),
            )
            .child(
                h_flex()
                    .w(px(220.))
                    .gap_2()
                    .min_w_0()
                    .text_size(px(14.))
                    .text_color(c(TEXT_MUTED))
                    .child(Icon::new(IconName::GitBranch).xsmall())
                    .child(div().truncate().child(branch))
                    .when_some(ticket, |el, key| el.child(ui::pill(key, theme::accent()).text_size(px(12.)))),
            )
            .child(h_flex().w(px(90.)).child(if dirty > 0 { ui::pill(if dirty == 1 { "1 file".to_string() } else { format!("{dirty} files") }, AMBER).into_any_element() } else { ui::faint("clean").into_any_element() }))
            .child(
                h_flex().w(px(150.)).gap_2().text_size(px(14.)).text_color(c(TEXT_MUTED)).map(|el| match &ide {
                    Some(id) => el.child(ide_badge(Some(id), project.used_by.is_empty()).size(px(22.)).text_size(px(10.)).rounded(px(6.))).child(product_name(id).to_string()),
                    None => el.child("—"),
                }),
            )
            .child(
                div()
                    .w(px(90.))
                    .text_right()
                    .text_size(px(13.))
                    .text_color(c(TEXT_FAINT))
                    .child(project.last_used.map(crate::tickets::ago_time).unwrap_or_else(|| "—".into())),
            )
    }

    pub(crate) fn render_project_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(index) = self.selected else { return div().into_any_element() };
        let project = &self.projects[index];
        let status = project.status.clone().unwrap_or_default();
        let subtitle = match (&status.branch, &status.remote_url) {
            (Some(b), Some(r)) => format!("on {b} · {r}"),
            (Some(b), None) => format!("on {b}"),
            _ => short_home(&project.path),
        };

        let mut header = page_header(project.name.clone(), subtitle).pl_4().flex_1().min_w_0();
        for l in &project.languages {
            header = header.child(ui::pill(l.label(), BLUE));
        }
        if let Some((ide_id, _)) = project.preferred.clone() {
            let path = project.path.clone();
            header = header.child(
                ui::primary_button("open", Some(IconName::FolderOpen), format!("Open in {}", product_name(&ide_id)))
                    .tooltip_key("Open in the preferred IDE", "O")
                    .on_click(cx.listener(move |this, _, _, cx| this.open_in(&ide_id, path.clone(), cx))),
            );
        }
        let header = h_flex()
            .flex_shrink_0()
            .pl_5()
            .child(ui::icon_button("back", IconName::ChevronLeft).tooltip_key("All projects", "Esc").on_click(cx.listener(|this, _, _, cx| {
                this.project_open = false;
                cx.notify();
            })))
            .child(div().pl_4().child(project_tile(project, 44.)))
            .child(header);

        let ides = ui::card()
            .flex_shrink_0()
            .child(ui::card_header(
                "Open with",
                project.preferred.as_ref().map(|(_, reason)| reason.clone().unwrap_or_else(|| "last used IDE first".into())).unwrap_or_default(),
            ))
            .child(h_flex().px_5().pb_5().flex_wrap().gap_2().children(project.alternatives.iter().map(|s| {
                let path = project.path.clone();
                let id = s.ide_id.clone();
                let button = ui::outline_button(SharedString::from(format!("open-{}", s.ide_id)), None, product_name(&s.ide_id).to_string())
                    .child(ide_badge(Some(&s.ide_id), true).size(px(18.)).text_size(px(9.)).rounded(px(4.)))
                    .flex_row_reverse()
                    .on_click(cx.listener(move |this, _, _, cx| this.open_in(&id, path.clone(), cx)));
                if s.reason.is_empty() { button } else { button.tooltip_text(s.reason.clone()) }
            })));

        let branches = ui::card()
            .flex_shrink_0()
            .child(ui::card_header("Branches", format!("{} local", status.branches.len())))
            .child(
                h_flex()
                    .px_5()
                    .pb_2()
                    .gap_4()
                    .child(ui::th("Branch").flex_1())
                    .child(ui::th("State").w(px(300.)))
                    .child(div().w(px(100.))),
            )
            .children(status.branches.iter().take(MAX_BRANCHES).enumerate().map(|(i, branch)| {
                let current = status.branch.as_deref() == Some(branch);
                let worktree = status.worktree_for(branch).filter(|w| !w.is_main).is_some();
                let is_default = status.default_branch.as_deref() == Some(branch);
                let pr = self.pr_for_branch(index, branch);
                let ahead = self.to_push(index, branch);
                let open_tip = self.branch_place(index, branch).1;
                let b = branch.clone();
                ui::table_row(("branch", i), false)
                    .min_h(px(48.))
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_2()
                            .child(Icon::new(if current { IconName::CircleDot } else { IconName::GitBranch }).small().text_color(if current { c(GREEN) } else { c(TEXT_FAINT) }))
                            .child(div().truncate().text_size(px(14.)).when(current, |d| d.font_semibold()).child(branch.clone()))
                            .when_some(ultira_git::issue_key(branch), |el, key| el.child(ui::pill(key, theme::accent()).text_size(px(12.)))),
                    )
                    .child(
                        h_flex()
                            .w(px(300.))
                            .gap_1()
                            .when(current, |el| el.child(ui::pill("current", GREEN)))
                            .when(is_default, |el| el.child(ui::pill("default", TEXT_MUTED)))
                            .when(worktree, |el| el.child(ui::pill("worktree", BLUE)))
                            .when(current && status.is_dirty(), |el| el.child(ui::pill(format!("{} changed", status.dirty_files), AMBER)))
                            .children(pr.map(|pr| crate::details::pr_pill(("branch-pr", i), pr)))
                            .when(ahead > 0, |el| el.child(ui::pill(format!("{ahead} to push"), AMBER))),
                    )
                    .child(
                        h_flex()
                            .w(px(100.))
                            .justify_end()
                            .when(!is_default, |el| el.child(self.branch_actions("branch", i, index, branch, cx)))
                            .child(
                                ui::ghost_icon(("open-branch", i), IconName::FolderOpen)
                                    .tooltip_text(open_tip)
                                    .on_click(cx.listener(move |this, _, _, cx| this.open_branch(index, b.clone(), cx))),
                            ),
                    )
            }));

        let worktrees = (status.worktrees.len() > 1).then(|| {
            ui::card()
                .flex_shrink_0()
                .child(ui::card_header("Worktrees", format!("{}", status.worktrees.len())))
                .children(status.worktrees.iter().enumerate().map(|(i, wt)| {
                    let path = wt.path.clone();
                    let ide = project.preferred.as_ref().map(|p| p.0.clone()).unwrap_or_default();
                    let verdict = self.worktree_verdict(index, wt);
                    let armed = self.confirm_remove.as_ref().filter(|a| a.path == wt.path);
                    let remove_path = wt.path.clone();
                    let suggest = verdict.as_ref().is_some_and(|v| v.cleanable);
                    let removal = self.removals.get(&wt.path);
                    let removing = matches!(removal, Some(crate::cleanup::Removal::Running));
                    let refused = match removal {
                        Some(crate::cleanup::Removal::Failed(err)) => Some(err.clone()),
                        Some(crate::cleanup::Removal::AgentBusy) => self.busy_agent_in(&wt.path).map(crate::cleanup::busy_refusal),
                        _ => None,
                    };
                    let agent = self.agent_in_worktree(&wt.path);
                    // Armed: who'd lose their folder, and whether the branch goes too.
                    let warning = armed.and(agent).map(|a| {
                        format!("{} {} here (“{}”); removing the worktree takes its folder away", a.tool.name(), crate::cleanup::agent_doing(a), a.title())
                    });
                    let offer_delete = armed.is_some() && self.branch_done(index, wt);
                    let delete_branch = armed.is_some_and(|a| a.delete_branch);
                    let remove_label = match (&wt.branch, delete_branch) {
                        (None, _) => "Remove worktree",
                        (Some(_), true) => "Remove worktree + delete branch",
                        (Some(_), false) => "Remove worktree, keep branch",
                    };
                    ui::table_row(("wt", i), false)
                        .min_h(px(48.))
                        .child(Icon::new(IconName::FolderGit2).small().text_color(c(TEXT_FAINT)))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(div().text_size(px(14.)).truncate().child(wt.branch.clone().unwrap_or_else(|| "detached".into())))
                                .child(ui::faint(short_path(&wt.path, &project.path)).truncate())
                                .when_some(warning, |el, text| el.child(div().pt_0p5().text_size(px(13.)).text_color(c(AMBER)).child(text)))
                                .when_some(refused, |el, err| el.child(div().pt_0p5().text_size(px(13.)).text_color(c(RED)).child(err))),
                        )
                        .when(wt.is_main, |el| el.child(ui::pill("main", TEXT_MUTED)))
                        .when_some(verdict.filter(|_| armed.is_none()), |el, v| el.child(ui::pill(v.label, v.hex)))
                        .when(armed.is_none(), |el| {
                            el.child(
                                ui::ghost_icon(("open-wt", i), IconName::FolderOpen)
                                    .tooltip_text("Open worktree")
                                    .on_click(cx.listener(move |this, _, _, cx| this.open_in(&ide, path.clone(), cx))),
                            )
                        })
                        .when(removing, |el| {
                            el.child(
                                h_flex()
                                    .gap_2()
                                    .px_2()
                                    .text_size(px(13.))
                                    .text_color(c(TEXT_MUTED))
                                    .child(gpui_kit::component::spinner::Spinner::new().color(c(TEXT_MUTED)))
                                    .child("Removing…"),
                            )
                        })
                        .when(offer_delete, |el| {
                            el.child(
                                h_flex()
                                    .id(("delete-branch-wt", i))
                                    .flex_shrink_0()
                                    .gap_2()
                                    .px_2()
                                    .cursor_pointer()
                                    .text_size(px(13.))
                                    .child(ui::checkbox(delete_branch))
                                    .child("Delete branch")
                                    .tooltip_text("Merged, or its remote branch is gone. Git deletes it only if it's fully merged, so no commit gets lost.")
                                    .on_click(cx.listener(|this, _, _, cx| this.toggle_delete_branch(cx))),
                            )
                        })
                        .when(!wt.is_main && !removing, |el| {
                            el.child(if armed.is_some() {
                                ui::accent_button(("confirm-remove-wt", i), Some(IconName::Trash), remove_label)
                                    .h(px(28.))
                                    .text_size(px(13.))
                                    .tooltip_text("Removes the worktree folder; git refuses if it has changes. Esc cancels.")
                                    .on_click(cx.listener(move |this, _, _, cx| this.remove_worktree(index, remove_path.clone(), cx)))
                            } else {
                                let tip = match agent {
                                    Some(a) => format!("{} {} in this worktree", a.tool.name(), crate::cleanup::agent_doing(a)),
                                    None if suggest => "Done here — remove this worktree".into(),
                                    None => "Remove this worktree (git refuses if it has changes)".into(),
                                };
                                ui::ghost_icon(("remove-wt", i), IconName::Trash)
                                    .when(suggest, |el| el.text_color(c(GREEN)))
                                    .tooltip_text(tip)
                                    .on_click(cx.listener(move |this, _, _, cx| this.remove_worktree(index, remove_path.clone(), cx)))
                            })
                        })
                }))
        });

        v_flex()
            .size_full()
            .child(header)
            .child(
                page_body("project-page")
                    .when_some(self.render_context_embed(index, cx), |el, embed| el.child(embed))
                    .child(ides)
                    .when(!self.agents_for_project(index).is_empty(), |el| {
                        el.child(self.render_agents_panel("project-agent", self.agents_for_project(index), false, cx))
                    })
                    .when_some(self.render_left_behind(index, cx), |el, left| el.child(left))
                    .child(branches)
                    .children(worktrees),
            )
            .into_any_element()
    }

    /// With a ticket in context: a card offering to open or create its branch here.
    fn render_context_embed(&self, index: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ctx = self.context.as_ref()?;
        let project = &self.projects[index];
        let status = project.status.as_ref()?;
        let existing: Vec<String> = status.branches.iter().filter(|b| ultira_git::branch_mentions(b, &ctx.key)).cloned().collect();
        let (label, branch, hint) = match existing.first() {
            Some(b) => ("Open branch", b.clone(), format!("{b} exists here")),
            None => {
                let name = branch_name(&ctx.key, &ctx.summary);
                ("Create branch", name.clone(), format!("{name} {}", crate::details::new_branch_from(status)))
            }
        };
        // Same plan as the button's action, so the card never promises something else.
        let (place, tip) = self.branch_place(index, &branch);
        Some(
            ui::card()
                .flex_shrink_0()
                .border_color(theme::tint(theme::accent(), 0.4))
                .child(
                    h_flex()
                        .px_5()
                        .py_4()
                        .gap_4()
                        .child(ui::icon_tile(IconName::Crosshair, theme::accent(), 40.))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_1()
                                .child(h_flex().gap_2().child(ui::dot_pill("Working on", GREEN)).child(div().font_semibold().truncate().child(format!("{} {}", ctx.key, ctx.summary))))
                                .child(ui::faint(format!("{hint} · {place}")).truncate()),
                        )
                        .child(
                            ui::accent_button("context-branch", Some(if existing.is_empty() { IconName::GitBranchPlus } else { IconName::GitBranch }), label)
                                .tooltip_text(tip)
                                .on_click(cx.listener(move |this, _, _, cx| this.open_branch(index, branch.clone(), cx))),
                        ),
                )
                .into_any_element(),
        )
    }
}

/// `ABC-123-short-summary-slug`, at most ~50 characters.
pub(crate) fn branch_name(key: &str, summary: &str) -> String {
    let mut slug = String::new();
    for word in summary.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()) {
        if slug.len() + word.len() + 1 > 40 {
            break;
        }
        if !slug.is_empty() {
            slug.push('-');
        }
        slug.push_str(&word.to_lowercase());
    }
    if slug.is_empty() { key.to_string() } else { format!("{key}-{slug}") }
}

/// `from origin/main (local main was 2 behind)`: where a new branch started, and why not
/// somewhere else.
pub(crate) fn base_note(base: &Base) -> String {
    match &base.fetch_error {
        Some(err) => format!("from {} (couldn't fetch origin: {})", base.name, err.lines().next().unwrap_or_default()),
        None if base.behind > 0 => {
            let local = base.name.strip_prefix("origin/").unwrap_or(&base.name);
            format!("from {} (local {local} was {} behind)", base.name, base.behind)
        }
        None => format!("from {}", base.name),
    }
}

/// `./sub/dir` inside the repo, `~/…` inside home, absolute otherwise.
fn short_path(path: &Path, repo: &Path) -> String {
    if path == repo {
        return ".".into();
    }
    if let Ok(rel) = path.strip_prefix(repo) {
        return format!("./{}", rel.display());
    }
    match dirs::home_dir().and_then(|h| path.strip_prefix(h).ok().map(Path::to_path_buf)) {
        Some(rel) => format!("~/{}", rel.display()),
        None => path.display().to_string(),
    }
}

/// A JetBrains-style product tile: two letters on the product's brand color.
/// `suggested` tiles are drawn hollow because the IDE never opened the project.
/// IDE id → extracted app icon, filled after each scan (see `set_ide_icons`).
static IDE_ICONS: std::sync::RwLock<std::collections::BTreeMap<String, PathBuf>> = std::sync::RwLock::new(std::collections::BTreeMap::new());

pub(crate) fn set_ide_icons(catalog: &ultira_ide::Catalog) {
    if let Ok(mut icons) = IDE_ICONS.write() {
        icons.clear();
        icons.extend(catalog.installed.iter().filter_map(|ide| Some((ide.id.clone(), ide.icon.clone()?))));
    }
}

/// The IDE's real app icon when available, otherwise a JetBrains-style letter tile.
/// `suggested` (never opened there yet) shows the icon dimmed / the tile hollow.
pub(crate) fn ide_badge(ide_id: Option<&String>, suggested: bool) -> Div {
    let base = div().size(px(32.)).flex_shrink_0().rounded(px(10.)).flex().items_center().justify_center();
    if let Some(icon) = ide_id.and_then(|id| IDE_ICONS.read().ok()?.get(id).cloned()) {
        return base.child(img(icon).size_full().when(suggested, |img| img.opacity(0.45)));
    }
    let base = base.text_size(px(12.)).font_bold();
    let Some(id) = ide_id else {
        return base.border_1().border_color(c(BORDER)).text_color(c(TEXT_MUTED)).child("?");
    };
    let color = ide_color(id);
    let tile = if suggested {
        base.border_1().border_color(color).text_color(color)
    } else {
        base.bg(color).text_color(gpui_kit::white())
    };
    tile.child(short_label(id).to_string())
}

/// The project's own icon (from `.idea/`), otherwise its initials on a tinted tile.
pub(crate) fn project_tile(project: &scan::Project, size: f32) -> Div {
    match &project.icon {
        Some(icon) => div()
            .size(px(size))
            .flex_shrink_0()
            .rounded(px(8.))
            .bg(c(theme::SURFACE))
            .border_1()
            .border_color(c(BORDER))
            .p(px(size * 0.14))
            .child(img(icon.clone()).size_full()),
        None => ui::letter_tile(&ui::initials(&project.name.replace(['-', '_'], " ")), ui::name_hex(&project.name), size),
    }
}

/// `~/Projects/x` instead of the full home path.
pub(crate) fn short_home(path: &Path) -> String {
    match dirs::home_dir().and_then(|h| path.strip_prefix(h).ok().map(Path::to_path_buf)) {
        Some(rel) => format!("~/{}", rel.display()),
        None => path.display().to_string(),
    }
}

fn ide_color(id: &str) -> Hsla {
    let hex = match id {
        "GO" => 0x0aa6c2,
        "WS" => 0x2b7fff,
        "PY" | "PC" => 0x21d789,
        "RR" => 0xf26a1b,
        "IU" | "IC" => 0xe02f6c,
        "CL" => 0x22b373,
        "RM" => 0xe11e45,
        "PS" => 0x8c50ff,
        "RD" => 0xc90f5e,
        "vscode" => 0x0078d4,
        "cursor" => 0x3a3a3a,
        "zed" => 0x084ccf,
        "xcode" => 0x1575f9,
        _ => 0x6b7280,
    };
    rgb(hex).into()
}

#[cfg(test)]
mod tests {
    use super::branch_name;

    #[test]
    fn branch_names_are_slugged_and_bounded() {
        assert_eq!(
            branch_name("FFMTF-1523", "Register VUFRAOIT into the deofficeit registry"),
            "FFMTF-1523-register-vufraoit-into-the-deofficeit"
        );
        assert_eq!(branch_name("A-1", "  ?? "), "A-1");
        assert!(branch_name("A-1", &"word ".repeat(50)).len() <= 45);
    }
}
