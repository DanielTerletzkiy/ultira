//! Finished worktrees: which ones are safe to remove (merged, remote branch deleted, PR merged,
//! or untouched for weeks) and removing them without ever losing work — git refuses to remove a
//! worktree with changes, branches are only deleted when fully merged and you said so, and an
//! agent's worktree isn't pulled out from under it while it works (an idle session in there
//! ends with it). `worktrees` lists them all and cleans up the finished ones together.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use gpui_kit::assets::IconName;
use gpui_kit::component::h_flex;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use crate::theme::px;
use ultira_agents::{Agent, NotEnded, State};
use ultira_forge::PrState;
use ultira_git::{BranchInfo, Worktree};

use crate::hub::Hub;
use crate::theme::{AMBER, GREEN, RED, TEXT_FAINT, TEXT_MUTED, c};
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

/// What the cleanup leaves out, or takes besides what it suggests.
#[derive(Default)]
pub(crate) struct Cleanup {
    /// Worktrees you chose to keep; not suggested again until Ultira restarts.
    pub kept: HashSet<PathBuf>,
    /// Worktrees it doesn't suggest (see [`Verdict::suggested`]) that you ticked anyway.
    pub picked: HashSet<PathBuf>,
    /// Sessions without a folder you chose to leave running, by id; likewise.
    pub spared: HashSet<String>,
}

/// Why a worktree is (or isn't) ready to go.
pub(crate) struct Verdict {
    pub label: String,
    pub hex: u32,
    /// Safe and sensible to remove: it can be ticked for the cleanup.
    pub cleanable: bool,
    /// Ticked for the cleanup unless you untick it. Not a stale worktree whose branch has
    /// commits that aren't pushed: that work may not be over, so it waits for you to tick it.
    pub suggested: bool,
}

/// The one rule for a linked worktree that no agent works in: why it counts as finished
/// (`None`: it doesn't), from git's view of its branch (`info`), whether that branch's work
/// landed (`finished`, a merged PR counts) and has commits no remote has (`unpushed`), at `now`
/// (Unix seconds). Agents › Worktrees, the Projects page and both cleanups go by it.
pub(crate) fn verdict_for(wt: &Worktree, info: Option<&BranchInfo>, finished: bool, unpushed: bool, now: i64) -> Option<Verdict> {
    if wt.missing {
        // The folder is gone already; only git's record of it (and maybe the branch) is left.
        return Some(Verdict { label: "folder deleted".into(), hex: TEXT_MUTED, cleanable: true, suggested: true });
    }
    if wt.dirty_files > 0 {
        return Some(Verdict { label: format!("{} uncommitted", wt.dirty_files), hex: AMBER, cleanable: false, suggested: false });
    }
    wt.branch.as_deref()?;
    let info = info.cloned().unwrap_or_default();
    let days = (now - info.last_commit) / 86_400;
    let (label, hex, suggested) = if finished {
        ("merged".to_string(), GREEN, true)
    } else if info.upstream_gone {
        ("remote branch deleted".to_string(), GREEN, true)
    } else if info.empty {
        // New and untouched: nothing to clean, nothing to say.
        return None;
    } else if info.last_commit > 0 && days >= STALE_DAYS {
        (format!("untouched {days}d"), TEXT_FAINT, !unpushed)
    } else {
        return None;
    };
    Some(Verdict { label, hex, cleanable: true, suggested })
}

/// How old a worktree's branch is, for its row: "last commit 3h ago", or for one without
/// commits of its own (its last commit is the default branch's, however old) "no commits yet ·
/// created 2m ago". Git counts a branch as [`empty`](BranchInfo::empty) by a rule of thumb, so
/// "no commits yet" only while its reflog shows it still where it was made; otherwise (a fetched
/// PR branch fast-forward merged since, or the reflog expired) nothing, rather than a claim or
/// the default branch's commit time.
pub(crate) fn branch_age(info: &BranchInfo) -> Option<String> {
    let ago = |t: i64| crate::tickets::ago_time(std::time::UNIX_EPOCH + std::time::Duration::from_secs(t.unsigned_abs()));
    if info.empty {
        return info.created.map(|t| format!("no commits yet · created {}", ago(t)));
    }
    (info.last_commit > 0).then(|| format!("last commit {}", ago(info.last_commit)))
}

/// A worktree's pills: why it is (or isn't) finished, and "unpushed" while its branch has commits
/// no remote has, so "2 uncommitted" never hides never-pushed work beside it.
pub(crate) fn worktree_pills(verdict: Option<&Verdict>, unpushed: bool) -> Vec<(String, u32)> {
    let mut pills: Vec<(String, u32)> = verdict.map(|v| (v.label.clone(), v.hex)).into_iter().collect();
    if unpushed {
        pills.push(("unpushed".to_string(), AMBER));
    }
    pills
}

impl Hub {
    pub(crate) fn worktree_verdict(&self, project: usize, wt: &Worktree) -> Option<Verdict> {
        if wt.is_main {
            return None;
        }
        if let Some(agent) = self.agent_in_worktree(&wt.path) {
            let label = format!("{} {}", agent.tool.name(), agent.state.label().to_lowercase());
            return Some(Verdict { label, hex: crate::agents::state_hex(agent.state), cleanable: false, suggested: false });
        }
        self.finished_verdict(project, wt)
    }

    /// Whether the worktree's branch has commits no remote has.
    pub(crate) fn worktree_unpushed(&self, project: usize, wt: &Worktree) -> bool {
        let status = self.projects[project].status.as_ref();
        wt.branch.as_deref().is_some_and(|b| status.is_some_and(|s| s.has_unpushed(b)))
    }

    /// Why a linked worktree counts as finished, whoever works in it.
    pub(crate) fn finished_verdict(&self, project: usize, wt: &Worktree) -> Option<Verdict> {
        let status = self.projects[project].status.as_ref()?;
        let branch = wt.branch.as_deref();
        let info = branch.and_then(|b| status.branch_info.get(b));
        let finished = branch.is_some_and(|b| self.branch_finished(project, b));
        let unpushed = branch.is_some_and(|b| status.has_unpushed(b));
        verdict_for(wt, info, finished, unpushed, chrono::Utc::now().timestamp())
    }

    /// A live agent (not just its ended session) working in the worktree at `path`.
    pub(crate) fn agent_in_worktree(&self, path: &Path) -> Option<&Agent> {
        self.agents.iter().find(|a| a.state != State::Done && a.cwd.starts_with(path))
    }

    /// An agent working or waiting for you in the worktree at `path`: removal waits for it.
    pub(crate) fn busy_agent_in(&self, path: &Path) -> Option<&Agent> {
        self.agent_in_worktree(path).filter(|a| busy(a))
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

    /// Every project's worktrees besides its main checkout.
    pub(crate) fn linked_worktrees(&self) -> impl Iterator<Item = (usize, &Worktree)> {
        self.projects.iter().enumerate().flat_map(|(i, p)| p.status.iter().flat_map(move |s| s.worktrees.iter().filter(|w| !w.is_main).map(move |w| (i, w))))
    }

    /// First click arms the button and says what will go (the branch too?) and who's in there;
    /// the second removes, and ends an idle session in there that would be left without a
    /// folder. A working agent's worktree isn't removed at all. The row shows the progress and,
    /// if git or our own checks refuse, why.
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
        let (repo, name) = (self.projects[project].path.clone(), self.projects[project].name.clone());
        let shown = crate::projects::short_home(&path);
        let sessions: Vec<Agent> = self.sessions_inside(&path).into_iter().cloned().collect();
        let sources = self.agent_sources.clone();
        self.background(
            cx,
            {
                let repo = repo.clone();
                move || {
                    let result = ultira_git::remove_worktree(&repo, &path, delete_branch).map_err(|e| format!("{e:#}"));
                    // Only once the folder is gone: a refused removal leaves the session its work.
                    let ended: Vec<(String, Result<(), NotEnded>)> =
                        if result.is_ok() { sessions.iter().map(|a| (a.session_id.clone(), crate::sandbox::end_agent(&sources, a))).collect() } else { Vec::new() };
                    (result, ended)
                }
            },
            move |this, (result, ended), cx| {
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
                for (id, result) in &ended {
                    this.note_ending(id, result);
                }
                let (kind, text) = match ended.iter().find_map(|(_, r)| r.as_ref().err().filter(|e| !e.over)) {
                    Some(err) => (ToastKind::Failed, format!("{text}; its Claude session is still open ({})", err.why)),
                    None if ended.iter().any(|(_, r)| r.is_ok()) => (kind, format!("{text}; ended the Claude session in it")),
                    None => (kind, text),
                };
                this.toast_about(name, kind, text, None);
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

    /// Under a worktree's name: who'd lose their folder (while armed), or why removing it was
    /// refused.
    pub(crate) fn removal_notes(&self, wt: &Worktree) -> Vec<Div> {
        let armed = self.confirm_remove.as_ref().is_some_and(|a| a.path == wt.path);
        let warning = self.agent_in_worktree(&wt.path).filter(|_| armed).map(|a| {
            format!("{} {} here (“{}”); removing the worktree ends that session too", a.tool.name(), agent_doing(a), a.title())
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
    /// Remove control.
    pub(crate) fn removal_controls(&self, id: &str, n: usize, project: usize, wt: &Worktree, cx: &mut Context<Self>) -> Option<Div> {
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
                            .cursor_pointer()
                            .text_size(px(13.))
                            .child(ui::checkbox(armed.delete_branch))
                            .child("Delete branch")
                            .tooltip_text("Merged, or its remote branch is gone. Git deletes it only if it's fully merged, so no commit gets lost.")
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_delete_branch(cx))),
                    )
                })
                .child(
                    ui::accent_button(SharedString::from(format!("{id}-confirm-remove-{n}")), Some(IconName::Trash), label)
                        .h(px(28.))
                        .text_size(px(13.))
                        .tooltip_text("Removes the worktree folder; git refuses if it has changes. Esc cancels.")
                        .on_click(cx.listener(move |this, _, _, cx| this.remove_worktree(project, path.clone(), cx))),
                ),
        )
    }

    /// What removing the worktree loses (nothing) and what becomes of its branch.
    pub(crate) fn leftovers(&self, project: usize, wt: &Worktree) -> String {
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
        State::YourTurn => "is waiting for your reply",
        State::Stalled => "stalled",
        State::Working => "is working",
        State::Idle => "is idle",
        State::Done => "has ended",
    }
}

/// Working or waiting for you (a prompt or its turn): cleanups leave such a session running,
/// and the worktree it works in.
pub(crate) fn busy(agent: &Agent) -> bool {
    matches!(agent.state, State::Working | State::NeedsInput | State::YourTurn)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use ultira_git::{BranchInfo, Worktree};

    use super::{branch_age, verdict_for, worktree_pills};

    const DAY: i64 = 86_400;
    const NOW: i64 = 1_800_000_000;

    fn worktree(branch: &str) -> Worktree {
        Worktree { path: PathBuf::from("/p/app.worktrees/x"), branch: Some(branch.into()), is_main: false, dirty_files: 0, missing: false, detached_at: None }
    }

    #[test]
    fn a_stale_worktree_with_unpushed_commits_is_listed_not_ticked() {
        let stale = BranchInfo { last_commit: NOW - 63 * DAY, ..Default::default() };
        let wt = worktree("spike/vault-agent");
        let v = verdict_for(&wt, Some(&stale), false, true, NOW).unwrap();
        assert_eq!((v.label.as_str(), v.cleanable, v.suggested), ("untouched 63d", true, false));
        let v = verdict_for(&wt, Some(&stale), false, false, NOW).unwrap();
        assert!(v.cleanable && v.suggested, "everything pushed: suggested");
        // Merged, or its remote branch deleted: suggested whatever git counts as unpushed.
        assert!(verdict_for(&wt, Some(&stale), true, true, NOW).unwrap().suggested);
        let gone = BranchInfo { upstream_gone: true, last_commit: NOW, ..Default::default() };
        assert!(verdict_for(&wt, Some(&gone), false, false, NOW).unwrap().suggested);
    }

    #[test]
    fn fresh_dirty_and_empty_worktrees_are_not_finished() {
        let fresh = BranchInfo { last_commit: NOW - DAY, ..Default::default() };
        assert!(verdict_for(&worktree("PAY-1"), Some(&fresh), false, true, NOW).is_none());
        // An agent's new branch sits on main's old commit: not stale, just new.
        let empty = BranchInfo { empty: true, in_default: true, last_commit: NOW - 90 * DAY, ..Default::default() };
        assert!(verdict_for(&worktree("PAY-2"), Some(&empty), false, false, NOW).is_none());
        let dirty = Worktree { dirty_files: 2, ..worktree("PAY-3") };
        let v = verdict_for(&dirty, Some(&fresh), true, false, NOW).unwrap();
        assert!(!v.cleanable && !v.suggested && v.label == "2 uncommitted");
        let missing = Worktree { missing: true, ..worktree("PAY-4") };
        assert!(verdict_for(&missing, None, false, true, NOW).unwrap().suggested);
    }

    #[test]
    fn a_branch_without_commits_of_its_own_says_when_it_was_made() {
        let now = chrono::Utc::now().timestamp();
        let empty = BranchInfo { empty: true, last_commit: now - 10 * 3600, created: Some(now - 120), ..Default::default() };
        assert_eq!(branch_age(&empty).as_deref(), Some("no commits yet · created 2m ago"));
        let unknown = BranchInfo { created: None, ..empty.clone() };
        assert_eq!(branch_age(&unknown), None, "moved since it was made, or forgotten: neither a claim nor main's commit time");
        let worked = BranchInfo { last_commit: now - 3 * 3600, ..Default::default() };
        assert_eq!(branch_age(&worked).as_deref(), Some("last commit 3h ago"));
        assert_eq!(branch_age(&BranchInfo::default()), None);
    }

    #[test]
    fn uncommitted_files_never_hide_unpushed_commits() {
        let fresh = BranchInfo { last_commit: NOW - DAY, ..Default::default() };
        let dirty = Worktree { dirty_files: 2, ..worktree("PAY-311") };
        let v = verdict_for(&dirty, Some(&fresh), false, true, NOW);
        let labels = |pills: Vec<(String, u32)>| pills.into_iter().map(|(l, _)| l).collect::<Vec<_>>();
        assert_eq!(labels(worktree_pills(v.as_ref(), true)), ["2 uncommitted", "unpushed"]);
        assert_eq!(labels(worktree_pills(None, true)), ["unpushed"]);
        assert!(worktree_pills(None, false).is_empty());
    }
}
