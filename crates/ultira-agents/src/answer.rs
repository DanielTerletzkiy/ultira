//! Answering a terminal agent where it runs: typing a reply (then Return) or Esc into its tab, or
//! ending the session. Only terminals that take keystrokes from another app exactly as given are
//! typed into: iTerm2 (AppleScript `write text … newline NO`) and WezTerm (`wezterm cli send-text
//! --no-paste`). Terminal's `do script` adds a line ending of its own, Ghostty and Warp take no
//! input from outside, and the Claude app none at all. Keys and signals only go to a process
//! that still runs the session ([`crate::runs`]): the system may have given its number to
//! another program. Building the scripts is pure and tested; only [`seat`], [`send`] and
//! [`stop`] touch the system.

use std::process::Command;
use std::time::Duration;

use crate::focus::{app_name, osascript, terminal_of, wezterm_pane};
use crate::launch::{Terminal, applescript};
use crate::{Agent, Surface};

/// Return comes on its own, a moment after the text: arriving with it, Claude Code takes the
/// text for a paste and the Return for a new line in it.
const BEFORE_RETURN: Duration = Duration::from_millis(300);

/// What to type into an agent's tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Keys {
    /// One line of text, then Return.
    Reply(String),
    /// Esc: stops what the agent is doing, as pressing it in the tab does.
    Interrupt,
}

/// The terminal tab an agent runs in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seat {
    pub terminal: Terminal,
    /// Its TTY device, `/dev/ttys003`.
    pub tty: String,
}

impl Seat {
    /// "iTerm2 (ttys003)".
    pub fn label(&self) -> String {
        let name = match self.terminal {
            Terminal::ITerm2 => "iTerm2",
            other => app_name(other),
        };
        format!("{name} ({})", self.tty.trim_start_matches("/dev/"))
    }
}

/// Whether text typed from Ultira reaches this terminal exactly as given.
pub fn can_type(terminal: Terminal) -> bool {
    matches!(terminal, Terminal::ITerm2 | Terminal::WezTerm)
}

/// The tab a terminal agent runs in, from the process table, while Claude Code is in front there:
/// keys go to whatever is in front, the shell once Claude Code was suspended (Ctrl+Z), another
/// program if the system gave its pid to something else.
pub fn seat(agent: &Agent) -> Result<Seat, String> {
    if agent.surface != Surface::Cli {
        return Err("It runs in the Claude app, which takes no input from other apps".into());
    }
    let pid = agent.pid.ok_or("The session has ended")?;
    let state = ps(pid)?;
    if !crate::runs(agent) {
        return Err("Its process isn't Claude Code any more".into());
    }
    if !in_front(&state) {
        return Err("Claude Code isn't in front in its tab (suspended?)".into());
    }
    match terminal_of(pid)? {
        (terminal, Some(tty)) => Ok(Seat { terminal, tty }),
        (terminal, None) => Err(format!("{} shows no terminal device for it", app_name(terminal))),
    }
}

/// Types `keys` into the agent's tab.
pub fn send(seat: &Seat, keys: &Keys) -> Result<(), String> {
    match seat.terminal {
        Terminal::ITerm2 if osascript(&iterm_type(&seat.tty, keys))? => Ok(()),
        Terminal::ITerm2 => Err("iTerm2 has no tab on that terminal any more".into()),
        Terminal::WezTerm => wezterm_type(&seat.tty, keys),
        other => Err(format!("{} takes no typing from other apps", app_name(other))),
    }
}

/// Ends a terminal session as closing its tab would, once the process is still the session's
/// (a pid the system gave to something else since must not be hit).
pub fn stop(agent: &Agent) -> Result<(), String> {
    if agent.surface != Surface::Cli {
        return Err("Only terminal sessions can be stopped from Ultira".into());
    }
    let pid = agent.pid.ok_or("The session has ended")?;
    if !crate::runs(agent) {
        return Err("Its process isn't Claude Code any more".into());
    }
    crate::terminate(pid)
}

/// A running process's state as `ps` shows it (`S+`).
fn ps(pid: u32) -> Result<String, String> {
    let out = Command::new("ps").args(["-p", &pid.to_string(), "-o", "stat="]).output().map_err(|e| e.to_string())?;
    let process = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if process.is_empty() { Err("The session has ended".into()) } else { Ok(process) }
}

/// Whether the process is in front in its terminal (`+` in its state), where typing goes.
fn in_front(state: &str) -> bool {
    state.contains('+')
}

/// Writes into the iTerm2 session on `tty`; says "ok" when it found one.
fn iterm_type(tty: &str, keys: &Keys) -> String {
    let write = match keys {
        Keys::Reply(text) => format!(
            "tell s to write text \"{}\" newline NO\ndelay {}\ntell s to write text (character id 13) newline NO",
            applescript(text),
            BEFORE_RETURN.as_secs_f32()
        ),
        Keys::Interrupt => "tell s to write text (character id 27) newline NO".into(),
    };
    format!(
        "tell application \"iTerm\"\nrepeat with w in windows\nrepeat with t in tabs of w\nrepeat with s in sessions of t\nif tty of s is \"{tty}\" then\n{write}\nreturn \"ok\"\nend if\nend repeat\nend repeat\nend repeat\nend tell\nreturn \"missing\"",
        tty = applescript(tty)
    )
}

fn wezterm_type(tty: &str, keys: &Keys) -> Result<(), String> {
    let (bin, pane) = wezterm_pane(tty).ok_or("WezTerm has no pane on that terminal any more")?;
    let send = |text: &str| -> Result<(), String> {
        let out = Command::new(bin).args(["cli", "send-text", "--no-paste", "--pane-id", &pane.to_string(), text]).output().map_err(|e| e.to_string())?;
        if out.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&out.stderr).trim().to_string()) }
    };
    match keys {
        Keys::Reply(text) => {
            send(text)?;
            std::thread::sleep(BEFORE_RETURN);
            send("\r")
        }
        Keys::Interrupt => send("\u{1b}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iterm_gets_the_text_then_return_on_its_own() {
        let script = iterm_type("/dev/ttys003", &Keys::Reply(r#"yes, use "retries" \ go"#.into()));
        assert!(script.contains("if tty of s is \"/dev/ttys003\" then"));
        assert!(script.contains(r#"write text "yes, use \"retries\" \\ go" newline NO"#));
        assert!(script.contains("delay 0.3\ntell s to write text (character id 13) newline NO"));
        assert!(iterm_type("/dev/ttys003", &Keys::Interrupt).contains("write text (character id 27) newline NO"));
    }

    #[test]
    fn types_only_where_claude_code_is_in_front() {
        assert!(in_front("S+"));
        // Suspended (Ctrl+Z): the shell has the tab now.
        assert!(!in_front("T"));
    }

    #[test]
    fn only_some_terminals_take_typing() {
        assert!(can_type(Terminal::ITerm2) && can_type(Terminal::WezTerm));
        assert!(!can_type(Terminal::Terminal) && !can_type(Terminal::Ghostty) && !can_type(Terminal::Warp));
        assert_eq!(Seat { terminal: Terminal::ITerm2, tty: "/dev/ttys003".into() }.label(), "iTerm2 (ttys003)");
    }
}
