//! What a session did, from its transcript: the last few steps (your messages, what it said, its
//! tool calls) and the tokens its replies used. Transcripts only grow, so each read picks up
//! where the last one stopped instead of reading megabytes again; a long one's first reading is
//! spread over several, so the list of sessions never waits for it.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;
use std::time::SystemTime;

use serde_json::Value;

/// Steps kept per session: what a peek at its recent activity shows.
const STEPS: usize = 8;
/// Replies remembered by id, so one written as several lines is counted once.
const REPLIES: usize = 32;
/// Bytes read per update at most. A long session's transcript (hundreds of megabytes) is counted
/// over several updates, its tokens unknown meanwhile.
const READ_CAP: u64 = 8 << 20;
/// Bytes at the end read for the last steps while the counting hasn't got there yet.
const TAIL: u64 = 64 << 10;

/// One thing a session did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub at: Option<SystemTime>,
    pub kind: StepKind,
    /// One line: the message, or what the tool call works on (a command, a file, a query).
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepKind {
    /// Your message.
    You,
    /// The agent's own words.
    Said,
    /// A tool call, by the tool's name (`Bash`, `Edit`, an MCP server's `get_ticket`).
    Tool(String),
}

/// Tokens a session's replies used, summed over its transcript.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    /// Prompt tokens sent as they are, written to the prompt cache, and read from it.
    pub input: u64,
    pub cache_write: u64,
    pub cache_read: u64,
    pub output: u64,
    /// The last reply's prompt: how much of the context window the conversation fills now.
    pub context: u64,
}

impl Usage {
    /// Every token the replies took in and gave out.
    pub fn total(&self) -> u64 {
        self.input + self.cache_write + self.cache_read + self.output
    }

    fn most(self, other: Usage) -> Usage {
        Usage {
            input: self.input.max(other.input),
            cache_write: self.cache_write.max(other.cache_write),
            cache_read: self.cache_read.max(other.cache_read),
            output: self.output.max(other.output),
            context: 0,
        }
    }
}

/// What one transcript said so far, and where reading stopped.
#[derive(Debug, Default)]
pub(crate) struct Transcript {
    offset: u64,
    steps: VecDeque<Step>,
    usage: Option<Usage>,
    /// What was counted for the latest replies, by message id.
    replies: VecDeque<(String, Usage)>,
    /// The last update stopped at [`READ_CAP`] short of the end: there's more to count.
    counting: bool,
}

impl Transcript {
    /// Reads what was appended since the last call, [`READ_CAP`] at most; `cwd` shortens the
    /// file paths in steps.
    pub(crate) fn update(&mut self, path: &Path, cwd: &Path) {
        let Ok(file) = std::fs::File::open(path) else { return };
        let len = file.metadata().map_or(0, |m| m.len());
        if len < self.offset {
            // Rewritten, not appended to: start over.
            *self = Transcript::default();
        }
        let mut reader = BufReader::new(file);
        if reader.seek(SeekFrom::Start(self.offset)).is_err() {
            return;
        }
        let stop = self.offset + READ_CAP;
        let mut line = Vec::new();
        while self.offset < stop {
            // A line still being written has no newline yet: it's read next time.
            match reader.read_until(b'\n', &mut line) {
                Ok(n) if n > 0 && line.last() == Some(&b'\n') => self.offset += n as u64,
                _ => break,
            }
            self.line(&line, cwd);
            line.clear();
        }
        self.counting = self.offset >= stop && self.offset < len;
    }

    /// The last steps: once the reading caught up, those it found; until then, those at the end.
    pub(crate) fn steps(&self, path: &Path, cwd: &Path) -> Vec<Step> {
        if self.counting {
            return tail_steps(path, cwd);
        }
        self.steps.iter().cloned().collect()
    }

    /// Every reply's tokens, once the whole transcript was read.
    pub(crate) fn usage(&self) -> Option<Usage> {
        self.usage.filter(|_| !self.counting)
    }

    /// Still reading its way to the end: the tokens aren't known yet.
    pub(crate) fn counting(&self) -> bool {
        self.counting
    }

    fn line(&mut self, bytes: &[u8], cwd: &Path) {
        let Ok(text) = std::str::from_utf8(bytes) else { return };
        // Tool results are most of a transcript and show nothing here: skipped unparsed.
        if !text.contains("\"assistant\"") && (text.contains("\"tool_result\"") || !text.contains("\"user\"")) {
            return;
        }
        let Ok(v) = serde_json::from_str::<Value>(text) else { return };
        // Subagents' lines are their own conversation.
        if v["isSidechain"].as_bool() == Some(true) {
            return;
        }
        let at = v["timestamp"].as_str().and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok()).map(SystemTime::from);
        let content = &v["message"]["content"];
        match v["type"].as_str() {
            Some("assistant") => {
                self.count(&v);
                for part in content.as_array().into_iter().flatten() {
                    match part["type"].as_str() {
                        Some("text") => {
                            if let Some(text) = part["text"].as_str().and_then(first_line) {
                                self.push(at, StepKind::Said, text);
                            }
                        }
                        Some("tool_use") => {
                            let name = part["name"].as_str().unwrap_or("tool");
                            let (tool, subject) = tool_call(name, &part["input"], cwd);
                            self.push(at, StepKind::Tool(tool), subject);
                        }
                        _ => {}
                    }
                }
            }
            // Meta lines are Claude Code's own notes, and a compacted conversation goes on from its
            // summary: neither is something you typed.
            Some("user") if v["isMeta"].as_bool() != Some(true) && v["isCompactSummary"].as_bool() != Some(true) => {
                let typed = content.as_str().map(str::to_string).or_else(|| {
                    let parts: Vec<&str> = content.as_array()?.iter().filter(|p| p["type"] == "text").filter_map(|p| p["text"].as_str()).collect();
                    (!parts.is_empty()).then(|| parts.join("\n"))
                });
                // `<command-name>` and the like: slash commands and their output.
                if let Some(text) = typed.filter(|t| !t.trim_start().starts_with('<')).as_deref().and_then(first_line) {
                    self.push(at, StepKind::You, text);
                }
            }
            _ => {}
        }
    }

    fn push(&mut self, at: Option<SystemTime>, kind: StepKind, text: String) {
        if self.steps.len() == STEPS {
            self.steps.pop_front();
        }
        self.steps.push_back(Step { at, kind, text });
    }

    /// Adds a reply's usage. Claude Code writes a reply as one line per part (text, each tool
    /// call), every one with the reply's usage so far: each count is taken once, at its most.
    fn count(&mut self, v: &Value) {
        let u = &v["message"]["usage"];
        if !u.is_object() {
            return;
        }
        let n = |key: &str| u[key].as_u64().unwrap_or(0);
        let now = Usage { input: n("input_tokens"), cache_write: n("cache_creation_input_tokens"), cache_read: n("cache_read_input_tokens"), output: n("output_tokens"), context: 0 };
        let id = v["message"]["id"].as_str().or(v["requestId"].as_str());
        let before = match id.and_then(|id| self.replies.iter_mut().find(|(seen, _)| seen == id)) {
            Some((_, counted)) => {
                let most = counted.most(now);
                std::mem::replace(counted, most)
            }
            None => {
                if let Some(id) = id {
                    if self.replies.len() == REPLIES {
                        self.replies.pop_front();
                    }
                    self.replies.push_back((id.to_string(), now));
                }
                Usage::default()
            }
        };
        let after = before.most(now);
        let total = self.usage.get_or_insert_default();
        total.input += after.input - before.input;
        total.cache_write += after.cache_write - before.cache_write;
        total.cache_read += after.cache_read - before.cache_read;
        total.output += after.output - before.output;
        total.context = after.input + after.cache_write + after.cache_read;
    }
}

/// The last steps in the [`TAIL`] of the transcript at `path`.
fn tail_steps(path: &Path, cwd: &Path) -> Vec<Step> {
    let mut bytes = Vec::new();
    let read = std::fs::File::open(path).and_then(|mut file| {
        let len = file.metadata()?.len();
        file.seek(SeekFrom::Start(len.saturating_sub(TAIL)))?;
        file.read_to_end(&mut bytes)
    });
    if read.is_err() {
        return Vec::new();
    }
    let mut tail = Transcript::default();
    // The first line is usually cut in half: it fails to parse and is skipped.
    for line in bytes.split_inclusive(|b| *b == b'\n').filter(|l| l.ends_with(b"\n")) {
        tail.line(line, cwd);
    }
    tail.steps.into_iter().collect()
}

/// A tool call as (tool, what it works on): `("Bash", "go test ./...")`, `("Edit", "src/x.rs")`.
fn tool_call(name: &str, input: &Value, cwd: &Path) -> (String, String) {
    let text = |key: &str| input[key].as_str().filter(|s| !s.trim().is_empty());
    let file = |path: &str| {
        let path = Path::new(path);
        let shown = path.strip_prefix(cwd).ok().filter(|p| !p.as_os_str().is_empty()).or_else(|| path.file_name().map(Path::new)).unwrap_or(path);
        shown.to_string_lossy().into_owned()
    };
    let subject = match name {
        "Bash" => text("command").and_then(|c| c.lines().find(|l| !l.trim().is_empty())).map(str::to_string),
        "Read" | "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => text("file_path").or(text("notebook_path")).map(file),
        "Grep" | "Glob" => text("pattern").map(str::to_string),
        "WebFetch" => text("url").map(str::to_string),
        "WebSearch" => text("query").map(str::to_string),
        "Task" | "Agent" => text("description").map(str::to_string),
        "TodoWrite" => input["todos"].as_array().map(|todos| {
            let doing = todos.iter().find(|t| t["status"] == "in_progress").and_then(|t| t["activeForm"].as_str().or(t["content"].as_str()));
            doing.map_or_else(|| format!("{} to-dos", todos.len()), str::to_string)
        }),
        "AskUserQuestion" => input["questions"][0]["question"].as_str().map(str::to_string),
        "ExitPlanMode" => Some("its plan, for you to approve".to_string()),
        _ => input.as_object().and_then(|o| o.values().find_map(|v| v.as_str().filter(|s| !s.trim().is_empty()))).map(str::to_string),
    };
    // MCP tools are `mcp__<server>__<tool>`: the tool, with its server when there's nothing else.
    let (tool, server) = match name.strip_prefix("mcp__").and_then(|rest| rest.split_once("__")) {
        Some((server, tool)) => (tool, Some(server)),
        None => (name, None),
    };
    let subject = subject.or(server.map(str::to_string)).unwrap_or_default();
    (tool.to_string(), crate::claude::clip(subject.trim(), 160))
}

/// The first line of a message worth showing, without Markdown quote or list marks. A heading
/// only names what follows, so the first line after it says more.
fn first_line(text: &str) -> Option<String> {
    let lines = || text.lines().map(str::trim).filter(|l| !l.starts_with("```") && l.chars().any(char::is_alphanumeric));
    let line = lines().find(|l| !l.starts_with('#')).or_else(|| lines().next())?;
    Some(crate::claude::clip(line.trim_start_matches(['#', '>', '-', '*', ' ']).trim(), 200))
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    fn usage(input: u64, write: u64, read: u64, output: u64) -> Value {
        serde_json::json!({ "input_tokens": input, "cache_creation_input_tokens": write, "cache_read_input_tokens": read, "output_tokens": output })
    }

    fn reply(id: &str, part: Value, usage: Value) -> String {
        let line = serde_json::json!({
            "type": "assistant", "timestamp": "2026-11-12T09:30:00.000Z", "requestId": format!("req_{id}"),
            "message": { "id": id, "role": "assistant", "content": [part], "usage": usage }
        });
        format!("{line}\n")
    }

    #[test]
    fn steps_and_usage_from_a_transcript_read_in_pieces() {
        let tmp = tempfile::tempdir().unwrap();
        let cwd = tmp.path().join("app");
        let path = tmp.path().join("s.jsonl");
        let prompt = serde_json::json!({ "type": "user", "timestamp": "2026-11-12T09:29:00Z", "message": { "role": "user", "content": "Fix the cap.\nThen run the tests." } });
        let result = serde_json::json!({ "type": "user", "message": { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "t1", "content": "\"assistant\" in a file" }] } });
        let meta = serde_json::json!({ "type": "user", "isMeta": true, "message": { "role": "user", "content": "Caveat: generated by local commands" } });
        let command = serde_json::json!({ "type": "user", "message": { "role": "user", "content": "<command-name>/model</command-name>" } });
        let summary = serde_json::json!({ "type": "user", "isCompactSummary": true, "message": { "role": "user", "content": "This session is being continued from a previous conversation." } });
        let sidechain = serde_json::json!({ "type": "assistant", "isSidechain": true, "message": { "id": "sub", "content": [{ "type": "text", "text": "sub" }], "usage": usage(1, 1, 1, 1) } });
        let mut file = std::fs::File::create(&path).unwrap();
        // One reply as two lines (text, then a tool call), the second with the final output count.
        write!(
            file,
            "{summary}\n{prompt}\n{meta}\n{command}\n{}{}{result}\n{sidechain}\n",
            reply("msg_1", serde_json::json!({ "type": "text", "text": "## Plan\n\nI'll read `retry.go` first." }), usage(3, 2000, 10_000, 8)),
            reply("msg_1", serde_json::json!({ "type": "tool_use", "name": "Read", "input": { "file_path": cwd.join("internal/retry.go") } }), usage(3, 2000, 10_000, 120)),
        )
        .unwrap();
        // A line still being written.
        write!(file, "{{\"type\": \"assistant\", \"mess").unwrap();
        drop(file);

        let mut t = Transcript::default();
        t.update(&path, &cwd);
        let kinds: Vec<(StepKind, &str)> = t.steps.iter().map(|s| (s.kind.clone(), s.text.as_str())).collect();
        assert_eq!(kinds, [(StepKind::You, "Fix the cap."), (StepKind::Said, "I'll read `retry.go` first."), (StepKind::Tool("Read".into()), "internal/retry.go")]);
        assert_eq!(t.usage(), Some(Usage { input: 3, cache_write: 2000, cache_read: 10_000, output: 120, context: 12_003 }));
        assert!(t.steps[0].at.is_some());

        // The cut line is finished and more is appended: only the new lines are read.
        let mut file = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
        let rest = reply("msg_2", serde_json::json!({ "type": "tool_use", "name": "mcp__ultira__get_ticket", "input": { "key": "PAY-311" } }), usage(5, 300, 12_000, 40));
        write!(file, "age\": {{}}}}\n{rest}").unwrap();
        write!(file, "{}", reply("msg_3", serde_json::json!({ "type": "tool_use", "name": "Bash", "input": { "command": "\n  go test ./...\necho done" } }), usage(1, 0, 0, 0))).unwrap();
        drop(file);
        t.update(&path, &cwd);
        let usage = t.usage().unwrap();
        assert_eq!((usage.total(), usage.context), (3 + 2000 + 10_000 + 120 + 5 + 300 + 12_000 + 40 + 1, 1));
        let last: Vec<(StepKind, &str)> = t.steps.iter().rev().take(2).map(|s| (s.kind.clone(), s.text.as_str())).collect();
        assert_eq!(last, [(StepKind::Tool("Bash".into()), "go test ./..."), (StepKind::Tool("get_ticket".into()), "PAY-311")]);

        // Rewritten from scratch (shorter): read again from the start.
        std::fs::write(&path, format!("{prompt}\n")).unwrap();
        t.update(&path, &cwd);
        assert_eq!((t.steps.len(), t.usage()), (1, None));
    }

    #[test]
    fn a_long_transcript_is_counted_a_piece_at_a_time() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("s.jsonl");
        let result = serde_json::json!({ "type": "user", "message": { "role": "user", "content": [{ "type": "tool_result", "content": "x".repeat(64 << 10) }] } });
        let mut lines = reply("m1", serde_json::json!({ "type": "text", "text": "First" }), usage(1, 0, 0, 1));
        lines.extend(std::iter::repeat_n(format!("{result}\n"), (READ_CAP / (64 << 10)) as usize + 8));
        lines.push_str(&reply("m2", serde_json::json!({ "type": "text", "text": "Last" }), usage(1, 0, 0, 1)));
        std::fs::write(&path, lines).unwrap();
        let mut t = Transcript::default();
        t.update(&path, tmp.path());
        assert!(t.counting() && t.usage().is_none(), "not all read yet");
        assert_eq!(t.steps(&path, tmp.path()).last().map(|s| s.text.as_str()), Some("Last"), "the last steps come from its end meanwhile");
        t.update(&path, tmp.path());
        assert!(!t.counting());
        assert_eq!(t.usage().map(|u| u.total()), Some(4));
        assert_eq!(t.steps(&path, tmp.path()).iter().map(|s| s.text.as_str()).collect::<Vec<_>>(), ["First", "Last"]);
    }

    #[test]
    fn only_the_last_steps_are_kept() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("s.jsonl");
        let lines: String = (0..20).map(|i| reply(&format!("m{i}"), serde_json::json!({ "type": "text", "text": format!("Step {i}") }), usage(1, 0, 0, 1))).collect();
        std::fs::write(&path, lines).unwrap();
        let mut t = Transcript::default();
        t.update(&path, tmp.path());
        assert_eq!(t.steps.len(), STEPS);
        assert_eq!(t.steps.back().unwrap().text, "Step 19");
        assert_eq!(t.usage().unwrap().total(), 40);
    }

    #[test]
    fn tool_calls_read_as_what_they_work_on() {
        let cwd = Path::new("/p/app");
        let call = |name: &str, input: Value| tool_call(name, &input, cwd);
        assert_eq!(call("Edit", serde_json::json!({ "file_path": "/elsewhere/notes.md" })), ("Edit".into(), "notes.md".into()));
        assert_eq!(call("Grep", serde_json::json!({ "pattern": "fn main", "path": "src" })), ("Grep".into(), "fn main".into()));
        let todos = serde_json::json!({ "todos": [{ "content": "Fix it", "status": "completed" }, { "content": "Test it", "activeForm": "Testing it", "status": "in_progress" }] });
        assert_eq!(call("TodoWrite", todos), ("TodoWrite".into(), "Testing it".into()));
        assert_eq!(call("mcp__ultira__list_agents", serde_json::json!({})), ("list_agents".into(), "ultira".into()));
        assert_eq!(call("Task", serde_json::json!({ "description": "Find the flaky test", "prompt": "…" })), ("Task".into(), "Find the flaky test".into()));
    }
}
