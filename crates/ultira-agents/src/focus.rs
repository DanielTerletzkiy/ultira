//! Bringing a terminal agent to the front: walk up the process tree from its pid to the terminal
//! app that hosts it, then select the tab whose TTY is the agent's. iTerm2 and Terminal do that
//! over AppleScript, WezTerm through its CLI; Ghostty and Warp can only be activated as a whole.
//! Reading the process table is pure and tested; only [`focus`] touches the system.

use std::process::Command;

use crate::launch::{Terminal, applescript};
use crate::{Agent, Surface};

/// How far [`focus`] got.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Focused {
    /// The agent's own tab is in front.
    Tab,
    /// Only the terminal app is (it can't select a tab from outside); the name says which.
    App(&'static str),
}

/// Brings a terminal agent's tab to the front.
pub fn focus(agent: &Agent) -> Result<Focused, String> {
    if agent.surface != Surface::Cli {
        return Err("Not a terminal session".into());
    }
    let pid = agent.pid.ok_or("The session has ended")?;
    let (terminal, tty) = terminal_of(pid)?;
    let found = match (terminal, &tty) {
        (Terminal::ITerm2, Some(tty)) => osascript(&iterm_select(tty))?,
        (Terminal::Terminal, Some(tty)) => osascript(&terminal_select(tty))?,
        (Terminal::WezTerm, Some(tty)) => wezterm_select(tty),
        _ => false,
    };
    if found {
        return Ok(Focused::Tab);
    }
    // The tab can't be selected from outside: the app in front is still a step closer.
    let app = app_name(terminal);
    let _ = Command::new("open").args(["-a", app]).output();
    Ok(Focused::App(app))
}

/// The terminal app each of these terminal sessions runs in, from one read of the process table,
/// so it can be named before anyone clicks: `None` where [`focus`] would find none. Empty when
/// the table can't be read.
pub fn terminal_apps(pids: &[u32]) -> Vec<(u32, Option<&'static str>)> {
    let Some(procs) = processes() else { return Vec::new() };
    pids.iter().map(|&pid| (pid, hosting(&procs, pid).map(|(terminal, _)| app_name(terminal)))).collect()
}

/// The terminal app `pid` runs in and its TTY device, from the process table.
pub(crate) fn terminal_of(pid: u32) -> Result<(Terminal, Option<String>), String> {
    let procs = processes().ok_or("Couldn't read the process table")?;
    hosting(&procs, pid).ok_or_else(|| "Couldn't tell which terminal it runs in".to_string())
}

fn processes() -> Option<Vec<Proc>> {
    let out = Command::new("ps").args(["-A", "-o", "pid=,ppid=,tty=,comm="]).output().ok().filter(|o| o.status.success())?;
    Some(parse_ps(&String::from_utf8_lossy(&out.stdout)))
}

pub(crate) fn app_name(terminal: Terminal) -> &'static str {
    match terminal {
        Terminal::ITerm2 => "iTerm",
        Terminal::Terminal => "Terminal",
        Terminal::Ghostty => "Ghostty",
        Terminal::Warp => "Warp",
        Terminal::WezTerm => "WezTerm",
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Proc {
    pid: u32,
    ppid: u32,
    /// `ttys003`; `None` for `??` (no terminal).
    tty: Option<String>,
    /// The executable (macOS prints its full path, which may contain spaces).
    comm: String,
}

fn parse_ps(text: &str) -> Vec<Proc> {
    text.lines()
        .filter_map(|line| {
            let mut rest = line.trim_start();
            let mut field = || {
                let (word, tail) = rest.split_once(char::is_whitespace)?;
                rest = tail.trim_start();
                Some(word)
            };
            let (pid, ppid, tty) = (field()?.parse().ok()?, field()?.parse().ok()?, field()?);
            Some(Proc { pid, ppid, tty: (tty != "??").then(|| tty.to_string()), comm: rest.trim_end().to_string() })
        })
        .collect()
}

/// The terminal app above `pid` and the TTY device of `pid`. A multiplexer in between (tmux,
/// screen) hides which tab it is, so that counts as not found.
fn hosting(procs: &[Proc], pid: u32) -> Option<(Terminal, Option<String>)> {
    let tty = procs.iter().find(|p| p.pid == pid)?.tty.as_ref().map(|t| format!("/dev/{t}"));
    let mut at = pid;
    // Bounded: a corrupt table must not loop forever.
    for _ in 0..64 {
        let p = procs.iter().find(|p| p.pid == at)?;
        let comm = p.comm.to_lowercase();
        let name = comm.rsplit('/').next().unwrap_or(&comm);
        if name.starts_with("tmux") || name == "screen" {
            return None;
        }
        let terminal = if comm.contains("iterm") {
            Some(Terminal::ITerm2)
        } else if comm.contains("terminal.app/") {
            Some(Terminal::Terminal)
        } else if comm.contains("wezterm") {
            Some(Terminal::WezTerm)
        } else if comm.contains("ghostty") {
            Some(Terminal::Ghostty)
        } else if comm.contains("warp.app/") {
            Some(Terminal::Warp)
        } else {
            None
        };
        if let Some(terminal) = terminal {
            return Some((terminal, tty));
        }
        if p.ppid <= 1 || p.ppid == at {
            return None;
        }
        at = p.ppid;
    }
    None
}

/// Selects the iTerm2 session on `tty` and its tab and window; says "ok" when it found one.
fn iterm_select(tty: &str) -> String {
    format!(
        "tell application \"iTerm\"\nrepeat with w in windows\nrepeat with t in tabs of w\nrepeat with s in sessions of t\nif tty of s is \"{tty}\" then\nselect w\nselect t\nselect s\nactivate\nreturn \"ok\"\nend if\nend repeat\nend repeat\nend repeat\nend tell\nreturn \"missing\"",
        tty = applescript(tty)
    )
}

/// The same for Terminal, whose tabs have the TTY.
fn terminal_select(tty: &str) -> String {
    format!(
        "tell application \"Terminal\"\nrepeat with w in windows\nrepeat with t in tabs of w\nif tty of t is \"{tty}\" then\nset selected of t to true\nset index of w to 1\nactivate\nreturn \"ok\"\nend if\nend repeat\nend repeat\nend tell\nreturn \"missing\"",
        tty = applescript(tty)
    )
}

pub(crate) fn osascript(script: &str) -> Result<bool, String> {
    let out = Command::new("osascript").args(["-e", script]).output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim() == "ok")
}

/// Activates the WezTerm pane on `tty`.
fn wezterm_select(tty: &str) -> bool {
    let Some((bin, pane)) = wezterm_pane(tty) else { return false };
    Command::new(bin).args(["cli", "activate-pane", "--pane-id", &pane.to_string()]).output().is_ok_and(|o| o.status.success())
}

/// The `wezterm` CLI (from PATH or the app bundle) and the id of its pane on `tty`.
pub(crate) fn wezterm_pane(tty: &str) -> Option<(&'static str, u64)> {
    let cli = ["wezterm", "/Applications/WezTerm.app/Contents/MacOS/wezterm"];
    let (bin, list) = cli.iter().find_map(|bin| Some((*bin, Command::new(bin).args(["cli", "list", "--format", "json"]).output().ok()?)))?;
    let panes: serde_json::Value = serde_json::from_slice(&list.stdout).unwrap_or_default();
    let pane = panes.as_array().into_iter().flatten().find(|p| p["tty_name"] == tty).and_then(|p| p["pane_id"].as_u64())?;
    Some((bin, pane))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PS: &str = "    1     0 ??       /sbin/launchd
  610     1 ??       /Applications/iTerm 2.app/Contents/MacOS/iTerm2
  620   610 ??       /Users/sam/Library/Application Support/iTerm2/iTermServer-3.5.14
  700   620 ttys003  /usr/bin/login
  701   700 ttys003  -zsh
  742   701 ttys003  claude
  800     1 ??       /System/Applications/Utilities/Terminal.app/Contents/MacOS/Terminal
  801   800 ttys004  -zsh
  802   801 ttys004  node
  900     1 ??       tmux
  901   900 ttys005  claude
  950     1 ??       /Applications/Ghostty.app/Contents/MacOS/ghostty
  951   950 ttys006  claude
  990     1 ??       /bin/sleep
";

    #[test]
    fn reads_the_process_table() {
        let procs = parse_ps(PS);
        assert_eq!(procs.len(), 14);
        assert_eq!(procs[1], Proc { pid: 610, ppid: 1, tty: None, comm: "/Applications/iTerm 2.app/Contents/MacOS/iTerm2".into() });
        assert_eq!(procs[5].tty.as_deref(), Some("ttys003"));
    }

    #[test]
    fn finds_the_terminal_above_an_agent() {
        let procs = parse_ps(PS);
        assert_eq!(hosting(&procs, 742), Some((Terminal::ITerm2, Some("/dev/ttys003".into()))));
        assert_eq!(hosting(&procs, 802), Some((Terminal::Terminal, Some("/dev/ttys004".into()))));
        assert_eq!(hosting(&procs, 951), Some((Terminal::Ghostty, Some("/dev/ttys006".into()))));
        // Inside tmux the tab can't be told; without a terminal above, nothing is found.
        assert_eq!(hosting(&procs, 901), None);
        assert_eq!(hosting(&procs, 990), None);
        assert_eq!(hosting(&procs, 4242), None);
    }

    #[test]
    fn scripts_match_by_tty() {
        assert!(iterm_select("/dev/ttys003").contains("if tty of s is \"/dev/ttys003\" then"));
        assert!(terminal_select("/dev/ttys004").contains("if tty of t is \"/dev/ttys004\" then"));
    }
}
