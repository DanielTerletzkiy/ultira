//! Claude Code (CLI and desktop app). Every running session keeps a small file in
//! `~/.claude/sessions/<pid>.json` with its folder, title and live status; transcripts in
//! `~/.claude/projects/<folder slug>/<session id>.jsonl` show when it last did something.
//! Neither is a documented format, so parsing is lenient and unknown values degrade gracefully.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use serde_json::Value;

use crate::transcript::Transcript;
use crate::{Agent, NotEnded, Source, State, Step, Surface, Tool, Usage, alive, millis, modified, runs_session};

pub struct ClaudeCode {
    home: PathBuf,
    transcripts: Mutex<Transcripts>,
}

/// The transcripts of running sessions, as far as they were read, with the listing that last
/// needed each: those of sessions gone since are dropped.
#[derive(Default)]
struct Transcripts {
    listing: u64,
    read: HashMap<PathBuf, (u64, Transcript)>,
}

impl ClaudeCode {
    /// `$CLAUDE_CONFIG_DIR` or `~/.claude`, when it has a session registry.
    pub fn detect() -> Option<Self> {
        let home = std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from).or_else(|| Some(dirs::home_dir()?.join(".claude")))?;
        home.join("sessions").is_dir().then(|| ClaudeCode::at(home))
    }

    pub fn at(home: impl Into<PathBuf>) -> Self {
        ClaudeCode { home: home.into(), transcripts: Mutex::default() }
    }

    /// The transcript of a session: under the folder's slug, or anywhere if the slug rules change.
    fn transcript(&self, cwd: &Path, session_id: &str) -> Option<PathBuf> {
        let projects = self.home.join("projects");
        let file = format!("{session_id}.jsonl");
        let direct = projects.join(slug(cwd)).join(&file);
        if direct.exists() {
            return Some(direct);
        }
        std::fs::read_dir(&projects).ok()?.flatten().map(|d| d.path().join(&file)).find(|p| p.exists())
    }

    /// A running session from its file (`v`, last `written` then); `None` for one whose process
    /// is gone or runs another program now.
    fn parse(&self, v: &Value, written: Option<SystemTime>) -> Option<Agent> {
        let pid = v["pid"].as_u64().and_then(|p| u32::try_from(p).ok())?;
        if !runs_session(pid, registered(v, written)?) {
            return None;
        }
        let session_id = v["sessionId"].as_str()?.to_string();
        let cwd = PathBuf::from(v["cwd"].as_str()?);
        let status = v["status"].as_str().unwrap_or("idle").to_string();
        let surface = match v["entrypoint"].as_str() {
            Some("claude-desktop") => Surface::Desktop { session: v["hostSessionId"].as_str().map(str::to_string) },
            _ => Surface::Cli,
        };
        let transcript = self.transcript(&cwd, &session_id);
        let last_activity = ["updatedAt", "statusUpdatedAt"]
            .iter()
            .filter_map(|k| v[*k].as_u64().map(millis))
            .chain(transcript.as_deref().and_then(modified))
            .chain(transcript.as_deref().and_then(subagents_modified))
            .max();
        let tail = transcript.as_deref().map(read_tail).unwrap_or_default();
        let (steps, usage, counting) = transcript.map(|path| self.read_transcript(path, &cwd)).unwrap_or_default();
        let state = match state(&status) {
            // Finished its turn, but on a question: the session itself only knows it's idle.
            State::Idle if tail.asked => State::YourTurn,
            state => state,
        };
        // Claude Code calls every tool's dialog a permission prompt; a question with choices and a
        // plan to approve ask more than yes or no, and only the session takes those answers.
        let waiting_for = v["waitingFor"].as_str().filter(|w| !w.is_empty()).map(|w| match (w, tail.tool.as_deref()) {
            ("permission prompt", Some("AskUserQuestion")) => "question".to_string(),
            ("permission prompt", Some("ExitPlanMode")) => "plan approval".to_string(),
            _ => w.to_string(),
        });
        Some(Agent {
            tool: Tool::Claude,
            pid: Some(pid),
            name: v["name"].as_str().filter(|n| !n.is_empty()).map(str::to_string),
            state,
            status,
            waiting_for,
            surface,
            started: v["startedAt"].as_u64().map(millis),
            last_activity,
            branch: ultira_git::head_branch(&cwd),
            dirty_files: None,
            ahead: None,
            pending: tail.pending,
            last_message: tail.said,
            steps,
            usage,
            counting,
            open_calls: tail.open,
            session_id,
            cwd,
        })
    }

    /// What the transcript at `path` says so far: its last steps, the tokens used, and whether
    /// they're still being counted.
    fn read_transcript(&self, path: PathBuf, cwd: &Path) -> (Vec<Step>, Option<Usage>, bool) {
        let mut transcripts = self.transcripts.lock().unwrap_or_else(|e| e.into_inner());
        let listing = transcripts.listing;
        let (seen, transcript) = transcripts.read.entry(path.clone()).or_default();
        *seen = listing;
        transcript.update(&path, cwd);
        (transcript.steps(&path, cwd), transcript.usage(), transcript.counting())
    }
}

/// When the session in file `v` began (`startedAt`), or else when the file was `written`: its
/// process can't have started later.
fn registered(v: &Value, written: Option<SystemTime>) -> Option<SystemTime> {
    v["startedAt"].as_u64().map(millis).or(written)
}

impl Source for ClaudeCode {
    fn tool(&self) -> Tool {
        Tool::Claude
    }

    fn watch_paths(&self) -> Vec<PathBuf> {
        vec![self.home.join("sessions")]
    }

    fn agents(&self) -> Vec<Agent> {
        let Ok(dir) = std::fs::read_dir(self.home.join("sessions")) else { return Vec::new() };
        let listing = {
            let mut transcripts = self.transcripts.lock().unwrap_or_else(|e| e.into_inner());
            transcripts.listing += 1;
            transcripts.listing
        };
        let agents = dir
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "json"))
            .filter_map(|p| Some((serde_json::from_slice::<Value>(&std::fs::read(&p).ok()?).ok()?, modified(&p))))
            .filter(|(v, _)| v["kind"].as_str().is_none_or(|k| k == "interactive"))
            .filter_map(|(v, written)| self.parse(&v, written))
            .collect();
        self.transcripts.lock().unwrap_or_else(|e| e.into_inner()).read.retain(|_, (seen, _)| *seen == listing);
        agents
    }

    fn end(&self, agent: &Agent) -> Result<(), NotEnded> {
        let pid = agent.pid.filter(|p| alive(*p)).ok_or_else(|| NotEnded::over("its process exited"))?;
        // The number must still be this session's: an ended process's pid can be reused.
        let path = self.home.join("sessions").join(format!("{pid}.json"));
        let file = std::fs::read(&path).map_err(|_| NotEnded::over("Claude Code closed it"))?;
        let v: Value = serde_json::from_slice(&file).map_err(|e| NotEnded::refused(e.to_string()))?;
        let same = v["sessionId"].as_str() == Some(agent.session_id.as_str()) || v["cwd"].as_str().is_some_and(|cwd| Path::new(cwd) == agent.cwd);
        if !same {
            return Err(NotEnded::over("its process runs another session now"));
        }
        if !registered(&v, modified(&path)).is_some_and(|at| runs_session(pid, at)) {
            return Err(NotEnded::over("its process number belongs to another program now"));
        }
        crate::terminate(pid).map_err(NotEnded::refused)
    }
}

fn state(status: &str) -> State {
    match status {
        "busy" | "working" | "running" => State::Working,
        "waiting" | "requires_action" | "blocked" => State::NeedsInput,
        _ => State::Idle,
    }
}

/// How much of a transcript's end is read: the last turn, not the whole (often megabytes) history.
const TAIL_BYTES: u64 = 64 * 1024;

/// What the end of a transcript says.
#[derive(Debug, Default, PartialEq, Eq)]
struct Tail {
    /// The last line the agent wrote.
    said: Option<String>,
    /// A tool call without its result yet: what a waiting agent asks permission for.
    pending: Option<String>,
    /// The tool of that call.
    tool: Option<String>,
    /// The last thing in the turn is the agent's question to you.
    asked: bool,
    /// [`call_key`]s of the tool calls without a result yet.
    open: Vec<u64>,
}

fn read_tail(path: &Path) -> Tail {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = std::fs::File::open(path) else { return Tail::default() };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let mut bytes = Vec::new();
    if file.seek(SeekFrom::Start(len.saturating_sub(TAIL_BYTES))).is_err() || file.read_to_end(&mut bytes).is_err() {
        return Tail::default();
    }
    // The first line is usually cut in half; it fails to parse and is skipped.
    tail(&String::from_utf8_lossy(&bytes))
}

/// Walks the transcript lines in order: assistant text and tool calls, and the results that
/// answer them. Subagents' lines (`isSidechain`) are their own conversation, and meta lines
/// (slash command output) answer nothing.
fn tail(text: &str) -> Tail {
    let mut out = Tail::default();
    let mut open: Vec<Call> = Vec::new();
    for v in text.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()) {
        if v["isSidechain"].as_bool() == Some(true) || v["isMeta"].as_bool() == Some(true) {
            continue;
        }
        let Some(content) = v["message"]["content"].as_array() else {
            if v["type"] == "user" && v["message"]["content"].is_string() {
                open.clear();
                out.asked = false;
            }
            continue;
        };
        if v["type"] == "assistant" {
            // The next message only comes once every call of the last one had its result (each
            // of a message's parts is a line of its own, with the message's id).
            let message = v["message"]["id"].as_str();
            open.retain(|call| call.message.is_some() && call.message.as_deref() == message);
        }
        for part in content {
            match (v["type"].as_str(), part["type"].as_str()) {
                (Some("assistant"), Some("text")) => {
                    let text = part["text"].as_str().unwrap_or_default();
                    if let Some(line) = last_line(text) {
                        out.said = Some(clip(line, 200));
                    }
                    out.asked = last_line(text).is_some_and(is_question);
                }
                (Some("assistant"), Some("tool_use")) => {
                    let (name, input) = (part["name"].as_str().unwrap_or("a tool"), &part["input"]);
                    open.push(Call {
                        id: part["id"].as_str().map(str::to_string),
                        message: v["message"]["id"].as_str().map(str::to_string),
                        key: call_key(name, input),
                        tool: name.to_string(),
                        what: describe_call(name, input),
                    });
                    out.asked = false;
                }
                (Some("user"), Some("tool_result")) => {
                    match part["tool_use_id"].as_str() {
                        Some(id) => open.retain(|call| call.id.as_deref() != Some(id)),
                        None => open.clear(),
                    }
                    out.asked = false;
                }
                (Some("user"), _) => {
                    open.clear();
                    out.asked = false;
                }
                _ => {}
            }
        }
    }
    // Calls of one message run (and ask) in order: the first open one is up now.
    out.pending = open.first().map(|call| call.what.clone());
    out.tool = open.first().map(|call| call.tool.clone());
    out.open = open.into_iter().map(|call| call.key).collect();
    out
}

/// A tool call without its result yet.
struct Call {
    /// Its `tool_use` id, and the id of the message it is part of.
    id: Option<String>,
    message: Option<String>,
    key: u64,
    tool: String,
    /// As the rest of "Asks …".
    what: String,
}

/// The newest write to the session's subagents' transcripts (`<session id>/subagents/` beside
/// its own): while they work, its own transcript stays silent, and it isn't stalled.
fn subagents_modified(transcript: &Path) -> Option<std::time::SystemTime> {
    let files = std::fs::read_dir(transcript.with_extension("").join("subagents")).ok()?;
    files.flatten().filter_map(|f| modified(&f.path())).max()
}

/// The last line of a message worth showing (questions and conclusions come last), without
/// Markdown list, heading or bold marks.
fn last_line(text: &str) -> Option<&str> {
    let line = text.lines().map(str::trim).rfind(|l| !l.is_empty() && !l.starts_with("```") && *l != "---")?;
    let line = line.trim_start_matches(['#', '>', '-', '*', ' ']).trim_end_matches('*').trim();
    (!line.is_empty()).then_some(line)
}

/// "Shall I go ahead?", also under emphasis or in quotes ("**Shall I?**").
fn is_question(line: &str) -> bool {
    line.trim_end_matches(['*', '_', '`', ')', '"', '”', '\'', '’', ' ']).ends_with(['?', '？'])
}

/// Identifies a tool call by what it would do, the same whether it comes from the transcript or
/// from a permission request (whose input may differ in optional fields): the command, file or
/// address, else the whole input.
pub fn call_key(name: &str, input: &Value) -> u64 {
    use std::hash::{Hash, Hasher};
    let what = ["command", "file_path", "notebook_path", "url", "query"].iter().find_map(|k| input[*k].as_str()).map_or_else(|| canonical(input), str::to_string);
    let mut hasher = std::hash::DefaultHasher::new();
    (name, what).hash(&mut hasher);
    hasher.finish()
}

/// JSON with object keys sorted, so equal inputs print the same whatever their key order.
fn canonical(v: &Value) -> String {
    match v {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let fields: Vec<String> = keys.into_iter().map(|k| format!("{}:{}", Value::from(k.as_str()), canonical(&map[k]))).collect();
            format!("{{{}}}", fields.join(","))
        }
        Value::Array(items) => format!("[{}]", items.iter().map(canonical).collect::<Vec<_>>().join(",")),
        other => other.to_string(),
    }
}

/// A tool call as the rest of "Asks …": "to run `go test`", or the question it puts to you.
pub fn describe_call(name: &str, input: &Value) -> String {
    let file = || input["file_path"].as_str().or(input["notebook_path"].as_str()).map(|p| Path::new(p).file_name().map_or(p.to_string(), |n| n.to_string_lossy().into_owned()));
    match name {
        "Bash" => {
            let mut lines = input["command"].as_str().unwrap_or_default().lines().filter(|l| !l.trim().is_empty());
            match lines.next() {
                // Marked when it goes on: allowing it runs every line.
                Some(first) => {
                    let shown = clip(first, 80);
                    let more = if lines.next().is_some() && !shown.ends_with('…') { "…" } else { "" };
                    format!("to run `{shown}{more}`")
                }
                None => "to run a command".into(),
            }
        }
        "Edit" | "MultiEdit" | "NotebookEdit" => format!("to edit {}", file().unwrap_or_else(|| "a file".into())),
        "Write" => format!("to write {}", file().unwrap_or_else(|| "a file".into())),
        "Read" => format!("to read {}", file().unwrap_or_else(|| "a file".into())),
        "WebFetch" => format!("to fetch {}", input["url"].as_str().map_or("a page".into(), |u| clip(u, 80))),
        "WebSearch" => format!("to search the web for “{}”", input["query"].as_str().map_or(String::new(), |q| clip(q, 60))),
        // The two ways a session waits on you without a permission prompt.
        "ExitPlanMode" => "to go ahead with its plan".into(),
        "AskUserQuestion" => input["questions"][0]["question"].as_str().map_or("a question".into(), |q| format!("“{}”", clip(q, 120))),
        other => match other.strip_prefix("mcp__").and_then(|rest| rest.split_once("__")) {
            Some((server, tool)) => format!("to use {tool} ({server})"),
            None => format!("to use {other}"),
        },
    }
}

pub(crate) fn clip(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((at, _)) => format!("{}…", text[..at].trim_end()),
        None => text.to_string(),
    }
}

/// Claude Code's project folder name: every character but letters and digits becomes `-`.
fn slug(cwd: &Path) -> String {
    cwd.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, name: &str, v: serde_json::Value) {
        std::fs::write(dir.join(name), serde_json::to_vec(&v).unwrap()).unwrap();
    }

    #[cfg(unix)] // spawns /bin/sleep as `claude`
    /// A process that looks like Claude Code: `sleep`, started as `claude`.
    fn claude_like() -> std::process::Child {
        std::os::unix::process::CommandExt::arg0(&mut std::process::Command::new("/bin/sleep"), "claude").arg("30").spawn().unwrap()
    }

    fn now_ms() -> u64 {
        SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_millis() as u64
    }

    #[cfg(unix)] // spawns /bin/sleep as `claude`
    #[test]
    fn reads_live_sessions_and_skips_dead_ones() {
        let tmp = tempfile::tempdir().unwrap();
        let sessions = tmp.path().join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        let mut claude = claude_like();
        let pid = claude.id();
        let project = tmp.path().join("work/app.x");
        std::fs::create_dir_all(&project).unwrap();
        write(
            &sessions,
            &format!("{pid}.json"),
            serde_json::json!({
                "pid": pid, "sessionId": "abc", "cwd": project, "status": "requires_action",
                "entrypoint": "claude-desktop", "hostSessionId": "local_123", "name": "Fix FFMTF-1 login",
                "startedAt": now_ms(), "updatedAt": 1_000, "kind": "interactive", "someFutureField": true
            }),
        );
        // A crashed session leaves its file behind; pid 0x7ffffffe is never running.
        write(&sessions, "2147483646.json", serde_json::json!({ "pid": 2_147_483_646u32, "sessionId": "dead", "cwd": "/x", "status": "busy" }));
        std::fs::write(sessions.join("123.key"), "not json").unwrap();
        let transcript_dir = tmp.path().join("projects").join(slug(&project));
        std::fs::create_dir_all(&transcript_dir).unwrap();
        std::fs::write(transcript_dir.join("abc.jsonl"), "{}").unwrap();

        let agents = ClaudeCode::at(tmp.path()).agents();
        claude.kill().unwrap();
        claude.wait().unwrap();
        assert_eq!(agents.len(), 1);
        let a = &agents[0];
        assert_eq!(a.state, State::NeedsInput);
        assert_eq!(a.status, "requires_action");
        assert_eq!(a.issue_key().as_deref(), Some("FFMTF-1"));
        assert_eq!(a.open_url().as_deref(), Some("claude://code/continue?session=local_123"));
        // The transcript write is newer than `updatedAt`.
        assert!(a.last_activity.unwrap() > millis(1_000));
    }

    #[test]
    fn the_tail_says_what_a_session_waits_for() {
        let line = |v: serde_json::Value| format!("{v}\n");
        let said = |text: &str| line(serde_json::json!({ "type": "assistant", "message": { "content": [{ "type": "text", "text": text }] } }));
        let tool = |name: &str, input: serde_json::Value| line(serde_json::json!({ "type": "assistant", "message": { "content": [{ "type": "tool_use", "name": name, "input": input }] } }));
        let result = line(serde_json::json!({ "type": "user", "message": { "content": [{ "type": "tool_result", "content": "ok" }] } }));
        let half = "ssistant\", \"message\": {}}\n";

        let race = serde_json::json!({ "command": "go test -race ./...\necho done" });
        let waiting = format!("{half}{}{}{result}{}", said("Reading it."), tool("Read", serde_json::json!({ "file_path": "/p/a.go" })), said("Done.\n\n- Shall I run the tests?\n```"))
            + &tool("Bash", race.clone());
        assert_eq!(
            tail(&waiting),
            Tail {
                said: Some("Shall I run the tests?".into()),
                // Its second line is marked, not dropped: allowing it runs that too.
                pending: Some("to run `go test -race ./...…`".into()),
                tool: Some("Bash".into()),
                asked: false,
                open: vec![call_key("Bash", &race)],
            }
        );

        let answered = format!("{waiting}{result}");
        assert_eq!(tail(&answered).pending, None);
        // A tool call with nothing after it but text means it ran.
        assert_eq!(tail(&(tool("Edit", serde_json::json!({ "file_path": "/p/src/x.rs" })) + &said("Edited."))).pending, None);
        assert_eq!(tail(&tool("Edit", serde_json::json!({ "file_path": "/p/src/x.rs" }))).pending.as_deref(), Some("to edit x.rs"));
        assert_eq!(tail(&tool("mcp__ultira__get_ticket", serde_json::json!({}))).pending.as_deref(), Some("to use get_ticket (ultira)"));
        let question = serde_json::json!({ "questions": [{ "question": "Which queue should retries go to?", "options": [] }] });
        assert_eq!(tail(&tool("AskUserQuestion", question)).pending.as_deref(), Some("“Which queue should retries go to?”"));
        assert_eq!(tail(&tool("ExitPlanMode", serde_json::json!({ "plan": "…" }))).pending.as_deref(), Some("to go ahead with its plan"));
        // A subagent's lines don't count.
        let sidechain = line(serde_json::json!({ "type": "assistant", "isSidechain": true, "message": { "content": [{ "type": "text", "text": "sub" }] } }));
        assert_eq!(tail(&(said("Main.") + &sidechain)).said.as_deref(), Some("Main."));
    }

    #[cfg(unix)] // spawns /bin/sleep as `claude`
    #[test]
    fn ends_a_session_only_while_its_process_runs_it() {
        let tmp = tempfile::tempdir().unwrap();
        let sessions = tmp.path().join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        let mut claude_process = claude_like();
        let pid = claude_process.id();
        write(&sessions, &format!("{pid}.json"), serde_json::json!({ "pid": pid, "sessionId": "abc", "cwd": tmp.path(), "status": "idle", "startedAt": now_ms() }));
        let claude = ClaudeCode::at(tmp.path());
        let mut agent = claude.agents().pop().unwrap();
        assert!(crate::runs(&agent));
        // The pid now runs some other session somewhere else.
        let mine = agent.clone();
        agent.session_id = "xyz".into();
        agent.cwd = "/elsewhere".into();
        assert!(claude.end(&agent).is_err_and(|e| e.over));
        assert!(alive(pid));
        claude.end(&mine).unwrap();
        assert!(!claude_process.wait().unwrap().success());
    }

    #[cfg(unix)] // spawns /bin/sleep as `claude`
    #[test]
    fn leaves_alone_a_process_that_got_a_crashed_sessions_pid() {
        let tmp = tempfile::tempdir().unwrap();
        let sessions = tmp.path().join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        let mut other = claude_like();
        let pid = other.id();
        let session = |started: u64| serde_json::json!({ "pid": pid, "sessionId": "abc", "cwd": tmp.path(), "status": "idle", "startedAt": started });
        write(&sessions, &format!("{pid}.json"), session(now_ms()));
        let claude = ClaudeCode::at(tmp.path());
        let mut agent = claude.agents().pop().unwrap();
        // The session began an hour before this process did: it crashed, and the process got its
        // number later.
        let hour_ago = now_ms() - 3_600_000;
        write(&sessions, &format!("{pid}.json"), session(hour_ago));
        agent.started = Some(millis(hour_ago));
        assert!(claude.agents().is_empty(), "a stale file isn't a session");
        assert!(!crate::runs(&agent));
        assert!(claude.end(&agent).is_err_and(|e| e.over));
        // A signal would have ended it by now (a killed child still counts as alive until reaped).
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(other.try_wait().unwrap().is_none());
        other.kill().unwrap();
        other.wait().unwrap();
    }

    #[cfg(unix)] // spawns /bin/sleep
    #[test]
    fn a_program_that_isnt_claude_code_is_no_session() {
        let tmp = tempfile::tempdir().unwrap();
        let sessions = tmp.path().join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        // Started before the session's time, yet some other program.
        let mut other = std::process::Command::new("/bin/sleep").arg("30").spawn().unwrap();
        let pid = other.id();
        write(&sessions, &format!("{pid}.json"), serde_json::json!({ "pid": pid, "sessionId": "abc", "cwd": tmp.path(), "status": "idle", "startedAt": now_ms() + 1_000 }));
        let found = ClaudeCode::at(tmp.path()).agents();
        other.kill().unwrap();
        other.wait().unwrap();
        assert!(found.is_empty());
        assert!(crate::claude_command("claude --resume") && crate::claude_command("node /opt/homebrew/bin/claude") && crate::claude_command("/opt/homebrew/bin/node cli.js"));
        assert!(!crate::claude_command("/usr/libexec/xpcproxy") && !crate::claude_command("/bin/sleep 30"));
    }

    #[test]
    fn a_turn_that_ends_on_a_question_asks_you() {
        let line = |v: serde_json::Value| format!("{v}\n");
        let said = |text: &str| line(serde_json::json!({ "type": "assistant", "message": { "content": [{ "type": "text", "text": text }] } }));
        let you = |text: &str| line(serde_json::json!({ "type": "user", "message": { "role": "user", "content": text } }));
        let meta = line(serde_json::json!({ "type": "user", "isMeta": true, "message": { "content": "<local-command-stdout>Total cost: $0.12</local-command-stdout>" } }));
        let tool = line(serde_json::json!({ "type": "assistant", "message": { "content": [{ "type": "tool_use", "name": "Read", "input": {} }] } }));

        let plan = said("My plan for SHOP-151:\n\n1. Count line items\n2. Add a test\n\n**Shall I go ahead?**");
        assert!(tail(&plan).asked);
        assert_eq!(tail(&plan).said.as_deref(), Some("Shall I go ahead?"));
        // Running `/cost` afterwards answers nothing.
        assert!(tail(&(plan.clone() + &meta)).asked);
        assert!(!tail(&(plan.clone() + &you("yes"))).asked);
        assert!(!tail(&(plan + &tool)).asked);
        assert!(!tail(&said("Is it the cap? It was: fixed it.")).asked);
        assert!(!tail(&said("Done. Want a test too?\n```\nfn main() {}\n```\nThat's all.")).asked);
    }

    #[test]
    fn calls_are_open_until_their_result_comes() {
        let line = |v: serde_json::Value| format!("{v}\n");
        let calls = line(serde_json::json!({ "type": "assistant", "message": { "content": [
            { "type": "tool_use", "id": "t1", "name": "Bash", "input": { "command": "npm test" } },
            { "type": "tool_use", "id": "t2", "name": "Bash", "input": { "command": "npm run lint" } },
        ] } }));
        let result = |id: &str| line(serde_json::json!({ "type": "user", "message": { "content": [{ "type": "tool_result", "tool_use_id": id, "content": "ok" }] } }));
        let lint = serde_json::json!({ "command": "npm run lint", "description": "Lint" });
        let both = tail(&calls);
        assert_eq!(both.pending.as_deref(), Some("to run `npm test`"));
        assert_eq!(both.open.len(), 2);
        // The first was answered in the terminal: the second is what it asks now.
        let one = tail(&(calls + &result("t1")));
        assert_eq!(one.pending.as_deref(), Some("to run `npm run lint`"));
        // A permission request carries optional fields the transcript may not: the command decides.
        assert_eq!(one.open, vec![call_key("Bash", &lint)]);
        // Each part of a message is a line of its own; the next message means they all ran.
        let part = |message: &str, id: &str, command: &str| {
            line(serde_json::json!({ "type": "assistant", "message": { "id": message, "content": [{ "type": "tool_use", "id": id, "name": "Bash", "input": { "command": command } }] } }))
        };
        let same = part("m1", "a", "make") + &part("m1", "b", "make test");
        assert_eq!(tail(&same).open.len(), 2);
        let next = tail(&(same + &part("m2", "c", "ssh db-1")));
        assert_eq!((next.open.len(), next.pending.as_deref()), (1, Some("to run `ssh db-1`")));
    }

    #[test]
    fn a_command_that_goes_on_says_so() {
        let bash = |command: &str| describe_call("Bash", &serde_json::json!({ "command": command }));
        assert_eq!(bash("npm test"), "to run `npm test`");
        // Allowing it runs the lines not shown too.
        assert_eq!(bash("cd build\nrm -rf ~/important"), "to run `cd build…`");
        assert_eq!(bash("\ncd build\n\n"), "to run `cd build`");
        assert_eq!(bash(""), "to run a command");
    }

    #[test]
    fn call_keys_ignore_key_order_but_not_content() {
        let a = serde_json::json!({ "plan": "x", "steps": [1, { "b": 1, "a": 2 }] });
        let b: serde_json::Value = serde_json::from_str(r#"{"steps": [1, {"a": 2, "b": 1}], "plan": "x"}"#).unwrap();
        assert_eq!(call_key("ExitPlanMode", &a), call_key("ExitPlanMode", &b));
        assert_ne!(call_key("ExitPlanMode", &a), call_key("Other", &a));
        assert_ne!(call_key("Bash", &serde_json::json!({ "command": "ls" })), call_key("Bash", &serde_json::json!({ "command": "ls -a" })));
    }

    #[cfg(unix)] // spawns /bin/sleep as `claude`
    #[test]
    fn waiting_and_asking_sessions() {
        let tmp = tempfile::tempdir().unwrap();
        let sessions = tmp.path().join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        let mut claude = claude_like();
        let me = claude.id();
        let project = tmp.path().join("app");
        std::fs::create_dir_all(&project).unwrap();
        let started = now_ms();
        let session = |status: &str, waiting: Option<&str>| {
            serde_json::json!({ "pid": me, "sessionId": "s1", "cwd": project, "status": status, "waitingFor": waiting, "kind": "interactive", "entrypoint": "cli", "startedAt": started })
        };
        let transcripts = tmp.path().join("projects").join(slug(&project));
        std::fs::create_dir_all(&transcripts).unwrap();
        let asking = serde_json::json!({ "type": "assistant", "message": { "content": [{ "type": "text", "text": "Ready. Shall I commit it?" }] } });
        std::fs::write(transcripts.join("s1.jsonl"), format!("{asking}\n")).unwrap();
        let source = ClaudeCode::at(tmp.path());

        write(&sessions, &format!("{me}.json"), session("waiting", Some("permission prompt")));
        let a = source.agents().remove(0);
        assert_eq!((a.state, a.waiting_for.as_deref()), (State::NeedsInput, Some("permission prompt")));
        write(&sessions, &format!("{me}.json"), session("idle", None));
        let a = source.agents().remove(0);
        assert_eq!((a.state, a.waiting_for.as_deref()), (State::YourTurn, None));
        assert_eq!(a.ask().as_deref(), Some("Asks “Ready. Shall I commit it?”"));
        // Still busy after writing the question: not its turn's end yet.
        write(&sessions, &format!("{me}.json"), session("busy", None));
        assert_eq!(source.agents()[0].state, State::Working);

        // Claude Code calls a question with choices a permission prompt too; it isn't one.
        let choices = serde_json::json!({ "type": "assistant", "message": { "content": [
            { "type": "tool_use", "id": "q1", "name": "AskUserQuestion", "input": { "questions": [{ "question": "Which database?" }] } }
        ] } });
        std::fs::write(transcripts.join("s1.jsonl"), format!("{asking}\n{choices}\n")).unwrap();
        write(&sessions, &format!("{me}.json"), session("waiting", Some("permission prompt")));
        assert_eq!(source.agents()[0].waiting_for.as_deref(), Some("question"));

        // Its own transcript silent for an hour, while a subagent writes: it's alive.
        let hour_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        std::fs::File::options().write(true).open(transcripts.join("s1.jsonl")).unwrap().set_modified(hour_ago).unwrap();
        assert!(source.agents()[0].last_activity.unwrap() <= hour_ago);
        let subagents = transcripts.join("s1").join("subagents");
        std::fs::create_dir_all(&subagents).unwrap();
        std::fs::write(subagents.join("agent-a1.jsonl"), "{}\n").unwrap();
        assert!(source.agents()[0].last_activity.unwrap() > hour_ago);
        claude.kill().unwrap();
        claude.wait().unwrap();
    }

    #[test]
    fn slug_matches_claude_code() {
        assert_eq!(slug(Path::new("/Users/daniel.terletzkiy/Projects/ultira")), "-Users-daniel-terletzkiy-Projects-ultira");
    }

    #[test]
    fn statuses() {
        assert_eq!(state("busy"), State::Working);
        assert_eq!(state("blocked"), State::NeedsInput);
        assert_eq!(state("idle"), State::Idle);
        assert_eq!(state("something-new"), State::Idle);
    }
}
