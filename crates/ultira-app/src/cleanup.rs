//! Finished worktrees: which ones are safe to remove (merged, remote branch deleted, PR merged,
//! or untouched for weeks) and removing them without ever losing work — git refuses to remove a
//! worktree with changes, and branches are only deleted when fully merged.

use std::path::PathBuf;

use gpui_kit::*;
use ultira_agents::State;
use ultira_forge::PrState;
use ultira_git::Worktree;

use crate::hub::Hub;
use crate::theme::{AMBER, GREEN, TEXT_FAINT, TEXT_MUTED};

/// Worktrees untouched this long are suggested for cleanup.
const STALE_DAYS: i64 = 30;

/// A worktree removal in progress or refused, shown on its row.
pub(crate) enum Removal {
    Running,
    Failed(String),
}

/// Why a worktree is (or isn't) ready to go.
pub(crate) struct Verdict {
    pub label: String,
    pub hex: u32,
    /// Safe and sensible to remove.
    pub cleanable: bool,
    /// Its branch is done for good, so delete it too (only if git agrees it's merged).
    pub delete_branch: bool,
}

impl Hub {
    pub(crate) fn worktree_verdict(&self, project: usize, wt: &Worktree) -> Option<Verdict> {
        if wt.is_main {
            return None;
        }
        let status = self.projects[project].status.as_ref()?;
        if let Some(agent) = self.agents.iter().find(|a| a.state != State::Done && a.cwd.starts_with(&wt.path)) {
            let label = format!("{} {}", agent.tool.name(), agent.state.label().to_lowercase());
            return Some(Verdict { label, hex: crate::agents::state_hex(agent.state), cleanable: false, delete_branch: false });
        }
        if wt.missing {
            // The folder is gone already; only git's record of it (and maybe the branch) is left.
            let delete_branch = wt.branch.as_deref().is_some_and(|b| self.branch_finished(project, b));
            return Some(Verdict { label: "folder deleted".into(), hex: TEXT_MUTED, cleanable: true, delete_branch });
        }
        if wt.dirty_files > 0 {
            return Some(Verdict { label: format!("{} uncommitted", wt.dirty_files), hex: AMBER, cleanable: false, delete_branch: false });
        }
        let branch = wt.branch.as_deref()?;
        let info = status.branch_info.get(branch).cloned().unwrap_or_default();
        let days = (chrono::Utc::now().timestamp() - info.last_commit) / 86_400;
        let finished = self.branch_finished(project, branch);
        let (label, hex) = if finished {
            ("merged".to_string(), GREEN)
        } else if info.upstream_gone {
            ("remote branch deleted".to_string(), GREEN)
        } else if info.merged {
            // New and untouched: nothing to clean, nothing to say.
            return None;
        } else if info.last_commit > 0 && days >= STALE_DAYS {
            (format!("untouched {days}d"), TEXT_FAINT)
        } else {
            return None;
        };
        Some(Verdict { label, hex, cleanable: true, delete_branch: finished || info.upstream_gone })
    }

    /// The branch's work landed: its PR merged, or it was pushed and is merged into the default
    /// branch. (`git branch --merged` alone is also true for a branch without commits of its own,
    /// e.g. one just created for an agent.)
    fn branch_finished(&self, project: usize, branch: &str) -> bool {
        let info = self.projects[project].status.as_ref().and_then(|s| s.branch_info.get(branch)).cloned().unwrap_or_default();
        let pr_merged = [&self.prs, &self.mine]
            .iter()
            .flat_map(|f| f.pull_requests.iter())
            .any(|pr| pr.state == PrState::Merged && pr.source_branch.as_deref() == Some(branch) && self.pr_in_project(pr, project));
        pr_merged || (info.merged && info.has_upstream)
    }

    /// Worktrees across all projects that can be cleaned up, as (project, worktree path).
    pub(crate) fn cleanable_worktrees(&self) -> Vec<(usize, PathBuf)> {
        self.projects
            .iter()
            .enumerate()
            .flat_map(|(i, p)| p.status.iter().flat_map(move |s| s.worktrees.iter().map(move |w| (i, w))))
            .filter(|(i, w)| self.worktree_verdict(*i, w).is_some_and(|v| v.cleanable))
            .map(|(i, w)| (i, w.path.clone()))
            .collect()
    }

    /// First click arms the button, the second removes. The row shows the progress and, if git
    /// or our own checks refuse, why.
    pub(crate) fn remove_worktree(&mut self, project: usize, path: PathBuf, delete_branch: bool, cx: &mut Context<Self>) {
        if matches!(self.removals.get(&path), Some(Removal::Running)) {
            return;
        }
        if self.confirm_remove.as_ref() != Some(&path) {
            self.removals.remove(&path);
            self.confirm_remove = Some(path);
            cx.notify();
            return;
        }
        self.confirm_remove = None;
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
                this.set_message(match result {
                    Ok(true) => format!("Removed {shown} and its merged branch"),
                    Ok(false) if delete_branch => format!("Removed {shown}; kept the branch (git doesn't see it as merged)"),
                    Ok(false) => format!("Removed {shown}"),
                    Err(err) => format!("Couldn't remove {shown}: {err}"),
                });
                this.refresh_projects(vec![repo.clone()], cx);
                cx.notify();
            },
        );
    }
}
