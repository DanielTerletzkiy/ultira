//! Starting an agent: in the tool's desktop app (a deep link) or in a terminal (a CLI command).
//! Building links and commands is pure and tested; only [`start`] touches the system.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::{Agent, Tool};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Desktop,
    Cli,
}

impl Target {
    pub fn from_id(id: &str) -> Self {
        if id == "cli" { Target::Cli } else { Target::Desktop }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Terminal {
    ITerm2,
    Terminal,
    Ghostty,
    Warp,
    WezTerm,
}

impl Terminal {
    pub fn from_id(id: &str) -> Self {
        match id {
            "terminal" => Terminal::Terminal,
            "ghostty" => Terminal::Ghostty,
            "warp" => Terminal::Warp,
            "wezterm" => Terminal::WezTerm,
            _ => Terminal::ITerm2,
        }
    }
}

/// What to start: which tool, where, and what to tell it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Start {
    pub tool: Tool,
    pub folder: PathBuf,
    /// Session title (`FFMTF-2070 Go-live checklist`).
    pub name: String,
    /// First message.
    pub prompt: String,
    /// Longer context the agent should read (the ticket brief), when there is one.
    pub brief: Option<PathBuf>,
}

/// How the start went, for the message Ultira shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Started {
    Opened,
    /// The terminal can't be told to run a command; it was copied to the clipboard instead.
    CommandCopied,
}

impl Tool {
    /// Deep link that opens a new session in the tool's desktop app, if it has one.
    pub fn desktop_url(self, folder: &Path, prompt: &str) -> Option<String> {
        match self {
            Tool::Claude => Some(format!("claude://code/new?folder={}&q={}", encode(&folder.to_string_lossy()), encode(prompt))),
        }
    }

    /// Shell command that starts the tool's CLI in `start.folder`.
    pub fn cli_command(self, start: &Start) -> String {
        let mut cmd = format!("cd {} && ", quote(&start.folder.to_string_lossy()));
        match self {
            Tool::Claude => {
                cmd.push_str(&format!("claude -n {}", quote(&start.name)));
                if let Some(brief) = &start.brief {
                    cmd.push_str(&format!(" --append-system-prompt-file {}", quote(&brief.to_string_lossy())));
                }
                cmd.push_str(&format!(" {}", quote(&start.prompt)));
            }
        }
        cmd
    }

    /// Shell command that continues session `id` in `folder` with the tool's CLI.
    pub fn resume_command(self, folder: &Path, id: &str) -> String {
        match self {
            Tool::Claude => format!("cd {} && claude --resume {}", quote(&folder.to_string_lossy()), quote(id)),
        }
    }
}

/// Starts the agent. macOS only for now (deep links via `open`, terminals via AppleScript or CLI).
pub fn start(start: &Start, target: Target, terminal: Terminal) -> Result<Started, String> {
    match target {
        Target::Desktop => {
            let url = start.tool.desktop_url(&start.folder, &start.prompt).ok_or_else(|| format!("{} has no desktop app", start.tool.name()))?;
            run(Command::new("open").arg(url))?;
            Ok(Started::Opened)
        }
        Target::Cli => in_terminal(terminal, &start.folder, &start.tool.cli_command(start)),
    }
}

/// Continues an ended session in a new terminal window.
pub fn resume(agent: &Agent, terminal: Terminal) -> Result<Started, String> {
    in_terminal(terminal, &agent.cwd, &agent.resume_command())
}

/// Opens a new window of `terminal` at a shell prompt in `folder`.
pub fn open_terminal(terminal: Terminal, folder: &Path) -> Result<(), String> {
    match terminal {
        Terminal::Ghostty => run(Command::new("open").args(["-na", "Ghostty", "--args"]).arg(format!("--working-directory={}", folder.to_string_lossy()))),
        Terminal::WezTerm => run(Command::new("open").args(["-na", "WezTerm", "--args", "start", "--cwd"]).arg(folder)),
        // Given a folder, Terminal, iTerm2 and Warp open a new window there.
        _ => run(Command::new("open").args(["-a", crate::focus::app_name(terminal)]).arg(folder)),
    }
}

fn in_terminal(terminal: Terminal, folder: &Path, cmd: &str) -> Result<Started, String> {
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
    // Keep the window open on an interactive shell after the agent exits.
    let keep_open = format!("{cmd}; exec {shell} -l");
    match terminal {
        Terminal::ITerm2 => {
            run(Command::new("osascript").args(["-e", &iterm_script(cmd)]))?;
        }
        Terminal::Terminal => {
            let script = format!("tell application \"Terminal\"\nactivate\ndo script \"{}\"\nend tell", applescript(cmd));
            run(Command::new("osascript").args(["-e", &script]))?;
        }
        Terminal::Ghostty => {
            let dir = format!("--working-directory={}", folder.to_string_lossy());
            run(Command::new("open").args(["-na", "Ghostty", "--args", &dir, "-e", &shell, "-lc", &keep_open]))?;
        }
        Terminal::WezTerm => {
            let dir = folder.to_string_lossy();
            run(Command::new("open").args(["-na", "WezTerm", "--args", "start", "--cwd", &dir, "--", &shell, "-lc", &keep_open]))?;
        }
        Terminal::Warp => {
            // Warp has no "run this command" entry point: open the folder, hand over the command.
            copy(cmd)?;
            run(Command::new("open").args(["-a", "Warp"]).arg(folder))?;
            return Ok(Started::CommandCopied);
        }
    }
    Ok(Started::Opened)
}

fn iterm_script(cmd: &str) -> String {
    format!(
        "tell application \"iTerm\"\nactivate\nset w to (create window with default profile)\ntell current session of w to write text \"{}\"\nend tell",
        applescript(cmd)
    )
}

fn run(cmd: &mut Command) -> Result<(), String> {
    let out = cmd.output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

fn copy(text: &str) -> Result<(), String> {
    use std::io::Write;
    let mut child = Command::new("pbcopy").stdin(std::process::Stdio::piped()).spawn().map_err(|e| e.to_string())?;
    child.stdin.take().ok_or("no stdin")?.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
    child.wait().map_err(|e| e.to_string())?;
    Ok(())
}

/// POSIX single-quoting: safe for any text.
fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// Escapes text for an AppleScript string literal.
pub(crate) fn applescript(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Percent-encodes everything but RFC 3986 unreserved characters.
fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Start {
        Start {
            tool: Tool::Claude,
            folder: "/p/app.worktrees/ABC-1".into(),
            name: "ABC-1 Don't panic".into(),
            prompt: "Read .ultira/ticket.md & go".into(),
            brief: Some("/p/app.worktrees/ABC-1/.ultira/ticket.md".into()),
        }
    }

    #[test]
    fn desktop_link_encodes_folder_and_prompt() {
        let s = sample();
        assert_eq!(
            Tool::Claude.desktop_url(&s.folder, &s.prompt).unwrap(),
            "claude://code/new?folder=%2Fp%2Fapp.worktrees%2FABC-1&q=Read%20.ultira%2Fticket.md%20%26%20go"
        );
    }

    #[test]
    fn cli_command_quotes_everything() {
        assert_eq!(
            Tool::Claude.cli_command(&sample()),
            "cd '/p/app.worktrees/ABC-1' && claude -n 'ABC-1 Don'\\''t panic' --append-system-prompt-file '/p/app.worktrees/ABC-1/.ultira/ticket.md' 'Read .ultira/ticket.md & go'"
        );
    }

    #[test]
    fn resume_command_quotes_the_folder() {
        assert_eq!(Tool::Claude.resume_command(Path::new("/p/it's"), "abc-1"), "cd '/p/it'\\''s' && claude --resume 'abc-1'");
    }

    #[test]
    fn applescript_escapes_quotes() {
        assert!(iterm_script(r#"echo "hi" \ there"#).contains(r#"write text "echo \"hi\" \\ there""#));
    }

    #[test]
    fn ids_fall_back_to_defaults() {
        assert_eq!(Terminal::from_id("ghostty"), Terminal::Ghostty);
        assert_eq!(Terminal::from_id("???"), Terminal::ITerm2);
        assert_eq!(Target::from_id("cli"), Target::Cli);
        assert_eq!(Target::from_id("desktop"), Target::Desktop);
    }
}
