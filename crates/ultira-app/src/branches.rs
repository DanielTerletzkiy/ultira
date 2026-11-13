//! A project's local branches: how each stands against origin (ahead, behind, never pushed,
//! merged, no commits of its own, remote deleted), switching to one without opening an IDE, and
//! deleting the merged ones (only when git has all their commits, with Undo). Every row keeps
//! its actions in the same columns, and a deleted branch keeps its row, so nothing moves under
//! the pointer.

use std::path::PathBuf;

use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable, StyledExt, h_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use crate::theme::px;
use ultira_git::{DeletedBranch, NewWorktreeReason, Plan, RepoStatus, Switching};

use crate::confirm::Confirm;
use crate::hub::Hub;
use crate::theme::{self, AMBER, BLUE, GREEN, RED, TEXT_FAINT, TEXT_MUTED, VIOLET, c};
use crate::toast::{ToastAction, ToastKind};
use crate::ui::{self, TooltipText};

const MAX_BRANCHES: usize = 30;
/// A row's five action places (switch, push, create PR, IDE, delete) and the gaps between them.
const ACTIONS_GAP: f32 = 2.;
const ACTIONS_WIDTH: f32 = 5. * 30. + 4. * ACTIONS_GAP;

/// A branch deleted from a project page: its row stays in place, struck through and with Undo,
/// until the project is opened again. It shows only while the branch is gone.
pub(crate) struct Deleted {
    repo: PathBuf,
    branch: DeletedBranch,
    /// Its place among the rows shown when it went, deleted ones included.
    row: usize,
    /// Undo was clicked: it is on its way back.
    restoring: bool,
}

/// A row of a project page's branch list.
enum Row<'a> {
    Branch(&'a str),
    Deleted(&'a Deleted),
}

impl Row<'_> {
    fn name(&self) -> &str {
        match self {
            Row::Branch(branch) => branch,
            Row::Deleted(gone) => &gone.branch.name,
        }
    }
}

/// The branches a project page lists: the current one, then the default one, then the most
/// recently committed. One older under the cursor (picked in Cmd-K) takes the last row, so what
/// Enter switches to shows.
pub(crate) fn listed_branches<'a>(status: &'a RepoStatus, cursor: Option<&str>) -> Vec<&'a str> {
    let mut branches: Vec<&str> = status.branches.iter().map(String::as_str).collect();
    branches.sort_by_key(|b| (status.branch.as_deref() != Some(b), status.default_branch.as_deref() != Some(b)));
    if let Some(at) = cursor.and_then(|c| branches.iter().position(|b| *b == c)).filter(|at| *at >= MAX_BRANCHES) {
        branches.swap(MAX_BRANCHES - 1, at);
    }
    branches.truncate(MAX_BRANCHES);
    branches
}

/// Puts deleted rows back among `rows`, each at the place it had among the rows shown when it
/// went: in that order, so each lands exactly there.
fn put_back<T>(rows: &mut Vec<T>, mut deleted: Vec<(usize, T)>) {
    deleted.sort_by_key(|(row, _)| *row);
    for (row, gone) in deleted {
        rows.insert(row.min(rows.len()), gone);
    }
}

impl Hub {
    /// The listed branches with the ones deleted from the page back in the rows they had.
    fn branch_rows<'a>(&'a self, index: usize, status: &'a RepoStatus) -> Vec<Row<'a>> {
        let mut rows: Vec<Row> = listed_branches(status, self.branch_cursor.as_deref()).into_iter().map(Row::Branch).collect();
        let repo = &self.projects[index].path;
        put_back(&mut rows, self.deleted_branches.iter().filter(|d| d.repo == *repo && !status.branches.contains(&d.branch.name)).map(|d| (d.row, Row::Deleted(d))).collect());
        rows
    }

    pub(crate) fn render_branches(&self, index: usize, status: &RepoStatus, cx: &mut Context<Self>) -> Div {
        let merged = self.cleanup_branches(index);
        // Ids by row shown: when a branch above is deleted, the rows below keep theirs.
        let rows: Vec<AnyElement> = self
            .branch_rows(index, status)
            .into_iter()
            .enumerate()
            .map(|(i, row)| match row {
                Row::Branch(branch) => self.render_branch(index, status, i, branch, cx),
                Row::Deleted(gone) => self.render_deleted_branch(i, gone, cx),
            })
            .collect();
        let hidden = status.branches.len().saturating_sub(MAX_BRANCHES);
        ui::card()
            .flex_shrink_0()
            .child(ui::card_header("Branches", format!("{} local · current and default first, then latest commit", status.branches.len())).when(!merged.is_empty(), |el| {
                let tip = format!("Deletes {} (asks first): all their commits are in {}. Undo brings them back.", crate::bulk::name_list(&merged), status.default_branch.as_deref().unwrap_or("the default branch"));
                let label = if merged.len() == 1 { "Delete 1 merged branch".to_string() } else { format!("Delete {} merged branches", merged.len()) };
                el.child(
                    ui::outline_button("delete-merged", Some(IconName::Trash), label)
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
                    .child(div().w(px(ACTIONS_WIDTH))),
            )
            .children(rows)
            .when(hidden > 0, |el| el.child(div().px_5().py_3().child(ui::faint(format!("+{hidden} older branches")))))
    }

    fn render_branch(&self, index: usize, status: &RepoStatus, i: usize, branch: &str, cx: &mut Context<Self>) -> AnyElement {
        let current = status.branch.as_deref() == Some(branch);
        let is_default = status.default_branch.as_deref() == Some(branch);
        let selected = self.branch_cursor.as_deref() == Some(branch);
        let ide = self.projects[index].preferred.as_ref().map(|p| p.0.clone());
        let (to_switch, to_open, to_remove, pick) = (branch.to_string(), branch.to_string(), branch.to_string(), branch.to_string());
        // A worktree's branch can't be switched to; its IDE button opens the worktree.
        let switch = (!current && status.worktree_for(branch).is_none()).then(|| {
            // Only a new worktree will do: an agent works in the main checkout, git is in the middle of
            // something, or changes on a detached HEAD have no branch to be stashed on.
            let switchable = match status.checkout_plan(branch, self.switching(index)) {
                Plan::NewWorktree(NewWorktreeReason::LocalChanges) if status.branch.is_none() => false,
                Plan::NewWorktree(NewWorktreeReason::LocalChanges | NewWorktreeReason::UntrackedFiles(_)) => self.switching(index) != Switching::Never,
                Plan::NewWorktree(_) => false,
                _ => true,
            };
            let icon = if switchable { IconName::ArrowRightLeft } else { IconName::FolderGit2 };
            ui::ghost_icon(("switch-branch", i), icon).tooltip_key(self.branch_place(index, branch, false).1, "⏎").on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.switch_branch(index, to_switch.clone(), cx);
            }))
        });
        let open = ide.map(|ide| {
            crate::projects::ide_button(("open-branch", i), &ide).tooltip_text(self.branch_place(index, branch, true).1).on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.open_branch(index, to_open.clone(), cx);
            }))
        });
        let delete = self.deletable_branch(index, branch).then(|| {
            let tip = format!("Delete {branch}: git deletes it only if all its commits are in {}. Undo brings it back.", status.default_branch.as_deref().unwrap_or("the default branch"));
            ui::danger_icon(("delete-branch", i), IconName::Trash).tooltip_text(tip).on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.delete_branches(index, vec![to_remove.clone()], cx);
            }))
        });
        // The default branch gets no PR of its own, nor a push from here.
        let (push, create_pr) = if is_default { (None, None) } else { (self.push_button("branch", i, index, branch, cx), self.create_pr_button("branch", i, index, branch, cx)) };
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
                    .w(px(ACTIONS_WIDTH))
                    .justify_end()
                    .gap(px(ACTIONS_GAP))
                    .child(ui::action_slot(switch))
                    .child(ui::action_slot(push))
                    .child(ui::action_slot(create_pr))
                    .child(ui::action_slot(open))
                    .child(ui::action_slot(delete)),
            )
            .into_any_element()
    }

    /// A deleted branch, in the row it had: struck through, with Undo away from where its
    /// delete button was, so a second click there does nothing.
    fn render_deleted_branch(&self, n: usize, gone: &Deleted, cx: &mut Context<Self>) -> AnyElement {
        let name = gone.branch.name.clone();
        let (repo, branch) = (gone.repo.clone(), gone.branch.clone());
        let undo = div()
            .id(("undo-delete-branch", n))
            .font_semibold()
            .text_color(c(theme::accent()))
            .cursor_pointer()
            .hover(|el| el.underline())
            .tooltip_text(format!("Bring {name} back at the same commit, tracking what it tracked"))
            .on_click(cx.listener(move |this, _, _, cx| this.restore_branches(repo.clone(), vec![branch.clone()], cx)))
            .child("Undo");
        ui::table_row(("deleted-branch", n), false)
            .min_h(px(48.))
            .py_1()
            .cursor_default()
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .child(Icon::new(IconName::Trash).small().text_color(c(TEXT_FAINT)))
                    .child(ui::truncated(name.clone()).text_size(px(14.)).text_color(c(TEXT_FAINT)).line_through()),
            )
            .child(
                h_flex()
                    .w(px(300.))
                    .gap_2()
                    .text_size(px(13.))
                    .child(div().text_color(c(TEXT_FAINT)).child(if gone.restoring { "deleted · restoring…" } else { "deleted" }))
                    .when(!gone.restoring, |el| el.child(undo)),
            )
            .child(div().w(px(ACTIONS_WIDTH)))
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

    /// Deleting branches in bulk names every one first.
    fn ask_delete_merged(&mut self, index: usize, branches: Vec<String>, cx: &mut Context<Self>) {
        let p = &self.projects[index];
        let default = p.status.as_ref().and_then(|s| s.default_branch.clone()).unwrap_or_else(|| "the default branch".into());
        let (path, count) = (p.path.clone(), branches.len());
        let title = if count == 1 { format!("Delete {}?", branches[0]) } else { format!("Delete {count} merged branches?") };
        let ask = Confirm::new(format!("delete merged {}", path.display()), IconName::Trash, RED, title, format!("{} · all their commits are in {default}", p.name), if count == 1 { "Delete it".to_string() } else { format!("Delete {count}") })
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
        let (repo, name) = (self.projects[index].path.clone(), self.projects[index].name.clone());
        let shown: Vec<String> = self.projects[index].status.as_ref().map(|s| self.branch_rows(index, s).iter().map(|row| row.name().to_string()).collect()).unwrap_or_default();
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
                        Ok(gone) => {
                            this.deleted_branches.retain(|d| d.repo != repo || d.branch.name != gone.name);
                            if let Some(row) = shown.iter().position(|b| *b == gone.name) {
                                this.deleted_branches.push(Deleted { repo: repo.clone(), branch: gone.clone(), row, restoring: false });
                            }
                            deleted.push(gone);
                        }
                        Err(err) => this.toast_about(&name, ToastKind::Failed, format!("Kept {branch}: {err}"), None),
                    }
                }
                if !deleted.is_empty() {
                    let names: Vec<&str> = deleted.iter().map(|d| d.name.as_str()).collect();
                    let text = match names.as_slice() {
                        [one] => format!("Deleted the branch {one}"),
                        many => format!("Deleted {} branches: {}", many.len(), many.join(", ")),
                    };
                    let undo_repo = repo.clone();
                    this.toast_about(&name, ToastKind::Done, text, Some(ToastAction::new("Undo", move |this, cx| this.restore_branches(undo_repo.clone(), deleted.clone(), cx))));
                }
                this.branch_cursor = None;
                this.refresh_projects(vec![repo], cx);
            },
        );
    }

    fn restore_branches(&mut self, repo: PathBuf, deleted: Vec<DeletedBranch>, cx: &mut Context<Self>) {
        // Once per branch, however often Undo is clicked (on its row, on the toast).
        let deleted: Vec<DeletedBranch> = deleted
            .into_iter()
            .filter(|branch| match self.deleted_branches.iter_mut().find(|d| d.repo == repo && d.branch.name == branch.name) {
                Some(gone) if gone.restoring => false,
                Some(gone) => {
                    gone.restoring = true;
                    true
                }
                None => true,
            })
            .collect();
        if deleted.is_empty() {
            return;
        }
        let (work_repo, name) = (repo.clone(), self.project_name(&repo));
        self.background(
            cx,
            move || deleted.iter().map(|d| (ultira_git::restore_branch(&work_repo, d).map_err(|e| format!("{e:#}")), d.name.clone())).collect::<Vec<_>>(),
            move |this, results, cx| {
                for (result, branch) in results {
                    match result {
                        // Its deleted row stays until the refresh lists the branch again, so the
                        // page doesn't shrink and grow back in between.
                        Ok(()) => this.toast_about(&name, ToastKind::Done, format!("Restored the branch {branch}"), None),
                        Err(err) => {
                            if let Some(gone) = this.deleted_branches.iter_mut().find(|d| d.repo == repo && d.branch.name == branch) {
                                gone.restoring = false;
                            }
                            this.toast_about(&name, ToastKind::Failed, format!("Couldn't restore {branch}: {err}"), None);
                        }
                    }
                }
                this.refresh_projects(vec![repo], cx);
            },
        );
    }

    /// j/k on a project page: through its branches as listed.
    pub(crate) fn move_branch_cursor(&mut self, by: isize) {
        let Some(status) = self.selected_project().and_then(|p| p.status.as_ref()) else { return };
        let branches = listed_branches(status, self.branch_cursor.as_deref());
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

#[cfg(test)]
mod tests {
    use super::{MAX_BRANCHES, listed_branches, put_back};

    #[test]
    fn an_older_branch_under_the_cursor_is_listed() {
        let branches: Vec<String> = (0..MAX_BRANCHES + 5).map(|n| format!("b{n}")).collect();
        let status = ultira_git::RepoStatus { branches, ..Default::default() };
        let old = format!("b{}", MAX_BRANCHES + 2);
        assert!(!listed_branches(&status, None).contains(&old.as_str()));
        let listed = listed_branches(&status, Some(&old));
        assert_eq!((listed.len(), listed.last().copied()), (MAX_BRANCHES, Some(old.as_str())));
        assert_eq!(listed_branches(&status, Some("b3")), listed_branches(&status, None), "a listed one stays where it is");
    }

    #[test]
    fn deleted_branches_keep_their_rows() {
        // a b c d e shown; b goes, then d, whose row counts b's (still shown above it).
        let mut rows = vec!["a", "c", "d", "e"];
        put_back(&mut rows, vec![(1, "b")]);
        assert_eq!(rows, ["a", "b", "c", "d", "e"]);
        let d = rows.iter().position(|r| *r == "d").unwrap();
        let mut rows = vec!["a", "c", "e"];
        put_back(&mut rows, vec![(d, "d"), (1, "b")]);
        assert_eq!(rows, ["a", "b", "c", "d", "e"], "c stays where it was, d's row stays d's");
    }
}
