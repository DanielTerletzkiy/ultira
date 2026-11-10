//! Claude Code (CLI and desktop app). Every running session keeps a small file in
//! `~/.claude/sessions/<pid>.json` with its folder, title and live status; transcripts in
//! `~/.claude/projects/<folder slug>/<session id>.jsonl` show when it last did something.
//! Neither is a documented format, so parsing is lenient and unknown values degrade gracefully.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::{Agent, Source, State, Surface, Tool, alive, millis, modified};

pub struct ClaudeCode {
    home: PathBuf,
}

impl ClaudeCode {
    /// `$CLAUDE_CONFIG_DIR` or `~/.claude`, when it has a session registry.
    pub fn detect() -> Option<Self> {
        let home = std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from).or_else(|| Some(dirs::home_dir()?.join(".claude")))?;
        home.join("sessions").is_dir().then_some(ClaudeCode { home })
    }

    pub fn at(home: impl Into<PathBuf>) -> Self {
        ClaudeCode { home: home.into() }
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

    fn parse(&self, v: &Value) -> Option<Agent> {
        let pid = v["pid"].as_u64().and_then(|p| u32::try_from(p).ok())?;
        if !alive(pid) {
            return None;
        }
        let session_id = v["sessionId"].as_str()?.to_string();
        let cwd = PathBuf::from(v["cwd"].as_str()?);
        let status = v["status"].as_str().unwrap_or("idle").to_string();
        let surface = match v["entrypoint"].as_str() {
            Some("claude-desktop") => Surface::Desktop { session: v["hostSessionId"].as_str().map(str::to_string) },
            _ => Surface::Cli,
        };
        let last_activity = ["updatedAt", "statusUpdatedAt"]
            .iter()
            .filter_map(|k| v[*k].as_u64().map(millis))
            .chain(self.transcript(&cwd, &session_id).and_then(|t| modified(&t)))
            .max();
        Some(Agent {
            tool: Tool::Claude,
            pid: Some(pid),
            name: v["name"].as_str().filter(|n| !n.is_empty()).map(str::to_string),
            state: state(&status),
            status,
            surface,
            started: v["startedAt"].as_u64().map(millis),
            last_activity,
            branch: ultira_git::head_branch(&cwd),
            dirty_files: None,
            ahead: None,
            session_id,
            cwd,
        })
    }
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
        dir.flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "json"))
            .filter_map(|p| serde_json::from_slice::<Value>(&std::fs::read(p).ok()?).ok())
            .filter(|v| v["kind"].as_str().is_none_or(|k| k == "interactive"))
            .filter_map(|v| self.parse(&v))
            .collect()
    }
}

fn state(status: &str) -> State {
    match status {
        "busy" | "working" | "running" => State::Working,
        "waiting" | "requires_action" | "blocked" => State::NeedsInput,
        _ => State::Idle,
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

    #[test]
    fn reads_live_sessions_and_skips_dead_ones() {
        let tmp = tempfile::tempdir().unwrap();
        let sessions = tmp.path().join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        let me = std::process::id();
        let project = tmp.path().join("work/app.x");
        std::fs::create_dir_all(&project).unwrap();
        write(
            &sessions,
            &format!("{me}.json"),
            serde_json::json!({
                "pid": me, "sessionId": "abc", "cwd": project, "status": "requires_action",
                "entrypoint": "claude-desktop", "hostSessionId": "local_123", "name": "Fix FFMTF-1 login",
                "updatedAt": 1_000, "kind": "interactive", "someFutureField": true
            }),
        );
        // A crashed session leaves its file behind; pid 0x7ffffffe is never running.
        write(&sessions, "2147483646.json", serde_json::json!({ "pid": 2_147_483_646u32, "sessionId": "dead", "cwd": "/x", "status": "busy" }));
        std::fs::write(sessions.join("123.key"), "not json").unwrap();
        let transcript_dir = tmp.path().join("projects").join(slug(&project));
        std::fs::create_dir_all(&transcript_dir).unwrap();
        std::fs::write(transcript_dir.join("abc.jsonl"), "{}").unwrap();

        let agents = ClaudeCode::at(tmp.path()).agents();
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
