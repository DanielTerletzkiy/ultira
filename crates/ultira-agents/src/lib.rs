//! Which AI coding agents are running where, and what they are doing.
//!
//! Every agent tool (Claude Code today; Codex, Cursor, … later) is a [`Source`] that knows how to
//! find its running sessions and which folders change when they do. Everything above this crate
//! only sees [`Agent`], never a particular tool.

mod claude;
mod launch;

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

pub use claude::ClaudeCode;
pub use launch::{Start, Started, Target, Terminal, start};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Tool {
    Claude,
}

impl Tool {
    pub fn name(self) -> &'static str {
        match self {
            Tool::Claude => "Claude",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum State {
    /// Waiting for you: a permission prompt, a question, a blocked tool.
    NeedsInput,
    /// Said it's working but nothing happened for longer than the stalled threshold.
    Stalled,
    Working,
    /// Finished its turn; the session is still open.
    Idle,
}

impl State {
    pub fn label(self) -> &'static str {
        match self {
            State::NeedsInput => "Needs you",
            State::Stalled => "Stalled",
            State::Working => "Working",
            State::Idle => "Idle",
        }
    }
}

/// Where the session lives, which decides how to bring it to the front.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Surface {
    /// A desktop app session, with the app's own id for deep links.
    Desktop { session: Option<String> },
    /// A terminal session.
    Cli,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Agent {
    pub tool: Tool,
    pub session_id: String,
    pub pid: Option<u32>,
    /// Working directory: a project, a subfolder or a worktree.
    pub cwd: PathBuf,
    /// Session title, when the tool has one.
    pub name: Option<String>,
    pub state: State,
    /// The tool's own word for the state (`busy`, `requires_action`, …), for tooltips.
    pub status: String,
    pub surface: Surface,
    pub started: Option<SystemTime>,
    /// Last sign of life: a status change or a transcript write.
    pub last_activity: Option<SystemTime>,
    /// Branch checked out in `cwd`.
    pub branch: Option<String>,
}

impl Agent {
    /// The Jira ticket the agent works on: from its branch, else from its session title.
    pub fn issue_key(&self) -> Option<String> {
        self.branch.as_deref().and_then(ultira_git::issue_key).or_else(|| self.name.as_deref().and_then(ultira_git::issue_key))
    }

    /// A link that brings the session to the front, when the tool offers one.
    pub fn open_url(&self) -> Option<String> {
        match (&self.tool, &self.surface) {
            (Tool::Claude, Surface::Desktop { session: Some(id) }) => Some(format!("claude://code/continue?session={id}")),
            _ => None,
        }
    }

    /// Display title: the session name, else the folder.
    pub fn title(&self) -> String {
        self.name.clone().unwrap_or_else(|| self.cwd.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
    }

    /// Applies the stalled rule: working, but silent for longer than `after`.
    fn check_stalled(&mut self, after: Duration, now: SystemTime) {
        let silent = self.last_activity.and_then(|at| now.duration_since(at).ok()).is_some_and(|d| d > after);
        if self.state == State::Working && silent {
            self.state = State::Stalled;
        }
    }
}

/// One agent tool's view of its running sessions.
pub trait Source: Send + Sync {
    fn tool(&self) -> Tool;
    /// Folders whose changes mean the agents changed (watched by the app).
    fn watch_paths(&self) -> Vec<PathBuf>;
    /// Running sessions; never fails, a broken store just yields nothing.
    fn agents(&self) -> Vec<Agent>;
}

/// All agent tools installed on this machine.
pub struct Agents {
    sources: Vec<Box<dyn Source>>,
}

impl Agents {
    /// Every tool found in its default location.
    pub fn detect() -> Self {
        let mut sources: Vec<Box<dyn Source>> = Vec::new();
        if let Some(claude) = ClaudeCode::detect() {
            sources.push(Box::new(claude));
        }
        Agents { sources }
    }

    pub fn with(sources: Vec<Box<dyn Source>>) -> Self {
        Agents { sources }
    }

    pub fn is_empty(&self) -> bool {
        self.sources.is_empty()
    }

    pub fn tools(&self) -> Vec<Tool> {
        self.sources.iter().map(|s| s.tool()).collect()
    }

    pub fn watch_paths(&self) -> Vec<PathBuf> {
        self.sources.iter().flat_map(|s| s.watch_paths()).collect()
    }

    /// Running agents, most urgent first (needs you, stalled, working, idle), then most recent.
    pub fn list(&self, stalled_after: Duration) -> Vec<Agent> {
        let now = SystemTime::now();
        let mut agents: Vec<Agent> = self.sources.iter().flat_map(|s| s.agents()).collect();
        for agent in &mut agents {
            agent.check_stalled(stalled_after, now);
        }
        agents.sort_by(|a, b| a.state.cmp(&b.state).then(b.last_activity.cmp(&a.last_activity)));
        agents
    }
}

/// Whether a process is still running (unix: signal 0). Elsewhere assume it is.
pub(crate) fn alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        let Ok(pid) = i32::try_from(pid) else { return false };
        // SAFETY: signal 0 only checks that the process exists and may be signalled.
        let rc = unsafe { libc::kill(pid, 0) };
        rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        true
    }
}

pub(crate) fn millis(ms: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_millis(ms)
}

pub(crate) fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(state: State, idle_for: Duration) -> Agent {
        Agent {
            tool: Tool::Claude,
            session_id: "s".into(),
            pid: None,
            cwd: "/p/app".into(),
            name: None,
            state,
            status: String::new(),
            surface: Surface::Cli,
            started: None,
            last_activity: Some(SystemTime::now() - idle_for),
            branch: Some("feature/ABC-12-thing".into()),
        }
    }

    #[test]
    fn only_silent_working_agents_stall() {
        let ten = Duration::from_secs(600);
        let mut busy = agent(State::Working, Duration::from_secs(900));
        busy.check_stalled(ten, SystemTime::now());
        assert_eq!(busy.state, State::Stalled);
        let mut fresh = agent(State::Working, Duration::from_secs(60));
        fresh.check_stalled(ten, SystemTime::now());
        assert_eq!(fresh.state, State::Working);
        let mut idle = agent(State::Idle, Duration::from_secs(9000));
        idle.check_stalled(ten, SystemTime::now());
        assert_eq!(idle.state, State::Idle);
    }

    #[test]
    fn ticket_from_branch_then_title() {
        let mut a = agent(State::Idle, Duration::ZERO);
        assert_eq!(a.issue_key().as_deref(), Some("ABC-12"));
        a.branch = Some("main".into());
        a.name = Some("Local build testing FFMWHG-6304".into());
        assert_eq!(a.issue_key().as_deref(), Some("FFMWHG-6304"));
        assert_eq!(a.title(), "Local build testing FFMWHG-6304");
    }

    #[test]
    fn this_process_is_alive() {
        assert!(alive(std::process::id()));
    }
}
