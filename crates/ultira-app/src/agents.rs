//! Running AI agents next to tickets, projects and pull requests: which agent works where,
//! which need you, which stalled. Discovery lives in `ultira-agents`; this module keeps the
//! list fresh (file watching + a slow timer for the stalled rule) and renders it.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::{Icon, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use crate::theme::px;
use notify::{RecursiveMode, Watcher};
use ultira_agents::{Agent, FOLDER_GONE, Focused, Started, State, Surface, Tool};
use ultira_git::Upstream;

use crate::hub::{Hub, View};
use crate::theme::{AMBER, BLUE, GREEN, RED, TEXT_FAINT, TEXT_MUTED, c};
use crate::toast::{ToastAction, ToastKind};
use crate::ui::{self, TooltipText};

const TICK: Duration = Duration::from_secs(2);
/// Re-evaluate even without file changes, so "stalled" appears on time.
const REFRESH_EVERY: Duration = Duration::from_secs(20);
pub(crate) const STALLED_CHOICES: &[u32] = &[5, 10, 15, 30, 60];
pub(crate) const LAUNCH_CHOICES: &[(&str, &str)] = &[("desktop", "Desktop app"), ("cli", "Terminal (CLI)")];
pub(crate) const TERMINALS: &[(&str, &str)] = &[("iterm2", "iTerm2"), ("terminal", "Terminal"), ("ghostty", "Ghostty"), ("warp", "Warp"), ("wezterm", "WezTerm")];
pub(crate) const NOTIFY_CHOICES: &[(&str, &str)] = &[("off", "Off"), ("cli", "Terminal agents"), ("all", "All agents")];
const HOME_ROWS: usize = 6;
/// Where agent rows are listed; each place unfolds its own rows (see [`AgentsPage`]).
pub(crate) const HOME_PLACE: &str = "home-agent";
pub(crate) const PAGE_PLACE: &str = "agents-page";
pub(crate) const PROJECT_PLACE: &str = "project-agent";
pub(crate) const TICKET_PLACE: &str = "ticket-agent";
const LEFT_PLACE: &str = "left";
/// The jump button's width on roomy rows, so the state column lines up whatever it says.
const JUMP_WIDTH: f32 = 112.;
/// Ended sessions stay listed (as Done) this long, so you see what they left behind.
const DONE_KEPT: Duration = Duration::from_secs(24 * 60 * 60);
/// A finished turn is only worth a notification after working at least this long.
const LONG_TURN: Duration = Duration::from_secs(120);

pub struct AgentWatch {
    _watcher: Option<notify::RecommendedWatcher>,
}

pub(crate) fn state_hex(state: State) -> u32 {
    match state {
        State::NeedsInput | State::YourTurn => AMBER,
        State::Stalled => RED,
        State::Working => GREEN,
        State::Idle => TEXT_FAINT,
        State::Done => BLUE,
    }
}

/// What an agent leaves behind in its checkout, worst first.
pub(crate) fn outcome(agent: &Agent) -> Option<(String, u32)> {
    if agent.status == FOLDER_GONE {
        return Some((FOLDER_GONE.into(), TEXT_FAINT));
    }
    let left: Vec<String> = [(agent.dirty_files.map(|n| n as u32), "uncommitted"), (agent.ahead, "unpushed")]
        .into_iter()
        .filter_map(|(n, what)| n.filter(|n| *n > 0).map(|n| format!("{n} {what}")))
        .collect();
    if !left.is_empty() {
        return Some((left.join(" · "), AMBER));
    }
    match (agent.dirty_files, agent.ahead) {
        (Some(_), Some(_)) => Some(("pushed".into(), GREEN)),
        (Some(_), None) if agent.state == State::Done => Some(("clean".into(), TEXT_FAINT)),
        _ => None,
    }
}

/// Whether an agent left uncommitted or unpushed work in a checkout that still exists.
fn left_work(agent: &Agent) -> bool {
    outcome(agent).is_some_and(|(_, hex)| hex == AMBER)
}

/// Which agents the Agents page lists.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum AgentFilter {
    #[default]
    All,
    NeedsYou,
    Working,
    Idle,
    Ended,
}

impl AgentFilter {
    pub(crate) const ALL: [AgentFilter; 5] = [AgentFilter::All, AgentFilter::NeedsYou, AgentFilter::Working, AgentFilter::Idle, AgentFilter::Ended];

    pub(crate) fn label(self) -> &'static str {
        match self {
            AgentFilter::All => "All agents",
            AgentFilter::NeedsYou => "Need you",
            AgentFilter::Working => "Working",
            AgentFilter::Idle => "Idle",
            AgentFilter::Ended => "Ended",
        }
    }

    pub(crate) fn icon(self) -> IconName {
        match self {
            AgentFilter::All => IconName::Bot,
            AgentFilter::NeedsYou => IconName::Bell,
            AgentFilter::Working => IconName::Loader,
            AgentFilter::Idle => IconName::Pause,
            AgentFilter::Ended => IconName::CircleCheck,
        }
    }

    pub(crate) fn matches(self, agent: &Agent) -> bool {
        match self {
            AgentFilter::All => true,
            AgentFilter::NeedsYou => matches!(agent.state, State::NeedsInput | State::YourTurn | State::Stalled),
            AgentFilter::Working => agent.state == State::Working,
            AgentFilter::Idle => agent.state == State::Idle,
            AgentFilter::Ended => agent.state == State::Done,
        }
    }
}

/// How many agents each filter keeps, counted in one place: the page header, the sidebar, the
/// rail badge and Home all show these, so they agree.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct AgentCounts {
    filters: [usize; AgentFilter::ALL.len()],
    /// Of those needing you, the ones that stalled.
    stalled: usize,
}

impl AgentCounts {
    pub(crate) fn of<'a>(agents: impl IntoIterator<Item = &'a Agent>) -> Self {
        let mut counts = AgentCounts::default();
        for agent in agents {
            for (n, filter) in counts.filters.iter_mut().zip(AgentFilter::ALL) {
                *n += usize::from(filter.matches(agent));
            }
            counts.stalled += usize::from(agent.state == State::Stalled);
        }
        counts
    }

    pub(crate) fn get(&self, filter: AgentFilter) -> usize {
        AgentFilter::ALL.iter().position(|f| *f == filter).map_or(0, |i| self.filters[i])
    }

    /// "2 need you (1 stalled) · 1 working · 1 ended", in the sidebar's words.
    pub(crate) fn summary(&self) -> String {
        let parts: Vec<String> = AgentFilter::ALL
            .into_iter()
            .filter(|f| *f != AgentFilter::All)
            .filter_map(|filter| {
                let n = self.get(filter);
                (n > 0).then(|| match filter {
                    AgentFilter::NeedsYou => {
                        let stalled = if self.stalled > 0 { format!(" ({} stalled)", self.stalled) } else { String::new() };
                        format!("{n} {}{stalled}", if n == 1 { "needs you" } else { "need you" })
                    }
                    _ => format!("{n} {}", filter.label().to_lowercase()),
                })
            })
            .collect();
        if parts.is_empty() { "none running".into() } else { parts.join(" · ") }
    }
}

/// The Agents page's filters and keyboard cursor, and, per place agents are listed (Home, this
/// page, a ticket's or a project's), the one agent whose changes are unfolded there.
#[derive(Default)]
pub(crate) struct AgentsPage {
    pub(crate) filter: AgentFilter,
    /// Only the agents of the project at this path.
    pub(crate) project: Option<PathBuf>,
    /// Session id under the keyboard cursor.
    pub(crate) cursor: Option<String>,
    /// By place, the unfolded session's id and its changes once read.
    unfolded: HashMap<&'static str, (String, Option<Changes>)>,
    /// The row (where it's listed, session id) whose recent activity is unfolded.
    pub(crate) peek: Option<(&'static str, String)>,
    /// The page shows every worktree instead of the agents.
    pub(crate) worktrees: bool,
}

/// Where bringing an agent to the front takes you, named on its row before anyone clicks.
pub(crate) enum Jump {
    /// The desktop app, through its link to the session.
    App(String),
    /// The terminal tab it runs in, with the terminal app's name when Ultira found it.
    Terminal(Option<&'static str>),
    /// A desktop session the app gave no link: the ticket it works on…
    Ticket(String),
    /// …else its project.
    Project(usize),
}

/// What an agent row's ⋯ menu item does with the session.
type MenuAction = Rc<dyn Fn(&mut Hub, &Agent, &mut Context<Hub>)>;

/// What an agent's checkout holds that isn't on the server.
struct Changes {
    /// `git status --short` lines; `None` when git can't read the checkout (its folder is gone).
    files: Option<Vec<String>>,
    /// Unpushed commits, `"a1b2c3d subject"`.
    commits: Vec<String>,
    /// Where its branch stands against the server; `None` when git couldn't tell.
    upstream: Option<Upstream>,
}

/// Reads with git what the checkout at `cwd` holds that isn't on the server.
fn read_changes(cwd: &Path) -> Changes {
    Changes { files: ultira_git::changed_files(cwd), commits: ultira_git::unpushed_commits(cwd), upstream: ultira_git::upstream_state(cwd) }
}

/// What an agent's checkout has that the server lacks, in words that agree with git: a heading
/// for its unpushed commits (`None` without any), and a line about its branch (`None` when the
/// files and commits say it all). "On the server" only for a branch pushed under its own name.
/// `commits` are those [`ultira_git::unpushed_commits`] finds: for a branch never pushed, only
/// its own, so "No changes yet" means it has none.
fn sync_words(upstream: Option<&Upstream>, files: usize, commits: usize) -> (Option<String>, Option<String>) {
    if commits > 0 {
        let n = ui::count(commits, "commit");
        let heading = match upstream {
            Some(Upstream::NeverPushed) => format!("{n} only on this machine: never pushed"),
            Some(Upstream::Untracked(remote)) => format!("{n} {remote} doesn't have"),
            Some(Upstream::Gone) => format!("{n} the server doesn't have: its remote branch was deleted"),
            Some(Upstream::NoRemote) => format!("{n} of its own · this project has no remote"),
            _ => ui::count(commits, "unpushed commit"),
        };
        return (Some(heading), None);
    }
    let clean = files == 0;
    let line = match upstream {
        Some(Upstream::Tracking { behind: 0, .. }) if clean => "Nothing uncommitted or unpushed: it's all on the server.".to_string(),
        Some(Upstream::Tracking { behind, .. }) if clean => format!("Nothing uncommitted or unpushed · the server has {} this branch lacks.", ui::count(*behind as usize, "newer commit")),
        Some(Upstream::Tracking { .. }) => "Every commit is on the server.".to_string(),
        Some(Upstream::Untracked(remote)) if clean => format!("Nothing uncommitted or unpushed: it's on the server as {remote}, pushed without tracking it."),
        Some(Upstream::Untracked(remote)) => format!("Every commit is on the server as {remote}, pushed without tracking it."),
        Some(Upstream::NeverPushed) if clean => "No changes yet · the branch is local only, never pushed.".to_string(),
        Some(Upstream::NeverPushed) => "No commits of its own yet · the branch is local only, never pushed.".to_string(),
        Some(Upstream::NoRemote) if clean => "No changes yet · this project has no remote.".to_string(),
        Some(Upstream::NoRemote) => "No commits of its own yet · this project has no remote.".to_string(),
        Some(Upstream::Gone) if clean => "Nothing uncommitted · its remote branch was deleted (merged or dropped).".to_string(),
        Some(Upstream::Gone) => "Its remote branch was deleted (merged or dropped).".to_string(),
        Some(Upstream::Detached) if clean => "Nothing uncommitted · no branch checked out, and every commit is on the server.".to_string(),
        Some(Upstream::Detached) => "No branch checked out.".to_string(),
        None if clean => "Nothing uncommitted or unpushed.".to_string(),
        None => return (None, None),
    };
    (None, Some(line))
}

/// Bookkeeping between agent refreshes.
#[derive(Default)]
pub(crate) struct AgentTracking {
    /// When each session started its current working stretch.
    working_since: HashMap<String, Instant>,
    /// Sessions you dismissed, with their last sign of life then: they stay hidden until they
    /// do something new.
    dismissed: HashMap<String, Option<SystemTime>>,
    /// A refresh is running; results must apply in order, so the next one waits.
    refreshing: bool,
    /// Another refresh was asked for meanwhile.
    again: bool,
    /// Dismissed sessions that left uncommitted or unpushed work: their project page keeps
    /// listing them until the checkout is clean.
    left_behind: Vec<Agent>,
    /// Sessions still running whose folder is gone, dismissed ones too.
    pub(crate) orphans: Vec<Agent>,
    /// Sessions Ultira ended (Stop, End session, a cleanup): you know they ended.
    pub(crate) ended_here: HashSet<String>,
    /// The terminal app each terminal session (by pid) runs in, looked up once per session.
    terminals: HashMap<u32, Option<&'static str>>,
}

impl Hub {
    pub(crate) fn start_agents(&mut self, cx: &mut Context<Self>) {
        if crate::pulls::demo_mode() {
            self.agents = demo_agents(self);
            return;
        }
        if self.agent_sources.is_empty() {
            return;
        }
        let changed = Arc::new(AtomicBool::new(true));
        let flag = changed.clone();
        let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            if event.is_ok() {
                flag.store(true, Ordering::Relaxed);
            }
        })
        .ok()
        .map(|mut w| {
            for path in self.agent_sources.watch_paths() {
                let _ = w.watch(&path, RecursiveMode::NonRecursive);
            }
            w
        });
        self.agent_watch = Some(AgentWatch { _watcher: watcher });
        cx.spawn(async move |this, cx| {
            let mut last = Instant::now();
            loop {
                // A long transcript is counted a piece per refresh: on to the next piece right away.
                let Ok(counting) = this.read_with(cx, |this, _| this.agents.iter().any(|a| a.counting)) else { break };
                if changed.swap(false, Ordering::Relaxed) || counting || last.elapsed() >= REFRESH_EVERY {
                    last = Instant::now();
                    if this.update(cx, |this, cx| this.refresh_agents(cx)).is_err() {
                        break;
                    }
                }
                cx.background_executor().timer(TICK).await;
            }
        })
        .detach();
    }

    pub(crate) fn refresh_agents(&mut self, cx: &mut Context<Self>) {
        if self.agent_tracking.refreshing {
            self.agent_tracking.again = true;
            return;
        }
        self.agent_tracking.refreshing = true;
        let sources = self.agent_sources.clone();
        let stalled = Duration::from_secs(u64::from(self.config.agents.stalled_minutes.max(1)) * 60);
        let ended: Vec<Agent> = self.agents.iter().filter(|a| a.state == State::Done).cloned().collect();
        let left: Vec<Agent> = self.agent_tracking.left_behind.clone();
        let shown: Vec<Agent> = self.agents.iter().filter(|a| a.state != State::Done).cloned().collect();
        let known: Vec<u32> = self.agent_tracking.terminals.keys().copied().collect();
        // What's unfolded is read again with the rows, so it never disagrees with their chips.
        let unfolded: Vec<(&'static str, String, PathBuf)> = self
            .agents_page
            .unfolded
            .iter()
            .filter_map(|(place, (id, _))| self.agents.iter().chain(&self.agent_tracking.left_behind).find(|a| a.session_id == *id).map(|a| (*place, id.clone(), a.cwd.clone())))
            .collect();
        self.background(
            cx,
            move || {
                // Ended sessions' checkouts keep changing (you commit, push): re-read them too.
                let reread = |agents: Vec<Agent>| -> Vec<Agent> {
                    agents
                        .into_iter()
                        .map(|mut a| {
                            a.read_worktree();
                            a
                        })
                        .collect()
                };
                // A session whose folder went away (its worktree was removed) has nothing left
                // to work in, even while it stays open.
                let (live, gone): (Vec<Agent>, Vec<Agent>) = sources.list(stalled).into_iter().partition(|a| a.cwd.exists());
                let new: Vec<u32> = live.iter().filter(|a| a.surface == Surface::Cli).filter_map(|a| a.pid).filter(|pid| !known.contains(pid)).collect();
                let terminals = if new.is_empty() { Vec::new() } else { ultira_agents::terminal_apps(&new) };
                // Sessions shown as running whose processes still run them: one that exited may
                // have left its number to another program. One whose folder went away has nothing
                // left to work in, like those in `gone`.
                let running: HashSet<String> = shown.iter().filter(|a| a.cwd.exists() && ultira_agents::runs(a)).map(|a| a.session_id.clone()).collect();
                let unfolded: Vec<(&'static str, String, Changes)> = unfolded.into_iter().map(|(place, id, cwd)| (place, id, read_changes(&cwd))).collect();
                (live, gone, reread(ended), reread(left), running, terminals, unfolded)
            },
            |this, (live, gone, ended, left, running, terminals, unfolded), cx| {
                this.agent_tracking.refreshing = false;
                for (place, id, changes) in unfolded {
                    if let Some((open, slot)) = this.agents_page.unfolded.get_mut(place)
                        && *open == id
                    {
                        *slot = Some(changes);
                    }
                }
                // Dismissed meanwhile: kept as they were until the next read.
                let kept = std::mem::take(&mut this.agent_tracking.left_behind);
                this.agent_tracking.left_behind =
                    kept.into_iter().map(|a| left.iter().find(|l| l.session_id == a.session_id).cloned().unwrap_or(a)).filter(left_work).collect();
                this.agent_tracking.orphans = gone.clone();
                let agents = this.merge_agents(live, gone, ended, &running);
                let tracking = &mut this.agent_tracking;
                tracking.terminals.extend(terminals);
                tracking.terminals.retain(|pid, _| agents.iter().any(|a| a.pid == Some(*pid)));
                this.notify_agent_changes(&agents, cx);
                // The palette's commands for an agent change with it: the highlight stays on its own.
                let highlighted = this.palette_highlight(cx);
                if this.agents != agents {
                    this.agents = agents;
                    // Whether a worktree is finished depends on who works in it.
                    if this.project_filter == crate::hub::ProjectFilter::Cleanup {
                        this.apply_filter(cx);
                    }
                    cx.notify();
                }
                this.release_answered_asks(cx);
                this.keep_palette_highlight(highlighted, cx);
                if std::mem::take(&mut this.agent_tracking.again) {
                    this.refresh_agents(cx);
                }
            },
        );
    }

    /// Live sessions, then sessions that ended within a day (newest first). A session that
    /// vanished since the last refresh, or lost its folder (`gone`), becomes Done unless its
    /// process still runs it (`running`, by id).
    fn merge_agents(&self, live: Vec<Agent>, gone: Vec<Agent>, ended: Vec<Agent>, running: &HashSet<String>) -> Vec<Agent> {
        let now = SystemTime::now();
        let gone_ids: HashSet<String> = gone.iter().map(|a| a.session_id.clone()).collect();
        let gone = gone.into_iter().map(|mut a| {
            a.state = State::Done;
            a.status = FOLDER_GONE.into();
            // Read from the folder's parents now; what it was on is the last branch seen.
            a.branch = self.agents.iter().find(|p| p.session_id == a.session_id).and_then(|p| p.branch.clone());
            a
        });
        // Done entries already shown stay (the fresher copies come first and win).
        let mut ended: Vec<Agent> = gone.chain(ended).chain(self.agents.iter().filter(|a| a.state == State::Done).cloned()).collect();
        let live_pid = |pid: Option<u32>| pid.is_some_and(|p| live.iter().any(|l| l.pid == Some(p)));
        for prev in self.agents.iter().filter(|a| a.state != State::Done && !live.iter().any(|l| l.session_id == a.session_id)) {
            // Same process, new session id (/clear, /resume): the old id is simply gone.
            if live_pid(prev.pid) {
                continue;
            }
            // Only when the process is really gone: a session file read mid-rewrite can drop out once.
            if running.contains(&prev.session_id) {
                continue;
            }
            let mut done = prev.clone();
            done.state = State::Done;
            done.status = "ended".into();
            done.pid = None;
            done.last_activity = Some(now);
            ended.push(done);
        }
        // Still running but missing from this read: keep showing it as it was.
        let missing: Vec<Agent> = self
            .agents
            .iter()
            .filter(|a| a.state != State::Done && !live.iter().any(|l| l.session_id == a.session_id) && !gone_ids.contains(&a.session_id))
            .filter(|a| !live_pid(a.pid) && running.contains(&a.session_id))
            .cloned()
            .collect();
        let live: Vec<Agent> = live.into_iter().chain(missing).collect();
        let mut seen = HashSet::new();
        ended.retain(|a| {
            !live.iter().any(|l| l.session_id == a.session_id)
                && !self.dismissed(a)
                && a.last_activity.and_then(|t| now.duration_since(t).ok()).is_none_or(|d| d < DONE_KEPT)
                && seen.insert(a.session_id.clone())
        });
        ended.sort_by_key(|a| std::cmp::Reverse(a.last_activity));
        live.into_iter().chain(ended).collect()
    }

    /// Notifies about agents that started needing you, got stuck, finished a long turn, or ended
    /// with work left in their checkout. Only transitions seen live; nothing on first sight.
    fn notify_agent_changes(&mut self, agents: &[Agent], cx: &mut Context<Self>) {
        let mut notes = Vec::new();
        for agent in agents {
            let id = &agent.session_id;
            if agent.state == State::Working {
                self.agent_tracking.working_since.entry(id.clone()).or_insert_with(Instant::now);
            }
            let worked = self.agent_tracking.working_since.get(id).map(Instant::elapsed);
            if agent.state != State::Working && agent.state != State::Stalled {
                self.agent_tracking.working_since.remove(id);
            }
            let Some(before) = self.agents.iter().find(|a| &a.session_id == id) else { continue };
            if before.state == agent.state || (agent.state == State::Done && self.agent_tracking.ended_here.remove(id)) {
                continue;
            }
            if !self.notifies_about(agent) {
                continue;
            }
            let tool = agent.tool.name();
            let title = match agent.state {
                State::NeedsInput if agent.waiting_for.as_deref() == Some("permission prompt") => Some(crate::answer::permission_title(agent)),
                State::NeedsInput => Some(format!("{tool} needs you")),
                // Not "finished": it asked you something and waits for the answer.
                State::YourTurn => Some(format!("{tool} is waiting for your reply")),
                State::Stalled if before.state == State::Working => {
                    Some(format!("{tool} seems stuck · nothing for {} min", self.config.agents.stalled_minutes))
                }
                State::Stalled => Some(format!("{tool} left uncommitted work for a day")),
                State::Idle if before.state == State::Working && worked.is_some_and(|w| w >= LONG_TURN) => Some(format!("{tool} finished")),
                State::Done if outcome(agent).is_some_and(|(_, hex)| hex == AMBER) => {
                    Some(format!("{tool} session ended · {}", outcome(agent).map(|(t, _)| t).unwrap_or_default()))
                }
                _ => None,
            };
            if let Some(title) = title {
                notes.push(self.agent_note(agent, title));
            }
        }
        for note in notes {
            crate::answer::notify_agent(cx, note);
        }
    }

    /// Whether Settings › AI agents wants notifications about `agent`'s kind of session.
    pub(crate) fn notifies_about(&self, agent: &Agent) -> bool {
        let wanted = match self.config.agents.notify.as_str() {
            "all" => true,
            "cli" => agent.surface == Surface::Cli,
            _ => false,
        };
        wanted && self.config.notifications
    }

    /// Hides ended, idle, asking or stalled agents until they do something new, with Undo. A live
    /// one stays in `agents`, so its checkout is still kept safe from switches and removals; one
    /// that left uncommitted or unpushed work stays listed on its project's page.
    pub(crate) fn dismiss_agents(&mut self, agents: Vec<Agent>, cx: &mut Context<Self>) {
        let ids: Vec<&str> = agents.iter().map(|a| a.session_id.as_str()).collect();
        let tracking = &mut self.agent_tracking;
        tracking.left_behind.retain(|a| !ids.contains(&a.session_id.as_str()));
        for agent in &agents {
            tracking.dismissed.insert(agent.session_id.clone(), agent.last_activity);
            if left_work(agent) {
                tracking.left_behind.push(agent.clone());
            }
        }
        self.agents.retain(|a| a.state != State::Done || !ids.contains(&a.session_id.as_str()));
        let left: Vec<&Agent> = agents.iter().filter(|a| left_work(a)).collect();
        let text = match (agents.as_slice(), left.as_slice()) {
            ([one], [_]) => format!(
                "Dismissed “{}”. What it left ({}) stays listed on {}",
                one.title(),
                outcome(one).map(|(t, _)| t).unwrap_or_default(),
                self.agent_project(one).map_or("its project's page".to_string(), |i| format!("{}'s page", self.projects[i].name))
            ),
            ([one], _) => format!("Dismissed “{}”", one.title()),
            (all, []) => format!("Dismissed {} sessions", all.len()),
            (all, left) => format!("Dismissed {} sessions; {} left work behind, still listed on their projects' pages", all.len(), left.len()),
        };
        self.toast(ToastKind::Done, text, Some(ToastAction::new("Undo", move |this, cx| this.undismiss_agents(&agents, cx))));
        cx.notify();
    }

    fn undismiss_agents(&mut self, agents: &[Agent], cx: &mut Context<Self>) {
        for agent in agents {
            self.agent_tracking.dismissed.remove(&agent.session_id);
            self.agent_tracking.left_behind.retain(|a| a.session_id != agent.session_id);
            if agent.state == State::Done && !self.agents.iter().any(|a| a.session_id == agent.session_id) {
                self.agents.push(agent.clone());
            }
        }
        cx.notify();
    }

    /// Dismissed sessions whose work is still in the project's checkouts. One that came back
    /// (resumed, or busy again) is listed with the agents instead.
    pub(crate) fn left_behind(&self, index: usize) -> Vec<&Agent> {
        let back = |a: &Agent| self.shown_agents().any(|b| b.session_id == a.session_id);
        self.agent_tracking.left_behind.iter().filter(|a| !back(a) && self.agent_project(a) == Some(index)).collect()
    }

    fn dismissed(&self, agent: &Agent) -> bool {
        self.agent_tracking.dismissed.get(&agent.session_id).is_some_and(|at| *at == agent.last_activity)
    }

    /// The agents to list: all but the ones you dismissed.
    pub(crate) fn shown_agents(&self) -> impl Iterator<Item = &Agent> {
        self.agents.iter().filter(|a| !self.dismissed(a))
    }

    /// The scanned project an agent works in: the folder itself, a subfolder, or one of its worktrees.
    pub(crate) fn agent_project(&self, agent: &Agent) -> Option<usize> {
        self.projects
            .iter()
            .enumerate()
            .filter_map(|(i, p)| {
                let worktrees = p.status.iter().flat_map(|s| s.worktrees.iter().map(|w| w.path.as_path()));
                let ours = p.path.with_file_name(format!("{}.worktrees", p.path.file_name()?.to_string_lossy()));
                let roots = std::iter::once(p.path.as_path()).chain(worktrees).chain(std::iter::once(ours.as_path()));
                let depth = roots.filter(|r| agent.cwd.starts_with(r)).map(|r| r.as_os_str().len()).max()?;
                Some((i, depth))
            })
            .max_by_key(|(_, depth)| *depth)
            .map(|(i, _)| i)
    }

    pub(crate) fn agents_for_ticket(&self, key: &str) -> Vec<&Agent> {
        self.shown_agents().filter(|a| a.issue_key().as_deref() == Some(key)).collect()
    }

    pub(crate) fn agents_for_project(&self, index: usize) -> Vec<&Agent> {
        self.shown_agents().filter(|a| self.agent_project(a) == Some(index)).collect()
    }

    /// Live agents in the project's main checkout itself, not in one of its worktrees.
    pub(crate) fn main_checkout_agents(&self, index: usize) -> Vec<&Agent> {
        let p = &self.projects[index];
        let worktrees = p.status.as_ref().map_or(&[][..], |s| &s.worktrees);
        self.agents
            .iter()
            .filter(|a| a.state != State::Done && in_main_checkout(&a.cwd, &p.path, worktrees) && self.agent_project(a) == Some(index))
            .collect()
    }

    /// An agent works, waits for you or stalled in the main checkout, so opening a branch must
    /// not switch it out from under the agent. An idle one is only mentioned.
    pub(crate) fn main_checkout_busy(&self, index: usize) -> bool {
        self.main_checkout_agents(index).iter().any(|a| a.state != State::Idle)
    }

    pub(crate) fn agents_needing_you(&self) -> Vec<&Agent> {
        self.shown_agents().filter(|a| AgentFilter::NeedsYou.matches(a)).collect()
    }

    /// The counts of every agent listed (all but the dismissed ones).
    pub(crate) fn agent_counts(&self) -> AgentCounts {
        AgentCounts::of(self.shown_agents())
    }

    /// Where bringing the session to the front goes. An ended one has nothing to bring up.
    pub(crate) fn jump(&self, agent: &Agent) -> Option<Jump> {
        if agent.state == State::Done {
            return None;
        }
        if let Some(url) = agent.open_url() {
            return Some(Jump::App(url));
        }
        if agent.surface == Surface::Cli {
            return Some(Jump::Terminal(agent.pid.and_then(|pid| self.agent_tracking.terminals.get(&pid).copied().flatten())));
        }
        // A desktop session the app gave no id: where it works is the closest.
        match agent.issue_key() {
            Some(key) => Some(Jump::Ticket(key)),
            None => self.agent_project(agent).map(Jump::Project),
        }
    }

    /// The jump's icon, its name on a row ("Claude app", "iTerm") and what it does.
    pub(crate) fn jump_words(&self, agent: &Agent, jump: &Jump) -> (IconName, String, String) {
        let tool = agent.tool.name();
        match jump {
            Jump::App(_) => (IconName::AppWindow, format!("{tool} app"), format!("Open the session in the {tool} app")),
            Jump::Terminal(Some(app)) => (IconName::SquareTerminal, app.to_string(), format!("Bring its {app} tab to the front")),
            Jump::Terminal(None) => (IconName::SquareTerminal, "Terminal".into(), "Bring its terminal tab to the front".into()),
            Jump::Ticket(key) => (IconName::Ticket, key.clone(), format!("Open {key}, where it works")),
            Jump::Project(i) => (IconName::FolderGit2, "Project".into(), format!("Open {}, where it works", self.projects[*i].name)),
        }
    }

    /// Brings the session to the front (see [`Hub::jump`]). An ended session has nothing to
    /// bring up: the Agents page unfolds what it left.
    pub(crate) fn open_agent(&mut self, agent: &Agent, cx: &mut Context<Self>) {
        if agent.state == State::Done {
            self.show_agent(agent, cx);
            if !self.unfolded(PAGE_PLACE, agent) {
                self.toggle_agent_changes(PAGE_PLACE, agent, cx);
            }
            return;
        }
        match self.jump(agent) {
            Some(Jump::App(url)) => crate::sandbox::open_url(cx, &url),
            Some(Jump::Terminal(_)) => self.focus_terminal(agent, cx),
            Some(Jump::Ticket(key)) => self.open_ticket(key, cx),
            Some(Jump::Project(index)) => {
                self.set_view(View::Projects, cx);
                self.open_project(index, cx);
            }
            None => {}
        }
    }

    /// The agent's row on the Agents page, whatever filtered it out, with the cursor on it.
    pub(crate) fn show_agent(&mut self, agent: &Agent, cx: &mut Context<Self>) {
        self.agents_page.filter = AgentFilter::All;
        self.agents_page.project = None;
        self.agents_page.worktrees = false;
        self.agents_page.cursor = Some(agent.session_id.clone());
        self.go_to(View::Agents, cx);
    }

    /// Selects the terminal tab a CLI agent runs in. When the terminal can't be told which tab,
    /// or isn't known, the resume command is the way back.
    fn focus_terminal(&mut self, agent: &Agent, cx: &mut Context<Self>) {
        let target = agent.clone();
        let agent = agent.clone();
        self.background(cx, move || crate::sandbox::focus_agent(&target), move |this, result, _| {
            let copy = ToastAction::new("Copy resume command", move |this, cx| this.copy_resume_command(&agent, cx));
            match result {
                Ok(Focused::Tab) => {}
                Ok(Focused::App(app)) => this.toast(ToastKind::Info, format!("{app} is in front, but can't be told which tab: look for the one running Claude"), Some(copy)),
                Err(err) => this.toast(ToastKind::Failed, format!("Couldn't bring the session to the front: {err}"), Some(copy)),
            }
        });
    }

    fn copy_resume_command(&mut self, agent: &Agent, cx: &mut Context<Self>) {
        crate::sandbox::copy(cx, agent.resume_command());
        self.toast(ToastKind::Info, "Resume command copied: paste it in a terminal", None);
        cx.notify();
    }

    /// Continues an ended session in a new window of the terminal from Settings.
    fn resume_in_terminal(&mut self, agent: &Agent, cx: &mut Context<Self>) {
        let terminal = ultira_agents::Terminal::from_id(&self.config.agents.terminal);
        let target = agent.clone();
        let title = agent.title();
        self.background(cx, move || crate::sandbox::resume_agent(&target, terminal), move |this, result, cx| {
            match result {
                Ok(Started::Opened) => this.toast(ToastKind::Done, format!("Resuming “{title}” in a new terminal"), None),
                Ok(Started::CommandCopied) => this.toast(ToastKind::Done, "Warp opened: the resume command is on your clipboard, paste it there", None),
                Err(err) => this.toast(ToastKind::Failed, format!("Couldn't resume: {err}"), None),
            }
            this.refresh_agents(cx);
        });
    }

    /// Whether the agent's changes are unfolded at `place`.
    fn unfolded(&self, place: &str, agent: &Agent) -> bool {
        self.agents_page.unfolded.get(place).is_some_and(|(id, _)| *id == agent.session_id)
    }

    /// Unfolds (or folds) at `place` the files an agent's checkout has uncommitted and the
    /// commits it didn't push. Other places keep theirs as they are. Each refresh of the agents
    /// reads them again while they stay unfolded.
    pub(crate) fn toggle_agent_changes(&mut self, place: &'static str, agent: &Agent, cx: &mut Context<Self>) {
        if self.unfolded(place, agent) {
            self.agents_page.unfolded.remove(place);
            cx.notify();
            return;
        }
        let (id, cwd) = (agent.session_id.clone(), agent.cwd.clone());
        self.agents_page.unfolded.insert(place, (id.clone(), None));
        self.background(
            cx,
            move || read_changes(&cwd),
            move |this, changes, _| {
                if let Some((open, slot)) = this.agents_page.unfolded.get_mut(place)
                    && *open == id
                {
                    *slot = Some(changes);
                }
            },
        );
    }

    /// "project · worktree or branch" under an agent's title.
    pub(crate) fn agent_place(&self, agent: &Agent) -> String {
        let project = self.agent_project(agent).map(|i| &self.projects[i]);
        let mut parts = Vec::new();
        match project {
            Some(p) => parts.push(p.name.clone()),
            None => parts.push(crate::projects::short_home(&agent.cwd)),
        }
        if project.is_some_and(|p| p.path != agent.cwd)
            && let Some(dir) = agent.cwd.file_name()
            && agent.branch.as_deref().is_none_or(|b| !b.ends_with(&*dir.to_string_lossy()))
        {
            parts.push(format!("worktree {}", dir.to_string_lossy()));
        }
        if let Some(branch) = &agent.branch {
            parts.push(branch.clone());
        }
        parts.join(" · ")
    }

    /// An agent: what it is, where it works, what it asks or said last (or why it stalled), how
    /// it's doing, and under it how to answer it. A click unfolds what it changed (here only, see
    /// [`AgentsPage`]); the button next to ⋯ names where the session is and brings it to the
    /// front; ⋯ has the rest.
    pub(crate) fn render_agent(&self, place: &'static str, agent: &Agent, selected: bool, cx: &mut Context<Self>) -> AnyElement {
        let hex = state_hex(agent.state);
        let target = agent.clone();
        let since = agent.last_activity.map(crate::tickets::ago_time).unwrap_or_default();
        let left = outcome(agent).filter(|_| matches!(agent.state, State::Done | State::Idle | State::YourTurn | State::Stalled));
        let said = match (agent.ask(), agent.stalled_why(SystemTime::now())) {
            (Some(ask), _) | (None, Some(ask)) => Some(said_line(&ask, false).text_color(c(AMBER))),
            (None, None) => agent.last_message.as_ref().map(|m| said_line(m, true).text_color(c(TEXT_MUTED))),
        };
        let stalled = if agent.state == State::Stalled && agent.status != "idle" {
            format!("\nStalled: no output for over {} min (Settings › AI agents)", self.config.agents.stalled_minutes)
        } else {
            String::new()
        };
        let row = ui::table_row(SharedString::from(format!("{place}-{}", agent.session_id)), selected)
            .min_h(px(54.))
            .py_2()
            .on_click(cx.listener(move |this, _, _, cx| {
                if place == PAGE_PLACE {
                    this.agents_page.cursor = Some(target.session_id.clone());
                }
                this.toggle_agent_changes(place, &target, cx);
            }))
            .child(
                h_flex()
                    .flex_shrink_0()
                    .gap_2()
                    .child(Icon::new(if self.unfolded(place, agent) { IconName::ChevronDown } else { IconName::ChevronRight }).xsmall().text_color(c(TEXT_FAINT)))
                    // Very narrow (200 %): the title needs the room more; the state pill has the colour.
                    .when(!crate::theme::cramped(), |el| el.child(ui::icon_tile(tool_icon(agent.tool), hex, 32.))),
            )
            .child(
                v_flex()
                    .id(SharedString::from(format!("{place}-about-{}", agent.session_id)))
                    .flex_1()
                    .min_w_0()
                    // Not on the whole row: it would cover the buttons.
                    .tooltip_text(format!("{}\n{}\n{} · {}{stalled}\nClick to see what it changed", agent.title(), self.agent_place(agent), agent.tool.name(), agent.doing()))
                    .child(div().text_size(px(15.)).font_medium().truncate().child(agent.title()))
                    // What it left comes first: the place may be cut, that mustn't be.
                    .child(
                        h_flex()
                            .min_w_0()
                            .gap_1p5()
                            .text_size(px(13.))
                            .when_some(left, |el, (text, hex)| el.child(div().flex_shrink_0().text_color(c(hex)).child(text)).child(div().text_color(c(TEXT_FAINT)).child("·")))
                            .child(div().min_w_0().text_color(c(TEXT_FAINT)).truncate().child(self.agent_place(agent))),
                    )
                    .when_some(said, |el, said| el.child(said.text_size(px(13.)))),
            )
            .when(crate::insight::roomy(place), |el| el.child(self.render_agent_stats(place, agent)))
            .child(
                v_flex()
                    .flex_shrink_0()
                    .items_end()
                    .gap_0p5()
                    .child(ui::dot_pill(agent.state.label(), hex))
                    .child(div().text_size(px(12.)).text_color(c(TEXT_FAINT)).child(since)),
            )
            .when(crate::insight::roomy(place), |el| el.child(self.render_peek_button(place, agent, cx)))
            .child(h_flex().flex_shrink_0().gap_1().child(self.jump_button(place, agent, cx)).child(self.agent_menu(place, agent, cx)));
        v_flex()
            .flex_shrink_0()
            .child(row)
            .when_some(self.render_answer(place, agent, cx), |el, answer| el.child(answer))
            .when_some(self.render_agent_peek(place, agent), |el, peek| el.child(peek))
            .when_some(self.render_agent_changes(place, agent, cx), |el, changes| el.child(changes))
            .into_any_element()
    }

    /// The button that brings the session to the front, named after where it is ("Claude app",
    /// "iTerm"); narrow lists show its icon alone. Enter does the same on the Agents page. Its
    /// place stays empty for an ended session.
    fn jump_button(&self, place: &'static str, agent: &Agent, cx: &mut Context<Self>) -> Div {
        let roomy = matches!(place, PAGE_PLACE | PROJECT_PLACE) && !crate::theme::narrow();
        let button = self.jump(agent).map(|jump| {
            let (icon, name, what) = self.jump_words(agent, &jump);
            let id = SharedString::from(format!("{place}-jump-{}", agent.session_id));
            let button = if roomy { ui::outline_button(id, Some(icon), name).w_full().h(px(28.)).px_2().justify_center().text_size(px(13.)) } else { ui::ghost_icon(id, icon) };
            let button = if place == PAGE_PLACE { button.tooltip_key(what, "⏎") } else { button.tooltip_text(what) };
            let target = agent.clone();
            button.on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.open_agent(&target, cx);
            }))
        });
        if roomy { div().w(px(JUMP_WIDTH)).flex_shrink_0().children(button) } else { ui::action_slot(button) }
    }

    /// ⋯ on an agent's row: everything that can be done with the session.
    fn agent_menu(&self, place: &'static str, agent: &Agent, cx: &mut Context<Self>) -> impl IntoElement {
        let hub = cx.entity().downgrade();
        let unfolded = self.unfolded(place, agent);
        let jump = self.jump(agent).map(|jump| self.jump_words(agent, &jump));
        let agent = agent.clone();
        let orphan = self.orphans().iter().any(|a| a.session_id == agent.session_id);
        let id = SharedString::from(format!("{place}-menu-{}", agent.session_id));
        div()
            .id(id.clone())
            .flex_shrink_0()
            // The row's own click must not fire under the menu.
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(Button::new(id).ghost().small().icon(IconName::Ellipsis).tooltip("More").dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                let item = |label: SharedString, icon: IconName, run: MenuAction| {
                    let (hub, agent) = (hub.clone(), agent.clone());
                    PopupMenuItem::new(label).icon(icon).on_click(move |_, _, cx| {
                        hub.update(cx, |this, cx| run(this, &agent, cx)).ok();
                    })
                };
                let mut menu = menu;
                if let Some((icon, _, what)) = &jump {
                    menu = menu.item(item(what.clone().into(), *icon, Rc::new(Hub::open_agent)));
                } else if agent.state == State::Done && agent.status != FOLDER_GONE {
                    menu = menu.item(item("Resume in a new terminal".into(), IconName::SquareTerminal, Rc::new(Hub::resume_in_terminal)));
                } else if orphan {
                    menu = menu.item(item("End session".into(), IconName::CircleStop, Rc::new(Hub::ask_end_session)));
                }
                let toggle = Rc::new(move |this: &mut Hub, agent: &Agent, cx: &mut Context<Hub>| this.toggle_agent_changes(place, agent, cx));
                menu = menu
                    .item(item("Copy resume command".into(), IconName::Copy, Rc::new(Hub::copy_resume_command)))
                    .item(item(if unfolded { "Hide changes" } else { "Show changes" }.into(), IconName::FileDiff, toggle));
                // A terminal session can be stopped from here; the Claude app keeps its own.
                if agent.surface == Surface::Cli && agent.state != State::Done {
                    menu = menu.separator();
                    if agent.status == "busy" {
                        let interrupt = |this: &mut Hub, agent: &Agent, cx: &mut Context<Hub>| this.answer_agent(&agent.session_id, crate::answer::Answer::Interrupt, cx);
                        menu = menu.item(item("Interrupt (Esc)".into(), IconName::CirclePause, Rc::new(interrupt)));
                    }
                    menu = menu.item(item("Stop session…".into(), IconName::CircleStop, Rc::new(Hub::confirm_stop)));
                }
                if matches!(agent.state, State::Done | State::Idle | State::YourTurn | State::Stalled) {
                    menu = menu.separator().item(item("Dismiss".into(), IconName::X, Rc::new(|this: &mut Hub, agent: &Agent, cx: &mut Context<Hub>| this.dismiss_agents(vec![agent.clone()], cx))));
                }
                menu
            }))
    }

    /// The unfolded changes under an agent's row at `place`: uncommitted files, unpushed commits.
    fn render_agent_changes(&self, place: &str, agent: &Agent, cx: &mut Context<Self>) -> Option<AnyElement> {
        const SHOWN: usize = 12;
        let (id, changes) = self.agents_page.unfolded.get(place)?;
        if *id != agent.session_id {
            return None;
        }
        let line = |what: SharedString, text: String| {
            h_flex().gap_2().text_size(px(13.)).child(div().w(px(70.)).flex_shrink_0().text_color(c(TEXT_FAINT)).child(what)).child(ui::truncated(text).text_color(c(TEXT_MUTED)))
        };
        let body = match changes {
            // Read while the folder was there, then removed (a cleanup, by hand): what was read
            // describes a checkout that no longer exists.
            _ if !agent.cwd.exists() => v_flex().child(ui::faint("Its folder is gone: nothing left to show.")),
            None => v_flex().child(ui::faint("Reading the checkout…")),
            // Not "nothing left": what git can't read may still hold work.
            Some(Changes { files: None, .. }) => v_flex().child(ui::faint("Couldn't read the checkout with git.")),
            Some(Changes { files: Some(files), commits, upstream }) => {
                let (heading, branch) = sync_words(upstream.as_ref(), files.len(), commits.len());
                v_flex()
                    .gap_1()
                    .when(!files.is_empty(), |el| {
                        el.child(ui::faint(ui::count(files.len(), "uncommitted file")))
                            .children(files.iter().take(SHOWN).map(|f| {
                                let (what, path) = file_change(f);
                                line(what.into(), path.to_string())
                            }))
                            .when(files.len() > SHOWN, |el| el.child(ui::faint(format!("+{} more", files.len() - SHOWN))))
                    })
                    .when_some(heading, |el, heading| {
                        el.child(div().when(!files.is_empty(), |el| el.pt_1()).child(ui::faint(heading)))
                            .children(commits.iter().take(SHOWN).map(|commit| {
                                let (sha, subject) = commit.split_once(' ').unwrap_or((commit, ""));
                                line(sha.to_string().into(), subject.to_string())
                            }))
                            .when(commits.len() > SHOWN, |el| el.child(ui::faint(format!("+{} more", commits.len() - SHOWN))))
                    })
                    .when_some(branch, |el, branch| el.child(div().when(!files.is_empty(), |el| el.pt_1()).child(ui::faint(branch))))
            }
        };
        // Without a known IDE `open_in` does nothing: no button then.
        let ide = self.agent_project(agent).and_then(|i| self.projects[i].preferred.as_ref()).map(|p| p.0.clone()).filter(|_| agent.cwd.exists());
        let cwd = agent.cwd.clone();
        Some(
            v_flex()
                .flex_shrink_0()
                // Under the text: past the chevron, the tile and the gaps.
                .pl(px(88.))
                .pr_5()
                .pb_3()
                .gap_2()
                .child(body)
                .when_some(ide, |el, ide| {
                    el.child(h_flex().child(
                        ui::outline_button(SharedString::from(format!("agent-ide-{}", agent.session_id)), Some(IconName::FolderOpen), "Open in IDE")
                            .h(px(28.))
                            .text_size(px(13.))
                            .on_click(cx.listener(move |this, _, _, cx| this.open_in(&ide, cwd.clone(), cx))),
                    ))
                })
                .into_any_element(),
        )
    }

    /// Home: every running agent, most urgent first.
    pub(crate) fn render_home_agents(&self, cx: &mut Context<Self>) -> AnyElement {
        let all: Vec<&Agent> = self.shown_agents().collect();
        let rows: Vec<AnyElement> = all.iter().take(HOME_ROWS).map(|a| self.render_agent(HOME_PLACE, a, false, cx)).collect();
        ui::card()
            .flex_shrink_0()
            .child(ui::card_header("Agents", self.agent_counts().summary()).when(!all.is_empty(), |el| {
                el.child(
                    ui::outline_button("all-agents", None, "View all")
                        .tooltip_key("Every agent, with filters", "⌘5")
                        .h(px(28.))
                        .text_size(px(13.))
                        .on_click(cx.listener(|this, _, _, cx| this.show_agents(AgentFilter::All, cx))),
                )
            }))
            .when(all.is_empty(), |el| {
                el.child(div().px_5().pb_4().child(ui::faint(if self.agent_sources.is_empty() {
                    "No agent tools found. Claude Code shows up here as soon as it runs."
                } else {
                    "No agents running."
                })))
            })
            .children(rows)
            .when(all.len() > HOME_ROWS, |el| el.child(div().px_5().pb_4().child(ui::faint(format!("+{} more", all.len() - HOME_ROWS)))))
            .when_some(self.cleanup_hint(cx), |el, hint| el.child(hint))
            .into_any_element()
    }

    /// The Agents page with one filter on.
    pub(crate) fn show_agents(&mut self, filter: AgentFilter, cx: &mut Context<Self>) {
        self.agents_page.filter = filter;
        self.agents_page.project = None;
        self.agents_page.worktrees = false;
        self.go_to(View::Agents, cx);
    }

    /// The Agents page's rows: the state filter, then the project one.
    pub(crate) fn listed_agents(&self) -> Vec<&Agent> {
        let page = &self.agents_page;
        self.shown_agents()
            .filter(|a| page.filter.matches(a))
            .filter(|a| page.project.as_ref().is_none_or(|path| self.agent_project(a).is_some_and(|i| self.projects[i].path == *path)))
            .collect()
    }

    /// Agents (⌘5): every session with what it asks or said last and what it left behind.
    pub(crate) fn render_agents_page(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.agents_page.worktrees {
            return self.render_worktrees_page(cx);
        }
        let all: Vec<&Agent> = self.shown_agents().collect();
        let listed = self.listed_agents();
        let ended: Vec<Agent> = listed.iter().filter(|a| a.state == State::Done).map(|a| (*a).clone()).collect();
        let header = crate::shell::page_header("Agents", self.agent_counts().summary()).when(!ended.is_empty(), |el| {
            el.child(
                ui::outline_button("dismiss-ended", Some(IconName::X), format!("Dismiss {} ended", ended.len()))
                    .tooltip_text("Hide the sessions that ended. What they left uncommitted or unpushed stays listed on their project's page.")
                    .on_click(cx.listener(move |this, _, _, cx| this.dismiss_agents(ended.clone(), cx))),
            )
        });
        let cursor = self.agents_page.cursor.as_deref();
        let rows: Vec<AnyElement> = listed.iter().map(|a| self.render_agent(PAGE_PLACE, a, cursor == Some(a.session_id.as_str()), cx)).collect();
        let card = ui::card().map(|el| {
            if self.agent_sources.is_empty() {
                el.child(ui::empty(IconName::Bot, "No agent tools found", "Claude Code sessions show up here as soon as it runs."))
            } else if all.is_empty() {
                el.child(ui::empty(IconName::Bot, "No agents running", "Start one from a ticket's page (A), or run Claude Code in a project."))
            } else if listed.is_empty() {
                el.child(ui::no_matches(
                    "No agent matches these filters.",
                    ui::outline_button("agents-show-all", Some(IconName::X), "Show all").on_click(cx.listener(|this, _, _, cx| this.show_agents(AgentFilter::All, cx))),
                ))
            } else {
                el.children(rows)
            }
        });
        v_flex()
            .size_full()
            .child(header)
            .child(crate::shell::page_body("agents-page").child(card.when_some(self.cleanup_hint(cx), |el, hint| el.child(hint))))
            .into_any_element()
    }

    /// The Agents page's sidebar: by state, then by project.
    pub(crate) fn render_agent_filters(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let all: Vec<&Agent> = self.shown_agents().collect();
        let agents_shown = !self.agents_page.worktrees;
        let counts = self.agent_counts();
        let mut out = vec![ui::section_label("Show").into_any_element()];
        for filter in AgentFilter::ALL {
            out.push(
                ui::nav_item(SharedString::from(format!("agent-filter-{filter:?}")), filter.icon(), filter.label(), Some(counts.get(filter)), agents_shown && self.agents_page.filter == filter)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.agents_page.filter = filter;
                        this.agents_page.worktrees = false;
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        out.push(self.render_worktrees_nav(cx));
        let mut projects: Vec<(usize, usize)> = Vec::new();
        for i in all.iter().filter_map(|a| self.agent_project(a)) {
            match projects.iter_mut().find(|(p, _)| *p == i) {
                Some((_, n)) => *n += 1,
                None => projects.push((i, 1)),
            }
        }
        if !projects.is_empty() {
            out.push(ui::section_label("Projects").into_any_element());
        }
        for (i, n) in projects {
            let path = self.projects[i].path.clone();
            let active = agents_shown && self.agents_page.project.as_ref() == Some(&path);
            out.push(
                ui::nav_item(SharedString::from(format!("agent-project-{i}")), IconName::FolderGit2, self.projects[i].name.clone(), Some(n), active)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.agents_page.project = if active { None } else { Some(path.clone()) };
                        this.agents_page.worktrees = false;
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        out
    }

    /// A small bot on a ticket's row while an agent works on it, coloured like its state.
    pub(crate) fn ticket_agent_mark(&self, place: &str, key: &str) -> Option<Stateful<Div>> {
        let agent = self.agents_for_ticket(key).into_iter().find(|a| a.state != State::Done)?;
        Some(
            div()
                .id(SharedString::from(format!("{place}-agent-{key}")))
                .flex_shrink_0()
                .tooltip_text(format!("{}: {}", agent.tool.name(), agent.ask().unwrap_or_else(|| agent.doing())))
                .child(Icon::new(tool_icon(agent.tool)).xsmall().text_color(c(state_hex(agent.state)))),
        )
    }

    /// Project page: dismissed sessions whose work is still uncommitted or unpushed here.
    pub(crate) fn render_left_behind(&self, index: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let left = self.left_behind(index);
        if left.is_empty() {
            return None;
        }
        let rows: Vec<AnyElement> = left
            .into_iter()
            .map(|agent| {
                let (target, forget) = (agent.clone(), agent.session_id.clone());
                let what = outcome(agent).map(|(t, _)| t).unwrap_or_default();
                let chevron = if self.unfolded(LEFT_PLACE, agent) { IconName::ChevronDown } else { IconName::ChevronRight };
                let row = ui::table_row(SharedString::from(format!("left-{}", agent.session_id)), false)
                    .tooltip_text("Click to see the files and commits")
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_agent_changes(LEFT_PLACE, &target, cx)))
                    .child(h_flex().flex_shrink_0().gap_2().child(Icon::new(chevron).xsmall().text_color(c(TEXT_FAINT))).child(ui::icon_tile(tool_icon(agent.tool), AMBER, 32.)))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(ui::truncated(agent.title()).text_size(px(15.)).font_medium())
                            .child(ui::truncated(self.agent_place(agent)).text_size(px(13.)).text_color(c(TEXT_FAINT))),
                    )
                    .child(div().flex_shrink_0().text_size(px(13.)).text_color(c(AMBER)).child(what))
                    .child(
                        ui::ghost_icon(SharedString::from(format!("forget-{}", agent.session_id)), IconName::X)
                            .tooltip_text("Stop listing it here (the files stay as they are)")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.agent_tracking.left_behind.retain(|a| a.session_id != forget);
                                cx.notify();
                            })),
                    );
                v_flex().flex_shrink_0().child(row).when_some(self.render_agent_changes(LEFT_PLACE, agent, cx), |el, changes| el.child(changes)).into_any_element()
            })
            .collect();
        Some(ui::card().flex_shrink_0().child(ui::card_header("Left behind", "Dismissed sessions whose work isn't committed or pushed yet")).children(rows).into_any_element())
    }

    /// Ticket and project pages: the agents working there. On a ticket, `can_start` adds the
    /// "Start agent" button.
    pub(crate) fn render_agents_panel(&self, id: &'static str, agents: Vec<&Agent>, can_start: bool, cx: &mut Context<Self>) -> AnyElement {
        let rows: Vec<AnyElement> = agents.iter().map(|a| self.render_agent(id, a, false, cx)).collect();
        ui::card()
            .flex_shrink_0()
            .child(ui::card_header("Agents", AgentCounts::of(agents.iter().copied()).summary()).when(can_start, |el| {
                el.child(
                    ui::accent_button("start-agent-open", Some(IconName::Play), "Start agent")
                        .tooltip_key("Start an agent on this ticket", "A")
                        .h(px(30.))
                        .text_size(px(13.))
                        .on_click(cx.listener(|this, _, window, cx| this.open_agent_dialog(window, cx))),
                )
            }))
            .when(agents.is_empty(), |el| el.child(div().px_5().pb_4().child(ui::faint("No agent is working here."))))
            .children(rows)
            .into_any_element()
    }

    pub(crate) fn render_agent_settings(&self, cx: &mut Context<Self>) -> Div {
        let prefs = self.config.agents.clone();
        let choice = |group: &'static str, value: &'static str, label: &'static str, active: bool, cx: &mut Context<Self>| {
            ui::segment(SharedString::from(format!("{group}-{value}")), label, active).on_click(cx.listener(move |this, _, _, cx| {
                match group {
                    "launch" => this.config.agents.launch = value.into(),
                    _ => this.config.agents.terminal = value.into(),
                }
                this.save_config();
                cx.notify();
            }))
        };
        let launch = ui::segmented().children(LAUNCH_CHOICES.iter().map(|(v, l)| choice("launch", v, l, prefs.launch == *v, cx)).collect::<Vec<_>>());
        let terminal = ui::segmented().children(TERMINALS.iter().map(|(v, l)| choice("terminal", v, l, prefs.terminal == *v, cx)).collect::<Vec<_>>());
        let stalled = ui::segmented().children(STALLED_CHOICES.iter().map(|&m| {
            ui::segment(SharedString::from(format!("stalled-{m}")), format!("{m} min"), prefs.stalled_minutes == m).on_click(cx.listener(move |this, _, _, cx| {
                this.config.agents.stalled_minutes = m;
                this.save_config();
                this.refresh_agents(cx);
                cx.notify();
            }))
        }));
        let notify = ui::segmented().children(NOTIFY_CHOICES.iter().map(|&(v, l)| {
            ui::segment(SharedString::from(format!("agent-notify-{v}")), l, prefs.notify == v).on_click(cx.listener(move |this, _, _, cx| {
                this.config.agents.notify = v.into();
                this.save_config();
                cx.notify();
            }))
        }));
        let tools = self.agent_sources.tools();
        v_flex()
            .gap_5()
            .child(ui::muted("Ultira watches the AI coding agents running on this machine and shows them next to the tickets, projects and worktrees they work in."))
            .child(ui::label("Detected"))
            .child(h_flex().gap_2().map(|el| {
                if tools.is_empty() {
                    el.child(ui::faint("No agent tools found yet."))
                } else {
                    el.children(tools.iter().map(|t| ui::dot_pill(t.name(), GREEN)))
                }
            }))
            .child(ui::label("Start agents in"))
            .child(h_flex().child(launch))
            .child(ui::label("Terminal for CLI agents"))
            .child(h_flex().child(terminal))
            .child(ui::label("Stalled after"))
            .child(h_flex().child(stalled))
            .child(ui::faint(
                "A working agent that hasn't written anything for this long is marked stalled, and so is one left idle for a day on uncommitted changes. Agents waiting for an answer or a permission count as needing you right away. Ended sessions stay listed as Done for a day with what they left behind.",
            ))
            .child(ui::label("Let agents use Ultira (MCP)"))
            .child(ui::muted(match &self.mcp_bridge {
                crate::mcp::Bridge::Listening => "Running. Claude Code sessions can read your tickets, pull requests, projects and agents once Ultira is registered with Claude Code, and comment, move tickets or open PRs when you ask them to.".to_string(),
                crate::mcp::Bridge::Elsewhere => "Another Ultira window already serves agents.".to_string(),
                crate::mcp::Bridge::Failed(err) => format!("Couldn't start: {err}"),
                crate::mcp::Bridge::Off => "Off in this build.".to_string(),
            }))
            .child(self.render_mcp_registration(cx))
            .child(ui::faint("The registration covers all your Claude Code sessions (CLI and desktop app). Tool calls go to this running app — agents get no credentials of their own."))
            .child(ui::label("Answer agents from Ultira"))
            .child(ui::muted(
                "Allow or deny a Claude Code session's permission prompts on its row here, while the prompt stays up in the session too: the first answer counts. For that Ultira adds a PermissionRequest hook to Claude Code's user settings; sessions started from then on use it (running ones may need a restart).",
            ))
            .child(self.render_hook_setup(cx))
            .child(ui::faint(
                "Subagents' prompts, multiple-choice questions and plan approvals stay in the session. Replies to questions and nudges need no setup: Ultira types them into the agent's iTerm2 or WezTerm tab (macOS asks once to let Ultira control it). The Claude app takes no input from other apps: Ultira opens its session instead.",
            ))
            .child(ui::label("Notify me"))
            .child(h_flex().child(notify))
            .child(ui::faint(
                "When an agent needs you, seems stuck, finishes a turn longer than two minutes, or ends with uncommitted or unpushed work. The Claude app already notifies about its own sessions, hence terminal agents only by default.",
            ))
    }
}

impl Hub {
    /// Whether Claude Code has Ultira registered, with Remove; while it hasn't, the command and
    /// Add to Claude Code.
    fn render_mcp_registration(&self, cx: &mut Context<Self>) -> Div {
        use crate::mcp::Registration;
        let remove = || ui::outline_button("mcp-remove-claude", Some(IconName::Trash), "Remove").on_click(cx.listener(|this, _, _, cx| this.remove_from_claude(cx)));
        // Wraps: another Ultira's path can be longer than the card is wide.
        let registered = |hex: u32, text: String| {
            h_flex().items_start().gap_2().text_size(px(14.)).text_color(c(hex)).child(ui::dot(hex, 8.).mt(px(6.))).child(div().flex_1().min_w_0().child(text))
        };
        match &self.mcp_registration {
            Some(Registration::Current) => v_flex()
                .gap_3()
                .child(registered(GREEN, "Registered for Claude Code (user scope)".into()))
                .child(h_flex().gap_2().child(remove())),
            Some(Registration::Elsewhere(command)) => v_flex()
                .gap_3()
                .child(registered(AMBER, format!("Registered for Claude Code, but with another Ultira: {}", crate::projects::short_home(std::path::Path::new(command)))))
                .child(
                    h_flex()
                        .gap_2()
                        .child(ui::accent_button("mcp-add-claude", Some(IconName::RefreshCw), "Register this Ultira").on_click(cx.listener(|this, _, _, cx| this.add_to_claude(cx))))
                        .child(remove()),
                ),
            Some(Registration::Missing) | None => v_flex()
                .gap_3()
                .child(
                    div()
                        .px_3()
                        .py_2()
                        .rounded(px(8.))
                        .bg(c(crate::theme::SURFACE))
                        .font_family("JetBrains Mono")
                        .text_size(px(12.))
                        .child(crate::mcp::claude_add_command()),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .child(ui::accent_button("mcp-add-claude", Some(IconName::Plus), "Add to Claude Code").on_click(cx.listener(|this, _, _, cx| this.add_to_claude(cx))))
                        .child(ui::outline_button("mcp-copy", Some(IconName::Copy), "Copy command").on_click(cx.listener(|this, _, _, cx| {
                            crate::sandbox::copy(cx, crate::mcp::claude_add_command());
                            this.toast(ToastKind::Info, "Command copied: paste it in a terminal", None);
                            cx.notify();
                        }))),
                ),
        }
    }
}

/// A `git status --short` line as (what happened, path): `"?? notes.md"` is a new file.
pub(crate) fn file_change(line: &str) -> (&'static str, &str) {
    let (code, path) = (line.get(..2).unwrap_or(""), line.get(3..).unwrap_or(line));
    let what = match code {
        "??" => "new",
        _ if code.contains('U') => "conflict",
        _ if code.contains('D') => "deleted",
        _ if code.contains('R') => "renamed",
        _ if code.contains('A') => "added",
        _ => "modified",
    };
    (what, path)
}

/// What an agent asks or said last (`quoted`), on one line, with its `inline code` shown as code.
fn said_line(text: &str, quoted: bool) -> Stateful<Div> {
    let (plain, code) = ui::inline_code(text);
    if !quoted {
        return ui::truncated_code(plain, code);
    }
    let open = "“";
    let code = code.into_iter().map(|range| range.start + open.len()..range.end + open.len()).collect();
    ui::truncated_code(format!("{open}{plain}”"), code)
}

fn tool_icon(tool: Tool) -> IconName {
    match tool {
        Tool::Claude => IconName::Bot,
    }
}

/// Whether `dir` is in the main checkout at `main` rather than in one of its linked `worktrees`
/// (Claude Code keeps those inside it, in `.claude/worktrees`): the innermost checkout around a
/// folder is the one it belongs to.
fn in_main_checkout(dir: &Path, main: &Path, worktrees: &[ultira_git::Worktree]) -> bool {
    dir.starts_with(main) && !worktrees.iter().any(|w| !w.is_main && w.path.starts_with(main) && dir.starts_with(&w.path))
}

/// Screenshot demo: a few agents spread over the scanned projects.
pub(crate) fn demo_agents(hub: &Hub) -> Vec<Agent> {
    let now = SystemTime::now();
    let ago = |mins: u64| Some(now - Duration::from_secs(mins * 60));
    let project = |i: usize| hub.projects.get(i).map(|p| p.path.clone()).unwrap_or_else(|| Path::new("/tmp/demo").to_path_buf());
    let agent = |name: &str, cwd: std::path::PathBuf, branch: &str, state: State, status: &str, mins: u64| Agent {
        tool: Tool::Claude,
        session_id: name.into(),
        pid: None,
        cwd,
        name: Some(name.into()),
        state,
        status: status.into(),
        waiting_for: (state == State::NeedsInput).then(|| "permission prompt".into()),
        surface: Surface::Desktop { session: Some("local_demo".into()) },
        started: ago(mins + 30),
        last_activity: ago(mins),
        branch: Some(branch.into()),
        dirty_files: Some(if state == State::Done { 3 } else { 0 }),
        ahead: Some(0),
        pending: (state == State::NeedsInput).then(|| "to run `cargo test -p shipper`".into()),
        last_message: Some("Found where the log lines get dropped. Checking how it is tested.".into()),
        steps: Vec::new(),
        usage: Some(ultira_agents::Usage { input: 1_200, cache_write: 48_000, cache_read: 1_400_000 + mins * 9_000, output: 21_000, context: 64_000 }),
        counting: false,
        open_calls: Vec::new(),
    };
    vec![
        agent("Fix HAProxy log shipping", project(0).join(".claude/worktrees/haproxy-logs"), "FFMTF-1531-haproxy-logs", State::NeedsInput, "requires_action", 2),
        agent("Registry credentials rotation", project(1), "FFMTF-1530-rotate", State::Stalled, "busy", 24),
        agent("Register VUFRAOIT", project(2), "FFMTF-1523-register", State::Working, "busy", 1),
        agent("Worktree workflow docs", project(3), "main", State::Idle, "idle", 45),
        agent("Inventory resync job", project(4), "FFMTF-1523-resync", State::Done, "ended", 90),
    ]
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use ultira_agents::{Agent, State, Surface, Tool};

    use ultira_git::Upstream;

    use super::{AgentCounts, AgentFilter, in_main_checkout, sync_words};

    #[test]
    fn says_on_the_server_only_for_a_pushed_branch() {
        let level = Upstream::Tracking { ahead: 0, behind: 0 };
        assert_eq!(sync_words(Some(&level), 0, 0), (None, Some("Nothing uncommitted or unpushed: it's all on the server.".into())));
        // A fresh agent branch: no upstream, nothing of its own.
        let (heading, line) = sync_words(Some(&Upstream::NeverPushed), 0, 0);
        assert_eq!((heading, line.as_deref()), (None, Some("No changes yet · the branch is local only, never pushed.")));
        assert_eq!(sync_words(Some(&Upstream::NeverPushed), 0, 2).0.as_deref(), Some("2 commits only on this machine: never pushed"));
        // Pushed by the agent without -u: on the server, under its name.
        let untracked = Upstream::Untracked("origin/agent2".into());
        assert_eq!(sync_words(Some(&untracked), 0, 0).1.as_deref(), Some("Nothing uncommitted or unpushed: it's on the server as origin/agent2, pushed without tracking it."));
        assert_eq!(sync_words(Some(&untracked), 0, 1).0.as_deref(), Some("1 commit origin/agent2 doesn't have"));
        assert!(sync_words(Some(&Upstream::Gone), 0, 0).1.unwrap().contains("remote branch was deleted"));
        assert_eq!(sync_words(Some(&Upstream::NoRemote), 0, 3).0.as_deref(), Some("3 commits of its own · this project has no remote"));
        assert_eq!(sync_words(Some(&Upstream::Tracking { ahead: 1, behind: 0 }), 0, 1).0.as_deref(), Some("1 unpushed commit"));
        for upstream in [Some(Upstream::NeverPushed), Some(untracked), Some(Upstream::NoRemote), Some(Upstream::Gone), Some(Upstream::Detached), None] {
            for (files, commits) in [(0, 0), (2, 0), (0, 1)] {
                let (heading, line) = sync_words(upstream.as_ref(), files, commits);
                let said = format!("{heading:?} {line:?}");
                assert!(!said.contains("all on the server"), "{upstream:?}: {said}");
            }
        }
    }

    #[test]
    fn every_count_says_the_same_about_who_needs_you() {
        let agent = |state: State| Agent {
            tool: Tool::Claude,
            session_id: format!("{state:?}"),
            pid: None,
            cwd: "/p/app".into(),
            name: None,
            state,
            status: String::new(),
            waiting_for: None,
            surface: Surface::Cli,
            started: None,
            last_activity: None,
            branch: None,
            dirty_files: None,
            ahead: None,
            pending: None,
            last_message: None,
            steps: Vec::new(),
            usage: None,
            counting: false,
            open_calls: Vec::new(),
        };
        let agents = [agent(State::NeedsInput), agent(State::YourTurn), agent(State::Stalled), agent(State::Working), agent(State::Done)];
        let counts = AgentCounts::of(&agents);
        assert_eq!((counts.get(AgentFilter::All), counts.get(AgentFilter::NeedsYou), counts.get(AgentFilter::Idle)), (5, 3, 0));
        assert_eq!(counts.summary(), "3 need you (1 stalled) · 1 working · 1 ended");
        assert_eq!(AgentCounts::of(&agents[..1]).summary(), "1 needs you");
        assert_eq!(AgentCounts::default().summary(), "none running");
    }

    #[test]
    fn status_lines_read_as_words() {
        assert_eq!(super::file_change("?? notes/"), ("new", "notes/"));
        assert_eq!(super::file_change(" M src/a.rs"), ("modified", "src/a.rs"));
        assert_eq!(super::file_change("D  old.rs"), ("deleted", "old.rs"));
        assert_eq!(super::file_change("R  a.rs -> b.rs"), ("renamed", "a.rs -> b.rs"));
    }

    #[test]
    fn worktrees_inside_the_main_checkout_are_not_part_of_it() {
        let wt = |path: &str, is_main| ultira_git::Worktree { path: PathBuf::from(path), branch: None, is_main, dirty_files: 0, missing: false, detached_at: None };
        let worktrees = [wt("/p/app", true), wt("/p/app/.claude/worktrees/x", false), wt("/p/app.worktrees/y", false)];
        let main = Path::new("/p/app");
        assert!(in_main_checkout(Path::new("/p/app"), main, &worktrees));
        assert!(in_main_checkout(Path::new("/p/app/src/deep"), main, &worktrees));
        assert!(in_main_checkout(Path::new("/p/app/.claude"), main, &worktrees));
        assert!(!in_main_checkout(Path::new("/p/app/.claude/worktrees/x/src"), main, &worktrees));
        assert!(!in_main_checkout(Path::new("/p/app.worktrees/y"), main, &worktrees));
        assert!(!in_main_checkout(Path::new("/p/application"), main, &worktrees));
    }
}
