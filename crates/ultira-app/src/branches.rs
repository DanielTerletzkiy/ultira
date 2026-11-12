//! A project's local branches: how each stands against origin (ahead, behind, never pushed,
//! merged, no commits of its own, remote deleted), switching to one without opening an IDE, and
//! deleting the merged ones (only when git has all their commits, with Undo).

use std::path::PathBuf;

use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable, StyledExt, h_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use ultira_git::{DeletedBranch, NewWorktreeReason, Plan, RepoStatus, Switching};

use crate::confirm::Confirm;
use crate::hub::Hub;
use crate::theme::{self, AMBER, BLUE, GREEN, RED, TEXT_FAINT, TEXT_MUTED, VIOLET, c};
use crate::toast::{ToastAction, ToastKind};
use crate::ui::{self, TooltipText};

const MAX_BRANCHES: usize = 30;

/// The branches a project page lists: the current one, then the default one, then the most
/// recently committed.
pub(crate) fn listed_branches(status: &RepoStatus) -> Vec<&str> {
    let mut branches: Vec<&str> = status.branches.iter().map(String::as_str).collect();
    branches.sort_by_key(|b| (status.branch.as_deref() != Some(b), status.default_branch.as_deref() != Some(b)));
    branches.truncate(MAX_BRANCHES);
    branches
}

impl Hub {
    pub(crate) fn render_branches(&self, index: usize, status: &RepoStatus, cx: &mut Context<Self>) -> Div {
        let merged = self.merged_branches(index);
        let rows: Vec<AnyElement> = listed_branches(status).into_iter().enumerate().map(|(i, branch)| self.render_branch(index, status, i, branch, cx)).collect();
        let hidden = status.branches.len().saturating_sub(MAX_BRANCHES);
        ui::card()
            .flex_shrink_0()
            .child(ui::card_header("Branches", format!("{} local · current and default first, then latest commit", status.branches.len())).when(!merged.is_empty(), |el| {
                let tip = format!("Deletes {} (asks first): all their commits are in {}. Undo brings them back.", merged.join(", "), status.default_branch.as_deref().unwrap_or("the default branch"));
                let label = if merged.len() == 1 { "Delete 1 merged branch".to_string() } else { format!("Delete {} merged branches", merged.len()) };
                el.child(
                    ui::outline_button("delete-merged", Some(IconName::GitBranchMinus), label)
                        .h(px(28.))
                        .text_size(px(13.))
                        .tooltip_text(tip)
                        .on_click(cx.listener(move |this, _, _, cx| this.ask_delete_merged(index, merged.clone(), cx))),
                )
            }))
            .child(
                h_flex()
                    .px_5()
                    .pb_2()
                    .gap_4()
                    .child(ui::th("Branch").flex_1())
                    .child(ui::th("State").w(px(300.)))
                    .child(div().w(px(160.))),
            )
            .children(rows)
            .when(hidden > 0, |el| el.child(div().px_5().py_3().child(ui::faint(format!("+{hidden} older branches")))))
    }

    fn render_branch(&self, index: usize, status: &RepoStatus, i: usize, branch: &str, cx: &mut Context<Self>) -> AnyElement {
        let current = status.branch.as_deref() == Some(branch);
        let is_default = status.default_branch.as_deref() == Some(branch);
        let selected = self.branch_cursor.as_deref() == Some(branch);
        let ide = self.projects[index].preferred.as_ref().map(|p| p.0.clone());
        let (switch, open, remove, pick) = (branch.to_string(), branch.to_string(), branch.to_string(), branch.to_string());
        ui::table_row(("branch", i), selected)
            .min_h(px(48.))
            .py_1()
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                if event.click_count() >= 2 {
                    this.switch_branch(index, pick.clone(), cx);
                } else {
                    this.branch_cursor = Some(pick.clone());
                    cx.notify();
                }
            }))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .child(Icon::new(if current { IconName::CircleDot } else { IconName::GitBranch }).small().text_color(if current { c(GREEN) } else { c(TEXT_FAINT) }))
                    .child(ui::truncated(branch.to_string()).text_size(px(14.)).when(current, |d| d.font_semibold()))
                    .when_some(ultira_git::issue_key(branch), |el, key| el.child(ui::pill(key, theme::accent()).text_size(px(12.)))),
            )
            .child(h_flex().w(px(300.)).flex_wrap().gap_1().children(self.branch_state(index, status, i, branch)))
            .child(
                h_flex()
                    .w(px(160.))
                    .justify_end()
                    .when(!is_default, |el| el.child(self.branch_actions("branch", i, index, branch, cx)))
                    .when(self.deletable_branch(index, branch), |el| {
                        let tip = format!("Delete {branch}: git deletes it only if all its commits are in {}. Undo brings it back.", status.default_branch.as_deref().unwrap_or("the default branch"));
                        el.child(ui::ghost_icon(("delete-branch", i), IconName::GitBranchMinus).tooltip_text(tip).on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.delete_branches(index, vec![remove.clone()], cx);
                        })))
                    })
                    // A worktree's branch can't be switched to; its IDE button opens the worktree.
                    .when(!current && status.worktree_for(branch).is_none(), |el| {
                        // Only a new worktree will do: an agent works in the main checkout, git is in the middle of
                        // something, or changes on a detached HEAD have no branch to be stashed on.
                        let switchable = match status.checkout_plan(branch, self.switching(index)) {
                            Plan::NewWorktree(NewWorktreeReason::LocalChanges) if status.branch.is_none() => false,
                            Plan::NewWorktree(NewWorktreeReason::LocalChanges | NewWorktreeReason::UntrackedFiles(_)) => self.switching(index) != Switching::Never,
                            Plan::NewWorktree(_) => false,
                            _ => true,
                        };
                        let icon = if switchable { IconName::ArrowRightLeft } else { IconName::FolderGit2 };
                        el.child(ui::ghost_icon(("switch-branch", i), icon).tooltip_key(self.branch_place(index, branch, false).1, "⏎").on_click(cx.listener(
                            move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.switch_branch(index, switch.clone(), cx);
                            },
                        )))
                    })
                    .when_some(ide, |el, ide| {
                        el.child(
                            crate::projects::ide_button(("open-branch", i), &ide).tooltip_text(self.branch_place(index, branch, true).1).on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.open_branch(index, open.clone(), cx);
                            })),
                        )
                    }),
            )
            .into_any_element()
    }

    /// The pills of a branch row: where it is, its PR, and how it stands against origin.
    fn branch_state(&self, index: usize, status: &RepoStatus, i: usize, branch: &str) -> Vec<AnyElement> {
        let info = status.branch_info.get(branch).cloned().unwrap_or_default();
        let current = status.branch.as_deref() == Some(branch);
        let default = status.default_branch.as_deref().unwrap_or("the default branch");
        let chip = |id: &str, text: String, hex: u32, tip: String| div().id(SharedString::from(format!("{id}-{i}"))).flex_shrink_0().child(ui::pill(text, hex)).tooltip_text(tip).into_any_element();
        let mut pills = Vec::new();
        if current {
            pills.push(ui::pill("current", GREEN).into_any_element());
        }
        if status.default_branch.as_deref() == Some(branch) {
            pills.push(ui::pill("default", TEXT_MUTED).into_any_element());
        }
        if status.worktree_for(branch).is_some_and(|w| !w.is_main) {
            pills.push(ui::pill("worktree", BLUE).into_any_element());
        }
        if current && status.is_dirty() {
            pills.push(ui::pill(format!("{} changed", status.dirty_files), AMBER).into_any_element());
        }
        if let Some(pr) = self.pr_for_branch(index, branch) {
            pills.push(crate::details::pr_pill(("branch-pr", i), pr).into_any_element());
        }
        if self.branch_finished(index, branch) {
            pills.push(chip("merged", "merged".into(), VIOLET, format!("Its work is in {default}")));
        } else if info.empty {
            pills.push(chip("empty", "no commits yet".into(), TEXT_MUTED, format!("Nothing was committed on it: it's where {default} was")));
        }
        if info.upstream_gone {
            pills.push(chip("gone", "gone".into(), TEXT_MUTED, "Its remote branch was deleted, usually when its pull request merged".into()));
        } else if info.has_upstream {
            if info.ahead > 0 {
                pills.push(chip("ahead", format!("↑{}", info.ahead), AMBER, format!("{} to push", ui::count(info.ahead as usize, "commit"))));
            }
            if info.behind > 0 {
                pills.push(chip("behind", format!("↓{}", info.behind), BLUE, format!("{} on origin it doesn't have yet, as of the last fetch", ui::count(info.behind as usize, "commit"))));
            }
        } else if status.remote_url.is_some() && !info.merged {
            let tip = if status.has_unpushed(branch) { "Never pushed: its commits are only on this machine" } else { "Never pushed, and no commits of its own yet" };
            pills.push(chip("local", "local only".into(), TEXT_MUTED, tip.into()));
        }
        pills
    }

    /// A branch whose work is done (merged, or its remote branch deleted) and that nothing has
    /// checked out: the current, default or a worktree's branch stays.
    pub(crate) fn deletable_branch(&self, index: usize, branch: &str) -> bool {
        let Some(status) = self.projects[index].status.as_ref() else { return false };
        let held = status.branch.as_deref() == Some(branch) || status.worktrees.iter().any(|w| w.branch.as_deref() == Some(branch));
        let gone = status.branch_info.get(branch).is_some_and(|i| i.upstream_gone);
        !held && status.default_branch.as_deref() != Some(branch) && (gone || self.branch_finished(index, branch))
    }

    /// Deletable branches git sees fully merged, so deleting them can't fail on that. The pinned
    /// ticket's branches stay out of it: that work is still going on.
    fn merged_branches(&self, index: usize) -> Vec<String> {
        let Some(status) = self.projects[index].status.as_ref() else { return Vec::new() };
        let pinned = |b: &str| self.context.as_ref().is_some_and(|t| ultira_git::branch_mentions(b, &t.key));
        status
            .branches
            .iter()
            .filter(|b| status.branch_info.get(*b).is_some_and(|i| i.merged) && self.deletable_branch(index, b) && !pinned(b))
            .cloned()
            .collect()
    }

    /// Deleting branches in bulk names every one first.
    fn ask_delete_merged(&mut self, index: usize, branches: Vec<String>, cx: &mut Context<Self>) {
        let p = &self.projects[index];
        let default = p.status.as_ref().and_then(|s| s.default_branch.clone()).unwrap_or_else(|| "the default branch".into());
        let (path, count) = (p.path.clone(), branches.len());
        let title = if count == 1 { format!("Delete {}?", branches[0]) } else { format!("Delete {count} merged branches?") };
        let ask = Confirm::new(format!("delete merged {}", path.display()), IconName::GitBranchMinus, RED, title, format!("{} · all their commits are in {default}", p.name), if count == 1 { "Delete it".to_string() } else { format!("Delete {count}") })
            .items(branches.clone())
            .note("Local branches only: nothing on origin changes. Undo brings them back, tracking what they tracked.")
            .run(move |this, cx| {
                if let Some(index) = this.projects.iter().position(|p| p.path == path) {
                    this.delete_branches(index, branches, cx);
                }
            });
        self.ask(ask, cx);
    }

    /// Deletes branches whose commits are all merged; git keeps any that aren't, and the toast
    /// says why. Undo brings the deleted ones back.
    pub(crate) fn delete_branches(&mut self, index: usize, branches: Vec<String>, cx: &mut Context<Self>) {
        let repo = self.projects[index].path.clone();
        let busy = format!("Deleting {}…", if branches.len() == 1 { branches[0].clone() } else { format!("{} branches", branches.len()) });
        self.set_message(busy.clone());
        let work_repo = repo.clone();
        self.background(
            cx,
            move || branches.into_iter().map(|b| (ultira_git::delete_branch(&work_repo, &b).map_err(|e| format!("{e:#}")), b)).collect::<Vec<_>>(),
            move |this, results, cx| {
                this.settle_message(&busy);
                let mut deleted = Vec::new();
                for (result, branch) in results {
                    match result {
                        Ok(gone) => deleted.push(gone),
                        Err(err) => this.toast(ToastKind::Failed, format!("Kept {branch}: {err}"), None),
                    }
                }
                if !deleted.is_empty() {
                    let names: Vec<&str> = deleted.iter().map(|d| d.name.as_str()).collect();
                    let text = match names.as_slice() {
                        [one] => format!("Deleted the branch {one}"),
                        many => format!("Deleted {} branches: {}", many.len(), many.join(", ")),
                    };
                    let undo_repo = repo.clone();
                    this.toast(ToastKind::Done, text, Some(ToastAction::new("Undo", move |this, cx| this.restore_branches(undo_repo.clone(), deleted.clone(), cx))));
                }
                this.branch_cursor = None;
                this.refresh_projects(vec![repo], cx);
            },
        );
    }

    fn restore_branches(&mut self, repo: PathBuf, deleted: Vec<DeletedBranch>, cx: &mut Context<Self>) {
        let work_repo = repo.clone();
        self.background(
            cx,
            move || deleted.iter().map(|d| (ultira_git::restore_branch(&work_repo, d).map_err(|e| format!("{e:#}")), d.name.clone())).collect::<Vec<_>>(),
            move |this, results, cx| {
                for (result, branch) in results {
                    match result {
                        Ok(()) => this.toast(ToastKind::Done, format!("Restored the branch {branch}"), None),
                        Err(err) => this.toast(ToastKind::Failed, format!("Couldn't restore {branch}: {err}"), None),
                    }
                }
                this.refresh_projects(vec![repo], cx);
            },
        );
    }

    /// j/k on a project page: through its branches as listed.
    pub(crate) fn move_branch_cursor(&mut self, by: isize) {
        let Some(status) = self.selected_project().and_then(|p| p.status.as_ref()) else { return };
        let branches = listed_branches(status);
        if branches.is_empty() {
            return;
        }
        let at = self.branch_cursor.as_deref().and_then(|c| branches.iter().position(|b| *b == c));
        let next = match at {
            None if by > 0 => 0,
            None => branches.len() - 1,
            Some(i) => i.saturating_add_signed(by).min(branches.len() - 1),
        };
        self.branch_cursor = Some(branches[next].to_string());
    }

    /// Enter on a project page: switches to the branch under the cursor.
    pub(crate) fn switch_to_cursor(&mut self, cx: &mut Context<Self>) {
        if let (Some(index), Some(branch)) = (self.selected, self.branch_cursor.clone()) {
            self.switch_branch(index, branch, cx);
        }
    }
}
