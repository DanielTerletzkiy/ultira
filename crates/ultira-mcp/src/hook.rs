//! `ultira hook`: a Claude Code `PermissionRequest` hook. Claude Code runs it whenever a session
//! shows a permission prompt, while the prompt is up; it hands the request to the running Ultira,
//! which shows it on the agent's row, and prints the answer given there. Whichever answers first,
//! the prompt or Ultira, decides: Claude Code drops the later answer. Without Ultira, or without
//! an answer there, it prints nothing and the prompt alone decides.

use std::io::Read;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Value, json};

use crate::Backend;

/// The broker call the hook makes; not an MCP tool, so agents can't call it.
pub const PERMISSION_REQUEST: &str = "permission_request";

/// The hook's timeout in Claude Code's settings: a prompt left this long is answered in the
/// terminal or not at all.
pub const TIMEOUT: Duration = Duration::from_secs(3600);

/// The hook stops waiting a little before Claude Code would kill it.
pub const WAIT: Duration = Duration::from_secs(3570);

/// An answer given in Ultira.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    /// Denied; the message tells the agent why or what to do instead.
    Deny(String),
}

impl Verdict {
    /// As the broker's reply: `allow`, or `deny` and the message on the next line.
    pub fn encode(&self) -> String {
        match self {
            Verdict::Allow => "allow".into(),
            Verdict::Deny(message) => format!("deny\n{message}"),
        }
    }

    pub fn decode(text: &str) -> Option<Verdict> {
        match text.split_once('\n') {
            None if text == "allow" => Some(Verdict::Allow),
            Some(("deny", message)) => Some(Verdict::Deny(message.to_string())),
            _ => None,
        }
    }

    /// What Claude Code reads from the hook's output.
    pub fn output(&self) -> String {
        let decision = match self {
            Verdict::Allow => json!({ "behavior": "allow" }),
            Verdict::Deny(message) => json!({ "behavior": "deny", "message": message }),
        };
        json!({ "hookSpecificOutput": { "hookEventName": "PermissionRequest", "decision": decision } }).to_string()
    }
}

/// Requests only the prompt answers: a subagent's (Claude Code runs hooks before showing those,
/// so waiting for Ultira would hide the prompt) and those whose answer is more than yes or no.
pub fn passes_through(input: &Value) -> bool {
    input["hook_event_name"] != "PermissionRequest"
        || input.get("agent_id").is_some_and(|id| !id.is_null())
        || !matches!(input["tool_name"].as_str(), Some(tool) if !matches!(tool, "AskUserQuestion" | "ExitPlanMode"))
}

/// What the hook prints for the request Claude Code wrote on its input; `None` leaves the
/// decision to the prompt.
pub fn answer(input: &str, backend: &dyn Backend) -> Option<String> {
    let input: Value = serde_json::from_str(input).ok()?;
    if passes_through(&input) {
        return None;
    }
    let reply = backend.call(PERMISSION_REQUEST, &input).ok()?;
    Verdict::decode(&reply).map(|v| v.output())
}

/// Runs the hook. It never fails: any trouble leaves the decision to the prompt.
pub fn run(socket: PathBuf) {
    let mut input = String::new();
    if std::io::stdin().read_to_string(&mut input).is_err() {
        return;
    }
    if let Some(output) = answer(&input, &Waiting(socket)) {
        println!("{output}");
    }
}

/// The app over its socket, for as long as the prompt may wait.
struct Waiting(PathBuf);

impl Backend for Waiting {
    fn call(&self, tool: &str, args: &Value) -> Result<String, String> {
        crate::ask(&self.0, tool, args, WAIT)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Says(Result<String, String>);

    impl Backend for Says {
        fn call(&self, tool: &str, _args: &Value) -> Result<String, String> {
            assert_eq!(tool, PERMISSION_REQUEST);
            self.0.clone()
        }
    }

    fn request(extra: Value) -> String {
        let mut v = json!({ "session_id": "s1", "hook_event_name": "PermissionRequest", "tool_name": "Bash", "tool_input": { "command": "npm test" } });
        v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        v.to_string()
    }

    #[test]
    fn verdicts_round_trip_and_read_as_claude_code_expects() {
        for v in [Verdict::Allow, Verdict::Deny("Use the staging DB.\nNot prod.".into())] {
            assert_eq!(Verdict::decode(&v.encode()), Some(v));
        }
        assert_eq!(Verdict::decode("ask"), None);
        let out: Value = serde_json::from_str(&Verdict::Deny("no".into()).output()).unwrap();
        assert_eq!(out["hookSpecificOutput"]["hookEventName"], "PermissionRequest");
        assert_eq!(out["hookSpecificOutput"]["decision"], json!({ "behavior": "deny", "message": "no" }));
    }

    #[test]
    fn answers_only_what_ultira_decided() {
        let allow = answer(&request(json!({})), &Says(Ok("allow".into()))).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&allow).unwrap()["hookSpecificOutput"]["decision"]["behavior"], "allow");
        // Ultira not running, or the request was answered in the terminal: nothing printed.
        assert_eq!(answer(&request(json!({})), &Says(Err("Ultira isn't running.".into()))), None);
        assert_eq!(answer("not json", &Says(Ok("allow".into()))), None);
    }

    #[test]
    fn subagents_and_questions_stay_with_the_prompt() {
        let never = Says(Ok("allow".into()));
        assert_eq!(answer(&request(json!({ "agent_id": "a1" })), &never), None);
        assert_eq!(answer(&request(json!({ "tool_name": "AskUserQuestion" })), &never), None);
        assert_eq!(answer(&request(json!({ "tool_name": "ExitPlanMode" })), &never), None);
        assert_eq!(answer(&request(json!({ "hook_event_name": "Stop" })), &never), None);
        assert!(answer(&request(json!({ "agent_id": null })), &never).is_some());
    }
}
