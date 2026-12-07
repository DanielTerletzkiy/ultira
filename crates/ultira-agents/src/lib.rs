//! Which AI coding agents are running where, and what they are doing.
//!
//! Every agent tool (Claude Code today; Codex, Cursor, … later) is a [`Source`] that knows how to
//! find its running sessions and which folders change when they do. Everything above this crate
//! only sees [`Agent`], never a particular tool.

mod answer;
mod claude;
mod focus;
mod launch;
mod transcript;

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

pub use answer::{Keys, Seat, can_type, seat, send, stop};
pub use claude::{ClaudeCode, call_key, describe_call};

/// The status of a session whose folder was removed (with its worktree) while it was open.
pub const FOLDER_GONE: &str = "worktree removed";

/// Idle with uncommitted changes for this long counts as stalled.
pub const FORGOTTEN_AFTER: Duration = Duration::from_secs(24 * 60 * 60);
pub use focus::{Focused, focus, terminal_apps};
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
    /// Finished its turn by asking you something ("Shall I go ahead?"): your reply is next.
    YourTurn,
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
            State::YourTurn => "Your turn",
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
    /// What a waiting session shows, in the tool's words (`permission prompt`, `input needed`),
    /// or `question` / `plan approval` for a prompt that asks more than yes or no.
    pub waiting_for: Option<String>,
    pub surface: Surface,
    pub started: Option<SystemTime>,
    /// Last sign of life: a status change or a transcript write (its own or a subagent's).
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
    /// Tokens its replies used; `None` when the transcript records none, or while `counting`.
    pub usage: Option<Usage>,
    /// A long transcript is still being read from its start (over a few refreshes): its tokens
    /// aren't known yet.
    pub counting: bool,
    /// [`call_key`]s of the tool calls without a result yet, to tell which permission request
    /// is still open.
    pub open_calls: Vec<u64>,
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

    /// What a waiting agent asks for, when its transcript says: "Asks to run `go test ./...`", or
    /// the question it ended its turn with: "Asks “Shall I go ahead?”".
    pub fn ask(&self) -> Option<String> {
        match self.state {
            State::NeedsInput => self.pending.as_ref().map(|p| format!("Asks {p}")),
            State::YourTurn => self.last_message.as_ref().map(|q| format!("Asks “{q}”")),
            _ => None,
        }
    }

    /// The state in plain words, for tooltips: the one place the tool's own statuses
    /// (`requires_action`, `busy`, …) turn into something a person reads.
    pub fn doing(&self) -> String {
        match self.state {
            State::NeedsInput => match self.waiting_for.as_deref() {
                Some("permission prompt") => "Waiting for your permission".into(),
                Some("input needed") => "Waiting for your answer".into(),
                Some("question") => "Waiting for you to pick an answer to its question".into(),
                Some("plan approval") => "Waiting for you to approve its plan".into(),
                Some(what) => format!("Waiting for you ({what})"),
                None => "Waiting for your input".into(),
            },
            State::YourTurn => "Asked you something and waits for your reply".into(),
            State::Stalled if self.status == "idle" => "Left idle for a day on uncommitted changes".into(),
            State::Stalled => "Said it's working, but nothing happened for a while: may be stuck".into(),
            State::Working => "Working".into(),
            State::Idle => "Finished its turn, waiting for your next message".into(),
            State::Done if self.status == FOLDER_GONE && self.pid.is_some_and(alive) => "Its worktree was removed; the session is still open".into(),
            State::Done if self.status == FOLDER_GONE => "Ended: its worktree was removed".into(),
            State::Done => "Session ended".into(),
        }
    }

    /// Why a stalled agent counts as stalled: how long it has been silent and the step it never
    /// finished ("No output for 25 min · stuck on: run `ssh db-1`"), or the uncommitted work it
    /// was left idle on.
    pub fn stalled_why(&self, now: SystemTime) -> Option<String> {
        if self.state != State::Stalled {
            return None;
        }
        let silent = self.last_activity.and_then(|at| now.duration_since(at).ok()).map(span).unwrap_or_else(|| "a while".into());
        if self.status == "idle" {
            let files = self.dirty_files.unwrap_or(0);
            return Some(format!("Idle for {silent} on {files} uncommitted file{}", if files == 1 { "" } else { "s" }));
        }
        Some(match self.pending.as_deref() {
            Some(step) => format!("No output for {silent} · stuck on: {}", step.strip_prefix("to ").unwrap_or(step)),
            None => format!("No output for {silent}"),
        })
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
    fn end(&self, agent: &Agent) -> Result<(), NotEnded>;
}

/// Why a session wasn't ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotEnded {
    pub why: String,
    /// The session is over already: its process exited, or its number runs another program now
    /// (it crashed and left its file). Nothing was signalled, and its entry can go.
    pub over: bool,
}

impl NotEnded {
    fn over(why: &str) -> Self {
        NotEnded { why: why.into(), over: true }
    }

    pub fn refused(why: impl Into<String>) -> Self {
        NotEnded { why: why.into(), over: false }
    }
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
    pub fn end(&self, agent: &Agent) -> Result<(), NotEnded> {
        self.sources.iter().find(|s| s.tool() == agent.tool).ok_or_else(|| NotEnded::refused("its tool isn't watched"))?.end(agent)
    }

    /// One running session as its tool sees it right now (without the worktree and stalled
    /// checks): to confirm what it shows before typing into it.
    pub fn fresh(&self, session_id: &str) -> Option<Agent> {
        self.sources.iter().flat_map(|s| s.agents()).find(|a| a.session_id == session_id)
    }
}

/// Whether the session's process still runs it: alive, and not a later program that got the
/// number of one that ended (see [`runs_session`]). Without its start to compare, the process
/// must at least still be Claude Code.
pub fn runs(agent: &Agent) -> bool {
    agent.pid.is_some_and(|pid| match agent.started {
        Some(at) => runs_session(pid, at),
        None => process(pid).is_some_and(|p| sandbox_standin(pid, &p) || claude_command(&p.command)),
    })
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

/// How much later than the session it registered a session's process may seem to have started:
/// the two clocks are read apart, and `ps` tells the start to the second.
const STARTED_SLACK: Duration = Duration::from_secs(2);

/// A running process as the system describes it.
pub(crate) struct Process {
    pub(crate) started: SystemTime,
    /// Its command line, as `ps` shows it.
    pub(crate) command: String,
}

/// The running process `pid`, if there is one. Its command line is only there for your own
/// processes; another user's comes back empty.
#[cfg(target_os = "macos")]
pub(crate) fn process(pid: u32) -> Option<Process> {
    let pid = i32::try_from(pid).ok()?;
    let size = std::mem::size_of::<libc::proc_bsdinfo>();
    // SAFETY: plain old data, all zeroes is a valid value.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    // SAFETY: the kernel writes at most `size` bytes into `info`.
    let read = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&mut info as *mut libc::proc_bsdinfo).cast(), size as i32) };
    if usize::try_from(read).ok() != Some(size) {
        return None;
    }
    let started = SystemTime::UNIX_EPOCH + Duration::from_secs(info.pbi_start_tvsec) + Duration::from_micros(info.pbi_start_tvusec);
    Some(Process { started, command: arguments(pid).unwrap_or_default() })
}

/// The process's arguments, as it was started with them (`KERN_PROCARGS2`: the argument count,
/// the executable's path, then the arguments, each ending in a NUL).
#[cfg(target_os = "macos")]
fn arguments(pid: i32) -> Option<String> {
    let mut name = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    let mut size: libc::size_t = 0;
    // SAFETY: asks for the size only; nothing is written but `size`.
    if unsafe { libc::sysctl(name.as_mut_ptr(), 3, std::ptr::null_mut(), &mut size, std::ptr::null_mut(), 0) } != 0 {
        return None;
    }
    let mut buffer = vec![0u8; size];
    // SAFETY: the kernel writes at most `size` bytes into `buffer` and says how many.
    if unsafe { libc::sysctl(name.as_mut_ptr(), 3, buffer.as_mut_ptr().cast(), &mut size, std::ptr::null_mut(), 0) } != 0 {
        return None;
    }
    buffer.truncate(size);
    let count = usize::try_from(i32::from_ne_bytes(buffer.get(..4)?.try_into().ok()?)).ok()?;
    let arguments = buffer[4..].split(|b| *b == 0).filter(|p| !p.is_empty()).skip(1).take(count);
    Some(arguments.map(String::from_utf8_lossy).collect::<Vec<_>>().join(" "))
}

/// The running process `pid`, if there is one (from `ps`, whose elapsed time doesn't depend on
/// the language the system speaks).
#[cfg(not(target_os = "macos"))]
pub(crate) fn process(pid: u32) -> Option<Process> {
    let out = std::process::Command::new("ps").args(["-o", "etime=,command=", "-p", &pid.to_string()]).output().ok()?;
    let line = String::from_utf8_lossy(&out.stdout);
    let (etime, command) = line.trim().split_once(char::is_whitespace)?;
    Some(Process { started: SystemTime::now().checked_sub(elapsed(etime)?)?, command: command.trim().to_string() })
}

/// Whether `pid` still runs the Claude Code session that registered itself at `registered` (its
/// `startedAt`): a session that crashed leaves its file behind, and the system may give its
/// number to any later process. Claude Code's own process started before its session did and
/// runs `claude` (or node running it).
pub(crate) fn runs_session(pid: u32, registered: SystemTime) -> bool {
    process(pid).is_some_and(|p| sandbox_standin(pid, &p) || (p.started <= registered + STARTED_SLACK && claude_command(&p.command)))
}

/// `claude …` (also `…/claude/versions/2.1.3`, the desktop app's), or node running its script.
fn claude_command(command: &str) -> bool {
    let command = command.to_lowercase();
    let program = command.split_whitespace().next().unwrap_or_default();
    command.contains("claude") || program.rsplit('/').next() == Some("node")
}

/// In a sandbox (scripts/sandbox, `ULTIRA_SANDBOX`), a sleeping stand-in it started for one of
/// its sessions: started with the sandbox, for a session it registered as older.
#[cfg(feature = "sandbox")]
fn sandbox_standin(pid: u32, process: &Process) -> bool {
    process.command.split_whitespace().next().is_some_and(|program| program.ends_with("sleep")) && sandbox_started(pid)
}

#[cfg(not(feature = "sandbox"))]
fn sandbox_standin(_: u32, _: &Process) -> bool {
    false
}

/// Whether a sandbox started `pid` as a session: its own (`pids.json`) or one the app
/// registered for "Start agent" (`agent-pids`).
#[cfg(feature = "sandbox")]
pub fn sandbox_started(pid: u32) -> bool {
    let Some(dir) = std::env::var_os("ULTIRA_SANDBOX").map(PathBuf::from) else { return false };
    let read = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap_or_default();
    let world: serde_json::Value = serde_json::from_str(&read("pids.json")).unwrap_or_default();
    world["agents"].as_object().is_some_and(|a| a.values().any(|v| v.as_u64() == Some(u64::from(pid)))) || read("agent-pids").split_whitespace().any(|l| l == pid.to_string())
}

#[cfg(not(feature = "sandbox"))]
pub fn sandbox_started(_: u32) -> bool {
    false
}

/// `ps`'s elapsed time: `[[dd-]hh:]mm:ss`.
#[cfg(any(test, not(target_os = "macos")))]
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
        if process(pid).is_some_and(|p| p.command.contains(".app/Contents/MacOS/")) {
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

/// "40 s", "25 min", "3 h", "2 days".
fn span(d: Duration) -> String {
    match d.as_secs() {
        s @ 0..60 => format!("{s} s"),
        s @ 60..3600 => format!("{} min", s / 60),
        s @ 3600..172_800 => format!("{} h", s / 3600),
        s => format!("{} days", s / 86_400),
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
            waiting_for: None,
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
            counting: false,
            open_calls: Vec::new(),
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
        a.waiting_for = Some("permission prompt".into());
        assert_eq!(a.doing(), "Waiting for your permission");
        // A turn that ended on a question asks it.
        a.state = State::YourTurn;
        a.last_message = Some("Shall I go ahead?".into());
        assert_eq!(a.ask().as_deref(), Some("Asks “Shall I go ahead?”"));
    }

    #[test]
    fn a_stalled_agent_says_why() {
        let now = SystemTime::now();
        let mut stuck = agent(State::Stalled, Duration::from_secs(25 * 60 + 5));
        stuck.status = "busy".into();
        stuck.pending = Some("to run `ssh db-1 'psql'`".into());
        assert_eq!(stuck.stalled_why(now).as_deref(), Some("No output for 25 min · stuck on: run `ssh db-1 'psql'`"));
        stuck.pending = None;
        assert_eq!(stuck.stalled_why(now).as_deref(), Some("No output for 25 min"));
        let mut forgotten = agent(State::Stalled, Duration::from_secs(2 * 86_400 + 60));
        forgotten.status = "idle".into();
        forgotten.dirty_files = Some(3);
        assert_eq!(forgotten.stalled_why(now).as_deref(), Some("Idle for 2 days on 3 uncommitted files"));
        assert_eq!(agent(State::Working, Duration::ZERO).stalled_why(now), None);
    }

    #[test]
    fn this_process_is_alive() {
        assert!(alive(std::process::id()));
    }

    #[cfg(unix)] // reads processes through ps
    #[test]
    fn elapsed_times_read_like_ps_writes_them() {
        let secs = |etime| elapsed(etime).map(|d| d.as_secs());
        assert_eq!([secs("00:07"), secs("05:07"), secs("01:02:03"), secs("2-01:02:03")], [Some(7), Some(307), Some(3723), Some(2 * 86_400 + 3723)]);
        assert_eq!([secs(""), secs("1-"), secs("x:01")], [None, None, None]);
        let me = process(std::process::id()).unwrap();
        assert!(me.started <= SystemTime::now() && me.started + Duration::from_secs(600) > SystemTime::now(), "started by this test run");
        assert!(me.command.contains("ultira_agents"), "{}", me.command);
    }
}
