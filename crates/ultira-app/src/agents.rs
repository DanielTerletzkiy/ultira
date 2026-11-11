//! Running AI agents next to tickets, projects and pull requests: which agent works where,
//! which need you, which stalled. Discovery lives in `ultira-agents`; this module keeps the
//! list fresh (file watching + a slow timer for the stalled rule) and renders it.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use gpui_kit::assets::IconName;
use gpui_kit::component::{StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use notify::{RecursiveMode, Watcher};
use ultira_agents::{Agent, State, Surface, Tool};

use crate::hub::{Hub, View};
use crate::notify::Link;
use crate::theme::{AMBER, BLUE, GREEN, RED, TEXT_FAINT, c};
use crate::toast::ToastKind;
use crate::ui::{self, TooltipText};

const TICK: Duration = Duration::from_secs(2);
/// Re-evaluate even without file changes, so "stalled" appears on time.
const REFRESH_EVERY: Duration = Duration::from_secs(20);
pub(crate) const STALLED_CHOICES: &[u32] = &[5, 10, 15, 30, 60];
pub(crate) const LAUNCH_CHOICES: &[(&str, &str)] = &[("desktop", "Desktop app"), ("cli", "Terminal (CLI)")];
pub(crate) const TERMINALS: &[(&str, &str)] = &[("iterm2", "iTerm2"), ("terminal", "Terminal"), ("ghostty", "Ghostty"), ("warp", "Warp"), ("wezterm", "WezTerm")];
pub(crate) const NOTIFY_CHOICES: &[(&str, &str)] = &[("off", "Off"), ("cli", "Terminal agents"), ("all", "All agents")];
const HOME_ROWS: usize = 6;
/// Ended sessions stay listed (as Done) this long, so you see what they left behind.
const DONE_KEPT: Duration = Duration::from_secs(24 * 60 * 60);
/// A finished turn is only worth a notification after working at least this long.
const LONG_TURN: Duration = Duration::from_secs(120);

pub struct AgentWatch {
    _watcher: Option<notify::RecommendedWatcher>,
}

pub(crate) fn state_hex(state: State) -> u32 {
    match state {
        State::NeedsInput => AMBER,
        State::Stalled => RED,
        State::Working => GREEN,
        State::Idle => TEXT_FAINT,
        State::Done => BLUE,
    }
}

/// The status of a session whose folder was removed (with its worktree) while it was open.
const FOLDER_GONE: &str = "worktree removed";

/// What an agent leaves behind in its checkout, worst first.
pub(crate) fn outcome(agent: &Agent) -> Option<(String, u32)> {
    if agent.status == FOLDER_GONE {
        return Some((FOLDER_GONE.into(), TEXT_FAINT));
    }
    match (agent.dirty_files, agent.ahead) {
        (Some(n), _) if n > 0 => Some((format!("{n} uncommitted"), AMBER)),
        (_, Some(n)) if n > 0 => Some((format!("{n} unpushed"), AMBER)),
        (Some(_), Some(_)) => Some(("pushed".into(), GREEN)),
        (Some(_), None) if agent.state == State::Done => Some(("clean".into(), TEXT_FAINT)),
        _ => None,
    }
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
                if changed.swap(false, Ordering::Relaxed) || last.elapsed() >= REFRESH_EVERY {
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
        self.background(
            cx,
            move || {
                // Ended sessions' checkouts keep changing (you commit, push): re-read them too.
                let ended: Vec<Agent> = ended
                    .into_iter()
                    .map(|mut a| {
                        a.read_worktree();
                        a
                    })
                    .collect();
                // A session whose folder went away (its worktree was removed) has nothing left
                // to work in, even while it stays open.
                let (live, gone) = sources.list(stalled).into_iter().partition(|a| a.cwd.exists());
                (live, gone, ended)
            },
            |this, (live, gone, ended), cx| {
                this.agent_tracking.refreshing = false;
                let agents = this.merge_agents(live, gone, ended);
                this.notify_agent_changes(&agents, cx);
                if this.agents != agents {
                    this.agents = agents;
                    cx.notify();
                }
                if std::mem::take(&mut this.agent_tracking.again) {
                    this.refresh_agents(cx);
                }
            },
        );
    }

    /// Live sessions, then sessions that ended within a day (newest first). A session that
    /// vanished since the last refresh, or lost its folder (`gone`), becomes Done.
    fn merge_agents(&self, live: Vec<Agent>, gone: Vec<Agent>, ended: Vec<Agent>) -> Vec<Agent> {
        let now = SystemTime::now();
        let gone_ids: std::collections::HashSet<String> = gone.iter().map(|a| a.session_id.clone()).collect();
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
            if prev.pid.is_some_and(ultira_agents::alive) {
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
            .filter(|a| !live_pid(a.pid) && a.pid.is_some_and(ultira_agents::alive))
            .cloned()
            .collect();
        let live: Vec<Agent> = live.into_iter().chain(missing).collect();
        let mut seen = std::collections::HashSet::new();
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
        let mode = self.config.agents.notify.clone();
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
            if before.state == agent.state {
                continue;
            }
            let wanted = match mode.as_str() {
                "all" => true,
                "cli" => agent.surface == Surface::Cli,
                _ => false,
            };
            if !wanted || !self.config.notifications {
                continue;
            }
            let tool = agent.tool.name();
            let title = match agent.state {
                State::NeedsInput => Some(format!("{tool} needs you")),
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
                notes.push(SystemNotification {
                    tag: Link::Agent(id.clone()).tag().into(),
                    title: title.into(),
                    body: format!("{}\n{}", agent.title(), self.agent_place(agent)).into(),
                    actions: Vec::new(),
                });
            }
        }
        for note in notes {
            crate::sandbox::notify(cx, note);
        }
    }

    /// Hides an ended, idle or stalled agent until it does something new. A live one stays in
    /// `agents`, so its checkout is still kept safe from switches and removals.
    pub(crate) fn dismiss_agent(&mut self, agent: &Agent, cx: &mut Context<Self>) {
        self.agent_tracking.dismissed.insert(agent.session_id.clone(), agent.last_activity);
        self.agents.retain(|a| a.session_id != agent.session_id || a.state != State::Done);
        cx.notify();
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
        // Done sessions are history, never "needs you".
        self.shown_agents().filter(|a| matches!(a.state, State::NeedsInput | State::Stalled)).collect()
    }

    /// Brings the agent's session to the front where possible, else shows where it works.
    pub(crate) fn open_agent(&mut self, agent: &Agent, cx: &mut Context<Self>) {
        if let Some(url) = agent.open_url() {
            crate::sandbox::open_url(cx, &url);
        } else if let Some(key) = agent.issue_key() {
            self.open_ticket(key, cx);
        } else if let Some(index) = self.agent_project(agent) {
            self.set_view(View::Projects, cx);
            self.open_project(index, cx);
        }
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

    pub(crate) fn agent_row(&self, id: impl Into<ElementId>, agent: &Agent, cx: &mut Context<Self>) -> Stateful<Div> {
        let hex = state_hex(agent.state);
        let target = agent.clone();
        let session = agent.session_id.clone();
        let dismissed = agent.clone();
        let done = agent.state == State::Done;
        let dismissable = matches!(agent.state, State::Done | State::Idle | State::Stalled);
        let since = agent.last_activity.map(crate::tickets::ago_time).unwrap_or_default();
        let left = outcome(agent).filter(|_| matches!(agent.state, State::Done | State::Idle | State::Stalled));
        let how = match &agent.surface {
            Surface::Desktop { .. } => "desktop app",
            Surface::Cli => "terminal",
        };
        let tooltip = match agent.open_url() {
            Some(_) => format!("Open in the {} {how} · status \"{}\"", agent.tool.name(), agent.status),
            None => format!("{} in a {how} · status \"{}\"", agent.tool.name(), agent.status),
        };
        ui::table_row(id, false)
            .min_h(px(54.))
            .tooltip_text(tooltip)
            .on_click(cx.listener(move |this, _, _, cx| this.open_agent(&target, cx)))
            .child(ui::icon_tile(tool_icon(agent.tool), hex, 32.))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_size(px(15.)).font_medium().truncate().child(agent.title()))
                    .child(div().text_size(px(13.)).text_color(c(TEXT_FAINT)).truncate().child(self.agent_place(agent))),
            )
            .child(
                v_flex()
                    .flex_shrink_0()
                    .items_end()
                    .gap_0p5()
                    .child(ui::dot_pill(agent.state.label(), hex))
                    .child(
                        h_flex()
                            .gap_1p5()
                            .text_size(px(12.))
                            .when_some(left, |el, (text, hex)| el.child(div().text_color(c(hex)).child(text)).child(div().text_color(c(TEXT_FAINT)).child("·")))
                            .child(div().text_color(c(TEXT_FAINT)).child(since)),
                    ),
            )
            .when(dismissable, |el| {
                el.child(
                    ui::ghost_icon(SharedString::from(format!("dismiss-{session}")), IconName::X)
                        .tooltip_text(if done { "Remove from the list" } else { "Hide until it does something again" })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.dismiss_agent(&dismissed, cx);
                        })),
                )
            })
    }

    fn agent_counts(agents: &[&Agent]) -> String {
        let count = |s: State| agents.iter().filter(|a| a.state == s).count();
        let mut parts = Vec::new();
        for state in [State::NeedsInput, State::Stalled, State::Working, State::Idle, State::Done] {
            let n = count(state);
            if n > 0 {
                parts.push(format!("{n} {}", state.label().to_lowercase()));
            }
        }
        if parts.is_empty() { "none running".into() } else { parts.join(" · ") }
    }

    /// Home: every running agent, most urgent first.
    pub(crate) fn render_home_agents(&self, cx: &mut Context<Self>) -> AnyElement {
        let all: Vec<&Agent> = self.shown_agents().collect();
        let rows: Vec<AnyElement> =
            all.iter().take(HOME_ROWS).enumerate().map(|(i, a)| self.agent_row(("home-agent", i), a, cx).into_any_element()).collect();
        ui::card()
            .flex_shrink_0()
            .child(ui::card_header("Agents", Self::agent_counts(&all)))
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

    /// "3 finished worktrees can be cleaned up" → opens the first project that has one.
    fn cleanup_hint(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let cleanable = self.cleanable_worktrees();
        let (first, _) = cleanable.first().cloned()?;
        let projects: std::collections::BTreeSet<usize> = cleanable.iter().map(|(p, _)| *p).collect();
        let n = cleanable.len();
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
                .bg(c(crate::theme::SURFACE))
                .hover(|el| el.bg(c(crate::theme::HOVER)))
                .tooltip_text("Merged, remote branch deleted, or untouched for 30 days — and no changes left")
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_view(View::Projects, cx);
                    this.open_project(first, cx);
                }))
                .child(gpui_kit::component::Icon::new(IconName::Trash).size(px(14.)).text_color(c(GREEN)))
                .child(div().flex_1().text_size(px(13.)).child(format!(
                    "{n} finished worktree{} in {} project{} can be cleaned up",
                    if n == 1 { "" } else { "s" },
                    projects.len(),
                    if projects.len() == 1 { "" } else { "s" }
                )))
                .into_any_element(),
        )
    }

    /// Ticket and project pages: the agents working there. On a ticket, `can_start` adds the
    /// "Start agent" button.
    pub(crate) fn render_agents_panel(&self, id: &'static str, agents: Vec<&Agent>, can_start: bool, cx: &mut Context<Self>) -> AnyElement {
        let rows: Vec<AnyElement> = agents.iter().enumerate().map(|(i, a)| self.agent_row((id, i), a, cx).into_any_element()).collect();
        ui::card()
            .flex_shrink_0()
            .child(ui::card_header("Agents", Self::agent_counts(&agents)).when(can_start, |el| {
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
        surface: Surface::Desktop { session: Some("local_demo".into()) },
        started: ago(mins + 30),
        last_activity: ago(mins),
        branch: Some(branch.into()),
        dirty_files: Some(if state == State::Done { 3 } else { 0 }),
        ahead: Some(0),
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

    use super::in_main_checkout;

    #[test]
    fn worktrees_inside_the_main_checkout_are_not_part_of_it() {
        let wt = |path: &str, is_main| ultira_git::Worktree { path: PathBuf::from(path), branch: None, is_main, dirty_files: 0, missing: false };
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
