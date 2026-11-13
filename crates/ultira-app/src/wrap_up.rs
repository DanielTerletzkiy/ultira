//! Closing the loop after a merge: one sheet that moves the ticket on in Jira, removes the
//! branch's worktree, deletes the branch here and on origin and unpins the ticket. Every step is
//! a box with a safe default and says how it went; nothing is deleted without the sheet, and
//! git's and our own checks still keep whatever isn't merged.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Icon, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use crate::theme::px;
use ultira_agents::{Agent, Agents, NotEnded};
use ultira_atlassian::{IssueSummary, Status, StatusCategory, Transition};
use ultira_forge::{PrState, PullRequest};
use ultira_git::DeletedBranch;

use crate::hub::Hub;
use crate::modal::ModalElement;
use crate::theme::{self, BORDER, BORDER_SUBTLE, CARD, GREEN, RED, SELECTED, SIDEBAR, TEXT, TEXT_FAINT, TEXT_MUTED, c};
use crate::toast::{ToastAction, ToastKind};
use crate::ui::{self, TooltipText};

/// What wrapping up can do, in the order the sheet lists and runs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Step {
    Ticket,
    Worktree,
    Branch,
    Remote,
    Unpin,
}

const STEPS: [Step; 5] = [Step::Ticket, Step::Worktree, Step::Branch, Step::Remote, Step::Unpin];

/// The wrap-up sheet, and the merges already offered for wrapping up.
#[derive(Default)]
pub(crate) struct WrapUps {
    pub(crate) sheet: Option<Sheet>,
    /// PRs whose merge was offered (by identity): each is offered once.
    offered: HashSet<String>,
    /// Your PRs of the pinned ticket that left your open PRs, looked up once to see how they ended.
    followed: HashSet<String>,
    /// The last sheet's number: a late result only lands in the sheet it belongs to.
    opened: u64,
}

pub(crate) struct Sheet {
    id: u64,
    pr: PullRequest,
    /// The local clone of the PR's repository, by folder: a rescan reorders projects.
    repo: Option<PathBuf>,
    /// The ticket the PR closes, when it names one.
    key: Option<String>,
    /// The ticket as Jira has it and where its workflow can move it; `None` without Jira.
    ticket: Option<Lookup<(IssueSummary, Vec<Transition>)>>,
    /// What git found once origin was fetched; `None` while it's fetched.
    probe: Option<Probe>,
    /// The status picked for the ticket (a transition's id).
    pick: Option<String>,
    /// Ticks you changed; the other steps keep their defaults.
    ticked: HashMap<Step, bool>,
    /// What ran, as it was listed, once Wrap up was pressed.
    ran: Option<Vec<(Step, String)>>,
    outcomes: HashMap<Step, Outcome>,
    /// The sheet holds focus (see `modal`); each step it can do is a stop of its own.
    pub(crate) focus: FocusHandle,
    stops: Vec<(Step, FocusHandle)>,
    focused: bool,
}

enum Lookup<T> {
    Asking,
    Got(T),
    Failed(String),
}

/// What git found about the PR's branch after fetching origin.
struct Probe {
    /// Why origin couldn't be fetched: what it has is unknown then.
    unreachable: Option<String>,
    /// Every commit of the local branch is in the default branch or the merged PR.
    landed: bool,
    /// Origin's copy of the branch, and whether every commit of it is merged.
    remote: Option<(String, bool)>,
}

enum Outcome {
    Running,
    Done(String, Option<Box<Undo>>),
    Failed(String),
}

#[derive(Clone)]
enum Undo {
    /// The workflow's way back to the status the ticket had.
    Ticket { key: String, back: Transition },
    Branch { repo: PathBuf, deleted: DeletedBranch },
    Pin(IssueSummary),
}

/// A step as the sheet lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Row {
    step: Step,
    title: String,
    /// Why it's ticked or not, or what stands in its way.
    note: String,
    can: Can,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Can {
    /// It can run, ticked by default or not.
    Do(bool),
    /// Not now; the note says why.
    Not,
    /// Still being looked up.
    Wait,
    /// Nothing left to do.
    Done,
}

impl Row {
    fn ticked(&self, ticks: &HashMap<Step, bool>) -> bool {
        match self.can {
            Can::Do(default) => ticks.get(&self.step).copied().unwrap_or(default),
            _ => false,
        }
    }
}

/// What the merged PR left behind here, as the git steps need it.
struct Leftovers {
    project: String,
    branch: String,
    number: u64,
    provider: &'static str,
    /// The PR is yours: its branch on origin is yours to delete.
    yours: bool,
    /// A local branch of that name, and whether nothing was ever committed on it.
    local: Option<bool>,
    /// Origin's copy has commits the branch lacks: not all its work is in, so it stays, as
    /// Clean up keeps it ([`ultira_git::Kept::Behind`]).
    behind: bool,
    place: Place,
    /// Why the branch outlives the merge: it's the default branch, or open PRs go into it
    /// (deleting it on origin would decline them).
    lasting: Option<String>,
}

/// Where the branch is checked out.
enum Place {
    Nowhere,
    /// In the main checkout, which switches to `default` first; `blocked` says why it can't.
    Main { default: String, blocked: Option<String> },
    Worktree {
        path: PathBuf,
        /// Its folder was deleted by hand; only git's record of it is left.
        missing: bool,
        dirty: usize,
        /// A live agent in there: what it's doing, and whether that keeps the folder.
        agent: Option<(String, bool)>,
    },
}

/// Where wrapping up moves the ticket: a step into Done, else the first into another done status
/// that isn't a rejection. Without one, the first step onward is only suggested.
fn next_status<'a>(status: &Status, transitions: &'a [Transition]) -> Option<&'a Transition> {
    let moves = || transitions.iter().filter(|t| t.to.name != status.name);
    let rejects = |t: &Transition| ["reject", "won't", "wont", "cancel", "declin", "invalid", "duplicate"].iter().any(|w| t.to.name.to_lowercase().contains(w));
    moves()
        .find(|t| t.to.category == StatusCategory::Done && t.to.name.eq_ignore_ascii_case("done"))
        .or_else(|| moves().find(|t| t.to.category == StatusCategory::Done && !rejects(t)))
        .or_else(|| moves().find(|t| t.to.category == StatusCategory::InProgress))
}

/// The ticket's step: ticked when the pick is done for good and the ticket is yours to close,
/// with no other pull request of it still open.
fn ticket_row(key: &str, lookup: &Lookup<(IssueSummary, Vec<Transition>)>, pick: Option<&Transition>, yours: bool, open: &[u64]) -> Row {
    let row = |title: String, note: String, can| Row { step: Step::Ticket, title, note, can };
    let (ticket, transitions) = match lookup {
        Lookup::Asking => return row(format!("Move {key}"), "asking Jira where it can go…".into(), Can::Wait),
        Lookup::Failed(err) => return row(format!("Move {key}"), format!("couldn't ask Jira: {err}"), Can::Not),
        Lookup::Got(got) => got,
    };
    let now = &ticket.status.name;
    if ticket.status.category == StatusCategory::Done {
        return row(format!("{key} is {now}"), "nothing to move".into(), Can::Done);
    }
    let Some(pick) = pick else {
        return row(format!("Move {key}"), format!("Jira has no step onward from {now}"), Can::Not);
    };
    let done = pick.to.category == StatusCategory::Done;
    let why = if !done && next_status(&ticket.status, transitions).is_some_and(|t| t.to.category != StatusCategory::Done) {
        Some("Jira has no step to a done status from there".to_string())
    } else {
        still_open(open)
    }
    .or_else(|| (!yours).then(|| ticket.assignee.as_ref().map_or("nobody has it".to_string(), |a| format!("it's {}'s", a.name))));
    let note = match &why {
        Some(why) => format!("now {now} · {why}"),
        None => format!("now {now}"),
    };
    row(format!("Move {key} to {}", pick.to.name), note, Can::Do(done && why.is_none()))
}

/// The ticket's other pull requests still open: its work goes on there.
fn still_open(open: &[u64]) -> Option<String> {
    match open {
        [] => None,
        [n] => Some(format!("#{n} is still open")),
        others => Some(format!("{} other pull requests are still open", others.len())),
    }
}

/// Unpinning: ticked once no other pull request of the ticket is open.
fn unpin_row(key: &str, open: &[u64]) -> Row {
    let note = match still_open(open) {
        Some(why) => format!("{why} · Jira isn't changed"),
        None => "unpins it · Jira isn't changed".into(),
    };
    Row { step: Step::Unpin, title: format!("Stop working on {key}"), note, can: Can::Do(open.is_empty()) }
}

/// The worktree, branch and origin steps for what the merged PR left behind. `ticks`: yours so
/// far, as the branch can only go along with the worktree that holds it.
fn git_rows(left: &Leftovers, probe: Option<&Probe>, ticks: &HashMap<Step, bool>) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut held = false;
    if let Place::Worktree { path, missing, dirty, agent } = &left.place {
        let shown = crate::projects::short_home(path);
        let (title, note, can) = match agent {
            Some((doing, true)) => (format!("Remove the worktree {shown}"), doing.clone(), Can::Not),
            _ if *missing => (format!("Drop the worktree {shown}"), "its folder was deleted by hand; only git's record of it is left".into(), Can::Do(true)),
            _ if *dirty > 0 => (format!("Remove the worktree {shown}"), format!("{} uncommitted: commit or discard them first", ui::count(*dirty, "file")), Can::Not),
            Some((doing, false)) => (format!("Remove the worktree {shown}"), format!("{doing}; its session ends with the worktree, the transcript stays"), Can::Do(false)),
            None => (format!("Remove the worktree {shown}"), "nothing uncommitted · git keeps it if anything turns up".into(), Can::Do(true)),
        };
        let row = Row { step: Step::Worktree, title, note, can };
        held = !row.ticked(ticks);
        rows.push(row);
    }
    if let Some(empty) = left.local {
        let branch = &left.branch;
        let title = match &left.place {
            Place::Main { default, .. } => format!("Switch {} to {default} and delete {branch}", left.project),
            _ => format!("Delete the branch {branch}"),
        };
        let (note, can) = match (&left.place, probe, &left.lasting) {
            (Place::Worktree { .. }, ..) if held => ("it stays with its worktree".to_string(), Can::Not),
            (Place::Main { blocked: Some(why), .. }, ..) => (why.clone(), Can::Not),
            (_, None, _) => ("checking that all its commits are merged…".into(), Can::Wait),
            (_, Some(p), _) if !p.landed => (format!("it has commits that aren't in #{}", left.number), Can::Not),
            (_, Some(p), _) if left.behind || p.remote.as_ref().is_some_and(|(_, landed)| !landed) => ("origin's copy has commits it lacks".into(), Can::Not),
            // Merged, but the work going into it isn't done: only if you say so.
            (.., Some(why)) => (why.clone(), Can::Do(false)),
            _ if empty => (format!("nothing was committed on it in {}", left.project), Can::Do(true)),
            _ => (format!("all its commits are in #{} · Undo brings it back", left.number), Can::Do(true)),
        };
        rows.push(Row { step: Step::Branch, title, note, can });
    }
    let remote = format!("origin/{}", left.branch);
    rows.push(match (probe, &left.lasting) {
        (None, _) => Row { step: Step::Remote, title: format!("Delete {remote}"), note: "fetching origin…".into(), can: Can::Wait },
        (Some(Probe { unreachable: Some(err), .. }), _) => Row { step: Step::Remote, title: format!("Delete {remote}"), note: format!("couldn't reach origin: {err}"), can: Can::Not },
        (Some(Probe { remote: None, .. }), _) => Row { step: Step::Remote, title: format!("{remote} is gone"), note: "deleted with the merge or since".into(), can: Can::Done },
        (Some(Probe { remote: Some((_, false)), .. }), _) => Row { step: Step::Remote, title: format!("Delete {remote}"), note: format!("it has commits that aren't in #{}", left.number), can: Can::Not },
        (Some(_), Some(why)) => Row { step: Step::Remote, title: format!("Delete {remote}"), note: why.clone(), can: Can::Not },
        (Some(Probe { remote: Some((_, true)), .. }), None) => {
            let whose = if left.yours { "all its commits are in".to_string() } else { "it isn't your branch, though all its commits are in".to_string() };
            Row { step: Step::Remote, title: format!("Delete {remote}"), note: format!("{} kept it after the merge · {whose} #{}", left.provider, left.number), can: Can::Do(left.yours) }
        }
    });
    rows
}

impl Hub {
    /// Wraps up the pinned ticket, else the open one: the sheet for its latest merged PR, or why
    /// there is nothing to wrap up. The Working-on card's last step, and the palette's.
    pub(crate) fn wrap_up(&mut self, cx: &mut Context<Self>) {
        let open = self.current_issue().filter(|_| self.ticket_open).map(|i| i.summary.key.clone());
        match self.context.as_ref().map(|c| c.key.clone()).or(open) {
            Some(key) => self.wrap_up_for(key, cx),
            None => {
                self.toast(ToastKind::Info, "Pin the ticket you're working on to wrap it up", None);
                cx.notify();
            }
        }
    }

    /// The ticket's latest merged PR, the one its wrap-up is about.
    pub(crate) fn merged_pr_of(&self, key: &str) -> Option<PullRequest> {
        self.prs_for_ticket(key).pull_requests.into_iter().filter(|pr| pr.state == PrState::Merged).max_by(|a, b| a.updated.cmp(&b.updated))
    }

    /// The wrap-up sheet for the ticket's latest merged PR, or why there is nothing to wrap up.
    pub(crate) fn wrap_up_for(&mut self, key: String, cx: &mut Context<Self>) {
        match self.merged_pr_of(&key) {
            Some(pr) => self.open_wrap_up(pr, cx),
            None => {
                let text = if self.ticket_prs_loading(&key) { format!("Still looking up the pull requests of {key}") } else { format!("Nothing to wrap up: no pull request of {key} is merged") };
                self.toast(ToastKind::Info, text, None);
                cx.notify();
            }
        }
    }

    /// After a merge from Ultira, when anything of yours is left to wrap up (your PR, the pinned
    /// ticket's, a branch of it here): the sheet right away, or, while another dialog is open,
    /// Wrap up on the merge's own toast (one toast for one merge).
    pub(crate) fn merged_here(&mut self, mut pr: PullRequest, cx: &mut Context<Self>) -> Option<ToastAction> {
        pr.state = PrState::Merged;
        let pinned = self.context.as_ref().is_some_and(|c| pr.mentions(&c.key));
        if !(self.authored_by_you(&pr) || pinned || self.pr_branch_here(&pr).is_some()) {
            return None;
        }
        self.wrap_ups.offered.insert(pr.identity());
        // `modal_open` is as of the last frame: the merge may answer before the next one.
        if self.overlay_open() || self.status_menu.is_open() {
            return Some(ToastAction::new("Wrap up", move |this, cx| this.open_wrap_up(pr.clone(), cx)));
        }
        self.open_wrap_up(pr, cx);
        None
    }

    /// After a lookup of `key`'s PRs (`before`: what was known): a PR of the pinned ticket that
    /// was open and that the lookup found merged offers to wrap up, once. The lookup's own answer
    /// counts, as your open PRs may still list it until their next check.
    pub(crate) fn notice_merged(&mut self, key: &str, before: &[PullRequest], cx: &mut Context<Self>) {
        if self.context.as_ref().is_none_or(|c| c.key != key) {
            return;
        }
        let merged = self.ticket_prs.get(key).into_iter().flat_map(|found| &found.pull_requests).find(|pr| {
            pr.state == PrState::Merged && !self.wrap_ups.offered.contains(&pr.identity()) && before.iter().any(|b| b.same_as(pr) && b.state.is_open())
        });
        if let Some(pr) = merged.cloned() {
            self.wrap_ups.offered.insert(pr.identity());
            self.offer_wrap_up(pr, cx);
        }
    }

    /// On every check: when a PR of yours for the pinned ticket left your open PRs (merged or
    /// declined elsewhere), the ticket's PRs are looked up to see how it ended. Full checks look
    /// them up anyway while no ticket page is open, as nothing else does then.
    pub(crate) fn follow_pinned_prs(&mut self, full: bool, cx: &mut Context<Self>) {
        let Some(key) = self.context.as_ref().map(|c| c.key.clone()) else { return };
        if self.prs_looking.contains_key(&key) {
            return;
        }
        // Only a complete list of your open PRs says that one left it.
        let complete = self.overview_known(&self.mine);
        let left: Vec<String> = self
            .ticket_prs
            .get(&key)
            .into_iter()
            .flat_map(|found| &found.pull_requests)
            .filter(|pr| complete && pr.state.is_open() && self.authored_by_you(pr) && !self.mine.failed.contains(&pr.provider))
            .filter(|pr| !self.mine.pull_requests.iter().any(|m| m.same_as(pr)))
            .map(PullRequest::identity)
            .filter(|id| !self.wrap_ups.followed.contains(id))
            .collect();
        if left.is_empty() && !(full && self.current_issue().is_none()) {
            return;
        }
        self.wrap_ups.followed.extend(left);
        self.load_ticket_prs(key, cx);
    }

    /// A toast that opens the sheet: a merge seen in passing shouldn't take the keyboard.
    fn offer_wrap_up(&mut self, pr: PullRequest, cx: &mut Context<Self>) {
        let text = format!("#{} {} was merged", pr.number, pr.title);
        self.toast(ToastKind::Info, text, Some(ToastAction::new("Wrap up", move |this, cx| this.open_wrap_up(pr.clone(), cx))));
        cx.notify();
    }

    /// You opened the PR.
    fn authored_by_you(&self, pr: &PullRequest) -> bool {
        self.me_names().iter().any(|m| m.eq_ignore_ascii_case(&pr.author))
    }

    /// The project with a local branch the PR came from (a fork's branch is never ours).
    fn pr_branch_here(&self, pr: &PullRequest) -> Option<usize> {
        let branch = pr.source_branch.as_deref().filter(|_| !pr.from_fork)?;
        (0..self.projects.len()).find(|&i| self.pr_in_project(pr, i) && self.projects[i].status.as_ref().is_some_and(|s| s.branches.iter().any(|b| b == branch)))
    }

    /// Opens the sheet for the merged `pr` and asks Jira and git what's left.
    pub(crate) fn open_wrap_up(&mut self, pr: PullRequest, cx: &mut Context<Self>) {
        if self.wrap_ups.sheet.as_ref().is_some_and(|s| s.pr.same_as(&pr) && s.ran.is_none()) {
            return;
        }
        let key = match self.context.as_ref().filter(|c| pr.mentions(&c.key)) {
            Some(pinned) => Some(pinned.key.clone()),
            None => ultira_git::issue_key(&pr.title).or_else(|| pr.source_branch.as_deref().and_then(ultira_git::issue_key)),
        };
        let index = self.pr_branch_here(&pr).or_else(|| (0..self.projects.len()).find(|&i| self.pr_in_project(&pr, i)));
        let repo = index.map(|i| self.projects[i].path.clone()).filter(|_| !pr.from_fork && pr.source_branch.is_some());
        self.wrap_ups.opened += 1;
        let id = self.wrap_ups.opened;
        let jira = self.jira.clone().zip(key.clone());
        self.wrap_ups.sheet = Some(Sheet {
            id,
            pr: PullRequest { state: PrState::Merged, ..pr.clone() },
            repo: repo.clone(),
            key,
            ticket: jira.as_ref().map(|_| Lookup::Asking),
            probe: None,
            pick: None,
            ticked: HashMap::new(),
            ran: None,
            outcomes: HashMap::new(),
            focus: cx.focus_handle(),
            stops: STEPS.iter().map(|&step| (step, cx.focus_handle().tab_stop(true))).collect(),
            focused: false,
        });
        if let Some((jira, key)) = jira {
            self.background(cx, move || (jira.issue(&key).map(|i| i.summary), jira.transitions(&key)), move |this, (issue, transitions), cx| {
                let Some(sheet) = this.wrap_ups.sheet.as_mut().filter(|s| s.id == id) else { return };
                sheet.ticket = Some(match (issue, transitions) {
                    (Ok(issue), Ok(transitions)) => {
                        sheet.pick = next_status(&issue.status, &transitions).map(|t| t.id.clone());
                        Lookup::Got((issue, transitions))
                    }
                    (Err(err), _) | (_, Err(err)) => Lookup::Failed(format!("{err:#}")),
                });
                cx.notify();
            });
        }
        if let (Some(repo), Some(branch)) = (repo, pr.source_branch.clone()) {
            let (catalog, head) = (self.catalog.clone(), pr.head.clone());
            self.background(
                cx,
                move || {
                    let unreachable = ultira_git::fetch(&repo).err().map(|e| format!("{e:#}"));
                    let landed = ultira_git::landed(&repo, &format!("refs/heads/{branch}"), head.as_deref());
                    let remote = ultira_git::remote_tip(&repo, &branch).filter(|_| unreachable.is_none()).map(|tip| {
                        let landed = ultira_git::landed(&repo, &tip, head.as_deref());
                        (tip, landed)
                    });
                    (Probe { unreachable, landed, remote }, crate::scan::project(&catalog, &repo))
                },
                move |this, (probe, fresh), cx| {
                    this.put_project(fresh);
                    this.apply_filter(cx);
                    if let Some(sheet) = this.wrap_ups.sheet.as_mut().filter(|s| s.id == id) {
                        sheet.probe = Some(probe);
                    }
                },
            );
        }
        cx.notify();
    }

    /// Esc, Skip or Close. Steps still running report in toasts.
    pub(crate) fn close_wrap_up(&mut self, cx: &mut Context<Self>) {
        self.wrap_ups.sheet = None;
        cx.notify();
    }

    /// A sheet that just opened takes focus, and once everything is looked up its first step that
    /// can run does. Once it ran, its steps are gone: the sheet itself keeps the keys, so Enter
    /// closes it.
    pub(crate) fn focus_wrap_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sheet) = self.wrap_ups.sheet.as_ref().filter(|s| !s.focused) else { return };
        let ran = sheet.ran.is_some();
        let rows = if ran { Vec::new() } else { self.wrap_up_rows(sheet) };
        let first = rows.iter().find(|r| matches!(r.can, Can::Do(_))).filter(|_| ready(&rows)).and_then(|r| stop(sheet, r.step).cloned());
        // A step you went to meanwhile (keys, a click) keeps the focus.
        let chosen = !ran && sheet.stops.iter().any(|(_, handle)| handle.is_focused(window));
        let container = sheet.focus.clone();
        if !chosen {
            match &first {
                Some(handle) => window.focus(handle, cx),
                None if ran || !container.contains_focused(window, cx) => window.focus(&container, cx),
                None => {}
            }
        }
        if let Some(sheet) = self.wrap_ups.sheet.as_mut() {
            sheet.focused = ran || chosen || first.is_some();
        }
    }

    /// The sheet's steps from what's known now.
    fn wrap_up_rows(&self, sheet: &Sheet) -> Vec<Row> {
        let mut rows = Vec::new();
        let open: Vec<u64> = sheet.key.iter().flat_map(|key| self.prs_for_ticket(key).pull_requests).filter(|p| p.state.is_open() && !p.same_as(&sheet.pr)).map(|p| p.number).collect();
        if let (Some(key), Some(lookup)) = (&sheet.key, &sheet.ticket) {
            let pick = match lookup {
                Lookup::Got((_, transitions)) => transitions.iter().find(|t| sheet.pick.as_ref() == Some(&t.id)),
                _ => None,
            };
            let yours = match lookup {
                Lookup::Got((ticket, _)) => self.context.as_ref().is_some_and(|c| c.key == *key) || ticket.assignee.as_ref().zip(self.me.as_ref()).is_some_and(|(a, me)| a.account_id == me.account_id),
                _ => false,
            };
            rows.push(ticket_row(key, lookup, pick, yours, &open));
        }
        if let Some(left) = self.wrap_up_leftovers(sheet) {
            rows.extend(git_rows(&left, sheet.probe.as_ref(), &sheet.ticked));
        }
        if let Some(key) = sheet.key.as_ref().filter(|k| self.context.as_ref().is_some_and(|c| &c.key == *k)) {
            rows.push(unpin_row(key, &open));
        }
        rows
    }

    /// What the sheet's PR left behind, as of the latest scan of its project.
    fn wrap_up_leftovers(&self, sheet: &Sheet) -> Option<Leftovers> {
        let branch = sheet.pr.source_branch.clone()?;
        let index = self.projects.iter().position(|p| Some(&p.path) == sheet.repo.as_ref())?;
        let project = &self.projects[index];
        let status = project.status.as_ref()?;
        let local = status.branches.contains(&branch).then(|| status.branch_info.get(&branch).is_some_and(|i| i.empty)).filter(|_| status.default_branch.as_ref() != Some(&branch));
        let behind = status.merged_branches().into_iter().any(|(b, kept)| b == branch && kept == Some(ultira_git::Kept::Behind));
        let place = match status.worktrees.iter().find(|w| w.branch.as_ref() == Some(&branch)) {
            None => Place::Nowhere,
            Some(wt) if wt.is_main => {
                let busy = self.main_checkout_agents(index).into_iter().find(|a| a.state != ultira_agents::State::Idle);
                let blocked = match (&status.operation, busy) {
                    (_, Some(agent)) => Some(format!("{} {} in {}, so it stays on this branch", agent.tool.name(), crate::cleanup::agent_doing(agent), project.name)),
                    (Some(op), _) => Some(format!("{} is in the middle of {}", project.name, op.what)),
                    _ if status.dirty_files > 0 => Some(format!("{} has {} on it", project.name, ui::count(status.dirty_files, "uncommitted file"))),
                    _ => None,
                };
                Place::Main { default: status.default_branch.clone().unwrap_or_else(|| "its default branch".into()), blocked }
            }
            Some(wt) => {
                let agent = self.agent_in_worktree(&wt.path).map(|a| {
                    let busy = self.busy_agent_in(&wt.path).is_some();
                    let doing = if busy { crate::cleanup::busy_refusal(a) } else { format!("{} {} here (“{}”)", a.tool.name(), crate::cleanup::agent_doing(a), a.title()) };
                    (doing, busy)
                });
                Place::Worktree { path: wt.path.clone(), missing: wt.missing, dirty: wt.dirty_files, agent }
            }
        };
        // Deleting origin's branch would decline the PRs going into it, and those coming from it.
        let open_prs = |going: fn(&PullRequest, &str) -> bool| {
            let mut numbers: Vec<u64> = self.known_prs().filter(|p| p.state.is_open() && going(p, &branch) && !p.same_as(&sheet.pr) && self.pr_in_project(p, index)).map(|p| p.number).collect();
            numbers.sort_unstable();
            numbers.dedup();
            numbers
        };
        let into = open_prs(|p, branch| p.target_branch.as_deref() == Some(branch));
        let from = open_prs(|p, branch| p.source_branch.as_deref() == Some(branch) && !p.from_fork);
        let lasting = match (into.as_slice(), from.as_slice()) {
            _ if status.default_branch.as_ref() == Some(&branch) => Some(format!("it's {}'s default branch", project.name)),
            ([n], _) => Some(format!("#{n} goes into it")),
            ([_, ..], _) => Some(format!("{} open pull requests go into it", into.len())),
            ([], [n]) => Some(format!("#{n} still comes from it")),
            ([], [_, ..]) => Some(format!("{} open pull requests still come from it", from.len())),
            ([], []) => None,
        };
        Some(Leftovers { project: project.name.clone(), branch, number: sheet.pr.number, provider: sheet.pr.provider.label(), yours: self.authored_by_you(&sheet.pr), local, behind, place, lasting })
    }

    /// Space or a click: ticks or unticks a step that can run.
    fn toggle_wrap_up_step(&mut self, step: Step, cx: &mut Context<Self>) {
        let Some(sheet) = self.wrap_ups.sheet.as_ref().filter(|s| s.ran.is_none()) else { return };
        let Some(row) = self.wrap_up_rows(sheet).into_iter().find(|r| r.step == step && matches!(r.can, Can::Do(_))) else { return };
        let ticked = !row.ticked(&sheet.ticked);
        if let Some(sheet) = self.wrap_ups.sheet.as_mut() {
            sheet.ticked.insert(step, ticked);
        }
        cx.notify();
    }

    /// Picks where the ticket goes (and ticks moving it).
    fn pick_wrap_up_status(&mut self, id: String, cx: &mut Context<Self>) {
        if let Some(sheet) = self.wrap_ups.sheet.as_mut().filter(|s| s.ran.is_none()) {
            sheet.pick = Some(id);
            sheet.ticked.insert(Step::Ticket, true);
        }
        cx.notify();
    }

    /// ← and → on the ticket's step: the previous or next status in Jira's order.
    fn cycle_wrap_up_status(&mut self, by: isize, cx: &mut Context<Self>) {
        let Some(sheet) = self.wrap_ups.sheet.as_ref() else { return };
        let Some(Lookup::Got((ticket, transitions))) = &sheet.ticket else { return };
        let moves: Vec<&Transition> = transitions.iter().filter(|t| t.to.name != ticket.status.name).collect();
        if moves.is_empty() || ticket.status.category == StatusCategory::Done {
            return;
        }
        let at = moves.iter().position(|t| sheet.pick.as_ref() == Some(&t.id)).unwrap_or(0) as isize;
        let next = moves[(at + by).rem_euclid(moves.len() as isize) as usize].id.clone();
        self.pick_wrap_up_status(next, cx);
    }

    /// Space on a step ticks or unticks it, before the step itself sees the key: GPUI clicks a
    /// focused element on Space's key-up, which would undo the tick. A button keeps its Space.
    fn wrap_up_space(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(sheet) = self.wrap_ups.sheet.as_ref().filter(|s| s.ran.is_none()) else { return };
        let Some(step) = sheet.stops.iter().find(|(_, handle)| handle.is_focused(window)).map(|(step, _)| *step) else { return };
        self.toggle_wrap_up_step(step, cx);
        cx.stop_propagation();
    }

    /// Arrow keys and j/k in the sheet (Tab moves between the steps on its own).
    fn wrap_up_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sheet) = self.wrap_ups.sheet.as_ref().filter(|s| s.ran.is_none()) else { return };
        let steps: Vec<Step> = self.wrap_up_rows(sheet).into_iter().filter(|r| matches!(r.can, Can::Do(_))).map(|r| r.step).collect();
        let focused = steps.iter().position(|&step| stop(sheet, step).is_some_and(|h| h.is_focused(window)));
        let go = |by: isize| {
            let at = focused.map_or(if by > 0 { -1 } else { 0 }, |i| i as isize);
            steps.get((at + by).rem_euclid(steps.len().max(1) as isize) as usize).copied()
        };
        let target = match key {
            "down" | "j" => go(1),
            "up" | "k" => go(-1),
            "left" | "h" | "right" | "l" if focused.map(|i| steps[i]) == Some(Step::Ticket) => {
                self.cycle_wrap_up_status(if matches!(key, "left" | "h") { -1 } else { 1 }, cx);
                return;
            }
            _ => return,
        };
        if let Some(handle) = target.and_then(|step| stop(sheet, step)).cloned() {
            window.focus(&handle, cx);
            cx.stop_propagation();
        }
    }

    /// Enter: runs the ticked steps; once they ran, closes the sheet.
    fn confirm_wrap_up(&mut self, cx: &mut Context<Self>) {
        let Some(sheet) = self.wrap_ups.sheet.as_ref() else { return };
        if sheet.ran.is_some() {
            if !sheet.outcomes.values().any(|o| matches!(o, Outcome::Running)) {
                self.close_wrap_up(cx);
            }
            return;
        }
        let rows = self.wrap_up_rows(sheet);
        let chosen: Vec<Row> = rows.iter().filter(|r| r.ticked(&sheet.ticked)).cloned().collect();
        if !ready(&rows) || chosen.is_empty() {
            return;
        }
        let picked = |step: Step| chosen.iter().any(|r| r.step == step);
        let id = sheet.id;
        let ticket = match &sheet.ticket {
            Some(Lookup::Got((ticket, transitions))) if picked(Step::Ticket) => transitions.iter().find(|t| sheet.pick.as_ref() == Some(&t.id)).map(|t| (ticket.clone(), t.clone())),
            _ => None,
        };
        let job = self.wrap_up_leftovers(sheet).zip(sheet.repo.clone()).map(|(left, repo)| Cleanup {
            worktree: match &left.place {
                Place::Worktree { path, .. } if picked(Step::Worktree) => Some((path.clone(), self.sessions_inside(path).into_iter().cloned().collect())),
                _ => None,
            },
            sources: self.agent_sources.clone(),
            local: picked(Step::Branch),
            leave: matches!(left.place, Place::Main { .. }) && picked(Step::Branch),
            remote: sheet.probe.as_ref().and_then(|p| p.remote.as_ref()).filter(|_| picked(Step::Remote)).map(|(tip, _)| tip.clone()),
            merged_head: sheet.pr.head.clone(),
            project: left.project,
            branch: left.branch,
            repo,
        });
        let unpin = picked(Step::Unpin).then(|| self.context.clone()).flatten();
        if let Some(sheet) = self.wrap_ups.sheet.as_mut() {
            sheet.outcomes = chosen.iter().map(|r| (r.step, Outcome::Running)).collect();
            sheet.ran = Some(chosen.into_iter().map(|r| (r.step, r.title)).collect());
            sheet.focused = false;
        }
        if let Some((ticket, to)) = ticket {
            self.wrap_up_ticket(id, ticket, to, cx);
        }
        if let Some(job) = job.filter(|j| j.worktree.is_some() || j.local || j.remote.is_some()) {
            self.wrap_up_git(id, job, cx);
        }
        if let Some(pinned) = unpin {
            let key = pinned.key.clone();
            self.set_context(None, cx);
            self.settle_wrap_up(Some(id), Step::Unpin, Outcome::Done(format!("Stopped working on {key}"), Some(Box::new(Undo::Pin(pinned)))), cx);
        }
        cx.notify();
    }

    fn wrap_up_ticket(&mut self, id: u64, ticket: IssueSummary, to: Transition, cx: &mut Context<Self>) {
        let (key, was) = (ticket.key.clone(), ticket.status.name.clone());
        let Some(jira) = self.jira.clone() else {
            self.settle_wrap_up(Some(id), Step::Ticket, Outcome::Failed(format!("Couldn't move {key}: Jira isn't connected")), cx);
            return;
        };
        let (k, t, from) = (key.clone(), to.id.clone(), was.clone());
        let work = move || -> anyhow::Result<(Option<Transition>, Option<IssueSummary>)> {
            jira.transition(&k, &t)?;
            // Undo is the workflow's way back, when it has one.
            let back = jira.transitions(&k).ok().and_then(|ts| ts.into_iter().find(|b| b.to.name == from));
            Ok((back, jira.issue(&k).ok().map(|i| i.summary)))
        };
        self.background(cx, work, move |this, result, cx| {
            let outcome = match result {
                Ok((back, fresh)) => {
                    if let Some(fresh) = fresh {
                        this.moved_ticket(Some(id), fresh);
                    }
                    match back {
                        Some(back) => Outcome::Done(format!("Moved {key} to {}", to.to.name), Some(Box::new(Undo::Ticket { key: key.clone(), back }))),
                        None => Outcome::Done(format!("Moved {key} to {} · Jira has no step back to {was}", to.to.name), None),
                    }
                }
                Err(err) => Outcome::Failed(format!("Couldn't move {key} to {}: {err:#}", to.to.name)),
            };
            this.settle_wrap_up(Some(id), Step::Ticket, outcome, cx);
            this.reread_moved_ticket(&key, cx);
        });
    }

    /// The ticket as Jira has it after a move: the pinned copy, or the copy Undo pins again in
    /// sheet `id`, so neither shows the status it left.
    fn moved_ticket(&mut self, id: Option<u64>, fresh: IssueSummary) {
        if self.context.as_ref().is_some_and(|c| c.key == fresh.key) {
            self.context = Some(fresh);
        } else if let Some(Outcome::Done(_, Some(undo))) = self.wrap_ups.sheet.as_mut().filter(|s| Some(s.id) == id).and_then(|s| s.outcomes.get_mut(&Step::Unpin))
            && let Undo::Pin(pinned) = undo.as_mut()
            && pinned.key == fresh.key
        {
            *pinned = fresh;
        }
    }

    /// Re-reads a ticket that changed status: its page, if open, and the lists.
    fn reread_moved_ticket(&mut self, key: &str, cx: &mut Context<Self>) {
        if self.selected_issue.as_deref() == Some(key) {
            self.select_issue(key.to_string(), cx);
        }
        self.load_issues(cx);
    }

    fn wrap_up_git(&mut self, id: u64, job: Cleanup, cx: &mut Context<Self>) {
        let (catalog, repo) = (self.catalog.clone(), job.repo.clone());
        self.background(
            cx,
            move || {
                let results = job.run();
                (results, crate::scan::project(&catalog, &repo))
            },
            move |this, ((results, endings), fresh), cx| {
                this.put_project(fresh);
                this.apply_filter(cx);
                for (id, ended) in &endings {
                    this.note_ending(id, ended);
                }
                for (step, outcome) in results {
                    this.settle_wrap_up(Some(id), step, outcome, cx);
                }
                // An agent still in a removed worktree has nothing left to work in.
                this.refresh_agents(cx);
            },
        );
    }

    /// A step's result: in its sheet (`id`) while that is open, else in a toast.
    fn settle_wrap_up(&mut self, id: Option<u64>, step: Step, outcome: Outcome, cx: &mut Context<Self>) {
        match self.wrap_ups.sheet.as_mut().filter(|s| Some(s.id) == id) {
            Some(sheet) => {
                sheet.outcomes.insert(step, outcome);
            }
            None => match outcome {
                Outcome::Done(text, undo) => {
                    let undo = undo.map(|undo| ToastAction::new("Undo", move |this, cx| this.undo_wrap_up(None, step, (*undo).clone(), cx)));
                    self.toast(ToastKind::Done, text, undo);
                }
                Outcome::Failed(text) => self.toast(ToastKind::Failed, text, None),
                Outcome::Running => {}
            },
        }
        cx.notify();
    }

    /// The Undo of a step that ran in the open sheet.
    fn undo_wrap_up_step(&mut self, step: Step, cx: &mut Context<Self>) {
        let Some(sheet) = self.wrap_ups.sheet.as_mut() else { return };
        let Some(Outcome::Done(_, Some(undo))) = sheet.outcomes.get(&step) else { return };
        let (undo, id) = ((**undo).clone(), sheet.id);
        sheet.outcomes.insert(step, Outcome::Running);
        self.undo_wrap_up(Some(id), step, undo, cx);
    }

    /// Takes back what a step did; says how it went where the step said it (`id`: its sheet).
    fn undo_wrap_up(&mut self, id: Option<u64>, step: Step, undo: Undo, cx: &mut Context<Self>) {
        match undo {
            Undo::Pin(ticket) => {
                let key = ticket.key.clone();
                self.set_context(Some(ticket), cx);
                self.settle_wrap_up(id, step, Outcome::Done(format!("Working on {key} again"), None), cx);
            }
            Undo::Ticket { key, back } => {
                let Some(jira) = self.jira.clone() else {
                    self.settle_wrap_up(id, step, Outcome::Failed(format!("Couldn't move {key} back: Jira isn't connected")), cx);
                    return;
                };
                let (k, t) = (key.clone(), back.id.clone());
                self.background(cx, move || jira.transition(&k, &t).map(|()| jira.issue(&k).ok().map(|i| i.summary)), move |this, result, cx| {
                    let outcome = match result {
                        Ok(fresh) => {
                            if let Some(fresh) = fresh {
                                this.moved_ticket(id, fresh);
                            }
                            Outcome::Done(format!("Moved {key} back to {}", back.to.name), None)
                        }
                        Err(err) => Outcome::Failed(format!("Couldn't move {key} back to {}: {err:#}", back.to.name)),
                    };
                    this.settle_wrap_up(id, step, outcome, cx);
                    this.reread_moved_ticket(&key, cx);
                });
            }
            Undo::Branch { repo, deleted } => {
                let catalog = self.catalog.clone();
                self.background(
                    cx,
                    move || (ultira_git::restore_branch(&repo, &deleted).map(|()| deleted.name.clone()), crate::scan::project(&catalog, &repo)),
                    move |this, (result, fresh), cx| {
                        this.put_project(fresh);
                        this.apply_filter(cx);
                        let outcome = match result {
                            Ok(name) => Outcome::Done(format!("Restored the branch {name}"), None),
                            Err(err) => Outcome::Failed(format!("Couldn't restore the branch: {err:#}")),
                        };
                        this.settle_wrap_up(id, step, outcome, cx);
                    },
                );
            }
        }
    }

    pub(crate) fn render_wrap_up(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let sheet = self.wrap_ups.sheet.as_ref()?;
        let pr = &sheet.pr;
        let title = match &sheet.key {
            Some(key) => format!("Wrap up {key}"),
            None => format!("Wrap up #{}", pr.number),
        };
        let into = pr.target_branch.as_deref().unwrap_or("its target");
        let subtitle = format!("#{} merged into {into} · {}", pr.number, pr.title);
        let (list, footer) = match &sheet.ran {
            None => {
                let rows = self.wrap_up_rows(sheet);
                let ticked = rows.iter().filter(|r| r.ticked(&sheet.ticked)).count();
                let picker = rows.iter().any(|r| r.step == Step::Ticket && matches!(r.can, Can::Do(_)));
                let list = rows.iter().enumerate().map(|(i, row)| self.render_wrap_up_step(i, row, sheet, cx)).collect::<Vec<_>>();
                let why = if !ready(&rows) { Some("Still looking it up") } else if ticked == 0 { Some("Tick what to do, or skip") } else { None };
                let run = ui::accent_button("wrap-up-run", Some(IconName::ListChecks), "Wrap up")
                    .child(ui::kbd("⏎").text_color(c(theme::on_accent())).border_color(theme::tint(theme::on_accent(), 0.4)))
                    .when(why.is_some(), |el| el.opacity(0.5).cursor_default())
                    .tooltip_key(why.unwrap_or("Do the ticked steps"), "⏎")
                    .control()
                    .on_click(cx.listener(|this, _, _, cx| this.confirm_wrap_up(cx)));
                let keys = if picker { "↑↓ choose · Space ticks · ←→ status" } else { "↑↓ choose · Space ticks" };
                let footer = h_flex()
                    .gap_3()
                    .child(ui::outline_button("wrap-up-skip", None, "Skip").child(ui::kbd("Esc")).control().on_click(cx.listener(|this, _, _, cx| this.close_wrap_up(cx))))
                    .child(div().flex_1().text_size(px(12.)).text_color(c(TEXT_FAINT)).child(keys))
                    .child(run);
                (list, footer)
            }
            Some(ran) => {
                let running = sheet.outcomes.values().any(|o| matches!(o, Outcome::Running));
                let list = ran.iter().enumerate().map(|(i, (step, title))| self.render_wrap_up_outcome(i, *step, title, sheet.outcomes.get(step), cx)).collect::<Vec<_>>();
                let close = ui::accent_button("wrap-up-close", None, if running { "Working…" } else { "Close" })
                    .when(!running, |el| el.child(ui::kbd("⏎").text_color(c(theme::on_accent())).border_color(theme::tint(theme::on_accent(), 0.4))))
                    .when(running, |el| el.opacity(0.5).cursor_default())
                    .control()
                    .on_click(cx.listener(|this, _, _, cx| this.confirm_wrap_up(cx)));
                let note = if running { "Esc closes; what's still running reports in a toast" } else { "Undo takes a step back" };
                (list, h_flex().gap_3().child(div().flex_1().text_size(px(12.)).text_color(c(TEXT_FAINT)).child(note)).child(close))
            }
        };
        Some(
            div()
                .id("wrap-up-backdrop")
                .absolute()
                .inset_0()
                // Nothing under the sheet gets hover, tooltips or clicks.
                .occlude()
                .bg(gpui_kit::black().opacity(0.7))
                .flex()
                .items_center()
                .justify_center()
                .on_click(cx.listener(|this, _, _, cx| this.close_wrap_up(cx)))
                .child(
                    v_flex()
                        .id("wrap-up")
                        .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                            if event.keystroke.key == "space" {
                                this.wrap_up_space(window, cx);
                            }
                        }))
                        .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| this.wrap_up_key(&event.keystroke.key, window, cx)))
                        .w(px(600.))
                        // Never wider than the window (a high zoom, a small window).
                        .max_w(relative(0.94))
                        .max_h(relative(0.94))
                        .rounded(px(14.))
                        .overflow_hidden()
                        .bg(c(CARD))
                        .border_1()
                        .border_color(c(BORDER))
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(
                            h_flex()
                                .p_4()
                                .gap_3()
                                .child(ui::icon_tile(IconName::GitMerge, theme::VIOLET, 40.))
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .child(div().text_size(px(18.)).font_bold().child(title))
                                        .child(ui::truncated(subtitle).text_size(px(14.)).text_color(c(TEXT_MUTED))),
                                ),
                        )
                        .child(v_flex().id("wrap-up-steps").min_h_0().overflow_y_scroll().mx_4().mb_4().rounded(px(10.)).border_1().border_color(c(BORDER_SUBTLE)).children(list))
                        .child(footer.p_4().bg(c(SIDEBAR)).border_t_1().border_color(c(BORDER)))
                        .dialog("wrap-up", &sheet.focus, |this, _, cx| this.confirm_wrap_up(cx), cx),
                )
                .into_any_element(),
        )
    }

    /// A step before it runs: its box (or why it can't run), what it does and why.
    fn render_wrap_up_step(&self, i: usize, row: &Row, sheet: &Sheet, cx: &mut Context<Self>) -> AnyElement {
        let step = row.step;
        let lead = match row.can {
            Can::Do(_) => ui::checkbox(row.ticked(&sheet.ticked)).into_any_element(),
            Can::Wait => Spinner::new().small().color(c(TEXT_MUTED)).into_any_element(),
            Can::Not => Icon::new(IconName::CircleMinus).small().text_color(c(TEXT_FAINT)).into_any_element(),
            Can::Done => Icon::new(IconName::CircleCheck).small().text_color(c(GREEN)).into_any_element(),
        };
        let active = matches!(row.can, Can::Do(_));
        let picker = (step == Step::Ticket && active).then(|| self.wrap_up_status_picker(sheet, cx));
        h_flex()
            .id(("wrap-up-step", i))
            .flex_shrink_0()
            .min_h(px(56.))
            .px_4()
            .py_2()
            .gap_3()
            .when(i > 0, |el| el.border_t_1().border_color(c(BORDER_SUBTLE)))
            .child(div().w(px(18.)).flex_shrink_0().flex().justify_center().child(lead))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(ui::truncated(row.title.clone()).text_size(px(14.)).font_medium().text_color(c(if active || row.can == Can::Done { TEXT } else { TEXT_MUTED })))
                    .child(div().text_size(px(13.)).text_color(c(TEXT_FAINT)).child(row.note.clone())),
            )
            .children(picker)
            .when_some(stop(sheet, step).filter(|_| active), |el, handle| {
                el.track_focus(handle)
                    .cursor_pointer()
                    .hover(|el| el.bg(c(theme::HOVER)))
                    .focus(|el| el.bg(c(SELECTED)))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_wrap_up_step(step, cx)))
            })
            .into_any_element()
    }

    /// The ticket step's status menu: every status the workflow can move the ticket to.
    fn wrap_up_status_picker(&self, sheet: &Sheet, cx: &mut Context<Self>) -> Stateful<Div> {
        let Some(Lookup::Got((ticket, transitions))) = &sheet.ticket else { return div().id("wrap-up-status") };
        let moves: Vec<Transition> = transitions.iter().filter(|t| t.to.name != ticket.status.name).cloned().collect();
        let label = moves.iter().find(|t| sheet.pick.as_ref() == Some(&t.id)).map_or("Pick a status".to_string(), |t| t.to.name.clone());
        let (hub, pick) = (cx.entity().downgrade(), sheet.pick.clone());
        div()
            .id("wrap-up-status")
            .flex_shrink_0()
            // Picking a status isn't a click on the step.
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(Button::new("wrap-up-status-menu").outline().small().label(label).dropdown_caret(true).dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                moves.iter().fold(menu, |menu, t| {
                    let (hub, id) = (hub.clone(), t.id.clone());
                    menu.item(PopupMenuItem::new(t.to.name.clone()).checked(pick.as_ref() == Some(&t.id)).on_click(move |_, _, cx| {
                        hub.update(cx, |this, cx| this.pick_wrap_up_status(id.clone(), cx)).ok();
                    }))
                })
            }))
    }

    /// A step that ran: how it went, with Undo where it can be taken back.
    fn render_wrap_up_outcome(&self, i: usize, step: Step, title: &str, outcome: Option<&Outcome>, cx: &mut Context<Self>) -> AnyElement {
        let (lead, text, hex, undo) = match outcome {
            Some(Outcome::Done(text, undo)) => (Icon::new(IconName::CircleCheck).small().text_color(c(GREEN)).into_any_element(), text.clone(), TEXT, undo.is_some()),
            Some(Outcome::Failed(text)) => (Icon::new(IconName::CircleX).small().text_color(c(RED)).into_any_element(), text.clone(), RED, false),
            Some(Outcome::Running) | None => (Spinner::new().small().color(c(TEXT_MUTED)).into_any_element(), format!("{title}…"), TEXT_MUTED, false),
        };
        h_flex()
            .id(("wrap-up-done", i))
            .flex_shrink_0()
            .min_h(px(48.))
            .px_4()
            .py_2()
            .gap_3()
            .when(i > 0, |el| el.border_t_1().border_color(c(BORDER_SUBTLE)))
            .child(div().w(px(18.)).flex_shrink_0().flex().justify_center().child(lead))
            .child(div().flex_1().min_w_0().text_size(px(14.)).text_color(c(hex)).child(text))
            .when(undo, |el| {
                el.child(
                    ui::outline_button(("wrap-up-undo", i), Some(IconName::Undo2), "Undo")
                        .h(px(28.))
                        .text_size(px(13.))
                        .control()
                        .on_click(cx.listener(move |this, _, _, cx| this.undo_wrap_up_step(step, cx))),
                )
            })
            .into_any_element()
    }
}

/// Every step is known, so Wrap up can run.
fn ready(rows: &[Row]) -> bool {
    rows.iter().all(|r| r.can != Can::Wait)
}

/// The focus stop of a step's row.
fn stop(sheet: &Sheet, step: Step) -> Option<&FocusHandle> {
    sheet.stops.iter().find(|(s, _)| *s == step).map(|(_, handle)| handle)
}

/// The git half of a wrap-up, in order: the worktree goes first (it holds the branch), then the
/// main checkout leaves the branch, then the branch goes here and on origin.
struct Cleanup {
    repo: PathBuf,
    project: String,
    branch: String,
    /// The worktree to remove, and the sessions in it: they end once its folder is gone, as
    /// Agents › Worktrees ends them.
    worktree: Option<(PathBuf, Vec<Agent>)>,
    sources: Arc<Agents>,
    /// Delete the local branch; `leave`: the main checkout is on it and switches away first.
    local: bool,
    leave: bool,
    /// Origin's copy to delete, at the commit it was seen at.
    remote: Option<String>,
    /// The merged PR's last commit: a squashed branch is merged when it's all in there.
    merged_head: Option<String>,
}

/// A session in the worktree, by id, and how ending it went.
type Ended = (String, Result<(), NotEnded>);

impl Cleanup {
    /// The steps' outcomes, and how ending the sessions in the worktree went.
    fn run(self) -> (Vec<(Step, Outcome)>, Vec<Ended>) {
        let (mut out, mut endings) = (Vec::new(), Vec::new());
        let mut held = false;
        if let Some((path, sessions)) = &self.worktree {
            let shown = crate::projects::short_home(path);
            out.push((Step::Worktree, match ultira_git::remove_worktree(&self.repo, path, false) {
                Ok(_) => {
                    let removed = format!("Removed the worktree {shown}");
                    // Only once the folder is gone: a refused removal leaves the session its work.
                    let ended: Vec<Ended> = sessions.iter().map(|a| (a.session_id.clone(), crate::sandbox::end_agent(&self.sources, a))).collect();
                    endings.extend(ended.iter().cloned());
                    match ended.iter().find_map(|(_, r)| r.as_ref().err().filter(|e| !e.over)) {
                        Some(err) => Outcome::Failed(format!("{removed}; its Claude session is still open ({})", err.why)),
                        None if ended.iter().any(|(_, r)| r.is_ok()) => Outcome::Done(format!("{removed}; ended the Claude session in it"), None),
                        None => Outcome::Done(removed, None),
                    }
                }
                Err(err) => {
                    held = true;
                    Outcome::Failed(format!("Kept the worktree {shown}: {err:#}"))
                }
            }));
        }
        let branch = &self.branch;
        if self.local {
            let deleted = if held { Err("its worktree is still there".to_string()) } else { self.delete_local() };
            out.push((Step::Branch, match deleted {
                Ok((Some(to), deleted)) => Outcome::Done(format!("Switched {} to {to} and deleted {branch}", self.project), Some(Box::new(Undo::Branch { repo: self.repo.clone(), deleted }))),
                Ok((None, deleted)) => Outcome::Done(format!("Deleted the branch {branch}"), Some(Box::new(Undo::Branch { repo: self.repo.clone(), deleted }))),
                Err(err) => Outcome::Failed(format!("Kept {branch}: {err}")),
            }));
        }
        if let Some(expected) = &self.remote {
            out.push((Step::Remote, match ultira_git::delete_remote_branch(&self.repo, branch, expected) {
                Ok(true) => Outcome::Done(format!("Deleted origin/{branch}"), None),
                Ok(false) => Outcome::Done(format!("origin/{branch} was deleted already"), None),
                Err(err) => Outcome::Failed(format!("Kept origin/{branch}: {err:#}")),
            }));
        }
        (out, endings)
    }

    /// Switches the main checkout off the branch when it's on it, then deletes the branch if its
    /// commits are in the default branch or all in the merged PR. Returns where it switched to.
    fn delete_local(&self) -> Result<(Option<String>, DeletedBranch), String> {
        let switched = if self.leave { ultira_git::leave_branch(&self.repo, &self.branch).map_err(|e| format!("{} stays on it: {e:#}", self.project))? } else { None };
        let deleted = match &self.merged_head {
            Some(head) => ultira_git::delete_merged_branch(&self.repo, &self.branch, head),
            None => ultira_git::delete_branch(&self.repo, &self.branch),
        };
        deleted.map(|d| (switched, d)).map_err(|e| format!("{e:#}"))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use ultira_atlassian::{IssueSummary, Status, StatusCategory, Transition, User};

    use super::{Can, Leftovers, Lookup, Place, Probe, Row, Step, git_rows, next_status, ticket_row, unpin_row};

    fn status(name: &str, category: StatusCategory) -> Status {
        Status { name: name.into(), category }
    }

    fn transition(id: &str, to: &str, category: StatusCategory) -> Transition {
        Transition { id: id.into(), name: format!("to {to}"), to: status(to, category) }
    }

    fn ticket(now: Status, assignee: Option<&str>) -> IssueSummary {
        IssueSummary {
            key: "PAY-318".into(),
            summary: "Idempotency".into(),
            status: now,
            issue_type: "Bug".into(),
            priority: None,
            assignee: assignee.map(|name| User { account_id: name.into(), name: name.into(), avatar: None }),
            updated: String::new(),
        }
    }

    #[test]
    fn moves_to_done_and_never_suggests_a_rejection() {
        use StatusCategory::*;
        let qa = status("QA", InProgress);
        let from_qa = [transition("72", "In Progress", InProgress), transition("81", "Done", Done)];
        assert_eq!(next_status(&qa, &from_qa).map(|t| t.id.as_str()), Some("81"), "Done, wherever Jira lists it");
        let backlog = status("Backlog", ToDo);
        let from_backlog = [transition("91", "Rejected", Done), transition("21", "In Progress", InProgress), transition("95", "Closed", Done)];
        assert_eq!(next_status(&backlog, &from_backlog).map(|t| t.id.as_str()), Some("95"), "a done status that isn't a rejection");
        let review = status("In Code Review", InProgress);
        let from_review = [transition("61", "QA", InProgress), transition("71", "In Progress", InProgress), transition("91", "Won't Do", Done)];
        assert_eq!(next_status(&review, &from_review).map(|t| t.id.as_str()), Some("61"), "no done step: the first one onward");
        assert_eq!(next_status(&review, &[transition("9", "Selected", ToDo)]), None);
    }

    #[test]
    fn the_ticket_moves_by_default_only_when_its_work_is_done_and_yours() {
        use StatusCategory::*;
        let qa = status("QA", InProgress);
        let moves = vec![transition("81", "Done", Done), transition("72", "In Progress", InProgress)];
        let lookup = Lookup::Got((ticket(qa.clone(), Some("sam")), moves.clone()));
        let row = |pick: usize, yours: bool, open: &[u64]| ticket_row("PAY-318", &lookup, Some(&moves[pick]), yours, open);
        assert_eq!((row(0, true, &[]).can, row(0, true, &[]).note.as_str()), (Can::Do(true), "now QA"));
        assert_eq!(row(0, true, &[217]), Row { step: Step::Ticket, title: "Move PAY-318 to Done".into(), note: "now QA · #217 is still open".into(), can: Can::Do(false) });
        assert_eq!(row(0, false, &[]).note, "now QA · it's sam's");
        assert_eq!(row(1, true, &[]).can, Can::Do(false), "picked, not a done status: only when you tick it");
        let review = Lookup::Got((ticket(status("In Code Review", InProgress), Some("sam")), vec![transition("61", "QA", InProgress)]));
        let suggested = ticket_row("PAY-318", &review, Some(&transition("61", "QA", InProgress)), true, &[]);
        assert_eq!((suggested.can, suggested.note.as_str()), (Can::Do(false), "now In Code Review · Jira has no step to a done status from there"));
        let done = Lookup::Got((ticket(status("Done", Done), None), vec![transition("101", "Reopen", ToDo)]));
        assert_eq!(ticket_row("PAY-318", &done, None, true, &[]).can, Can::Done);
        let backlog = Lookup::Got((ticket(status("In Code Review", InProgress), None), vec![transition("31", "Backlog", ToDo)]));
        assert_eq!(ticket_row("PAY-318", &backlog, None, true, &[]).note, "Jira has no step onward from In Code Review");
        assert_eq!(ticket_row("PAY-318", &Lookup::Asking, None, true, &[]).can, Can::Wait);
    }

    #[test]
    fn the_ticket_stays_pinned_while_another_pull_request_of_it_is_open() {
        assert_eq!(unpin_row("PAY-318", &[]).can, Can::Do(true));
        let open = unpin_row("PAY-318", &[217]);
        assert_eq!((open.can, open.note.as_str()), (Can::Do(false), "#217 is still open · Jira isn't changed"));
    }

    fn leftovers(place: Place, local: Option<bool>) -> Leftovers {
        Leftovers { project: "payments-api".into(), branch: "PAY-318-refunds".into(), number: 216, provider: "Bitbucket", yours: true, local, behind: false, place, lasting: None }
    }

    fn probe(landed: bool, remote: Option<bool>) -> Probe {
        Probe { unreachable: None, landed, remote: remote.map(|merged| ("abc1234".into(), merged)) }
    }

    fn cans(rows: &[Row]) -> Vec<(Step, Can)> {
        rows.iter().map(|r| (r.step, r.can)).collect()
    }

    #[test]
    fn a_merged_branch_goes_here_and_on_origin() {
        let ticks = HashMap::new();
        let rows = git_rows(&leftovers(Place::Nowhere, Some(false)), Some(&probe(true, Some(true))), &ticks);
        assert_eq!(cans(&rows), [(Step::Branch, Can::Do(true)), (Step::Remote, Can::Do(true))]);
        assert_eq!(rows[0].note, "all its commits are in #216 · Undo brings it back");
        let waiting = git_rows(&leftovers(Place::Nowhere, Some(false)), None, &ticks);
        assert_eq!(cans(&waiting), [(Step::Branch, Can::Wait), (Step::Remote, Can::Wait)]);
        let gone = git_rows(&leftovers(Place::Nowhere, None), Some(&probe(false, None)), &ticks);
        assert_eq!(cans(&gone), [(Step::Remote, Can::Done)], "no local branch, origin deleted it");
        let unmerged = git_rows(&leftovers(Place::Nowhere, Some(false)), Some(&probe(false, Some(false))), &ticks);
        assert_eq!(cans(&unmerged), [(Step::Branch, Can::Not), (Step::Remote, Can::Not)], "commits after the merge stay, here and on origin");
        let pushed = git_rows(&leftovers(Place::Nowhere, Some(false)), Some(&probe(true, Some(false))), &ticks);
        assert_eq!((pushed[0].can, pushed[0].note.as_str()), (Can::Not, "origin's copy has commits it lacks"), "Clean up's rule: the branch stays while origin's has more");
        let mut theirs = leftovers(Place::Nowhere, None);
        theirs.yours = false;
        assert_eq!(cans(&git_rows(&theirs, Some(&probe(true, Some(true))), &ticks)), [(Step::Remote, Can::Do(false))], "someone else's branch: only if you tick it");
    }

    #[test]
    fn a_branch_other_pull_requests_go_into_outlives_the_merge() {
        let ticks = HashMap::new();
        // A release branch merged into main while a hotfix still goes into it.
        let mut release = leftovers(Place::Nowhere, Some(false));
        release.lasting = Some("#218 goes into it".into());
        let rows = git_rows(&release, Some(&probe(true, Some(true))), &ticks);
        assert_eq!(cans(&rows), [(Step::Branch, Can::Do(false)), (Step::Remote, Can::Not)], "deleting it on origin would decline #218");
        assert_eq!(rows[1].note, "#218 goes into it");
        let mut default = leftovers(Place::Nowhere, None);
        default.lasting = Some("it's payments-api's default branch".into());
        assert_eq!(cans(&git_rows(&default, Some(&probe(true, Some(true))), &ticks)), [(Step::Remote, Can::Not)]);
    }

    #[test]
    fn a_worktree_goes_first_and_an_agent_keeps_it() {
        let worktree = |agent: Option<(&str, bool)>, dirty: usize| Place::Worktree { path: "/w/PAY-318".into(), missing: false, dirty, agent: agent.map(|(a, busy)| (a.to_string(), busy)) };
        let merged = probe(true, None);
        let mut ticks = HashMap::new();
        let clean = git_rows(&leftovers(worktree(None, 0), Some(false)), Some(&merged), &ticks);
        assert_eq!(cans(&clean)[..2], [(Step::Worktree, Can::Do(true)), (Step::Branch, Can::Do(true))]);
        ticks.insert(Step::Worktree, false);
        let kept = git_rows(&leftovers(worktree(None, 0), Some(false)), Some(&merged), &ticks);
        assert_eq!((kept[1].can, kept[1].note.as_str()), (Can::Not, "it stays with its worktree"));
        ticks.clear();
        let idle = git_rows(&leftovers(worktree(Some(("Claude is idle here", false)), 0), Some(false)), Some(&merged), &ticks);
        assert_eq!(cans(&idle)[..2], [(Step::Worktree, Can::Do(false)), (Step::Branch, Can::Not)], "an idle agent's folder goes only if you say so");
        let busy = git_rows(&leftovers(worktree(Some(("Claude is working in this worktree", true)), 0), Some(false)), Some(&merged), &ticks);
        assert_eq!(cans(&busy)[..2], [(Step::Worktree, Can::Not), (Step::Branch, Can::Not)]);
        let dirty = git_rows(&leftovers(worktree(None, 2), Some(false)), Some(&merged), &ticks);
        assert_eq!((dirty[0].can, dirty[0].note.as_str()), (Can::Not, "2 files uncommitted: commit or discard them first"));
    }

    #[test]
    fn the_main_checkout_leaves_the_branch_only_when_clean() {
        let ticks = HashMap::new();
        let merged = probe(true, None);
        let clean = git_rows(&leftovers(Place::Main { default: "main".into(), blocked: None }, Some(false)), Some(&merged), &ticks);
        assert_eq!((clean[0].title.as_str(), clean[0].can), ("Switch payments-api to main and delete PAY-318-refunds", Can::Do(true)));
        let dirty = Place::Main { default: "main".into(), blocked: Some("payments-api has 2 uncommitted files on it".into()) };
        assert_eq!(git_rows(&leftovers(dirty, Some(false)), Some(&merged), &ticks)[0].can, Can::Not);
    }
}
