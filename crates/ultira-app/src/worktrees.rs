//! Every worktree across projects in one place, a view of the Agents page: what each holds, how
//! old it is, which agent works in it, and one cleanup of the finished ones that also ends the
//! sessions left in them or left without a folder. It asks first and keeps to cleanup.rs's
//! rules: a worktree with changes, ignored files you'd lose or an agent at work stays, and a
//! branch goes only once it's merged.

use std::collections::{BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

use gpui_kit::assets::IconName;
use gpui_kit::component::{StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use crate::theme::px;
use ultira_agents::{Agent, NotEnded, State};
use ultira_git::Worktree;

use crate::cleanup::{Removal, agent_doing, busy, busy_refusal, worktree_name};
use crate::confirm::Confirm;
use crate::hub::{Hub, View};
use crate::theme::{self, AMBER, GREEN, TEXT_FAINT, TEXT_MUTED, c};
use crate::toast::ToastKind;
use crate::ui::{self, TooltipText};

/// A worktree the cleanup removes, by paths: a rescan renumbers the projects meanwhile.
struct Job {
    repo: PathBuf,
    path: PathBuf,
    /// "web-shop · SHOP-149-delivery-estimate", for what the cleanup says.
    name: String,
    delete_branch: bool,
    /// The sessions inside, ended once the worktree is gone.
    agents: Vec<Agent>,
}

/// How the cleanup went, for the toast at its end.
#[derive(Default)]
struct Tally {
    removed: usize,
    branches: usize,
    ended: usize,
    failed: Vec<String>,
    /// Sessions that turned out to be over already: nothing was ended, nothing failed.
    over: Vec<String>,
}

/// A session's title and id, and how ending it went.
type Ending = (String, String, Result<(), NotEnded>);

impl Hub {
    /// The Agents page, showing every worktree, read again from git: what each row says of its
    /// branch ("no commits yet", "unpushed") must not wait on a change the watcher missed.
    pub(crate) fn show_worktrees(&mut self, cx: &mut Context<Self>) {
        let repos: BTreeSet<PathBuf> = self.linked_worktrees().map(|(p, _)| self.projects[p].path.clone()).collect();
        if !repos.is_empty() {
            self.refresh_projects(repos.into_iter().collect(), cx);
        }
        self.agents_page.worktrees = true;
        self.go_to(View::Agents, cx);
    }

    /// Whether the cleanup can take this worktree: finished, nothing at work inside, and not on
    /// its way out already. An idle or stalled session inside ends with it.
    fn cleanable(&self, project: usize, wt: &Worktree) -> bool {
        self.finished_verdict(project, wt).is_some_and(|v| v.cleanable)
            && self.busy_agent_in(&wt.path).is_none()
            && !matches!(self.removals.get(&wt.path), Some(Removal::Running))
    }

    /// Whether the cleanup takes this worktree as things are ticked: one it suggests unless you
    /// unticked it, one it doesn't suggest only if you ticked it.
    fn ticked(&self, project: usize, wt: &Worktree) -> bool {
        let suggested = self.finished_verdict(project, wt).is_some_and(|v| v.suggested);
        self.cleanable(project, wt) && if suggested { !self.cleanup.kept.contains(&wt.path) } else { self.cleanup.picked.contains(&wt.path) }
    }

    /// Ticks a worktree in or out of the cleanup.
    fn toggle_tick(&mut self, path: &Path, cx: &mut Context<Self>) {
        // By path: a rescan may have renumbered the projects since the row rendered.
        let Some((project, wt)) = self.linked_worktrees().find(|(_, w)| w.path == path) else { return };
        let suggested = self.finished_verdict(project, wt).is_some_and(|v| v.suggested);
        let set = if suggested { &mut self.cleanup.kept } else { &mut self.cleanup.picked };
        if !set.remove(path) {
            set.insert(path.to_path_buf());
        }
        cx.notify();
    }

    /// Why a worktree the cleanup could take stays out of it, for its row (`None`: it goes, or
    /// it isn't finished at all).
    fn kept_because(&self, project: usize, wt: &Worktree) -> Option<String> {
        let verdict = self.finished_verdict(project, wt).filter(|v| v.cleanable)?;
        if let Some(agent) = self.busy_agent_in(&wt.path) {
            return Some(format!("Kept: {} {} inside", agent.tool.name(), agent_doing(agent)));
        }
        if self.ticked(project, wt) || matches!(self.removals.get(&wt.path), Some(Removal::Running)) {
            return None;
        }
        Some(if verdict.suggested {
            "Kept: you unticked it · not suggested again until Ultira restarts".to_string()
        } else {
            "Kept: unpushed commits · tick it to clean up the folder anyway; the branch and its commits stay".to_string()
        })
    }

    /// The sessions still open inside a worktree (also dismissed ones).
    pub(crate) fn sessions_inside(&self, path: &Path) -> Vec<&Agent> {
        self.agents.iter().filter(|a| a.state != State::Done && a.cwd.starts_with(path)).collect()
    }

    /// Linked worktrees, minus those removed a moment ago whose project wasn't read again yet.
    fn listed_worktrees(&self) -> impl Iterator<Item = (usize, &Worktree)> {
        self.linked_worktrees().filter(|(_, w)| w.missing || w.path.exists())
    }

    /// Sessions still running whose folder is gone, as of the last refresh.
    pub(crate) fn orphans(&self) -> Vec<&Agent> {
        self.agent_tracking.orphans.iter().filter(|a| a.pid.is_some_and(ultira_agents::alive)).collect()
    }

    /// A session whose process turned out to be over (it exited, or its number runs another
    /// program now): off the lists right away, with nothing to end.
    pub(crate) fn forget_session(&mut self, id: &str) {
        self.agent_tracking.orphans.retain(|a| a.session_id != id);
        if let Some(agent) = self.agents.iter_mut().find(|a| a.session_id == id) {
            agent.state = State::Done;
            agent.status = "ended".into();
            agent.pid = None;
        }
    }

    /// After Ultira ended session `id`, or tried to: one it ended doesn't announce that it
    /// ended, as your own merge doesn't; one over already is forgotten.
    pub(crate) fn note_ending(&mut self, id: &str, result: &Result<(), NotEnded>) {
        match result {
            Ok(()) => {
                self.agent_tracking.ended_here.insert(id.to_string());
            }
            Err(e) if e.over => self.forget_session(id),
            Err(_) => {}
        }
    }

    /// Notes how ending sessions went, and forgets those that were over already.
    fn take_endings(&mut self, endings: Vec<Ending>, tally: &mut Tally) {
        for (title, id, result) in endings {
            self.note_ending(&id, &result);
            match result {
                Ok(()) => tally.ended += 1,
                Err(e) if e.over => tally.over.push(format!("“{title}” had ended already ({})", e.why)),
                Err(e) => tally.failed.push(format!("“{title}” not ended: {}", e.why)),
            }
        }
    }

    /// One project's worktrees the cleanup takes: finished, nobody at work inside, ticked (see
    /// [`Self::ticked`]). What "finished" counts everywhere: the Projects page, Agents ›
    /// Worktrees, its Clean up button and Home's hint.
    pub(crate) fn finished_worktrees(&self, project: usize) -> Vec<&Worktree> {
        let linked = self.projects[project].status.iter().flat_map(|s| s.worktrees.iter().filter(|w| !w.is_main && (w.missing || w.path.exists())));
        linked.filter(|w| self.ticked(project, w)).collect()
    }

    /// What the cleanup takes: the ticked finished worktrees and sessions without a folder, but
    /// not one still at work or waiting for you.
    pub(crate) fn cleanup_plan(&self) -> (Vec<(usize, &Worktree)>, Vec<&Agent>) {
        let worktrees = (0..self.projects.len()).flat_map(|p| self.finished_worktrees(p).into_iter().map(move |w| (p, w))).collect();
        let orphans = self.orphans().into_iter().filter(|a| !busy(a) && !self.cleanup.spared.contains(&a.session_id)).collect();
        (worktrees, orphans)
    }

    /// Asks before the cleanup, naming every worktree, branch and session it takes.
    fn ask_cleanup(&mut self, cx: &mut Context<Self>) {
        let (worktrees, orphans) = self.cleanup_plan();
        if worktrees.is_empty() && orphans.is_empty() {
            return;
        }
        let jobs: Vec<Job> = worktrees
            .iter()
            .map(|&(p, wt)| Job {
                repo: self.projects[p].path.clone(),
                path: wt.path.clone(),
                name: format!("{} · {}", self.projects[p].name, worktree_name(wt)),
                delete_branch: self.branch_done(p, wt),
                agents: self.sessions_inside(&wt.path).into_iter().cloned().collect(),
            })
            .collect();
        let mut items: Vec<String> = worktrees
            .iter()
            .zip(&jobs)
            .map(|(&(p, wt), job)| {
                let why = self.finished_verdict(p, wt).map(|v| format!(" ({})", v.label)).unwrap_or_default();
                let ends = job.agents.iter().map(|a| format!(" · ends “{}”, {}", a.title(), a.state.label().to_lowercase()));
                format!("{}{why}{}{}", job.name, self.branch_fate(p, wt), ends.collect::<String>())
            })
            .collect();
        items.extend(orphans.iter().map(|a| format!("“{}” · its folder is gone · ends the session", a.title())));
        let projects: BTreeSet<&str> = worktrees.iter().map(|&(p, _)| self.projects[p].name.as_str()).collect();
        let sessions = jobs.iter().map(|j| j.agents.len()).sum::<usize>() + orphans.len();
        // One you ticked although it was kept (unpushed commits) isn't finished: don't call it so.
        let all_finished = worktrees.iter().all(|&(p, wt)| self.finished_verdict(p, wt).is_some_and(|v| v.suggested));
        let (title, button) = cleanup_words(jobs.len(), all_finished, sessions);
        let subtitle = if projects.is_empty() { "Their folders are gone; the processes still run".to_string() } else { format!("In {}", projects.into_iter().collect::<Vec<_>>().join(", ")) };
        let orphans: Vec<Agent> = orphans.into_iter().cloned().collect();
        let mut confirm = Confirm::new("worktree-cleanup".into(), IconName::BrushCleaning, GREEN, title, subtitle, button)
            .items(items)
            .note("Git refuses to remove a worktree with uncommitted changes or ignored files you'd lose (.env and the like), and a branch goes only once it's fully merged. Each worktree is checked again just before it goes.")
            .run(move |this, cx| this.run_cleanup(jobs.into(), orphans, Tally::default(), cx));
        if sessions > 0 {
            confirm = confirm.warning(format!("{} Claude's process stops; the transcript stays.", if sessions == 1 { "The session ends:" } else { "The sessions end:" }));
        }
        self.ask(confirm, cx);
    }

    /// " · the branch goes too", " · the branch stays: not pushed", …: what becomes of a
    /// finished worktree's branch, in a confirm item.
    fn branch_fate(&self, project: usize, wt: &Worktree) -> &'static str {
        let unpushed = |b: &str| self.projects[project].status.as_ref().is_some_and(|s| s.has_unpushed(b));
        match wt.branch.as_deref() {
            None => "",
            Some(b) if self.branch_finished(project, b) => " · the branch goes too",
            Some(_) if self.branch_done(project, wt) => " · the branch goes too if git sees it merged",
            Some(b) if unpushed(b) => " · the branch stays: it has commits that aren't pushed",
            Some(_) => " · the branch stays",
        }
    }

    /// Removes the worktrees one after the other, each checked again first, then ends the
    /// sessions without a folder.
    fn run_cleanup(&mut self, mut jobs: VecDeque<Job>, orphans: Vec<Agent>, mut tally: Tally, cx: &mut Context<Self>) {
        let Some(job) = jobs.pop_front() else {
            self.end_sessions(orphans, tally, cx);
            return;
        };
        // Back at work since you confirmed: it keeps its worktree.
        if let Some(agent) = self.busy_agent_in(&job.path) {
            tally.failed.push(format!("{}: {}", job.name, busy_refusal(agent)));
            self.run_cleanup(jobs, orphans, tally, cx);
            return;
        }
        self.removals.insert(job.path.clone(), Removal::Running);
        let sources = self.agent_sources.clone();
        self.background(
            cx,
            move || {
                let removed = ultira_git::remove_worktree(&job.repo, &job.path, job.delete_branch).map_err(|e| format!("{e:#}"));
                // Only once its folder is gone: a worktree that stays keeps its session.
                let ended: Vec<Ending> = if removed.is_ok() { job.agents.iter().map(|a| (a.title(), a.session_id.clone(), crate::sandbox::end_agent(&sources, a))).collect() } else { Vec::new() };
                (job, removed, ended)
            },
            move |this, (job, removed, ended), cx| {
                match removed {
                    Ok(branch_deleted) => {
                        this.removals.remove(&job.path);
                        tally.removed += 1;
                        tally.branches += usize::from(branch_deleted);
                    }
                    Err(err) => {
                        this.removals.insert(job.path.clone(), Removal::Failed(format!("Not removed: {err}")));
                        tally.failed.push(format!("{}: {err}", job.name));
                    }
                }
                this.take_endings(ended, &mut tally);
                this.refresh_projects(vec![job.repo], cx);
                this.run_cleanup(jobs, orphans, tally, cx);
            },
        );
    }

    /// Ends sessions after you confirmed it, then says what the whole cleanup did.
    fn end_sessions(&mut self, agents: Vec<Agent>, tally: Tally, cx: &mut Context<Self>) {
        let sources = self.agent_sources.clone();
        self.background(
            cx,
            move || agents.iter().map(|a| (a.title(), a.session_id.clone(), crate::sandbox::end_agent(&sources, a))).collect::<Vec<Ending>>(),
            move |this, results, cx| {
                let mut tally = tally;
                this.take_endings(results, &mut tally);
                let mut done = Vec::new();
                if tally.removed > 0 {
                    done.push(format!("removed {}", ui::count(tally.removed, "worktree")));
                }
                if tally.branches > 0 {
                    done.push(if tally.branches == 1 { "deleted 1 merged branch".to_string() } else { format!("deleted {} merged branches", tally.branches) });
                }
                if tally.ended > 0 {
                    done.push(format!("ended {}", ui::count(tally.ended, "Claude session")));
                }
                let done = sentence(&done);
                let (kind, text) = match (done.is_empty(), tally.failed.is_empty()) {
                    (_, true) => (ToastKind::Done, done),
                    (true, false) => (ToastKind::Failed, format!("Nothing cleaned up. {}", tally.failed.join("; "))),
                    (false, false) => (ToastKind::Failed, format!("{done}. Left: {}", tally.failed.join("; "))),
                };
                let text = [text, tally.over.join("; ")].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(". ");
                this.toast(kind, text, None);
                this.refresh_agents(cx);
            },
        );
    }

    /// Asks before ending one session whose folder is gone.
    pub(crate) fn ask_end_session(&mut self, agent: &Agent, cx: &mut Context<Self>) {
        let target = agent.clone();
        let confirm = Confirm::new(format!("end {}", agent.session_id), IconName::CircleStop, AMBER, format!("End “{}”?", agent.title()), format!("Its folder {} is gone", crate::projects::short_home(&agent.cwd)), "End session")
            .note(format!("{}'s process stops; the transcript stays.", agent.tool.name()))
            .run(move |this, cx| this.end_sessions(vec![target], Tally::default(), cx));
        self.ask(confirm, cx);
    }

    /// Worktrees (on the Agents page): every linked worktree by project, and the sessions left
    /// without a folder, with one cleanup for what's finished.
    pub(crate) fn render_worktrees_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let all: Vec<(usize, &Worktree)> = self.listed_worktrees().collect();
        let orphans = self.orphans();
        let (planned, ending) = self.cleanup_plan();
        let running = self.removals.values().any(|r| matches!(r, Removal::Running));
        let mut projects: Vec<usize> = all.iter().map(|&(p, _)| p).collect::<BTreeSet<_>>().into_iter().collect();
        projects.sort_by_key(|&p| self.projects[p].name.to_lowercase());
        // "To clean up" is what the Clean up button takes: the same worktrees, never more. Not
        // "finished": a kept worktree you tick goes too, and it isn't.
        let kept = all.iter().filter(|&&(p, w)| self.kept_because(p, w).is_some()).count();
        // Those of them you could tick: not one an agent is at work in (it has no checkbox).
        let tickable = all.iter().filter(|&&(p, w)| self.cleanable(p, w) && self.kept_because(p, w).is_some()).count();
        let mut subtitle = vec![format!("{} in {}", ui::count(all.len(), "worktree"), ui::count(projects.len(), "project")), format!("{} to clean up", planned.len())];
        if kept > 0 {
            subtitle.push(format!("{kept} kept"));
        }
        if !orphans.is_empty() {
            subtitle.push(format!("{} without a folder", ui::count(orphans.len(), "session")));
        }
        let n = planned.len() + ending.len();
        let button = if n == 0 && !running {
            let tip = if tickable > 0 {
                "Nothing ticked. Each kept worktree says why on its row; tick one to clean it up anyway."
            } else if kept > 0 {
                "Nothing to clean up yet: an agent is at work in each finished worktree. It can go once the agent stops."
            } else {
                "A worktree counts once its branch is merged or its remote branch deleted, its folder was deleted, or it was untouched for 30 days with every commit pushed. Never with uncommitted files or an agent at work."
            };
            ui::outline_button("worktrees-clean-up", Some(IconName::BrushCleaning), "Nothing to clean up").opacity(0.5).cursor_default().tooltip_text(tip)
        } else {
            ui::accent_button("worktrees-clean-up", Some(IconName::BrushCleaning), if running { "Cleaning up…".to_string() } else { format!("Clean up {n}") })
                .when(running, |el| el.opacity(0.5).cursor_default())
                .tooltip_text("Asks first, listing every worktree, branch and session it takes")
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !running {
                        this.ask_cleanup(cx);
                    }
                }))
        };
        let header = crate::shell::page_header("Worktrees", subtitle.join(" · ")).child(button);
        let mut row = 0;
        let mut cards: Vec<AnyElement> = projects
            .into_iter()
            .map(|p| {
                let rows: Vec<AnyElement> = all
                    .iter()
                    .filter(|&&(q, _)| q == p)
                    .map(|&(_, wt)| {
                        row += 1;
                        self.render_worktree_row(row, p, wt, cx)
                    })
                    .collect();
                let project = &self.projects[p];
                ui::card()
                    .flex_shrink_0()
                    .child(
                        h_flex()
                            .px_5()
                            .pt_4()
                            .pb_3()
                            .gap_3()
                            .child(crate::projects::project_tile(project, 28.))
                            .child(div().text_size(px(16.)).font_semibold().child(project.name.clone()))
                            .child(ui::truncated(crate::projects::short_home(&project.path)).flex_1().text_size(px(14.)).text_color(c(TEXT_MUTED))),
                    )
                    .children(rows)
                    .into_any_element()
            })
            .collect();
        if !orphans.is_empty() {
            cards.push(
                ui::card()
                    .flex_shrink_0()
                    .child(ui::card_header("Sessions without a folder", "Their worktree was removed while they were open; the processes still run"))
                    .children(orphans.iter().map(|a| self.render_orphan_row(a, cx)))
                    .into_any_element(),
            );
        }
        if cards.is_empty() {
            cards.push(ui::card().child(ui::empty(IconName::GitFork, "No worktrees", "Only main checkouts: worktrees that agents and reviews add show up here.")).into_any_element());
        }
        v_flex().size_full().child(header).child(crate::shell::page_body("worktrees-page").children(cards)).into_any_element()
    }

    /// A worktree: its branch and folder, how old, who's inside, how it stands and what the
    /// cleanup would do with it; tick it in or out, open it, or remove just this one.
    fn render_worktree_row(&self, n: usize, project: usize, wt: &Worktree, cx: &mut Context<Self>) -> AnyElement {
        let p = &self.projects[project];
        let status = p.status.as_ref();
        let cleanable = self.cleanable(project, wt);
        let ticked = self.ticked(project, wt);
        let suggested = self.finished_verdict(project, wt).is_some_and(|v| v.suggested);
        let inside = self.sessions_inside(&wt.path);
        let pills = crate::cleanup::worktree_pills(self.finished_verdict(project, wt).as_ref(), self.worktree_unpushed(project, wt));
        let mut about: Vec<String> = wt.branch.as_deref().and_then(|b| status?.branch_info.get(b)).and_then(crate::cleanup::branch_age).into_iter().collect();
        about.extend(inside.iter().map(|a| format!("{} {} inside: “{}”", a.tool.name(), agent_doing(a), a.title())));
        // What the cleanup does with it, or why it stays out.
        let fate = self.kept_because(project, wt).or_else(|| {
            ticked.then(|| {
                let ends = if inside.is_empty() { "" } else { " · the session inside ends with it" };
                format!("{}{ends}", self.leftovers(project, wt))
            })
        });
        let tick = {
            let path = wt.path.clone();
            let tip = match (ticked, suggested) {
                (true, _) => "Goes with the cleanup; untick to keep it",
                (false, true) => "Kept: left out of the cleanup and not suggested until Ultira restarts",
                (false, false) => "Not ticked by default: its branch has commits that aren't pushed. Tick to remove the folder anyway; the branch and its commits stay.",
            };
            div()
                .id(SharedString::from(format!("wtv-tick-{n}")))
                .flex_shrink_0()
                .size(px(18.))
                .when(cleanable, |el| el.cursor_pointer().child(ui::checkbox(ticked)).tooltip_text(tip).on_click(cx.listener(move |this, _, _, cx| this.toggle_tick(&path, cx))))
        };
        let ide = p.preferred.as_ref().map(|i| i.0.clone()).unwrap_or_default();
        let (open_path, remove_path) = (wt.path.clone(), wt.path.clone());
        let remove_tip = match inside.first() {
            Some(a) if self.busy_agent_in(&wt.path).is_some() => format!("{} {} in this worktree", a.tool.name(), agent_doing(a)),
            Some(a) => format!("Remove this worktree; {}'s session inside ends with it", a.tool.name()),
            None => "Remove this worktree (git refuses if it has changes)".to_string(),
        };
        ui::table_row(SharedString::from(format!("wtv-row-{n}")), false)
            .min_h(px(64.))
            .py_2()
            .cursor_default()
            .child(tick)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(ui::truncated(worktree_name(wt)).text_size(px(15.)).font_medium())
                    .child(ui::truncated(crate::projects::short_home(&wt.path)).text_size(px(13.)).text_color(c(TEXT_FAINT)))
                    .when(!about.is_empty(), |el| el.child(ui::truncated(about.join(" · ")).text_size(px(13.)).text_color(c(TEXT_MUTED))))
                    .when_some(fate, |el, fate| el.child(ui::truncated(fate).text_size(px(13.)).text_color(c(TEXT_FAINT))))
                    .children(self.removal_notes(wt)),
            )
            .map(|el| match self.removal_controls("wtv", n, project, wt, cx) {
                Some(controls) => el.child(controls),
                None => el
                    .children(pills.into_iter().map(|(label, hex)| ui::pill(label, hex)))
                    .child(if wt.missing {
                        ui::ghost_icon(SharedString::from(format!("wtv-open-{n}")), IconName::FolderOpen).opacity(0.35).cursor_default().tooltip_text("Its folder was deleted; nothing to open")
                    } else {
                        ui::ghost_icon(SharedString::from(format!("wtv-open-{n}")), IconName::FolderOpen)
                            .tooltip_text(if ide.is_empty() { "Open worktree".to_string() } else { format!("Open this worktree in {}", ultira_ide::product_name(&ide)) })
                            .on_click(cx.listener(move |this, _, _, cx| this.open_in(&ide, open_path.clone(), cx)))
                    })
                    .child(
                        ui::ghost_icon(SharedString::from(format!("wtv-remove-{n}")), IconName::Trash)
                            .when(ticked, |el| el.text_color(c(GREEN)))
                            .tooltip_text(remove_tip)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                // A rescan may have renumbered the projects since this rendered.
                                if let Some(i) = this.projects.iter().position(|p| p.status.iter().flat_map(|s| &s.worktrees).any(|w| w.path == remove_path)) {
                                    this.remove_worktree(i, remove_path.clone(), cx);
                                }
                            })),
                    ),
            })
            .into_any_element()
    }

    /// A session whose folder is gone: what it was and how it stands, tick it in or out (not
    /// while it works or waits for you), or end it now.
    fn render_orphan_row(&self, agent: &Agent, cx: &mut Context<Self>) -> AnyElement {
        let id = agent.session_id.clone();
        let spared = self.cleanup.spared.contains(&id);
        let target = agent.clone();
        let tokens = (agent.usage.is_some() || agent.counting).then(|| crate::insight::tokens_short(agent));
        let about = [Some(agent.tool.name().to_string()), crate::insight::run_time(agent).map(|d| format!("open {}", crate::insight::duration(d))), tokens];
        ui::table_row(SharedString::from(format!("wtv-orphan-{id}")), false)
            .min_h(px(64.))
            .py_2()
            .cursor_default()
            .child(div().id(SharedString::from(format!("wtv-orphan-tick-{id}"))).flex_shrink_0().size(px(18.)).when(!busy(agent), |el| {
                el.cursor_pointer()
                    .child(ui::checkbox(!spared))
                    .tooltip_text(if spared { "Left running: left out of the cleanup and not suggested until Ultira restarts" } else { "Ends with the cleanup; untick to leave it running" })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.cleanup.spared.remove(&id) {
                            this.cleanup.spared.insert(id.clone());
                        }
                        cx.notify();
                    }))
            }))
            .child(ui::icon_tile(IconName::Bot, TEXT_FAINT, 32.))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(ui::truncated(agent.title()).text_size(px(15.)).font_medium())
                    .child(ui::truncated(format!("{} · folder gone", crate::projects::short_home(&agent.cwd))).text_size(px(13.)).text_color(c(TEXT_FAINT)))
                    .child(ui::truncated(about.into_iter().flatten().collect::<Vec<_>>().join(" · ")).text_size(px(13.)).text_color(c(TEXT_MUTED))),
            )
            .child(ui::dot_pill(agent.state.label(), crate::agents::state_hex(agent.state)))
            .child(
                ui::outline_button(SharedString::from(format!("wtv-end-{}", agent.session_id)), Some(IconName::CircleStop), "End session")
                    .h(px(28.))
                    .text_size(px(13.))
                    .tooltip_text("Asks first; its transcript stays")
                    .on_click(cx.listener(move |this, _, _, cx| this.ask_end_session(&target, cx))),
            )
            .into_any_element()
    }

    /// The Agents page's way to the Worktrees view, with a dot while there's something to clean up.
    pub(crate) fn render_worktrees_nav(&self, cx: &mut Context<Self>) -> AnyElement {
        let (planned, ending) = self.cleanup_plan();
        ui::nav_item("agent-filter-worktrees", IconName::GitFork, "Worktrees", Some(self.listed_worktrees().count()), self.agents_page.worktrees)
            .when(!planned.is_empty() || !ending.is_empty(), |el| el.child(ui::dot(GREEN, 7.)))
            .on_click(cx.listener(|this, _, _, cx| this.show_worktrees(cx)))
            .into_any_element()
    }

    /// "3 finished worktrees can be cleaned up" on Home and the Agents page → the Worktrees view.
    pub(crate) fn cleanup_hint(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (planned, orphans) = self.cleanup_plan();
        if planned.is_empty() && orphans.is_empty() {
            return None;
        }
        let projects: BTreeSet<usize> = planned.iter().map(|(p, _)| *p).collect();
        let inside: usize = planned.iter().map(|(_, w)| self.sessions_inside(&w.path).len()).sum();
        let held = self.listed_worktrees().filter(|(p, w)| self.finished_verdict(*p, w).is_some_and(|v| v.cleanable) && self.busy_agent_in(&w.path).is_some()).count();
        let headline = match planned.len() {
            0 => format!("{} without a folder still running", ui::count(orphans.len(), "Claude session")),
            n => format!("{} in {} can be cleaned up", ui::count(n, "finished worktree"), ui::count(projects.len(), "project")),
        };
        let mut more = Vec::new();
        if inside > 0 {
            more.push(if inside == 1 { "1 idle session inside ends too".to_string() } else { format!("{inside} idle sessions inside end too") });
        }
        if !planned.is_empty() && !orphans.is_empty() {
            more.push(format!("{} without a folder", ui::count(orphans.len(), "session")));
        }
        if held > 0 {
            more.push(format!("{held} more left alone: an agent is at work inside"));
        }
        Some(
            h_flex()
                .id("cleanup-hint")
                .mx_5()
                .mb_4()
                .px_3()
                .py_2()
                .gap_2()
                .rounded(px(8.))
                .cursor_pointer()
                .bg(c(theme::SURFACE))
                .hover(|el| el.bg(c(theme::HOVER)))
                .tooltip_text("Merged, remote branch deleted, folder deleted, or untouched for 30 days with every commit pushed — and nothing uncommitted. Click to see every worktree and clean up.")
                .on_click(cx.listener(|this, _, _, cx| this.show_worktrees(cx)))
                .child(gpui_kit::component::Icon::new(IconName::Trash).size(px(14.)).text_color(c(GREEN)))
                .child(
                    v_flex()
                        .flex_1()
                        .text_size(px(13.))
                        .child(headline)
                        .when(!more.is_empty(), |el| el.child(div().text_color(c(TEXT_FAINT)).child(more.join(" · ")))),
                )
                .into_any_element(),
        )
    }
}

/// "removed 3 worktrees, deleted 1 merged branch and ended 2 Claude sessions", capitalised.
fn sentence(parts: &[String]) -> String {
    let text = match parts {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    };
    let mut chars = text.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

/// The cleanup confirm's title and button: "Remove 2 finished worktrees?", "End 1 Claude
/// session?". A worktree you ticked although it was kept isn't finished, so a cleanup with one
/// says only "worktree".
fn cleanup_words(worktrees: usize, all_finished: bool, sessions: usize) -> (String, String) {
    let what = if all_finished { "finished worktree" } else { "worktree" };
    match (worktrees, sessions) {
        (w, 0) => (format!("Remove {}?", ui::count(w, what)), format!("Remove {}", ui::count(w, "worktree"))),
        (0, s) => (format!("End {}?", ui::count(s, "Claude session")), format!("End {}", ui::count(s, "session"))),
        (w, s) => (format!("Remove {} and end {}?", ui::count(w, what), ui::count(s, "session")), format!("Remove {}, end {}", ui::count(w, "worktree"), ui::count(s, "session"))),
    }
}

#[cfg(test)]
mod tests {
    use super::{cleanup_words, sentence};

    #[test]
    fn the_cleanup_confirm_calls_only_finished_worktrees_finished() {
        assert_eq!(cleanup_words(2, true, 0), ("Remove 2 finished worktrees?".to_string(), "Remove 2 worktrees".to_string()));
        assert_eq!(cleanup_words(1, false, 0), ("Remove 1 worktree?".to_string(), "Remove 1 worktree".to_string()));
        assert_eq!(cleanup_words(2, false, 1).0, "Remove 2 worktrees and end 1 session?");
        assert_eq!(cleanup_words(0, true, 2).0, "End 2 Claude sessions?");
    }

    #[test]
    fn what_the_cleanup_did_reads_as_a_sentence() {
        let parts = |p: &[&str]| p.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(sentence(&parts(&["removed 2 worktrees"])), "Removed 2 worktrees");
        assert_eq!(sentence(&parts(&["removed 2 worktrees", "deleted 1 merged branch", "ended 1 Claude session"])), "Removed 2 worktrees, deleted 1 merged branch and ended 1 Claude session");
        assert_eq!(sentence(&[]), "");
    }
}
