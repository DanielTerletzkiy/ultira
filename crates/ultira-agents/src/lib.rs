//! Which AI coding agents are running where, and what they are doing.
//!
//! Every agent tool (Claude Code today; Codex, Cursor, … later) is a [`Source`] that knows how to
//! find its running sessions and which folders change when they do. Everything above this crate
//! only sees [`Agent`], never a particular tool.

mod claude;
mod focus;
mod launch;
mod transcript;

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

pub use claude::ClaudeCode;

/// The status of a session whose folder was removed (with its worktree) while it was open.
pub const FOLDER_GONE: &str = "worktree removed";

/// Idle with uncommitted changes for this long counts as stalled.
pub const FORGOTTEN_AFTER: Duration = Duration::from_secs(24 * 60 * 60);
pub use focus::{Focused, focus};
pub use launch::{Start, Started, Target, Terminal, open_terminal, resume, start};
pub use transcript::{Step, StepKind, Usage};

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
    /// The session ended (process gone); what it left behind is in `dirty_files` / `ahead`.
    Done,
}

impl State {
    pub fn label(self) -> &'static str {
        match self {
            State::NeedsInput => "Needs you",
            State::Stalled => "Stalled",
            State::Working => "Working",
            State::Idle => "Idle",
            State::Done => "Done",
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
    /// The tool's own word for the state (`busy`, `requires_action`, …); [`Agent::doing`] says
    /// it in plain words.
    pub status: String,
    pub surface: Surface,
    pub started: Option<SystemTime>,
    /// Last sign of life: a status change or a transcript write.
    pub last_activity: Option<SystemTime>,
    /// Branch checked out in `cwd`.
    pub branch: Option<String>,
    /// Uncommitted files in `cwd` (`None` when not a git checkout).
    pub dirty_files: Option<usize>,
    /// Commits not pushed to the upstream (`None` without upstream).
    pub ahead: Option<u32>,
    /// A tool call still waiting for its result, as the rest of "Asks …": "to run `go test ./...`"
    /// or the question it puts to you (from the transcript).
    pub pending: Option<String>,
    /// The last thing the agent wrote, one line.
    pub last_message: Option<String>,
    /// The last few things it did, oldest first (from the transcript).
    pub steps: Vec<Step>,
    /// Tokens its replies used; `None` when the transcript records none.
    pub usage: Option<Usage>,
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

    /// What a waiting agent asks for, when its transcript says: "Asks to run `go test ./...`".
    pub fn ask(&self) -> Option<String> {
        self.pending.as_ref().filter(|_| self.state == State::NeedsInput).map(|p| format!("Asks {p}"))
    }

    /// The state in plain words, for tooltips: the one place the tool's own statuses
    /// (`requires_action`, `busy`, …) turn into something a person reads.
    pub fn doing(&self) -> String {
        match self.state {
            State::NeedsInput => "Waiting for your input".into(),
            State::Stalled if self.status == "idle" => "Left idle for a day on uncommitted changes".into(),
            State::Stalled => "Said it's working, but nothing happened for a while: may be stuck".into(),
            State::Working => "Working".into(),
            State::Idle => "Finished its turn, waiting for your next message".into(),
            State::Done if self.status == FOLDER_GONE && self.pid.is_some_and(alive) => "Its worktree was removed; the session is still open".into(),
            State::Done if self.status == FOLDER_GONE => "Ended: its worktree was removed".into(),
            State::Done => "Session ended".into(),
        }
    }

    /// A command that picks the conversation up again in a terminal.
    pub fn resume_command(&self) -> String {
        self.tool.resume_command(&self.cwd, &self.session_id)
    }

    /// Display title: the session name, else the folder.
    pub fn title(&self) -> String {
        self.name.clone().unwrap_or_else(|| self.cwd.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
    }

    /// Applies the stalled rules: working but silent for longer than `after`, or idle for a day
    /// with uncommitted work in its own worktree (an agent that was left behind mid-task; in a
    /// main checkout the changes are as likely yours).
    fn check_stalled(&mut self, after: Duration, now: SystemTime) {
        let silent_for = |d: Duration| self.last_activity.and_then(|at| now.duration_since(at).ok()).is_some_and(|s| s > d);
        let forgotten = self.state == State::Idle
            && self.dirty_files.unwrap_or(0) > 0
            && silent_for(FORGOTTEN_AFTER)
            && ultira_git::is_linked_worktree(&self.cwd);
        if (self.state == State::Working && silent_for(after)) || forgotten {
            self.state = State::Stalled;
        }
    }

    /// Fills `dirty_files` / `ahead` from one cheap, lock-free `git status` in `cwd`.
    pub fn read_worktree(&mut self) {
        match ultira_git::quick_status(&self.cwd) {
            Some((dirty, ahead)) => {
                self.dirty_files = Some(dirty);
                self.ahead = ahead;
            }
            None => {
                self.dirty_files = None;
                self.ahead = None;
            }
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
    /// Ends a running session's process, as closing its terminal would; its transcript stays.
    fn end(&self, agent: &Agent) -> Result<(), String>;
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
            agent.read_worktree();
            agent.check_stalled(stalled_after, now);
        }
        agents.sort_by(|a, b| a.state.cmp(&b.state).then(b.last_activity.cmp(&a.last_activity)));
        agents
    }

    /// Ends a running session; refuses when its process isn't that session's any more.
    pub fn end(&self, agent: &Agent) -> Result<(), String> {
        self.sources.iter().find(|s| s.tool() == agent.tool).ok_or("its tool isn't watched")?.end(agent)
    }
}

/// Whether a process is still running (unix: signal 0). Elsewhere assume it is.
pub fn alive(pid: u32) -> bool {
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

/// When a process started, to the second (unix: from `ps`).
pub(crate) fn started(pid: u32) -> Option<SystemTime> {
    let out = std::process::Command::new("/bin/ps").args(["-o", "etime=", "-p", &pid.to_string()]).output().ok()?;
    SystemTime::now().checked_sub(elapsed(String::from_utf8_lossy(&out.stdout).trim())?)
}

/// `ps`'s elapsed time: `[[dd-]hh:]mm:ss`.
fn elapsed(etime: &str) -> Option<Duration> {
    let (days, clock) = match etime.split_once('-') {
        Some((days, clock)) => (days.parse::<u64>().ok()?, clock),
        None => (0, etime),
    };
    let secs = clock.split(':').try_fold(0, |secs: u64, part| Some(secs * 60 + part.parse::<u64>().ok()?))?;
    Some(Duration::from_secs(days * 86_400 + secs))
}

/// Asks a process to quit (unix: SIGTERM), unless it is an app's own executable: quitting that
/// would take the app's other sessions with it.
pub(crate) fn terminate(pid: u32) -> Result<(), String> {
    #[cfg(unix)]
    {
        let command = std::process::Command::new("/bin/ps").args(["-o", "command=", "-p", &pid.to_string()]).output().map_err(|e| e.to_string())?;
        if String::from_utf8_lossy(&command.stdout).contains(".app/Contents/MacOS/") {
            return Err("it runs as part of an app: close it there".into());
        }
        let pid = i32::try_from(pid).map_err(|e| e.to_string())?;
        // SAFETY: only sends a signal; no memory is shared.
        if unsafe { libc::kill(pid, libc::SIGTERM) } == 0 {
            return Ok(());
        }
        let err = std::io::Error::last_os_error();
        // Gone meanwhile: ended all the same.
        if err.raw_os_error() == Some(libc::ESRCH) { Ok(()) } else { Err(err.to_string()) }
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        Err("ending sessions isn't supported here".into())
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
            dirty_files: Some(0),
            ahead: None,
            pending: None,
            last_message: None,
            steps: Vec::new(),
            usage: None,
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
        // Left idle for two days in the middle of uncommitted work, in its own worktree…
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join(".git"), "gitdir: /repo/.git/worktrees/agent\n").unwrap();
        let mut forgotten = agent(State::Idle, Duration::from_secs(2 * 86_400));
        forgotten.cwd = tmp.path().to_path_buf();
        forgotten.dirty_files = Some(3);
        forgotten.check_stalled(ten, SystemTime::now());
        assert_eq!(forgotten.state, State::Stalled);
        // …but not in a main checkout, where the changes may well be yours.
        let mut main = agent(State::Idle, Duration::from_secs(2 * 86_400));
        main.dirty_files = Some(3);
        main.check_stalled(ten, SystemTime::now());
        assert_eq!(main.state, State::Idle);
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
    fn only_a_waiting_agent_asks() {
        let mut a = agent(State::Working, Duration::ZERO);
        a.pending = Some("to run `go test ./...`".into());
        assert_eq!(a.ask(), None);
        a.state = State::NeedsInput;
        assert_eq!(a.ask().as_deref(), Some("Asks to run `go test ./...`"));
        assert_eq!(a.doing(), "Waiting for your input");
    }

    #[test]
    fn this_process_is_alive() {
        assert!(alive(std::process::id()));
    }

    #[test]
    fn elapsed_times_read_like_ps_writes_them() {
        let secs = |etime| elapsed(etime).map(|d| d.as_secs());
        assert_eq!([secs("00:07"), secs("05:07"), secs("01:02:03"), secs("2-01:02:03")], [Some(7), Some(307), Some(3723), Some(2 * 86_400 + 3723)]);
        assert_eq!([secs(""), secs("1-"), secs("x:01")], [None, None, None]);
        let me = started(std::process::id()).unwrap();
        assert!(me <= SystemTime::now());
    }
}
