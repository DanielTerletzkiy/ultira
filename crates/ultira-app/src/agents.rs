//! Running AI agents next to tickets, projects and pull requests: which agent works where,
//! which need you, which stalled. Discovery lives in `ultira-agents`; this module keeps the
//! list fresh (file watching + a slow timer for the stalled rule) and renders it.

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
use crate::theme::{AMBER, GREEN, RED, TEXT_FAINT, c};
use crate::ui::{self, TooltipText};

const TICK: Duration = Duration::from_secs(2);
/// Re-evaluate even without file changes, so "stalled" appears on time.
const REFRESH_EVERY: Duration = Duration::from_secs(20);
pub(crate) const STALLED_CHOICES: &[u32] = &[5, 10, 15, 30, 60];
pub(crate) const LAUNCH_CHOICES: &[(&str, &str)] = &[("desktop", "Desktop app"), ("cli", "Terminal (CLI)")];
pub(crate) const TERMINALS: &[(&str, &str)] = &[("iterm2", "iTerm2"), ("terminal", "Terminal"), ("ghostty", "Ghostty"), ("warp", "Warp"), ("wezterm", "WezTerm")];
const HOME_ROWS: usize = 6;

pub struct AgentWatch {
    _watcher: Option<notify::RecommendedWatcher>,
}

pub(crate) fn state_hex(state: State) -> u32 {
    match state {
        State::NeedsInput => AMBER,
        State::Stalled => RED,
        State::Working => GREEN,
        State::Idle => TEXT_FAINT,
    }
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
        let sources = self.agent_sources.clone();
        let stalled = Duration::from_secs(u64::from(self.config.agents.stalled_minutes.max(1)) * 60);
        self.background(cx, move || sources.list(stalled), |this, agents, cx| {
            if this.agents != agents {
                this.agents = agents;
                cx.notify();
            }
        });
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
        self.agents.iter().filter(|a| a.issue_key().as_deref() == Some(key)).collect()
    }

    pub(crate) fn agents_for_project(&self, index: usize) -> Vec<&Agent> {
        self.agents.iter().filter(|a| self.agent_project(a) == Some(index)).collect()
    }

    pub(crate) fn agents_needing_you(&self) -> Vec<&Agent> {
        self.agents.iter().filter(|a| matches!(a.state, State::NeedsInput | State::Stalled)).collect()
    }

    /// Brings the agent's session to the front where possible, else shows where it works.
    pub(crate) fn open_agent(&mut self, agent: &Agent, cx: &mut Context<Self>) {
        if let Some(url) = agent.open_url() {
            cx.open_url(&url);
        } else if let Some(key) = agent.issue_key() {
            self.open_ticket(key, cx);
        } else if let Some(index) = self.agent_project(agent) {
            self.set_view(View::Projects, cx);
            self.open_project(index, cx);
        }
    }

    /// "project · worktree or branch" under an agent's title.
    fn agent_place(&self, agent: &Agent) -> String {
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
        let since = agent.last_activity.map(crate::tickets::ago_time).unwrap_or_default();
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
                    .child(div().text_size(px(12.)).text_color(c(TEXT_FAINT)).child(since)),
            )
    }

    fn agent_counts(agents: &[&Agent]) -> String {
        let count = |s: State| agents.iter().filter(|a| a.state == s).count();
        let mut parts = Vec::new();
        for state in [State::NeedsInput, State::Stalled, State::Working, State::Idle] {
            let n = count(state);
            if n > 0 {
                parts.push(format!("{n} {}", state.label().to_lowercase()));
            }
        }
        if parts.is_empty() { "none running".into() } else { parts.join(" · ") }
    }

    /// Home: every running agent, most urgent first.
    pub(crate) fn render_home_agents(&self, cx: &mut Context<Self>) -> AnyElement {
        let all: Vec<&Agent> = self.agents.iter().collect();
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
            .into_any_element()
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
                "A working agent that hasn't written anything for this long is marked stalled. Agents waiting for an answer or a permission count as needing you right away.",
            ))
    }
}

fn tool_icon(tool: Tool) -> IconName {
    match tool {
        Tool::Claude => IconName::Bot,
    }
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
    };
    vec![
        agent("Fix HAProxy log shipping", project(0).join(".claude/worktrees/haproxy-logs"), "FFMTF-1531-haproxy-logs", State::NeedsInput, "requires_action", 2),
        agent("Registry credentials rotation", project(1), "FFMTF-1530-rotate", State::Stalled, "busy", 24),
        agent("Register VUFRAOIT", project(2), "FFMTF-1523-register", State::Working, "busy", 1),
        agent("Worktree workflow docs", project(3), "main", State::Idle, "idle", 45),
    ]
}

