//! Finished worktrees: which ones are safe to remove (merged, remote branch deleted, PR merged,
//! or untouched for weeks) and removing them without ever losing work — git refuses to remove a
//! worktree with changes, branches are only deleted when fully merged and you said so, and an
//! agent's worktree isn't pulled out from under it.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use gpui_kit::assets::IconName;
use gpui_kit::component::{StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use ultira_agents::{Agent, State};
use ultira_forge::PrState;
use ultira_git::Worktree;

use crate::hub::Hub;
use crate::modal::ModalElement;
use crate::theme::{self, AMBER, GREEN, RED, TEXT_FAINT, TEXT_MUTED, c};
use crate::toast::ToastKind;
use crate::ui::{self, TooltipText};

/// Worktrees untouched this long are suggested for cleanup.
const STALE_DAYS: i64 = 30;

/// A worktree removal in progress or refused, shown on its row.
pub(crate) enum Removal {
    Running,
    Failed(String),
    /// Refused: an agent works or waits there. Shown only while it still does.
    AgentBusy,
}

/// A worktree whose Remove button was clicked once, waiting for the second click.
pub(crate) struct Armed {
    pub path: PathBuf,
    /// Delete its branch too: ticked when the branch is done for good, and you can untick it.
    pub delete_branch: bool,
}

/// The cleanup sheet Home's hint opens: every finished worktree, in all projects.
pub(crate) struct CleanupSheet {
    pub open: bool,
    /// Worktrees you chose to keep; not suggested again until Ultira restarts.
    pub kept: HashSet<PathBuf>,
    pub focus: FocusHandle,
}

impl CleanupSheet {
    pub(crate) fn new(cx: &mut App) -> Self {
        Self { open: false, kept: HashSet::new(), focus: cx.focus_handle() }
    }
}

/// Why a worktree is (or isn't) ready to go.
pub(crate) struct Verdict {
    pub label: String,
    pub hex: u32,
    /// Safe and sensible to remove.
    pub cleanable: bool,
}

impl Hub {
    pub(crate) fn worktree_verdict(&self, project: usize, wt: &Worktree) -> Option<Verdict> {
        if wt.is_main {
            return None;
        }
        if let Some(agent) = self.agent_in_worktree(&wt.path) {
            let label = format!("{} {}", agent.tool.name(), agent.state.label().to_lowercase());
            return Some(Verdict { label, hex: crate::agents::state_hex(agent.state), cleanable: false });
        }
        self.finished_verdict(project, wt)
    }

    /// Why a linked worktree counts as finished, whoever works in it.
    fn finished_verdict(&self, project: usize, wt: &Worktree) -> Option<Verdict> {
        let status = self.projects[project].status.as_ref()?;
        if wt.missing {
            // The folder is gone already; only git's record of it (and maybe the branch) is left.
            return Some(Verdict { label: "folder deleted".into(), hex: TEXT_MUTED, cleanable: true });
        }
        if wt.dirty_files > 0 {
            return Some(Verdict { label: format!("{} uncommitted", wt.dirty_files), hex: AMBER, cleanable: false });
        }
        let branch = wt.branch.as_deref()?;
        let info = status.branch_info.get(branch).cloned().unwrap_or_default();
        let days = (chrono::Utc::now().timestamp() - info.last_commit) / 86_400;
        let finished = self.branch_finished(project, branch);
        let (label, hex) = if finished {
            ("merged".to_string(), GREEN)
        } else if info.upstream_gone {
            ("remote branch deleted".to_string(), GREEN)
        } else if info.empty {
            // New and untouched: nothing to clean, nothing to say.
            return None;
        } else if info.last_commit > 0 && days >= STALE_DAYS {
            (format!("untouched {days}d"), TEXT_FAINT)
        } else {
            return None;
        };
        Some(Verdict { label, hex, cleanable: true })
    }

    /// A live agent (not just its ended session) working in the worktree at `path`.
    pub(crate) fn agent_in_worktree(&self, path: &Path) -> Option<&Agent> {
        self.agents.iter().find(|a| a.state != State::Done && a.cwd.starts_with(path))
    }

    /// An agent working or waiting for you in the worktree at `path`: removal waits for it.
    pub(crate) fn busy_agent_in(&self, path: &Path) -> Option<&Agent> {
        self.agent_in_worktree(path).filter(|a| matches!(a.state, State::Working | State::NeedsInput))
    }

    /// The worktree's branch is done for good (merged, or its remote branch deleted), so
    /// removing the worktree offers to delete it too.
    pub(crate) fn branch_done(&self, project: usize, wt: &Worktree) -> bool {
        let Some(branch) = wt.branch.as_deref() else { return false };
        let gone = self.projects[project].status.as_ref().and_then(|s| s.branch_info.get(branch)).is_some_and(|i| i.upstream_gone);
        gone || self.branch_finished(project, branch)
    }

    /// The branch's work landed: its PR merged, or its own commits are in the default branch
    /// (one without commits of its own, e.g. just created for an agent, is empty, not merged).
    pub(crate) fn branch_finished(&self, project: usize, branch: &str) -> bool {
        let info = self.projects[project].status.as_ref().and_then(|s| s.branch_info.get(branch)).cloned().unwrap_or_default();
        let pr_merged = self
            .known_prs()
            .any(|pr| pr.state == PrState::Merged && pr.source_branch.as_deref() == Some(branch) && self.pr_in_project(pr, project));
        pr_merged || info.merged
    }

    /// Worktrees across all projects that can be cleaned up, minus those you chose to keep.
    pub(crate) fn cleanable_worktrees(&self) -> Vec<(usize, &Worktree)> {
        self.linked_worktrees()
            .filter(|(i, w)| !self.cleanup.kept.contains(&w.path) && self.worktree_verdict(*i, w).is_some_and(|v| v.cleanable))
            .collect()
    }

    /// Finished worktrees left alone because an agent is still in there.
    pub(crate) fn skipped_worktrees(&self) -> Vec<(usize, &Worktree, &Agent)> {
        self.linked_worktrees()
            .filter(|(i, w)| self.finished_verdict(*i, w).is_some_and(|v| v.cleanable))
            .filter_map(|(i, w)| Some((i, w, self.agent_in_worktree(&w.path)?)))
            .collect()
    }

    fn linked_worktrees(&self) -> impl Iterator<Item = (usize, &Worktree)> {
        self.projects.iter().enumerate().flat_map(|(i, p)| p.status.iter().flat_map(move |s| s.worktrees.iter().filter(|w| !w.is_main).map(move |w| (i, w))))
    }

    /// First click arms the button and says what will go (the branch too?) and who's in there;
    /// the second removes. A working agent's worktree isn't removed at all. The row shows the
    /// progress and, if git or our own checks refuse, why.
    pub(crate) fn remove_worktree(&mut self, project: usize, path: PathBuf, cx: &mut Context<Self>) {
        if matches!(self.removals.get(&path), Some(Removal::Running)) {
            return;
        }
        if self.busy_agent_in(&path).is_some() {
            self.removals.insert(path, Removal::AgentBusy);
            cx.notify();
            return;
        }
        let Some(Armed { delete_branch, .. }) = self.confirm_remove.take_if(|armed| armed.path == path) else {
            let Some(wt) = self.projects[project].status.iter().flat_map(|s| &s.worktrees).find(|w| w.path == path) else { return };
            let delete_branch = self.branch_done(project, wt);
            self.removals.remove(&path);
            self.confirm_remove = Some(Armed { path, delete_branch });
            cx.notify();
            return;
        };
        let branch = self.projects[project].status.iter().flat_map(|s| &s.worktrees).find(|w| w.path == path).and_then(|w| w.branch.clone());
        self.removals.insert(path.clone(), Removal::Running);
        cx.notify();
        let key = path.clone();
        let repo = self.projects[project].path.clone();
        let shown = crate::projects::short_home(&path);
        self.background(
            cx,
            {
                let repo = repo.clone();
                move || ultira_git::remove_worktree(&repo, &path, delete_branch).map_err(|e| format!("{e:#}"))
            },
            move |this, result, cx| {
                match &result {
                    Ok(_) => this.removals.remove(&key),
                    Err(err) => this.removals.insert(key.clone(), Removal::Failed(format!("Not removed: {err}"))),
                };
                let (kind, text) = match (result, branch) {
                    (Ok(true), Some(branch)) => (ToastKind::Done, format!("Removed the worktree {shown} and deleted the merged branch {branch}")),
                    (Ok(false), Some(branch)) if delete_branch => (ToastKind::Done, format!("Removed the worktree {shown}; kept the branch {branch}, git doesn't see it as merged")),
                    (Ok(false), Some(branch)) => (ToastKind::Done, format!("Removed the worktree {shown}; kept the branch {branch}")),
                    (Ok(_), None) => (ToastKind::Done, format!("Removed the worktree {shown}")),
                    (Err(err), _) => (ToastKind::Failed, format!("Couldn't remove {shown}: {err}")),
                };
                this.toast(kind, text, None);
                this.refresh_projects(vec![repo.clone()], cx);
                // An agent still in there has nothing left to work in.
                this.refresh_agents(cx);
                cx.notify();
            },
        );
    }

    /// Enter in the cleanup sheet: removes the worktree whose Remove was pressed once.
    fn remove_armed(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.confirm_remove.as_ref().map(|armed| armed.path.clone()) else { return };
        let Some(project) = self.cleanable_worktrees().iter().find(|(_, wt)| wt.path == path).map(|(project, _)| *project) else { return };
        self.remove_worktree(project, path, cx);
    }

    /// Ticks or unticks deleting the branch along with the armed worktree.
    pub(crate) fn toggle_delete_branch(&mut self, cx: &mut Context<Self>) {
        if let Some(armed) = self.confirm_remove.as_mut() {
            armed.delete_branch = !armed.delete_branch;
            cx.notify();
        }
    }

    /// Under a worktree's name: who'd lose their folder (while armed), or why removing it was
    /// refused.
    pub(crate) fn removal_notes(&self, wt: &Worktree) -> Vec<Div> {
        let armed = self.confirm_remove.as_ref().is_some_and(|a| a.path == wt.path);
        let warning = self.agent_in_worktree(&wt.path).filter(|_| armed).map(|a| {
            format!("{} {} here (“{}”); removing the worktree takes its folder away", a.tool.name(), agent_doing(a), a.title())
        });
        let refused = match self.removals.get(&wt.path) {
            Some(Removal::Failed(err)) => Some(err.clone()),
            Some(Removal::AgentBusy) => self.busy_agent_in(&wt.path).map(busy_refusal),
            _ => None,
        };
        let note = |text: String, hex: u32| div().pt_0p5().text_size(px(13.)).text_color(c(hex)).child(text);
        warning.map(|w| note(w, AMBER)).into_iter().chain(refused.map(|r| note(r, RED))).collect()
    }

    /// The end of a worktree row while armed (the "Delete branch" box and a confirm button that
    /// names what goes) or while removing (a spinner). `None` otherwise: the row shows its own
    /// Remove control. In a dialog (`in_dialog`), Tab reaches them.
    pub(crate) fn removal_controls(&self, id: &str, n: usize, project: usize, wt: &Worktree, in_dialog: bool, cx: &mut Context<Self>) -> Option<Div> {
        if matches!(self.removals.get(&wt.path), Some(Removal::Running)) {
            return Some(
                h_flex()
                    .gap_2()
                    .px_2()
                    .text_size(px(13.))
                    .text_color(c(TEXT_MUTED))
                    .child(gpui_kit::component::spinner::Spinner::new().color(c(TEXT_MUTED)))
                    .child("Removing…"),
            );
        }
        let armed = self.confirm_remove.as_ref().filter(|a| a.path == wt.path)?;
        let label = match (&wt.branch, armed.delete_branch) {
            (None, _) => "Remove worktree",
            (Some(_), true) => "Remove worktree + delete branch",
            (Some(_), false) => "Remove worktree, keep branch",
        };
        let path = wt.path.clone();
        Some(
            h_flex()
                .flex_shrink_0()
                .gap_2()
                .when(self.branch_done(project, wt), |el| {
                    el.child(
                        h_flex()
                            .id(SharedString::from(format!("{id}-delete-branch-{n}")))
                            .flex_shrink_0()
                            .gap_2()
                            .px_2()
                            .py_1()
                            .rounded(px(6.))
                            .cursor_pointer()
                            .text_size(px(13.))
                            .child(ui::checkbox(armed.delete_branch))
                            .child("Delete branch")
                            .tooltip_text("Merged, or its remote branch is gone. Git deletes it only if it's fully merged, so no commit gets lost.")
                            .when(in_dialog, ModalElement::control)
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_delete_branch(cx))),
                    )
                })
                .child(
                    ui::accent_button(SharedString::from(format!("{id}-confirm-remove-{n}")), Some(IconName::Trash), label)
                        .h(px(28.))
                        .text_size(px(13.))
                        .tooltip_text("Removes the worktree folder; git refuses if it has changes. Esc cancels.")
                        .when(in_dialog, ModalElement::control)
                        .on_click(cx.listener(move |this, _, _, cx| this.remove_worktree(project, path.clone(), cx))),
                ),
        )
    }

    /// Home's cleanup hint: every finished worktree with why it counts as finished and what
    /// goes with it, to remove or keep; and those skipped because an agent is in there.
    pub(crate) fn render_cleanup_sheet(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.cleanup.open {
            return None;
        }
        let cleanable = self.cleanable_worktrees();
        let skipped = self.skipped_worktrees();
        let close = |this: &mut Self, cx: &mut Context<Self>| {
            this.cleanup.open = false;
            this.confirm_remove = None;
            cx.notify();
        };
        let rows = cleanable.iter().enumerate().map(|(n, &(project, wt))| {
            let p = &self.projects[project];
            let verdict = self.worktree_verdict(project, wt);
            let (keep, remove) = (wt.path.clone(), wt.path.clone());
            h_flex()
                .flex_shrink_0()
                .min_h(px(64.))
                .px_5()
                .py_2()
                .gap_3()
                .border_t_1()
                .border_color(c(theme::BORDER_SUBTLE))
                .child(crate::projects::project_tile(p, 32.))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(ui::truncated(format!("{} · {}", worktree_name(wt), p.name)).text_size(px(14.)).font_medium())
                        .child(ui::truncated(crate::projects::short_home(&wt.path)).text_size(px(13.)).text_color(c(TEXT_FAINT)))
                        .child(div().text_size(px(13.)).text_color(c(TEXT_MUTED)).child(self.leftovers(project, wt)))
                        .children(self.removal_notes(wt)),
                )
                .map(|el| match self.removal_controls("cleanup", n, project, wt, true, cx) {
                    Some(controls) => el.child(controls),
                    None => el
                        .when_some(verdict, |el, v| el.child(ui::pill(v.label, v.hex)))
                        .child(
                            ui::outline_button(("cleanup-keep", n), None, "Keep")
                                .h(px(28.))
                                .text_size(px(13.))
                                .tooltip_text("Leave it; not suggested again until Ultira restarts")
                                .control()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.cleanup.kept.insert(keep.clone());
                                    cx.notify();
                                })),
                        )
                        .child(
                            ui::outline_button(("cleanup-remove", n), Some(IconName::Trash), "Remove")
                                .h(px(28.))
                                .text_size(px(13.))
                                .tooltip_text("Asks once more, saying what goes with it")
                                .control()
                                .on_click(cx.listener(move |this, _, _, cx| this.remove_worktree(project, remove.clone(), cx))),
                        ),
                })
        });
        let skipped_rows = skipped.iter().map(|&(project, wt, agent)| {
            h_flex()
                .flex_shrink_0()
                .px_5()
                .py_2()
                .gap_2()
                .text_size(px(13.))
                .child(div().flex_shrink_0().text_color(c(TEXT_MUTED)).child(format!("{} · {}", worktree_name(wt), self.projects[project].name)))
                .child(div().min_w_0().truncate().text_color(c(TEXT_FAINT)).child(format!("skipped: {} {} inside", agent.tool.name(), agent_doing(agent))))
        });
        let body = v_flex()
            .id("cleanup-list")
            .max_h(px(440.))
            .overflow_y_scroll()
            .when(cleanable.is_empty(), |el| el.child(div().px_5().py_4().child(ui::muted("Nothing left to clean up."))))
            .children(rows)
            .when(!skipped.is_empty(), |el| {
                el.child(div().px_5().pt_4().pb_1().border_t_1().border_color(c(theme::BORDER_SUBTLE)).child(ui::th("Left alone: an agent is still in there"))).children(skipped_rows).child(div().h_2())
            });
        Some(
            div()
                .id("cleanup-backdrop")
                .absolute()
                .inset_0()
                // The page underneath gets no hover or tooltips.
                .occlude()
                .bg(gpui_kit::black().opacity(0.7))
                .flex()
                .items_center()
                .justify_center()
                .on_click(cx.listener(move |this, _, _, cx| close(this, cx)))
                .child(
                    v_flex()
                        .id("cleanup-sheet")
                        .w(px(760.))
                        .rounded(px(14.))
                        .overflow_hidden()
                        .bg(c(theme::CARD))
                        .border_1()
                        .border_color(c(theme::BORDER))
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(
                            h_flex()
                                .p_5()
                                .gap_3()
                                .child(ui::icon_tile(IconName::BrushCleaning, GREEN, 40.))
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .child(div().text_size(px(18.)).font_bold().child("Finished worktrees"))
                                        .child(ui::muted("Merged, remote branch deleted, folder deleted or untouched for 30 days, with nothing uncommitted.")),
                                )
                                .child(ui::icon_button("cleanup-close", IconName::X).tooltip_key("Close", "Esc").on_click(cx.listener(move |this, _, _, cx| close(this, cx)))),
                        )
                        .child(body)
                        .dialog("cleanup-sheet", &self.cleanup.focus, |this, _, cx| this.remove_armed(cx), cx),
                )
                .into_any_element(),
        )
    }

    /// What removing the worktree loses (nothing) and what becomes of its branch.
    fn leftovers(&self, project: usize, wt: &Worktree) -> String {
        let folder = if wt.missing { "Its folder is gone already" } else { "Nothing uncommitted" };
        let unpushed = |b: &str| self.projects[project].status.as_ref().is_some_and(|s| s.has_unpushed(b));
        match wt.branch.as_deref() {
            None => folder.to_string(),
            Some(b) if self.branch_finished(project, b) => format!("{folder} · {b} is merged and can go with it"),
            Some(b) if self.branch_done(project, wt) => format!("{folder} · {b}'s remote branch is gone; it goes too if git sees it merged"),
            Some(b) if unpushed(b) => format!("{folder} · {b} stays: it has commits that aren't pushed"),
            Some(b) => format!("{folder} · {b} stays"),
        }
    }
}

/// A worktree's branch, or where its detached HEAD is.
pub(crate) fn worktree_name(wt: &Worktree) -> String {
    match (&wt.branch, &wt.detached_at) {
        (Some(branch), _) => branch.clone(),
        (None, Some(at)) => format!("detached at {at}"),
        (None, None) => "detached".into(),
    }
}

/// Why [`Removal::AgentBusy`] refused.
pub(crate) fn busy_refusal(agent: &Agent) -> String {
    format!("{} {} in this worktree; finish or stop that session first", agent.tool.name(), agent_doing(agent))
}

/// "is working", "is waiting for you", …: what an agent is up to, after its name.
pub(crate) fn agent_doing(agent: &Agent) -> &'static str {
    match agent.state {
        State::NeedsInput => "is waiting for you",
        State::Stalled => "stalled",
        State::Working => "is working",
        State::Idle => "is idle",
        State::Done => "has ended",
    }
}
