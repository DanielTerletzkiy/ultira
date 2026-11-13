//! The app side of the MCP bridge: a private Unix socket (`ultira_mcp::socket_path`, mode 0600)
//! that `ultira mcp` forwards agents' tool calls to. Calls are answered from Ultira's live state
//! and existing connections — agents never touch the keychain, and Jira/Bitbucket see no extra
//! logins. Socket threads hand each call to the UI thread and wait for the answer.

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use gpui_kit::*;
use serde_json::Value;
use ultira_atlassian::IssueQuery;
use ultira_forge::{NewPullRequest, PullRequest, RepoRef};

use crate::brief;
use crate::hub::Hub;
use crate::toast::ToastKind;

const POLL: Duration = Duration::from_millis(100);
/// While another Ultira holds the socket, check this often whether it went away.
const TAKEOVER_EVERY: Duration = Duration::from_secs(10);
use ultira_mcp::ANSWER_TIMEOUT;

pub(crate) type Reply = Sender<Result<String, String>>;

pub(crate) struct McpCall {
    tool: String,
    args: Value,
    reply: Reply,
}

/// Whether the bridge is up, for Settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Bridge {
    Off,
    Listening,
    /// Another Ultira already serves the socket.
    Elsewhere,
    Failed(String),
}

impl Hub {
    pub(crate) fn start_mcp(&mut self, cx: &mut Context<Self>) {
        // Demo/screenshot runs stay off the real socket unless a test points them elsewhere.
        if crate::pulls::demo_mode() && std::env::var_os("ULTIRA_MCP_SOCKET").is_none() {
            return;
        }
        self.check_mcp_registration(cx);
        let (tx, rx) = mpsc::channel::<McpCall>();
        self.mcp_bridge = listen(tx.clone()).unwrap_or_else(Bridge::Failed);
        cx.spawn(async move |this, cx| {
            let mut since_try = Duration::ZERO;
            loop {
                cx.background_executor().timer(POLL).await;
                since_try += POLL;
                let calls: Vec<McpCall> = rx.try_iter().collect();
                let alive = this.update(cx, |this, cx| {
                    // Another Ultira had the socket: take over once it's gone.
                    if this.mcp_bridge != Bridge::Listening && since_try >= TAKEOVER_EVERY {
                        since_try = Duration::ZERO;
                        let bridge = listen(tx.clone()).unwrap_or_else(Bridge::Failed);
                        if bridge != this.mcp_bridge {
                            this.mcp_bridge = bridge;
                            cx.notify();
                        }
                    }
                    for call in calls {
                        this.answer_mcp(call, cx);
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn answer_mcp(&mut self, call: McpCall, cx: &mut Context<Self>) {
        let McpCall { tool, args, reply } = call;
        let text = |key: &str| args[key].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
        match tool.as_str() {
            "current_context" => {
                let _ = reply.send(Ok(self.mcp_context()));
            }
            "get_ticket" => {
                let (Some(jira), Some(key)) = (self.jira.clone(), text("key").map(|k| k.to_uppercase())) else {
                    let _ = reply.send(Err(no_jira(&self.jira)));
                    return;
                };
                let prs = self.prs_for_ticket(&key).pull_requests;
                self.background(
                    cx,
                    move || {
                        let issue = jira.issue(&key).map_err(|e| format!("{e:#}"))?;
                        let prs: Vec<&PullRequest> = prs.iter().collect();
                        Ok(brief::ticket_brief(&issue, &prs, None))
                    },
                    move |_, result, _| {
                        let _ = reply.send(result);
                    },
                );
            }
            "search_tickets" => {
                let Some(jira) = self.jira.clone() else {
                    let _ = reply.send(Err(no_jira(&self.jira)));
                    return;
                };
                // An agent's own JQL gets every match; the built-in views hide quiet spaces like the app.
                let explicit = text("jql");
                let all = explicit.is_some();
                let jql = explicit.unwrap_or_else(|| {
                    let view = text("view").unwrap_or_default().to_lowercase();
                    IssueQuery::ALL.into_iter().find(|q| q.label().to_lowercase() == view).unwrap_or(IssueQuery::Assigned).jql().to_string()
                });
                let filter = text("text").map(|t| t.to_lowercase());
                self.background(
                    cx,
                    move || {
                        let issues = if all { jira.search_all(&jql, 50) } else { jira.search(&jql, 50) }.map_err(|e| format!("{e:#}"))?;
                        let lines: Vec<String> = issues
                            .iter()
                            .filter(|i| filter.as_ref().is_none_or(|f| i.key.to_lowercase().contains(f) || i.summary.to_lowercase().contains(f)))
                            .map(|i| format!("- {} [{}] ({}) {}", i.key, i.status.name, i.priority.as_deref().unwrap_or("no priority"), i.summary))
                            .collect();
                        Ok(if lines.is_empty() { "No tickets match.".into() } else { lines.join("\n") })
                    },
                    move |_, result, _| {
                        let _ = reply.send(result);
                    },
                );
            }
            "ticket_prs" => {
                let Some(key) = text("key").map(|k| k.to_uppercase()) else {
                    let _ = reply.send(Err("Missing `key`.".into()));
                    return;
                };
                let (jira, forges) = (self.jira.clone(), self.forges.clone());
                let (repos, all_repos) = (self.repos(Some(&key)), self.repos(None));
                self.background(
                    cx,
                    move || {
                        // The development panel needs the numeric id.
                        let id = jira.as_ref().and_then(|j| j.issue(&key).ok()).map(|i| i.id).unwrap_or_default();
                        let found = crate::pulls::find_ticket_prs(jira.as_deref(), &forges, &id, &key, &repos, &all_repos);
                        Ok(pr_list(&found.pull_requests.iter().collect::<Vec<_>>(), &found.errors, &format!("No pull requests found for {key}.")))
                    },
                    move |_, result, _| {
                        let _ = reply.send(result);
                    },
                );
            }
            "my_prs" => {
                let prs: Vec<&PullRequest> = self.mine.pull_requests.iter().filter(|p| p.state.is_open()).collect();
                let _ = reply.send(Ok(pr_list(&prs, &self.mine.errors, "No open pull requests of yours.")));
            }
            "review_queue" => {
                // What every count in the app calls "needs your review", not every request.
                let prs = self.needing_review();
                // "Nothing" only once every provider answered, as the app's own counts.
                let empty = match (self.review_count(), self.reviewing.errors.is_empty()) {
                    (Some(_), _) => "Nothing is waiting for your review.",
                    (None, true) => "Ultira is still asking your providers for your review requests; ask again in a moment.",
                    (None, false) => "Nothing waiting for your review from the providers that answered.",
                };
                let _ = reply.send(Ok(pr_list(&prs, &self.reviewing.errors, empty)));
            }
            "list_projects" => {
                let filter = text("text").map(|t| t.to_lowercase());
                let lines: Vec<String> = self
                    .projects
                    .iter()
                    .filter(|p| filter.as_ref().is_none_or(|f| p.name.to_lowercase().contains(f) || p.path.to_string_lossy().to_lowercase().contains(f)))
                    .map(|p| {
                        let mut line = format!("- {} — {}", p.name, p.path.display());
                        if let Some(s) = &p.status {
                            line.push_str(&format!(" · branch {}", s.branch.as_deref().unwrap_or("detached")));
                            if s.dirty_files > 0 {
                                line.push_str(&format!(" · {} uncommitted", s.dirty_files));
                            }
                            for wt in s.worktrees.iter().filter(|w| !w.is_main) {
                                line.push_str(&format!("\n  - worktree {} ({})", wt.path.display(), wt.branch.as_deref().unwrap_or("detached")));
                            }
                        }
                        line
                    })
                    .collect();
                let _ = reply.send(Ok(if lines.is_empty() { "No projects match.".into() } else { lines.join("\n") }));
            }
            "list_agents" => {
                let lines: Vec<String> = self
                    .agents
                    .iter()
                    .map(|a| {
                        let left = crate::agents::outcome(a).map(|(t, _)| format!(" · {t}")).unwrap_or_default();
                        let ticket = a.issue_key().map(|k| format!(" · {k}")).unwrap_or_default();
                        format!("- {} [{}] {} — {}{}{}", a.tool.name(), a.state.label(), a.title(), a.cwd.display(), ticket, left)
                    })
                    .collect();
                let _ = reply.send(Ok(if lines.is_empty() { "No agents running.".into() } else { lines.join("\n") }));
            }
            "comment_on_ticket" => {
                let (Some(jira), Some(key), Some(body)) = (self.jira.clone(), text("key").map(|k| k.to_uppercase()), text("text")) else {
                    let _ = reply.send(Err("Needs Jira, `key` and `text`.".into()));
                    return;
                };
                self.background(
                    cx,
                    move || jira.add_comment(&key, &body).map(|_| format!("Commented on {key}.")).map_err(|e| format!("{e:#}")),
                    move |this, result, cx| {
                        if result.is_ok() {
                            this.refresh_open_ticket_now(cx);
                        }
                        let _ = reply.send(result);
                    },
                );
            }
            "transition_ticket" => {
                let (Some(jira), Some(key)) = (self.jira.clone(), text("key").map(|k| k.to_uppercase())) else {
                    let _ = reply.send(Err(no_jira(&self.jira)));
                    return;
                };
                let to = text("to").map(|t| t.to_lowercase());
                self.background(
                    cx,
                    move || {
                        let transitions = jira.transitions(&key).map_err(|e| format!("{e:#}"))?;
                        let names = || transitions.iter().map(|t| format!("\"{}\" → {}", t.name, t.to.name)).collect::<Vec<_>>().join(", ");
                        let Some(to) = to else { return Ok(format!("Available transitions for {key}: {}", names())) };
                        let pick = transitions.iter().find(|t| t.to.name.to_lowercase() == to || t.name.to_lowercase() == to);
                        let Some(t) = pick else { return Err(format!("No transition to \"{to}\". Available: {}", names())) };
                        jira.transition(&key, &t.id).map_err(|e| format!("{e:#}"))?;
                        Ok(format!("{key} moved to {}.", t.to.name))
                    },
                    move |this, result, cx| {
                        if result.is_ok() {
                            this.refresh_open_ticket_now(cx);
                            if this.jira.is_some() {
                                this.load_issues(cx);
                            }
                        }
                        let _ = reply.send(result);
                    },
                );
            }
            "create_pull_request" => self.mcp_create_pr(&args, reply, cx),
            ultira_mcp::hook::PERMISSION_REQUEST => self.permission_request(&args, reply, cx),
            other => {
                let _ = reply.send(Err(format!("Unknown tool {other}")));
            }
        }
    }

    fn mcp_context(&self) -> String {
        let mut out = String::new();
        match &self.context {
            Some(ctx) => {
                out.push_str(&format!("Working on {} [{}]: {}\n", ctx.key, ctx.status.name, ctx.summary));
                let prs = self.prs_for_ticket(&ctx.key).pull_requests;
                if !prs.is_empty() {
                    out.push_str("Pull requests:\n");
                    for pr in &prs {
                        out.push_str(&brief::pr_line(pr));
                        out.push('\n');
                    }
                }
                let agents = self.agents_for_ticket(&ctx.key);
                if !agents.is_empty() {
                    out.push_str(&format!("Agents on it: {}\n", agents.iter().map(|a| format!("{} ({})", a.title(), a.state.label())).collect::<Vec<_>>().join(", ")));
                }
            }
            None => out.push_str("No ticket pinned as current work.\n"),
        }
        if let Some(issue) = self.current_issue().filter(|i| self.context.as_ref().is_none_or(|c| c.key != i.summary.key)) {
            out.push_str(&format!("Open in Ultira: {} [{}]: {}\n", issue.summary.key, issue.summary.status.name, issue.summary.summary));
        }
        out.trim_end().to_string()
    }

    fn mcp_create_pr(&mut self, args: &Value, reply: Reply, cx: &mut Context<Self>) {
        let text = |key: &str| args[key].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
        let wanted = text("project").unwrap_or_default();
        let Some(project) = self.projects.iter().find(|p| p.path.to_string_lossy() == wanted || p.name == wanted) else {
            let _ = reply.send(Err(format!("No project \"{wanted}\". Use list_projects for paths.")));
            return;
        };
        let Some(status) = project.status.clone() else {
            let _ = reply.send(Err(format!("{} isn't a readable git repository.", project.name)));
            return;
        };
        let server_host = self.forges.bitbucket_server.as_ref().map(|s| s.host().to_string());
        let Some(repo) = status.remote_url.as_deref().and_then(|u| RepoRef::parse(u, server_host.as_deref())) else {
            let _ = reply.send(Err(format!("{} has no Bitbucket or GitHub remote.", project.name)));
            return;
        };
        let Some(source) = text("branch").or(status.branch.clone()) else {
            let _ = reply.send(Err("No branch given and the project is on a detached HEAD.".into()));
            return;
        };
        let pr = NewPullRequest {
            title: text("title").unwrap_or_default(),
            description: args["description"].as_str().unwrap_or_default().to_string(),
            target_branch: text("target").or(status.default_branch.clone()).unwrap_or_else(|| "main".into()),
            source_branch: source,
            draft: args["draft"].as_bool().unwrap_or(false),
        };
        let (path, forges) = (project.path.clone(), self.forges.clone());
        self.background(
            cx,
            move || crate::dialog::open_pull_request(&path, &repo, &forges, &pr),
            move |this, result, cx| {
                let _ = reply.send(result.map(|pr| {
                    let line = brief::pr_line(&pr);
                    this.mine.merge([pr]);
                    this.load_pr_overview(cx);
                    format!("Opened:\n{line}")
                }));
            },
        );
    }
}

fn current_exe() -> String {
    std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| "ultira".into())
}

/// `claude mcp add` arguments registering this executable (user scope: every project).
pub(crate) fn claude_add_args() -> Vec<String> {
    ["mcp", "add", "--scope", "user", "ultira", "--", &current_exe(), "mcp"].map(String::from).to_vec()
}

const CLAUDE_REMOVE_ARGS: [&str; 5] = ["mcp", "remove", "--scope", "user", "ultira"];

/// Whether Claude Code knows Ultira's MCP server, at user scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Registration {
    Missing,
    /// With this executable.
    Current,
    /// With another one (an older build, another copy of the app): its path.
    Elsewhere(String),
}

/// Claude Code's user config, where `claude mcp add --scope user` writes: `~/.claude.json`, or
/// `.claude.json` in `$CLAUDE_CONFIG_DIR`.
pub(crate) fn claude_config() -> Option<PathBuf> {
    match std::env::var_os("CLAUDE_CONFIG_DIR") {
        Some(dir) => Some(PathBuf::from(dir).join(".claude.json")),
        None => Some(dirs::home_dir()?.join(".claude.json")),
    }
}

/// Reads the registration from Claude Code's config; `None` when that can't be read (Settings
/// then claims nothing).
fn registration() -> Option<Registration> {
    let path = claude_config()?;
    let raw = match std::fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Some(Registration::Missing),
        Err(_) => return None,
    };
    parse_registration(&raw, &current_exe())
}

fn parse_registration(config: &str, exe: &str) -> Option<Registration> {
    let config: Value = serde_json::from_str(config).ok()?;
    Some(match config["mcpServers"]["ultira"]["command"].as_str() {
        None => Registration::Missing,
        Some(command) if command == exe => Registration::Current,
        Some(command) => Registration::Elsewhere(command.to_string()),
    })
}

pub(crate) fn claude_add_command() -> String {
    let quote = |a: &String| if a.contains(' ') { format!("\"{a}\"") } else { a.clone() };
    format!("claude {}", claude_add_args().iter().map(quote).collect::<Vec<_>>().join(" "))
}

/// The Claude Code CLI: GUI apps don't get the shell's PATH, so look where installers put it.
fn claude_cli() -> Option<std::path::PathBuf> {
    let home = dirs::home_dir().unwrap_or_default();
    [home.join(".local/bin/claude"), home.join(".claude/local/claude"), "/opt/homebrew/bin/claude".into(), "/usr/local/bin/claude".into()]
        .into_iter()
        .find(|p| p.is_file())
}

impl Hub {
    /// Re-reads whether Claude Code has Ultira registered and its hook set up (Settings shows
    /// both).
    pub(crate) fn check_mcp_registration(&mut self, cx: &mut Context<Self>) {
        self.background(cx, registration, |this, registration, _| this.mcp_registration = registration);
        self.check_hook_setup(cx);
    }

    /// Registers Ultira with Claude Code (replacing an older registration, e.g. another path).
    pub(crate) fn add_to_claude(&mut self, cx: &mut Context<Self>) {
        self.run_claude_mcp(true, cx);
    }

    pub(crate) fn remove_from_claude(&mut self, cx: &mut Context<Self>) {
        self.run_claude_mcp(false, cx);
    }

    /// `claude mcp remove`, then with `add` `claude mcp add`; a toast says how it went and
    /// Settings shows the registration as Claude Code now has it.
    fn run_claude_mcp(&mut self, add: bool, cx: &mut Context<Self>) {
        let done = if add { "Added to Claude Code: new sessions can use Ultira's tools" } else { "Removed from Claude Code" };
        let command = if add { claude_add_args() } else { CLAUDE_REMOVE_ARGS.map(String::from).to_vec() };
        if crate::sandbox::intercept("claude", &format!("claude {}", command.join(" "))) {
            crate::sandbox::fake_mcp_registration(add.then(|| (current_exe(), vec!["mcp".to_string()])));
            self.toast(ToastKind::Done, done, None);
            self.check_mcp_registration(cx);
            return;
        }
        let Some(cli) = claude_cli() else {
            self.toast(ToastKind::Failed, "Claude Code's CLI isn't installed where Ultira looks: copy the command and run it in a terminal", None);
            cx.notify();
            return;
        };
        self.background(
            cx,
            move || {
                // GUI apps get a minimal PATH; an npm/Homebrew install is a Node script that needs `node`.
                let dir = cli.parent().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
                let path = format!("{dir}:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:{}", std::env::var("PATH").unwrap_or_default());
                let run = |args: &[String]| std::process::Command::new(&cli).args(args).env("PATH", &path).output();
                let removed = run(&CLAUDE_REMOVE_ARGS.map(String::from)).map_err(|e| e.to_string())?;
                let out = if add { run(&command).map_err(|e| e.to_string())? } else { removed };
                if out.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&out.stderr).trim().to_string()) }
            },
            move |this, result, cx| {
                match result {
                    Ok(()) => this.toast(ToastKind::Done, done, None),
                    Err(err) => this.toast(ToastKind::Failed, format!("Couldn't change Claude Code's MCP servers: {err}"), None),
                }
                this.check_mcp_registration(cx);
            },
        );
    }
}

fn no_jira(jira: &Option<std::sync::Arc<ultira_atlassian::Jira>>) -> String {
    if jira.is_none() { "Jira isn't connected in Ultira.".into() } else { "Missing argument.".into() }
}

fn pr_list(prs: &[&PullRequest], errors: &[String], empty: &str) -> String {
    let mut out: Vec<String> = prs.iter().map(|pr| brief::pr_line(pr)).collect();
    if out.is_empty() {
        out.push(empty.to_string());
    }
    out.extend(errors.iter().map(|e| format!("(lookup problem: {e})")));
    out.join("\n")
}

/// Binds the socket and serves it on background threads.
#[cfg(unix)]
fn listen(tx: Sender<McpCall>) -> Result<Bridge, String> {
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::{UnixListener, UnixStream};

    let path = ultira_mcp::socket_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    if path.exists() {
        // Someone answering means another Ultira is running; otherwise it's a leftover.
        if UnixStream::connect(&path).is_ok() {
            return Ok(Bridge::Elsewhere);
        }
        std::fs::remove_file(&path).map_err(|e| e.to_string())?;
    }
    let listener = UnixListener::bind(&path).map_err(|e| e.to_string())?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let tx = tx.clone();
            std::thread::spawn(move || serve(stream, tx));
        }
    });
    Ok(Bridge::Listening)
}

#[cfg(not(unix))]
fn listen(_tx: Sender<McpCall>) -> Result<Bridge, String> {
    Ok(Bridge::Off)
}

#[cfg(unix)]
fn serve(stream: std::os::unix::net::UnixStream, tx: Sender<McpCall>) {
    let Ok(mut writer) = stream.try_clone() else { return };
    for line in BufReader::new(stream).lines() {
        let Ok(line) = line else { return };
        let result = match serde_json::from_str::<Value>(&line) {
            Ok(request) => {
                let (reply, answer): (Reply, Receiver<Result<String, String>>) = mpsc::channel();
                let call = McpCall { tool: request["tool"].as_str().unwrap_or_default().to_string(), args: request["args"].clone(), reply };
                // A permission prompt waits for you; it ends sooner when let go (answered elsewhere)
                // or when its hook goes away.
                let (wait, gone) = if call.tool == ultira_mcp::hook::PERMISSION_REQUEST { (ultira_mcp::hook::TIMEOUT, Some(hang_up(&writer))) } else { (ANSWER_TIMEOUT, None) };
                if tx.send(call).is_err() {
                    return;
                }
                await_answer(&answer, wait, gone.as_deref())
            }
            Err(e) => Err(format!("bad request: {e}")),
        };
        if writer.write_all(ultira_mcp::encode_reply(&result).as_bytes()).is_err() {
            return;
        }
    }
}

/// Set once the client hangs up: a hook that gave up, or that Claude Code let go when the
/// prompt was answered in the terminal. A hook sends nothing after its request, so the read only
/// ever ends with the connection.
#[cfg(unix)]
fn hang_up(stream: &std::os::unix::net::UnixStream) -> Arc<AtomicBool> {
    use std::io::Read;
    let gone = Arc::new(AtomicBool::new(false));
    if let Ok(mut peer) = stream.try_clone() {
        let flag = gone.clone();
        std::thread::spawn(move || {
            let _ = peer.read(&mut [0]);
            flag.store(true, Ordering::Relaxed);
        });
    }
    gone
}

/// The app's answer, for up to `wait`. Once the client is `gone` nobody waits for it: dropping
/// the receiver tells whoever answers in Ultira so, instead of claiming it went through.
#[cfg(unix)]
fn await_answer(answer: &Receiver<Result<String, String>>, wait: Duration, gone: Option<&AtomicBool>) -> Result<String, String> {
    let until = Instant::now() + wait;
    loop {
        let left = until.saturating_duration_since(Instant::now());
        match answer.recv_timeout(left.min(Duration::from_secs(1))) {
            Ok(result) => return result,
            Err(RecvTimeoutError::Timeout) if !left.is_zero() && !gone.is_some_and(|g| g.load(Ordering::Relaxed)) => {}
            Err(_) => return Err("Ultira didn't answer in time.".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Registration, parse_registration};

    #[cfg(unix)]
    #[test]
    fn a_wait_ends_when_let_go_or_hung_up() {
        use std::sync::atomic::AtomicBool;
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        let hour = Duration::from_secs(3600);
        let (reply, answer) = mpsc::channel();
        reply.send(Ok("allow".to_string())).unwrap();
        assert_eq!(super::await_answer(&answer, hour, None), Ok("allow".into()));
        drop(reply);
        let at = Instant::now();
        assert!(super::await_answer(&answer, hour, None).is_err(), "let go: nothing will answer");
        let (_reply, answer) = mpsc::channel::<Result<String, String>>();
        assert!(super::await_answer(&answer, hour, Some(&AtomicBool::new(true))).is_err(), "the hook went away");
        assert!(at.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn registration_is_read_from_claude_codes_user_config() {
        let config = r#"{"projects": {}, "mcpServers": {"ultira": {"type": "stdio", "command": "/Applications/Ultira.app/Contents/MacOS/ultira", "args": ["mcp"]}}}"#;
        assert_eq!(parse_registration(config, "/Applications/Ultira.app/Contents/MacOS/ultira"), Some(Registration::Current));
        assert_eq!(parse_registration(config, "/tmp/ultira"), Some(Registration::Elsewhere("/Applications/Ultira.app/Contents/MacOS/ultira".into())));
        assert_eq!(parse_registration(r#"{"mcpServers": {"other": {"command": "x"}}}"#, "/tmp/ultira"), Some(Registration::Missing));
        assert_eq!(parse_registration("{}", "/tmp/ultira"), Some(Registration::Missing));
        assert_eq!(parse_registration("not json", "/tmp/ultira"), None);
    }
}
