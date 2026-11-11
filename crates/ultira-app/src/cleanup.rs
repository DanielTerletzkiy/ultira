//! Finished worktrees: which ones are safe to remove (merged, remote branch deleted, PR merged,
//! or untouched for weeks) and removing them without ever losing work — git refuses to remove a
//! worktree with changes, branches are only deleted when fully merged and you said so, and an
//! agent's worktree isn't pulled out from under it.

use std::path::{Path, PathBuf};

use gpui_kit::*;
use ultira_agents::{Agent, State};
use ultira_forge::PrState;
use ultira_git::Worktree;

use crate::hub::Hub;
use crate::theme::{AMBER, GREEN, TEXT_FAINT, TEXT_MUTED};
use crate::toast::ToastKind;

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
        let status = self.projects[project].status.as_ref()?;
        if let Some(agent) = self.agent_in_worktree(&wt.path) {
            let label = format!("{} {}", agent.tool.name(), agent.state.label().to_lowercase());
            return Some(Verdict { label, hex: crate::agents::state_hex(agent.state), cleanable: false });
        }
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
        } else if info.merged {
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

    /// The branch's work landed: its PR merged, or it was pushed and is merged into the default
    /// branch. (`git branch --merged` alone is also true for a branch without commits of its own,
    /// e.g. one just created for an agent.)
    fn branch_finished(&self, project: usize, branch: &str) -> bool {
        let info = self.projects[project].status.as_ref().and_then(|s| s.branch_info.get(branch)).cloned().unwrap_or_default();
        let pr_merged = self
            .known_prs()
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

    /// Ticks or unticks deleting the branch along with the armed worktree.
    pub(crate) fn toggle_delete_branch(&mut self, cx: &mut Context<Self>) {
        if let Some(armed) = self.confirm_remove.as_mut() {
            armed.delete_branch = !armed.delete_branch;
            cx.notify();
        }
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
