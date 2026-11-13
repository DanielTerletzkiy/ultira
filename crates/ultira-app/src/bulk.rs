//! Git across the listed projects at once: Fetch all, Pull all (fast-forward only, leaving alone
//! whatever a pull could disturb, and saying why) and deleting the merged branches everywhere
//! after one confirm that names each. A run shows its progress, can be cancelled, and ends with
//! what happened in every repository.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Icon, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use crate::theme::px;
use ultira_git::{DeletedBranch, Kept, PullBlocker, PullPlan};
use ultira_ide::Catalog;

use crate::hub::Hub;
use crate::modal::ModalElement;
use crate::scan;
use crate::theme::{self, AMBER, BORDER, CARD, GREEN, RED, SIDEBAR, SURFACE, TEXT, TEXT_FAINT, TEXT_MUTED, VIOLET, c};
use crate::toast::{ToastAction, ToastKind};
use crate::ui::{self, TooltipText};

/// Repositories worked on at once: a fetch mostly waits on the network.
const PARALLEL: usize = 4;
/// How often a running job's progress is taken in.
const TICK: Duration = Duration::from_millis(150);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Fetch,
    Pull,
    Cleanup,
}

impl Kind {
    fn title(self) -> &'static str {
        match self {
            Kind::Fetch => "Fetch",
            Kind::Pull => "Pull",
            Kind::Cleanup => "Clean up",
        }
    }

    fn doing(self) -> &'static str {
        match self {
            Kind::Fetch => "Fetching",
            Kind::Pull => "Pulling",
            Kind::Cleanup => "Deleting merged branches in",
        }
    }
}

/// What a job did in one repository.
enum Outcome {
    /// Nothing new upstream, nothing to pull.
    UpToDate,
    /// What changed, in words ("pulled 2 commits into main").
    Done(String),
    /// Left as it was, and why.
    Skipped(String),
    Failed(String),
    /// Cancelled: before its turn came, or while it fetched.
    NotRun,
}

/// One repository of a job, as it was when the job started.
struct Repo {
    path: PathBuf,
    name: String,
    /// It has an `origin` to fetch from.
    origin: bool,
    /// Pull: an agent works in the main checkout, so its files stay as they are.
    busy: bool,
    /// Cleanup: the branches to delete.
    branches: Vec<String>,
}

/// What a worker hands back for one repository.
struct Report {
    outcome: Outcome,
    deleted: Vec<DeletedBranch>,
    /// The repository read again afterwards.
    project: scan::Project,
}

/// Where the workers of a running job are, shared with the UI thread.
#[derive(Default)]
struct Progress {
    next: AtomicUsize,
    started: Mutex<Vec<usize>>,
    reports: Mutex<Vec<(usize, Report)>>,
    workers: AtomicUsize,
}

/// Fetch all, Pull all or a cleanup, running or done.
pub(crate) struct Job {
    id: u64,
    kind: Kind,
    /// The repositories in list order (name, path), with what happened in each once it's done.
    repos: Vec<(String, PathBuf, Option<Outcome>)>,
    /// Being worked on right now.
    running: Vec<usize>,
    stop: Arc<AtomicBool>,
    finished: bool,
    /// The footer line while it runs.
    footer: Option<String>,
}

impl Job {
    fn count(&self, kind: fn(&Outcome) -> bool) -> usize {
        self.repos.iter().filter(|r| r.2.as_ref().is_some_and(kind)).count()
    }

    fn done(&self) -> usize {
        self.count(|_| true)
    }

    /// "1 pulled · 4 up to date · 2 left alone".
    fn summary(&self) -> String {
        let changed = match self.kind {
            Kind::Fetch => "behind",
            Kind::Pull => "pulled",
            Kind::Cleanup => "cleaned up",
        };
        [
            (self.count(|o| matches!(o, Outcome::Done(_))), changed),
            (self.count(|o| matches!(o, Outcome::UpToDate)), "up to date"),
            (self.count(|o| matches!(o, Outcome::Skipped(_))), "left alone"),
            (self.count(|o| matches!(o, Outcome::Failed(_))), "failed"),
            (self.count(|o| matches!(o, Outcome::NotRun)), "cancelled"),
        ]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, what)| format!("{n} {what}"))
        .collect::<Vec<_>>()
        .join(" · ")
    }
}

/// The cleanup's confirm: each listed project's merged branches, ticked to go, and the ones left
/// alone with why.
pub(crate) struct Ask {
    repos: Vec<AskRepo>,
    /// Finished worktrees, all projects': the Worktrees view cleans them up.
    worktrees: usize,
    pub(crate) focus: FocusHandle,
}

struct AskRepo {
    path: PathBuf,
    name: String,
    /// What they are merged into ("main").
    default: String,
    /// Each branch, ticked to go, with how old it is ("last commit 3d ago").
    branches: Vec<(String, bool, String)>,
    left_alone: Vec<(String, String)>,
}

impl Ask {
    fn ticked(&self) -> usize {
        self.repos.iter().flat_map(|r| &r.branches).filter(|b| b.1).count()
    }
}

#[derive(Default)]
pub(crate) struct Bulk {
    pub(crate) job: Option<Job>,
    pub(crate) ask: Option<Ask>,
    /// What cleanups deleted, by job and repository, until Undo brings it back. Apart from the
    /// job: its toast still offers Undo once its panel is closed or the next run took its place.
    deleted: Vec<(u64, PathBuf, Vec<DeletedBranch>)>,
    last_id: u64,
}

impl Hub {
    /// The merged branches Clean up deletes in a project, and a project page's "Delete merged
    /// branches" too ([`ultira_git::RepoStatus::merged_branches`]); the pinned ticket's stay, that
    /// work is still going on.
    pub(crate) fn cleanup_branches(&self, index: usize) -> Vec<String> {
        let Some(status) = self.projects[index].status.as_ref() else { return Vec::new() };
        let pinned = |b: &str| self.context.as_ref().is_some_and(|t| ultira_git::branch_mentions(b, &t.key));
        status.merged_branches().into_iter().filter(|(b, kept)| kept.is_none() && !pinned(b)).map(|(b, _)| b).collect()
    }

    /// Fetch all, Pull all or a cleanup is going: another waits until it's over.
    pub(crate) fn bulk_running(&self) -> bool {
        self.bulk.job.as_ref().is_some_and(|j| !j.finished)
    }

    /// Merged branches to delete or finished worktrees to remove.
    pub(crate) fn needs_cleanup(&self, index: usize) -> bool {
        !self.cleanup_branches(index).is_empty() || !self.finished_worktrees(index).is_empty()
    }

    /// Branches git counts as merged that Clean up leaves alone, with why: so the confirm never
    /// leaves you wondering where a branch went (or why it didn't).
    fn left_alone(&self, index: usize) -> Vec<(String, String)> {
        let Some(status) = self.projects[index].status.as_ref() else { return Vec::new() };
        let key = self.context.as_ref().map(|t| t.key.as_str());
        status
            .merged_branches()
            .into_iter()
            .filter_map(|(b, kept)| {
                let why = match (kept, key.filter(|key| ultira_git::branch_mentions(&b, key))) {
                    (Some(Kept::CheckedOut), _) => "checked out".to_string(),
                    (Some(Kept::InWorktree { missing: true }), _) => "its worktree's folder was deleted: remove that worktree first".into(),
                    (Some(Kept::InWorktree { missing: false }), _) => "checked out in a worktree".into(),
                    (_, Some(key)) => format!("you're working on {key}"),
                    (Some(Kept::Behind), None) => "origin's copy has commits it lacks".into(),
                    (Some(Kept::Empty), None) => "no commits of its own yet".into(),
                    (None, None) => return None,
                };
                Some((b, why))
            })
            .collect()
    }

    fn job_repo(&self, index: usize, branches: Vec<String>) -> Repo {
        let p = &self.projects[index];
        let origin = p.status.as_ref().is_some_and(|s| s.remote_url.is_some());
        Repo { path: p.path.clone(), name: p.name.clone(), origin, busy: self.main_checkout_busy(index), branches }
    }

    /// Fetches origin in `projects`; nothing in a checkout changes.
    pub(crate) fn fetch_all(&mut self, projects: &[usize], cx: &mut Context<Self>) {
        let repos = projects.iter().map(|&i| self.job_repo(i, Vec::new())).collect();
        self.run_job(Kind::Fetch, repos, cx);
    }

    /// Fetches `projects`, then fast-forwards each checked-out branch wherever nothing is in the
    /// way ([`ultira_git::pull_plan`]); the others stay as they are, with why.
    pub(crate) fn pull_all(&mut self, projects: &[usize], cx: &mut Context<Self>) {
        let repos = projects.iter().map(|&i| self.job_repo(i, Vec::new())).collect();
        self.run_job(Kind::Pull, repos, cx);
    }

    /// Runs `kind` over `repos`, a few at a time; the UI takes in what they report as it comes.
    fn run_job(&mut self, kind: Kind, repos: Vec<Repo>, cx: &mut Context<Self>) {
        if repos.is_empty() || self.bulk.job.as_ref().is_some_and(|j| !j.finished) {
            return;
        }
        self.bulk.last_id += 1;
        let stop = Arc::new(AtomicBool::new(false));
        self.bulk.job = Some(Job {
            id: self.bulk.last_id,
            kind,
            repos: repos.iter().map(|r| (r.name.clone(), r.path.clone(), None)).collect(),
            running: Vec::new(),
            stop: stop.clone(),
            finished: false,
            footer: None,
        });
        let progress = Arc::new(Progress::default());
        let repos = Arc::new(repos);
        let workers = PARALLEL.min(repos.len());
        progress.workers.store(workers, Ordering::SeqCst);
        for _ in 0..workers {
            let (progress, repos, stop, catalog) = (progress.clone(), repos.clone(), stop.clone(), self.catalog.clone());
            cx.background_executor()
                .spawn(async move {
                    while !stop.load(Ordering::Relaxed) {
                        let i = progress.next.fetch_add(1, Ordering::SeqCst);
                        let Some(repo) = repos.get(i) else { break };
                        progress.started.lock().unwrap_or_else(PoisonError::into_inner).push(i);
                        let report = work(kind, repo, &stop, &catalog);
                        progress.reports.lock().unwrap_or_else(PoisonError::into_inner).push((i, report));
                    }
                    progress.workers.fetch_sub(1, Ordering::SeqCst);
                })
                .detach();
        }
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                // Read before taking the reports: a worker reports before it counts itself out.
                let over = progress.workers.load(Ordering::SeqCst) == 0;
                let started = std::mem::take(&mut *progress.started.lock().unwrap_or_else(PoisonError::into_inner));
                let reports = std::mem::take(&mut *progress.reports.lock().unwrap_or_else(PoisonError::into_inner));
                let alive = this.update(cx, |this, cx| this.take_reports(started, reports, over, cx));
                if over || alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        self.show_job_footer();
        cx.notify();
    }

    fn take_reports(&mut self, started: Vec<usize>, reports: Vec<(usize, Report)>, over: bool, cx: &mut Context<Self>) {
        let Some(job) = self.bulk.job.as_mut() else { return };
        job.running.extend(started);
        let mut fresh = Vec::new();
        for (i, report) in reports {
            job.running.retain(|r| *r != i);
            if !report.deleted.is_empty() {
                self.bulk.deleted.push((job.id, job.repos[i].1.clone(), report.deleted));
            }
            job.repos[i].2 = Some(report.outcome);
            fresh.push(report.project);
        }
        if over {
            job.finished = true;
            job.running.clear();
            for repo in job.repos.iter_mut().filter(|r| r.2.is_none()) {
                repo.2 = Some(Outcome::NotRun);
            }
        }
        let changed = !fresh.is_empty();
        for project in fresh {
            self.put_project(project);
        }
        if changed {
            self.apply_filter(cx);
        }
        self.show_job_footer();
        if over {
            self.announce_job();
        }
        cx.notify();
    }

    /// "Pulling 3 of 7 repositories…" in the footer while the job runs, from any page.
    fn show_job_footer(&mut self) {
        let Some(job) = self.bulk.job.as_mut() else { return };
        let line = (!job.finished).then(|| format!("{} {} of {}…", job.kind.doing(), (job.done() + 1).min(job.repos.len()), repositories(job.repos.len())));
        if line == job.footer {
            return;
        }
        let old = std::mem::replace(&mut job.footer, line.clone());
        if let Some(old) = old {
            self.settle_message(&old);
        }
        if let Some(line) = line {
            self.set_message(line);
        }
    }

    /// The toast once a job is over: what it did in all, Undo for deleted branches.
    fn announce_job(&mut self) {
        let Some(job) = self.bulk.job.as_ref() else { return };
        let failed = job.count(|o| matches!(o, Outcome::Failed(_)));
        let cancelled = job.count(|o| matches!(o, Outcome::NotRun)) > 0;
        let kind = if cancelled { ToastKind::Info } else if failed > 0 { ToastKind::Failed } else { ToastKind::Done };
        let id = job.id;
        let deleted: Vec<usize> = self.bulk.deleted.iter().filter(|d| d.0 == id).map(|d| d.2.len()).collect();
        let text = match job.kind {
            Kind::Cleanup if !deleted.is_empty() && failed == 0 => format!("Deleted {} in {}", branches(deleted.iter().sum()), repositories(deleted.len())),
            kind => format!("{}: {}", kind.title(), job.summary()),
        };
        let undo = (!deleted.is_empty()).then(|| ToastAction::new("Undo", move |this, cx| this.undo_cleanup(id, cx)));
        self.toast(kind, text, undo);
    }

    fn cancel_job(&mut self, cx: &mut Context<Self>) {
        if let Some(job) = self.bulk.job.as_ref() {
            job.stop.store(true, Ordering::Relaxed);
        }
        cx.notify();
    }

    /// Brings back the branches job `id` deleted, tracking what they tracked.
    fn undo_cleanup(&mut self, id: u64, cx: &mut Context<Self>) {
        let deleted: Vec<_> = self.bulk.deleted.extract_if(.., |d| d.0 == id).collect();
        if deleted.is_empty() {
            return;
        }
        let catalog = self.catalog.clone();
        self.background(
            cx,
            move || {
                deleted
                    .into_iter()
                    .map(|(_, repo, branches)| {
                        let results: Vec<(String, Result<(), String>)> = branches.iter().map(|d| (d.name.clone(), ultira_git::restore_branch(&repo, d).map_err(|e| format!("{e:#}")))).collect();
                        (results, scan::project(&catalog, &repo))
                    })
                    .collect::<Vec<_>>()
            },
            move |this, restored, cx| {
                let mut count = 0;
                for (results, project) in restored {
                    for (branch, result) in results {
                        match result {
                            Ok(()) => count += 1,
                            Err(err) => this.toast_about(&project.name, ToastKind::Failed, format!("Couldn't restore {branch}: {err}"), None),
                        }
                    }
                    this.put_project(project);
                }
                if this.bulk.job.as_ref().is_some_and(|j| j.id == id) {
                    this.bulk.job = None;
                }
                if count > 0 {
                    this.toast(ToastKind::Done, format!("Restored {}", branches(count)), None);
                }
                this.apply_filter(cx);
            },
        );
    }

    /// Opens the confirm for deleting the merged branches of `projects`.
    pub(crate) fn ask_branch_cleanup(&mut self, projects: &[usize], cx: &mut Context<Self>) {
        let repos: Vec<AskRepo> = projects
            .iter()
            .filter_map(|&i| {
                let p = &self.projects[i];
                let status = p.status.as_ref()?;
                // Worded as on the Worktrees rows: never the default branch's commit time for one
                // without commits of its own.
                let age = |b: &str| status.branch_info.get(b).and_then(crate::cleanup::branch_age).unwrap_or_default();
                let branches: Vec<(String, bool, String)> = self
                    .cleanup_branches(i)
                    .into_iter()
                    .map(|b| {
                        let age = age(&b);
                        (b, true, age)
                    })
                    .collect();
                let left_alone = self.left_alone(i);
                let default = status.default_branch.clone().unwrap_or_else(|| "the default branch".into());
                (!branches.is_empty() || !left_alone.is_empty()).then(|| AskRepo { path: p.path.clone(), name: p.name.clone(), default, branches, left_alone })
            })
            .collect();
        // What the Worktrees view, which "Review worktrees" opens, will offer: every project's.
        let worktrees = self.cleanup_plan().0.len();
        self.bulk.ask = Some(Ask { repos, worktrees, focus: cx.focus_handle() });
        cx.notify();
    }

    /// Esc, Cancel or a click beside it.
    pub(crate) fn close_cleanup_ask(&mut self, cx: &mut Context<Self>) {
        self.bulk.ask = None;
        cx.notify();
    }

    fn toggle_cleanup_branch(&mut self, repo: usize, branch: usize, cx: &mut Context<Self>) {
        if let Some(b) = self.bulk.ask.as_mut().and_then(|a| a.repos.get_mut(repo)).and_then(|r| r.branches.get_mut(branch)) {
            b.1 = !b.1;
        }
        cx.notify();
    }

    /// Enter or Delete in the confirm: deletes the ticked branches.
    fn confirm_cleanup(&mut self, cx: &mut Context<Self>) {
        let Some(ask) = self.bulk.ask.as_ref().filter(|a| a.ticked() > 0) else { return };
        let repos: Vec<Repo> = ask
            .repos
            .iter()
            .filter_map(|r| {
                let branches: Vec<String> = r.branches.iter().filter(|b| b.1).map(|b| b.0.clone()).collect();
                // By path: a rescan meanwhile may have moved the project.
                let index = self.projects.iter().position(|p| p.path == r.path)?;
                (!branches.is_empty()).then(|| self.job_repo(index, branches))
            })
            .collect();
        self.close_cleanup_ask(cx);
        self.run_job(Kind::Cleanup, repos, cx);
    }

    /// Opens Agents › Worktrees in place of the confirm, where the finished ones go together.
    fn review_worktrees(&mut self, cx: &mut Context<Self>) {
        self.close_cleanup_ask(cx);
        self.show_worktrees(cx);
    }

    /// The Projects table's Fetch all, Pull all and Clean up, for the projects it lists.
    pub(crate) fn render_bulk_actions(&self, cx: &mut Context<Self>) -> Div {
        let listed = self.visible.len();
        let running = self.bulk.job.as_ref().is_some_and(|j| !j.finished);
        let label = |verb: &str| if listed == self.projects.len() { format!("{verb} all") } else { format!("{verb} {listed}") };
        let scope = if listed == self.projects.len() { "every project".to_string() } else { format!("the {} listed", ui::count(listed, "project")) };
        let to_clean: usize = self.visible.iter().map(|&i| self.cleanup_branches(i).len()).sum();
        let worktrees: usize = self.visible.iter().map(|&i| self.finished_worktrees(i).len()).sum();
        let action = |id: &'static str, icon: IconName, text: String, tip: String, enabled: bool| {
            ui::outline_button(id, Some(icon), text)
                .h(px(28.))
                .text_size(px(13.))
                .tooltip_text(tip)
                .when(!enabled, |el| el.opacity(0.45).cursor_default())
        };
        let busy_tip = |tip: String| if running { "Another run is going; wait or cancel it first".to_string() } else { tip };
        let clean_tip = match (to_clean, worktrees) {
            (0, 0) => "Nothing to clean up in the listed projects: no merged branches to delete and no finished worktrees to remove".to_string(),
            (0, w) => format!("No merged branches to delete; {} can go in Agents › Worktrees", ui::count(w, "finished worktree")),
            (b, _) => format!("Deletes {} after one confirm that names each; never the current, pinned or a worktree's branch, nor one without commits of its own", branches(b)),
        };
        let clean_label = match (to_clean, worktrees) {
            (0, 0) => "Nothing to clean up".to_string(),
            (0, _) => "Clean up".to_string(),
            (b, _) => format!("Clean up {}", branches(b)),
        };
        let can = !running && listed > 0;
        let can_clean = !running && to_clean + worktrees > 0;
        h_flex()
            .gap_2()
            .child(
                action("fetch-all", IconName::CloudDownload, label("Fetch"), busy_tip(format!("Fetches origin in {scope}, so behind counts and deleted remote branches are current. Changes no checkout.")), can)
                    .when(can, |el| el.on_click(cx.listener(|this, _, _, cx| this.fetch_all(&this.visible.clone(), cx)))),
            )
            .child(
                action(
                    "pull-all",
                    IconName::ArrowDownToLine,
                    label("Pull"),
                    busy_tip(format!("Fetches {scope}, then fast-forwards each checked-out branch. Uncommitted files, local commits, no upstream or an agent at work: left as it is, and it says why.")),
                    can,
                )
                .when(can, |el| el.on_click(cx.listener(|this, _, _, cx| this.pull_all(&this.visible.clone(), cx)))),
            )
            .child(
                action("clean-up", IconName::BrushCleaning, clean_label, busy_tip(clean_tip), can_clean)
                    .when(can_clean, |el| el.on_click(cx.listener(|this, _, _, cx| this.ask_branch_cleanup(&this.visible.clone(), cx)))),
            )
    }

    /// A running or finished job in the Projects table: progress and Cancel, then what happened
    /// in every repository.
    pub(crate) fn render_job(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let job = self.bulk.job.as_ref()?;
        let total = job.repos.len();
        let cancelling = !job.finished && job.stop.load(Ordering::Relaxed);
        let failed = job.count(|o| matches!(o, Outcome::Failed(_))) > 0;
        let (title, hex) = if job.finished {
            (format!("{} · {}", job.kind.title(), job.summary()), if failed { RED } else { GREEN })
        } else if cancelling {
            ("Cancelling: the repositories under way finish first…".to_string(), TEXT_MUTED)
        } else {
            (format!("{} {} of {}…", job.kind.doing(), (job.done() + 1).min(total), repositories(total)), TEXT_MUTED)
        };
        let doing = match job.kind {
            Kind::Fetch => "fetching…",
            Kind::Pull => "pulling…",
            Kind::Cleanup => "deleting…",
        };
        let line = |n: usize, icon: Option<(IconName, u32)>, name: &str, text: String| {
            h_flex()
                .id(("job-line", n))
                .gap_2()
                .h(px(24.))
                .text_size(px(13.))
                .child(match icon {
                    Some((icon, hex)) => Icon::new(icon).xsmall().text_color(c(hex)).into_any_element(),
                    None => Spinner::new().xsmall().color(c(TEXT_MUTED)).into_any_element(),
                })
                .child(div().w(px(120.)).flex_shrink_0().child(ui::truncated(name.to_string()).font_medium().text_color(c(TEXT))))
                .child(ui::truncated(text).flex_1().text_color(c(TEXT_MUTED)))
        };
        let mut lines = Vec::new();
        for (n, (name, _, outcome)) in job.repos.iter().enumerate() {
            match outcome {
                None if job.running.contains(&n) => lines.push(line(n, None, name, doing.into())),
                Some(Outcome::Done(text)) => lines.push(line(n, Some((IconName::CircleCheck, GREEN)), name, text.clone())),
                Some(Outcome::Skipped(why)) => lines.push(line(n, Some((IconName::CircleAlert, AMBER)), name, format!("left alone: {why}"))),
                Some(Outcome::Failed(err)) => lines.push(line(n, Some((IconName::CircleX, RED)), name, err.clone())),
                _ => {}
            }
        }
        let grouped = |of: fn(&Outcome) -> bool| job.repos.iter().filter(|r| r.2.as_ref().is_some_and(of)).map(|r| r.0.as_str()).collect::<Vec<_>>().join(", ");
        let up_to_date = grouped(|o| matches!(o, Outcome::UpToDate));
        let not_run = grouped(|o| matches!(o, Outcome::NotRun));
        let note = |id: &'static str, text: String| ui::truncated(text).id(id).h(px(24.)).text_size(px(13.)).text_color(c(TEXT_FAINT));
        let (done, id) = (job.done(), job.id);
        let undo = job.finished && self.bulk.deleted.iter().any(|d| d.0 == id);
        Some(
            v_flex()
                .flex_shrink_0()
                .mx_5()
                .mb_3()
                .rounded(px(8.))
                .border_1()
                .border_color(c(BORDER))
                .bg(c(SURFACE))
                .child(
                    h_flex()
                        .px_3()
                        .py_2()
                        .gap_2()
                        .text_size(px(14.))
                        .child(if job.finished {
                            Icon::new(if failed { IconName::CircleAlert } else { IconName::CircleCheck }).small().text_color(c(hex)).into_any_element()
                        } else {
                            Spinner::new().small().color(c(TEXT_MUTED)).into_any_element()
                        })
                        .child(ui::truncated(title).flex_1().font_medium())
                        .when(!job.finished, |el| {
                            el.child(progress_bar(done, total)).when(!cancelling, |el| {
                                el.child(
                                    ui::outline_button("job-cancel", Some(IconName::X), "Cancel")
                                        .h(px(26.))
                                        .text_size(px(13.))
                                        .tooltip_text("Starts no more repositories and stops the fetches under way")
                                        .on_click(cx.listener(|this, _, _, cx| this.cancel_job(cx))),
                                )
                            })
                        })
                        .when(undo, |el| {
                            el.child(
                                ui::outline_button("job-undo", Some(IconName::Undo2), "Undo")
                                    .h(px(26.))
                                    .text_size(px(13.))
                                    .tooltip_text("Brings the deleted branches back, tracking what they tracked")
                                    .on_click(cx.listener(move |this, _, _, cx| this.undo_cleanup(id, cx))),
                            )
                        })
                        .when(job.finished, |el| {
                            el.child(ui::ghost_icon("job-close", IconName::X).size(px(26.)).tooltip_text("Close").on_click(cx.listener(|this, _, _, cx| {
                                this.bulk.job = None;
                                cx.notify();
                            })))
                        }),
                )
                .when(!lines.is_empty() || !up_to_date.is_empty() || !not_run.is_empty(), |el| {
                    el.child(
                        v_flex()
                            .id("job-lines")
                            // Seven lines, then it scrolls.
                            .max_h(px(176.))
                            .overflow_y_scroll()
                            .px_3()
                            .pb_2()
                            .children(lines)
                            .when(!up_to_date.is_empty(), |el| el.child(note("job-up-to-date", format!("Up to date: {up_to_date}"))))
                            .when(!not_run.is_empty(), |el| el.child(note("job-not-run", format!("Cancelled: {not_run}")))),
                    )
                })
                .into_any_element(),
        )
    }

    /// A project row's branches and worktrees: how many, and what Clean up would take.
    pub(crate) fn render_tidy_cell(&self, index: usize) -> Div {
        let cell = v_flex().w(px(180.)).flex_shrink_0().text_size(px(13.)).text_color(c(TEXT_MUTED));
        let Some(status) = self.projects[index].status.as_ref() else { return cell.child("—") };
        let merged = self.cleanup_branches(index);
        // Remote branch deleted, yet not all its commits are in the default branch, and not a
        // worktree's (that one shows with its worktree): squash-merged or dropped, for you to
        // look at.
        let held = |b: &str| status.branch.as_deref() == Some(b) || status.worktrees.iter().any(|w| w.branch.as_deref() == Some(b));
        let gone: Vec<&str> = status
            .branches
            .iter()
            .map(String::as_str)
            .filter(|b| status.branch_info.get(*b).is_some_and(|i| i.upstream_gone && !i.in_default) && !held(b))
            .collect();
        let linked = status.worktrees.iter().filter(|w| !w.is_main).count();
        let finished = self.finished_worktrees(index);
        let default = status.default_branch.as_deref().unwrap_or("the default branch");
        let part = |id: &'static str, text: String, hex: u32, tip: String| {
            h_flex().flex_shrink_0().gap_1().child(div().text_color(c(TEXT_FAINT)).child("·")).child(div().id((id, index)).text_color(c(hex)).child(text).tooltip_text(tip))
        };
        cell.child(
            h_flex()
                .gap_1()
                // Too long for the column: the count gets cut short, never what Clean up takes.
                .child(ui::truncated(branches(status.branches.len())))
                .when(!merged.is_empty(), |el| {
                    let tip = format!("Merged into {default}, for Clean up to delete: {}", name_list(&merged));
                    el.child(part("merged", format!("{} merged", merged.len()), VIOLET, tip))
                })
                .when(!gone.is_empty(), |el| {
                    let tip = format!("Their remote branch was deleted, but {default} doesn't have all their commits (squash-merged or dropped): {}", name_list(&gone));
                    el.child(part("gone", format!("{} gone", gone.len()), TEXT_MUTED, tip))
                }),
        )
        .when(linked > 0, |el| {
            el.child(h_flex().gap_1().child(ui::count(linked, "worktree")).when(!finished.is_empty(), |el| {
                let names: Vec<String> = finished.iter().map(|w| crate::cleanup::worktree_name(w)).collect();
                el.child(part("finished", format!("{} finished", finished.len()), GREEN, format!("Finished, nothing uncommitted, for Agents › Worktrees to clean up: {}", name_list(&names))))
            }))
        })
    }

    /// The cleanup confirm: what goes, ticked, per repository; what stays and why; Enter deletes.
    pub(crate) fn render_cleanup_ask(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ask = self.bulk.ask.as_ref()?;
        let ticked = ask.ticked();
        let deleting: Vec<&AskRepo> = ask.repos.iter().filter(|r| !r.branches.is_empty()).collect();
        let title = match ticked {
            0 if deleting.is_empty() => "No merged branches to delete".to_string(),
            0 => "Nothing ticked to delete".to_string(),
            n => format!("Delete {}?", branches(n)),
        };
        let touched = deleting.iter().filter(|r| r.branches.iter().any(|b| b.1)).count();
        let subtitle = if deleting.is_empty() {
            "Branches git counts as merged that stay, and why".to_string()
        } else {
            format!("In {} · local branches only, nothing on origin changes · Undo brings them back", repositories(touched.max(1)))
        };
        let mut groups = Vec::new();
        for (n, repo) in ask.repos.iter().enumerate().filter(|(_, r)| !r.branches.is_empty()) {
            let mut group = v_flex().px_5().py_2().gap_1().child(
                h_flex()
                    .gap_2()
                    .text_size(px(14.))
                    .child(div().font_semibold().child(repo.name.clone()))
                    .child(div().text_color(c(TEXT_FAINT)).child(format!("merged into {}", repo.default))),
            );
            for (b, (branch, on, age)) in repo.branches.iter().enumerate() {
                group = group.child(
                    h_flex()
                        .id(SharedString::from(format!("cleanup-branch-{n}-{b}")))
                        .h(px(28.))
                        .px_2()
                        .gap_2()
                        .rounded(px(6.))
                        .cursor_pointer()
                        .hover(|el| el.bg(c(theme::HOVER)))
                        .control()
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle_cleanup_branch(n, b, cx)))
                        .child(ui::checkbox(*on))
                        .child(ui::truncated(branch.clone()).flex_1().text_size(px(14.)).when(!on, |el| el.text_color(c(TEXT_FAINT))))
                        .child(div().flex_shrink_0().text_size(px(13.)).text_color(c(TEXT_FAINT)).child(age.clone())),
                );
            }
            groups.push(group);
        }
        let left_alone: Vec<(&str, &str, &str)> = ask.repos.iter().flat_map(|r| r.left_alone.iter().map(move |(b, why)| (b.as_str(), r.name.as_str(), why.as_str()))).collect();
        let on_accent = theme::on_accent();
        let delete = ui::accent_button("cleanup-delete", Some(IconName::GitBranchMinus), if ticked > 0 { format!("Delete {}", branches(ticked)) } else { "Delete".into() })
            .child(ui::kbd("⏎").text_color(c(on_accent)).border_color(theme::tint(on_accent, 0.4)))
            .when(ticked == 0, |el| el.opacity(0.5).cursor_default())
            .control()
            .on_click(cx.listener(|this, _, _, cx| this.confirm_cleanup(cx)));
        Some(
            div()
                .id("bulk-cleanup-backdrop")
                .absolute()
                .inset_0()
                // Nothing under the question gets hover, tooltips or clicks.
                .occlude()
                .bg(gpui_kit::black().opacity(0.7))
                .flex()
                .items_center()
                .justify_center()
                .on_click(cx.listener(|this, _, _, cx| this.close_cleanup_ask(cx)))
                .child(
                    v_flex()
                        .id("bulk-cleanup")
                        .w(px(620.))
                        // Never wider than the window (a high zoom, a small window).
                        .max_w(relative(0.94))
                        .max_h(relative(0.9))
                        .rounded(px(14.))
                        .overflow_hidden()
                        .bg(c(CARD))
                        .border_1()
                        .border_color(c(BORDER))
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(
                            h_flex()
                                .flex_shrink_0()
                                .p_4()
                                .gap_3()
                                .child(ui::icon_tile(IconName::BrushCleaning, VIOLET, 40.))
                                .child(v_flex().flex_1().min_w_0().child(div().text_size(px(18.)).font_bold().child(title)).child(ui::muted(subtitle))),
                        )
                        .child(
                            v_flex()
                                .id("bulk-cleanup-list")
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .border_t_1()
                                .border_color(c(BORDER))
                                .py_2()
                                .children(groups)
                                .when(!left_alone.is_empty(), |el| {
                                    el.child(div().px_5().pt_3().pb_1().child(ui::th("Left alone"))).children(left_alone.into_iter().map(|(branch, repo, why)| {
                                        h_flex()
                                            .px_5()
                                            .h(px(24.))
                                            .gap_2()
                                            .text_size(px(13.))
                                            .child(ui::truncated(format!("{branch} · {repo}")).max_w(px(300.)).text_color(c(TEXT_MUTED)))
                                            .child(ui::truncated(why.to_string()).flex_1().text_color(c(TEXT_FAINT)))
                                    }))
                                })
                                .when(ask.worktrees > 0, |el| {
                                    el.child(
                                        h_flex()
                                            .mx_5()
                                            .mt_3()
                                            .px_3()
                                            .py_2()
                                            .gap_2()
                                            .rounded(px(8.))
                                            .bg(c(SURFACE))
                                            .text_size(px(13.))
                                            .child(Icon::new(IconName::FolderGit2).small().text_color(c(GREEN)))
                                            .child(ui::truncated(format!("{} can go too", ui::count(ask.worktrees, "finished worktree"))).flex_1())
                                            .child(
                                                ui::outline_button("cleanup-worktrees", None, "Review worktrees")
                                                    .h(px(26.))
                                                    .text_size(px(13.))
                                                    .control()
                                                    .on_click(cx.listener(|this, _, _, cx| this.review_worktrees(cx))),
                                            ),
                                    )
                                }),
                        )
                        .child(
                            h_flex()
                                .flex_shrink_0()
                                .p_4()
                                .gap_3()
                                .bg(c(SIDEBAR))
                                .border_t_1()
                                .border_color(c(BORDER))
                                .child(
                                    ui::outline_button("cleanup-cancel", None, "Cancel")
                                        .child(ui::kbd("Esc"))
                                        .control()
                                        .on_click(cx.listener(|this, _, _, cx| this.close_cleanup_ask(cx))),
                                )
                                .child(div().flex_1())
                                .child(delete),
                        )
                        .dialog("bulk-cleanup", &ask.focus, |this, _, cx| this.confirm_cleanup(cx), cx),
                )
                .into_any_element(),
        )
    }
}

/// One repository's share of a job, on a worker thread.
fn work(kind: Kind, repo: &Repo, stop: &AtomicBool, catalog: &Catalog) -> Report {
    let (outcome, deleted) = match kind {
        Kind::Cleanup => clean(repo),
        _ if !repo.origin => (Outcome::Skipped("there's no origin to fetch from".into()), Vec::new()),
        Kind::Fetch => (fetch(repo, stop), Vec::new()),
        Kind::Pull => (pull(repo, stop), Vec::new()),
    };
    let project = scan::project(catalog, &repo.path);
    let outcome = match outcome {
        // Where the checked-out branch stands now, from the status just read.
        Outcome::Done(_) if kind == Kind::Fetch => match project.status.as_ref().filter(|s| s.behind > 0) {
            Some(s) => Outcome::Done(format!("{} is {} behind origin", s.branch.as_deref().unwrap_or("HEAD"), ui::count(s.behind as usize, "commit"))),
            None => Outcome::UpToDate,
        },
        outcome => outcome,
    };
    Report { outcome, deleted, project }
}

/// A fetch the user may cancel; `Done` is filled in once the repository is read again.
fn fetch(repo: &Repo, stop: &AtomicBool) -> Outcome {
    match ultira_git::fetch_until(&repo.path, stop) {
        Ok(()) => Outcome::Done(String::new()),
        Err(_) if stop.load(Ordering::Relaxed) => Outcome::NotRun,
        Err(err) => Outcome::Failed(format!("couldn't fetch: {}", first_line(&err))),
    }
}

/// Fetches, then fast-forwards the checked-out branch only where nothing is in the way.
fn pull(repo: &Repo, stop: &AtomicBool) -> Outcome {
    // Once fetched, the fast-forward (local, quick) goes ahead even if Cancel came meanwhile.
    if let unfetched @ (Outcome::Failed(_) | Outcome::NotRun) = fetch(repo, stop) {
        return unfetched;
    }
    let branch = ultira_git::head_branch(&repo.path).unwrap_or_else(|| "HEAD".into());
    match ultira_git::pull_plan(&repo.path) {
        Ok(PullPlan::UpToDate { .. }) => Outcome::UpToDate,
        Ok(PullPlan::FastForward(n)) if repo.busy => Outcome::Skipped(format!("an agent works in this checkout ({} to pull into {branch})", ui::count(n as usize, "commit"))),
        Ok(PullPlan::FastForward(_)) => match ultira_git::fast_forward(&repo.path) {
            Ok(n) => Outcome::Done(format!("pulled {} into {branch}", ui::count(n as usize, "commit"))),
            Err(err) => Outcome::Failed(format!("couldn't pull: {}", first_line(&err))),
        },
        Ok(PullPlan::Blocked(blocker)) => Outcome::Skipped(blocked(blocker, &branch)),
        Err(err) => Outcome::Failed(format!("couldn't read its status: {}", first_line(&err))),
    }
}

/// Deletes the branches the confirm named, if they still count as merged: git may have moved on
/// since (a commit, a checkout).
fn clean(repo: &Repo) -> (Outcome, Vec<DeletedBranch>) {
    let still: Vec<String> = match ultira_git::status(&repo.path) {
        Ok(status) => status.merged_branches().into_iter().filter_map(|(b, kept)| kept.is_none().then_some(b)).collect(),
        Err(err) => return (Outcome::Failed(format!("couldn't read its branches: {}", first_line(&err))), Vec::new()),
    };
    let (mut deleted, mut kept) = (Vec::new(), Vec::new());
    for branch in &repo.branches {
        if !still.contains(branch) {
            kept.push(format!("{branch} (it changed: not merged any more, or checked out)"));
            continue;
        }
        match ultira_git::delete_branch(&repo.path, branch) {
            Ok(gone) => deleted.push(gone),
            Err(err) => kept.push(format!("{branch} ({})", first_line(&err))),
        }
    }
    let names: Vec<&str> = deleted.iter().map(|d| d.name.as_str()).collect();
    let outcome = match (names.is_empty(), kept.is_empty()) {
        (false, true) => Outcome::Done(format!("deleted {}", name_list(&names))),
        (false, false) => Outcome::Done(format!("deleted {}; kept {}", name_list(&names), name_list(&kept))),
        (true, _) => Outcome::Skipped(format!("kept {}", name_list(&kept))),
    };
    (outcome, deleted)
}

/// Why a pull left `branch` as it was.
fn blocked(blocker: PullBlocker, branch: &str) -> String {
    match blocker {
        PullBlocker::Operation(what) => format!("it's in the middle of {what}"),
        PullBlocker::Detached => "HEAD is detached, there's no branch to pull into".into(),
        PullBlocker::NoUpstream => format!("{branch} tracks nothing on origin"),
        PullBlocker::UpstreamGone => format!("{branch}'s remote branch was deleted"),
        PullBlocker::Changes(n) => format!("{} on {branch}", ui::count(n, "uncommitted file")),
        PullBlocker::Diverged { ahead, behind } => {
            format!("{branch} and origin both moved on ({} here, {} there): merge or rebase it yourself", ui::count(ahead as usize, "commit"), behind)
        }
    }
}

fn first_line(err: &anyhow::Error) -> String {
    format!("{err:#}").lines().next().unwrap_or_default().to_string()
}

/// Names for a tooltip or a line: the first few, then how many more, so a repository with a
/// hundred merged branches doesn't fill the window.
pub(crate) fn name_list(names: &[impl AsRef<str>]) -> String {
    const SHOWN: usize = 8;
    let first: Vec<&str> = names.iter().take(SHOWN).map(AsRef::as_ref).collect();
    match names.len().saturating_sub(SHOWN) {
        0 => first.join(", "),
        more => format!("{} +{more} more", first.join(", ")),
    }
}

fn branches(n: usize) -> String {
    if n == 1 { "1 branch".into() } else { format!("{n} branches") }
}

fn repositories(n: usize) -> String {
    if n == 1 { "1 repository".into() } else { format!("{n} repositories") }
}

/// A thin bar for how much of a job is done.
fn progress_bar(done: usize, total: usize) -> Div {
    let share = if total == 0 { 0. } else { done as f32 / total as f32 };
    div().w(px(120.)).h(px(5.)).flex_shrink_0().rounded_full().bg(c(0x36363c)).child(div().h_full().w(relative(share)).rounded_full().bg(c(theme::accent())))
}

#[cfg(test)]
mod tests {
    use ultira_git::PullBlocker;

    use super::{blocked, name_list};

    #[test]
    fn a_pull_says_why_it_left_a_branch_alone() {
        assert_eq!(blocked(PullBlocker::Changes(3), "SHOP-142"), "3 uncommitted files on SHOP-142");
        assert_eq!(
            blocked(PullBlocker::Diverged { ahead: 1, behind: 2 }, "main"),
            "main and origin both moved on (1 commit here, 2 there): merge or rebase it yourself"
        );
        assert_eq!(blocked(PullBlocker::UpstreamGone, "OPS-9"), "OPS-9's remote branch was deleted");
    }

    #[test]
    fn long_name_lists_are_cut_short() {
        assert_eq!(name_list(&["PAY-1", "PAY-2"]), "PAY-1, PAY-2");
        let many: Vec<String> = (1..=10).map(|n| format!("PAY-{n}")).collect();
        assert_eq!(name_list(&many), "PAY-1, PAY-2, PAY-3, PAY-4, PAY-5, PAY-6, PAY-7, PAY-8 +2 more");
    }
}
